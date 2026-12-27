//! The relays of messages and the owner's own nodes: two files next to the
//! profile, read and written by the rules of the Slint window. Nothing here
//! connects; the wallet process is told of a change by the window.

use crate::calls::{text, Answer};
use crate::own_nodes::{self, Bad};
use crate::place::{path, settings_folder, settings_lock};
use crate::relay_preferences::{RelayPreferences, FILE_NAME};
use serde_json::{json, Value};
use std::path::Path;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let folder = settings_folder(args)?;
    match name {
        "relays" => Ok(relays(&folder)),
        "save_relays" => save_relays(&folder, args),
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
    json!({ "payments": list(&seen.relay), "chats": list(&seen.chat_relay), "unreadable": known.is_null(), "base": known })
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
