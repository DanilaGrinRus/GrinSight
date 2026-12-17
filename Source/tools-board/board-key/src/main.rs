//! Offline key management for the owner of the board.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use nostr::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};
use zeroize::Zeroizing;

const IDENTIFIER: &str = "grinsight-board-v1";
const FRAME: usize = 8192;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    name: String,
    rules: String,
    relays: Vec<String>,
}

#[derive(Serialize)]
struct Events {
    board: Event,
    relay_list: Event,
}

fn read(path: &Path, limit: u64) -> Result<Zeroizing<String>, &'static str> {
    let mut text = Zeroizing::new(String::new());
    File::open(path)
        .map_err(|_| "cannot open input file")?
        .take(limit)
        .read_to_string(&mut text)
        .map_err(|_| "cannot read input file")?;
    if u64::try_from(text.len()).map_err(|_| "input too large")? >= limit {
        return Err("input too large");
    }
    Ok(text)
}

#[cfg(windows)]
fn system_tool(name: &str) -> Result<std::process::Command, &'static str> {
    let root = std::env::var_os("SystemRoot").ok_or("cannot find the system folder")?;
    let mut command = std::process::Command::new(Path::new(&root).join("System32").join(name));
    command
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    Ok(command)
}

#[cfg(windows)]
fn current_user_sid() -> Result<String, &'static str> {
    let output = system_tool("whoami.exe")?
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .map_err(|_| "cannot name the current user")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let sid = text
        .trim()
        .rsplit(',')
        .next()
        .unwrap_or_default()
        .trim_matches('"');
    if !output.status.success()
        || !sid.starts_with("S-1-")
        || !sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("cannot name the current user");
    }
    Ok(sid.to_owned())
}

// Windows gives a new file the access list of its folder. The list is replaced
// with one entry for the current user while the file is still empty.
#[cfg(windows)]
fn restrict_to_current_user(path: &Path) -> Result<(), &'static str> {
    const FAILED: &str = "cannot restrict access to the key file; nothing was written to it";
    let sid = current_user_sid()?;
    let path = std::path::absolute(path).map_err(|_| FAILED)?;
    let status = system_tool("icacls.exe")?
        .arg(path)
        .arg("/inheritance:r")
        .args(["/grant:r", &format!("*{sid}:F")])
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|_| FAILED)?;
    if status.success() {
        Ok(())
    } else {
        Err(FAILED)
    }
}

fn write_new_key(path: &Path, key: &SecretKey) -> Result<(), &'static str> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| "cannot create new key file")?;
    #[cfg(windows)]
    restrict_to_current_user(path)?;
    let secret = Zeroizing::new(key.to_secret_hex());
    file.write_all(secret.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
        .map_err(|_| "cannot write key file")
}

fn records(
    record: Record,
    keys: &Keys,
    identifier: &str,
    time: Timestamp,
) -> Result<Events, &'static str> {
    if record.name.trim().is_empty()
        || record.name.chars().count() > 120
        || record.rules.chars().count() > 2000
        || record.relays.len() > 3
    {
        return Err("invalid board record");
    }
    let mut list = Vec::new();
    for relay in &record.relays {
        let url = Url::parse(relay).map_err(|_| "invalid relay URL")?;
        if url.scheme() != "wss"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none_or(|host| {
                host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok()
            })
            || url.port_or_known_default().is_none_or(|port| port == 0)
        {
            return Err("expected a public wss relay URL");
        }
        list.push(Tag::parse(["r", relay]).map_err(|_| "invalid relay URL")?);
    }
    let body = serde_json::to_string(&record).map_err(|_| "invalid board record")?;
    let board = EventBuilder::new(Kind::Custom(30078), body)
        .tag(Tag::identifier(identifier))
        .custom_created_at(time)
        .sign_with_keys(keys)
        .map_err(|_| "could not sign board record")?;
    if board.as_json().len() > FRAME {
        return Err("signed board record is too large");
    }
    let relay_list = EventBuilder::new(Kind::Custom(10002), "")
        .tags(list)
        .custom_created_at(time)
        .sign_with_keys(keys)
        .map_err(|_| "could not sign relay list")?;
    Ok(Events { board, relay_list })
}

fn run(args: &[std::ffi::OsString], out: &mut dyn Write) -> Result<(), &'static str> {
    match args {
        [command, path] if command == "generate" => {
            let keys = Keys::generate();
            write_new_key(Path::new(path), keys.secret_key())?;
            writeln!(out, "{}", keys.public_key().to_hex()).map_err(|_| "output error")
        }
        [command, key_path, json_path] if command == "sign-record" => {
            let key = read(Path::new(key_path), 130)?;
            let key = SecretKey::from_hex(key.trim()).map_err(|_| "invalid key file")?;
            let json = read(Path::new(json_path), 32768)?;
            let record = serde_json::from_str(&json).map_err(|_| "invalid board record")?;
            let events = records(record, &Keys::new(key), IDENTIFIER, Timestamp::now())?;
            serde_json::to_writer_pretty(&mut *out, &events).map_err(|_| "output error")?;
            writeln!(out).map_err(|_| "output error")
        }
        [command, public] if command == "revoke" => {
            let key = PublicKey::from_hex(public.to_str().ok_or("invalid public key")?).map_err(|_| "invalid public key")?;
            writeln!(out, "\"{}\",", key.to_hex()).map_err(|_| "output error")
        }
        _ => Err("usage: grinsight-board-key generate <new-key-file> | sign-record <key-file> <record.json> | revoke <public-key>"),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match run(&args, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_records_have_expected_author_and_kinds() -> Result<(), &'static str> {
        let keys = Keys::generate();
        let events = records(
            Record {
                name: "GrinSight test board".into(),
                rules: "Synthetic listings only".into(),
                relays: vec!["wss://example.invalid/".into()],
            },
            &keys,
            IDENTIFIER,
            Timestamp::from_secs(100),
        )?;
        assert_eq!(events.board.pubkey, keys.public_key());
        assert_eq!(events.board.kind, Kind::Custom(30078));
        assert_eq!(events.board.tags.identifier(), Some(IDENTIFIER));
        assert_eq!(events.relay_list.kind, Kind::Custom(10002));
        assert!(events.board.verify().is_ok());
        assert!(events.relay_list.verify().is_ok());
        Ok(())
    }

    // Public fixture exclusively for developmental test-board builds.
    #[test]
    fn print_synthetic_public_fixture() -> Result<(), &'static str> {
        let key =
            SecretKey::from_hex("0000000000000000000000000000000000000000000000000000000000000001")
                .map_err(|_| "fixture key")?;
        let events = records(
            Record {
                name: "GrinSight test board".into(),
                rules: "Synthetic listings only".into(),
                relays: Vec::new(),
            },
            &Keys::new(key),
            "grinsight-board-test",
            Timestamp::from_secs(1),
        )?;
        println!("{}", events.board.as_json());
        Ok(())
    }

    // The access list of `path` in the language-neutral form `icacls /save` writes.
    #[cfg(windows)]
    fn access_list(path: &Path, scratch: &Path) -> Result<String, String> {
        let status = system_tool("icacls.exe")?
            .arg(path)
            .arg("/save")
            .arg(scratch)
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|error| error.to_string())?;
        assert!(status.success(), "icacls /save failed");
        let raw = std::fs::read(scratch).map_err(|error| error.to_string())?;
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
            .lines()
            .find(|line| line.starts_with("D:"))
            .map(str::to_owned)
            .ok_or_else(|| "no access list saved".to_owned())
    }

    // icacls may append the SACL (e.g. a mandatory integrity label). Only
    // the DACL grants file access. Match the entire single allow entry.
    #[cfg(windows)]
    fn owner_only(sddl: &str, sid: &str) -> bool {
        let dacl = sddl.split_once("S:").map_or(sddl, |(access, _)| access);
        dacl.split_once('(').is_some_and(|(flags, entry)| {
            matches!(flags, "D:P" | "D:PAI" | "D:PAR" | "D:PARAI")
                && entry == format!("A;;FA;;;{sid})")
        })
    }

    #[cfg(windows)]
    #[test]
    fn integrity_label_is_separate_from_access_grants() {
        let sid = "S-1-5-21-1-2-3-1001";
        let only = format!("D:PAI(A;;FA;;;{sid})");
        let label = "S:AI(ML;ID;NW;;;ME)";
        assert!(owner_only(&only, sid));
        assert!(owner_only(&format!("{only}{label}"), sid));
        assert!(!owner_only(&format!("{only}(A;;FR;;;WD){label}"), sid));
        assert!(!owner_only(&format!("D:P(A;;FR;;;{sid}){label}"), sid));
        assert!(!owner_only(&format!("D:AI(A;;FA;;;{sid}){label}"), sid));
        assert!(!owner_only(&only, "S-1-5-21-1-2-3-1002"));
    }

    // The folder is open to every local user, as a shared folder would be. The
    // key file made there must be open to the current user alone.
    #[cfg(windows)]
    #[test]
    fn new_key_file_in_a_shared_folder_is_open_to_its_owner_alone() -> Result<(), String> {
        let folder = std::env::temp_dir().join(format!(
            "grinsight-board-key-test-{}-{}",
            std::process::id(),
            Timestamp::now().as_secs()
        ));
        std::fs::create_dir(&folder).map_err(|error| error.to_string())?;
        let shared = system_tool("icacls.exe")?
            .arg(&folder)
            .args(["/grant", "*S-1-1-0:(OI)(CI)R"])
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|error| error.to_string())?;
        assert!(shared.success(), "could not share the test folder");
        let path = folder.join("owner.key");
        let keys = Keys::generate();
        let written = write_new_key(&path, keys.secret_key());
        let list = access_list(&path, &folder.join("list.txt"));
        let text = std::fs::read_to_string(&path);
        let _ = std::fs::remove_dir_all(&folder);
        written?;
        let list = list?;
        assert!(!list.contains(";;;WD)"), "open to everyone: {list}");
        assert!(
            list.starts_with("D:P"),
            "inherits the folder access: {list}"
        );
        assert!(owner_only(&list, &current_user_sid()?), "unexpected access list");
        let text = text.map_err(|error| error.to_string())?;
        assert_eq!(text.trim_end(), keys.secret_key().to_secret_hex());
        Ok(())
    }
}
