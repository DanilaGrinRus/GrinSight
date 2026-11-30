//! Recovery of a profile whose process stopped before committing its vault.
use super::{create_directory, hex, previous_chain, remove_wallet_dir, Places};
use crate::profile::{self, Lease, ProfileError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_MARKER_BYTES: u64 = 256 * 1024;
const MAX_VAULT_BYTES: u64 = 8 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    directories: [PathBuf; 2],
    vault_sha256: [u8; 32],
}

struct Target {
    directory: PathBuf,
    ownership: PathBuf,
}

struct Paths {
    marker: PathBuf,
    targets: [Target; 2],
}

impl Paths {
    fn new(places: &Places, instance: &str) -> Self {
        let owner = format!("creating-{instance}.owner");
        Self {
            marker: places.profile.join(format!("creating-{instance}.json")),
            targets: [
                Target {
                    directory: places.profile.join(format!("wallet-{instance}")),
                    ownership: places.profile.join(&owner),
                },
                Target {
                    directory: places.guard_root.join(instance),
                    ownership: places.guard_root.join(owner),
                },
            ],
        }
    }

    fn directories(&self) -> [PathBuf; 2] {
        self.targets
            .each_ref()
            .map(|target| target.directory.clone())
    }
}

fn invalid_marker() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid profile creation marker",
    )
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn absent(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(err) => Err(err),
    }
}

fn read_file(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    match profile::file_kind(path) {
        Ok(true) => {}
        Ok(false) => return Err(invalid_marker()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |n| n > limit) {
        return Err(invalid_marker());
    }
    Ok(Some(bytes))
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent().ok_or_else(invalid_marker)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    let directory = parent(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
        File::options()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(directory)?
            .sync_all()?;
    }
    #[cfg(all(unix, not(target_os = "emscripten")))]
    File::open(directory)?.sync_all()?;
    #[cfg(any(target_os = "emscripten", not(any(windows, unix))))]
    let _ = directory;
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = parent(path)?;
    #[cfg(windows)]
    let directory = directory.canonicalize()?;
    let name = path.file_name().ok_or_else(invalid_marker)?;
    let mut file = tempfile::Builder::new()
        .prefix(".creating-")
        .tempfile_in(&directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    let target = directory.join(name);
    if cfg!(target_os = "emscripten") {
        // Only the leased browser module sees these files.
        if !absent(&target)? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        file.persist(target).map_err(|err| err.error)?;
    } else {
        file.persist_noclobber(target).map_err(|err| err.error)?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn remove_owned_dir(path: &Path) -> io::Result<()> {
    if previous_chain::directory(path)? {
        remove_wallet_dir(path)?;
        sync_parent(path)?;
    }
    Ok(())
}

pub(crate) struct UnpublishedProfile {
    paths: Paths,
    marker_sha256: [u8; 32],
    owned_dirs: Vec<PathBuf>,
    owned_files: Vec<PathBuf>,
    published: bool,
}

impl UnpublishedProfile {
    /// The caller keeps the profile lease until this attempt is published
    /// or disposed of. File identities are never accepted from a request.
    pub(crate) fn begin(
        _lease: &Lease,
        places: &Places,
        instance: &[u8; 16],
        vault: &str,
    ) -> io::Result<Self> {
        let paths = Paths::new(places, &hex(instance));
        for target in &paths.targets {
            if !absent(&target.directory)? || !absent(&target.ownership)? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "profile creation target",
                ));
            }
        }
        let marker = Marker {
            directories: paths.directories(),
            vault_sha256: sha256(vault.as_bytes()),
        };
        let bytes = serde_json::to_vec(&marker).map_err(io::Error::other)?;
        write_new(&paths.marker, &bytes)?;
        sync_parent(&paths.marker)?;
        Ok(Self {
            paths,
            marker_sha256: sha256(&bytes),
            owned_dirs: Vec::new(),
            owned_files: Vec::new(),
            published: false,
        })
    }

    pub(crate) fn create_dir(&mut self, path: PathBuf) -> io::Result<()> {
        let target = self
            .paths
            .targets
            .iter()
            .find(|target| target.directory == path)
            .ok_or_else(invalid_marker)?;
        if !absent(&target.directory)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "profile creation target",
            ));
        }
        // The companion file records the checked absence before mkdir, so
        // even a stop between mkdir and writing the journal is recoverable.
        write_new(&target.ownership, &self.marker_sha256)?;
        self.owned_files.push(target.ownership.clone());
        sync_parent(&target.ownership)?;
        create_directory(&path, false)?;
        self.owned_dirs.push(path.clone());
        sync_parent(&path)
    }

    pub(crate) fn published(mut self) {
        self.published = true;
        // A published vault must survive even if cleanup is deferred.
        if sync_parent(&self.paths.marker).is_ok() {
            let _ = self.finish();
        }
    }

    fn finish(&self) -> io::Result<()> {
        for owner in &self.owned_files {
            remove_file(owner)?;
        }
        remove_file(&self.paths.marker)
    }

    fn rollback(&self) -> io::Result<()> {
        for directory in self.owned_dirs.iter().rev() {
            remove_owned_dir(directory)?;
        }
        self.finish()
    }
}

impl Drop for UnpublishedProfile {
    fn drop(&mut self) {
        if !self.published {
            // Keep the marker and its evidence on failure, to retry at
            // startup while the profile lease is held again.
            let _ = self.rollback();
        }
    }
}

fn recover_marker(places: &Places, paths: &Paths) -> io::Result<&'static str> {
    let bytes = read_file(&paths.marker, MAX_MARKER_BYTES)?.ok_or(io::ErrorKind::NotFound)?;
    let marker: Marker = serde_json::from_slice(&bytes).map_err(|_| invalid_marker())?;
    if marker.directories != paths.directories() {
        return Err(invalid_marker());
    }
    let published = match read_file(&places.profile.join(profile::FILE), MAX_VAULT_BYTES)? {
        Some(vault) if sha256(&vault) == marker.vault_sha256 => true,
        Some(_) => return Err(invalid_marker()),
        None => false,
    };

    // Validate every directory before removing any of them. A companion
    // left by this exact attempt proves the earlier pre-existence check.
    let digest = sha256(&bytes);
    for target in &paths.targets {
        let ownership = read_file(&target.ownership, 32)?;
        if ownership.as_deref().is_some_and(|bytes| bytes != digest)
            || (!published && previous_chain::directory(&target.directory)? && ownership.is_none())
        {
            return Err(invalid_marker());
        }
    }
    if !published {
        for target in &paths.targets {
            remove_owned_dir(&target.directory)?;
        }
    }
    for target in &paths.targets {
        remove_file(&target.ownership)?;
    }
    remove_file(&paths.marker)?;
    Ok(if published { "published" } else { "removed" })
}

fn quarantine(marker: &Path) -> io::Result<()> {
    let bad = marker.with_extension("bad");
    if !absent(&bad)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(marker, bad)?;
    sync_parent(marker)
}

fn event(result: &str) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "host.creation_recovery",
        "params": {"result": result},
    })
    .to_string()
}

pub(crate) fn recover(places: &Places) -> Vec<String> {
    let Ok(entries) = fs::read_dir(&places.profile) else {
        return vec![event("deferred")];
    };
    let instances: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let instance = name
                .to_str()?
                .strip_prefix("creating-")?
                .strip_suffix(".json")?;
            (instance.len() == 32
                && instance
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
            .then(|| instance.to_owned())
        })
        .collect();
    if instances.is_empty() {
        return Vec::new();
    }
    let _lease = match Lease::acquire(&places.profile) {
        Ok(lease) => lease,
        Err(ProfileError::Busy) => return Vec::new(),
        Err(_) => return vec![event("deferred")],
    };
    instances
        .into_iter()
        .filter_map(|instance| {
            let paths = Paths::new(places, &instance);
            match recover_marker(places, &paths) {
                Ok(result) => Some(event(result)),
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    Some(event(if quarantine(&paths.marker).is_ok() {
                        "quarantined"
                    } else {
                        "deferred"
                    }))
                }
                Err(_) => Some(event("deferred")),
            }
        })
        .collect()
}

pub(crate) fn checkpoint(_extra: &serde_json::Value, _phase: &str) {
    #[cfg(feature = "test-chain")]
    if _extra
        .get("creation_stop")
        .and_then(serde_json::Value::as_str)
        == Some(_phase)
    {
        // The integration test kills this dedicated process after the
        // indicated durable step. No fault injection in product builds.
        let note = serde_json::json!({
            "jsonrpc": "2.0", "method": "host.test_creation_stage", "params": {"stage": _phase}
        });
        println!("{note}");
        let _ = std::io::stdout().flush();
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}
