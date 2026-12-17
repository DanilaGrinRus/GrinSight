//! A generation is one immutable container. The marker cannot select half a pair.
//! This cache never replaces the mandatory local store, journal or imported M3.
use super::wire::Offer;
use super::VerifiedPair;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

const DIRECTORY: &str = "gszkr-v1";
const MARKER: &str = "selected";
const BANKS: [&str; 2] = ["a.pair", "b.pair"];
const MAGIC: &[u8; 8] = b"GSZKR01\0";
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "inconsistent GSZKR generation")
}

fn ordinary(path: &Path, limit: u64) -> io::Result<File> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        }
    }
    if !meta.file_type().is_file() || meta.len() > limit {
        return Err(invalid());
    }
    File::open(path)
}

fn atomic(
    dir: &Path,
    name: &str,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    write(staged.as_file_mut())?;
    staged.as_file().sync_all()?;
    staged
        .persist(dir.join(name))
        .map_err(|e| e.error)?
        .sync_all()?;
    fly_chain_headers::chain::sync_directory(dir)
}

fn digest(m3: &[u8], m5: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::new()
        .chain_update(Sha256::digest(m3))
        .chain_update(Sha256::digest(m5))
        .finalize()
        .into()
}
#[derive(PartialEq)]
struct Marker {
    bank: usize,
    id: [u8; 32],
    seal: [u8; 32],
}
fn marker(dir: &Path) -> io::Result<Marker> {
    let mut f = ordinary(&dir.join(MARKER), 65)?;
    let mut slot = [0u8; 1];
    f.read_exact(&mut slot)?;
    if slot[0] > 1 {
        return Err(invalid());
    }
    let mut id = [0; 32];
    f.read_exact(&mut id)?;
    let mut seal = [0; 32];
    f.read_exact(&mut seal)?;
    Ok(Marker {
        bank: slot[0] as usize,
        id,
        seal,
    })
}
fn bytes(dir: &Path, bank: usize) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut f = ordinary(
        &dir.join(BANKS.get(bank).ok_or_else(invalid)?),
        6 * 1024 * 1024 + 16,
    )?;
    let mut data = [0u8; 8];
    f.read_exact(&mut data)?;
    if &data != MAGIC {
        return Err(invalid());
    }
    let mut part = |limit: usize| -> io::Result<Vec<u8>> {
        let mut length = [0u8; 4];
        f.read_exact(&mut length)?;
        let size = u32::from_be_bytes(length) as usize;
        if size == 0 || size > limit.min(3 * 1024 * 1024) {
            return Err(invalid());
        }
        let mut data = vec![0; size];
        f.read_exact(&mut data)?;
        Ok(data)
    };
    let m3 = part(gpu_point::resume::MAX_POINT_BYTES)?;
    let m5 = part(grin_kernel_verify::MAX_POINT_BYTES)?;
    if f.read(&mut data)? != 0 {
        return Err(invalid());
    }
    Ok((m3, m5))
}

pub(super) fn restore(root: &Path, now: u64) -> io::Result<VerifiedPair> {
    let dir = root.join(DIRECTORY);
    gpu_point::store::Store::check_directory(&dir)?;
    let Marker { bank, id, seal } = marker(&dir)?;
    let open = |n| -> io::Result<VerifiedPair> {
        let (m3, m5) = bytes(&dir, n)?;
        if digest(&m3, &m5) != seal {
            return Err(invalid());
        }
        let pair = VerifiedPair::verify_candidate(&m3, &m5, now)?;
        if Offer::new(&pair)?.id != id {
            return Err(invalid());
        }
        Ok(pair)
    };
    open(bank).or_else(|first| open(bank ^ 1).map_err(|_| first))
}

pub(super) struct Prepared {
    dir: std::path::PathBuf,
    record: Marker,
    previous: usize,
    pair: VerifiedPair,
}

fn write_bank(dir: &Path, n: usize, pair: &VerifiedPair) -> io::Result<()> {
    let (m3, m5) = pair.export_bytes();
    atomic(dir, BANKS.get(n).ok_or_else(invalid)?, |f| {
        f.write_all(MAGIC)?;
        for data in [m3, m5] {
            f.write_all(
                &u32::try_from(data.len())
                    .map_err(|_| invalid())?
                    .to_be_bytes(),
            )?;
            f.write_all(data)?;
        }
        Ok(())
    })?;
    let (a, b) = bytes(dir, n)?;
    if a != m3 || b != m5 {
        return Err(invalid());
    }
    Ok(())
}

// The large writes and all hashing run on a worker. Only the owner can
// commit a prepared generation after checking the selected branch again.
pub(super) fn prepare(root: &Path, pair: VerifiedPair) -> io::Result<Prepared> {
    let dir = root.join(DIRECTORY);
    match fs::create_dir(&dir) {
        Ok(()) => fly_chain_headers::chain::sync_directory(root)?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    gpu_point::store::Store::check_directory(&dir)?;
    let previous = match marker(&dir) {
        Ok(Marker { bank, seal, .. }) => {
            // Never stage over the only sound copy after recovery from the mirror.
            let sound = |n| bytes(&dir, n).is_ok_and(|(a, b)| digest(&a, &b) == seal);
            if sound(bank) {
                bank
            } else if sound(bank ^ 1) {
                bank ^ 1
            } else {
                return Err(invalid());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => 1,
        Err(e) => return Err(e),
    };
    let offer = Offer::new(&pair)?;
    let (m3, m5) = pair.export_bytes();

    let bank = previous ^ 1;
    write_bank(&dir, bank, &pair)?;
    let record = Marker {
        bank,
        id: offer.id,
        seal: digest(m3, m5),
    };
    Ok(Prepared {
        dir,
        record,
        previous,
        pair,
    })
}

impl Prepared {
    pub fn commit(&self) -> io::Result<()> {
        let dir = &self.dir;
        let record = &self.record;
        let bank = record.bank;
        gpu_point::store::Store::check_directory(dir)?;
        atomic(dir, MARKER, |f| {
            f.write_all(&[u8::try_from(bank).map_err(|_| invalid())?])?;
            f.write_all(&record.id)?;
            f.write_all(&record.seal)
        })?;
        if &marker(dir)? != record {
            return Err(invalid());
        }

        Ok(())
    }
    pub fn mirror(self) -> io::Result<()> {
        if marker(&self.dir)? != self.record {
            return Err(invalid());
        }
        write_bank(&self.dir, self.previous, &self.pair)
    }
}

#[cfg(test)]
pub(super) fn publish(root: &Path, pair: &VerifiedPair, stop_after: u8) -> io::Result<()> {
    let prepared = prepare(root, pair.clone())?;
    if stop_after == 1 {
        return Err(io::Error::other("interrupted before commit"));
    }
    prepared.commit()?;
    if stop_after == 2 {
        return Err(io::Error::other("interrupted after commit"));
    }
    prepared.mirror()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::zerorisk::{OLD_M3, OLD_M5, RELEASE_KERNELS, RELEASE_RECEIPT};
    #[test]
    fn committed_or_previous_pair_survives_interrupt_and_corruption() -> io::Result<()> {
        let now = 2_000_000_000;
        let old = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, now)?;
        let new = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, now)?;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let dir = root.join(DIRECTORY);
        publish(root, &old, 0)?;
        // Exercise the actual atomic writer with a short write followed by
        // ENOSPC. Never fill a real disk or rewrite the user's data.
        for target in [BANKS[1 - marker(&dir)?.bank], MARKER] {
            let failed = atomic(&dir, target, |out| {
                out.write_all(b"partial")?;
                Err(io::ErrorKind::StorageFull.into())
            });
            assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::StorageFull);
            assert_eq!(restore(root, now)?.export_bytes(), old.export_bytes());
            assert_eq!(fs::read_dir(&dir)?.count(), 3);
        }
        fs::write(dir.join(BANKS[marker(&dir)?.bank]), b"torn")?;
        assert_eq!(restore(root, now)?.export_bytes(), old.export_bytes());
        assert!(publish(root, &new, 1).is_err());
        assert_eq!(restore(root, now)?.export_bytes(), old.export_bytes());
        assert!(publish(root, &new, 2).is_err());
        assert_eq!(restore(root, now)?.export_bytes(), new.export_bytes());
        publish(root, &new, 0)?;
        let bank = marker(&dir)?.bank;
        fs::write(dir.join(BANKS[bank]), b"corrupt")?;
        assert_eq!(restore(root, now)?.export_bytes(), new.export_bytes());
        fs::write(dir.join(BANKS[1 - bank]), b"corrupt")?;
        assert!(restore(root, now).is_err());
        // No mandatory ZeroRisk data is created or repaired by this cache.
        assert!(!root.join("gpu-point").exists());
        assert!(!root.join("zerorisk-required-v1").exists());
        Ok(())
    }
}
