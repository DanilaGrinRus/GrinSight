//! Export an independently checkable GSHP1 sample before discarding the verified journal.
use super::invalid;
use fly_chain_headers::{checkpoint, proof, write_header, Net};
#[cfg(test)]
use fly_chain_headers::{read_header, MAX_HEADER_LEN};
use grin_core::{core::hash::HashWriter, ser::Writer};
#[cfg(test)]
use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{self, Read, Write};
#[cfg(test)]
use std::io::{BufReader, Seek, SeekFrom};
use std::path::Path;

pub(super) const POINT: &str = "checkpoint.json";
pub(super) const PROOF: &str = "history.proof";

pub(super) fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid("expected a regular checkpoint or proof file"));
    }
    let mut bytes = Vec::new();
    let read_limit = u64::try_from(limit).ok().and_then(|limit| limit.checked_add(1))
        .ok_or_else(|| invalid("checkpoint export limit overflow"))?;
    File::open(path)?
        .take(read_limit)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("checkpoint export exceeds its format limit"));
    }
    Ok(bytes)
}

/// Check the exact pair as a recipient would, without changing a wallet.
pub fn check(net: Net, dir: &Path) -> io::Result<CheckpointInfo> {
    if !fs::metadata(dir)?.is_dir() {
        return super::package::read_file(net, dir).map(|pair| pair.info);
    }
    VerifiedPair::read(net, &dir.join(POINT), &dir.join(PROOF)).map(|pair| pair.info)
}

/// The meaning a verified pair can have on another device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointKind {
    /// The proof names this exact checkpoint.
    Sampled,
    /// The proof names an earlier header; the later point constrains the branch.
    Extended,
}

impl CheckpointKind {
    /// Stable name in checkpoint tool receipts.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sampled => "sampled",
            Self::Extended => "extended",
        }
    }
}

/// Information about the exported or installed record. For a waypoint its
/// height and hash are the later block, not the sampled starting block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointInfo {
    /// How this file can be used.
    pub kind: CheckpointKind,
    /// Height of checkpoint.json.
    pub height: u64,
    /// Header hash at that height.
    pub hash: [u8; 32],
    /// Number of verified samples in the accompanying GSHP1.
    pub points: u32,
    /// Digest of both exact files, with length framing, for confirming a preview.
    pub id: [u8; 32],
}

impl CheckpointInfo {
    /// Printable identifier understood by the checked apply command.
    pub fn identifier(&self) -> String {
        hex(&self.id)
    }

    /// Receipt fields shared by the live process and standalone CLI.
    pub fn as_json(&self) -> serde_json::Value {
        serde_json::json!({"kind":self.kind.name(),"height":self.height,"hash":hex(&self.hash),
                           "samples":self.points,"id":self.identifier()})
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pair_id(point: &[u8], history: &[u8]) -> io::Result<[u8; 32]> {
    let mut digest = HashWriter::default();
    for bytes in [point, history] {
        let length = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        digest.write_fixed_bytes(&length.to_be_bytes()).map_err(io::Error::other)?;
        digest.write_fixed_bytes(bytes).map_err(io::Error::other)?;
    }
    digest.into_hash().as_bytes().try_into().map_err(io::Error::other)
}

pub(super) struct VerifiedPair {
    pub(super) point: Vec<u8>,
    pub(super) history: Vec<u8>,
    pub(super) passed: proof::Passed,
    pub(super) info: CheckpointInfo,
    pub(super) base_header: Vec<u8>,
}

impl VerifiedPair {
    pub(super) fn read(net: Net, point: &Path, history: &Path) -> io::Result<Self> {
        Self::verify(
            net,
            read_limited(point, checkpoint::MAX_RECORD_LEN)?,
            read_limited(history, proof::MAX_PROOF)?,
        )
    }

    pub(super) fn verify(net: Net, point: Vec<u8>, history: Vec<u8>) -> io::Result<Self> {
        let start = checkpoint::check(&point, net).map_err(|_| invalid("invalid exported checkpoint"))?;
        let proof = proof::read(&history, net).ok_or_else(|| invalid("invalid GSHP1"))?;
        let (kind, passed) = match proof::check_parsed_for(&start, &proof) {
            proof::History::Sampled(passed) => (CheckpointKind::Sampled, passed),
            proof::History::Extended(passed) => (CheckpointKind::Extended, passed),
            _ => return Err(invalid("GSHP1 does not verify for the exported checkpoint")),
        };
        let base_header = write_header(&proof.point).ok_or_else(|| invalid("invalid GSHP1 base"))?;
        let info = CheckpointInfo {
            kind,
            height: start.height(),
            hash: start.hash(),
            points: passed.points,
            id: pair_id(&point, &history)?,
        };
        Ok(Self { point, history, passed, info, base_header })
    }

    pub(super) fn sampled(self) -> io::Result<Self> {
        if self.info.kind == CheckpointKind::Sampled {
            Ok(self)
        } else {
            Err(invalid("the proof must name the exact exported checkpoint"))
        }
    }
}

pub(super) const IMPORT: &str = "imported-gshp1-v1";

pub(super) fn import_lock(root: &Path) -> io::Result<File> {
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(root.join("import-gshp1.lock"))?;
    lock.try_lock().map_err(|_| io::Error::other("another checkpoint file operation is in progress"))?;
    Ok(lock)
}

// proof::build requests the whole prefix in order, then revisits a small set of
// sampled heights. Retain frame offsets, leaving the 1.7 GB journal on disk.
#[cfg(test)]
fn sample(journal: &Path, net: Net, height: u64, cancelled: &impl Fn() -> bool) -> io::Result<Vec<u8>> {
    let file = File::open(journal)?;
    let mut offsets = Vec::<u64>::new();
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut next_offset = 0;
    let mut position = 0;
    let mut raw = [0u8; MAX_HEADER_LEN];
    let load = RefCell::new(|h: u64| {
        if h.is_multiple_of(4096) && cancelled() { return None; }
        let index = usize::try_from(h).ok()?;
        let sequential = index == offsets.len();
        let offset = if sequential {
            next_offset
        } else {
            *offsets.get(index)?
        };
        if position != offset {
            reader.seek(SeekFrom::Start(offset)).ok()?;
        }
        let mut prefix = [0u8; 2];
        reader.read_exact(&mut prefix).ok()?;
        let frame = raw.get_mut(..usize::from(u16::from_be_bytes(prefix)))?;
        reader.read_exact(frame).ok()?;
        let frame_len = u64::try_from(frame.len()).ok()?.checked_add(2)?;
        position = offset.checked_add(frame_len)?;
        if sequential {
            offsets.push(offset);
            next_offset = position;
        }
        read_header(frame)
    });
    let proof = proof::build(&|h| load.borrow_mut()(h), height, net, proof::POINTS)
        .ok_or_else(|| invalid("could not build GSHP1 from the verified header journal"))?;
    proof::write(&proof, net).ok_or_else(|| invalid("could not serialize GSHP1"))
}

fn write_stage(path: &Path, data: &[u8]) -> io::Result<()> {
    // A previous interrupted write can only leave these two staging names.
    // Remove a regular staging file before recreating it; never truncate a
    // linked file in place or touch the already published pair.
    super::compact::unlink_file(path)?;
    let mut file = File::create_new(path)?;
    file.write_all(data)?;
    file.sync_all()
}

pub(super) fn export_name(net: Net, height: u64, hash: [u8; 32]) -> String {
    let network = match net {
        Net::Main => "main",
        Net::Test => "test",
        Net::Automated => "automated",
    };
    let hash = hash
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!("{network}-{height}-{hash}")
}

#[cfg(test)]
pub(super) fn publish(net: Net, journal: &Path, record: &[u8], root: &Path,
    cancelled: impl Fn() -> bool, permit: impl FnOnce() -> io::Result<File>) -> io::Result<File> {
    publish_with(net, record, root, |start| sample(journal, net, start.height(), &cancelled), permit)
}

pub(super) fn indexed(entry: super::index::Entry) -> proof::IndexedHeader {
    proof::IndexedHeader {
        hash: entry.hash,
        leaf: grin_core::core::hash::Hash::from_vec(&entry.pmmr_leaf),
        total_work: entry.total_work,
    }
}

pub(super) fn publish_indexed(
    net: Net,
    index: &super::index::Index,
    record: &[u8],
    root: &Path,
    read_run: impl FnMut(u64, u64) -> io::Result<Vec<grin_core::core::BlockHeader>>,
    cancelled: impl Fn() -> bool,
    permit: impl FnOnce() -> io::Result<File>,
) -> io::Result<File> {
    publish_with(
        net,
        record,
        root,
        |start| {
            let proof = proof::build_indexed(&start.anchor, &start.prev, net, proof::POINTS,
                |height| index.at(height).map(indexed), read_run, cancelled)?;
            proof::write(&proof, net).ok_or_else(|| invalid("could not serialize GSHP1"))
        },
        permit,
    )
}

fn publish_with(
    net: Net,
    record: &[u8],
    root: &Path,
    make_history: impl FnOnce(&checkpoint::Start) -> io::Result<Vec<u8>>,
    permit: impl FnOnce() -> io::Result<File>,
) -> io::Result<File> {
    let start =
        checkpoint::check(record, net).map_err(|_| invalid("invalid local export point"))?;
    let name = export_name(net, start.height(), start.hash());
    let exports = root.join("history-exports");
    let target = exports.join(&name);
    fs::create_dir_all(&exports)?;
    fly_chain_headers::chain::sync_directory(root)?;
    let verify = |dir: &Path| -> io::Result<()> {
        if read_limited(&dir.join(POINT), checkpoint::MAX_RECORD_LEN)? != record {
            return Err(invalid(
                "published point differs from the verified local point",
            ));
        }
        check(net, dir).map(|_| ())
    };
    if target.try_exists()? {
        verify(&target)?;
        fly_chain_headers::chain::sync_directory(&exports)?;
        return permit();
    }
    // The bootstrap lock is held. An interrupted build can reuse its staging
    // directory. A recipient sees the two finished files together after rename.
    let stage = exports.join(format!(".{name}.partial"));
    fs::create_dir_all(&stage)?;
    for entry in fs::read_dir(&stage)? {
        let name = entry?.file_name();
        if name != POINT && name != PROOF {
            return Err(invalid(
                "unexpected file in checkpoint export staging directory",
            ));
        }
    }
    let history = make_history(&start)?;
    write_stage(&stage.join(POINT), record)?;
    write_stage(&stage.join(PROOF), &history)?;
    verify(&stage)?;
    fly_chain_headers::chain::sync_directory(&stage)?;
    let guard = permit()?;
    fs::rename(&stage, &target)?;
    fly_chain_headers::chain::sync_directory(&exports)?;
    Ok(guard)
}

pub(super) fn published_genesis_pair(net: Net, root: &Path) -> io::Result<Option<VerifiedPair>> {
    published_genesis_pair_on(net, root, None)
}

pub(super) fn published_genesis_pair_on(net: Net, root: &Path, chain: Option<&fly_chain_headers::chain::HeaderChain>)
    -> io::Result<Option<VerifiedPair>> {
    find_genesis_pair(net, root, chain, true)
}

pub(super) fn recorded_genesis_pair(net: Net, root: &Path) -> io::Result<Option<VerifiedPair>> {
    find_genesis_pair(net, root, None, false)
}

fn find_genesis_pair(net: Net, root: &Path, chain: Option<&fly_chain_headers::chain::HeaderChain>, inspect_tail: bool)
    -> io::Result<Option<VerifiedPair>> {
    let slot = super::active_slot(root, false)?;
    if super::pending_slot(root, slot, false)?.is_some() { return Ok(None); }
    let Some(state) = super::compact::State::read(&super::generation(root, slot), net)? else { return Ok(None) };
    let active = checkpoint::check(&state.anchor.bytes, net).map_err(|_| invalid("invalid active genesis checkpoint"))?;
    if chain.is_some_and(|c| c.start().hash() != active.hash()) {
        return Err(invalid("active checkpoint changed during export"));
    }
    let exports = root.join("history-exports");
    let entries = match fs::read_dir(&exports) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let mut winner: Option<VerifiedPair> = None;
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name().to_string_lossy().starts_with('.') { continue; }
        let dir = entry.path();
        let raw = match read_limited(&dir.join(POINT), checkpoint::MAX_RECORD_LEN) {
            Ok(raw) => raw,
            Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) => continue,
            Err(e) => return Err(e),
        };
        let Ok(point) = checkpoint::check(&raw, net) else { continue };
        if entry.file_name() != std::ffi::OsStr::new(&export_name(net, point.height(), point.hash()))
            || winner.as_ref().is_some_and(|old| old.passed.height >= point.height()) { continue; }
        if chain.is_none() && inspect_tail && point.height() > active.height() {
            let dir = super::compact::tail(&super::generation(root, slot), state.slot);
            return fly_chain_headers::chain::HeaderChain::inspect_published(&dir, active, state.work, state.hash,
                |chain| find_genesis_pair(net, root, Some(chain), false)).map_err(super::open_error)?;
        }
        // Above the compact anchor a running node knows the checked hashes.
        // After rotation the anchor itself carries its original leaf's inclusion path.
        let in_tail = point.hash() == active.hash() || chain.is_some_and(|c| c.hash_at(point.height()) == Some(point.hash()));
        if !in_tail && !proof::includes_tracked(&active, &point.anchor) { continue; }
        let pair = match read_limited(&dir.join(PROOF), proof::MAX_PROOF)
            .and_then(|history| VerifiedPair::verify(net, raw, history)).and_then(VerifiedPair::sampled) {
            Ok(pair) => pair,
            Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) => continue,
            Err(e) => return Err(e),
        };
        winner = Some(pair);
    }
    // A standalone reader does not own the live generation. Refuse a
    // branch/rotation that completed while the samples were being checked.
    if super::active_slot(root, false)? != slot || super::pending_slot(root, slot, false)?.is_some()
        || !super::compact::State::read(&super::generation(root, slot), net)?
            .is_some_and(|fresh| fresh.anchor.bytes == state.anchor.bytes) {
        return Err(invalid("active genesis checkpoint changed during export"));
    }
    Ok(winner)
}
