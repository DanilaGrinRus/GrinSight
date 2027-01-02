//! Builds `point/base.gszkr` into the program.
//!
//! The file lies next to `base.gszkr.sha256`, which names its SHA-256. A
//! development build may do without both: on Mainnet such a wallet is not
//! ready until its owner brings a point. A release stops here instead.
//!
//! `point/old-coins.bin`, by which a restored wallet finds its coins quickly
//! (ADR-094), is 24 MB: only optimised builds carry it. A release needs one of
//! a block that is not below the start of the headers.
#[path = "src/bulk_peers.rs"]
#[allow(dead_code)]
mod bulk_peers;
#[path = "src/node/base/source_text.rs"]
mod source_text;

use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

const FILE: &str = "base.gszkr";
const PIN: &str = "base.gszkr.sha256";
/// What an exchange carries (`node/base/exchange.rs`).
const MAX: usize = 3 * 1024 * 1024;
const RELEASE: &str = "GRINSIGHT_RELEASE_SOURCE_TREE";

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Whether there is a point to build in.
pub(crate) fn point(dir: &Path, release: bool) -> Result<bool, String> {
    let (file, pin) = match (read(&dir.join(FILE))?, read(&dir.join(PIN))?) {
        (None, None) if release => return Err(format!("a release needs {FILE} and {PIN} in {}", dir.display())),
        (None, None) => return Ok(false),
        (Some(file), Some(pin)) => (file, pin),
        (Some(_), None) => return Err(format!("{FILE} without {PIN}")),
        (None, Some(_)) => return Err(format!("{PIN} without {FILE}")),
    };
    if file.is_empty() || file.len() > MAX {
        return Err(format!("{FILE} has {} bytes, 1 to {MAX} are allowed", file.len()));
    }
    let found: String = Sha256::digest(&file).iter().map(|byte| format!("{byte:02x}")).collect();
    if pin.trim_ascii() != found.as_bytes() {
        return Err(format!("{FILE} has SHA-256 {found}, {PIN} names another"));
    }
    Ok(true)
}

const COINS: &str = "old-coins.bin";
const COINS_PIN: &str = "old-coins.bin.sha256";
const START: &str = "../headers/points/main.json";

/// Whether the file of the quick search can be built in.
pub(crate) fn coins(dir: &Path, start: &Path) -> Result<bool, String> {
    let Some(file) = read(&dir.join(COINS))? else { return Ok(false) };
    let pin = read(&dir.join(COINS_PIN))?.ok_or_else(|| format!("{COINS} without {COINS_PIN}"))?;
    let found: String = Sha256::digest(&file).iter().map(|byte| format!("{byte:02x}")).collect();
    if pin.trim_ascii() != found.as_bytes() { return Err(format!("{COINS} has SHA-256 {found}, {COINS_PIN} names another")); }
    let height = file.strip_prefix(b"GSOLD001").and_then(|rest| rest.first_chunk::<8>()).map(|height| u64::from_le_bytes(*height))
        .ok_or_else(|| format!("{COINS} is no such file"))?;
    let record = read(start)?.and_then(|record| String::from_utf8(record).ok()).ok_or_else(|| format!("{} cannot be read", start.display()))?;
    let start = record.split_once("\"height\"").and_then(|(_, rest)| rest.trim_start_matches([':', ' ']).split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|height| height.parse::<u64>().ok()).ok_or("the start of the headers has no height")?;
    if height < start { return Err(format!("{COINS} is of block {height}, below the start of the headers at {start}: make it anew")); }
    Ok(true)
}

/// Every line of `point/sources.txt` names a source the wallet may ask.
pub(crate) fn sources(dir: &Path) -> Result<usize, String> {
    let bytes = read(&dir.join("sources.txt"))?.ok_or("sources.txt is missing")?;
    source_text::listed(std::str::from_utf8(&bytes).map_err(|_| "no text")?).map(|list| list.len())
}

fn main() {
    if let Err(why) = sources(Path::new("point")) {
        eprintln!("the sources of points: {why}");
        std::process::exit(1);
    }
    println!("cargo:rerun-if-changed=src/bulk_peers.rs");
    println!("cargo:rerun-if-changed=src/node/base/source_text.rs");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=point");
    println!("cargo:rerun-if-env-changed={RELEASE}");
    println!("cargo:rustc-check-cfg=cfg(with_base_point)");
    println!("cargo:rustc-check-cfg=cfg(with_old_coins)");
    println!("cargo:rerun-if-changed={START}");
    let release = std::env::var_os(RELEASE).is_some_and(|tree| !tree.is_empty());
    match point(Path::new("point"), release) {
        Ok(true) => println!("cargo:rustc-cfg=with_base_point"),
        Ok(false) => {}
        Err(why) => {
            eprintln!("the built-in point of the chain: {why}");
            std::process::exit(1);
        }
    }
    let optimised = std::env::var("PROFILE").is_ok_and(|profile| profile == "release");
    match coins(Path::new("point"), Path::new(START)) {
        Ok(true) if release || optimised => println!("cargo:rustc-cfg=with_old_coins"),
        Ok(false) if release => {
            eprintln!("the coins of the quick search: a release needs {COINS} and {COINS_PIN}");
            std::process::exit(1);
        }
        Ok(_) => {}
        Err(why) => {
            eprintln!("the coins of the quick search: {why}");
            std::process::exit(1);
        }
    }
}
