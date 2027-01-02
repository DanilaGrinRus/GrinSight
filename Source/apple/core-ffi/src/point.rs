//! The point the wallet's chain is compared with: saving it, bringing one, and
//! giving it out. Only the wallet checks a proof; here are the name of the
//! file, its size and what an answer says.

use crate::calls::{flag, text, Answer};
use crate::place::path;
use fly_ui_rules::{coverage::Coverage, point::source};
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};

/// What the `.gszkr` format allows.
const MAX_POINT: u64 = 3 * (3 << 20) + (128 << 10);
/// A starting point this far below the checked chain slows every opening.
const POINT_OLD: u64 = 30_000;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "view" => Ok(view(args)),
        "export" => export(args),
        "exported" => exported(args),
        "candidate" => candidate(args),
        "imported" => imported(args),
        "share" => share(args.get("answer").ok_or("bad_call")?).ok_or("unavailable"),
        // one address of this device and a port of its own, never "anywhere"
        "listen" => Ok(json!(endpoint(text(args, "text")?.trim()))),
        "source" => Ok(json!(source(text(args, "text")?.trim()))),
        _ => Err("unknown_call"),
    }
}

fn field<'a>(value: &'a Value, at: &str) -> &'a str { value.pointer(at).and_then(Value::as_str).unwrap_or_default() }
fn number(value: &Value, at: &str) -> Option<u64> { value.pointer(at).and_then(Value::as_u64) }

/// `checkpoint`: the status of `paycore.chain.checkpoint_control`; `status`: of the host.
fn view(args: &Value) -> Value {
    let nothing = Value::Null;
    let point = args.get("checkpoint").unwrap_or(&nothing);
    let coverage = Coverage::read(point);
    let height = number(point, "/height").filter(|height| {
        *height > 0 && field(point, "/export_reason").is_empty() && field(point, "/export_kind") == "gszkr"
            && field(point, "/gpu_point/state") == "current" && number(point, "/gpu_point/proof_height") == Some(*height)
    });
    let state = field(point, "/gpu_point/state");
    let proof = number(point, "/gpu_point/proof_height").filter(|_| state == "current");
    let transfer = field(point, "/transfer/state");
    let own = matches!(field(point, "/origin"), "release" | "own");
    let waypoint = Some(field(point, "/waypoint")).filter(|word| matches!(*word, "waiting" | "matched" | "conflict"));
    json!({
        "height": height.filter(|height| coverage.as_ref().and_then(Coverage::point_export) == Some(*height)),
        "proof": proof, "waits": waits(state), "waits_height": number(point, "/gpu_point/waiting_height"),
        "waypoint": waypoint, "waypoint_height": waypoint.and_then(|_| number(point, "/waypoint_height")),
        "can_decline": matches!(transfer, "preparing" | "retry"), "can_retry": transfer == "retry",
        "retired": Some(field(point, "/retired_points")).filter(|path| !path.is_empty()),
        "old": gap(args.get("status").unwrap_or(&nothing)).filter(|gap| own && *gap > POINT_OLD),
    })
}

/// What keeps the point from being in use, by the codes a chosen file has too.
fn waits(state: &str) -> Option<&'static str> {
    Some(match state {
        "missing" => "missing",
        "catching_up" => "waiting_headers",
        "awaiting_overlap" => "below_start",
        "ahead_of_clock" => "ahead_of_clock",
        "other_branch" => "other_branch",
        "error" => "error",
        _ => return None,
    })
}

/// How far the starting point is below the checked chain, as the chain says it.
fn gap(status: &Value) -> Option<u64> {
    if field(status, "/chain/phase") != "ready" { return None; }
    let said = field(status, "/chain/problem");
    let after = |mark: &str| -> Option<u64> {
        said.split_once(mark)?.1.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
    };
    after("headers verified to ")?.checked_sub(after("starting point (")?)
}

fn height(args: &Value) -> Result<u64, &'static str> {
    args.get("height").and_then(Value::as_u64).filter(|height| *height > 0).ok_or("bad_call")
}
fn stem(height: u64) -> String { format!("GrinSight-Mainnet-{height}") }

/// A new folder inside `folder`, and what to ask the wallet to write into it.
fn export(args: &Value) -> Answer {
    let height = height(args)?;
    let folder = tempfile::Builder::new().prefix(&format!("{}-", stem(height))).tempdir_in(path(args, "folder")?).map_err(|_| "folder")?;
    let file = folder.path().join(format!("{}.gszkr", stem(height)));
    let request = json!({ "file_path": file.to_str().ok_or("folder")?, "expected_height": height });
    Ok(json!({ "folder": folder.keep(), "request": request }))
}

/// `answer`: what the wallet said, null for a refusal. A wrong export leaves
/// nothing behind.
fn exported(args: &Value) -> Answer {
    let height = height(args)?;
    let folder = path(args, "folder")?;
    let named = folder.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&format!("{}-", stem(height))));
    if !named { return Err("bad_call"); }
    let file = folder.join(format!("{}.gszkr", stem(height)));
    let said = args.get("answer").unwrap_or(&Value::Null);
    if flag(said, "exported") && field(said, "/kind") == "gszkr" && number(said, "/height") == Some(height) && fits(&file) {
        return Ok(json!(folder));
    }
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_dir(&folder);
    Err("not_exported")
}

fn fits(file: &Path) -> bool {
    file.is_absolute() && !file.components().any(|part| part == Component::ParentDir)
        && file.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("gszkr"))
        && file.symlink_metadata().is_ok_and(|meta| meta.is_file() && (1..=MAX_POINT).contains(&meta.len()))
}

/// The request for the wallet, which alone checks the file.
fn candidate(args: &Value) -> Answer {
    let file = PathBuf::from(text(args, "file")?);
    if fits(&file) { Ok(json!({ "file_path": file })) } else { Err("file") }
}

/// What became of the file the wallet took. Anything else is not a yes.
fn imported(args: &Value) -> Answer {
    let said = args.get("answer").ok_or("bad_call")?;
    let state = field(said, "/state");
    if !flag(said, "imported") || !matches!(state, "in_force" | "waiting_headers" | "ahead_of_clock" | "below_start") { return Err("unconfirmed"); }
    Ok(json!({ "state": state, "height": number(said, "/height") }))
}

fn endpoint(raw: &str) -> bool {
    let Ok(addr) = raw.parse::<SocketAddr>() else { return false };
    let ip = addr.ip().to_canonical();
    addr.port() >= 1024 && !raw.contains('%') && !ip.is_unspecified() && !ip.is_multicast() && !matches!(ip, IpAddr::V4(v) if v.is_broadcast())
}

const PHASES: &[&str] = &["idle", "sharing", "sharing_waits", "lan_live", "lan_expired", "lan_failed", "network", "configuration", "point_source", "storage"];
const CALM: &[&str] = &["idle", "sharing", "sharing_waits", "lan_live", "lan_expired"];
const NEWS: &[&str] = &["asking", "checking", "broken", "home_over_tor", "held", "nothing_new", "refused", "taken", "in_force", "waiting_headers", "ahead_of_clock", "below_start",
    "point_retired", "point_unbalanced", "point_refused", "point_described", "point_other_branch", "point_not_better", "point_storage"];

fn known(code: &str, all: &'static [&'static str]) -> &'static str { all.iter().copied().find(|one| *one == code).unwrap_or("unknown") }

/// The state of giving the point out and of asking a source for newer ones.
/// Nothing the worker or a source wrote is shown, only known codes.
fn share(data: &Value) -> Option<Value> {
    let (main, tor, serving) = (data.get("main")?.as_bool()?, data.get("tor")?.as_bool()?, data.get("serving")?.as_bool()?);
    let phase = known(data.get("phase")?.as_str()?, PHASES);
    let mode = match data.get("mode")?.as_str()? { "local" => "local", "share" => "share", "lan" => "lan", _ => return None };
    let count = |key: &str| data.get(key).and_then(Value::as_u64);
    // the address of this device on its own network, and nothing else
    let lan = field(data, "/lan_address").parse::<SocketAddr>().ok()
        .filter(|addr| matches!(addr.ip(), IpAddr::V4(ip) if ip.is_private()) && addr.port() >= 1024).map(|addr| addr.to_string());
    let from = Some(field(data, "/receive_from")).filter(|from| source(from));
    Some(json!({
        "main": main, "tor": tor, "serving": serving, "mode": mode, "phase": phase, "warns": !CALM.contains(&phase),
        "can_lan": !tor && main && flag(data, "can_lan"), "can_share": !tor && flag(data, "can_share"), "lan": lan,
        "can_receive": main && flag(data, "can_receive"), "from": from, "news": from.map(|_| known(field(data, "/receive_phase"), NEWS)),
        "listed": data.get("receive_listed").and_then(Value::as_bool).filter(|_| main),
        "height": count("height"), "waits": waits(field(data, "/point/state")), "waits_height": number(data, "/point/waiting_height"),
        "archive": count("archive"), "tip": count("tip"),
        "hash": Some(field(data, "/hash")).filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "received": count("received"), "sent": count("sent"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;
    type Res = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_export_is_whole_or_gone() -> Res {
        let root = tempfile::tempdir()?;
        let asked = json!({ "height": 7, "folder": root.path() });
        let run = |answer: Value, write: bool| -> Result<(PathBuf, Answer), Box<dyn std::error::Error>> {
            let plan = ask("point.export", asked.clone())?;
            assert_eq!(plan["request"]["expected_height"], json!(7));
            if write { std::fs::write(plan["request"]["file_path"].as_str().ok_or("path")?, b"x")?; }
            let folder = PathBuf::from(plan["folder"].as_str().ok_or("folder")?);
            let mut done = asked.clone();
            done["folder"] = plan["folder"].clone();
            done["answer"] = answer;
            Ok((folder, ask("point.exported", done)))
        };
        let whole = json!({ "exported": true, "kind": "gszkr", "height": 7 });
        let (folder, kept) = run(whole.clone(), true)?;
        assert!(kept.is_ok() && folder.join("GrinSight-Mainnet-7.gszkr").is_file());
        for (answer, write) in [(Value::Null, true), (whole.clone(), false), (json!({ "exported": true, "kind": "gspoint", "height": 7 }), true)] {
            let (folder, kept) = run(answer, write)?;
            assert!(kept == Err("not_exported") && !folder.exists(), "nothing half done stays");
        }
        assert_eq!(ask("point.exported", json!({ "height": 7, "folder": root.path(), "answer": whole })), Err("bad_call"), "only its own folder");
        Ok(())
    }

    #[test]
    fn a_point_is_one_file_and_only_a_known_answer_takes_it() -> Res {
        let root = tempfile::tempdir()?;
        let file = root.path().join("base.gszkr");
        let choose = |file: &Path| ask("point.candidate", json!({ "file": file }));
        assert_eq!(choose(&file), Err("file"));
        std::fs::write(&file, b"x")?;
        assert_eq!(choose(&file), Ok(json!({ "file_path": file })));
        let old = root.path().join("a.gsz");
        std::fs::write(&old, b"x")?;
        assert_eq!(choose(&old), Err("file"));
        let take = |answer: Value| ask("point.imported", json!({ "answer": answer }));
        assert_eq!(take(json!({ "imported": true, "state": "in_force", "height": 7 })), Ok(json!({ "state": "in_force", "height": 7 })));
        for bad in [json!({ "imported": true }), json!({ "imported": false, "state": "in_force" }), json!({ "imported": true, "state": "/home/me" })] {
            assert_eq!(take(bad), Err("unconfirmed"));
        }
        Ok(())
    }

    #[test]
    fn a_worker_word_never_reaches_the_window() {
        let state = |more: Value| {
            let mut data = json!({ "main": true, "tor": false, "serving": true, "mode": "lan", "phase": "/home/me/secret", "can_share": true, "can_lan": true, "can_receive": true });
            if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) { data.extend(more.clone()); }
            ask("point.share", json!({ "answer": data })).unwrap_or(Value::Null)
        };
        let odd = state(json!({ "receive_from": "127.0.0.1:3000", "receive_phase": "private.example", "lan_address": "8.8.8.8:3000", "point": { "state": "private.example" } }));
        assert_eq!((&odd["phase"], &odd["news"], &odd["lan"], &odd["waits"]), (&json!("unknown"), &json!("unknown"), &Value::Null, &Value::Null));
        let outside = state(json!({ "receive_from": "points.example.org:3000", "receive_phase": "asking" }));
        assert_eq!((&outside["from"], &outside["news"]), (&json!("points.example.org:3000"), &json!("asking")));
        assert_eq!(state(json!({ "receive_from": "/home/me", "receive_phase": "asking" }))["news"], Value::Null);
        assert_eq!((&outside["listed"], &state(json!({ "receive_listed": false }))["listed"]), (&Value::Null, &json!(false)));
        let tor = state(json!({ "tor": true, "lan_address": "192.168.1.5:3000" }));
        assert_eq!((&tor["can_share"], &tor["can_receive"]), (&json!(false), &json!(true)));
        assert_eq!(ask("point.share", json!({ "answer": { "main": true } })), Err("unavailable"));
        let open = |text: &str| ask("point.listen", json!({ "text": text }));
        assert_eq!((open("192.168.1.5:30444"), open("0.0.0.0:30444"), open("192.168.1.5:80")), (Ok(json!(true)), Ok(json!(false)), Ok(json!(false))));
        let from = |text: &str| ask("point.source", json!({ "text": text }));
        assert_eq!((from("192.168.1.5:30444"), from(" 8.8.8.8:30444 "), from("127.0.0.1:80")), (Ok(json!(true)), Ok(json!(true)), Ok(json!(false))));
    }

    #[test]
    fn a_point_can_be_saved_only_in_use_and_in_balance() {
        let hash = "ab".repeat(32);
        let mut point = json!({ "height": 90, "export_kind": "gszkr", "gpu_point": { "state": "current", "proof_height": 90, "pair_height": 90, "pair_required": true,
            "selected_height": 100, "m5": { "phase": "ready", "required": true, "height": 90, "verified_height": 100, "kernels": 5, "sum_height": 100,
            "carried_excess_height": 100, "sum_status": "verified", "sum_hash": hash, "selected_hash": hash } } });
        let see = |point: &Value| ask("point.view", json!({ "checkpoint": point })).unwrap_or(Value::Null);
        assert_eq!((&see(&point)["height"], &see(&point)["waits"]), (&json!(90), &Value::Null));
        point["gpu_point"]["m5"]["sum_status"] = json!("waiting");
        assert_eq!((&see(&point)["height"], &see(&point)["proof"]), (&Value::Null, &json!(90)));
        point["gpu_point"] = json!({ "state": "catching_up", "waiting_height": 90 });
        assert_eq!((&see(&point)["proof"], &see(&point)["waits"], &see(&point)["waits_height"]), (&Value::Null, &json!("waiting_headers"), &json!(90)));
    }

    #[test]
    fn an_old_starting_point_is_told_by_the_chain() {
        let see = |origin: &str, start: u64| ask("point.view", json!({ "checkpoint": { "origin": origin },
            "status": { "chain": { "phase": "ready", "problem": format!("headers verified to 100000, starting point ({start})") } } })).unwrap_or(Value::Null)["old"].clone();
        assert_eq!((see("release", 10_000), see("release", 90_000), see("file", 10_000)), (json!(90_000), Value::Null, Value::Null));
    }
}
