//! Local-only proof history. A single pointer names one complete M3 + M5.1
//! generation. The mandatory policy lives outside both banks.
#[cfg(test)]
mod tests;
use super::{enroll, exists, VerifiedPair, REQUIRED, STORE};
use fly_chain_headers::chain::sync_directory;
use gpu_point::store::Store;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const POLICY: &str = "kernel-history-v1";
const SELECTED: &str = "m51-current";
const BANKS: [&str; 2] = ["m51-a.pair", "m51-b.pair"];
const M3: usize = gpu_point::resume::MAX_POINT_BYTES;
const M51: usize = grin_kernel_verify::history::LIMIT;
const MAGIC: &[u8; 8] = b"GS51AB1\0";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "M5.1 history required; import the matching .gsz and .gsk51 again",
    )
}

fn read(file: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let opened = fly_chain_state::files::read_regular(file)?;
    let meta = opened.metadata()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit as u64 {
        return Err(invalid());
    }
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).map_err(|_| invalid())?);
    opened
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(buf)
}

pub(in crate::node) fn hashes(a: &[u8], b: &[u8]) -> [String; 2] {
    [a, b].map(|part| format!("{:x}", Sha256::digest(part)))
}

fn selection(dir: &Path) -> io::Result<Option<Vec<u8>>> {
    let path = dir.join(SELECTED);
    if exists(&path)? {
        // A malformed pointer is still a mandatory policy. A successful
        // explicit import can repair it without treating it as a first run.
        let metadata = path.symlink_metadata()?;
        if metadata.is_file() && (metadata.len() == 0 || metadata.len() > 41) {
            return Ok(Some(Vec::new()));
        }
        Ok(Some(read(&path, 41)?))
    } else {
        Ok(None)
    }
}

fn unpack(buf: &[u8]) -> io::Result<(&[u8], &[u8])> {
    let (size, files) = buf.split_at_checked(4).ok_or_else(invalid)?;
    let n = u32::from_be_bytes(size.try_into().map_err(|_| invalid())?) as usize;
    let (a, b) = files.split_at_checked(n).ok_or_else(invalid)?;
    if a.is_empty() || a.len() > M3 || b.is_empty() || b.len() > M51 {
        return Err(invalid());
    }
    Ok((a, b))
}

fn selected_bank(marker: &[u8]) -> Option<(&'static str, &[u8; 32])> {
    let (magic, rest) = marker.split_at_checked(MAGIC.len())?;
    if magic != MAGIC {
        return None;
    }
    let (&slot, digest) = rest.split_first()?;
    Some((*BANKS.get(usize::from(slot))?, digest.try_into().ok()?))
}

fn restore(dir: &Path, now: u64) -> io::Result<VerifiedPair> {
    Store::check_directory(dir)?;
    let marker = selection(dir)?.ok_or_else(invalid)?;
    let (name, digest) = selected_bank(&marker).ok_or_else(invalid)?;
    let bytes = read(&dir.join(name), 4 + M3 + M51)?;
    if Sha256::digest(&bytes)[..] != digest[..] {
        return Err(invalid());
    }
    let (a, b) = unpack(&bytes)?;
    VerifiedPair::verify_history(a, b, now)
}

#[derive(Default)]
pub(in crate::node) enum History {
    #[default]
    Legacy,
    Verified(Box<VerifiedPair>),
    Damaged,
}

impl History {
    pub(in crate::node) fn load(root: &Path, now: u64) -> Self {
        let dir = root.join(STORE);
        let required = root.join(REQUIRED);
        let policy = required.join(POLICY);
        let result = (|| -> io::Result<Self> {
            // REQUIRED alone also belongs to M3 + M5 profiles. A published
            // M5.1 bank, however, must never be interpreted as a legacy pair.
            let local_policy = dir.join(POLICY);
            if !exists(&policy)? && !exists(&dir.join(SELECTED))? && !exists(&local_policy)? {
                for bank in BANKS {
                    if exists(&dir.join(bank))? {
                        return Err(invalid());
                    }
                }
                return Ok(Self::Legacy);
            }
            Store::check_directory(&required)?;
            let pair = restore(&dir, now)?;
            // Repair a missing marker only after the active pair verifies.
            for marker in [&policy, &local_policy] {
                if !exists(marker)? {
                    enroll(marker)?;
                }
                Store::check_directory(marker)?;
            }
            Ok(Self::Verified(Box::new(pair)))
        })();
        result.unwrap_or(Self::Damaged)
    }

    pub(in crate::node) fn required(&self) -> bool {
        !matches!(self, Self::Legacy)
    }

    pub(in crate::node) fn pair(&self) -> Option<&VerifiedPair> {
        match self {
            Self::Verified(pair) => Some(pair),
            _ => None,
        }
    }
}

/// Prepared on a worker. Dropping this object never changes the active slot.
pub(in crate::node) struct Prepared {
    pub(in crate::node) pair: VerifiedPair,
    dir: PathBuf,
    bank: NamedTempFile,
    old: Option<Vec<u8>>,
    seal: [u8; 32],
}

impl Prepared {
    pub(in crate::node) fn import(
        root: &Path,
        headers: &Path,
        history: &Path,
        expected: [String; 2],
        now: u64,
    ) -> io::Result<Self> {
        if expected.iter().any(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(invalid());
        }
        let a = read(headers, M3)?;
        let b = read(history, M51)?;
        if hashes(&a, &b) != expected {
            return Err(invalid());
        }
        let pair = VerifiedPair::verify_history(&a, &b, now)?;
        Self::stage(&root.join(STORE), pair)
    }

    fn stage(dir: &Path, pair: VerifiedPair) -> io::Result<Self> {
        Store::check_directory(dir)?;
        let old = selection(dir)?;
        let (a, b) = pair.export_history().ok_or_else(invalid)?;
        let mut bank = NamedTempFile::new_in(dir)?;
        bank.write_all(&u32::try_from(a.len()).map_err(|_| invalid())?.to_be_bytes())?;
        bank.write_all(a)?;
        bank.write_all(b)?;
        bank.as_file().sync_all()?;
        let written = read(bank.path(), 4 + M3 + M51)?;
        if unpack(&written)? != (a, b) {
            return Err(invalid());
        }
        let seal = Sha256::digest(&written).into();
        Ok(Self {
            pair,
            dir: dir.to_owned(),
            bank,
            old,
            seal,
        })
    }

    pub(in crate::node) fn replaces_exact_pair(&self) -> bool {
        self.old
            .as_deref()
            .and_then(selected_bank)
            .is_some_and(|(_, digest)| digest == &self.seal)
    }

    fn publish(self) -> io::Result<VerifiedPair> {
        Store::check_directory(&self.dir)?;
        let previous = self.old.as_deref().and_then(|m| m.get(8)).copied();
        let slot = u8::from(previous == Some(0));
        let name = BANKS.get(usize::from(slot)).ok_or_else(invalid)?;
        let mut marker = NamedTempFile::new_in(&self.dir)?;
        marker.write_all(MAGIC)?;
        marker.write_all(&[slot])?;
        marker.write_all(&self.seal)?;
        marker.as_file().sync_all()?;
        if selection(&self.dir)? != self.old
            || Sha256::digest(read(self.bank.path(), 4 + M3 + M51)?)[..] != self.seal
        {
            return Err(invalid());
        }
        self.bank
            .persist(self.dir.join(name))
            .map_err(|e| e.error)?;
        sync_directory(&self.dir)?;
        marker
            .persist(self.dir.join(SELECTED))
            .map_err(|e| e.error)?;
        sync_directory(&self.dir)?;
        Ok(self.pair)
    }

    pub(in crate::node) fn commit(self, root: &Path) -> io::Result<VerifiedPair> {
        if self.dir != root.join(STORE) {
            return Err(invalid());
        }
        let required = root.join(REQUIRED);
        Store::check_directory(&required)?;
        if exists(&required.join(POLICY))? {
            Store::check_directory(&required.join(POLICY))?;
        }
        let local_policy = self.dir.join(POLICY);
        if exists(&local_policy)? {
            Store::check_directory(&local_policy)?;
        }
        let pair = self.publish()?;
        enroll(&local_policy)?;
        if !exists(&required.join(POLICY))? {
            enroll(&required.join(POLICY))?;
        }
        Ok(pair)
    }
}

#[cfg(feature = "m51-acceptance")]
pub(super) fn bootstrap(stage: &Path, now: u64) -> io::Result<()> {
    let pair = VerifiedPair::verify_history(super::RELEASE_RECEIPT, super::RELEASE_HISTORY, now)?;
    if pair.export_bytes() != (super::RELEASE_RECEIPT, super::RELEASE_KERNELS) {
        return Err(invalid());
    }
    Prepared::stage(stage, pair)?.publish()?;
    enroll(&stage.join(POLICY))
}
