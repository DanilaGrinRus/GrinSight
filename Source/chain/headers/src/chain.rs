//! The verified header chain, kept in a file.
//!
//! The file holds a starting point's identity and then the headers after
//! it, in order. Nothing in the file is believed: whenever it is opened,
//! every header in it is verified again from the starting point, and the
//! file is cut at the first header that does not follow. What remains is a
//! chain this code has verified in this run.
//!
//! A file of another starting point of the same network is replaced: the
//! headers in it above the new point are offered to a chain from that
//! point - verified like any others - and the file then takes their place.
//! A file of another network, or one that is no header file, is not used
//! and not touched.
//!
//! Headers offered later are verified the same way before they are written.
//! A branch that leaves the chain at an earlier header is verified from that
//! header and replaces the chain only when it carries more total work; until
//! then it waits in memory.
use crate::checkpoint::{self, CheckError, Start};
use crate::peaks::Peaks;
use crate::rules::{self, Reject};
use crate::{hash_bytes, read_header, write_header, Net, MAX_HEADER_LEN};
use grin_core::core::hash::{Hash, HashWriter};
use grin_core::core::BlockHeader;
use grin_core::ser::Writer;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Name of the file inside the directory given to [`HeaderChain::open`].
pub const FILE_NAME: &str = "headers.dat";
/// Name of the file a chain from a new starting point is built in before
/// it replaces the file of the old one.
pub const NEXT_FILE_NAME: &str = "headers.next";
// Unlike the data and staging files, this name never changes generations.
const LOCK_NAME: &str = "headers.lock";
/// Most headers taken from one offer; what a node sends at once.
pub const MAX_BATCH: usize = 512;
/// Deepest change of branch that is followed. A heavier branch that leaves
/// the chain further back is reported and not followed.
pub const MAX_REORG: u64 = 1440;
/// Longest branch kept waiting in memory.
const MAX_SIDE: usize = 4096;
/// Branches kept waiting at once. When one more comes, the one with the least
/// work of its own goes: a stale block costs nothing to send again and must
/// not push out a branch that has already shown more.
const MAX_SIDES: usize = 4;
/// Distance between remembered sets of peaks.
const SNAP: u64 = 1024;
/// Most hashes in a locator; what a node reads.
const MAX_LOCATOR: usize = 20;

const MAGIC: &[u8; 8] = b"FLYHDR1\n";
const HEAD_LEN: u64 = 8 + 1 + 8 + 32;

/// Why the chain could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The starting point's record did not pass its check.
    Start(CheckError),
    /// The directory or the file could not be used.
    Io(io::ErrorKind),
    /// Another process has the file open.
    Busy,
    /// The file belongs to another network or is no header file. It is
    /// left as it is.
    OtherStart,
}

/// What opening found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    /// Headers after the starting point that verified again.
    pub kept: u64,
    /// Bytes cut from the end of the file: a torn write, or headers that
    /// did not verify.
    pub cut_bytes: u64,
    /// Why replay stopped, if a tail was discarded.
    pub tail: Option<DiscardedTail>,
}

/// First record of a header tail that failed startup replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscardedTail {
    /// Height of the last header that actually verified.
    pub last_accepted: u64,
    /// Height claimed in a decodable record. Absent for damaged framing or encoding.
    pub header_height: Option<u64>,
    /// The storage-format error or consensus rule that stopped replay.
    pub reason: TailReason,
}

/// Reason a stored record could not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailReason {
    /// File ends partway through the length prefix or header bytes.
    Incomplete,
    /// Length is zero or exceeds the maximum header length.
    InvalidLength,
    /// Complete bytes do not decode as a header.
    InvalidEncoding,
    /// During migration the next header was ahead of the local clock.
    AheadOfClock,
    /// A decoded header failed this chain rule.
    Rule(Reject),
}

/// What became of offered headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing new that fits: all known already, or none usable.
    Nothing,
    /// The chain grew by this many headers.
    Extended {
        /// Headers added.
        added: u64,
    },
    /// A heavier branch replaced the end of the chain.
    Switched {
        /// Height of the last header both branches share.
        from: u64,
        /// Headers taken off.
        removed: u64,
        /// Headers put on.
        added: u64,
    },
    /// A valid branch with no more work than the chain; it waits.
    Side {
        /// Height of its last header.
        height: u64,
    },
    /// The first new header names a parent that is not known here.
    Detached,
    /// A branch that leaves the chain deeper than [`MAX_REORG`].
    TooDeep {
        /// How many headers back it leaves.
        depth: u64,
    },
}

/// The result of an offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offered {
    /// What happened to the headers that were usable.
    pub outcome: Outcome,
    /// The rule the first unusable header broke. Whoever sent it sent a
    /// header that cannot be on any valid chain.
    pub bad: Option<Reject>,
    /// A header claimed a time ahead of the clock; it and those after it
    /// were left for later.
    pub held: bool,
}

/// The end of the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TipInfo {
    /// Height.
    pub height: u64,
    /// Header hash.
    pub hash: [u8; 32],
    /// Total work up to and including this header.
    pub total_work: u64,
    /// The header's own time, Unix seconds.
    pub time: u64,
}

/// Everything needed to verify the next header.
#[derive(Clone)]
struct State {
    prev: BlockHeader,
    last: BlockHeader,
    peaks: Peaks,
}

impl State {
    fn of(start: &Start) -> State {
        State {
            prev: start.prev.clone(),
            last: start.anchor.clone(),
            peaks: start.peaks.clone(),
        }
    }
    /// Verify `header` as the next one and move on to it. On an error
    /// nothing has changed.
    fn step(&mut self, header: &BlockHeader) -> Result<(), Reject> {
        rules::check_step(&self.prev, &self.last, header)?;
        if header.prev_root != self.peaks.root() {
            return Err(Reject::Root);
        }
        self.peaks.append(header).map_err(|_| Reject::Root)?;
        self.prev = std::mem::replace(&mut self.last, header.clone());
        Ok(())
    }
    fn work(&self) -> u64 {
        self.last.total_difficulty().to_num()
    }
}

/// Immutable verification context at a verified locator. A survey can
/// validate a competing reply without writing it into the header chain.
pub struct SurveyBase {
    state: State,
    net: Net,
}

impl SurveyBase {
    /// Return only the work reached by a contiguous, consensus-valid reply.
    /// The ordinary sync path remains responsible for adopting any branch.
    pub fn verified_work(&self, headers: &[BlockHeader], now: u64) -> Option<u64> {
        if headers.is_empty() || headers.len() > MAX_BATCH {
            return None;
        }
        self.net.enter();
        let mut state = self.state.clone();
        for header in headers {
            if rules::ahead_of(header, now) {
                return None;
            }
            state.step(header).ok()?;
        }
        Some(state.work())
    }
}

struct Entry {
    hash: [u8; 32],
    // The consensus ID covers the proof, while cached reads rely on every field.
    record_digest: Hash,
    /// Where this header's record ends in the file.
    end: u64,
}

struct Side {
    /// Height of the last header shared with the chain.
    base: u64,
    /// Total work of that shared header.
    shared_work: u64,
    headers: Vec<BlockHeader>,
    state: State,
}

impl Side {
    fn own_work(&self) -> u64 {
        self.state.work().saturating_sub(self.shared_work)
    }

    /// How many of `headers`, from the first on, this branch already has.
    fn known(&self, headers: &[BlockHeader]) -> usize {
        let at = headers.first()
            .and_then(|first| first.height.checked_sub(self.base)?.checked_sub(1))
            .and_then(|index| usize::try_from(index).ok());
        let Some(own) = at.and_then(|at| self.headers.get(at..)) else { return 0 };
        own.iter().zip(headers).take_while(|(a, b)| hash_bytes(a) == hash_bytes(b)).count()
    }
}

/// A bounded, read-only investigation. Neither its headers nor its work are
/// published to the wallet. Only consensus-checked work can justify replay.
pub struct ForkProbe {
    cursor: ForkCursor,
    steps: usize,
    diverged: bool,
}

enum ForkCursor {
    Tail(State),
    Genesis(crate::genesis::GenesisVerifier),
}

impl ForkProbe {
    fn tip(&self) -> &BlockHeader {
        match &self.cursor {
            ForkCursor::Tail(state) => &state.last,
            ForkCursor::Genesis(state) => state.tip(),
        }
    }

    /// Locator for a continuation from the same source.
    pub fn hash(&self) -> [u8; 32] {
        hash_bytes(self.tip())
    }

    /// Fully validate a contiguous response, including DAA and header PMMR.
    /// On failure the caller discards the entire probe.
    pub fn extend(&mut self, chain: &HeaderChain, headers: &[BlockHeader], now: u64) -> bool {
        let Some(steps) = self.steps.checked_add(headers.len()) else {
            return false;
        };
        if headers.is_empty() || headers.len() > MAX_BATCH || steps > MAX_SIDE {
            return false;
        }
        for header in headers {
            let valid = match &mut self.cursor {
                ForkCursor::Tail(state) => !rules::ahead_of(header, now) && state.step(header).is_ok(),
                ForkCursor::Genesis(state) => state.push(header, now).is_ok(),
            };
            if !valid {
                return false;
            }
            if chain.hash_at(header.height).is_some_and(|local| local != hash_bytes(header)) {
                self.diverged = true;
            }
        }
        self.steps = steps;
        true
    }

    /// A gap above our tip cannot establish a competing branch.
    pub fn heavier_than(&self, chain: &HeaderChain) -> bool {
        self.diverged && self.tip().total_difficulty().to_num() > chain.tip.work()
    }
}

/// The verified header chain of one network from one starting point.
pub struct HeaderChain {
    net: Net,
    file: File,
    directory_lock: Option<File>,
    start: Start,
    entries: Vec<Entry>,
    tip: State,
    /// `snaps[k]` are the peaks after the header `k * SNAP` above the start.
    snaps: Vec<Peaks>,
    /// Verified branches that wait for more work, the last one touched at the
    /// end. Only that one can be heavier than the chain: its switch failed.
    sides: Vec<Side>,
    max_reorg: u64,
    /// Height of the starting point whose file this chain replaced when it
    /// was opened.
    replaced: Option<u64>,
    // Every active header file replaces a competing branch atomically.
    published_dir: Option<PathBuf>,
    publication_pending: bool,
}

fn io_error(e: io::Error) -> OpenError {
    OpenError::Io(e.kind())
}

/// Persist names published into a directory on platforms with directory fsync.
pub fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Whether the entry leads somewhere else: any reparse point on Windows
/// (junctions included), a symbolic link elsewhere. `metadata` must come
/// from `symlink_metadata`; metadata read through the link never shows it.
pub fn redirected(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

/// The file at `path`, open for reading and writing and locked against
/// other processes. A missing file is only created when requested.
fn locked_file(path: &Path, create: bool) -> Result<File, OpenError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path)
        .map_err(io_error)?;
    if file.try_lock().is_err() {
        return Err(OpenError::Busy);
    }
    Ok(file)
}

fn staged(dir: &Path) -> Result<File, OpenError> {
    let file = locked_file(&dir.join(NEXT_FILE_NAME), true)?;
    file.set_len(0).map_err(io_error)?;
    Ok(file)
}

fn shared_file(path: &Path) -> Result<File, OpenError> {
    let file = File::open(path).map_err(io_error)?;
    file.try_lock_shared().map_err(|_| OpenError::Busy)?;
    Ok(file)
}

fn publish_bytes(dir: &Path, destination: &Path, bytes: &[u8]) -> Result<File, OpenError> {
    let mut stage = staged(dir)?;
    stage.write_all(bytes).map_err(io_error)?;
    stage.sync_all().map_err(io_error)?;
    std::fs::rename(dir.join(NEXT_FILE_NAME), destination).map_err(io_error)?;
    sync_directory(dir).map_err(io_error)?;
    Ok(stage)
}

/// What a header file of `start` begins with.
fn head_of(start: &Start) -> Vec<u8> {
    let mut head = Vec::with_capacity(49);
    head.extend_from_slice(MAGIC);
    head.push(start.net.tag());
    head.extend_from_slice(&start.height().to_le_bytes());
    head.extend_from_slice(&start.hash());
    head
}

/// A short record ends the verified prefix. Device and filesystem errors
/// must reach the caller before it can truncate or replace the cache.
fn read_complete(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn cache_digest(raw: &[u8]) -> io::Result<Hash> {
    let mut writer = HashWriter::default();
    writer.write_fixed_bytes(raw).map_err(io::Error::other)?;
    Ok(writer.into_hash())
}

fn read_record(reader: &mut impl Read) -> io::Result<Result<(BlockHeader, u64, Hash), TailReason>> {
    let mut len = [0u8; 2];
    if !read_complete(reader, &mut len)? {
        return Ok(Err(TailReason::Incomplete));
    }
    let len = u16::from_le_bytes(len);
    if len == 0 || usize::from(len) > MAX_HEADER_LEN {
        return Ok(Err(TailReason::InvalidLength));
    }
    let mut raw = vec![0u8; usize::from(len)];
    if !read_complete(reader, &mut raw)? {
        return Ok(Err(TailReason::Incomplete));
    }
    let size = u64::from(len).saturating_add(2);
    let Some(header) = read_header(&raw) else {
        return Ok(Err(TailReason::InvalidEncoding));
    };
    Ok(Ok((header, size, cache_digest(&raw)?)))
}

fn reorg_limit(depth: u64, limit: u64) -> Option<Outcome> {
    (depth > limit).then_some(Outcome::TooDeep { depth })
}

impl HeaderChain {
    /// Start only at a locally verified parent, or exact genesis on a chain
    /// short enough to check within the same bounded probe.
    pub fn fork_probe(&self, first: &BlockHeader) -> io::Result<Option<ForkProbe>> {
        let Some(parent) = first.height.checked_sub(1) else { return Ok(None) };
        let cursor = if self.hash_at(parent).is_some_and(|h| first.prev_hash.as_bytes() == h) {
            ForkCursor::Tail(self.state_at(parent)?)
        } else if parent == 0 && self.tip.last.height < MAX_SIDE as u64
            && first.prev_hash.as_bytes() == self.net.genesis_hash() {
            let state = crate::genesis::GenesisVerifier::new(self.net).map_err(|_| io::Error::other("invalid network genesis"))?;
            ForkCursor::Genesis(state)
        } else {
            return Ok(None);
        };
        Ok(Some(ForkProbe { cursor, steps: 0, diverged: false }))
    }

    /// Open the chain in `dir` for the starting point in `record`, creating
    /// the file if there is none. Every stored header is verified again.
    ///
    /// A file of another starting point of this network is replaced by a
    /// chain from this one; the headers it holds above this point are kept
    /// if they verify from it. [`HeaderChain::replaced`] says it happened.
    pub fn open(dir: &Path, net: Net, record: &[u8]) -> Result<(HeaderChain, Opened), OpenError> {
        let start = checkpoint::check(record, net).map_err(OpenError::Start)?;
        net.enter();
        std::fs::create_dir_all(dir).map_err(io_error)?;
        let guard = locked_file(&dir.join(LOCK_NAME), true)?;
        let (mut chain, opened) = Self::open_locked(dir, net, start)?;
        // Left-over copies are no reason not to open a good file.
        let _ = chain.remove_partial_backups(dir);
        chain.directory_lock = Some(guard);
        chain.protect_reorg(dir);
        Ok((chain, opened))
    }

    fn open_locked(dir: &Path, net: Net, start: Start) -> Result<(Self, Opened), OpenError> {
        let path = dir.join(FILE_NAME);
        let head = head_of(&start);
        let mut file = match locked_file(&path, false) {
            Ok(file) => file,
            Err(OpenError::Io(io::ErrorKind::NotFound)) => publish_bytes(dir, &path, &head)?,
            Err(error) => return Err(error),
        };
        let len = file.metadata().map_err(io_error)?.len();
        let mut found = vec![0; len.min(HEAD_LEN) as usize];
        file.seek(SeekFrom::Start(0)).map_err(io_error)?;
        file.read_exact(&mut found).map_err(io_error)?;
        if len < HEAD_LEN {
            if !head.starts_with(&found) {
                return Err(OpenError::OtherStart);
            }
            // An early version wrote the first prologue in place. What it left is
            // the beginning of the bytes published here: nothing is lost.
            file = publish_bytes(dir, &path, &head)?;
        } else if found != head {
            if found.get(..9) != head.get(..9) {
                return Err(OpenError::OtherStart);
            }
            let height = found.get(9..17).and_then(|b| b.try_into().ok()).ok_or(OpenError::OtherStart)?;
            return Self::replace(dir, net, start, file, u64::from_le_bytes(height));
        }
        let mut chain = Self::on(file, net, start);
        let opened = chain.load(len.max(HEAD_LEN)).map_err(io_error)?;
        Ok((chain, opened))
    }

    /// Remove the copies of a short prologue kept by earlier versions. The
    /// file they were made from is open, verified and flushed first.
    fn remove_partial_backups(&self, dir: &Path) -> io::Result<()> {
        let mut old = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let suffix = name.to_str().and_then(|n| n.strip_prefix("headers.partial-")?.strip_suffix(".bak"));
            if suffix.is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                && entry.file_type()?.is_file() {
                old.push(entry.path());
            }
        }
        if old.is_empty() {
            return Ok(());
        }
        self.file.sync_all()?;
        sync_directory(dir)?;
        // A copy that cannot be removed now is tried again at the next start.
        for path in old {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    fn on(file: File, net: Net, start: Start) -> HeaderChain {
        HeaderChain {
            net,
            tip: State::of(&start),
            snaps: vec![start.peaks.clone()],
            start,
            file,
            directory_lock: None,
            entries: Vec::new(),
            sides: Vec::new(),
            max_reorg: MAX_REORG,
            replaced: None,
            published_dir: None,
            publication_pending: false,
        }
    }

    /// Build a chain from `start` in a file of its own out of the headers
    /// in `old` - the file of the starting point at `old_height` - and
    /// put it in the place of `old`.
    fn replace(dir: &Path, net: Net, start: Start, old: File, old_height: u64) -> Result<(HeaderChain, Opened), OpenError> {
        let mut file = staged(dir)?;
        file.write_all(&head_of(&start)).map_err(io_error)?;
        let mut chain = Self::on(file, net, start);
        let opened = chain.copy_from_previous(&old, old_height).map_err(io_error)?;
        chain.file.sync_all().map_err(io_error)?;
        std::fs::rename(dir.join(NEXT_FILE_NAME), dir.join(FILE_NAME)).map_err(io_error)?;
        sync_directory(dir).map_err(io_error)?;
        chain.replaced = Some(old_height);
        Ok((chain, opened))
    }

    fn copy_from_previous(&mut self, old: &File, old_height: u64) -> io::Result<Opened> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut reader = BufReader::with_capacity(1 << 16, old);
        reader.seek(SeekFrom::Start(HEAD_LEN))?;
        let len = old.metadata()?.len();
        let mut offset = HEAD_LEN;
        let mut state = self.tip.clone();
        let mut batch = Vec::with_capacity(MAX_BATCH);
        let mut tail = None;
        let from = self.start.height();
        let mut reached_start = false;
        // A lower or unrelated starting point has no common tail to migrate.
        while old_height < from && offset < len {
            let (header, size, _) = match read_record(&mut reader)? {
                Ok(record) => record,
                Err(reason) => {
                    tail = Some(DiscardedTail { last_accepted: state.last.height, header_height: None, reason });
                    break;
                }
            };
            if !reached_start && header.height <= from {
                if header.height == from {
                    if hash_bytes(&header) != self.start.hash() {
                        break;
                    }
                    reached_start = true;
                }
            } else {
                reached_start = true;
                let reason = if rules::ahead_of(&header, now) {
                    Some(TailReason::AheadOfClock)
                } else {
                    state.step(&header).err().map(TailReason::Rule)
                };
                if let Some(reason) = reason {
                    tail = Some(DiscardedTail { last_accepted: state.last.height, header_height: Some(header.height), reason });
                    break;
                }
                batch.push(header);
                if batch.len() == MAX_BATCH {
                    self.append(&batch, state.clone())?;
                    batch.clear();
                }
            }
            offset = offset.checked_add(size).ok_or_else(|| io::Error::new(
                io::ErrorKind::InvalidData, "stored header offset overflow"))?;
        }
        self.append(&batch, state)?;
        let cut_bytes = if tail.is_some() {
            len.checked_sub(offset).ok_or_else(|| io::Error::new(
                io::ErrorKind::InvalidData, "stored header offset exceeds file length"))?
        } else { 0 };
        Ok(Opened { kept: self.entries.len() as u64, cut_bytes, tail })
    }

    /// Reopen a published local tail. Never create or rebase this file.
    /// Whatever follows the verified headers may be discarded once the
    /// published work is present: a lost append can leave more than a short record.
    pub fn open_published(
        dir: &Path,
        net: Net,
        record: &[u8],
        work: u64,
        hash: [u8; 32],
    ) -> Result<(HeaderChain, Opened), OpenError> {
        let start = checkpoint::check(record, net).map_err(OpenError::Start)?;
        net.enter();
        let guard = locked_file(&dir.join(LOCK_NAME), true)?;
        let file = locked_file(&dir.join(FILE_NAME), false)?;
        let (mut chain, opened) = Self::checked_publication(file, start, work, hash)?;
        chain.directory_lock = Some(guard);
        if opened.cut_bytes > 0 {
            chain.file.set_len(chain.end()).map_err(io_error)?;
            chain.file.sync_all().map_err(io_error)?;
        }
        chain.protect_reorg(dir);
        Ok((chain, opened))
    }

    /// Inspect an offline compact tail without creating, repairing or truncating
    /// any files. The shared lock lasts through the caller's membership checks.
    pub fn inspect_published<T>(dir: &Path, start: Start, work: u64, hash: [u8; 32],
        inspect: impl FnOnce(&HeaderChain) -> T) -> Result<T, OpenError> {
        start.net.enter();
        // Older offline directories only have the data-file lock. Inspection
        // must work on read-only media, so do not create a lock there.
        let data = dir.join(FILE_NAME);
        let guard = dir.join(LOCK_NAME);
        let (file, _guard) = match shared_file(&guard) {
            Ok(guard) => (shared_file(&data)?, Some(guard)),
            Err(OpenError::Io(io::ErrorKind::NotFound)) => {
                let legacy = shared_file(&data)?;
                // A first writer might have created the guard and renamed the
                // data file between our two opens. Resolve the current name
                // again under that guard before returning a generation.
                match shared_file(&guard) {
                    Ok(guard) => {
                        drop(legacy);
                        (shared_file(&data)?, Some(guard))
                    }
                    Err(OpenError::Io(io::ErrorKind::NotFound)) => (legacy, None),
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let (chain, _) = Self::checked_publication(file, start, work, hash)?;
        Ok(inspect(&chain))
    }

    fn checked_publication(mut file: File, start: Start, work: u64, hash: [u8; 32]) -> Result<(Self, Opened), OpenError> {
        let expected = head_of(&start);
        let mut head = vec![0; expected.len()];
        file.read_exact(&mut head).map_err(io_error)?;
        if head != expected {
            return Err(OpenError::OtherStart);
        }
        let len = file.metadata().map_err(io_error)?.len();
        let mut chain = Self::on(file, start.net, start);
        let opened = chain.read_stored(len).map_err(io_error)?;
        let tip = chain.tip();
        if tip.total_work < work || (tip.total_work == work && tip.hash != hash) {
            return Err(OpenError::Io(io::ErrorKind::InvalidData));
        }
        // Damage from here on lies after the published headers. A power loss
        // before sync_data can keep the new length with zeros or a partly
        // written record, so every kind of bad tail is cut and fetched again.
        Ok((chain, opened))
    }

    /// Install all future branch replacements as complete files before dropping the old branch.
    fn protect_reorg(&mut self, dir: &Path) {
        self.published_dir = Some(dir.to_owned());
    }

    /// Height of the starting point whose file this chain replaced when it
    /// was opened; nothing if it opened a file of its own point or none.
    pub fn replaced(&self) -> Option<u64> {
        self.replaced
    }

    /// Verify the stored headers and cut the file where they stop
    /// following.
    fn load(&mut self, len: u64) -> io::Result<Opened> {
        let opened = self.read_stored(len)?;
        if opened.cut_bytes != 0 {
            self.file.set_len(self.end())?;
            self.file.sync_all()?;
        }
        Ok(opened)
    }

    fn read_stored(&mut self, len: u64) -> io::Result<Opened> {
        self.file.seek(SeekFrom::Start(HEAD_LEN))?;
        let mut end = HEAD_LEN;
        let mut tail = None;
        {
            let mut reader = BufReader::with_capacity(1 << 16, &self.file);
            let mut state = self.tip.clone();
            while end < len {
                let (header, size, record_digest) = match read_record(&mut reader)? {
                    Ok(record) => record,
                    Err(reason) => {
                        tail = Some(DiscardedTail { last_accepted: state.last.height, header_height: None, reason });
                        break;
                    }
                };
                if let Err(rule) = state.step(&header) {
                    tail = Some(DiscardedTail { last_accepted: state.last.height,
                        header_height: Some(header.height), reason: TailReason::Rule(rule) });
                    break;
                }
                end = end.saturating_add(size);
                self.entries.push(Entry {
                    hash: hash_bytes(&header),
                    record_digest,
                    end,
                });
                if header.height.saturating_sub(self.start.height()) % SNAP == 0 {
                    self.snaps.push(state.peaks.clone());
                }
            }
            self.tip = state;
        }
        Ok(Opened { kept: u64::try_from(self.entries.len()).unwrap_or(u64::MAX), cut_bytes: len.saturating_sub(end), tail })
    }

    /// Follow changes of branch only to this depth. The depth can be
    /// lowered, never raised above [`MAX_REORG`].
    pub fn set_max_reorg(&mut self, depth: u64) {
        self.max_reorg = depth.min(MAX_REORG);
    }

    /// The network of this chain.
    pub fn net(&self) -> Net {
        self.net
    }

    /// The starting point.
    pub fn start(&self) -> &Start {
        &self.start
    }

    /// The end of the chain.
    pub fn tip(&self) -> TipInfo {
        TipInfo {
            height: self.tip.last.height,
            hash: hash_bytes(&self.tip.last),
            total_work: self.tip.work(),
            time: u64::try_from(self.tip.last.timestamp.timestamp()).unwrap_or(0),
        }
    }

    /// The header at the end of the chain.
    pub fn tip_header(&self) -> &BlockHeader {
        &self.tip.last
    }

    fn index_of(&self, height: u64) -> Option<usize> {
        let above = height.checked_sub(self.start.height())?.checked_sub(1)?;
        usize::try_from(above).ok().filter(|i| *i < self.entries.len())
    }

    /// The hash of the chain's header at `height`, from the starting point up.
    pub fn hash_at(&self, height: u64) -> Option<[u8; 32]> {
        if height == self.start.height() {
            return Some(self.start.hash());
        }
        self.entries.get(self.index_of(height)?).map(|e| e.hash)
    }

    /// The chain's header at `height`, read from the file. `Ok(None)` for a
    /// height outside the chain.
    pub fn header_at(&self, height: u64) -> io::Result<Option<BlockHeader>> {
        if height == self.start.height() {
            return Ok(Some(self.start.anchor.clone()));
        }
        let Some(index) = self.index_of(height) else {
            return Ok(None);
        };
        let begin = match index.checked_sub(1) {
            Some(before) => self.entries.get(before).map(|e| e.end),
            None => Some(HEAD_LEN),
        };
        let (Some(begin), Some(entry)) = (begin, self.entries.get(index)) else {
            return Ok(None);
        };
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "the header file changed under this process");
        let mut file = &self.file;
        file.seek(SeekFrom::Start(begin))?;
        let (header, size, record_digest) = read_record(&mut file)?.map_err(|_| damaged())?;
        if begin.checked_add(size) != Some(entry.end) || record_digest != entry.record_digest {
            return Err(damaged());
        }
        Ok(Some(header))
    }

    /// The record of a starting point at the chain's header at `height`,
    /// for a later start from there; `release_time` is written into it.
    ///
    /// `Ok(None)` for a height this chain cannot make a point of: the two
    /// headers before it and the peaks they were added to have to be in
    /// the chain, so the lowest is three above the chain's own starting
    /// point. The record says nothing about how final the header is; that
    /// is for the caller to decide.
    pub fn record_at(&self, height: u64, release_time: u64) -> io::Result<Option<Vec<u8>>> {
        self.net.enter();
        let lowest = height.checked_sub(3).filter(|low| *low >= self.start.height());
        let Some(lowest) = lowest.filter(|_| height <= self.tip.last.height) else {
            return Ok(None);
        };
        let lost = || io::Error::new(io::ErrorKind::InvalidData, "a header of the chain is missing");
        let header = |at: Option<u64>| -> io::Result<BlockHeader> {
            let at = at.ok_or_else(lost)?;
            self.header_at(at)?.ok_or_else(lost)
        };
        let before_older = self.state_at(lowest)?.peaks;
        let older = header(height.checked_sub(2))?;
        let prev = header(height.checked_sub(1))?;
        let anchor = header(Some(height))?;
        let mut before_prev = before_older.clone();
        before_prev.append(&older).map_err(|_| lost())?;
        // K202: the point this chain came from, followed up to S-1, so that
        // the new record carries its path
        let mut track = self.start.track.clone();
        let mut at = self.start.height().checked_add(1).ok_or_else(lost)?;
        while at < height {
            track.append(&header(Some(at))?).map_err(|_| lost())?;
            at = at.checked_add(1).ok_or_else(lost)?;
        }
        Ok(checkpoint::write(&checkpoint::Parts {
            net: self.net,
            anchor: &anchor,
            prev: &prev,
            older: &older,
            before_prev: &before_prev,
            before_older: &before_older,
            release_time,
            base: Some(&track),
        }))
    }

    /// Hashes that tell a node where this chain stands: the newest first,
    /// then ever further back, ending with the starting point. If a branch
    /// is waiting, its end comes first, so that whoever is on that branch
    /// continues it.
    pub fn locator(&self) -> Vec<[u8; 32]> {
        let mut out = Vec::new();
        // whoever is on a waiting branch is asked to continue it
        out.extend(self.sides.iter().rev().map(|side| hash_bytes(&side.state.last)));
        let (start, mut height, mut back) = (self.start.height(), self.tip.last.height, 1u64);
        while height > start && out.len() < MAX_LOCATOR.saturating_sub(1) {
            if let Some(hash) = self.hash_at(height) {
                out.push(hash);
            }
            height = height.saturating_sub(back).max(start);
            back = back.saturating_mul(2);
        }
        out.push(self.start.hash());
        out
    }

    /// The state after the chain's header at `height`.
    /// Snapshot for one round, shared by the round's existing and temporary peers.
    pub fn survey_base(&self, height: u64) -> io::Result<SurveyBase> {
        self.net.enter();
        self.state_at(height).map(|state| SurveyBase { state, net: self.net })
    }

    fn state_at(&self, height: u64) -> io::Result<State> {
        let start = self.start.height();
        let lost = || io::Error::new(io::ErrorKind::InvalidData, "a header of the chain is missing");
        let above = height.checked_sub(start).ok_or_else(lost)?;
        let snap = above / SNAP;
        let mut peaks = usize::try_from(snap)
            .ok()
            .and_then(|k| self.snaps.get(k))
            .cloned()
            .ok_or_else(lost)?;
        let mut at = start.saturating_add(snap.saturating_mul(SNAP));
        while at < height {
            at = at.saturating_add(1);
            let header = self.header_at(at)?.ok_or_else(lost)?;
            peaks.append(&header).map_err(|_| lost())?;
        }
        let last = self.header_at(height)?.ok_or_else(lost)?;
        let prev = match height.checked_sub(1).filter(|h| *h >= start) {
            Some(h) => self.header_at(h)?.ok_or_else(lost)?,
            None => self.start.prev.clone(),
        };
        Ok(State { prev, last, peaks })
    }

    fn end(&self) -> u64 {
        self.entries.last().map_or(HEAD_LEN, |e| e.end)
    }

    /// Write verified headers after the end of the chain and make `state`
    /// the tip. The memory is changed only after the file is.
    fn append(&mut self, headers: &[BlockHeader], state: State) -> io::Result<()> {
        if headers.is_empty() {
            return Ok(());
        }
        let unusable = || io::Error::new(io::ErrorKind::InvalidData, "a header that cannot be stored");
        let mut bytes = Vec::new();
        let mut ends = Vec::with_capacity(headers.len());
        let mut end = self.end();
        for header in headers {
            let raw = write_header(header).ok_or_else(unusable)?;
            let len = u16::try_from(raw.len()).map_err(|_| unusable())?;
            bytes.extend_from_slice(&len.to_le_bytes());
            bytes.extend_from_slice(&raw);
            end = end.saturating_add(u64::from(len)).saturating_add(2);
            ends.push(Entry {
                hash: hash_bytes(header),
                record_digest: cache_digest(&raw)?,
                end,
            });
        }
        // whatever an earlier failed write left behind goes first
        self.file.set_len(self.end())?;
        self.file.seek(SeekFrom::Start(self.end()))?;
        self.file.write_all(&bytes)?;
        self.file.sync_data()?;
        let mut peaks = self.tip.peaks.clone();
        for header in headers {
            peaks.append(header).map_err(|_| unusable())?;
            if header.height.saturating_sub(self.start.height()) % SNAP == 0 {
                self.snaps.push(peaks.clone());
            }
        }
        self.entries.extend(ends);
        self.tip = state;
        Ok(())
    }

    /// Verify headers one after another on `state`; stop at the first that
    /// is ahead of the clock or breaks a rule.
    fn verify(state: &mut State, headers: &[BlockHeader], now: u64) -> (Vec<BlockHeader>, Option<Reject>, bool) {
        let mut good = Vec::new();
        for header in headers {
            if rules::ahead_of(header, now) {
                return (good, None, true);
            }
            if let Err(reject) = state.step(header) {
                return (good, Some(reject), false);
            }
            good.push(header.clone());
        }
        (good, None, false)
    }

    /// Replace the end of the chain by the branch touched last if that branch
    /// carries more work. The others hung on the old chain and are let go.
    fn settle(&mut self, before_switch: impl FnOnce(&Self, u64, u64) -> io::Result<()>) -> io::Result<Outcome> {
        let Some(side) = self.sides.pop() else {
            return Ok(Outcome::Nothing);
        };
        let height = side.state.last.height;
        let removed = self.tip.last.height.saturating_sub(side.base);
        if let Some(outcome) = reorg_limit(removed, self.max_reorg) {
            return Ok(outcome);
        }
        if side.state.work() <= self.tip.work() {
            if side.headers.len() <= MAX_SIDE {
                self.sides.push(side);
            }
            return Ok(Outcome::Side { height });
        }
        if let Err(error) = before_switch(self, side.base, height) {
            self.sides.push(side);
            return Err(error);
        }
        let replacement = match self.publish_side(&side) {
            Ok(replacement) => replacement,
            Err(error) => {
                self.sides.push(side);
                return Err(error);
            }
        };
        // Rename commits the in-process selection. A failed directory barrier
        // must leave this new branch selected and schedule another barrier.
        *self = replacement;
        let _ = self.sync_publication();
        Ok(Outcome::Switched {
            from: side.base,
            removed,
            added: u64::try_from(side.headers.len()).unwrap_or(u64::MAX),
        })
    }

    fn publish_side(&mut self, side: &Side) -> io::Result<HeaderChain> {
        let dir = self.published_dir.as_ref()
            .ok_or_else(|| io::Error::other("branch switching needs an active header file"))?;
        let stage = dir.join(NEXT_FILE_NAME);
        let mut file = staged(dir)
            .map_err(|e| io::Error::other(format!("open staged branch: {e:?}")))?;
        let prefix = match self.index_of(side.base) {
            Some(index) => self.entries.get(index)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing branch prefix"))?
                .end,
            None => HEAD_LEN,
        };
        file.write_all(&head_of(&self.start))?;
        self.file.seek(SeekFrom::Start(HEAD_LEN))?;
        let records = prefix.checked_sub(HEAD_LEN).ok_or_else(|| io::Error::new(
            io::ErrorKind::InvalidData, "branch prefix precedes the header file"))?;
        if io::copy(&mut (&self.file).take(records), &mut file)? != records {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "branch prefix incomplete",
            ));
        }
        let mut replacement = Self::on(file, self.net, self.start.clone());
        let child = side.headers.first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty staged branch"))?;
        if replacement.read_stored(prefix)?.cut_bytes != 0
            || replacement.tip.last.height != side.base
            || hash_bytes(&replacement.tip.last).as_slice() != child.prev_hash.as_bytes()
            || replacement.tip.peaks.root() != child.prev_root
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "changed branch prefix"));
        }
        replacement.append(&side.headers, side.state.clone())?;
        replacement.max_reorg = self.max_reorg;
        replacement.replaced = self.replaced;
        replacement.protect_reorg(dir);
        replacement.publication_pending = true;
        std::fs::rename(stage, dir.join(FILE_NAME))?;
        replacement.directory_lock = self.directory_lock.take();
        Ok(replacement)
    }

    fn sync_publication(&mut self) -> io::Result<()> {
        let dir = self.published_dir.as_ref()
            .ok_or_else(|| io::Error::other("branch publication lost its directory"))?;
        sync_directory(dir)?;
        self.publication_pending = false;
        Ok(())
    }

    /// Whether a verified heavier branch still waits for its write, or its
    /// published replacement still needs a directory barrier.
    pub fn switch_pending(&self) -> bool {
        self.publication_pending
            || self.sides.last().is_some_and(|side| side.state.work() > self.tip.work())
    }

    /// Retry a verified switch or its directory barrier after a local write
    /// failed. No further headers or work announcements are needed.
    pub fn retry_switch(&mut self, before_switch: impl FnOnce(&Self, u64, u64) -> io::Result<()>) -> io::Result<Outcome> {
        if self.publication_pending {
            self.sync_publication()?;
            return Ok(Outcome::Nothing);
        }
        if !self.switch_pending() {
            return Ok(Outcome::Nothing);
        }
        self.net.enter();
        self.settle(before_switch)
    }

    /// Offer headers from anybody: consecutive, oldest first. `now` is the
    /// clock in Unix seconds, used only to leave headers "from the future"
    /// for later. An error is a failure of the file, never of the headers.
    pub fn offer(&mut self, headers: &[BlockHeader], now: u64) -> io::Result<Offered> {
        self.offer_before_switch(headers, now, |_, _, _| Ok(()))
    }

    /// As [`Self::offer`], with access to the former verified chain just
    /// before a heavier branch replaces it. The callback gets the shared
    /// ancestor height and the candidate tip height. A callback error
    /// leaves the selected branch intact.
    pub fn offer_before_switch(&mut self, headers: &[BlockHeader], now: u64, before_switch: impl FnOnce(&Self, u64, u64) -> io::Result<()>) -> io::Result<Offered> {
        self.net.enter();
        let mut fresh = headers.get(..headers.len().min(MAX_BATCH)).unwrap_or(headers);
        // what the chain already has is not news
        while let Some((first, rest)) = fresh.split_first() {
            if self.hash_at(first.height) != Some(hash_bytes(first)) {
                break;
            }
            fresh = rest;
        }
        let nothing = Offered {
            outcome: Outcome::Nothing,
            bad: None,
            held: false,
        };
        let Some(first) = fresh.first() else {
            return Ok(nothing);
        };
        let Some(parent_height) = first.height.checked_sub(1) else {
            return Ok(Offered {
                bad: Some(Reject::Height),
                ..nothing
            });
        };
        let parent = {
            let mut bytes = [0u8; 32];
            for (to, from) in bytes.iter_mut().zip(first.prev_hash.as_bytes()) {
                *to = *from;
            }
            bytes
        };
        // on top of the chain
        if parent_height == self.tip.last.height && parent == hash_bytes(&self.tip.last) {
            let mut state = self.tip.clone();
            let (good, bad, held) = Self::verify(&mut state, fresh, now);
            let pending = self.switch_pending();
            // Keep a stronger deferred branch within the same reorg limit
            // while we can still retry it. A verified extension with at
            // least its work may overtake it.
            if pending && self.sides.last().is_some_and(|side| {
                state.work() < side.state.work()
                    && reorg_limit(state.last.height.saturating_sub(side.base), self.max_reorg).is_some()
            }) {
                return Ok(Offered { bad, held, ..nothing });
            }
            self.append(&good, state)?;
            if pending && !self.switch_pending() {
                self.sides.pop();
            }
            let added = u64::try_from(good.len()).unwrap_or(u64::MAX);
            let outcome = if added == 0 { Outcome::Nothing } else { Outcome::Extended { added } };
            return Ok(Offered { outcome, bad, held });
        }
        // Keep the bounded, already checked candidate until the local
        // write has been retried or the selected chain overtakes it.
        if self.switch_pending() {
            return Ok(nothing);
        }
        // what a waiting branch already has is not news either
        let known = self.sides.iter().map(|side| side.known(fresh)).max().unwrap_or(0);
        if known == fresh.len() {
            let height = fresh.last().map_or(first.height, |last| last.height);
            return Ok(Offered { outcome: Outcome::Side { height }, ..nothing });
        }
        // on top of a waiting branch, perhaps after a part it has
        let next = self.sides.iter().position(|side| {
            let known = side.known(fresh);
            let last = known.checked_sub(1).and_then(|i| fresh.get(i));
            let end = hash_bytes(&side.state.last);
            last.map_or(parent_height == side.state.last.height && parent == end, |last| hash_bytes(last) == end)
        });
        if let Some(index) = next {
            let mut side = self.sides.remove(index);
            let new = fresh.get(side.known(fresh)..).unwrap_or(&[]);
            let mut state = side.state.clone();
            let (good, bad, held) = Self::verify(&mut state, new, now);
            side.headers.extend(good);
            side.state = state;
            self.sides.push(side);
            let outcome = self.settle(before_switch)?;
            return Ok(Offered { outcome, bad, held });
        }
        // a branch from an earlier header of the chain
        if self.hash_at(parent_height) == Some(parent) {
            let depth = self.tip.last.height.saturating_sub(parent_height);
            if let Some(outcome) = reorg_limit(depth, self.max_reorg) {
                return Ok(Offered {
                    outcome,
                    ..nothing
                });
            }
            let mut state = self.state_at(parent_height)?;
            let shared_work = state.work();
            let (good, bad, held) = Self::verify(&mut state, fresh, now);
            if good.is_empty() {
                return Ok(Offered { bad, held, ..nothing });
            }
            let (tip, limit) = (self.tip.last.height, self.max_reorg);
            self.sides.retain(|side| reorg_limit(tip.saturating_sub(side.base), limit).is_none());
            if self.sides.len() >= MAX_SIDES {
                let least = self.sides.iter().enumerate().min_by_key(|(_, side)| side.own_work()).map(|(i, _)| i);
                if let Some(least) = least {
                    self.sides.remove(least);
                }
            }
            self.sides.push(Side {
                base: parent_height,
                shared_work,
                headers: good,
                state,
            });
            let outcome = self.settle(before_switch)?;
            return Ok(Offered { outcome, bad, held });
        }
        Ok(Offered {
            outcome: Outcome::Detached,
            ..nothing
        })
    }
}


#[cfg(test)]
mod depth_policy_tests {
    use super::{reorg_limit, Outcome};

    #[test]
    fn reorg_limit_includes_its_boundary() {
        assert_eq!(reorg_limit(0, 0), None);
        assert_eq!(reorg_limit(2, 2), None);
        assert_eq!(reorg_limit(3, 2), Some(Outcome::TooDeep { depth: 3 }));
    }
}

#[cfg(test)]
mod cache_io_tests {
    use super::*;

    #[cfg(feature = "testkit")]
    #[test]
    fn process_lock_survives_migration_and_reorg_and_restart_reads_the_new_prologue() -> io::Result<()> {
        const CHILD_DIR: &str = "GRINSIGHT_HEADERS_LOCK_TEST_DIR";
        let net = Net::Automated;
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            let dir = PathBuf::from(dir);
            let record = std::fs::read(dir.join("competitor-point"))?;
            let start = checkpoint::check(&record, net).map_err(|_| io::Error::other("test point"))?;
            let work = start.anchor.total_difficulty().to_num();
            let hash = start.hash();
            assert_eq!(HeaderChain::open(&dir, net, &record).err(), Some(OpenError::Busy));
            assert_eq!(HeaderChain::open_published(&dir, net, &record, work, hash).err(), Some(OpenError::Busy));
            assert_eq!(HeaderChain::inspect_published(&dir, start, work, hash, |_| ()).err(), Some(OpenError::Busy));
            return Ok(());
        }

        let mut random = [0; 8];
        getrandom::getrandom(&mut random).map_err(|_| io::Error::other("randomness"))?;
        let dir = std::env::temp_dir().join(format!("fly-header-lock-{}", u64::from_le_bytes(random)));
        std::fs::create_dir(&dir)?;
        let mut source = crate::testkit::TestChain::new();
        source.mine(36, 60);
        let open = |height| HeaderChain::open(&dir, net, &source.record(height))
            .map(|(chain, _)| chain).map_err(|e| io::Error::other(format!("{e:?}")));
        let mut chain = open(18)?;
        chain.offer(source.after(18), u64::MAX)?;
        std::fs::write(dir.join("competitor-point"), source.record(18))?;
        let check_guard = |chain: &HeaderChain| -> io::Result<()> {
            // Remove the generation-specific lock as in the historical rename
            // window. All three entry points must still respect the directory lock.
            chain.file.unlock()?;
            let status = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "chain::cache_io_tests::process_lock_survives_migration_and_reorg_and_restart_reads_the_new_prologue"])
                .env(CHILD_DIR, &dir).status()?;
            assert!(status.success());
            chain.file.try_lock().map_err(io::Error::from)?;
            Ok(())
        };
        drop(chain);
        let mut chain = open(20)?;
        assert_eq!(chain.replaced(), Some(18));
        check_guard(&chain)?;
        // Media damage after open must not become the next branch's prologue.
        chain.file.seek(SeekFrom::Start(0))?;
        chain.file.write_all(b"bad magic")?;
        let mut fork = source.fork_at(24);
        fork.mine_salted(30, 60, 7);
        assert!(matches!(chain.offer(fork.after(24), u64::MAX)?.outcome, Outcome::Switched { .. }));
        check_guard(&chain)?;
        let tip = chain.tip();
        drop(chain);
        let chain = HeaderChain::open_published(&dir, net, &source.record(20), tip.total_work, tip.hash)
            .map_err(|e| io::Error::other(format!("{e:?}")))?.0;
        assert_eq!(chain.tip(), tip);
        check_guard(&chain)?;
        drop(chain);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_link_is_redirected_and_its_target_is_not() -> io::Result<()> {
        let mut random = [0u8; 8];
        getrandom::getrandom(&mut random).map_err(|_| io::Error::other("randomness"))?;
        let dir = std::env::temp_dir().join(format!("fly-header-link-{}", u64::from_le_bytes(random)));
        let (target, file, link) = (dir.join("target"), dir.join("file"), dir.join("link"));
        std::fs::create_dir_all(&target)?;
        std::fs::write(&file, b"plain")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link)?;
        // A junction needs no privilege, unlike a symbolic link.
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
                .arg(&link).arg(&target).output()?;
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
        let seen = |path: &Path| std::fs::symlink_metadata(path).map(|meta| redirected(&meta));
        let found = (seen(&link)?, seen(&target)?, seen(&file)?);
        #[cfg(unix)]
        std::fs::remove_file(&link)?;
        #[cfg(windows)]
        std::fs::remove_dir(&link)?;
        std::fs::remove_dir_all(dir)?;
        assert_eq!(found, (true, false, false));
        Ok(())
    }

    #[test]
    fn unreadable_storage_keeps_its_existing_bytes() -> io::Result<()> {
        let net = Net::Main;
        let start = checkpoint::check(include_bytes!("../points/main.json"), net)
            .map_err(|_| io::Error::other("bundled checkpoint"))?;
        let mut random = [0u8; 8];
        getrandom::getrandom(&mut random).map_err(|_| io::Error::other("randomness"))?;
        let path = std::env::temp_dir().join(format!("fly-header-io-{}", u64::from_le_bytes(random)));
        // A write-only handle makes reading fail before the first record.
        let file = OpenOptions::new().write(true).create_new(true).open(&path)?;
        let initial = HEAD_LEN.saturating_add(16);
        file.set_len(initial)?;
        let mut chain = HeaderChain::on(file, net, start);
        let replay = chain.load(initial);
        let remaining = chain.file.metadata()?.len();
        drop(chain);
        std::fs::remove_file(path)?;
        assert_eq!(remaining, initial, "a storage read failure must preserve the cache");
        assert!(replay.is_err(), "the caller must learn that reading failed");
        Ok(())
    }
    #[cfg(feature = "testkit")]
    #[test]
    fn disk_round_trip_preserves_the_complete_verified_header() -> io::Result<()> {
        let net = Net::Automated;
        let mut source = crate::testkit::TestChain::new();
        source.mine(8, 60);
        let anchor = crate::testkit::FIRST_START;
        let start = checkpoint::check(&source.record(anchor), net)
            .map_err(|_| io::Error::other("test checkpoint"))?;
        let mut random = [0u8; 8];
        getrandom::getrandom(&mut random).map_err(|_| io::Error::other("randomness"))?;
        let path = std::env::temp_dir().join(format!("fly-header-roundtrip-{}", u64::from_le_bytes(random)));
        let file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
        let mut chain = HeaderChain::on(file, net, start);
        chain.offer(source.after(anchor), u64::MAX)?;
        let height = anchor.saturating_add(1);
        assert!(chain.header_at(height)?.is_some());
        // Simulate one media bit error through the owned test file handle.
        let offset = HEAD_LEN.saturating_add(2);
        chain.file.seek(SeekFrom::Start(offset))?;
        let mut byte = [0u8; 1];
        chain.file.read_exact(&mut byte)?;
        for value in &mut byte { *value ^= 1; }
        chain.file.seek(SeekFrom::Start(offset))?;
        chain.file.write_all(&byte)?;
        let detected = chain.header_at(height).err().map(|e| e.kind());
        drop(chain);
        std::fs::remove_file(path)?;
        assert_eq!(detected, Some(io::ErrorKind::InvalidData));
        Ok(())
    }

}
