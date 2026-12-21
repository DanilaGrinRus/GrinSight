//! Local-only proof history. A single pointer names one complete M3 + M5.1
//! generation. The mandatory policy lives outside both banks.
mod manual;
#[cfg(test)]
mod tests;
use super::{enroll, exists, migration, VerifiedPair, REQUIRED, STORE};
use fly_chain_headers::chain::sync_directory;
use gpu_point::store::Store;
use manual::{Bank, LIMIT};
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
const BUNDLED: &str = "m51-bundled-046";
const OLD_M51: &str = "8461fb5d26080fbe26731a8b9a65364abe4e4820eac533169a44d511e12416dc";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "M5.1 history required; import the matching .gsz and .gsk51 again",
    )
}

pub(in crate::node) fn read(file: &Path, limit: usize) -> io::Result<Vec<u8>> {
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

fn selected_bank(marker: &[u8]) -> Option<(&'static str, &[u8; 32])> {
    let (magic, rest) = marker.split_at_checked(MAGIC.len())?;
    if magic != MAGIC {
        return None;
    }
    let (&slot, digest) = rest.split_first()?;
    Some((*BANKS.get(usize::from(slot))?, digest.try_into().ok()?))
}

fn selected_bytes(dir: &Path) -> io::Result<Vec<u8>> {
    Store::check_directory(dir)?;
    let marker = selection(dir)?.ok_or_else(invalid)?;
    let (name, digest) = selected_bank(&marker).ok_or_else(invalid)?;
    // An unselected generation may predate the user's policy or cover a
    // shorter prefix. Only an exact mirror of the selected bank is usable.
    for slot in std::iter::once(name).chain(BANKS.into_iter().filter(|bank| *bank != name)) {
        if let Ok(bytes) = read(&dir.join(slot), LIMIT) {
            if Sha256::digest(&bytes)[..] == digest[..] {
                return Ok(bytes);
            }
        }
    }
    Err(invalid())
}

pub(super) fn restore(dir: &Path, now: u64) -> io::Result<VerifiedPair> {
    let bytes = selected_bytes(dir)?;
    let bank = Bank::decode(&bytes)?;
    let pair = VerifiedPair::verify_history(bank.headers, bank.history, now)?;
    let _ = bank.check(&pair)?;
    Ok(pair)
}

pub(super) fn restored_import(root: &Path, now: u64) -> io::Result<Option<VerifiedPair>> {
    let dir = root.join(STORE);
    let Ok(bytes) = selected_bytes(&dir) else {
        return Ok(None);
    };
    if !Bank::decode(&bytes).is_ok_and(|b| b.manual()) {
        return Ok(None);
    }
    restore(&dir, now).map(Some)
}

pub(in crate::node) fn manual_range(
    root: &Path,
    pair: &VerifiedPair,
) -> io::Result<Option<crate::node::range_history::Candidate>> {
    let dir = root.join(STORE);
    if !exists(&dir.join(SELECTED))? {
        return Ok(None);
    }
    let bytes = selected_bytes(&dir)?;
    let bank = Bank::decode(&bytes)?;
    if bank.range.is_none() {
        return Ok(None);
    }
    bank.check(pair)
}

pub(in crate::node) fn public_origin(root: &Path) -> io::Result<bool> {
    let dir = root.join(STORE);
    Store::check_directory(&dir)?;
    Store::check_directory(&root.join(REQUIRED))?;
    if !migration::public_generation(root)? {
        return Ok(false);
    }
    if !exists(&dir.join(SELECTED))? {
        return Ok(!exists(&root.join(REQUIRED).join(POLICY))?
            && !exists(&dir.join(POLICY))?
            && !exists(&dir.join(BANKS[0]))?
            && !exists(&dir.join(BANKS[1]))?);
    }
    // Old local-only banks did not distinguish owner imports from acceptance
    // fixtures. Only an explicitly marked fresh bootstrap has public origin.
    if !exists(&dir.join(BUNDLED))? {
        return Ok(false);
    }
    Store::check_directory(&dir.join(BUNDLED))?;
    let marker = selection(&dir)?.ok_or_else(invalid)?;
    let (_, digest) = selected_bank(&marker).ok_or_else(invalid)?;
    Ok(release_seal().as_ref() == Some(digest))
}

fn legacy_seal(a: &[u8], b: &[u8]) -> Option<[u8; 32]> {
    Some(
        Sha256::new()
            .chain_update(u32::try_from(a.len()).ok()?.to_be_bytes())
            .chain_update(a)
            .chain_update(b)
            .finalize()
            .into(),
    )
}

fn release_seal() -> Option<[u8; 32]> {
    static SEAL: std::sync::OnceLock<Option<[u8; 32]>> = std::sync::OnceLock::new();
    *SEAL.get_or_init(|| legacy_seal(super::RELEASE_RECEIPT, super::RELEASE_HISTORY))
}

fn kernel_state(raw: &[u8]) -> Option<&[u8]> {
    let length = u32::from_be_bytes(raw.get(8..12)?.try_into().ok()?) as usize;
    let journal = raw.get(12usize.checked_add(length)?..)?;
    if journal.get(..4)? != 488u32.to_be_bytes() || journal.get(4..12)? != b"G51JM01\0" {
        return None;
    }
    journal.get(4 + 264..4 + 488)
}

fn preserve_selection(dir: &Path, selected: &[u8]) -> io::Result<()> {
    // Preserve even the unselected bank before publishing into its slot.
    // File names include the content hash, so a crash can safely be retried.
    for name in [SELECTED, BANKS[0], BANKS[1]] {
        let original = dir.join(name);
        if !exists(&original)? {
            continue;
        }
        let raw = read(&original, LIMIT)?;
        let backup = dir.join(format!("{name}.before-pins-{:x}", Sha256::digest(&raw)));
        if !exists(&backup)? {
            let mut tmp = NamedTempFile::new_in(dir)?;
            tmp.write_all(&raw)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&backup).map_err(|e| e.error)?;
        }
        if read(&backup, LIMIT)? != raw {
            return Err(invalid());
        }
    }
    sync_directory(dir)?;
    if selected_bytes(dir)? != selected {
        return Err(invalid());
    }
    Ok(())
}

fn restore_or_reissue(dir: &Path, now: u64) -> io::Result<VerifiedPair> {
    let bytes = selected_bytes(dir)?;
    let bank = Bank::decode(&bytes)?;
    if migration::superseded(bank.headers) {
        // The old receipt is never used to authenticate any header. Start
        // again from the verified release and require normal continuation.
        let range = bank.range.map(|_| {
            include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint").as_slice()
        });
        let replacement = Prepared::write(dir, embedded(now)?, true, range)?;
        preserve_selection(dir, &bytes)?;
        replacement.publish()?;
        return restore(dir, now);
    }
    // The retired same-height release must retain its full boundary.
    if !bank.manual()
        && migration::previous_release(bank.headers)
        && format!("{:x}", Sha256::digest(bank.history)) == OLD_M51
    {
        let pair = embedded(now)?;
        let kernels = pair.export_bytes().1;
        if bank
            .history
            .get(12..)
            .and_then(|raw| raw.get(..kernels.len()))
            != Some(kernels)
            || kernel_state(bank.history).is_none()
            || kernel_state(bank.history) != kernel_state(super::RELEASE_HISTORY)
        {
            return Err(invalid());
        }
        let prepared = Prepared::stage(dir, pair)?;
        if selected_bytes(dir)? != bytes {
            return Err(invalid());
        }
        prepared.publish()?;
    }
    restore(dir, now)
}

pub(in crate::node) fn recovery_height(root: &Path) -> Option<u64> {
    let pending = migration::pending(root)
        .ok()
        .flatten()
        .as_ref()
        .map(migration::height);
    let history = selected_bytes(&root.join(STORE)).ok().and_then(|bytes| {
        let bank = Bank::decode(&bytes).ok()?;
        migration::endpoint(bank.headers).map(migration::height)
    });
    pending.max(history)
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
            if migration::pending(root)?.is_some() {
                return Err(invalid());
            }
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
            let pair = restore_or_reissue(&dir, now)?;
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
        if expected
            .iter()
            .any(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(invalid());
        }
        let a = read(headers, M3)?;
        let b = read(history, M51)?;
        if hashes(&a, &b) != expected {
            return Err(invalid());
        }
        let pair = VerifiedPair::verify_history(&a, &b, now)?;
        let dir = root.join(STORE);
        // Re-importing the identical two files must not drop an already
        // checked manual M6 from their generation.
        let saved = selected_bytes(&dir).ok();
        let range = saved
            .as_deref()
            .and_then(|bytes| Bank::decode(bytes).ok())
            .filter(|bank| bank.headers == a && bank.history == b)
            .and_then(|bank| bank.range);
        Self::write(&dir, pair, true, range)
    }

    pub(in crate::node) fn import_full(
        root: &Path,
        pair: VerifiedPair,
        m6: &[u8],
    ) -> io::Result<Self> {
        if m6.is_empty() || m6.len() > grin_rangeproof_verify::MAX_POINT_BYTES {
            return Err(invalid());
        }
        Self::write(&root.join(STORE), pair, true, Some(m6))
    }

    fn stage(dir: &Path, pair: VerifiedPair) -> io::Result<Self> {
        Self::write(dir, pair, false, None)
    }

    fn write(
        dir: &Path,
        pair: VerifiedPair,
        private: bool,
        range: Option<&[u8]>,
    ) -> io::Result<Self> {
        Store::check_directory(dir)?;
        let old = selection(dir)?;
        let (a, b) = pair.export_history().ok_or_else(invalid)?;
        let mut bank = NamedTempFile::new_in(dir)?;
        if private {
            bank.write_all(&manual::metadata(&pair, range)?)?;
        } else {
            bank.write_all(&u32::try_from(a.len()).map_err(|_| invalid())?.to_be_bytes())?;
        }
        bank.write_all(a)?;
        bank.write_all(b)?;
        if let Some(range) = range {
            bank.write_all(range)?;
        }
        bank.as_file().sync_all()?;
        let written = read(bank.path(), LIMIT)?;
        let saved = Bank::decode(&written)?;
        if saved.manual() != private || saved.range != range {
            return Err(invalid());
        }
        let _ = saved.check(&pair)?;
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
            .is_some_and(|(_, digest)| {
                digest == &self.seal
                    || self
                        .pair
                        .export_history()
                        .is_some_and(|(a, b)| legacy_seal(a, b).as_ref() == Some(digest))
            })
    }

    // A superseded journal can only restrict an import. Require the same
    // authenticated full boundary to repair it while the live gate is closed.
    fn replacement(&self) -> io::Result<(bool, bool)> {
        let root = self.dir.parent().ok_or_else(invalid)?;
        let (a, b) = self.pair.export_history().ok_or_else(invalid)?;
        let end = migration::endpoint(a).ok_or_else(invalid)?;
        let pending = migration::pending(root)?;
        if self.old.as_deref().and_then(selected_bank).is_none() {
            // A lost pointer is not proof that the user had no continuation.
            // Orphaned banks may restrict repair but never activate a pair.
            let mut repair = pending.is_some();
            for name in BANKS {
                let Ok(bytes) = read(&self.dir.join(name), LIMIT) else {
                    continue;
                };
                let Ok(bank) = Bank::decode(&bytes) else {
                    continue;
                };
                let Some(old) = migration::endpoint(bank.headers) else {
                    continue;
                };
                if migration::height(old) > migration::height(end) {
                    return Ok((false, false));
                }
                repair |= old == end
                    && kernel_state(b).is_some()
                    && kernel_state(b) == kernel_state(bank.history);
            }
            return Ok((pending.as_ref().is_none_or(|wanted| wanted == end), repair));
        }
        let Ok(bytes) = selected_bytes(&self.dir) else {
            return Ok((self.replaces_exact_pair(), false));
        };
        let bank = Bank::decode(&bytes)?;
        let old = migration::endpoint(bank.headers).ok_or_else(invalid)?;
        let same = old == end
            && kernel_state(b).is_some()
            && kernel_state(b) == kernel_state(bank.history);
        if pending.as_ref().is_some_and(|wanted| wanted != end)
            && !(same
                && pending.as_ref() == migration::endpoint(super::RELEASE_RECEIPT)
                && migration::height(end) > super::HEIGHT)
        {
            return Ok((false, false));
        }
        Ok((
            same || migration::height(end) > migration::height(old),
            same || pending.is_some(),
        ))
    }

    pub(in crate::node) fn permits_replacement(&self) -> bool {
        self.replacement().is_ok_and(|(allowed, _)| allowed)
    }

    pub(in crate::node) fn repairs_boundary(&self) -> bool {
        self.replacement()
            .is_ok_and(|(allowed, repair)| allowed && repair)
    }

    fn publish(self) -> io::Result<VerifiedPair> {
        Store::check_directory(&self.dir)?;
        let mut slot = u8::from(self.old.as_deref().and_then(|m| m.get(8)) == Some(&0));
        if let Some((name, digest)) = self.old.as_deref().and_then(selected_bank) {
            // If only the mirror survived, preserve it until the new pointer
            // is durable. A crash must leave a copy matching the old seal.
            if !read(&self.dir.join(name), LIMIT)
                .is_ok_and(|b| Sha256::digest(&b)[..] == digest[..])
                && read(
                    &self
                        .dir
                        .join(BANKS.get(usize::from(slot)).ok_or_else(invalid)?),
                    LIMIT,
                )
                .is_ok_and(|b| Sha256::digest(&b)[..] == digest[..])
            {
                slot ^= 1;
            }
        }
        let name = BANKS.get(usize::from(slot)).ok_or_else(invalid)?;
        let mut marker = NamedTempFile::new_in(&self.dir)?;
        marker.write_all(MAGIC)?;
        marker.write_all(&[slot])?;
        marker.write_all(&self.seal)?;
        marker.as_file().sync_all()?;
        if selection(&self.dir)? != self.old
            || Sha256::digest(read(self.bank.path(), LIMIT)?)[..] != self.seal
        {
            return Err(invalid());
        }
        self.bank
            .persist(self.dir.join(name))
            .map_err(|e| e.error)?;
        sync_directory(&self.dir)?;
        if selection(&self.dir)? != self.old
            || Sha256::digest(read(&self.dir.join(name), LIMIT)?)[..] != self.seal
        {
            return Err(invalid());
        }
        marker
            .persist(self.dir.join(SELECTED))
            .map_err(|e| e.error)?;
        sync_directory(&self.dir)?;
        Ok(self.pair)
    }

    pub(in crate::node) fn commit(self, root: &Path) -> io::Result<VerifiedPair> {
        if self.dir != root.join(STORE) || !self.permits_replacement() {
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

pub(super) fn embedded(now: u64) -> io::Result<VerifiedPair> {
    let pair = VerifiedPair::verify_history(super::RELEASE_RECEIPT, super::RELEASE_HISTORY, now)?;
    check_release(pair)
}

fn check_release(pair: VerifiedPair) -> io::Result<VerifiedPair> {
    if pair.export_bytes() != (super::RELEASE_RECEIPT, super::RELEASE_KERNELS)
        || pair.header().height != super::HEIGHT
        || fly_chain_headers::hash_bytes(pair.header()) != super::RELEASE_HASH
    {
        return Err(invalid());
    }
    Ok(pair)
}

pub(super) fn release_pair(
    base: &gpu_point::resume::VerifiedPoint,
    now: u64,
) -> io::Result<VerifiedPair> {
    let pair = VerifiedPair::from_release_base(base, now)?;
    if base.tip() != pair.header() {
        return Err(invalid());
    }
    check_release(pair)
}

pub(super) fn save_base(stage: &Path, pair: VerifiedPair) -> io::Result<()> {
    let pair = Prepared::stage(stage, pair)?.publish()?;
    Prepared::stage(stage, pair)?.publish()?;
    Ok(())
}

pub(super) fn bootstrap(
    stage: &Path,
    base: &gpu_point::resume::VerifiedPoint,
    fresh: bool,
    now: u64,
) -> io::Result<()> {
    let pair = release_pair(base, now)?;
    // All builds verify the complete release. Only the explicit acceptance
    // mode enrolls a *new* profile into mandatory kernel history.
    if fresh && cfg!(feature = "m51-acceptance") {
        save_base(stage, pair)?;
        restore(stage, now)?;
        enroll(&stage.join(BUNDLED))?;
        enroll(&stage.join(POLICY))?;
    }
    Ok(())
}
