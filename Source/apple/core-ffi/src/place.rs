//! Where the wallet's files are and how its process is started, by the very
//! files the Slint window uses (`app_layout.rs`, `wallets.rs`). Nothing here
//! opens a wallet, reads a key or talks to the network.

use crate::calls::{flag, text, Answer};
use crate::{app_layout, wallets};
use fly_ui_rules::launch::chosen_args;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The relay a copy uses for messages until the owner picks another.
const DEFAULT_RELAY: &str = "wss://relay.floonet.dev";
const BRIDGES: &str = "tor-bridges.txt";
pub(crate) const SETTINGS: &str = "ui.txt";
/// What this window may write among the settings it shares with the other one.
const SHARED: &[&str] = &["lang", "tint", "look", "received", "gather", "delivery", "auto-finalize-contacts", "notices", "tor", "nostr", "direct", "view", "welcome", "tor_blocked", "tor_everything", "bridge_download", "first-steps", "till", "miner", "miner-least", "miner-rig", "other-coins"];
/// Kept inside the wallet's own folder, once it is open.
const PERSONAL: &[&str] = &["history-hidden", "copy-checked", "card-name", "card-name-ask", "ip-notice", "system-notices", "tor-looking"];
/// The reminder of a password change whose answer was lost.
const PASSWORD_MARK: &str = "password-change-pending";

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "open" => open(args),
        "container" => container(args),
        // the choice of another folder is given up; no folder is touched
        "reset_choice" => app_layout::ProfileSearch::reset_choice(std::env::consts::OS).map(|()| Value::Null).map_err(|_| "not_saved"),
        "wallets" => wallet_list(args),
        "choose" => {
            wallets::choose(&first(args)?, slot(args)?).map_err(|_| "not_saved")?;
            wallet_list(args)
        }
        // the wallets a clean installation put aside
        "archived" => Ok(archived(&first(args)?)),
        "bring_back" => bring_back(args),
        // wallets of other installations, and one of them moved in or chosen
        "search" => search(args),
        "take" => take(args),
        "name" => {
            wallets::rename(&first(args)?, slot(args)?, text(args, "name")?).map_err(|_| "not_saved")?;
            wallet_list(args)
        }
        "launch" => launch(args),
        "settings" => settings(&settings_file(&first(args)?)?, args, SHARED),
        "personal" => settings(&personal_file(args)?, args, PERSONAL),
        "password_mark" => password_mark(args),
        _ => Err("unknown_call"),
    }
}

pub(crate) fn path(args: &Value, key: &str) -> Result<PathBuf, &'static str> {
    let path = PathBuf::from(text(args, key)?);
    if path.is_absolute() { Ok(path) } else { Err("bad_call") }
}

fn first(args: &Value) -> Result<PathBuf, &'static str> { path(args, "first") }

fn slot(args: &Value) -> Result<u32, &'static str> {
    args.get("number").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=wallets::MOST).contains(n)).ok_or("bad_call")
}

fn shown(path: &Path) -> String { path.to_string_lossy().into_owned() }

/// The arguments for everything switched on, from the programs that are there.
fn base_args(programs: &Path, profile: &Path, guard: &app_layout::GuardRoots) -> Result<(PathBuf, Vec<String>), &'static str> {
    let program = |name: &str| {
        let file = programs.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        file.is_file().then_some(file)
    };
    Ok((program("grinsight-host").ok_or("no_host")?, helper_args(program, profile, guard)))
}

/// The helpers the wallet process starts, by the flag it is told each with.
const HELPERS: [(&str, &str); 3] = [("--chain", "grinsight-chain"), ("--onion", "grinsight-onion"), ("--transport", "grinsight-mailbox")];

fn helper_args(program: impl Fn(&str) -> Option<PathBuf>, profile: &Path, guard: &app_layout::GuardRoots) -> Vec<String> {
    let mut args = vec!["--profile".to_string(), shown(profile)];
    for (flag, name) in HELPERS {
        if let Some(file) = program(name) { args.extend([flag.to_string(), shown(&file)]); }
    }
    if args.iter().any(|a| a == "--transport") { args.extend(["--relay".to_string(), DEFAULT_RELAY.to_string()]); }
    args.extend(["--guard-dir".to_string(), shown(&guard.primary)]);
    if let Some(previous) = &guard.previous {
        args.extend(["--previous-guard-dir".to_string(), shown(previous)]);
    }
    args
}

/// `programs`: the folder with the wallet's programs. Decides where the
/// profile and the guard live, before anything is read or started.
/// `usual`: as if no other folder had been chosen. When the chosen one is gone
/// the search starts from there.
fn open(args: &Value) -> Answer {
    let programs = path(args, "programs")?;
    let os = std::env::consts::OS;
    let layout = app_layout::desktop(os, true, None).map_err(|_| "layout")?;
    let mut profile = layout.data.ok_or("layout")?.join("profile");
    let mut guard = layout.guard;
    // a folder of wallets the owner brought in and chose in the other window
    if !flag(args, "usual") {
        if let Some(selected) = app_layout::ProfileSearch::remembered(os).map_err(|_| "profile_choice")? {
            profile = selected.profile;
            guard = selected.guard;
        }
    }
    let (host, base) = base_args(&programs, &profile, &guard)?;
    Ok(json!({
        "host": shown(&host), "base": base, "first": shown(&profile), "number": wallets::chosen(&profile),
        "folder": profile.parent().map(shown),
        "notice": layout.notice.map(|notice| match notice {
            app_layout::Notice::Occupied => "occupied",
            app_layout::Notice::Deferred => "deferred",
            app_layout::Notice::SharedGuards => "shared_guards",
        }),
    }))
}

/// The place inside the container a phone gives the program: `folder` is a
/// folder of it kept out of backups. Nothing is searched for or moved, and the
/// wallet and its helpers are the ones built into the program. The guard is
/// bound to the device's key, which is the first line the host is given.
fn container(args: &Value) -> Answer {
    let folder = path(args, "folder")?;
    let programs = path(args, "programs")?;
    // the wallet is a part of the program that carries its helpers: there is no
    // file to look for, and one helper missing means it was put together wrong
    if !HELPERS.iter().all(|(_, name)| crate::helper::is_built_in(&programs.join(name))) { return Err("no_host"); }
    let profile = folder.join("profile");
    let mut base = helper_args(|name| Some(programs.join(name)), &profile, &app_layout::GuardRoots::single(folder.join("guard")));
    base.push("--device-key-stdin".into());
    Ok(json!({ "host": shown(&programs.join("grinsight-host")), "base": base, "first": shown(&profile), "number": wallets::chosen(&profile), "folder": shown(&folder), "notice": null }))
}

fn wallet_list(args: &Value) -> Answer {
    let first = first(args)?;
    let names = wallets::names(&first);
    let list: Vec<Value> = wallets::list(&first).into_iter().map(|slot| json!({
        "number": slot.number, "network": slot.network, "name": names.get(&slot.number),
    })).collect();
    Ok(json!({ "chosen": wallets::chosen(&first), "wallets": list, "free": wallets::free(&first) }))
}

fn archived(first: &Path) -> Value {
    Value::Array(wallets::archived(first).into_iter().map(|wallet| json!({
        "path": shown(&wallet.path), "network": wallet.network, "changed": wallet.changed, "archive": wallet.archive,
    })).collect())
}

/// `paths`: the ones the owner ticked in the list. Each is renamed into the
/// next free place; nothing is copied, and one that cannot be stays there.
fn bring_back(args: &Value) -> Answer {
    let first = first(args)?;
    let offered = wallets::archived(&first);
    let (mut brought, mut failed) = (0_u64, 0_u64);
    for path in args.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let known = offered.iter().find(|wallet| wallet.path == Path::new(path));
        if known.is_some_and(|wallet| wallets::bring_back(&first, &wallet.path).is_ok()) { brought = brought.saturating_add(1); } else { failed = failed.saturating_add(1); }
    }
    Ok(json!({ "brought": brought, "failed": failed, "left": archived(&first) }))
}

fn discover(args: &Value) -> Result<app_layout::ProfileSearch, &'static str> {
    let first = first(args)?;
    app_layout::ProfileSearch::discover(std::env::consts::OS, first.parent()).map_err(|_| "search")
}

fn search(args: &Value) -> Answer {
    use app_layout::profile_collection::ProfileStatus as Status;
    let here = first(args)?.parent().map(Path::to_path_buf);
    Ok(Value::Array(discover(args)?.candidates.iter().map(|found| json!({
        "path": shown(&found.data), "network": found.network, "current": here.as_ref() == Some(&found.data),
        "state": match found.status {
            Status::Ready => "ready", Status::Collected => "collected", Status::GuardMissing => "guard_missing",
            Status::Ambiguous => "ambiguous", Status::Unavailable => "unavailable",
        },
    })).collect()))
}

/// Looks again and takes the folder the owner chose by its path, so that a
/// folder which changed meanwhile is judged anew. No wallet process may run.
fn take(args: &Value) -> Answer {
    let wanted = path(args, "path")?;
    let search = discover(args)?;
    let index = search.candidates.iter().position(|found| found.data == wanted).ok_or("search_again")?;
    let moved = args.get("move").and_then(Value::as_bool) == Some(true);
    let refused = |error: io::Error| if error.kind() == io::ErrorKind::WouldBlock { "other_copy" } else { "search_again" };
    let selected = if moved { search.collect(index) } else { search.select(index) }.map_err(refused)?;
    // the first wallet of that folder; a number saved on an earlier visit must not win
    wallets::choose(&selected.profile, 1).map_err(refused)?;
    search.remember(&selected.profile).map_err(refused)?;
    Ok(Value::Null)
}

/// The arguments of the wallet process for one wallet, with the owner's saved
/// choices about the network in them.
fn launch(args: &Value) -> Answer {
    let first = first(args)?;
    let mut base: Vec<String> = args.get("base").and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_owned).collect();
    let profile = wallets::folder(&first, slot(args)?).ok_or("bad_call")?;
    if !wallets::point(&mut base, &profile) { return Err("bad_call"); }
    if let Some(folder) = profile.parent() {
        base.extend(["--tor-bridges".to_string(), shown(&folder.join(BRIDGES))]);
    }
    // wallets made since the last change get the owner's own nodes too
    crate::own_nodes::sync(&profile).map_err(|_| "nodes_unreadable")?;
    // the choices about the network are not guessed: unreadable is said
    let saved = read_settings(&settings_file(&first)?).map_err(|_| "settings_unreadable")?;
    let is = |key: &str, word: &str| lookup(&saved, key) == Some(word);
    Ok(json!({ "args": chosen_args(&base, is("direct", "on"), is("tor", "off"), is("nostr", "off")), "profile": shown(&profile) }))
}

/// The folder of the settings both windows share.
pub(crate) fn settings_folder(args: &Value) -> Result<PathBuf, &'static str> {
    first(args)?.parent().map(Path::to_path_buf).ok_or("bad_call")
}

fn settings_file(first: &Path) -> Result<PathBuf, &'static str> {
    first.parent().map(|dir| dir.join(SETTINGS)).ok_or("bad_call")
}

/// As `profile_settings.rs` of the Slint window has it: the folder is named by
/// the open wallet itself, never by its number.
fn personal_file(args: &Value) -> Result<PathBuf, &'static str> {
    let scope = text(args, "scope")?;
    let id = scope.strip_prefix("ui-").ok_or("bad_call")?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) { return Err("bad_call"); }
    let file = match text(args, "network")? { "main" => "main.txt", "test" => "test.txt", _ => return Err("bad_call") };
    Ok(path(args, "profile")?.join(scope).join(file))
}

pub(crate) fn read_settings(file: &Path) -> io::Result<Vec<String>> {
    match fs::symlink_metadata(file) {
        Ok(meta) if !meta.is_file() || meta.len() > 64 * 1024 => Err(io::ErrorKind::InvalidData.into()),
        Ok(_) => Ok(fs::read_to_string(file)?.lines().map(str::to_owned).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

pub(crate) fn lookup<'a>(lines: &'a [String], key: &str) -> Option<&'a str> {
    // the last line wins, as for the Slint window
    lines.iter().rev().find_map(|line| line.trim().split_once('=').filter(|(name, _)| *name == key).map(|(_, value)| value))
}

/// Reads the settings, and with `set` changes some: a text for a value, null
/// to take it away. Every line this window does not know is kept.
fn settings(file: &Path, args: &Value, known: &[&str]) -> Answer {
    let changes = args.get("set").and_then(Value::as_object);
    let mut lines = read_settings(file).map_err(|_| "settings_unreadable")?;
    if let Some(changes) = changes {
        for (key, value) in changes {
            let fits = value.as_str().is_none_or(|v| v.len() <= 200 && !v.contains(['\n', '\r', '\0']));
            if !known.contains(&key.as_str()) || !(value.is_null() || value.is_string()) || !fits { return Err("bad_call"); }
        }
        lines = write_settings(file, changes).map_err(|e| if e.kind() == io::ErrorKind::WouldBlock { "busy" } else { "not_saved" })?;
    }
    let read: BTreeMap<&str, &str> = known.iter().filter_map(|key| Some((*key, lookup(&lines, key)?))).collect();
    Ok(json!(read))
}

/// The lock both windows take for a change of the files next to the profile.
pub(crate) fn settings_lock(folder: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(folder)?;
    let lock = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(folder.join("ui.lock"))?;
    lock.try_lock().map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
    Ok(lock)
}

/// Under the lock both windows take, against the latest text on disk, whole
/// or not at all.
pub(crate) fn write_settings(file: &Path, changes: &serde_json::Map<String, Value>) -> io::Result<Vec<String>> {
    use io::Write;
    let folder = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let lock = settings_lock(folder)?;
    let mut lines = read_settings(file)?;
    lines.retain(|line| line.trim().split_once('=').is_none_or(|(key, _)| !changes.contains_key(key)));
    lines.extend(changes.iter().filter_map(|(key, value)| Some(format!("{key}={}", value.as_str()?))));
    let mut fresh = tempfile::Builder::new().prefix(".ui-").tempfile_in(folder)?;
    for line in &lines { writeln!(fresh, "{line}")?; }
    fresh.as_file().sync_all()?;
    fresh.persist(file).map_err(|e| e.error)?;
    #[cfg(unix)]
    fs::File::open(folder)?.sync_all()?;
    drop(lock);
    Ok(lines)
}

/// `action`: `begin` before a change of the password, `clear` once its answer
/// is known, `pending` to ask. A lost answer leaves the mark, and the page of
/// the password says to try the new password first.
fn password_mark(args: &Value) -> Answer {
    let profile = path(args, "profile")?;
    let is_file = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    if !is_file(&profile.join("profile.json")) { return Err("no_profile"); }
    let mark = profile.join(PASSWORD_MARK);
    let pending = fs::symlink_metadata(&mark).is_ok_and(|m| m.is_file() && m.len() == 0);
    match text(args, "action")? {
        "pending" => {}
        "begin" => {
            let file = tempfile::NamedTempFile::new_in(&profile).map_err(|_| "not_saved")?;
            file.as_file().sync_all().map_err(|_| "not_saved")?;
            file.persist_noclobber(&mark).map_err(|_| "not_saved")?;
            return Ok(json!(true));
        }
        "clear" => {
            if pending { fs::remove_file(&mark).map_err(|_| "not_saved")?; }
            return Ok(json!(false));
        }
        _ => return Err("bad_call"),
    }
    Ok(json!(pending))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    type Res = Result<(), Box<dyn std::error::Error>>;

    fn wallet(dir: &Path, network: &str) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("profile.json"), format!("{{\"format\":\"grinsight-fly-profile\",\"network\":\"{network}\"}}"))
    }

    #[test]
    fn the_process_is_started_with_what_is_there() -> Res {
        let root = tempfile::tempdir()?;
        let programs = root.path().join("bin");
        fs::create_dir(&programs)?;
        let guard = app_layout::GuardRoots::single(root.path().join("guard"));
        assert_eq!(base_args(&programs, root.path(), &guard).err(), Some("no_host"));
        let add = |name: &str| fs::write(programs.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)), b"");
        add("grinsight-host")?;
        add("grinsight-chain")?;
        let (_, args) = base_args(&programs, &root.path().join("profile"), &guard)?;
        assert!(args.iter().any(|a| a == "--chain") && !args.iter().any(|a| a == "--relay" || a == "--onion"));
        add("grinsight-mailbox")?;
        let (_, args) = base_args(&programs, &root.path().join("profile"), &guard)?;
        assert!(args.windows(2).any(|pair| pair == ["--relay", DEFAULT_RELAY]) && args.iter().any(|a| a == "--guard-dir"));

        let first = root.path().join("profile");
        fs::write(root.path().join("ui.txt"), "tor=off\nnostr=off\n")?;
        let launch = ask("place.launch", json!({"first":first, "number":2, "base":args}))?;
        let said: Vec<&str> = launch["args"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        assert!(said.windows(2).any(|pair| pair[0] == "--profile" && pair[1].ends_with("profile-2")), "{said:?}");
        assert!(said.contains(&"--chain-no-tor") && said.contains(&"--nostr-off") && said.contains(&"--tor-bridges"));
        fs::write(root.path().join("ui.txt"), b"lang=\xff")?;
        assert_eq!(ask("place.launch", json!({"first":first, "number":1, "base":args})), Err("settings_unreadable"));
        assert_eq!(ask("place.launch", json!({"first":first, "number":21, "base":args})), Err("bad_call"));
        assert_eq!(ask("place.launch", json!({"first":"profile", "number":1, "base":args})), Err("bad_call"));
        Ok(())
    }

    #[test]
    fn a_phone_starts_the_programs_built_in_and_asks_for_the_devices_key() -> Res {
        let root = tempfile::tempdir()?;
        let programs = crate::helper::fake::install();
        let place = ask("place.container", json!({"folder": root.path(), "programs": programs}))?;
        let base: Vec<&str> = place["base"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        assert_eq!(base.last(), Some(&"--device-key-stdin"));
        for (flag, name) in [("--chain", "grinsight-chain"), ("--onion", "grinsight-onion"), ("--transport", "grinsight-mailbox")] {
            assert!(base.windows(2).any(|pair| pair[0] == flag && pair[1].ends_with(name)), "{base:?}");
        }
        assert!(base.windows(2).any(|pair| pair[0] == "--guard-dir" && Path::new(pair[1]) == root.path().join("guard")));
        let launch = ask("place.launch", json!({"first": place["first"], "number": 1, "base": base}))?;
        assert!(launch["args"].as_array().is_some_and(|args| args.iter().filter(|arg| *arg == "--device-key-stdin").count() == 1));
        assert_eq!(ask("place.container", json!({"folder": root.path(), "programs": root.path()})), Err("no_host"));
        assert_eq!(ask("place.container", json!({"folder": "data", "programs": programs})), Err("bad_call"));
        Ok(())
    }

    #[test]
    fn the_wallets_and_their_names_are_those_of_the_other_window() -> Res {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        wallet(&first, "main")?;
        wallet(&root.path().join("profile-3"), "test")?;
        let list = ask("place.wallets", json!({"first":first}))?;
        assert_eq!((list["chosen"].as_u64(), list["free"].as_u64(), list["wallets"].as_array().map(Vec::len)), (Some(1), Some(2), Some(2)));
        let list = ask("place.choose", json!({"first":first, "number":3}))?;
        assert_eq!(list["chosen"].as_u64(), Some(3));
        let list = ask("place.name", json!({"first":first, "number":3, "name":" Savings\n"}))?;
        assert_eq!((list["wallets"][1]["name"].as_str(), list["wallets"][1]["network"].as_str()), (Some("Savings"), Some("test")));
        Ok(())
    }

    #[test]
    fn a_change_keeps_what_the_other_window_wrote() -> Res {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        let file = root.path().join("ui.txt");
        fs::write(&file, "home-tiles=1,2,3,4,7,8\nlang=de\na-key-of-tomorrow=x\n")?;
        let read = ask("place.settings", json!({"first":first, "set":{"lang":"ru", "received":"12"}}))?;
        assert_eq!(read, json!({"lang":"ru", "received":"12"}));
        let kept = fs::read_to_string(&file)?;
        assert!(kept.contains("home-tiles=1,2,3,4,7,8") && kept.contains("a-key-of-tomorrow=x") && !kept.contains("lang=de"));
        assert_eq!(ask("place.settings", json!({"first":first, "set":{"received":null}}))?, json!({"lang":"ru"}));
        for bad in [json!({"home-tiles":"1"}), json!({"lang":"a\nb"}), json!({"lang":7})] {
            assert_eq!(ask("place.settings", json!({"first":first, "set":bad})), Err("bad_call"));
        }
        let lock = fs::OpenOptions::new().read(true).write(true).open(root.path().join("ui.lock"))?;
        lock.lock()?;
        assert_eq!(ask("place.settings", json!({"first":first, "set":{"lang":"fr"}})), Err("busy"));
        assert_eq!(ask("place.settings", json!({"first":first}))?, json!({"lang":"ru"}));
        Ok(())
    }

    /// The files a 0.6.5 with the Slint window leaves, every line it can write.
    #[test]
    fn a_profile_of_0_6_5_opens_with_everything_it_had() -> Res {
        const UI: &str = "auto-finalize-contacts=off\nboard-default=done\ncard-name-ask=on\ncompare-new=off\nconnection_checked=1797000000\nconnection_way=obfs4\n\
            delivery=hand\ndirect=on\ndirect_no_ask=on\nexchange-default=done\nfirst-steps=hidden\ngather=on\nhome-tiles=-8,3,2,-1,4,7\ninactive_relays=[[\"wss://off.example\",true,false]]\n\
            interface=flow\nlang=tr\nlook=ice\nminer=on\nminer-least=50.00\nminer-rig=36;2800;0,1\nnostr=off\nnotices=off\nother-coins=on\nproblems=collapsed\nreceived=15\n\
            requisites=collapsed\ntheme=ice\ntill=on\ntint=honey\ntor=on\ntor_blocked=on\nwelcome=done\n";
        const BRIDGES_TEXT: &str = "# grinsight obfs4\nobfs4 192.0.2.7:443 0123456789ABCDEF0123456789ABCDEF01234567 cert=x iat-mode=0\n";
        let root = tempfile::tempdir()?;
        let data = root.path();
        let first = data.join("profile");
        wallet(&first, "main")?;
        wallet(&data.join("profile-2"), "test")?;
        ask("place.name", json!({"first":first, "number":2, "name":"Shop"}))?;
        ask("place.choose", json!({"first":first, "number":2}))?;
        let scope = format!("ui-{}", "a".repeat(32));
        fs::create_dir(first.join(&scope))?;
        let relays = crate::relay_preferences::RelayPreferences::with_lists(false, "wss://pay.example", "wss://chat.example", "127.0.0.1:9050", true)?.to_value().to_string();
        let files = [
            (data.join(SETTINGS), UI.to_owned()), (data.join(BRIDGES), BRIDGES_TEXT.to_owned()), (data.join("nostr-route.json"), relays),
            (data.join(crate::own_nodes::FILE), "https://node.example.org:3413\n".to_owned()),
            (first.join(&scope).join("main.txt"), "card-name=Ada\ncard-name-ask=off\ncopy-checked=1797000000\nhistory-hidden=4100000\nip-notice=accepted-v1\n".to_owned()),
        ];
        for (file, text) in &files { fs::write(file, text)?; }
        let same = || -> Res {
            for (file, text) in &files { assert_eq!(&fs::read_to_string(file)?, text, "{}", file.display()); }
            Ok(())
        };

        // the first look and the start of the wallet process change nothing
        let list = ask("place.wallets", json!({"first":first}))?;
        assert_eq!((list["chosen"].as_u64(), list["wallets"][1]["name"].as_str()), (Some(2), Some("Shop")));
        let read = ask("place.settings", json!({"first":first}))?;
        for (key, value) in [("lang", "tr"), ("tint", "honey"), ("look", "ice"), ("received", "15"), ("gather", "on"), ("delivery", "hand"), ("auto-finalize-contacts", "off"), ("notices", "off"),
            ("nostr", "off"), ("tor", "on"), ("direct", "on"), ("tor_blocked", "on"), ("till", "on"), ("miner", "on"), ("miner-least", "50.00"), ("miner-rig", "36;2800;0,1"),
            ("other-coins", "on"), ("welcome", "done")] {
            assert_eq!(read[key], value, "{key}");
        }
        assert_eq!(read.get("view"), None, "0.6.5 had one view: the window says so once");
        let base = json!(["--profile", "x", "--chain", "chain", "--transport", "mailbox", "--relay", "wss://relay.example"]);
        let launch = ask("place.launch", json!({"first":first, "number":1, "base":base}))?;
        let said: Vec<&str> = launch["args"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        assert!(said.contains(&"--nostr-off") && said.contains(&"--chain-direct-post") && !said.contains(&"--chain-no-tor"), "{said:?}");
        assert!(said.windows(2).any(|pair| pair[0] == "--tor-bridges" && Path::new(pair[1]) == data.join(BRIDGES)));
        let route = ask("network.relays", json!({"first":first}))?;
        assert_eq!((&route["payments"], &route["chats"], &route["base"]["socks_proxy"]), (&json!(["wss://pay.example"]), &json!(["wss://chat.example"]), &json!("127.0.0.1:9050")));
        assert_eq!(ask("network.nodes", json!({"first":first}))?, "https://node.example.org:3413\n");
        let own = json!({"profile":first, "scope":scope, "network":"main"});
        assert_eq!(ask("place.personal", own.clone())?, json!({"card-name":"Ada", "card-name-ask":"off", "copy-checked":"1797000000", "history-hidden":"4100000", "ip-notice":"accepted-v1"}));
        same()?;

        // one change is one line; everything else stays as it was written
        ask("place.settings", json!({"first":first, "set":{"tint":"day"}}))?;
        let lines = |text: &str| text.lines().filter(|line| !line.starts_with("tint=")).map(str::to_owned).collect::<Vec<_>>();
        let now = fs::read_to_string(data.join(SETTINGS))?;
        assert!(lines(&now) == lines(UI) && now.contains("tint=day"), "{now}");
        let mut change = own;
        change["set"] = json!({"copy-checked":"1797500000"});
        ask("place.personal", change)?;
        assert!(fs::read_to_string(&files[4].0)?.contains("card-name-ask=off"));
        Ok(())
    }

    #[test]
    fn the_wallet_keeps_its_own_settings_in_its_own_folder() -> Res {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        wallet(&profile, "test")?;
        let scope = format!("ui-{}", "ab".repeat(16));
        let ask_for = |scope: &str, set: Value| ask("place.personal", json!({"profile":profile, "scope":scope, "network":"test", "set":set}));
        assert_eq!(ask_for(&scope, json!({"history-hidden":"42"}))?, json!({"history-hidden":"42"}));
        assert!(profile.join(&scope).join("test.txt").is_file());
        assert_eq!(ask_for("ui-../../x", Value::Null), Err("bad_call"));
        assert_eq!(ask_for(&scope, json!({"lang":"ru"})), Err("bad_call"));
        Ok(())
    }

    #[test]
    fn a_lost_answer_about_the_password_leaves_its_mark() -> Res {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let mark = |action: &str| ask("place.password_mark", json!({"profile":profile, "action":action}));
        assert_eq!(mark("begin"), Err("no_profile"));
        wallet(&profile, "main")?;
        assert_eq!((mark("pending"), mark("begin"), mark("pending")), (Ok(json!(false)), Ok(json!(true)), Ok(json!(true))));
        assert_eq!(mark("begin"), Err("not_saved"), "one change at a time");
        assert_eq!((mark("clear"), mark("pending")), (Ok(json!(false)), Ok(json!(false))));
        Ok(())
    }

    #[test]
    fn a_wallet_put_aside_comes_back_only_from_the_list() -> Res {
        let dir = tempfile::tempdir()?;
        let first = dir.path().join("GrinSight").join("profile");
        wallet(&first, "main")?;
        let aside = dir.path().join("GrinSight-old-20261201-101010").join("GrinSight").join("profile");
        wallet(&aside, "test")?;
        let found = ask("place.archived", json!({ "first": first }))?;
        assert_eq!((found[0]["network"].as_str(), found[0]["path"].as_str()), (Some("test"), Some(shown(&aside).as_str())));
        let bring = |path: &str| ask("place.bring_back", json!({ "first": first, "paths": [path] }));
        assert_eq!(bring(&shown(&first))?["failed"], 1, "not one that was put aside");
        let done = bring(&shown(&aside))?;
        assert_eq!((&done["brought"], &done["failed"], &done["left"]), (&json!(1), &json!(0), &json!([])));
        assert_eq!(ask("place.wallets", json!({ "first": first }))?["wallets"].as_array().map(Vec::len), Some(2));
        Ok(())
    }
}
