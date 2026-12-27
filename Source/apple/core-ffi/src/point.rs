//! The proofs the wallet's chain rests on: what can be saved of them, a set of
//! public files brought back, and giving them out. Only the wallet checks a
//! proof; here are the names of files, their sizes and what an answer says.

use crate::calls::{flag, text, Answer};
use crate::place::path;
use fly_ui_rules::coverage::{Bundle, Coverage, Stage};
use serde_json::{json, Map, Value};
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};

const HEADERS: u64 = 1;
const KERNELS: u64 = 2;
const RANGES: u64 = 4;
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
        *height > 0 && field(point, "/export_reason").is_empty() && field(point, "/export_kind") == "gspoint"
            && field(point, "/gpu_point/state") == "current" && number(point, "/gpu_point/proof_height") == Some(*height)
    });
    let state = field(point, "/gpu_point/state");
    let proof = number(point, "/gpu_point/proof_height").filter(|_| matches!(state, "current" | "advancing" | "rebasing" | "checking"));
    let transfer = field(point, "/transfer/state");
    let own = matches!(field(point, "/origin"), "release" | "own");
    let waypoint = Some(field(point, "/waypoint")).filter(|word| matches!(*word, "waiting" | "matched" | "conflict"));
    json!({
        "height": height,
        "pair": height.zip(coverage.as_ref()).is_some_and(|(height, proofs)| proofs.legacy_export(height)),
        "history": height.and(coverage.as_ref()).and_then(Coverage::history_export),
        "ranges": height.is_some() && coverage.as_ref().is_some_and(Coverage::range_export),
        "proof": proof, "matched": proof.is_some() && state != "checking",
        "waypoint": waypoint, "waypoint_height": waypoint.and_then(|_| number(point, "/waypoint_height")),
        "can_decline": matches!(transfer, "preparing" | "retry"), "can_retry": transfer == "retry",
        "retired": Some(field(point, "/retired_points")).filter(|path| !path.is_empty()),
        "old": gap(args.get("status").unwrap_or(&nothing)).filter(|gap| own && *gap > POINT_OLD),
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

struct Selection { height: u64, testnet: bool, history: bool, files: u64 }

impl Selection {
    fn read(args: &Value) -> Result<Self, &'static str> {
        let files = args.get("files").and_then(Value::as_u64).filter(|files| (1..=7).contains(files)).ok_or("bad_call")?;
        let height = args.get("height").and_then(Value::as_u64).filter(|height| *height > 0).ok_or("bad_call")?;
        let testnet = match text(args, "network")? { "main" => false, "test" => true, _ => return Err("bad_call") };
        let history = flag(args, "history") && files != HEADERS;
        if testnet && history { return Err("bad_call"); }
        Ok(Self { height, testnet, history, files })
    }
    fn kind(&self) -> &'static str { if self.files == HEADERS { "gspoint" } else if self.history { "gspair51" } else { "gspair" } }
    fn both(&self) -> bool { self.history && self.files & KERNELS != 0 }
    fn stem(&self) -> String { format!("GrinSight-{}-{}", if self.testnet { "Testnet" } else { "Mainnet" }, self.height) }

    /// The files of one verified snapshot, and which of them were asked for.
    fn parts(&self) -> Vec<(&'static str, &'static str, bool)> {
        let kernels = self.files & KERNELS != 0;
        let mut parts = vec![("file_path", "gsz", self.files & HEADERS != 0)];
        match self.kind() {
            "gspair" => parts.push(("kernel_path", "gskpoint", kernels)),
            "gspair51" => parts.push(("kernel_path", "gsk51", kernels)),
            _ => {}
        }
        if self.both() { parts.push(("m5_path", "gskpoint", true)); }
        if self.files & RANGES != 0 { parts.push(("range_path", "gsrpoint", true)); }
        parts
    }
}

/// A new folder inside `folder`, and what to ask the wallet to write into it.
fn export(args: &Value) -> Answer {
    let selection = Selection::read(args)?;
    let folder = tempfile::Builder::new().prefix(&format!("{}-", selection.stem())).tempdir_in(path(args, "folder")?).map_err(|_| "folder")?;
    let mut request = Map::from_iter([("expected_height".into(), json!(selection.height)), ("expected_kind".into(), json!(selection.kind()))]);
    for (key, ending, _) in selection.parts() {
        let file = folder.path().join(format!("{}.{ending}", selection.stem()));
        request.insert(key.into(), json!(file.to_str().ok_or("folder")?));
    }
    Ok(json!({ "folder": folder.keep(), "request": request }))
}

/// `answer`: what the wallet said, null for a refusal. A partial or a wrong
/// export leaves nothing behind.
fn exported(args: &Value) -> Answer {
    let selection = Selection::read(args)?;
    let folder = path(args, "folder")?;
    let named = folder.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&format!("{}-", selection.stem())));
    if !named { return Err("bad_call"); }
    let files: Vec<(PathBuf, &str, bool)> = selection.parts().into_iter()
        .map(|(_, ending, wanted)| (folder.join(format!("{}.{ending}", selection.stem())), ending, wanted)).collect();
    let said = args.get("answer").unwrap_or(&Value::Null);
    let whole = flag(said, "exported") && field(said, "/kind") == selection.kind() && number(said, "/height") == Some(selection.height)
        && (!selection.both() || flag(said, "m5_exported")) && (selection.files & RANGES == 0 || flag(said, "range_exported"))
        && files.iter().all(|(file, ending, _)| fits(file, ending));
    let kept = whole && files.iter().filter(|(_, _, wanted)| !wanted).all(|(file, ..)| std::fs::remove_file(file).is_ok());
    if kept { return Ok(json!(folder)); }
    for (file, ..) in &files { let _ = std::fs::remove_file(file); }
    let _ = std::fs::remove_dir(&folder);
    Err("not_exported")
}

/// The most a public file of a proof may hold.
fn max_bytes(ending: &str) -> Option<u64> {
    match ending {
        "gsz" => Some(2_163_106),
        "gskpoint" => Some(2_099_471),
        "gsk51" => Some(20 + 488 + 2 * 2_097_152),
        "gsrpoint" => Some(16 + 8 + 328 + (2 << 20) + 160 + 3 * 64 * 32 + (16 << 20)),
        _ => None,
    }
}

fn is(file: &Path, ending: &str) -> bool { file.extension().is_some_and(|actual| actual.eq_ignore_ascii_case(ending)) }

fn fits(file: &Path, ending: &str) -> bool {
    file.is_absolute() && !file.components().any(|part| part == Component::ParentDir) && is(file, ending)
        && max_bytes(ending).is_some_and(|max| file.symlink_metadata().is_ok_and(|meta| meta.is_file() && (1..=max).contains(&meta.len())))
}

/// `files`: one file of a complete set, whose others lie beside it, or the two
/// of a pair. Gives the request for the wallet, which alone checks them.
fn candidate(args: &Value) -> Answer {
    let files: Vec<PathBuf> = args.get("files").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
    if flag(args, "bundle") {
        let [one] = files.as_slice() else { return Err("incomplete") };
        let part = |ending: &str| Some(one.with_extension(ending)).filter(|file| fits(file, ending));
        if !["gsz", "gsk51", "gskpoint", "gsrpoint"].iter().any(|ending| is(one, ending)) { return Err("incomplete"); }
        let (Some(headers), Some(history), Some(kernels), Some(ranges)) = (part("gsz"), part("gsk51"), part("gskpoint"), part("gsrpoint")) else { return Err("incomplete") };
        return Ok(json!({ "file_path": headers, "kernel_path": history, "expected_kind": "gspair51", "m5_path": kernels, "range_path": ranges }));
    }
    let find = |ending: &str| files.iter().find(|file| fits(file, ending));
    match (files.len(), find("gsz"), find("gsk51")) {
        (2, Some(headers), Some(history)) => Ok(json!({ "file_path": headers, "kernel_path": history, "expected_kind": "gspair51" })),
        _ => Err("pair"),
    }
}

/// The block of the set the wallet took. Anything less than the whole answer
/// is not a yes.
fn imported(args: &Value) -> Answer {
    let said = args.get("answer").ok_or("bad_call")?;
    let whole = flag(said, "imported") && field(said, "/kind") == "gspair51" && flag(said, "bundle_imported") == flag(args, "bundle")
        && field(said, "/hash").len() == 64 && field(said, "/hash").bytes().all(|b| b.is_ascii_hexdigit());
    number(said, "/height").filter(|height| whole && *height > 0).map(|height| json!(height)).ok_or("unconfirmed")
}

fn endpoint(raw: &str) -> bool {
    let Ok(addr) = raw.parse::<SocketAddr>() else { return false };
    let ip = addr.ip().to_canonical();
    addr.port() >= 1024 && !raw.contains('%') && !ip.is_unspecified() && !ip.is_multicast() && !matches!(ip, IpAddr::V4(v) if v.is_broadcast())
}

/// Why the range proof is not in use, by a code of this window. Nothing the
/// worker or a source wrote is shown.
fn range_issue(reason: &str, detail: &str) -> Option<&'static str> {
    Some(match reason {
        "" => return None,
        "m6_missing" => "missing", "m6_network" => "network", "m6_timeout" => "timeout", "m6_storage" => "storage",
        "m6_rejected" => match detail {
            "m6_branch" | "m6_header_roots" | "m6_bitmap" => "chain",
            "m6_before_archive" => "before_archive",
            "m6_bitmap_unavailable" => "bitmap",
            "m6_waiting_blocks" | "m6_headers" | "m6_unavailable" => "retry",
            _ => "failed",
        },
        _ => "unknown",
    })
}

const PHASES: &[&str] = &["lan_failed", "lan_expired", "lan_live", "history_unavailable", "m6_waiting", "m6_applied", "m6_rejected", "idle", "search", "received", "verified",
    "linked", "applied", "clock", "storage", "wrong_network", "program", "framing", "digest", "metadata", "boundary", "proof_m3", "proof_m5", "proof_m51", "history_required",
    "proof_m6", "m6_invalid", "verification", "incomplete", "proof", "invalid", "no_source", "old", "conflict", "import", "network", "configuration", "busy"];
const CALM: &[&str] = &["lan_expired", "lan_live", "m6_waiting", "m6_applied", "idle", "search", "received", "verified", "linked", "applied", "old", "import"];

fn known(code: &str) -> &str { if PHASES.contains(&code) { code } else { "unknown" } }

/// The state of giving the public proofs out.
fn share(data: &Value) -> Option<Value> {
    let (main, tor, serving) = (data.get("main")?.as_bool()?, data.get("tor")?.as_bool()?, data.get("serving")?.as_bool()?);
    let phase = known(data.get("phase")?.as_str()?);
    let mode = match data.get("mode")?.as_str()? { "local" => "local", "share" => "share", "lan" => "lan", _ => return None };
    let count = |key: &str| data.get(key).and_then(Value::as_u64);
    let issue = range_issue(field(data, "/m6_reason"), field(data, "/m6_detail"));
    let bundle = Bundle::read(data);
    let stage = bundle.as_ref().map(|set| match set.stage {
        Stage::Received => "received", Stage::Verified => "verified", Stage::Waiting => "waiting", Stage::Applied => "applied", Stage::Rejected => "rejected",
    });
    let why = bundle.as_ref().map(|set| match set.reason.as_str() {
        "" => "",
        known @ ("m6_before_archive" | "m6_bitmap_unavailable" | "m6_bitmap" | "m6_branch" | "m6_header_roots" | "m6_headers" | "m6_waiting_blocks" | "m6_unavailable"
            | "m6_storage" | "conflict" | "history_unavailable" | "storage" | "history_required" | "metadata" | "proof_m3" | "proof_m5" | "proof_m51" | "proof_m6") => known,
        "m6_invalid" | "m6_rejected" => "proof_m6",
        _ => "other",
    }.to_owned());
    // the address of this device on its own network, and nothing else
    let lan = field(data, "/lan_address").parse::<SocketAddr>().ok()
        .filter(|addr| matches!(addr.ip(), IpAddr::V4(ip) if ip.is_private()) && addr.port() >= 1024).map(|addr| addr.to_string());
    let needed = count("kernel_history_needed").filter(|height| *height > 0);
    Some(json!({
        "main": main, "tor": tor, "serving": serving, "mode": mode, "phase": phase, "issue": issue,
        "bundle": stage, "bundle_why": why, "bundle_height": bundle.as_ref().and_then(Bundle::active_height), "needed": needed,
        "warns": issue.is_some() || needed.is_some() || stage == Some("rejected") || !CALM.contains(&phase),
        "can_lan": !tor && main && flag(data, "can_lan"), "can_share": !tor && flag(data, "can_share"), "lan": lan, "shares_ranges": serving && flag(data, "sharing_m6"),
        "candidate": count("candidate"), "source": match field(data, "/source") { "local" => "local", "peer" => "peer", _ => "" },
        "height": count("height"), "history": count("kernel_history_height"), "ranges": count("m6_height"), "archive": count("archive"), "tip": count("tip"),
        "hash": Some(field(data, "/hash")).filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "checked": count("checked").filter(|at| *at > 0), "received": count("received"), "sent": count("sent"),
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
        let asked = json!({ "height": 7, "network": "main", "history": true, "files": 3, "folder": root.path() });
        let run = |answer: Value, write: bool| -> Result<(PathBuf, Answer), Box<dyn std::error::Error>> {
            let plan = ask("point.export", asked.clone())?;
            assert_eq!((&plan["request"]["expected_kind"], plan["request"].get("range_path")), (&json!("gspair51"), None));
            for key in ["file_path", "kernel_path", "m5_path"] {
                if write { std::fs::write(plan["request"][key].as_str().ok_or("path")?, b"x")?; }
            }
            let folder = PathBuf::from(plan["folder"].as_str().ok_or("folder")?);
            let mut done = asked.clone();
            done["folder"] = plan["folder"].clone();
            done["answer"] = answer;
            Ok((folder, ask("point.exported", done)))
        };
        let whole = json!({ "exported": true, "kind": "gspair51", "height": 7, "m5_exported": true });
        let (folder, kept) = run(whole.clone(), true)?;
        assert!(kept.is_ok() && folder.join("GrinSight-Mainnet-7.gskpoint").is_file());
        for (answer, write) in [(Value::Null, true), (whole.clone(), false), (json!({ "exported": true, "kind": "gspoint", "height": 7 }), true)] {
            let (folder, kept) = run(answer, write)?;
            assert!(kept == Err("not_exported") && !folder.exists(), "nothing half done stays");
        }
        assert_eq!(ask("point.exported", json!({ "height": 7, "network": "main", "files": 1, "folder": root.path(), "answer": whole })), Err("bad_call"), "only its own folder");
        Ok(())
    }

    #[test]
    fn a_set_is_four_files_of_one_name() -> Res {
        let root = tempfile::tempdir()?;
        let file = |ending: &str| root.path().join(format!("a.{ending}"));
        for ending in ["gsz", "gsk51", "gskpoint"] { std::fs::write(file(ending), b"x")?; }
        assert_eq!(ask("point.candidate", json!({ "bundle": true, "files": [file("gsz")] })), Err("incomplete"));
        std::fs::write(file("gsrpoint"), b"x")?;
        assert_eq!(ask("point.candidate", json!({ "bundle": true, "files": [file("gskpoint")] }))?["range_path"], json!(file("gsrpoint")));
        assert_eq!(ask("point.candidate", json!({ "files": [file("gsk51"), file("gsz")] }))?["file_path"], json!(file("gsz")));
        assert_eq!(ask("point.candidate", json!({ "files": [file("gsz"), file("gsz")] })), Err("pair"));
        let said = json!({ "imported": true, "kind": "gspair51", "bundle_imported": true, "height": 7, "hash": "ab".repeat(32) });
        assert_eq!(ask("point.imported", json!({ "bundle": true, "answer": said })), Ok(json!(7)));
        assert_eq!(ask("point.imported", json!({ "bundle": false, "answer": said })), Err("unconfirmed"));
        Ok(())
    }

    #[test]
    fn a_worker_word_never_reaches_the_window() {
        let state = |more: Value| {
            let mut data = json!({ "main": true, "tor": false, "serving": true, "mode": "lan", "phase": "/home/me/secret", "can_share": true, "can_lan": true });
            if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) { data.extend(more.clone()); }
            ask("point.share", json!({ "answer": data })).unwrap_or(Value::Null)
        };
        let odd = state(json!({ "m6_reason": "private.example", "lan_address": "8.8.8.8:3000", "bundle_status": "waiting", "bundle_reason": "private.example" }));
        assert_eq!((&odd["phase"], &odd["issue"], &odd["lan"], &odd["bundle_why"]), (&json!("unknown"), &json!("unknown"), &Value::Null, &json!("other")));
        assert_eq!(state(json!({ "tor": true, "lan_address": "192.168.1.5:3000" }))["can_share"], json!(false));
        assert_eq!(ask("point.share", json!({ "answer": { "main": true } })), Err("unavailable"));
        let open = |text: &str| ask("point.listen", json!({ "text": text }));
        assert_eq!((open("192.168.1.5:30444"), open("0.0.0.0:30444"), open("192.168.1.5:80")), (Ok(json!(true)), Ok(json!(false)), Ok(json!(false))));
    }

    #[test]
    fn an_old_starting_point_is_told_by_the_chain() {
        let see = |origin: &str, start: u64| ask("point.view", json!({ "checkpoint": { "origin": origin },
            "status": { "chain": { "phase": "ready", "problem": format!("headers verified to 100000, starting point ({start})") } } })).unwrap_or(Value::Null)["old"].clone();
        assert_eq!((see("release", 10_000), see("release", 90_000), see("file", 10_000)), (json!(90_000), Value::Null, Value::Null));
    }
}
