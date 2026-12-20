//! Collecting the state at the archive header from peers.
//!
//! Nodes give their state out at one header at a time, the archive header,
//! in segments. This module asks for the segments, hands each one to the
//! collector - which checks it against the header from the verified header
//! chain - and keeps what was collected in a file. A peer whose segment
//! does not pass that check sent something that is not the state; it is
//! named to the caller, who leaves it.
//!
//! The collector takes segments in order. Segments of the output MMR are
//! asked for a few ahead; one that arrives before its turn is checked
//! against the header at once - that check does not depend on the order -
//! and waits for its turn.
//!
//! Nodes cut the output MMR into segments of 2048 leaves for one another
//! and give larger ones when asked. The output MMR is asked for in the
//! largest of those, sixteen times fewer requests for the same tree,
//! checked against the same root. A node is not bound to give them: when
//! the first that are asked for go unanswered, the small ones are asked
//! for instead, which every node gives.
use crate::schedule::{Piece, Schedule, SEGMENT_TIMEOUT};
use fly_chain_state::archive::{Refused, State, Wanted, LARGE_OUTPUT_HEIGHT, SMALL_OUTPUT_HEIGHT};
use fly_chain_state::store::{AddError, Opened, Store, StoreError, ARCHIVE_ATTEMPTS};
use grin_chain::txhashset::BitmapChunk;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{BlockHeader, OutputIdentifier, Segment, SegmentIdentifier, TxKernel};
use grin_util::secp::pedersen::RangeProof;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

/// Segments of the output MMR asked for ahead of the one whose turn it is.
pub const WINDOW: u64 = 24;
/// The same of the large segments: one is sixteen small ones, and those
/// that wait for their turn wait in memory - some forty megabytes if
/// every one of them is as large as a node's message may be. Wide enough
/// that the peers that answer fast are not held up by the one that is
/// slow with the segment whose turn it is.
pub const WINDOW_LARGE: u64 = 16;

pub(crate) const STORAGE_RETRY: Duration = Duration::from_secs(2);
const UNREADABLE_ARCHIVE: &str = "unreadable-archive-v1";

fn unreadable_archive(dir: &Path, block: Hash) -> io::Result<bool> {
    let path = dir.join(UNREADABLE_ARCHIVE);
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(33).read_to_end(&mut bytes)?;
    if bytes.len() != 32 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid unreadable archive record"));
    }
    Ok(bytes == block.as_bytes())
}

fn save_unreadable_archive(dir: &Path, block: Hash) -> io::Result<()> {
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(block.as_bytes())?;
    pending.as_file().sync_all()?;
    pending.persist(dir.join(UNREADABLE_ARCHIVE)).map_err(|error| error.error)?;
    fly_chain_headers::chain::sync_directory(dir)
}

/// How many segments of this height are asked for ahead.
fn window(height: u8) -> u64 {
    if height > SMALL_OUTPUT_HEIGHT {
        WINDOW_LARGE
    } else {
        WINDOW
    }
}

/// A segment as a peer sent it.
pub enum Arrived {
    /// Of the bitmap MMR, with what the peer says the output root is.
    Bitmap {
        /// The claimed root of the output MMR.
        output_root: Hash,
        /// The segment.
        segment: Segment<BitmapChunk>,
    },
    /// Of the output MMR.
    Output(Segment<OutputIdentifier>),
    /// Of the rangeproof MMR.
    Rangeproof(Segment<RangeProof>),
    /// Of the kernel MMR.
    Kernel(Segment<TxKernel>),
}

impl Arrived {
    pub(crate) fn payload_bytes(&self) -> usize {
        use crate::schedule::payload_bytes;
        match self {
            Self::Bitmap { segment, .. } => payload_bytes(segment),
            Self::Output(segment) => payload_bytes(segment),
            Self::Rangeproof(segment) => payload_bytes(segment),
            Self::Kernel(segment) => payload_bytes(segment),
        }
    }

    pub(crate) fn key(&self) -> Piece {
        match self {
            Self::Bitmap { segment, .. } => Piece::Bitmap(segment.id()),
            Self::Output(segment) => Piece::Output(segment.id()),
            Self::Rangeproof(segment) => Piece::RangeproofTail(segment.id()),
            Self::Kernel(segment) => Piece::KernelTail(segment.id()),
        }
    }
}

/// What became of a segment that arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Took {
    /// It passed the check and was taken, or waits for its turn.
    Taken,
    /// Nobody had asked this peer for it, or not for this header.
    Unasked,
    /// The same, and this peer has now sent too many of these in a row.
    Pushy,
    /// It does not pass the check against the header: not the state.
    Invalid,
    /// The collector could not read this piece. Request another copy.
    Retry,
    /// The archive could not be assembled after repeated attempts, or one
    /// piece came unreadable here too often.
    Fault,
    /// The archive did not assemble and is being collected afresh.
    Restarted,
    /// The local store needs to save a pending change. No fault of the peer.
    Storage,
}

/// Which segments of the output MMR to have asked for when the collector
/// waits for segment `next` of `segments`: that one and the ones after it,
/// `window` in all, less those that have arrived and wait for their turn.
/// The window keeps what waits in memory bounded.
fn ask_ahead(next: u64, segments: u64, window: u64, waiting: impl Fn(u64) -> bool) -> Vec<u64> {
    let end = next.saturating_add(window).min(segments);
    (next..end).filter(|idx| !waiting(*idx)).collect()
}

/// Only verified large output segments inform these waits. Bitmap replies
/// and the small tail proofs are not representative of multi-MB transfers.
#[derive(Default)]
struct OutputWait {
    replies: std::collections::VecDeque<Duration>,
}

impl OutputWait {
    fn record(&mut self, elapsed: Duration) {
        if self.replies.len() == 9 {
            self.replies.pop_front();
        }
        self.replies.push_back(elapsed);
    }

    fn limits(&self) -> (Duration, Duration) {
        let secs = Duration::from_secs;
        if self.replies.len() < 3 {
            return (secs(8), secs(30));
        }
        let median = crate::schedule::median_reply(&self.replies).unwrap_or(secs(10));
        let hedge = median.saturating_add(median.checked_div(2).unwrap_or_default()).clamp(secs(4), secs(12));
        let expiry = median.saturating_mul(3).clamp(secs(20), secs(60));
        (hedge, expiry)
    }
}

fn large(piece: Piece) -> bool {
    matches!(piece, Piece::Output(id) if id.height > SMALL_OUTPUT_HEIGHT)
}

/// The collection of the state at one archive header.
pub struct Fetch {
    pub(crate) local_archive: bool,
    dir: std::path::PathBuf,
    store: Option<Store>,
    state: Option<State>,
    pub(crate) snapshot: Option<std::sync::Arc<(State, fly_chain_state::archive::ArchiveTail)>>,
    header: BlockHeader,
    block: Hash,
    schedule: Schedule<Piece>,
    deferred_tail: bool,
    output_wait: OutputWait,
    hedged_head: Option<Piece>,
    ahead: BTreeMap<u64, (SocketAddr, Segment<OutputIdentifier>)>,
    output_peers: BTreeSet<SocketAddr>,
    opened: Opened,
    progress: (u64, u64),
    file_len: u64,
    last_gain: Instant,
    failed_write_at: Option<Instant>,
    fault: bool,
    unreadable: bool,
    #[cfg(test)]
    unreadable_once: Option<Piece>,
    /// Set when the state is complete: how many outputs are unspent in it.
    unspent: Option<u64>,
    /// How long the segments that came took here: checking those that
    /// came before their turn, and taking segments in (checked, read,
    /// written to the file).
    work: (Duration, Duration),
}

impl Fetch {

    pub(crate) fn accept_compact(&mut self, state: State, bytes: u64) -> bool {
        if !self.adopt_compact(&state.header, state.unspent.len(), bytes) {
            return false;
        }
        self.state = Some(state);
        true
    }

    /// A local worker already owns the decoded state in its inactive Follow.
    pub(crate) fn adopt_compact(&mut self, header: &BlockHeader, count: usize, bytes: u64) -> bool {
        if self.complete() || self.file_trouble() || self.fault() || &self.header != header || self.progress.1 != 0 {
            return false;
        }
        self.schedule.withdraw(|_| true);
        self.hedged_head = None;
        self.store = None;
        self.progress.1 = self.progress.0;
        self.unspent = Some(u64::try_from(count).unwrap_or(u64::MAX));
        self.file_len = self.file_len.saturating_add(bytes);
        self.last_gain = Instant::now();
        self.ahead.clear();
        true
    }

    /// Open the state file in `dir` for the state at `header`, which must
    /// come from the verified header chain; with `over`, start the file
    /// over whatever state it held. The output MMR is asked for in the
    /// largest segments nodes give.
    pub fn open(dir: &Path, header: BlockHeader, over: bool) -> Result<Fetch, StoreError> {
        Fetch::open_in(dir, header, over, LARGE_OUTPUT_HEIGHT)
    }

    /// The same, with the output MMR asked for in segments of the height
    /// `first` - unless the file already has the output MMR begun in
    /// segments of another height, which then stays.
    pub fn open_in(dir: &Path, header: BlockHeader, over: bool, first: u8) -> Result<Fetch, StoreError> {
        let (mut store, opened) = if over {
            (Store::begin(dir, header.clone())?, Opened { kept: 0, cut_bytes: 0 })
        } else {
            Store::open(dir, header.clone())?
        };
        store.set_output_height(first);
        let block = header.hash();
        let unreadable = unreadable_archive(dir, block).map_err(StoreError::Io)?;
        let fault = unreadable || store.assembly_failures().len() >= ARCHIVE_ATTEMPTS;
        let mut fetch = Fetch {
            local_archive: false,
            dir: dir.to_owned(),
            progress: store.progress(),
            file_len: store.file_len(),
            store: Some(store),
            state: None,
            snapshot: None,
            block,
            header,
            schedule: Schedule::counted(&crate::schedule::ARCHIVE),
            deferred_tail: false,
            output_wait: OutputWait::default(),
            hedged_head: None,
            ahead: BTreeMap::new(),
            output_peers: BTreeSet::new(),
            opened,
            last_gain: Instant::now(),
            failed_write_at: None,
            fault,
            unreadable,
            #[cfg(test)]
            unreadable_once: None,
            unspent: None,
            work: (Duration::ZERO, Duration::ZERO),
        };
        fetch.settle();
        Ok(fetch)
    }

    /// Note how far it has come; when nothing more is wanted, the state.
    fn settle(&mut self) {
        let Some(store) = &mut self.store else {
            return;
        };
        let (total, taken) = store.progress();
        let paused = self.failed_write_at.is_some();
        self.progress = (total, if paused { store.saved_segments() } else { taken });
        self.file_len = store.file_len();
        if !paused && store.wanted() == Wanted::Nothing {
            // No more archive work will drive expiry after completion.
            // Release the losing transfer's slot before following blocks.
            self.schedule.withdraw(|_| true);
            self.hedged_head = None;
            if let Some((state, tail)) = self.store.take().and_then(Store::finish_with_tail) {
                self.snapshot = Some(std::sync::Arc::new((state.clone(), tail)));
                self.state = Some(state);
            }
            self.unspent = self.state.as_ref().map(|state| u64::try_from(state.unspent.len()).unwrap_or(u64::MAX));
            self.ahead.clear();
        }
    }

    /// The archive header.
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.dir
    }

    /// The collected state, once it is complete.
    pub fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    /// Whether everything has been collected.
    pub fn complete(&self) -> bool {
        self.unspent.is_some()
    }

    /// How many outputs are unspent in the collected state.
    pub fn unspent(&self) -> Option<u64> {
        self.unspent
    }

    /// Hand the collected state over, to be carried forward by blocks. It
    /// is handed over once.
    pub fn take_state(&mut self) -> Option<State> {
        self.state.take()
    }

    /// What the file held when it was opened.
    pub fn opened(&self) -> Opened {
        self.opened
    }

    /// Segments in all, and segments taken.
    pub fn progress(&self) -> (u64, u64) {
        self.progress
    }

    /// Length of the file.
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    /// When a segment was last taken (or the file opened).
    pub fn last_gain(&self) -> Instant {
        self.last_gain
    }

    /// Whether a taken segment could not be written to the file.
    pub fn file_trouble(&self) -> bool {
        self.failed_write_at.is_some()
    }

    /// Retry a local write even while no peers are connected.
    pub(crate) fn retry_write(&mut self, now: Instant) {
        let Some(failed) = self.failed_write_at else {
            return;
        };
        if now.saturating_duration_since(failed) < STORAGE_RETRY {
            return;
        }
        if self.unreadable {
            self.failed_write_at = save_unreadable_archive(&self.dir, self.block).err().map(|_| now);
            return;
        }
        let Some(store) = self.store.as_mut() else {
            return;
        };
        if store.sync().is_err() {
            self.failed_write_at = Some(now);
            return;
        }
        self.failed_write_at = None;
        self.last_gain = now;
        self.fault |= store.assembly_failures().len() >= ARCHIVE_ATTEMPTS;
        self.schedule.restart_waits(now);
        let _ = self.take_waiting();
        self.settle();
    }

    /// Whether collection has stopped for this archive.
    pub fn fault(&self) -> bool {
        self.fault
    }

    pub(crate) fn assembly_retries(&self) -> usize {
        self.store.as_ref().map_or(0, |store| store.assembly_failures().len())
    }

    /// The pieces that are of use now, most urgent first.
    fn wanted(&self) -> Vec<Piece> {
        let Some(store) = &self.store else {
            return Vec::new();
        };
        match store.wanted() {
            Wanted::Bitmap(id) => vec![Piece::Bitmap(id)],
            Wanted::Output(next) => ask_ahead(next.idx, store.output_segments(), window(next.height), |idx| self.ahead.contains_key(&idx))
                .into_iter()
                .map(|idx| {
                    Piece::Output(SegmentIdentifier {
                        height: next.height,
                        idx,
                    })
                })
                .collect(),
            Wanted::RangeproofTail(id) => vec![Piece::RangeproofTail(id)],
            Wanted::KernelTail(_) if self.deferred_tail => Vec::new(),
            Wanted::KernelTail(id) => vec![Piece::KernelTail(id)],
            Wanted::Nothing => Vec::new(),
        }
    }

    pub(crate) fn outstanding(&self, addr: SocketAddr) -> usize {
        if self.fault { 0 } else { self.schedule.out_to(addr) }
    }

    /// Requests for pieces that are out now, to all peers.
    pub(crate) fn in_flight(&self) -> usize {
        self.schedule.out()
    }

    pub(crate) fn renew_deadlines(&mut self, now: Instant) {
        self.schedule.restart_waits(now);
    }

    pub(crate) fn take_recovery(&mut self) -> Option<&'static str> {
        self.schedule.take_recovery()
    }

    /// A bootstrap job for this exact archive is already asking for the
    /// kernel tail. Keep requesting every other piece as usual.
    pub(crate) fn defer_kernel_tail(&mut self, defer: bool) {
        if defer && !self.deferred_tail {
            self.schedule.withdraw(|piece| matches!(piece, Piece::KernelTail(_)));
        }
        self.deferred_tail = defer;
    }

    pub(crate) fn wanted_tail(&self) -> Option<SegmentIdentifier> {
        if self.fault || self.file_trouble() {
            return None;
        }
        match self.store.as_ref()?.wanted() {
            Wanted::KernelTail(id) => Some(id),
            _ => None,
        }
    }

    /// Feed the original, untrimmed proof through the same store and
    /// collector checks as a network response. No peer owns a cache read.
    pub(crate) fn offer_cached_tail(&mut self, archive: &BlockHeader, segment: Segment<TxKernel>) -> bool {
        let id = segment.id();
        if archive != &self.header || self.wanted_tail() != Some(id) {
            return false;
        }
        let Some(store) = self.store.as_mut() else { return false };
        let accepted = match store.add_kernel_tail(segment) {
            Ok(()) => {
                self.schedule.accepted(Piece::KernelTail(id));
                self.last_gain = Instant::now();
                true
            }
            Err(AddError::Io(_)) => {
                self.failed_write_at = Some(Instant::now());
                false
            }
            Err(AddError::Refused(_)) => false,
        };
        self.settle();
        accepted
    }

    /// The requests to send now to the given peers.
    pub fn plan(&mut self, now: Instant, peers: &[SocketAddr]) -> Vec<(SocketAddr, Piece)> {
        if self.fault || self.file_trouble() {
            return Vec::new();
        }
        let wanted = self.wanted();
        // Keep the original donor/recovery rules for failed assemblies,
        // individual retries, the bitmap and both tails.
        let pool = if matches!(wanted.first(), Some(Piece::Output(_)))
            && self.store.as_ref().is_some_and(|s| s.assembly_failures().is_empty())
            && !wanted.iter().any(|piece| self.schedule.retrying(*piece))
        {
            self.schedule.output_pool(now, peers)
        } else {
            None
        };
        // Race only the missing head. Later pieces can be buffered and
        // must not multiply traffic. Keep both requests valid until one
        // passes the archive check. The normal quota includes the backup.
        let mut plan = Vec::new();
        if let Some((head, rest)) = wanted.split_first() {
            if self.hedged_head != Some(*head) || !self.schedule.pending(*head) {
                self.hedged_head = None;
            }
            if self.hedged_head.is_none() && self.schedule.pending(*head) {
                // A bitmap, small output or tail can also block the archive.
                let after = if large(*head) {
                    self.output_wait.limits().0
                } else {
                    self.schedule.backup_after(*head)
                };
                // If verified pieces fill half the window behind a gap,
                // give proven donors an earlier chance to unblock storage.
                let early = pool.as_ref()
                    .filter(|_| matches!(head, Piece::Output(id) if (self.ahead.len() as u64) >= window(id.height) / 2))
                    .and_then(|p| self.schedule.hedge(now, *head, p.rescue.min(after), &p.primary));
                let alternatives: Vec<_> = peers.iter().copied().filter(|addr| {
                    self.store.as_ref().is_some_and(|s| !s.assembly_failures().iter()
                        .any(|attempt| attempt.contains(addr)))
                }).collect();
                if let Some(addr) = early.or_else(|| self.schedule.hedge(now, *head, after, &alternatives)) {
                    self.hedged_head = Some(*head);
                    plan.push((addr, *head));
                }
            }
            if self.schedule.awaiting_readable_copy(*head) {
                // Earlier whole-archive failures must not hide the alternate
                // source for this piece. Other requests keep their preference.
                plan.extend(self.schedule.plan(now, std::slice::from_ref(head), peers));
                plan.extend(self.plan_archive(now, rest, peers));
                return plan;
            }
        }
        if let Some(pool) = pool {
            plan.extend(pool.plan(&mut self.schedule, now, &wanted));
        } else {
            plan.extend(self.plan_archive(now, &wanted, peers));
        }
        plan
    }

    fn plan_archive(&mut self, now: Instant, wanted: &[Piece], peers: &[SocketAddr]) -> Vec<(SocketAddr, Piece)> {
        if let Some(store) = &self.store {
            let failed = store.assembly_failures();
            if !failed.is_empty() {
                let others: Vec<_> = peers.iter().copied()
                    .filter(|peer| !failed.iter().any(|attempt| attempt.contains(peer)))
                    .collect();
                if !others.is_empty() {
                    let preferred = self.schedule.plan(now, wanted, &others);
                    if !preferred.is_empty() || now.saturating_duration_since(self.last_gain) <= SEGMENT_TIMEOUT {
                        return preferred;
                    }
                }
            }
        }
        self.schedule.plan(now, wanted, peers)
    }

    /// How long the segments that came have taken this program, apart
    /// from waiting for them: checking those that came before their turn,
    /// and taking segments in. Only numbers of time.
    pub fn work(&self) -> (Duration, Duration) {
        self.work
    }

    /// The height of the segments the output MMR is collected in.
    pub fn output_height(&self) -> Option<u8> {
        self.store.as_ref().map(Store::output_height)
    }

    /// Collect the output MMR in the small segments, which every node
    /// gives. Only while none of the large ones has come: segments of two
    /// heights do not go together. The requests for the large ones are
    /// taken back, and no peer is held to have left them unanswered - a
    /// node is not bound to give them.
    fn small_segments(&mut self) -> bool {
        let Some(store) = &mut self.store else {
            return false;
        };
        if store.output_height() == SMALL_OUTPUT_HEIGHT || !self.ahead.is_empty() || !store.set_output_height(SMALL_OUTPUT_HEIGHT) {
            return false;
        }
        self.schedule.withdraw(|piece| matches!(piece, Piece::Output(_)));
        self.settle();
        true
    }

    /// Give up on requests that were not answered in time; the peers that
    /// have left too many unanswered. When a large segment of the output
    /// MMR was not answered in time and none has come from anybody yet,
    /// the small ones are asked for from here on.
    pub fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        if self.fault || self.file_trouble() {
            return Vec::new();
        }
        let Some(Wanted::Output(id)) = self.store.as_ref().map(Store::wanted) else {
            return self.schedule.expire(now);
        };
        if id.height == SMALL_OUTPUT_HEIGHT {
            return self.schedule.expire(now);
        }
        let (_, expiry) = self.output_wait.limits();
        if id.idx == 0 && self.schedule.all_expired(now, Piece::Output(id), expiry) {
            self.small_segments();
        }
        self.schedule.expire_after(now, expiry)
    }

    /// A peer is gone.
    pub fn forget(&mut self, addr: SocketAddr) {
        self.schedule.forget(addr);
    }

    fn apply(&mut self, from: SocketAddr, piece: Arrived) -> Took {
        let key = piece.key();
        let Some(store) = self.store.as_mut() else {
            return Took::Unasked;
        };
        #[cfg(test)]
        if self.unreadable_once == Some(key) {
            self.unreadable_once = None;
            return self.took(from, key, Err(AddError::Refused(Refused::Unreadable)));
        }
        let result = match piece {
            Arrived::Bitmap { output_root, segment } => store.add_bitmap(segment, output_root),
            Arrived::Output(segment) => store.add_output(segment),
            Arrived::Rangeproof(segment) => store.add_rangeproof_tail(segment),
            Arrived::Kernel(segment) => store.add_kernel_tail(segment),
        };
        self.took(from, key, result)
    }

    fn took(&mut self, from: SocketAddr, key: Piece, result: Result<(), AddError>) -> Took {
        if matches!(key, Piece::Output(_)) && matches!(&result, Ok(()) | Err(AddError::Io(_) | AddError::Refused(Refused::OutputAssembly))) {
            self.output_peers.insert(from);
        }
        match result {
            Ok(()) => {
                self.schedule.accepted(key);
                self.last_gain = Instant::now();
                Took::Taken
            }
            Err(AddError::Io(_)) => {
                self.failed_write_at = Some(Instant::now());
                Took::Storage
            }
            Err(AddError::Refused(Refused::Invalid)) => Took::Invalid,
            Err(AddError::Refused(Refused::NotWanted)) => Took::Unasked,
            Err(AddError::Refused(Refused::OutputAssembly)) => self.restart_assembly(),
            Err(AddError::Refused(Refused::Unreadable)) => {
                if self.schedule.retry_elsewhere(key, from, Instant::now()) {
                    Took::Retry
                } else {
                    // Readable for the node's check, unreadable here every
                    // time: stop and say so rather than ask forever.
                    self.fault = true;
                    self.unreadable = true;
                    self.schedule.withdraw(|_| true);
                    if save_unreadable_archive(&self.dir, self.block).is_err() {
                        self.failed_write_at = Some(Instant::now());
                    }
                    Took::Fault
                }
            }
        }
    }

    fn restart_assembly(&mut self) -> Took {
        let Some(store) = &mut self.store else {
            return Took::Fault;
        };
        self.ahead.clear();
        self.schedule.withdraw(|_| true);
        let peers = std::mem::take(&mut self.output_peers);
        if store.restart_assembly(peers).is_err() {
            self.failed_write_at = Some(Instant::now());
            return Took::Storage;
        }
        self.fault = store.assembly_failures().len() >= ARCHIVE_ATTEMPTS;
        self.last_gain = Instant::now();
        if self.fault { Took::Fault } else { Took::Restarted }
    }

    /// Whether `from` was asked for just this segment of the state at
    /// `block` and the answer is still wanted. Nothing changes by asking.
    pub(crate) fn awaits(&self, from: SocketAddr, block: Hash, piece: &Arrived) -> bool {
        if self.fault || block != self.block || self.store.is_none() {
            return false;
        }
        self.schedule.asked(from, piece.key())
    }

    /// A segment from `from` for the state at `block`.
    pub fn arrived(&mut self, from: SocketAddr, block: Hash, piece: Arrived) -> Took {
        // A replacement Fetch owns a fresh schedule. Responses to a previous
        // archive must neither spend its quota nor count against the peer.
        if self.fault || block != self.block || self.store.is_none() {
            return Took::Unasked;
        }
        let key = piece.key();
        if self.schedule.consume_duplicate(from, key) {
            return Took::Unasked;
        }
        match self.arrived_inner(from, piece) {
            Took::Unasked if self.file_trouble() => Took::Storage,
            Took::Unasked if self.schedule.stray(from) => Took::Pushy,
            took => took,
        }
    }

    fn arrived_inner(&mut self, from: SocketAddr, piece: Arrived) -> Took {
        let key = piece.key();
        let Some(sent) = self.schedule.take_reply(from, key) else {
            return Took::Unasked;
        };
        if self.file_trouble() {
            // Acknowledge already requested pieces without advancing the
            // collector past the pending change.
            return Took::Storage;
        }
        let Some(store) = &self.store else {
            return Took::Unasked;
        };
        let began = Instant::now();
        let bytes = piece.payload_bytes();
        let mut early = false;
        let mut took = match piece {
            Arrived::Output(segment) if matches!(store.wanted(), Wanted::Output(next) if segment.id().idx > next.idx) => {
                early = true;
                if store.verifies_output(&segment) {
                    self.ahead.insert(segment.id().idx, (from, segment));
                    Took::Taken
                } else {
                    Took::Invalid
                }
            }
            piece => self.apply(from, piece),
        };
        // Do not attribute a later buffered piece's result to this peer.
        let now = Instant::now();
        if took == Took::Taken {
            self.schedule.verified(from, key, sent, bytes, now);
            if large(key) {
                self.output_wait.record(now.saturating_duration_since(sent));
            }
            if !early && matches!(key, Piece::Output(_)) {
                took = self.take_waiting().unwrap_or(took);
            }
        } else if took == Took::Invalid {
            self.schedule.invalid(from, key, now);
        }
        let spent = began.elapsed();
        if early {
            self.work.0 = self.work.0.saturating_add(spent);
        } else {
            self.work.1 = self.work.1.saturating_add(spent);
        }
        self.settle();
        took
    }

    /// Hand over the segments that were waiting for the one just taken.
    fn take_waiting(&mut self) -> Option<Took> {
        loop {
            let store = self.store.as_ref()?;
            let Wanted::Output(next) = store.wanted() else {
                return None;
            };
            let (from, segment) = self.ahead.remove(&next.idx)?;
            let took = self.apply(from, Arrived::Output(segment));
            if took != Took::Taken {
                // Stop at the pending change or request the piece again.
                return matches!(took, Took::Retry | Took::Fault | Took::Restarted | Took::Storage).then_some(took);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// Outputs are asked for a window ahead of the segment whose turn it
    /// is, never further: what arrives early waits in memory.
    #[test]
    fn outputs_are_asked_for_a_window_ahead() {
        let none = |_| false;
        assert_eq!(ask_ahead(0, 1000, WINDOW, none), (0..WINDOW).collect::<Vec<u64>>());
        assert_eq!(ask_ahead(500, 1000, WINDOW, none), (500..500 + WINDOW).collect::<Vec<u64>>());
        assert_eq!(ask_ahead(990, 1000, WINDOW, none), (990..1000).collect::<Vec<u64>>(), "not past the last");
        assert_eq!(ask_ahead(1000, 1000, WINDOW, none), Vec::<u64>::new());
        // the large segments: fewer at a time
        assert_eq!(window(11), WINDOW);
        assert_eq!(window(15), WINDOW_LARGE);
        assert_eq!(ask_ahead(280, 287, window(15), none), (280..287).collect::<Vec<u64>>());
        assert_eq!(ask_ahead(3, 287, window(15), none), (3..3 + WINDOW_LARGE).collect::<Vec<u64>>());
        // what has arrived is not asked for again, and does not widen the window
        let waiting = |idx: u64| idx % 2 == 1;
        let asked = ask_ahead(10, 1000, WINDOW, waiting);
        assert_eq!(asked, (10..10 + WINDOW).filter(|idx| idx % 2 == 0).collect::<Vec<u64>>());
    }
}

#[cfg(test)]
mod assembly_tests {
    use super::*;
    use fly_chain_state::{store::FILE_NAME, testkit::Source};
    use std::io;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn next(
        source: &Source, fetch: &mut Fetch, clock: &mut Instant, peers: &[SocketAddr],
    ) -> TestResult<(SocketAddr, Piece, Took)> {
        *clock = clock.checked_add(crate::schedule::ASK_GAP)
            .ok_or_else(|| io::Error::other("test clock overflow"))?;
        let plan = fetch.plan(*clock, peers);
        let [(from, piece)] = plan.as_slice() else {
            return Err(io::Error::other(format!("unexpected plan: {plan:?}")).into());
        };
        let segmenter = source.chain.segmenter()?;
        let response = match *piece {
            Piece::Bitmap(id) => {
                let (segment, output_root) = segmenter.bitmap_segment(id)?;
                Arrived::Bitmap { output_root, segment }
            }
            Piece::Output(id) => Arrived::Output(segmenter.output_segment(id)?.0),
            Piece::RangeproofTail(id) => Arrived::Rangeproof(segmenter.rangeproof_segment(id)?),
            Piece::KernelTail(id) => Arrived::Kernel(segmenter.kernel_segment(id)?),
        };
        let outcome = fetch.arrived(*from, fetch.header().hash(), response);
        Ok((*from, *piece, outcome))
    }

    fn inject(fetch: &mut Fetch, times: u8) -> TestResult {
        fetch.store.as_mut().ok_or_else(|| io::Error::other("store unavailable"))?
            .fail_output_assembly(times);
        Ok(())
    }

    fn source_peer(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    fn opened(dir: &Path, header: BlockHeader) -> TestResult<Fetch> {
        Fetch::open_in(dir, header, false, SMALL_OUTPUT_HEIGHT)
            .map_err(|error| io::Error::other(format!("{error:?}")).into())
    }

    #[test]
    fn m5_cache_tail_is_checked_by_the_store_and_survives_restart() -> TestResult {
        let source = Source::thin(40);
        let header = source.archive();
        let dir = tempfile::tempdir()?;
        let mut fetch = opened(dir.path(), header.clone())?;
        fetch.defer_kernel_tail(true);
        let mut now = Instant::now();
        let peer = source_peer(3414);
        while fetch.wanted_tail().is_none() {
            assert_eq!(next(&source, &mut fetch, &mut now, &[peer])?.2, Took::Taken);
        }
        assert!(fetch.plan(now + crate::schedule::ASK_GAP, &[peer]).is_empty());
        let id = fetch.wanted_tail().ok_or("no kernel tail")?;
        let segmenter = source.chain.segmenter()?;
        let segment = segmenter.kernel_segment(id)?;
        let mut other = header.clone();
        other.height = other.height.saturating_add(1);
        assert!(!fetch.offer_cached_tail(&other, segment.clone()));
        let mut wrong = id;
        wrong.height = wrong.height.saturating_sub(1);
        assert!(!fetch.offer_cached_tail(&header, segmenter.kernel_segment(wrong)?));
        assert!(fetch.offer_cached_tail(&header, segment));
        assert!(fetch.complete());
        drop(fetch);
        assert!(opened(dir.path(), header)?.complete());
        Ok(())
    }

    #[test]
    fn large_output_timing_tracks_recent_replies_with_hard_bounds() {
        let mut timer = OutputWait::default();
        let s = Duration::from_secs;
        assert_eq!(timer.limits(), (s(8), s(30)));
        for n in [1, 2, 120] { timer.record(s(n)); }
        assert_eq!(timer.limits(), (s(4), s(20)));
        for _ in 0..9 { timer.record(s(15)); }
        assert_eq!(timer.limits(), (s(12), s(45)));
        for _ in 0..9 { timer.record(s(100)); }
        assert_eq!(timer.limits(), (s(12), s(60)));
        assert_eq!(timer.replies.len(), 9);
    }

    #[test]
    fn large_output_hedge_keeps_the_other_answer_valid_and_commits_only_once() -> TestResult {
        let source = Source::thin(40);
        let header = source.archive();
        let block = header.hash();
        let (a, b, c) = (source_peer(3414), source_peer(3415), source_peer(3416));
        for (winner, loser, expire_first) in [(b, a, false), (a, b, false), (b, a, true)] {
            let dir = tempfile::tempdir()?;
            let mut f = Fetch::open(dir.path(), header.clone(), false)
                .map_err(|error| io::Error::other(format!("{error:?}")))?;
            let mut now = Instant::now();
            let (_, bitmap, took) = next(&source, &mut f, &mut now, &[a])?;
            assert!(matches!(bitmap, Piece::Bitmap(_)));
            assert_eq!(took, Took::Taken);
            let at = |n| now.checked_add(Duration::from_secs(n)).ok_or_else(|| io::Error::other("clock"));
            let plan = f.plan(at(1)?, &[a]);
            let [(_, Piece::Output(id))] = plan.as_slice() else { return Err("no head".into()) };
            let piece = Piece::Output(*id);
            assert_eq!(id.height, LARGE_OUTPUT_HEIGHT);
            assert!(f.plan(at(8)?, &[b]).is_empty());
            assert!(f.plan(at(9)?, &[a]).is_empty());
            assert_eq!(f.plan(at(9)?, &[b]), [(b, piece)]);
            assert!(f.plan(at(15)?, &[c]).is_empty());
            if expire_first {
                for n in 1..=32 { assert!(f.expire(at(n)?).is_empty()); }
                assert_eq!((f.outstanding(a), f.outstanding(b)), (0, 1));
                assert_eq!(f.output_height(), Some(LARGE_OUTPUT_HEIGHT));
                assert!(f.plan(at(32)?, &[c]).is_empty());
            }
            let segmenter = source.chain.segmenter()?;
            let reply = || segmenter.output_segment(*id).map(|(segment, _)| Arrived::Output(segment));
            assert_eq!(f.arrived(winner, block, reply()?), Took::Taken);
            let saved = (f.file_len(), f.progress());
            assert_eq!(saved.1.1, 2);
            assert_eq!(f.arrived(loser, block, reply()?), Took::Unasked);
            assert_eq!(f.in_flight(), 0);
            assert_eq!(f.output_wait.replies.len(), 1);
            assert_eq!((f.file_len(), f.progress()), saved);
            drop(f);
            let reopened = Fetch::open(dir.path(), header.clone(), false)
                .map_err(|error| io::Error::other(format!("{error:?}")))?;
            assert_eq!((reopened.file_len(), reopened.progress()), saved);
        }
        Ok(())
    }

    #[test]
    fn small_output_rescue_preserves_progress_and_only_verified_answers_win() -> TestResult {
        let source = Source::thin(40);
        let header = source.archive();
        let (a, b, c) = (source_peer(3414), source_peer(3415), source_peer(3416));
        for corrupt in [false, true] {
            let dir = tempfile::tempdir()?;
            let mut fetch = opened(dir.path(), header.clone())?;
            let mut now = Instant::now();
            assert_eq!(next(&source, &mut fetch, &mut now, &[a])?.2, Took::Taken);
            let start = now.checked_add(crate::schedule::ASK_GAP).ok_or("clock")?;
            let plan = fetch.plan(start, &[a, b]);
            let [(_, Piece::Output(id))] = plan.as_slice() else { return Err("missing output".into()) };
            let part = Piece::Output(*id);
            assert_eq!(id.height, SMALL_OUTPUT_HEIGHT);
            let due = start.checked_add(fetch.schedule.backup_after(part)).ok_or("clock")?;
            assert!(fetch.plan(due.checked_sub(Duration::from_millis(1)).ok_or("clock")?, &[b]).is_empty());
            assert_eq!(fetch.plan(due, &[a, b, c]), [(b, part)]);
            assert!(fetch.plan(due, &[c]).is_empty());
            let good = source.chain.segmenter()?.output_segment(*id)?.0;
            let old = Hash::from_vec(&[1; 32]);
            for _ in 0..=crate::schedule::MAX_STRAY {
                assert_eq!(fetch.arrived(b, old, Arrived::Output(good.clone())), Took::Unasked);
            }
            assert_eq!(fetch.in_flight(), 2);
            if corrupt {
                let (id, positions, hashes, indices, mut leaves, proof) = good.clone().parts();
                // Spent leaves can be pruned, so alter an output that is
                // actually committed by the live bitmap at this archive.
                let unspent = source.unspent_at(header.height);
                let live = leaves.iter_mut().find(|leaf| unspent.contains_key(leaf.commit.0.as_slice()))
                    .ok_or("no live output")?;
                *live.commit.0.get_mut(9).ok_or("commitment")? ^= 1;
                let bad = Segment::from_parts(id, positions, hashes, indices, leaves, proof);
                assert_eq!(fetch.arrived(a, header.hash(), Arrived::Output(bad)), Took::Invalid);
                assert_eq!((fetch.progress().1, fetch.in_flight()), (1, 1));
            }
            assert_eq!(fetch.arrived(b, header.hash(), Arrived::Output(good.clone())), Took::Taken);
            assert_eq!(fetch.take_recovery(), Some(if corrupt { "invalid" } else { "stalled" }));
            let saved = (fetch.progress(), fetch.file_len());
            assert_eq!(saved.0.1, 2);
            if !corrupt {
                assert_eq!(fetch.arrived(a, header.hash(), Arrived::Output(good)), Took::Unasked);
            }
            assert_eq!((fetch.progress(), fetch.file_len()), saved);
            assert_eq!(fetch.in_flight(), 0);
            drop(fetch);
            let mut resumed = opened(dir.path(), header.clone())?;
            assert_eq!(resumed.opened().kept, 2);
            now = due;
            for _ in 0..2 {
                assert_eq!(next(&source, &mut resumed, &mut now, &[b])?.2, Took::Taken);
            }
            let live = fly_chain_state::advance::Live::new(resumed.take_state().ok_or("state")?).ok_or("live")?;
            assert_eq!(live.roots(), (header.output_root, header.range_proof_root, header.kernel_root));
        }
        Ok(())
    }

    #[test]
    fn large_output_falls_back_only_after_both_sources_time_out() -> TestResult {
        let source = Source::thin(40);
        let dir = tempfile::tempdir()?;
        let mut fetch = Fetch::open(dir.path(), source.archive(), false)
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        let (a, b) = (source_peer(3414), source_peer(3415));
        let mut now = Instant::now();
        assert_eq!(next(&source, &mut fetch, &mut now, &[a])?.2, Took::Taken);
        for n in 1..=40 {
            let at = now.checked_add(Duration::from_secs(n)).ok_or_else(|| io::Error::other("clock"))?;
            assert!(fetch.expire(at).is_empty());
            if n == 1 || n == 9 {
                assert_eq!(fetch.plan(at, &[if n == 1 { a } else { b }]).len(), 1);
            }
            let expected = if n < 40 { LARGE_OUTPUT_HEIGHT } else { SMALL_OUTPUT_HEIGHT };
            assert_eq!(fetch.output_height(), Some(expected));
        }
        assert_eq!(fetch.in_flight(), 0);
        Ok(())
    }

    #[test]
    fn unreadable_archive_stays_stopped_after_reopen() -> TestResult {
        let dir = tempfile::tempdir()?;
        let source = Source::thin(5);
        let header = source.archive();
        let mut fetch = opened(dir.path(), header.clone())?;
        let piece = Piece::Output(SegmentIdentifier { height: SMALL_OUTPUT_HEIGHT, idx: 0 });
        for port in [3414, 3415] {
            assert_eq!(fetch.took(source_peer(port), piece, Err(AddError::Refused(Refused::Unreadable))), Took::Retry);
        }
        assert_eq!(fetch.took(source_peer(3416), piece, Err(AddError::Refused(Refused::Unreadable))), Took::Fault);
        assert!(!fetch.file_trouble());
        drop(fetch);
        let mut reopened = opened(dir.path(), header)?;
        assert!(reopened.fault());
        assert!(reopened.plan(Instant::now(), &[source_peer(3414)]).is_empty());
        assert!(!unreadable_archive(dir.path(), Hash::from_vec(&[10; 32]))?);
        Ok(())
    }

    #[test]
    fn unreadable_cached_output_and_rangeproof_retry_without_restarting() -> TestResult {
        use fly_chain_state::advance::{Check, Live, Maturity};
        use grin_util::ToHex;

        let dir = tempfile::tempdir()?;
        let mut source = Source::mine(236);
        let archive = source.archive();
        let block = archive.hash();
        let (a, b) = (source_peer(3414), source_peer(3415));
        let mut fetch = opened(dir.path(), archive.clone())?;
        let mut now = Instant::now();
        let started = now;
        eprintln!("archive height={} hash={} source_a={a} source_b={b}", archive.height, block.to_hex());
        let (_, bitmap, took) = next(&source, &mut fetch, &mut now, &[a])?;
        assert!(matches!(bitmap, Piece::Bitmap(_)));
        assert_eq!(took, Took::Taken);

        now = now.checked_add(crate::schedule::ASK_GAP).ok_or_else(|| io::Error::other("test clock overflow"))?;
        let plan = fetch.plan(now, &[a, b]);
        let [(first, Piece::Output(id0)), (second, Piece::Output(id1))] = plan.as_slice() else {
            return Err(io::Error::other(format!("unexpected output plan: {plan:?}")).into());
        };
        assert_eq!((*first, id0.idx, *second, id1.idx), (a, 0, b, 1));
        let output = |id| -> TestResult<Arrived> {
            Ok(Arrived::Output(source.chain.segmenter()?.output_segment(id)?.0))
        };
        assert_eq!(fetch.arrived(b, block, output(*id1)?), Took::Taken);
        fetch.unreadable_once = Some(Piece::Output(*id1));
        assert_eq!(fetch.arrived(a, block, output(*id0)?), Took::Retry);
        assert_eq!(fetch.progress().1, 2, "bitmap and output 0 were committed");
        assert!(!fetch.fault());
        eprintln!("output {} refused from {b}: kept={} bytes={} restarts={} t_ms={}",
                  id1.idx, fetch.progress().1, fetch.file_len(), fetch.assembly_retries(), started.elapsed().as_millis());
        // Try b first. The failed buffered segment came from b, even though
        // a's reply was the one that caused it to be applied.
        assert_eq!(next(&source, &mut fetch, &mut now, &[b, a])?, (a, Piece::Output(*id1), Took::Taken));
        eprintln!("output {} accepted from {a}: kept={} t_ms={}", id1.idx, fetch.progress().1, started.elapsed().as_millis());

        let Some(Piece::RangeproofTail(tail)) = fetch.wanted().first().copied() else {
            return Err(io::Error::other("missing rangeproof request").into());
        };
        let piece = Piece::RangeproofTail(tail);
        fetch.unreadable_once = Some(piece);
        let saved = (fetch.progress(), fetch.file_len());
        assert_eq!(next(&source, &mut fetch, &mut now, &[a])?, (a, piece, Took::Retry));
        assert_eq!((fetch.progress(), fetch.file_len()), saved);
        assert_eq!(fetch.assembly_retries(), 0);
        eprintln!("rangeproof {} refused from {a}: kept={} bytes_before={} bytes_after={} restarts={} t_ms={}",
                  tail.idx, fetch.progress().1, saved.1, fetch.file_len(), fetch.assembly_retries(), started.elapsed().as_millis());
        assert_eq!(next(&source, &mut fetch, &mut now, &[a, b])?, (b, piece, Took::Taken));
        eprintln!("rangeproof {} accepted from {b}: kept={} t_ms={}", tail.idx, fetch.progress().1, started.elapsed().as_millis());
        assert_eq!(next(&source, &mut fetch, &mut now, &[a])?.2, Took::Taken);
        let expected = source.collect();
        let checked = fetch.take_state().ok_or_else(|| io::Error::other("archive incomplete"))?;
        assert_eq!(checked.bitmap.root(), expected.bitmap.root());
        assert_eq!((&checked.unspent, &checked.outputs, &checked.rangeproofs, &checked.kernels),
                   (&expected.unspent, &expected.outputs, &expected.rangeproofs, &expected.kernels));
        let total = fetch.progress().0;
        drop(fetch);
        let reopened = opened(dir.path(), archive)?;
        assert_eq!(reopened.opened().kept, total);
        assert!(reopened.complete());
        eprintln!("archive verified and reopened: kept={}/{} t_ms={}", reopened.opened().kept, total, started.elapsed().as_millis());

        let mut live = Live::new(checked).ok_or_else(|| io::Error::other("cannot follow archive"))?;
        let catch_up = |live: &mut Live, source: &Source| -> TestResult {
            let first = usize::try_from(live.header().height.saturating_add(1))?;
            for block in source.blocks.iter().skip(first) {
                let maturity = Maturity::at(block.header.height, |h| Some(source.blocks.get(usize::try_from(h).ok()?)?.header.clone()));
                live.apply(block, &block.header, Check::Arrived, maturity).map_err(|e| io::Error::other(format!("{e:?}")))?;
            }
            let reference = source.chain.head()?.last_block_h;
            assert_eq!(live.header().hash(), reference);
            eprintln!("block height={} wallet={} reference={} t_ms={}",
                      live.header().height, live.header().hash().to_hex(), reference.to_hex(), started.elapsed().as_millis());
            Ok(())
        };
        catch_up(&mut live, &source)?;
        assert_eq!(live.header().height, 236);
        source.grow(1);
        catch_up(&mut live, &source)?;
        assert_eq!(live.header().height, 237);
        Ok(())
    }

    #[test]
    fn output_assembly_restarts_from_a_clean_file_and_prefers_another_peer() -> TestResult {
        // Two output segments: the first is in the file before the final
        // aggregate check is made. All inputs came from the real segmenter.
        let dir = tempfile::tempdir()?;
        let source = Source::mine(236);
        let archive = source.archive();
        let a = source_peer(3414);
        let b = source_peer(3415);
        let mut now = Instant::now();
        let mut fetch = opened(dir.path(), archive.clone())?;
        let file = dir.path().join(FILE_NAME);
        let blank_len = std::fs::metadata(&file)?.len();
        inject(&mut fetch, 1)?;
        let (_, piece, outcome) = next(&source, &mut fetch, &mut now, &[a])?;
        assert!(matches!(piece, Piece::Bitmap(_)));
        assert_eq!(outcome, Took::Taken);
        let (_, piece, outcome) = next(&source, &mut fetch, &mut now, &[a])?;
        assert!(matches!(piece, Piece::Output(id) if id.idx == 0));
        assert_eq!(outcome, Took::Taken);
        assert!(std::fs::metadata(&file)?.len() > blank_len);
        let (_, piece, outcome) = next(&source, &mut fetch, &mut now, &[a])?;
        assert!(matches!(piece, Piece::Output(id) if id.idx == 1));
        assert_eq!(outcome, Took::Restarted);
        assert_eq!(fetch.assembly_retries(), 1);
        assert_eq!(fetch.progress().1, 0);
        assert_eq!(std::fs::metadata(file)?.len(), blank_len);

        let Piece::Output(id) = piece else {
            return Err(io::Error::other("no late output segment").into());
        };
        let late = source.chain.segmenter()?.output_segment(id)?.0;
        assert_eq!(fetch.arrived(a, archive.hash(), Arrived::Output(late)), Took::Unasked);
        assert_eq!(fetch.progress().1, 0);

        let wanted = fetch.plan(now.checked_add(crate::schedule::ASK_GAP)
            .ok_or_else(|| io::Error::other("test clock overflow"))?, &[a, b]);
        assert!(matches!(wanted.as_slice(), [(peer, Piece::Bitmap(_))] if *peer == b));
        drop(fetch);

        let mut fetch = opened(dir.path(), archive)?;
        assert_eq!(fetch.assembly_retries(), 1);
        assert_eq!(fetch.opened().kept, 0);
        assert_eq!(fetch.progress().1, 0);
        for _ in 0..fetch.progress().0 {
            let (from, _, outcome) = next(&source, &mut fetch, &mut now, &[a, b])?;
            assert_eq!((from, outcome), (b, Took::Taken));
        }
        let checked = fetch.take_state().ok_or_else(|| io::Error::other("state not assembled"))?;
        let expected = source.collect();
        assert_eq!(checked.unspent, expected.unspent);
        assert_eq!(checked.outputs, expected.outputs);
        assert_eq!(checked.bitmap.root(), expected.bitmap.root());
        assert_eq!(checked.rangeproofs, expected.rangeproofs);
        assert_eq!(checked.kernels, expected.kernels);
        Ok(())
    }

    #[test]
    fn unreadable_piece_can_use_a_peer_from_an_earlier_archive_attempt() -> TestResult {
        let dir = tempfile::tempdir()?;
        let source = Source::thin(40);
        let mut fetch = opened(dir.path(), source.archive())?;
        let (a, b) = (source_peer(3414), source_peer(3415));
        let mut now = Instant::now();
        inject(&mut fetch, 1)?;
        assert_eq!(next(&source, &mut fetch, &mut now, &[a])?.2, Took::Taken);
        assert_eq!(next(&source, &mut fetch, &mut now, &[a])?.2, Took::Restarted);
        let (from, _, took) = next(&source, &mut fetch, &mut now, &[a, b])?;
        assert_eq!((from, took), (b, Took::Taken));
        let piece = fetch.wanted().first().copied().ok_or_else(|| io::Error::other("missing output request"))?;
        fetch.unreadable_once = Some(piece);
        assert_eq!(next(&source, &mut fetch, &mut now, &[a, b])?, (b, piece, Took::Retry));
        assert_eq!(next(&source, &mut fetch, &mut now, &[a, b])?, (a, piece, Took::Taken));
        assert_eq!(fetch.assembly_retries(), 1);
        Ok(())
    }

    #[test]
    fn the_third_output_assembly_mismatch_stays_stopped_after_reopen() -> TestResult {
        let dir = tempfile::tempdir()?;
        let source = Source::thin(40);
        let archive = source.archive();
        let a = source_peer(3414);
        let b = source_peer(3415);
        let c = source_peer(3416);
        let mut fetch = opened(dir.path(), archive.clone())?;
        inject(&mut fetch, 3)?;
        let mut now = Instant::now();
        for (peer, expected) in [(a, Took::Restarted), (b, Took::Restarted), (c, Took::Fault)] {
            let (from, piece, outcome) = next(&source, &mut fetch, &mut now, &[a,b,c])?;
            assert_eq!((from, outcome), (peer, Took::Taken));
            assert!(matches!(piece, Piece::Bitmap(_)));
            let (from, piece, outcome) = next(&source, &mut fetch, &mut now, &[a,b,c])?;
            assert_eq!((from, outcome), (peer, expected));
            assert!(matches!(piece, Piece::Output(_)));
        }
        assert!(fetch.fault());
        assert_eq!(fetch.assembly_retries(), ARCHIVE_ATTEMPTS);
        assert!(fetch.plan(now, &[a,b,c]).is_empty());
        drop(fetch);
        let mut fetch = opened(dir.path(), archive)?;
        assert_eq!(fetch.opened().kept, 0);
        assert!(fetch.fault());
        assert!(fetch.plan(now, &[a,b,c]).is_empty());
        let history = fetch.store.as_ref().ok_or_else(|| io::Error::other("store unavailable"))?;
        assert_eq!(history.assembly_failures(), &[BTreeSet::from([a]), BTreeSet::from([b]), BTreeSet::from([c])]);
        Ok(())
    }
}
