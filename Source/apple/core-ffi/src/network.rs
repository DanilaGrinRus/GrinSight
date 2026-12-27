//! The relays of messages and the owner's own nodes: two files next to the
//! profile, read and written by the rules of the Slint window. Nothing here
//! connects; the wallet process is told of a change by the window.

use crate::calls::{text, Answer};
use crate::own_nodes::{self, Bad};
use crate::place::{lookup, path, read_settings, settings_folder, settings_lock, write_settings, SETTINGS};
use crate::relay_preferences::{RelayPreferences, FILE_NAME};
use serde_json::{json, Value};
use std::path::Path;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let folder = settings_folder(args)?;
    match name {
        "relays" => Ok(relays(&folder)),
        "save_relays" => save_relays(&folder, args),
        "switch_relay" => switch_relay(&folder, args),
        "nodes" => match own_nodes::read_option(&folder.join(own_nodes::FILE)) {
            Ok(bytes) => Ok(json!(String::from_utf8(bytes.unwrap_or_default()).map_err(|_| "nodes_unreadable")?)),
            Err(_) => Err("nodes_unreadable"),
        },
        "save_nodes" => {
            let body = own_nodes::check(text(args, "text")?).map_err(|bad| match bad { Bad::Many => "too_many_nodes", Bad::Address => "node" })?;
            own_nodes::write(&folder, &body).and_then(|()| own_nodes::sync(&path(args, "profile").map_err(|_| std::io::ErrorKind::InvalidInput)?)).map_err(|_| "not_written")?;
            Ok(json!(body))
        }
        _ => Err("unknown_call"),
    }
}

fn relays(folder: &Path) -> Value {
    let read = RelayPreferences::load(folder);
    let known = read.as_ref().map(RelayPreferences::to_value).unwrap_or(Value::Null);
    let seen = read.unwrap_or_default();
    let list = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
    // one that stands in a list is on, whatever a write cut short left behind
    let on = |url: &str| [&seen.relay, &seen.chat_relay].iter().any(|text| text.lines().any(|known| known == url));
    let off: Vec<Value> = inactive(folder).into_iter().filter(|(url, ..)| !on(url)).map(|(url, pay, chat)| json!({ "url": url, "pay": pay, "chat": chat })).collect();
    json!({ "payments": list(&seen.relay), "chats": list(&seen.chat_relay), "unreadable": known.is_null(), "base": known, "off": off })
}

const INACTIVE: &str = "inactive_relays";
/// As many as one check asks.
const MOST: usize = 10;

/// Relays switched off for a while, with the roles they come back to: a line of
/// `ui.txt` that the Slint window writes too.
fn inactive(folder: &Path) -> Vec<(String, bool, bool)> {
    let Ok(lines) = read_settings(&folder.join(SETTINGS)) else { return Vec::new() };
    let kept: Vec<(String, bool, bool)> = lookup(&lines, INACTIVE).filter(|text| text.len() <= 8192).and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
    kept.into_iter().filter(|(url, ..)| !url.is_empty() && !url.contains([',', '\n']) && RelayPreferences::with_lists(false, url, "", "", false).is_ok()).take(MOST).collect()
}

fn keep_inactive(folder: &Path, list: &[(String, bool, bool)]) -> Result<(), &'static str> {
    let text = if list.is_empty() { Value::Null } else { json!(serde_json::to_string(list).map_err(|_| "not_written")?) };
    write_settings(&folder.join(SETTINGS), &serde_json::Map::from_iter([(INACTIVE.to_owned(), text)])).map(|_| ()).map_err(|_| "not_written")
}

/// `url` goes out of both lists or back into them. The last relay of a role
/// stays: an empty list would mean the built-in ones.
fn switch_relay(folder: &Path, args: &Value) -> Answer {
    let (url, on) = (text(args, "url")?, args.get("on").and_then(Value::as_bool).ok_or("bad_call")?);
    let seen = RelayPreferences::load(folder).map_err(|_| "changed")?;
    let mut lists = [&seen.relay, &seen.chat_relay].map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>());
    let mut off = inactive(folder);
    if on {
        let at = off.iter().position(|(known, ..)| known == url).ok_or("changed")?;
        let (_, pay, chat) = off.remove(at);
        for (list, role) in lists.iter_mut().zip([pay, chat]) {
            if !role || list.iter().any(|known| known == url) { continue; }
            if list.len() >= 5 { return Err("relays_full"); }
            list.push(url.to_owned());
        }
    } else {
        off.retain(|(known, ..)| known != url);
        if off.len() >= MOST { return Err("relays_full"); }
        let roles = [0, 1].map(|at| lists.get(at).is_some_and(|list: &Vec<String>| list.iter().any(|known| known == url)));
        if roles == [false, false] { return Err("changed"); }
        for list in &mut lists { list.retain(|known| known != url); }
        if lists.iter().zip(roles).any(|(list, role)| role && list.is_empty()) { return Err("last_relay"); }
        off.push((url.to_owned(), roles[0], roles[1]));
    }
    let mut change = args.clone();
    if let Some(fields) = change.as_object_mut() {
        for (key, list) in ["payments", "chats"].iter().zip(&lists) { fields.insert((*key).into(), json!(list.join(", "))); }
    }
    // The roles are written where they come back from before they are taken out
    // of the lists, and the other way round: whichever write fails, the relay
    // is still named somewhere.
    if on {
        save_relays(folder, &change)?;
        keep_inactive(folder, &off)?;
    } else {
        let before = inactive(folder);
        keep_inactive(folder, &off)?;
        if let Err(why) = save_relays(folder, &change) {
            let _ = keep_inactive(folder, &before);
            return Err(why);
        }
    }
    Ok(relays(folder))
}

/// Only the two lists change. A proxy and a consent the other window wrote stay
/// as they are, and a file that changed meanwhile is not written over.
fn save_relays(folder: &Path, args: &Value) -> Answer {
    let lock = settings_lock(folder).map_err(|_| "busy")?;
    let read = RelayPreferences::load(folder);
    let known = read.as_ref().map(RelayPreferences::to_value).unwrap_or(Value::Null);
    if args.get("base") != Some(&known) { return Err("changed"); }
    let old = read.unwrap_or_default();
    let new = RelayPreferences::with_lists(old.direct_chat, text(args, "payments")?.trim(), text(args, "chats")?.trim(), &old.socks_proxy, old.payments_without_tor).map_err(|_| "relay")?;
    if new.to_value() != known {
        crate::replace_settings(&folder.join(FILE_NAME), &new.to_value().to_string()).and_then(|at| crate::sync_settings_directory(&at)).map_err(|_| "not_written")?;
    }
    drop(lock);
    Ok(relays(folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;
    use std::fs;

    type Res = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_relay_switched_off_comes_back_to_its_roles() -> Res {
        let dir = tempfile::tempdir()?;
        let first = dir.path().join("profile");
        fs::write(dir.path().join("ui.txt"), "lang=de\n")?;
        let old = RelayPreferences::with_lists(false, "wss://a.example,wss://b.example", "wss://b.example,wss://c.example", "", false)?;
        fs::write(dir.path().join(FILE_NAME), old.to_value().to_string())?;
        let see = || ask("network.relays", json!({ "first": first })).unwrap_or(Value::Null);
        let switch = |url: &str, on: bool| ask("network.switch_relay", json!({ "first": first, "base": see()["base"], "url": url, "on": on }));
        // a list that cannot be written: nothing is taken out, and nothing is said to be off
        let stale = ask("network.switch_relay", json!({ "first": first, "base": {}, "url": "wss://b.example", "on": false }));
        assert_eq!((stale, inactive(dir.path()).len()), (Err("changed"), 0));
        let off = switch("wss://b.example", false)?;
        assert_eq!((&off["payments"], &off["chats"], &off["off"]), (&json!(["wss://a.example"]), &json!(["wss://c.example"]), &json!([{ "url": "wss://b.example", "pay": true, "chat": true }])));
        assert_eq!(switch("wss://a.example", false), Err("last_relay"));
        assert_eq!(switch("wss://z.example", false), Err("changed"));
        // cut short between the two writes: the relay is on, and can be switched off again
        let cut = [("wss://a.example".to_owned(), true, false), ("wss://b.example".to_owned(), true, true)];
        keep_inactive(dir.path(), &cut)?;
        assert_eq!((&see()["payments"], &see()["off"][0]["url"]), (&json!(["wss://a.example"]), &json!("wss://b.example")));
        keep_inactive(dir.path(), &cut[1..])?;
        let on = switch("wss://b.example", true)?;
        assert_eq!((&on["payments"], &on["off"]), (&json!(["wss://a.example", "wss://b.example"]), &json!([])));
        assert_eq!(fs::read_to_string(dir.path().join("ui.txt"))?, "lang=de\n", "nothing of it is left in the settings");
        Ok(())
    }

    #[test]
    fn the_lists_change_and_the_rest_of_the_file_does_not() -> Res {
        let dir = tempfile::tempdir()?;
        let first = dir.path().join("profile");
        let see = || ask("network.relays", json!({ "first": first })).unwrap_or(Value::Null);
        let save = |base: &Value, payments: &str| ask("network.save_relays", json!({ "first": first, "base": base, "payments": payments, "chats": "wss://chat.example" }));
        assert_eq!((see()["payments"].clone(), see()["unreadable"].clone()), (json!([]), json!(false)));
        let old = RelayPreferences::with_lists(false, "wss://old.example", "", "127.0.0.1:9050", true)?;
        fs::write(dir.path().join(FILE_NAME), old.to_value().to_string())?;
        let base = see()["base"].clone();
        let saved = save(&base, "wss://a.example, wss://b.example")?;
        assert_eq!((saved["payments"].clone(), saved["chats"].clone()), (json!(["wss://a.example", "wss://b.example"]), json!(["wss://chat.example"])));
        assert_eq!((saved["base"]["socks_proxy"].as_str(), saved["base"]["payments_without_tor"].as_bool()), (Some("127.0.0.1:9050"), Some(true)));
        assert_eq!(save(&base, "wss://c.example"), Err("changed"), "written elsewhere meanwhile");
        for odd in ["ws://a.example", "wss://127.0.0.1", "wss://a.example wss://b.example"] { assert_eq!(save(&saved["base"], odd), Err("relay"), "{odd}"); }
        assert_eq!(see(), saved, "a refusal changes nothing");
        // a file that cannot be read is said, and replaced only as such
        fs::write(dir.path().join(FILE_NAME), "{")?;
        assert_eq!((see()["unreadable"].clone(), save(&saved["base"], "")), (json!(true), Err("changed")));
        assert!(save(&Value::Null, "").is_ok());
        Ok(())
    }

    #[test]
    fn own_nodes_reach_the_folder_of_each_wallet() -> Res {
        let dir = tempfile::tempdir()?;
        let first = dir.path().join("profile");
        let id = "0123456789abcdef".repeat(2);
        fs::create_dir_all(first.join(format!("wallet-{id}")))?;
        let save = |text: &str| ask("network.save_nodes", json!({ "first": first, "profile": first, "text": text }));
        assert_eq!(save(" https://node.example:3413 \n\n"), Ok(json!("https://node.example:3413\n")));
        let copy = first.join(format!("chain-{id}")).join(own_nodes::FILE);
        assert_eq!(fs::read_to_string(&copy)?, "https://node.example:3413\n");
        assert_eq!((save("http://a.example"), save(&"https://a.example\n".repeat(5))), (Err("node"), Err("too_many_nodes")));
        assert_eq!(ask("network.nodes", json!({ "first": first })), Ok(json!("https://node.example:3413\n")));
        assert_eq!(save(""), Ok(json!("")));
        assert!(!copy.exists());
        Ok(())
    }
}
