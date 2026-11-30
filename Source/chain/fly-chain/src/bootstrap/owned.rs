//! Select an authenticated local start and preserve retired file starts.
use super::export::{self, IMPORT, POINT, PROOF};
use super::{compact, invalid};
use fly_chain_headers::{chain::sync_directory, checkpoint, Net};
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};

pub(crate) const OWNED: &str = "owned-point-v1.json";
const RETIRED: &str = "retired-points-v1";
const NOTICE_SHOWN: &str = "notice-shown";
const UI_POINT: &str = "previous-ui-own-point.json";

fn plain(path: &Path, directory: bool) -> io::Result<Option<Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if (directory && !meta.file_type().is_dir()) || (!directory && !meta.file_type().is_file()) {
        return Err(invalid("unexpected starting point path"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid("starting point path is a reparse point"));
        }
    }
    Ok(Some(meta))
}

pub(crate) fn load(net: Net, root: &Path, expected: Option<[u8; 32]>) -> io::Result<Option<Vec<u8>>> {
    let refused = || invalid("the saved starting point could not be authenticated");
    let path = root.join(OWNED);
    plain(root, true)?;
    if plain(&path, false)?.is_none() {
        return if expected.is_none() { Ok(None) } else { Err(refused()) };
    }
    let expected = expected.ok_or_else(refused)?;
    let limit = checkpoint::MAX_RECORD_LEN.saturating_mul(6).saturating_add(256);
    let encoded = export::read_limited(&path, limit)?;
    let envelope: serde_json::Value = serde_json::from_slice(&encoded).map_err(|_| refused())?;
    let fields = envelope.as_object().filter(|f| f.len() == 2).ok_or_else(refused)?;
    let raw = fields.get("record").and_then(serde_json::Value::as_str).ok_or_else(refused)?.as_bytes();
    if fields.get("mac").and_then(serde_json::Value::as_str).is_none()
        || raw.len() > checkpoint::MAX_RECORD_LEN || compact::digest(raw)? != expected
    {
        return Err(refused());
    }
    checkpoint::check(raw, net).map_err(|_| invalid("the saved starting point does not pass its check"))?;
    Ok(Some(raw.to_vec()))
}

fn hex_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn ui_source(root: &Path) -> Option<PathBuf> {
    let id = root.file_name()?.to_str()?.strip_prefix("chain-").filter(|id| hex_id(id))?;
    let profile = root.parent()?;
    if profile.file_name()?.to_str()? != "profile" {
        return None;
    }
    let area = profile.parent()?;
    let name = area.file_name()?.to_str()?;
    let managed = name == id && area.parent()?.file_name()?.to_str()? == "profiles";
    (name == "data" || managed).then(|| area.join(crate::OWN_POINT_FILE))
}

fn check_legacy_network(net: Net, path: &Path) -> io::Result<()> {
    if plain(path, false)?.is_some() {
        match export::read_limited(path, checkpoint::MAX_RECORD_LEN) {
            Ok(point) if matches!(checkpoint::check(&point, net), Err(checkpoint::CheckError::Network)) => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "the previous starting point belongs to another network"));
            }
            // An overlong record can still be preserved without interpreting it.
            Err(e) if e.kind() != io::ErrorKind::InvalidData => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

fn legacy(net: Net, root: &Path, from_wallet: bool) -> io::Result<Vec<(PathBuf, &'static str)>> {
    let mut paths = Vec::new();
    let imported = root.join(IMPORT);
    if plain(&imported, true)?.is_some() {
        check_legacy_network(net, &imported.join(POINT))?;
        let proof = imported.join(PROOF);
        if plain(&proof, false)?.is_some() {
            // Check access before moving the containing directory.
            File::open(proof)?;
        }
        paths.push((imported, IMPORT));
    }
    let own = root.join(crate::OWN_POINT_FILE);
    if plain(&own, false)?.is_some() {
        check_legacy_network(net, &own)?;
        paths.push((own, crate::OWN_POINT_FILE));
    }
    if let Some(point) = from_wallet.then(|| ui_source(root)).flatten() {
        if let Some(area) = point.parent() {
            plain(area, true)?;
        }
        if let Some(profile) = root.parent() {
            plain(profile, true)?;
        }
        if plain(&point, false)?.is_some() {
            check_legacy_network(net, &point)?;
            paths.push((point, UI_POINT));
        }
    }
    Ok(paths)
}

fn has_points(slot: &Path) -> io::Result<bool> {
    Ok(plain(&slot.join(IMPORT), true)?.is_some()
        || plain(&slot.join(crate::OWN_POINT_FILE), false)?.is_some()
        || plain(&slot.join(UI_POINT), false)?.is_some())
}

pub(crate) fn pending_notice(root: &Path) -> io::Result<Option<PathBuf>> {
    let retired = root.join(RETIRED);
    if plain(&retired, true)?.is_none() {
        return Ok(None);
    }
    let mut waiting: Option<PathBuf> = None;
    for entry in fs::read_dir(retired)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let slot = entry.path();
        if plain(&slot, true)?.is_none() || plain(&slot.join(NOTICE_SHOWN), false)?.is_some() {
            continue;
        }
        if has_points(&slot)? && waiting.as_ref().is_none_or(|old| slot < *old) {
            waiting = Some(slot);
        }
    }
    waiting.map(|slot| slot.canonicalize()).transpose()
}

pub(crate) fn acknowledge(slot: &Path) -> io::Result<()> {
    let marker = slot.join(NOTICE_SHOWN);
    if plain(&marker, false)?.is_none() {
        File::create_new(marker)?.sync_all()?;
    }
    sync_directory(slot)
}

fn rollback(moved: &[(PathBuf, PathBuf)], slot: &Path, error: io::Error) -> io::Error {
    let mut failure = None;
    for (before, after) in moved.iter().rev() {
        let restored = compact::exists(before).and_then(|exists| {
            if exists {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::rename(after, before)
        });
        if let Err(rollback) = restored {
            failure = Some(rollback);
        }
    }
    if let Some(rollback) = failure {
        return io::Error::other(format!(
            "{error}; a previous file remains preserved at {}: {rollback}", slot.display(),
        ));
    }
    error
}

pub(crate) fn retire_legacy(net: Net, root: &Path, from_wallet: bool) -> io::Result<Option<PathBuf>> {
    plain(root, true)?;
    let previous = pending_notice(root)?;
    if legacy(net, root, from_wallet)?.is_empty() {
        return Ok(previous);
    }
    plain(root, true)?.ok_or_else(|| invalid("missing chain directory"))?;
    let _lock = export::import_lock(root)?;
    let sources = legacy(net, root, from_wallet)?;
    if sources.is_empty() {
        return pending_notice(root);
    }
    let retired = root.join(RETIRED);
    if plain(&retired, true)?.is_none() {
        fs::create_dir(&retired)?;
    }
    let name = chrono::Utc::now().format("%Y%m%dT%H%M%SZ-").to_string();
    let slot = tempfile::Builder::new().prefix(&name).tempdir_in(&retired)?.keep();
    let mut moved = Vec::<(PathBuf, PathBuf)>::new();
    for (source, name) in sources {
        let target = slot.join(name);
        if let Err(error) = fs::rename(&source, &target) {
            return Err(rollback(&moved, &slot, error));
        }
        moved.push((source, target));
    }
    let committed = (|| {
        for (source, _) in &moved {
            if let Some(parent) = source.parent() {
                sync_directory(parent)?;
            }
        }
        sync_directory(&slot)?;
        sync_directory(&retired)
    })();
    if let Err(error) = committed {
        return Err(rollback(&moved, &slot, error));
    }
    pending_notice(root)
}
