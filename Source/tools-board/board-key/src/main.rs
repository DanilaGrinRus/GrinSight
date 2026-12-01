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
}
