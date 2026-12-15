//! The blocks since the archive header, kept in a file, and the state they
//! lead to.
//!
//! Carrying the state forward takes the blocks; fetching a few thousand of
//! them again at every start would be slow and would lean on peers for
//! nothing. So each block is written down once it has been applied.
//!
//! The file is not trusted. Every time it is opened the blocks in it are
//! applied again to the state collected at the archive header, each under
//! its header from the verified header chain: a block whose contents do
//! not give the roots its header commits to - or whose header is no longer
//! in the verified chain - ends the file there. What the roots cannot
//! tell, whether the contents are a valid block, was checked when the
//! block arrived and cannot have changed without the roots changing.
//! If a coinbase spend lacks its maturity header, opening fails without
//! shortening the file.
mod audit;
use crate::advance::{Applied, Check, Live, Maturity, Rejected};
use crate::archive::State;
use grin_core::core::hash::{Hash, Hashed, HashWriter};
use grin_core::core::{Block, BlockHeader};
use grin_core::ser::{self, DeserializationMode, ProtocolVersion, Writer};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// The name of the file in the data directory.
pub const FILE_NAME: &str = "blocks.dat";

const MAGIC: &[u8; 8] = b"FLYBLK1\n";
/// Magic, height, hash of the archive header.
const START_LEN: u64 = 48;
/// 0.4.9A: how many of the last blocks can be taken back, and for how many
/// the bitmap of unspent outputs can be looked back at. The header chain
/// follows no change of branch deeper than 1440 blocks, and the search for
/// old outputs looks back to the archive header the nodes serve now, at
/// most some 3600 blocks below the tip. Without a bound the records for
/// taking blocks back grew with every block since the archive header, in
/// memory, for as long as the wallet had been in use.
pub const UNDO_KEPT: usize = 7200;
/// No block is larger.
const MAX_RECORD: u32 = 8 * 1024 * 1024;
/// The file is synced to disk after this many blocks.
const SYNC_EVERY: u32 = 64;

/// Why the file could not be opened.
#[derive(Debug)]
pub enum BlocksError {
    /// The file system refused.
    Io(io::Error),
    /// Another process has the file.
    Busy,
    /// The file is not a file of blocks. It is left alone.
    NotOurs,
    /// The file holds the blocks after another archive header: its height
    /// and hash. It is left alone unless opening was told to start over.
    Other(u64, Hash),
    /// The state handed in cannot be carried forward.
    State,
    /// A replayed coinbase spend needs a missing maturity header.
    MaturityUnknown(u64),
}

/// Why a block was not added.
#[derive(Debug)]
pub enum AddError {
    /// It was not applied.
    Rejected(Rejected),
    /// The local staging file no longer holds the bytes originally verified.
    StagingCorrupt,
    /// It could not be written down, and was taken back: the file and the
    /// state stay together.
    Io(io::Error),
}

/// What was found in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reopened {
    /// Blocks that were in the file and were applied again.
    pub kept: u64,
    /// Bytes cut off the end.
    pub cut_bytes: u64,
}

struct Record {
    end: u64,
    digest: Hash,
}

fn record_digest(bytes: &[u8]) -> io::Result<Hash> {
    let mut writer = HashWriter::default();
    writer.write_fixed_bytes(bytes).map_err(io::Error::other)?;
    Ok(writer.into_hash())
}

/// The state and the file of the blocks that led to it.
pub struct Blocks {
    // Only already verified candidate heights (pending and two local slots).
    // Never load these maps from disk as evidence. Replay rebuilds each map
    // from the archive and blocks, even beyond the bounded undo horizon.
    range_heights: [Option<u64>; 3],
    range_maps: Vec<(BlockHeader, crate::Bitmap)>,
    audit: Option<audit::Audit>,
    file: File,
    live: Live,
    /// Positions and digests rebuilt from verified records after every open.
    records: Vec<Record>,
    unsynced: u32,
    base: BlockHeader,
}

fn start_bytes(header: &BlockHeader) -> Vec<u8> {
    let mut start = Vec::with_capacity(48);
    start.extend_from_slice(MAGIC);
    start.extend_from_slice(&header.height.to_be_bytes());
    start.extend_from_slice(header.hash().as_bytes());
    start
}

fn read_start(start: &[u8]) -> Option<(u64, Hash)> {
    let (magic, rest) = start.split_first_chunk::<8>()?;
    let (height, hash) = rest.split_first_chunk::<8>()?;
    if magic != MAGIC || hash.len() != 32 {
        return None;
    }
    Some((u64::from_be_bytes(*height), Hash::from_vec(hash)))
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while let Some(rest) = buf.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        match file.read(rest)? {
            0 => break,
            n => filled = filled.saturating_add(n),
        }
    }
    Ok(filled)
}

fn decode(mut bytes: &[u8]) -> Option<Block> {
    let block = ser::deserialize(&mut bytes, ProtocolVersion::local(), DeserializationMode::default()).ok()?;
    bytes.is_empty().then_some(block)
}

/// Proof held in process memory that these exact serialized bytes passed
/// Grin's independent block checks under their verified predecessor.
#[derive(Clone)]
pub struct BodyReceipt {
    digest: Hash,
    previous: BlockHeader,
}

impl BodyReceipt {
    /// Check the network block before it is eligible to wait for the archive.
    pub fn verify(bytes: &[u8], expected: &BlockHeader, previous: BlockHeader) -> Result<Self, Rejected> {
        let block = decode(bytes).ok_or(Rejected::Body)?;
        if block.header != *expected
            || block.header.prev_hash != previous.hash()
            || previous.height.checked_add(1) != Some(block.header.height)
        {
            return Err(Rejected::Header);
        }
        block.validate(&previous.total_kernel_offset).map_err(|_| Rejected::Body)?;
        let digest = record_digest(bytes).map_err(|_| Rejected::Body)?;
        Ok(Self { digest, previous })
    }

}

impl Blocks {
    /// Open the file in `dir` for the blocks after the header `state` is
    /// at, and apply what it holds. `verified` gives the header of the
    /// verified chain at a height, if there is one. With `over`, a file for
    /// another archive header is started over.
    pub fn open(dir: &Path, state: State, over: bool, verified: impl Fn(u64) -> Option<BlockHeader>) -> Result<(Blocks, Reopened), BlocksError> {
        Self::open_with_state(dir, || Ok(state), over, |height| Ok(verified(height)))
    }

    /// Acquire the block file before consuming the caller's archive state.
    /// A busy file leaves the state available for a later attempt. If a
    /// verified header cannot be read, leave the saved bodies intact.
    pub fn open_with_state(
        dir: &Path,
        state: impl FnOnce() -> Result<State, BlocksError>,
        over: bool,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
    ) -> Result<(Blocks, Reopened), BlocksError> {
        Self::open_checking(dir, state, over, verified, None)
    }

    /// Rebuild the global sums from the authenticated archive when requested.
    /// No saved result is imported, even if this generation has been opened before.
    pub fn open_checking(
        dir: &Path,
        state: impl FnOnce() -> Result<State, BlocksError>,
        over: bool,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
        workers: Option<usize>,
    ) -> Result<(Blocks, Reopened), BlocksError> {
        Self::open_with_ranges(dir, state, over, verified, workers, [None; 3])
    }

    /// Same validations as open_checking, retaining at most three boundary maps.
    pub fn open_with_ranges(
        dir: &Path,
        state: impl FnOnce() -> Result<State, BlocksError>,
        over: bool,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
        workers: Option<usize>,
        range_heights: [Option<u64>; 3],
    ) -> Result<(Blocks, Reopened), BlocksError> {
        std::fs::create_dir_all(dir).map_err(BlocksError::Io)?;
        let mut file = crate::files::journal(dir, FILE_NAME).map_err(BlocksError::Io)?;
        if file.try_lock().is_err() {
            return Err(BlocksError::Busy);
        }
        let total = file.metadata().map_err(BlocksError::Io)?.len();
        let state = state()?;
        let ours = start_bytes(&state.header);
        let mut start = [0u8; 48];
        let n = read_up_to(&mut file, &mut start).map_err(BlocksError::Io)?;
        let found = start.get(..n).unwrap_or_default();
        let unfinished = total < START_LEN && (MAGIC.starts_with(found) || found.starts_with(MAGIC));
        let fresh = if total == 0 || unfinished {
            true
        } else {
            match read_start(found) {
                None => return Err(BlocksError::NotOurs),
                Some(_) if found == ours.as_slice() => false,
                Some(_) if over => true,
                Some((height, hash)) => return Err(BlocksError::Other(height, hash)),
            }
        };
        // Release the sorted archive entries before allocating the sum worker's input.
        let base = state.header.clone();
        let live = Live::new(state).ok_or(BlocksError::State)?;
        let mut blocks = Blocks {
            range_heights,
            range_maps: Vec::new(),
            audit: workers.map(|n| audit::Audit::start(&live, n)),
            file,
            base,
            live,
            records: Vec::new(),
            unsynced: 0,
        };
        blocks.capture_range();
        if fresh {
            blocks.file.set_len(0).map_err(BlocksError::Io)?;
            blocks.file.seek(SeekFrom::Start(0)).map_err(BlocksError::Io)?;
            blocks.file.write_all(&ours).map_err(BlocksError::Io)?;
            blocks.file.sync_all().map_err(BlocksError::Io)?;
            crate::files::sync_directory(dir).map_err(BlocksError::Io)?;
            return Ok((blocks, Reopened { kept: 0, cut_bytes: 0 }));
        }
        blocks.replay(verified)?;
        let len = blocks.len();
        let cut_bytes = total.saturating_sub(len);
        if cut_bytes > 0 {
            blocks.file.set_len(len).map_err(BlocksError::Io)?;
            blocks.file.sync_all().map_err(BlocksError::Io)?;
            crate::files::sync_directory(dir).map_err(BlocksError::Io)?;
        }
        let kept = u64::try_from(blocks.records.len()).unwrap_or(u64::MAX);
        Ok((blocks, Reopened { kept, cut_bytes }))
    }

    /// Length of the file up to the last whole block.
    fn len(&self) -> u64 {
        self.records.last().map(|record| record.end).unwrap_or(START_LEN)
    }

    fn capture_range(&mut self) {
        let h = self.live.header();
        if self.range_heights.contains(&Some(h.height)) {
            self.range_maps.push((h.clone(), self.live.bitmap().clone()));
        }
    }

    /// A captured map is specific to this generation and the entire header.
    pub fn range_bitmap(&self, header: &BlockHeader) -> Option<&crate::Bitmap> {
        self.range_maps.iter().find(|(h, _)| h == header).map(|(_, map)| map)
    }

    fn replay(&mut self, verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>) -> Result<(), BlocksError> {
        loop {
            let mut head = [0u8; 4];
            if read_up_to(&mut self.file, &mut head).map_err(BlocksError::Io)? != head.len() {
                return Ok(());
            }
            let length = u32::from_be_bytes(head);
            let Some(size) = usize::try_from(length).ok().filter(|_| length <= MAX_RECORD) else {
                return Ok(());
            };
            let mut body = vec![0u8; size];
            if read_up_to(&mut self.file, &mut body).map_err(BlocksError::Io)? != size {
                return Ok(());
            }
            let next = self.live.header().height.saturating_add(1);
            let Some(block) = decode(&body) else {
                return Ok(());
            };
            let Some(header) = verified(next).map_err(BlocksError::Io)? else {
                return Ok(());
            };
            // The block was checked when it arrived. Check the current
            // state and roots again before exposing this record.
            let maturity = Maturity::try_at(next, &verified).map_err(BlocksError::Io)?;
            match self.live.apply(&block, &header, Check::Arrived, maturity) {
                Ok(_) => {}
                Err(Rejected::MaturityUnknown) => return Err(BlocksError::MaturityUnknown(next)),
                Err(_) => return Ok(()),
            }
            self.capture_range();
            self.live.forget_before(UNDO_KEPT);
            self.records.push(Record {
                end: self.len().saturating_add(4).saturating_add(u64::from(length)),
                digest: record_digest(&body).map_err(BlocksError::Io)?,
            });
        }
    }

    /// The state.
    pub fn live(&self) -> &Live {
        &self.live
    }

    /// The archive header: where the blocks begin.
    pub fn base(&self) -> &BlockHeader {
        &self.base
    }

    /// The block at `height`, read back from the file, if it is one of the
    /// blocks applied since the archive header.
    pub fn read(&mut self, height: u64) -> io::Result<Option<Block>> {
        let Some(index) = height.checked_sub(self.base.height).and_then(|n| n.checked_sub(1)).and_then(|n| usize::try_from(n).ok()) else {
            return Ok(None);
        };
        let Some(record) = self.records.get(index) else {
            return Ok(None);
        };
        let start = index.checked_sub(1).and_then(|before| self.records.get(before).map(|record| record.end)).unwrap_or(START_LEN);
        let Some(size) = record.end.checked_sub(start).and_then(|n| n.checked_sub(4)).and_then(|n| usize::try_from(n).ok()) else {
            return Ok(None);
        };
        let mut body = vec![0u8; size];
        self.file.seek(SeekFrom::Start(start.saturating_add(4)))?;
        self.file.read_exact(&mut body)?;
        if record_digest(&body)? != record.digest {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "cached block changed since verification"));
        }
        Ok(decode(&body).filter(|block| block.header.height == height))
    }

    /// Length of the file.
    pub fn file_len(&self) -> u64 {
        self.len()
    }

    /// Take over the blocks that follow this state from `other`, which
    /// leads to its own state from an older archive header of the same
    /// verified chain. Each block is read back from `other`'s file and
    /// applied here as a kept block is on reopening: under the verified
    /// header, with the roots checked, and written to this file. At most
    /// `limit` blocks a call; true once this state is where `other`'s is.
    /// A block that does not fit leaves this state at the block before it.
    pub fn carry_from(
        &mut self,
        other: &mut Blocks,
        limit: usize,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
    ) -> Result<bool, AddError> {
        for _ in 0..limit {
            let at = self.live.header().height;
            if at >= other.live.header().height {
                break;
            }
            let next = at.saturating_add(1);
            let block = other.read(next).map_err(AddError::Io)?.ok_or(AddError::Rejected(Rejected::NotNext))?;
            let header = verified(next).map_err(AddError::Io)?.ok_or(AddError::Rejected(Rejected::NotNext))?;
            let maturity = Maturity::try_at(next, &verified).map_err(AddError::Io)?;
            self.add_under(&block, &header, Check::Arrived, maturity)?;
        }
        Ok(self.live.header() == other.live.header())
    }

    /// Apply the block that follows the state, with every check, and write
    /// it down. The verified header and maturity boundary are the same as in Live::apply.
    pub fn add(&mut self, block: &Block, verified: &BlockHeader, maturity: Maturity) -> Result<Applied, AddError> {
        self.add_under(block, verified, Check::Arrived, maturity)
    }

    /// Rebind temporary disk bytes to their in-memory verification receipt.
    /// Input membership, maturity and all resulting roots are checked in order.
    pub fn add_received(
        &mut self,
        bytes: &[u8],
        receipt: BodyReceipt,
        verified: &BlockHeader,
        maturity: Maturity,
    ) -> Result<Applied, AddError> {
        if receipt.previous != *self.live.header() {
            return Err(AddError::Rejected(Rejected::NotNext));
        }
        if record_digest(bytes).map_err(AddError::Io)? != receipt.digest {
            return Err(AddError::StagingCorrupt);
        }
        let block = decode(bytes).ok_or(AddError::StagingCorrupt)?;
        self.add_under(&block, verified, Check::Kept, maturity)
    }

    fn add_under(&mut self, block: &Block, verified: &BlockHeader, check: Check, maturity: Maturity) -> Result<Applied, AddError> {
        let candidate = self.live.prepare(block, verified, check, maturity).map_err(AddError::Rejected)?;
        self.write(block, File::sync_data).map_err(AddError::Io)?;
        let applied = self.live.commit(candidate);
        self.capture_range();
        self.live.forget_before(UNDO_KEPT);
        Ok(applied)
    }

    fn write(&mut self, block: &Block, sync_data: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
        let bytes = ser::ser_vec(block, ProtocolVersion::local()).map_err(|_| io::Error::other("a block could not be written out"))?;
        let Some(length) = u32::try_from(bytes.len()).ok().filter(|n| *n <= MAX_RECORD) else {
            return Err(io::Error::other("a block too large to keep"));
        };
        let digest = record_digest(&bytes)?;
        let at = self.len();
        self.file.seek(SeekFrom::Start(at))?;
        let pending = self.unsynced.saturating_add(1);
        let flush = pending >= SYNC_EVERY;
        let stored = self.file.write_all(&length.to_be_bytes())
            .and_then(|()| self.file.write_all(&bytes))
            .and_then(|()| if flush { sync_data(&self.file) } else { Ok(()) });
        if let Err(error) = stored {
            // A partial append, or its truncation, may still need a flush.
            self.unsynced = self.unsynced.max(1);
            self.file.set_len(at)?;
            return Err(error);
        }
        self.records.push(Record {
            end: at.saturating_add(4).saturating_add(u64::from(length)),
            digest,
        });
        self.unsynced = if flush { 0 } else { pending };
        Ok(())
    }

    /// Make sure what was written is on disk.
    pub fn sync(&mut self) -> io::Result<()> {
        self.sync_with(File::sync_data)
    }

    /// The last journal update has passed the regular batched disk barrier.
    pub fn durable(&self) -> bool { self.unsynced == 0 }

    fn sync_with(&mut self, sync_data: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
        if self.unsynced == 0 {
            return Ok(());
        }
        sync_data(&self.file)?;
        self.unsynced = 0;
        Ok(())
    }

    /// Substitute a read-only file for a write-failure test, keeping the original lock.
    #[cfg(feature = "testkit")]
    pub fn swap_file_for_test(&mut self, file: File) -> File {
        std::mem::replace(&mut self.file, file)
    }

    /// Take the last block back, in the state and in the file. False if
    /// the state is at the archive header.
    pub fn back(&mut self) -> io::Result<bool> {
        self.back_with(File::sync_data)
    }

    fn back_with(&mut self, sync_data: impl FnOnce(&File) -> io::Result<()>) -> io::Result<bool> {
        if self.records.is_empty() || self.live.depth() == 0 {
            return Ok(false);
        }
        let target = self.records.iter().rev().nth(1).map_or(START_LEN, |record| record.end);
        if !self.live.undo_after(|| self.file.set_len(target))? {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "missing block undo"));
        }
        self.range_maps.retain(|(h, _)| h.height <= self.live.header().height);
        if let Some(audit) = &mut self.audit { audit.rewind(); }
        self.records.pop();
        self.unsynced = self.unsynced.max(1);
        self.sync_with(sync_data)?;
        Ok(true)
    }
}

#[cfg(all(test, feature = "testkit"))]
mod write_tests {
    use crate::checked::{Checked, TestResult};
    use super::*;
    use crate::mmr::Builder;
    use crate::testkit::Temp;
    use grin_chain::txhashset::BitmapAccumulator;

    #[test]
    fn inconsistent_undo_preserves_the_log_for_verified_replay() -> Result<(), String> {
        let source = crate::testkit::Source::thin(40);
        let dir = Temp::new("blocks-incomplete-inverse");
        let header = |height: u64| source.blocks.get(usize::try_from(height).ok()?).map(|b| b.header.clone());
        let open = || Blocks::open(&dir.0, source.collect(), false, header).map_err(|e| format!("{e:?}"));
        let (mut blocks, _) = open()?;
        let block = source.blocks.get(21).ok_or("body")?;
        blocks.add(block, &block.header, Maturity::at(21, header)).map_err(|e| format!("{e:?}"))?;
        blocks.sync().map_err(|e| e.to_string())?;
        let roots = blocks.live().roots();
        let len = blocks.len();
        assert!(blocks.live.omit_created_for_test());
        assert!(blocks.back().is_err());
        assert_eq!(blocks.file.metadata().map_err(|e| e.to_string())?.len(), len);
        assert_eq!(blocks.live().header().height, 21);
        drop(blocks);
        let (mut reopened, status) = open()?;
        assert_eq!(status, Reopened { kept: 1, cut_bytes: 0 });
        assert_eq!(reopened.live().roots(), roots);
        assert!(reopened.back().map_err(|e| e.to_string())?);
        assert_eq!(reopened.live().header().height, 20);
        Ok(())
    }

    #[test]
    fn range_map_survives_undo_eviction_and_rebuild_but_not_rewind() -> Result<(), String> {
        let source = crate::testkit::Source::thin(40);
        let dir = Temp::new("blocks-range-map");
        let header = |height: u64| source.blocks.get(usize::try_from(height).ok()?).map(|b| b.header.clone());
        let open = || Blocks::open_with_ranges(
            &dir.0, || Ok(source.collect()), false, |h| Ok(header(h)),
            None, [Some(20), Some(21), Some(21)],
        ).map_err(|e| format!("{e:?}"));
        let first = header(21).ok_or("missing block")?;
        let (mut blocks, _) = open()?;
        for height in 21..=23 {
            let block = source.blocks.get(height).ok_or("body")?;
            blocks.add(block, &block.header, Maturity::at(block.header.height, header))
                .map_err(|e| format!("{e:?}"))?;
        }
        blocks.sync().map_err(|e| e.to_string())?;
        let expected = blocks.live.bitmap_at(21).ok_or("missing bitmap")?;
        blocks.live.forget_before(1);
        assert!(blocks.live.bitmap_at(21).is_none());
        assert_eq!(blocks.range_maps.len(), 2);
        assert_eq!(blocks.range_bitmap(&first), Some(&expected));
        drop(blocks);
        let (mut replay, status) = open()?;
        assert_eq!(status.kept, 3);
        assert_eq!(replay.range_bitmap(&first), Some(&expected));
        for _ in 0..3 {
            assert!(replay.back().map_err(|e| e.to_string())?);
        }
        assert!(replay.range_bitmap(&first).is_none());
        assert_eq!(replay.range_maps.len(), 1);
        Ok(())
    }

    #[test]
    fn rewind_keeps_a_failed_truncation_pending_until_it_is_durable() -> Result<(), String> {
        use crate::testkit::Source;
        let source = Source::thin(40);
        let dir = Temp::new("blocks-rewind-retry");
        let header = |height: u64| source.blocks.get(usize::try_from(height).ok()?).map(|block| block.header.clone());
        let open = || Blocks::open(&dir.0, source.collect(), false, header).map_err(|e| format!("{e:?}"));
        let (mut blocks, _) = open()?;
        let block = source.blocks.get(21).ok_or("body")?;
        blocks.add(block, &block.header, Maturity::at(21, header)).map_err(|e| format!("{e:?}"))?;
        blocks.sync().map_err(|e| e.to_string())?;
        assert_eq!(blocks.unsynced, 0);
        let readonly_path = dir.0.join("read-only-descriptor");
        File::create(&readonly_path).map_err(|e| e.to_string())?;
        let writable = blocks.swap_file_for_test(File::open(&readonly_path).map_err(|e| e.to_string())?);
        assert!(blocks.back().is_err(), "failed truncation must preserve the applied state");
        assert_eq!(blocks.live().header().height, 21);
        drop(blocks.swap_file_for_test(writable));
        assert!(blocks.back_with(|_| Err(io::Error::other("failed to flush truncation"))).is_err());
        assert_eq!(blocks.live().header().height, 20);
        assert_ne!(blocks.unsynced, 0);
        blocks.sync().map_err(|e| e.to_string())?;
        assert_eq!(blocks.unsynced, 0);
        drop(blocks);
        let (reopened, status) = open()?;
        assert_eq!(status, Reopened { kept: 0, cut_bytes: 0 });
        assert_eq!(reopened.live().header().height, 20);
        Ok(())
    }

    #[test]
    fn a_disk_read_must_still_match_the_verified_record() -> TestResult {
        grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::Mainnet);
        let mut block = grin_core::genesis::genesis_main();
        let state = State {
            header: block.header.clone(),
            bitmap: BitmapAccumulator::new(),
            unspent: Vec::new(),
            outputs: Builder::new(),
            rangeproofs: Builder::new(),
            kernels: Builder::new(),
        };
        let tmp = Temp::new("cached-read-integrity");
        let (mut blocks, _) = Blocks::open(&tmp.0, state, false, |_| None).checked()?;
        block.header.height = 1;
        blocks.write(&block, File::sync_data).checked()?;
        assert_eq!(blocks.read(1).checked()?.checked()?.header, block.header);
        // Simulate a storage error after indexing, independently of the decoder.
        let pos = blocks.file_len().checked_sub(1).checked()?;
        let mut byte = [0; 1];
        blocks.file.seek(SeekFrom::Start(pos)).checked()?;
        blocks.file.read_exact(&mut byte).checked()?;
        byte.iter_mut().for_each(|b| *b ^= 1);
        blocks.file.seek(SeekFrom::Start(pos)).checked()?;
        blocks.file.write_all(&byte).checked()?;
        let outcome = match blocks.read(1) {
            Ok(Some(_)) => "returned a block",
            Ok(None) => "no block",
            Err(error) if error.kind() == io::ErrorKind::InvalidData => "integrity error",
            Err(_) => "other I/O error",
        };
        assert_eq!(outcome, "integrity error");
        Ok(())
    }

    #[test]
    fn retry_after_a_flush_error_keeps_one_record() -> TestResult {
        grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::Mainnet);
        let block = grin_core::genesis::genesis_main();
        let state = State {
            header: block.header.clone(),
            bitmap: BitmapAccumulator::new(),
            unspent: Vec::new(),
            outputs: Builder::new(),
            rangeproofs: Builder::new(),
            kernels: Builder::new(),
        };
        let tmp = Temp::new("flush-retry");
        let (mut blocks, _) = Blocks::open(&tmp.0, state, false, |_| None).checked()?;
        let previous_len = blocks.file_len();
        blocks.sync_with(|_| Err(io::Error::other("idle file should not be flushed"))).checked()?;
        blocks.unsynced = SYNC_EVERY.saturating_sub(1);
        let previous_count = blocks.unsynced;
        assert!(blocks.write(&block, |_| Err(io::Error::other("test flush"))).is_err());
        assert_eq!(blocks.file_len(), previous_len);
        assert_eq!(blocks.unsynced, previous_count);
        let mut flushed = false;
        blocks.write(&block, |file| { flushed = true; file.sync_data() }).checked()?;
        assert!(flushed);
        assert_eq!(blocks.records.len(), 1);
        assert_eq!(blocks.unsynced, 0);
        assert_eq!(blocks.file.metadata().checked()?.len(), blocks.file_len());
        blocks.sync_with(|_| Err(io::Error::other("already flushed"))).checked()?;
        blocks.write(&block, File::sync_data).checked()?;
        assert!(blocks.sync_with(|_| Err(io::Error::other("temporary flush failure"))).is_err());
        let mut calls = 0u32;
        for _ in 0..2 {
            blocks.sync_with(|file| { calls = calls.saturating_add(1); file.sync_data() }).checked()?;
        }
        assert_eq!(calls, 1, "retry flushes once, idle rounds do not flush");
        Ok(())
    }
}
