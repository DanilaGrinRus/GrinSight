//! Builds `point/base.gszkr` into the program.
//!
//! The file lies next to `base.gszkr.sha256`, which names its SHA-256. A
//! development build may do without both: on Mainnet such a wallet is not
//! ready until its owner brings a point. A release stops here instead.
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

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=point");
    println!("cargo:rerun-if-env-changed={RELEASE}");
    println!("cargo:rustc-check-cfg=cfg(with_base_point)");
    let release = std::env::var_os(RELEASE).is_some_and(|tree| !tree.is_empty());
    match point(Path::new("point"), release) {
        Ok(true) => println!("cargo:rustc-cfg=with_base_point"),
        Ok(false) => {}
        Err(why) => {
            eprintln!("the built-in point of the chain: {why}");
            std::process::exit(1);
        }
    }
}
