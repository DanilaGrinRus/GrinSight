//! The notice of a new version: `release_news.rs` of the Slint window, over
//! the same files, so that a choice made in one window holds in the other.
//!
//! It is a message and a link; a package is downloaded only when the owner
//! asks for it (`download.rs`). Only the chain helper
//! touches the network, on the route chosen for the wallet: a wallet set to
//! Tor never asks directly, whatever happens to Tor.

use crate::calls::{flag, text, Answer};
use crate::helper;
use fly_update::version;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const PERIOD: Duration = Duration::from_secs(24 * 60 * 60);
const DEADLINE: Duration = Duration::from_secs(110);
/// How soon the disk is asked again whether a question is due, when it was not.
const RECHECK: Duration = Duration::from_secs(10 * 60);
const PAGE: &str = "https://github.com/DanilaGrinRus/GrinSight/releases/tag/v";

/// Moves on with every lock and every change of the route or of the choice: a
/// question started before that has no answer.
static TICKET: AtomicU64 = AtomicU64::new(0);
/// Until then the disk is not asked again.
static WAIT: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "news" => news(args),
        "enable" => {
            stop();
            save_choice(&folder(args)?, flag(args, "on")).map_err(|_| "not_saved")?;
            news(args)
        }
        "dismiss" => {
            let latest = text(args, "version")?;
            version(latest).ok_or("bad_call")?;
            fs::write(folder(args)?.join(format!("dismissed-{latest}")), []).map_err(|_| "not_saved")?;
            news(args)
        }
        "ask" => ask(args),
        "stop" => {
            stop();
            Ok(Value::Null)
        }
        "download" => crate::download::start(args),
        "download_state" => crate::download::state(),
        "download_stop" => {
            crate::download::stop();
            Ok(Value::Null)
        }
        "downloaded" => crate::download::checked(),
        _ => Err("unknown_call"),
    }
}

fn stop() {
    // a download never goes on over a route that was left
    crate::download::stop();
    TICKET.fetch_add(1, Ordering::SeqCst);
    // a new choice is looked up on disk at once
    if let Ok(mut wait) = WAIT.lock() { *wait = None; }
}

fn folder(args: &Value) -> Result<PathBuf, &'static str> { Ok(crate::place::settings_folder(args)?.join("release-check")) }

/// Off by itself for a wallet that takes only payments over Tor: such a wallet
/// must not ask GitHub without a word of the owner.
fn on_by_default(args: &Value) -> bool { args.get("profile").and_then(Value::as_u64) != Some(2) }

fn allowed(dir: &Path, default_on: bool) -> bool {
    match fs::File::open(dir.join("preference")) {
        Ok(file) => {
            let mut choice = String::new();
            file.take(5).read_to_string(&mut choice).is_ok() && choice == "on\n"
        }
        Err(error) => default_on && error.kind() == ErrorKind::NotFound && matches!(dir.join("disabled").try_exists(), Ok(false)),
    }
}

fn save_choice(dir: &Path, on: bool) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let dir = crate::replace_settings(&dir.join("preference"), if on { "on\n" } else { "off\n" })?;
    crate::sync_settings_directory(&dir)
}

fn read_latest(dir: &Path) -> Option<String> {
    let mut stored = String::new();
    fs::File::open(dir.join("latest")).ok()?.take(33).read_to_string(&mut stored).ok()?;
    version(&stored)?;
    Some(stored)
}

/// The helper's answer is untrusted: only a well-formed version is kept.
fn accept(dir: &Path, reply: &str) -> bool { version(reply).is_some() && fs::write(dir.join("latest"), reply).is_ok() }

fn visible(dir: &Path, latest: &str, current: &str) -> bool {
    matches!((version(latest), version(current)), (Some(a), Some(b)) if a > b)
        && matches!(dir.join(format!("dismissed-{latest}")).try_exists(), Ok(false))
}

/// `current`: this program's version. `version` is empty when there is nothing
/// to say; `page` is the page of that release, or of this one.
fn news(args: &Value) -> Answer {
    let (dir, current) = (folder(args)?, text(args, "current")?);
    let enabled = allowed(&dir, on_by_default(args));
    let shown = read_latest(&dir).filter(|latest| enabled && visible(&dir, latest, current));
    let page = version(current).map(|_| format!("{PAGE}{}", shown.as_deref().unwrap_or(current)));
    Ok(json!({ "enabled": enabled, "version": shown.unwrap_or_default(), "page": page }))
}

fn due(dir: &Path, now: SystemTime) -> bool {
    match fs::metadata(dir.join("last-attempt")).and_then(|m| m.modified()) {
        Ok(time) => now.duration_since(time).map_or(true, |age| age >= PERIOD),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

/// Two windows with the same settings must not both ask in one period.
fn claim(dir: &Path, default_on: bool) -> std::io::Result<bool> {
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(dir.join("poll-lock"))?;
    if lock.try_lock().is_err() || !allowed(dir, default_on) || !due(dir, SystemTime::now()) { return Ok(false); }
    fs::write(dir.join("last-attempt"), [])?;
    Ok(true)
}

/// Without the last word the helper asks through Tor and has no other way;
/// `direct` is added only for a wallet set to a direct connection.
fn order(state: &Path, bridges: &Path, direct: bool) -> Vec<OsString> {
    let mut order: Vec<OsString> = vec!["latest-stable-release".into(), state.into(), bridges.into()];
    if direct { order.push("direct".into()); }
    order
}

/// Starts one question in the background when it is due. The window calls
/// this only for an open wallet that is verified up to the tip and has a route;
/// `way` and `bridges` are that route.
fn ask(args: &Value) -> Answer {
    let direct = match text(args, "way")? { "pending" | "" => return Err("bad_call"), way => way == "direct" };
    let (dir, chain, bridges) = (folder(args)?, crate::place::path(args, "chain")?, text(args, "bridges")?.to_owned());
    let now = Instant::now();
    {
        let mut wait = WAIT.lock().map_err(|_| "internal")?;
        if wait.is_some_and(|until| now < until) { return Ok(json!(false)); }
        let claimed = matches!(claim(&dir, on_by_default(args)), Ok(true));
        *wait = now.checked_add(if claimed { PERIOD } else { RECHECK });
        if !claimed { return Ok(json!(false)); }
    }
    let ticket = TICKET.load(Ordering::SeqCst);
    let state = crate::place::settings_folder(args)?.join("release-tor");
    let active = move || TICKET.load(Ordering::SeqCst) == ticket;
    std::thread::Builder::new().name("release-notice".into()).spawn(move || {
        let Ok(file) = tempfile::NamedTempFile::new_in(&dir) else { return };
        if fs::write(file.path(), bridges.as_bytes()).is_err() || helper::private_dirs(&state).is_err() { return; }
        let reply = helper::reply(&chain, &order(&state, file.path(), direct), DEADLINE, &|| !active());
        if let Ok((true, raw, _)) = reply {
            let tag = raw.strip_suffix('\n').map(|tag| tag.trim_end_matches('\r'));
            if active() { let _ = tag.is_some_and(|tag| accept(&dir, tag)); }
        }
    }).map_err(|_| "internal")?;
    Ok(json!(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask as call;

    #[test]
    fn a_newer_version_is_said_until_it_is_dismissed() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        let dir = root.path().join("release-check");
        fs::create_dir_all(&dir)?;
        let ask = |name: &str, more: Value| {
            let mut args = json!({"first": first, "current": "0.6.5", "profile": 0});
            if let (Some(args), Some(more)) = (args.as_object_mut(), more.as_object()) { args.extend(more.clone()); }
            call(name, args)
        };
        assert_eq!(ask("release.news", json!({}))?["version"], "");
        for old in ["0.6.5", "0.6.4", "0.6.6\n", "0.6.6-beta", "0.06.6"] {
            fs::write(dir.join("latest"), old)?;
            assert_eq!(ask("release.news", json!({}))?["version"], "", "{old}");
        }
        let trial = |latest: &str| -> Result<Value, Box<dyn std::error::Error>> {
            fs::write(dir.join("latest"), latest)?;
            Ok(ask("release.news", json!({"current": "0.6.5T"}))?["version"].clone())
        };
        assert_eq!((trial("0.6.5")?, trial("0.6.5T")?, trial("0.6.6")?), (json!(""), json!(""), json!("0.6.6")));
        assert!(accept(&dir, "0.6.5A") && !accept(&dir, "0.7/../x"));
        let news = ask("release.news", json!({}))?;
        assert_eq!((news["version"].as_str(), news["page"].as_str()), (Some("0.6.5A"), Some("https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5A")));
        assert_eq!(ask("release.enable", json!({"on": false}))?, json!({"enabled": false, "version": "", "page": "https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5"}));
        assert_eq!(ask("release.enable", json!({"on": true}))?["version"], "0.6.5A");
        assert_eq!(ask("release.dismiss", json!({"version": "0.6.5A"}))?["version"], "");
        assert_eq!(ask("release.dismiss", json!({"version": "../x"})), Err("bad_call"));
        Ok(())
    }

    #[test]
    fn a_wallet_with_only_payments_over_tor_is_silent_until_told() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(!on_by_default(&json!({"profile": 2})) && on_by_default(&json!({"profile": 1})));
        assert!(!allowed(dir.path(), false) && allowed(dir.path(), true));
        assert!(!claim(dir.path(), false)?, "nothing is asked");
        save_choice(dir.path(), true)?;
        assert!(allowed(dir.path(), false), "an explicit choice wins");
        assert!(claim(dir.path(), false)?);
        assert!(!claim(dir.path(), false)?, "once a day");
        Ok(())
    }

    #[test]
    fn a_wallet_on_tor_never_asks_directly() {
        let words = |direct| order(Path::new("s"), Path::new("b"), direct).iter().any(|word| word == "direct");
        assert!(words(true) && !words(false));
        assert_eq!(call("release.ask", json!({"way": "pending"})), Err("bad_call"));
    }
}
