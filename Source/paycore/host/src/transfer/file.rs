//! Only the host writes this format. Never spool the clear document to disk.
use super::{invalid, Document, HostFail, Network, LIMIT};
use crate::fail;
use chacha20poly1305::{
    aead::{AeadInOut, KeyInit},
    XChaCha20Poly1305,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn path_error() -> HostFail {
    fail(-32056, "transfer_path", "")
}

// Android's service sets both roots from Context.getFilesDir(). Only an
// app-private staging slot may be used. The system picker owns the final URI.
#[cfg(any(test, target_os = "android"))]
pub(super) fn android_destination(path: &Path, places: &crate::Places) -> Result<PathBuf, HostFail> {
    let root = places.profile.parent().ok_or_else(path_error)?;
    let slot = path.parent().ok_or_else(path_error)?;
    let suffix = slot
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("transfer-"))
        .ok_or_else(path_error)?;
    if !crate::checkpoints::local_import_path(path)
        || slot.parent() != Some(root)
        || suffix.len() != 6
        || !suffix.bytes().all(|b| b.is_ascii_alphanumeric())
        || path != slot.join("grinsight-profile.gst")
        || places.guard_root != root.join("guard")
        || places.previous_guard_root.is_some()
        || slot == places.profile
    {
        return Err(path_error());
    }
    for dir in [root, &places.profile, &places.guard_root, slot] {
        let meta = dir.symlink_metadata().map_err(|_| path_error())?;
        if !meta.is_dir() || meta.is_symlink() {
            return Err(path_error());
        }
    }
    let resolved = slot.canonicalize().map_err(|_| path_error())?;
    let base = root.canonicalize().map_err(|_| path_error())?;
    if resolved.parent() != Some(base.as_path()) {
        return Err(path_error());
    }
    new_file(path.to_owned())
}

#[cfg(target_os = "android")]
pub(super) use android_destination as destination;

#[cfg(not(target_os = "android"))]
pub(super) fn destination(path: &Path, places: &crate::Places) -> Result<PathBuf, HostFail> {
    if !crate::checkpoints::local_import_path(path)
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("gst"))
    {
        return Err(path_error());
    }
    let dir = folder(path.parent().ok_or_else(path_error)?, places)?;
    new_file(dir.join(path.file_name().ok_or_else(path_error)?))
}

/// A folder a copy may be written into: a real one, outside the profile.
pub(super) fn folder(parent: &Path, places: &crate::Places) -> Result<PathBuf, HostFail> {
    if !crate::checkpoints::local_import_path(parent) {
        return Err(path_error());
    }
    // Reject junctions and symbolic links before following any component.
    for dir in parent
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|p| p.has_root())
    {
        let meta = dir.symlink_metadata().map_err(|_| path_error())?;
        if !meta.is_dir() || meta.is_symlink() {
            return Err(path_error());
        }
    }
    let dir = parent.canonicalize().map_err(|_| path_error())?;
    for private in [&places.profile, &places.guard_root]
        .into_iter()
        .chain(places.previous_guard_root.as_ref())
    {
        match private.canonicalize() {
            Ok(root) if dir.starts_with(&root) => return Err(path_error()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(path_error()),
            _ => {}
        }
    }
    Ok(dir)
}

/// The bytes of a transfer file to check: a regular local `.gst` file, not a
/// link, no longer than a file the host could have written.
pub(super) fn source(path: &Path) -> Result<Vec<u8>, HostFail> {
    use std::io::Read;
    let unread = |_| fail(-32056, "transfer_read", "");
    if !crate::checkpoints::local_import_path(path)
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("gst"))
    {
        return Err(path_error());
    }
    let meta = path.symlink_metadata().map_err(unread)?;
    if !meta.is_file() {
        return Err(path_error());
    }
    // header, body, seal
    let most = u64::try_from(LIMIT).unwrap_or(u64::MAX).saturating_add(62 + 16);
    if meta.len() > most {
        return Err(fail(-32056, "transfer_damaged", ""));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(unread)?
        .take(most.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(unread)?;
    Ok(bytes)
}

fn new_file(file: PathBuf) -> Result<PathBuf, HostFail> {
    if !file
        .symlink_metadata()
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    {
        return Err(path_error());
    }
    Ok(file)
}

pub(super) fn publish(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> Result<(), HostFail> {
    let failed = |_| fail(-32056, "transfer_write", "");
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or_else(path_error)?).map_err(failed)?;
    write(tmp.as_file_mut()).map_err(failed)?;
    tmp.as_file().sync_all().map_err(failed)?;
    tmp.persist_noclobber(path).map_err(|e| failed(e.error))?;
    Ok(())
}

// Size without allocating a second plaintext buffer. Check while counting, so
// even a very large history does not grow an intermediate serde_json::Value.
pub(super) struct Count(pub(super) usize);
impl Write for Count {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(data.len());
        if self.0 > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn length(doc: &Document) -> Result<usize, HostFail> {
    let mut count = Count(0);
    if serde_json::to_writer(&mut count, doc).is_ok() {
        return Ok(count.0);
    }
    if count.0 <= LIMIT {
        return Err(invalid());
    }
    // Only the exceptional over-limit path needs a per-section diagnostic.
    let s = &doc.snapshot;
    let mut total = Count(br#"{"header":,"snapshot":{"wallet":,"automatic":,"glaux":,"board":,"exchange":},"settings":}"#.len());
    macro_rules! section {
        ($field:expr, $label:literal) => {
            serde_json::to_writer(&mut total, $field)
                .map_err(|_| fail(-32056, "transfer_limit", $label))?;
        };
    }
    section!(&doc.header, "header");
    section!(&s.wallet, "wallet");
    section!(&s.automatic, "automatic");
    section!(&s.glaux, "glaux");
    section!(&s.board, "board");
    section!(&s.exchange, "exchange");
    section!(&doc.settings, "settings");
    Err(invalid())
}

pub(super) fn seal(
    doc: &Document,
    network: Network,
    password: &[u8],
) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    encrypt(length(doc)?, network, 1, by_password(password), |out| {
        serde_json::to_writer(out, doc).map_err(|_| invalid())
    })
}

fn by_password(password: &[u8]) -> impl FnOnce(&[u8; 16]) -> Option<Zeroizing<[u8; 32]>> + '_ {
    move |salt| {
        let mut key = Zeroizing::new([0u8; 32]);
        let params = scrypt::Params::new(17, 8, 1).ok()?;
        scrypt::scrypt(password, salt, &params, key.as_mut()).ok()?;
        Some(key)
    }
}

#[cfg(test)]
pub(super) fn unknown_field_vector(
    json: &[u8],
    password: &[u8],
) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    encrypt(json.len(), Network::Automated, 1, by_password(password), |out| {
        out.extend_from_slice(json);
        Ok(())
    })
}

pub(super) fn encrypt(
    n: usize,
    network: Network,
    version: u8,
    key: impl FnOnce(&[u8; 16]) -> Option<Zeroizing<[u8; 32]>>,
    write: impl FnOnce(&mut Vec<u8>) -> Result<(), HostFail>,
) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut salt).map_err(|_| invalid())?;
    getrandom::getrandom(&mut nonce).map_err(|_| invalid())?;
    let key = key(&salt).ok_or_else(invalid)?;
    let mut file = Zeroizing::new(Vec::new());
    file.try_reserve_exact(n.saturating_add(78))
        .map_err(|_| invalid())?;
    file.extend_from_slice(b"GrinSight-Move-1");
    file.push(version);
    file.push(match network {
        Network::Main => 1,
        Network::Test => 2,
        Network::Automated => 3,
    });
    file.extend_from_slice(&salt);
    file.extend_from_slice(&nonce);
    file.extend_from_slice(&u32::try_from(n).map_err(|_| invalid())?.to_le_bytes());
    write(&mut file)?;
    let (header, body) = file.split_at_mut_checked(62).ok_or_else(invalid)?;
    if body.len() != n {
        return Err(invalid());
    }
    let tag = XChaCha20Poly1305::new((&*key).into())
        .encrypt_inout_detached((&nonce).into(), header, body.into())
        .map_err(|_| invalid())?;
    file.extend_from_slice(&tag);
    Ok(file)
}
