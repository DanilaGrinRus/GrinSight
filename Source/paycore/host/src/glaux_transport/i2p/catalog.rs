//! Optional, short-lived bootstrap data. The router verifies the signed SU3
//! bundles again. Never persist a router identity, a tunnel or a contact here.
use crate::module_file::ModuleFile;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use fly_i2p::{MAX_BUNDLES, MAX_CATALOG};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const TTL: u64 = 30 * 60;
const DOMAIN: &[u8] = b"GrinSight GlauxMail signed I2P catalog v1";

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    at: u64,
    bundles: Vec<String>,
}

fn private_mail_dir(path: &Path) -> io::Result<()> {
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let meta = std::fs::symlink_metadata(path)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            if !meta.is_dir() || meta.is_symlink() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn file(dir: &Path, key: &[u8; 32]) -> io::Result<ModuleFile> {
    let parent = dir.join("glaux-mail-v1");
    private_mail_dir(&parent)?;
    let path = parent.join("i2p-catalog-v1");
    private_mail_dir(&path)?;
    ModuleFile::new(path, key, DOMAIN, 2 * MAX_CATALOG)
}

fn valid(bundles: &[Vec<u8>]) -> bool {
    (1..=MAX_BUNDLES).contains(&bundles.len())
        && bundles.iter().all(|b| !b.is_empty())
        && bundles
            .iter()
            .try_fold(MAX_CATALOG, |left, b| left.checked_sub(b.len()))
            .is_some()
}

impl Saved {
    fn decode(self, now: u64) -> Option<Vec<Vec<u8>>> {
        if now.checked_sub(self.at)? >= TTL || self.bundles.len() > MAX_BUNDLES {
            return None;
        }
        let data = self
            .bundles
            .into_iter()
            .map(|b| STANDARD.decode(b))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        valid(&data).then_some(data)
    }
}

pub(super) fn load(dir: &Path, key: &[u8; 32]) -> Option<Vec<Vec<u8>>> {
    let file = file(dir, key).ok()?;
    if !crate::profile::file_kind(&file.directory().join("state.bin")).ok()? {
        return None;
    }
    let saved = file.load::<Saved>().ok()?;
    saved.decode(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}

pub(super) fn save(
    dir: &Path,
    key: &[u8; 32],
    at: SystemTime,
    bundles: Vec<Vec<u8>>,
) -> io::Result<()> {
    if !valid(&bundles) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let at = at
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    file(dir, key)?.save(&Saved {
        at,
        bundles: bundles.into_iter().map(|b| STANDARD.encode(b)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_or_future_catalog_is_ignored() {
        let saved = || Saved {
            at: 5000,
            bundles: vec![STANDARD.encode([1, 2])],
        };
        assert_eq!(saved().decode(5000 + TTL - 1), Some(vec![vec![1, 2]]));
        assert!(saved().decode(5000 + TTL).is_none());
        assert!(saved().decode(4999).is_none());
        assert!(!valid(&[]));
        assert!(!valid(&[Vec::new()]));
        assert!(valid(&vec![vec![1]; MAX_BUNDLES]));
        assert!(!valid(&vec![vec![1]; MAX_BUNDLES + 1]));
        assert!(!valid(&[vec![1; MAX_CATALOG], vec![2]]));
    }

    #[test]
    fn unexpected_file_is_not_replaced_by_catalog() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let path = dir.join("glaux-mail-v1");
        std::fs::write(&path, b"existing")?;
        assert!(load(dir, &[1; 32]).is_none());
        assert!(save(dir, &[1; 32], SystemTime::now(), vec![vec![1]]).is_err());
        assert_eq!(std::fs::read(path)?, b"existing");
        Ok(())
    }

    #[test]
    fn catalog_requires_the_same_profile_and_intact_file() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let key = [1; 32];
        let data = vec![b"public sample".to_vec()];
        assert!(load(dir, &key).is_none());
        save(dir, &key, SystemTime::now(), data.clone())?;
        assert_eq!(load(dir, &key), Some(data));
        assert!(load(dir, &[2; 32]).is_none());
        let path = file(dir, &key)?.directory().join("state.bin");
        let mut bytes = std::fs::read(&path)?;
        bytes[5] ^= 1;
        std::fs::write(path, bytes)?;
        assert!(load(dir, &key).is_none());
        Ok(())
    }
}
