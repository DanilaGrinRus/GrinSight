//! Profile policy and bounded local import. The slots are untrusted on every
//! restart. The staging descriptor selects a header to check, never a program.
use super::{Candidate, Net, Policy, Tip};
use fly_chain_headers::chain::sync_directory;
use grin_rangeproof_verify::{open_point, MAX_POINT_BYTES};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

const POLICY: &str = "range-policy-v1.txt";
const FLOOR: &str = "range-policy-v1.lock";
const PENDING: &str = "range-pending-v1.gsrpoint";
const CONTEXT: &str = "range-pending-v1.txt";
const SLOTS: [&str; 2] = ["range-current-v1.bin", "range-previous-v1.bin"];
pub(super) const PREFIX: usize = 41;

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn read(root: &Path, file: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let path = root.join(file);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let len = usize::try_from(metadata.len()).map_err(|_| invalid())?;
    if !metadata.is_file() || len == 0 || len > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| invalid())?;
    let mut file = File::open(path)?;
    bytes.resize(len, 0);
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(invalid());
    }
    Ok(Some(bytes))
}

fn store(root: &Path, name: &str, bytes: &[u8], replace: bool) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(root.join(name))?;
    } else {
        tmp.persist_noclobber(root.join(name))?;
    }
    sync_directory(root)
}

// Preserve a mandatory first choice independently of the editable policy.
// Loss of the editable file cannot silently select the legacy default.
pub(super) fn policy(root: &Path) -> io::Result<Policy> {
    let saved = read(root, FLOOR, 32)?;
    let configured = read(root, POLICY, 32)?;
    let requested = match configured.as_deref() {
        None if saved.is_none() => return Ok(Policy::Optional),
        Some(bytes) => std::str::from_utf8(bytes).map_err(|_| invalid())?.trim(),
        None => return Err(invalid()),
    };
    let choice = match requested {
        "optional" if saved.is_none() => return Ok(Policy::Optional),
        "required" => Policy::Required,
        "native" => Policy::Native,
        _ => return Err(invalid()),
    };
    match saved {
        Some(bytes) if bytes != requested.as_bytes() => return Err(invalid()),
        None => store(root, FLOOR, requested.as_bytes(), false)?,
        _ => {}
    }
    Ok(choice)
}

pub(super) fn network(header: &grin_core::core::BlockHeader, raw: &[u8]) -> io::Result<Candidate> {
    if raw.is_empty() || raw.len() > MAX_POINT_BYTES {
        return Err(invalid());
    }
    let mut bytes = vec![Net::Main.tag()];
    bytes.extend(header.height.to_be_bytes());
    bytes.extend(fly_chain_headers::hash_bytes(header));
    bytes.extend(raw);
    decode(bytes)
}

fn decode(bytes: Vec<u8>) -> io::Result<Candidate> {
    let (&network, rest) = bytes.split_first().ok_or_else(invalid)?;
    let net = Net::from_tag(network).ok_or_else(invalid)?;
    let (height, rest) = rest.split_at_checked(8).ok_or_else(invalid)?;
    let (hash, point) = rest.split_at_checked(32).ok_or_else(invalid)?;
    let tip = Tip {
        height: u64::from_be_bytes(height.try_into().map_err(|_| invalid())?),
        hash: hash.try_into().map_err(|_| invalid())?,
    };
    let started = std::time::Instant::now();
    use crate::node::zerorisk::pins;
    pins::check(point, pins::M6)?;
    let point = open_point(point).map_err(|_| invalid())?;
    Ok(Candidate {
        verify_ms: started.elapsed().as_millis(),
        net,
        tip,
        point,
        bytes,
    })
}

pub(super) fn bundled() -> io::Result<Candidate> {
    let mut bytes = vec![Net::Main.tag()];
    bytes.extend_from_slice(&crate::node::zerorisk::HEIGHT.to_be_bytes());
    bytes.extend_from_slice(&crate::node::zerorisk::RELEASE_HASH);
    bytes.extend_from_slice(include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint"));
    decode(bytes)
}

pub(super) fn pending(root: &Path) -> io::Result<Option<Candidate>> {
    let context = read(root, CONTEXT, 128)?;
    let point = read(root, PENDING, MAX_POINT_BYTES)?;
    // Explicit staging always wins, including failures.
    if context
        .as_deref()
        .is_some_and(|c| c.trim_ascii() == b"bundled-4149868")
    {
        if point.is_some() {
            return Err(invalid());
        }
        return bundled().map(Some);
    }
    let (context, point) = match (context, point) {
        (None, None) => return Ok(None),
        (Some(context), Some(point)) => (context, point),
        _ => return Err(invalid()),
    };
    let mut fields = std::str::from_utf8(&context)
        .map_err(|_| invalid())?
        .split_ascii_whitespace();
    let net = match fields.next() {
        Some("mainnet") => Net::Main,
        Some("testnet") => Net::Test,
        _ => return Err(invalid()),
    };
    let height: u64 = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let hash = fields.next().ok_or_else(invalid)?;
    if fields.next().is_some()
        || hash.len() != 64
        || !hash.as_bytes().iter().all(u8::is_ascii_hexdigit)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(PREFIX.saturating_add(point.len()));
    bytes.push(net.tag());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&grin_util::from_hex(hash).map_err(|_| invalid())?);
    bytes.extend_from_slice(&point);
    decode(bytes).map(Some)
}

pub(super) fn load(root: &Path, previous: bool) -> io::Result<Option<Candidate>> {
    let slot = SLOTS.get(usize::from(previous)).ok_or_else(invalid)?;
    read(root, slot, MAX_POINT_BYTES.saturating_add(PREFIX))?
        .map(decode)
        .transpose()
}

// The previous slot is written first. A crash between writes leaves either
// two copies of the previous generation or one copy of each. Do not overwrite
// a good fallback with a corrupt primary.
pub(super) fn install(root: &Path, new: &Candidate, old: Option<&Candidate>) -> io::Result<()> {
    let [current, previous] = SLOTS;
    if let Some(old) = old {
        store(root, previous, &old.bytes, true)?;
    }
    store(root, current, &new.bytes, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_never_falls_back_after_required() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        assert_eq!(policy(root)?, Policy::Optional);
        fs::write(root.join(POLICY), "required\n")?;
        assert_eq!(policy(root)?, Policy::Required);
        fs::write(root.join(POLICY), "optional")?;
        assert!(policy(root).is_err());
        fs::write(root.join(POLICY), "native")?;
        assert!(policy(root).is_err());
        fs::remove_file(root.join(POLICY))?;
        assert!(policy(root).is_err());
        Ok(())
    }

    #[test]
    fn reject_truncated_or_misdescribed_staging_and_reverify_both_slots() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::write(root.join(CONTEXT), format!("testnet 8 {}", "55".repeat(32)))?;
        assert!(pending(root).is_err());
        fs::write(root.join(PENDING), b"GRINRPT1")?;
        assert!(pending(root).is_err());
        fs::write(root.join(PENDING), super::super::SAMPLE)?;
        // The synthetic proof is well formed but outside the release pin.
        assert!(pending(root).is_err());
        fs::write(
            root.join(PENDING),
            include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint"),
        )?;
        let first = pending(root)?.ok_or_else(invalid)?;
        install(root, &first, None)?;
        fs::write(root.join(CONTEXT), format!("testnet 9 {}", "66".repeat(32)))?;
        let second = pending(root)?.ok_or_else(invalid)?;
        install(root, &second, Some(&first))?;
        let [current, _] = SLOTS;
        fs::write(root.join(current), b"damaged")?;
        assert!(load(root, false).is_err());
        assert_eq!(load(root, true)?.ok_or_else(invalid)?.tip, first.tip);
        fs::write(root.join(CONTEXT), "mainnet 9 66")?;
        assert!(pending(root).is_err());
        Ok(())
    }
}
