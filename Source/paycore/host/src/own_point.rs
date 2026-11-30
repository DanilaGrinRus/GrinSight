//! The host authenticates checkpoints saved by this unlocked profile.
use crate::{profile::{file_kind, Secrets}, session};
use fly_paycore_bridge::chain_port::MAX_POINT_LEN;
use grin_core::{core::hash::HashWriter, ser::Writer};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{fs::File, io::{self, Read, Write}, path::{Path, PathBuf}};
use zeroize::Zeroizing;

const FILE: &str = "owned-point-v1.json";
const MAX_FILE_LEN: usize = MAX_POINT_LEN.saturating_mul(6).saturating_add(256);
pub(crate) const REFUSED: &str = "the saved starting point could not be authenticated";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    record: String,
    mac: String,
}

/// The authentication key never leaves the host.
pub(crate) struct OwnPoint {
    path: PathBuf,
    key: Zeroizing<[u8; 32]>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, REFUSED)
}

fn digest(record: &str) -> io::Result<[u8; 32]> {
    if record.is_empty() || record.len() > MAX_POINT_LEN {
        return Err(invalid());
    }
    let mut writer = HashWriter::default();
    writer.write_fixed_bytes(record.as_bytes()).map_err(|_| invalid())?;
    let mut result = [0; 32];
    writer.finalize(&mut result);
    Ok(result)
}

impl OwnPoint {
    pub(crate) fn new(profile: &Path, secrets: &Secrets) -> io::Result<Self> {
        let mut mac = Hmac::<Sha256>::new_from_slice(secrets.guard_wrap.as_ref())
            .map_err(|_| invalid())?;
        mac.update(b"GrinSight owned starting point v1");
        mac.update(&[secrets.network.tag()]);
        mac.update(&secrets.instance);
        Ok(Self {
            path: session::chain_dir(profile, &secrets.instance).join(FILE),
            key: Zeroizing::new(mac.finalize().into_bytes().into()),
        })
    }

    fn checked_directory(&self) -> io::Result<&Path> {
        let directory = self.path.parent().ok_or_else(invalid)?;
        let metadata = directory.symlink_metadata()?;
        if !metadata.file_type().is_dir() {
            return Err(invalid());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE_POINT: u32 = 0x400;
            if metadata.file_attributes() & REPARSE_POINT != 0 {
                return Err(invalid());
            }
        }
        Ok(directory)
    }

    fn check_path(&self) -> io::Result<bool> {
        match file_kind(&self.path) {
            Ok(true) => Ok(true),
            Ok(false) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn authenticate(&self, digest: &[u8; 32]) -> io::Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key.as_ref()).map_err(|_| invalid())?;
        mac.update(digest);
        Ok(mac)
    }

    /// Re-read the receipt at every chain worker launch. The worker accepts
    /// the saved record only while its exact digest still matches.
    pub(crate) fn approved_digest(&self) -> io::Result<Option<[u8; 32]>> {
        self.checked_directory()?;
        if !self.check_path()? {
            return Ok(None);
        }
        let mut body = String::new();
        let cap = u64::try_from(MAX_FILE_LEN.saturating_add(1)).map_err(|_| invalid())?;
        File::open(&self.path)?.take(cap).read_to_string(&mut body)?;
        if body.len() > MAX_FILE_LEN {
            return Err(invalid());
        }
        let saved: Saved = serde_json::from_str(&body).map_err(|_| invalid())?;
        let digest = digest(&saved.record)?;
        let tag = crate::profile::unhex::<32>(&saved.mac).ok_or_else(invalid)?;
        self.authenticate(&digest)?.verify_slice(&tag).map_err(|_| invalid())?;
        Ok(Some(digest))
    }

    /// Publish a single durable envelope whose inner record is unchanged.
    /// Only the host request that obtained a verified point calls this.
    pub(crate) fn save(&self, record: String) -> io::Result<u64> {
        let digest = digest(&record)?;
        let point: serde_json::Value = serde_json::from_str(&record).map_err(|_| invalid())?;
        let height = point.get("height").and_then(serde_json::Value::as_u64).ok_or_else(invalid)?;
        self.check_path()?;
        let mac = crate::profile::hex(&self.authenticate(&digest)?.finalize().into_bytes());
        let directory = self.checked_directory()?.canonicalize()?;
        let target = directory.join(FILE);
        let mut file = tempfile::Builder::new().prefix(".owned-point-").tempfile_in(&directory)?;
        serde_json::to_writer(file.as_file_mut(), &Saved { record, mac }).map_err(io::Error::other)?;
        file.as_file_mut().write_all(b"\n")?;
        file.as_file_mut().sync_all()?;
        file.persist(target).map_err(|e| e.error)?;
        #[cfg(all(unix, not(target_os = "emscripten")))]
        File::open(directory)?.sync_all()?;
        Ok(height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_point_authenticates_only_for_its_profile_and_record() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let mut secrets = Secrets {
            network: crate::Network::Automated,
            seed: Zeroizing::new(Vec::new()),
            root: Zeroizing::new([0; 32]),
            guard_wrap: Zeroizing::new([7; 32]),
            instance: [1; 16],
            account: 0,
            backup_pending: false,
        };
        let owner = OwnPoint::new(&profile, &secrets)?;
        std::fs::create_dir_all(owner.path.parent().ok_or_else(invalid)?)?;
        assert_eq!(owner.approved_digest()?, None);
        let record = r#"{"height":17}"#;
        assert_eq!(owner.save(record.to_string())?, 17);
        assert_eq!(OwnPoint::new(&profile, &secrets)?.approved_digest()?, Some(digest(record)?));

        secrets.instance = [2; 16];
        let other = OwnPoint::new(&profile, &secrets)?;
        std::fs::create_dir_all(other.path.parent().ok_or_else(invalid)?)?;
        std::fs::copy(&owner.path, &other.path)?;
        assert!(other.approved_digest().is_err());

        let initial = std::fs::read_to_string(&owner.path)?;
        let saved: Saved = serde_json::from_str(&initial).map_err(io::Error::other)?;
        let altered = Saved { record: r#"{"height":18}"#.into(), ..saved };
        std::fs::write(&owner.path, serde_json::to_vec(&altered).map_err(io::Error::other)?)?;
        assert!(owner.approved_digest().is_err());
        Ok(())
    }
}
