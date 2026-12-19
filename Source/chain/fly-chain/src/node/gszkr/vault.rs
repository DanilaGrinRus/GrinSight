//! A generation is one immutable container. The marker cannot select half a pair.
//! This cache never replaces the mandatory local store, journal or imported M3.
use super::wire::Offer;
use super::VerifiedPair;
use crate::node::range_history::Candidate;
use sha2::{Digest, Sha256};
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

const BUNDLE: &[u8; 8] = b"GSZKR02\0";
type Generation = (VerifiedPair, Option<Candidate>);
struct Files {
    m3: Vec<u8>,
    m5: Vec<u8>,
    extra: Option<(Vec<u8>, Vec<u8>)>,
}

impl Files {
    fn seal(&self) -> [u8; 32] {
        let pair = digest(&self.m3, &self.m5);
        match &self.extra {
            None => pair,
            // M3 commits to the full header, M6 includes both version tags.
            Some((m51, m6)) => Sha256::new()
                .chain_update(b"GSZKR02/Mainnet/peer/046")
                .chain_update(pair)
                .chain_update(digest(m51, m6))
                .finalize()
                .into(),
        }
    }

    fn verify(self, now: u64) -> io::Result<Generation> {
        match self.extra {
            Some((m51, m6)) => super::verify_bundle(&self.m3, &self.m5, &m51, &m6, now)
                .map(|(p, r)| (p, Some(r)))
                .map_err(|_| invalid()),
            None => Ok((
                VerifiedPair::verify_candidate(&self.m3, &self.m5, now)?,
                None,
            )),
        }
    }
}

fn digest(m3: &[u8], m5: &[u8]) -> [u8; 32] {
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
fn bytes(dir: &Path, bank: usize) -> io::Result<Files> {
    let mut f = ordinary(
        &dir.join(BANKS.get(bank).ok_or_else(invalid)?),
        12 * 1024 * 1024 + 24,
    )?;
    let mut data = [0u8; 8];
    f.read_exact(&mut data)?;
    let full = &data == BUNDLE;
    if !full && &data != MAGIC {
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
    let extra = if full {
        Some((
            part(grin_kernel_verify::history::LIMIT)?,
            part(grin_rangeproof_verify::MAX_POINT_BYTES)?,
        ))
    } else {
        None
    };
    if f.read(&mut data)? != 0 {
        return Err(invalid());
    }
    Ok(Files { m3, m5, extra })
}

pub(in crate::node) fn restore(root: &Path, now: u64) -> io::Result<Generation> {
    let dir = root.join(DIRECTORY);
    gpu_point::store::Store::check_directory(&dir)?;
    let Marker { bank, id, seal } = marker(&dir)?;
    let open = |n| -> io::Result<Generation> {
        let files = bytes(&dir, n)?;
        if files.seal() != seal {
            return Err(invalid());
        }
        let (pair, range) = files.verify(now)?;
        if Offer::new(&pair)?.id != id {
            return Err(invalid());
        }
        Ok((pair, range))
    };
    open(bank).or_else(|first| open(bank ^ 1).map_err(|_| first))
}

pub(in crate::node) struct Prepared {
    dir: std::path::PathBuf,
    record: Marker,
    previous: usize,
    pair: VerifiedPair,
    range: Option<Candidate>,
    prior: Option<Marker>,
}

fn write_bank(
    dir: &Path,
    n: usize,
    pair: &VerifiedPair,
    range: Option<&Candidate>,
) -> io::Result<[u8; 32]> {
    let (m3, m5) = pair.export_bytes();
    let extra = match (pair.export_history(), range) {
        (Some((_, m51)), Some(r)) => Some([m51, r.raw()]),
        (None, None) => None,
        _ => return Err(invalid()),
    };
    atomic(dir, BANKS.get(n).ok_or_else(invalid)?, |f| {
        f.write_all(if extra.is_some() { BUNDLE } else { MAGIC })?;
        for data in [m3, m5].into_iter().chain(extra.into_iter().flatten()) {
            f.write_all(
                &u32::try_from(data.len())
                    .map_err(|_| invalid())?
                    .to_be_bytes(),
            )?;
            f.write_all(data)?;
        }
        Ok(())
    })?;
    let saved = bytes(dir, n)?;
    if saved.m3 != m3
        || saved.m5 != m5
        || saved
            .extra
            .as_ref()
            .map(|(a, b)| [a.as_slice(), b.as_slice()])
            != extra
    {
        return Err(invalid());
    }
    Ok(saved.seal())
}

// The large writes and all hashing run on a worker. Only the owner can
// commit a prepared generation after checking the selected branch again.
pub(in crate::node) fn prepare_bundle(
    root: &Path,
    pair: VerifiedPair,
    range: &Candidate,
) -> io::Result<Prepared> {
    prepare(root, pair, Some(range.clone()))
}

fn prepare(root: &Path, pair: VerifiedPair, range: Option<Candidate>) -> io::Result<Prepared> {
    let dir = root.join(DIRECTORY);
    match fs::create_dir(&dir) {
        Ok(()) => fly_chain_headers::chain::sync_directory(root)?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    gpu_point::store::Store::check_directory(&dir)?;
    let prior = current(&dir)?;
    let previous = match prior.as_ref() {
        Some(m) => {
            let bank = m.bank;
            // Never stage over the only sound copy after recovery from the mirror.
            let sound = |n| bytes(&dir, n).is_ok_and(|f| f.seal() == m.seal);
            if sound(bank) {
                bank
            } else if sound(bank ^ 1) {
                bank ^ 1
            } else {
                return Err(invalid());
            }
        }
        None => 1,
    };
    let offer = Offer::new(&pair)?;
    let bank = previous ^ 1;
    let seal = write_bank(&dir, bank, &pair, range.as_ref())?;
    let record = Marker {
        bank,
        id: offer.id,
        seal,
    };
    Ok(Prepared {
        dir,
        record,
        previous,
        pair,
        range,
        prior,
    })
}

fn current(dir: &Path) -> io::Result<Option<Marker>> {
    match marker(dir) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Prepared {
    pub fn commit(&self) -> io::Result<()> {
        let dir = &self.dir;
        let record = &self.record;
        let bank = record.bank;
        gpu_point::store::Store::check_directory(dir)?;
        if current(dir)? != self.prior || bytes(dir, bank)?.seal() != record.seal {
            return Err(invalid());
        }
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
        write_bank(&self.dir, self.previous, &self.pair, self.range.as_ref()).map(|_| ())
    }
}

#[cfg(test)]
pub(super) fn publish(root: &Path, pair: &VerifiedPair, stop_after: u8) -> io::Result<()> {
    let prepared = prepare(root, pair.clone(), None)?;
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
    fn staged_files_cannot_replace_a_selected_set_after_damage() -> io::Result<()> {
        use crate::node::zerorisk::RELEASE_HISTORY;
        let time = 2_000_000_000;
        let m6 = include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint");
        let (pair, range) = super::super::verify_bundle(
            RELEASE_RECEIPT,
            RELEASE_KERNELS,
            RELEASE_HISTORY,
            m6,
            time,
        )
        .map_err(io::Error::other)?;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let dir = root.join(DIRECTORY);
        let write = || prepare_bundle(root, pair.clone(), &range);
        let initial = write()?;
        initial.commit()?;
        initial.mirror()?;
        let previous = marker(&dir)?;
        let next = write()?;
        let staged = dir.join(BANKS[next.record.bank]);
        let mut raw = fs::read(&staged)?;
        // Lengths, M3, M5 and the catalog's pair id are unchanged.
        *raw.last_mut().unwrap() ^= 1;
        fs::write(&staged, raw)?;
        assert!(next.commit().is_err());
        assert!(marker(&dir)? == previous);
        let (history, proof) = restore(root, time)?;
        assert_eq!(history.export_history(), pair.export_history());
        assert_eq!(proof.unwrap().raw(), m6);
        let mirror = write()?;
        mirror.commit()?;
        mirror.mirror()?;
        fs::write(dir.join(BANKS[marker(&dir)?.bank]), b"torn")?;
        assert_eq!(restore(root, time)?.1.unwrap().raw(), m6);
        Ok(())
    }

    #[test]
    fn committed_or_previous_pair_survives_interrupt_and_corruption() -> io::Result<()> {
        let now = 2_000_000_000;
        let obsolete = VerifiedPair::open(OLD_M3, OLD_M5, now)?;
        let rejected = tempfile::tempdir()?;
        publish(rejected.path(), &obsolete, 0)?;
        assert!(restore(rejected.path(), now).is_err());
        let old = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, now)?;
        let (new, range) = super::super::verify_bundle(
            RELEASE_RECEIPT,
            RELEASE_KERNELS,
            crate::node::zerorisk::RELEASE_HISTORY,
            include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint"),
            now,
        ).map_err(io::Error::other)?;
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
            assert_eq!(restore(root, now)?.0.export_bytes(), old.export_bytes());
            assert_eq!(fs::read_dir(&dir)?.count(), 3);
        }
        fs::write(dir.join(BANKS[marker(&dir)?.bank]), b"torn")?;
        assert_eq!(restore(root, now)?.0.export_bytes(), old.export_bytes());
        let stage = || prepare_bundle(root, new.clone(), &range);
        drop(stage()?);
        assert!(restore(root, now)?.0.export_history().is_none());
        stage()?.commit()?;
        assert_eq!(restore(root, now)?.0.export_history(), new.export_history());
        let mirror = stage()?;
        mirror.commit()?;
        mirror.mirror()?;
        let bank = marker(&dir)?.bank;
        fs::write(dir.join(BANKS[bank]), b"corrupt")?;
        assert_eq!(restore(root, now)?.0.export_history(), new.export_history());
        fs::write(dir.join(BANKS[1 - bank]), b"corrupt")?;
        assert!(restore(root, now).is_err());
        // No mandatory ZeroRisk data is created or repaired by this cache.
        assert!(!root.join("gpu-point").exists());
        assert!(!root.join("zerorisk-required-v1").exists());
        Ok(())
    }
}
