//! Targeted kernel history and the independent bootstrap from M5 to the archive.
//! Every returned leaf comes from an unpruned segment proved at a checked archive.
pub(super) mod gap;
#[cfg(test)]
pub(in crate::node) use gap::{verified_public_archive, verified_public_sums};
use super::{archive_height, native_history, Node};
use crate::{old::ASKED_WITHIN, schedule::Schedule};
use fly_chain_headers::{chain::HeaderChain, hash_bytes};
use fly_paycore_chain_port::{
    kernel::{
        Action, Answer, Coverage, Cursor, Leaf, Query, AUTOMATIC_BYTES, LEAVES_PER_SEGMENT,
        SEGMENT_BYTES,
    },
    Tip, Unknown,
};
use gap::Gap;
use grin_chain::pibd_params::KERNEL_SEGMENT_HEIGHT;
use grin_core::{
    core::{hash::Hash, pmmr, BlockHeader, Segment, SegmentIdentifier, TxKernel},
    ser::{self, ProtocolVersion},
};
use grin_util::ToHex;
use std::{
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Instant,
};

const AHEAD: u64 = 4;

fn id(index: u64) -> SegmentIdentifier {
    SegmentIdentifier {
        height: KERNEL_SEGMENT_HEIGHT,
        idx: index,
    }
}

fn tip(header: &BlockHeader) -> Tip {
    Tip {
        height: header.height,
        hash: hash_bytes(header),
    }
}

struct Interval {
    first: u64,
    last: u64,
    // First PMMR position we actually search, inclusive.
    lower: u64,
    before: u64,
    coverage: Coverage,
}

impl Interval {
    fn new(made_end: Option<u64>, start_end: u64, before: u64) -> Option<Self> {
        let lower = made_end.unwrap_or(start_end);
        let upper_leaves = pmmr::n_leaves(before);
        if upper_leaves == 0 || lower > before || made_end == Some(before) {
            return None;
        }
        let segment = |leaf| leaf >> KERNEL_SEGMENT_HEIGHT;
        let lower_leaves = pmmr::n_leaves(lower);
        let first_leaf = if made_end.is_some() {
            lower_leaves
        } else {
            lower_leaves.saturating_sub(1)
        };
        let first = segment(first_leaf);
        Some(Self {
            first,
            last: segment(upper_leaves.checked_sub(1)?),
            // Without a signing header we can search all of the segment
            // overlapping the oldest retained header, including older leaves.
            lower: made_end.unwrap_or_else(|| {
                pmmr::insertion_to_pmmr_index(first << KERNEL_SEGMENT_HEIGHT)
            }),
            before,
            coverage: if made_end.is_some() || first == 0 {
                Coverage::Complete
            } else {
                Coverage::MissingPrefix
            },
        })
    }

    fn valid_index(&self, index: u64) -> bool {
        (self.first..=self.last).contains(&index)
    }

    fn includes(&self, pos: u64) -> bool {
        (self.lower..self.before).contains(&pos)
    }

    fn estimate(&self) -> u64 {
        self.last
            .saturating_sub(self.first)
            .saturating_add(1)
            .saturating_mul(SEGMENT_BYTES)
    }
}

// Unlike output segments, kernel segments are append-only and have no
// pruned pieces. Requiring all leaves avoids interpreting an empty proved
// subtree as absence of a payment's kernel.
pub(super) fn valid_segment(segment: &Segment<TxKernel>, header: &BlockHeader) -> bool {
    let identifier = segment.id();
    if identifier.height != KERNEL_SEGMENT_HEIGHT
        || segment.hash_iter().next().is_some()
        || header.kernel_mmr_size > fly_chain_state::mmr::MAX_SIZE
        || pmmr::peak_map_height(header.kernel_mmr_size).1 != 0
    {
        return false;
    }
    let capacity = u64::try_from(LEAVES_PER_SEGMENT).unwrap_or(2_048);
    let Some(start) = identifier.idx.checked_mul(capacity) else {
        return false;
    };
    let remaining = pmmr::n_leaves(header.kernel_mmr_size)
        .saturating_sub(start)
        .min(capacity);
    if remaining == 0 || u64::try_from(segment.leaf_iter().count()).ok() != Some(remaining) {
        return false;
    }
    if !segment
        .leaf_iter()
        .map(|(pos, _)| pos)
        .eq((start..start.saturating_add(remaining)).map(pmmr::insertion_to_pmmr_index))
    {
        return false;
    }
    // Grin's verifier consumes enough hashes to reconstruct the root, but
    // it does not reject extra proof hashes. An unpruned segment needs
    // exactly its siblings, one bag of right peaks, and all left peaks.
    let size = header.kernel_mmr_size;
    let (first, last) = segment.segment_pos_range(size);
    let family = pmmr::family_branch(last, size);
    let peak = family.last().map_or(last, |(parent, _)| *parent);
    let peaks = pmmr::peaks(size);
    let right = usize::from(peaks.iter().any(|pos| *pos > peak));
    let left = peaks.iter().filter(|pos| **pos < first).count();
    family.len().checked_add(right).and_then(|n| n.checked_add(left)) == Some(segment.proof().size())
        && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            segment.validate(size, None, header.kernel_root).is_ok()
        }))
        .unwrap_or(false)
}

fn position_height(chain: &HeaderChain, archive: &BlockHeader, pos: u64) -> Option<(u64, bool)> {
    let start = chain.header_at(chain.start().height()).ok()??;
    if pos < start.kernel_mmr_size {
        // Only the start block's last kernel can be identified exactly from
        // its PMMR extent without a preceding checked header. Conservatively
        // give the archive bound for all of these positions.
        return Some((archive.height, false));
    }
    let mut left = start.height.checked_add(1)?;
    let mut right = archive.height;
    while left < right {
        let middle = left.checked_add(right.checked_sub(left)? / 2)?;
        if pos < chain.header_at(middle).ok()??.kernel_mmr_size {
            right = middle;
        } else {
            left = middle.checked_add(1)?;
        }
    }
    let header = chain.header_at(left).ok()??;
    (pos < header.kernel_mmr_size && left <= archive.height).then_some((left, true))
}

struct Wanted {
    archive: BlockHeader,
    indices: Vec<u64>,
    at: Instant,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct GapStatus {
    pub(super) height: u64,
    pub(super) kernels: u64,
    pub(super) ready: bool,
    pub(super) blocked: bool,
    pub(super) reason: &'static str,
}

/// The parts of the kernel history of one archive lie in `<height>-<hash>`.
fn archive_folder(name: &str) -> Option<u64> {
    let (height, hash) = name.split_once('-')?;
    (hash.len() == 64 && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))).then(|| height.parse().ok()).flatten()
}

/// Remove what nobody can read any more: the parts of archives below `from`,
/// and, with `pair`, the folders of earlier comparison points. Everything here
/// can be fetched and proved again; a name of another shape is left alone.
fn sweep(root: &Path, from: u64, pair: Option<&str>) {
    let Ok(entries) = fs::read_dir(root) else { return };
    let mut gone = 0usize;
    for entry in entries.filter_map(Result::ok) {
        // a link to a folder elsewhere is not a folder of this cache
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) { continue; }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let old = archive_folder(name).is_some_and(|height| height < from)
            || pair.is_some_and(|pair| name != pair
                && name.strip_prefix(gap::FOLDER).is_some_and(|key| archive_folder(&format!("0-{key}")).is_some()));
        // one that is still being read stays until the next time
        if old && fs::remove_dir_all(entry.path()).is_ok() { gone = gone.saturating_add(1); }
    }
    if gone > 0 { fly_debug_log::dlog!(Chain, Info, "kernel cache: {gone} old folders removed"); }
}

pub(super) struct HistoryKernels {
    /// For which first block and comparison point the cache was last swept.
    swept: Option<(u64, String)>,
    payments: Requests,
    gap: Option<Gap>,
    pub(super) native: native_history::Native,
    pub(super) native_requests: Requests,
}

impl HistoryKernels {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            swept: None,
            payments: Requests::new(root.join("kernel-history-v1")),
            gap: None,
            native: native_history::Native::new(root),
            native_requests: Requests::new(native_history::cache(root).join("segments")),
        }
    }

    pub(super) fn active(&self, now: Instant) -> bool {
        self.payments.active(now)
            || self.native_requests.active(now)
            || self
                .gap
                .as_ref()
                .is_some_and(|gap| gap.requests.active(now))
    }

    pub(super) fn outstanding(&self, addr: SocketAddr) -> usize {
        self.native_requests.schedule.out_to(addr)
            .saturating_add(self.payments.schedule.out_to(addr))
            .saturating_add(self.gap.as_ref().map_or(0, |gap| gap.requests.schedule.out_to(addr)))
    }

    pub(super) fn renew_deadlines(&mut self, now: Instant) {
        self.payments.schedule.restart_waits(now);
        self.native_requests.schedule.restart_waits(now);
        if let Some(gap) = &mut self.gap {
            gap.requests.schedule.restart_waits(now);
        }
    }

    pub(super) fn forget(&mut self, addr: SocketAddr) {
        self.payments.schedule.forget(addr);
        self.native_requests.schedule.forget(addr);
        if let Some(gap) = &mut self.gap {
            gap.requests.schedule.forget(addr);
        }
    }
}

/// Independently scoped to one caller. Bootstrap requests cannot displace
/// the cursor or consent budget used to look up an older payment.
pub(super) struct Requests {
    root: PathBuf,
    wanted: Option<Wanted>,
    schedule: Schedule<u64>,
}

impl Requests {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            wanted: None,
            schedule: Schedule::new(),
        }
    }

    fn path(&self, archive: &BlockHeader, index: u64) -> PathBuf {
        let hash = tip(archive).hash;
        let key = hash.to_hex();
        self.root
            .join(format!("{}-{key}", archive.height))
            .join(format!("{index}.kernel"))
    }

    pub(super) fn read(&self, archive: &BlockHeader, index: u64) -> Option<Segment<TxKernel>> {
        let mut bytes = Vec::new();
        fs::File::open(self.path(archive, index))
            .ok()?
            .take(SEGMENT_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .ok()?;
        if u64::try_from(bytes.len()).ok()? > SEGMENT_BYTES {
            return None;
        }
        let mut rest = bytes.as_slice();
        let segment = ser::deserialize(
            &mut rest,
            ProtocolVersion::local(),
            ser::DeserializationMode::default(),
        )
        .ok()?;
        (rest.is_empty() && valid_segment(&segment, archive) && segment.id() == id(index))
            .then_some(segment)
    }

    fn store(&self, archive: &BlockHeader, segment: &Segment<TxKernel>) -> io::Result<()> {
        let bytes = ser::ser_vec(segment, ProtocolVersion::local()).map_err(io::Error::other)?;
        if u64::try_from(bytes.len())
            .ok()
            .is_none_or(|n| n > SEGMENT_BYTES)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "kernel segment is too large",
            ));
        }
        let path = self.path(archive, segment.id().idx);
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::other("kernel cache directory is missing"))?;
        // Only record the failing operation, never the profile path or a hash.
        let failed = |stage: &str, err: &io::Error| {
            fly_debug_log::dlog!(Chain, Warn, "kernel cache {stage}: path_bytes={} os={:?} kind={:?}",
                path.as_os_str().len(), err.raw_os_error(), err.kind());
        };
        fs::create_dir_all(directory).inspect_err(|e| failed("mkdir", e))?;
        // tempfile persists via Win32 directly. Use the same extended-length
        // directory for both names, including when only the temp name is long.
        // No on-disk format change: both complete header hashes remain in use.
        #[cfg(windows)]
        let extended = fs::canonicalize(directory).inspect_err(|e| failed("resolve", e))?;
        #[cfg(windows)]
        let path = extended.join(path.file_name().ok_or_else(|| io::Error::other("missing kernel filename"))?);
        #[cfg(windows)]
        let directory = extended.as_path();
        let mut tmp = tempfile::NamedTempFile::new_in(directory).inspect_err(|e| failed("create", e))?;
        tmp.write_all(&bytes).inspect_err(|e| failed("write", e))?;
        tmp.as_file().sync_all().inspect_err(|e| failed("sync", e))?;
        tmp.persist(&path).inspect_err(|e| failed("persist", &e.error))?;
        fly_chain_headers::chain::sync_directory(directory).inspect_err(|e| failed("sync_dir", e))
    }

    fn read_on_branch(
        &self,
        chain: &HeaderChain,
        archive: &BlockHeader,
        index: u64,
        base: u64,
        before: u64,
    ) -> Option<Segment<TxKernel>> {
        if let Some(segment) = self.read(archive, index) {
            return Some(segment);
        }
        // Reuse an old proof only across the append-only kernel changes
        // checked by the block follower. An archive below its base was
        // not connected to this root by checked bodies.
        let last_leaf = index
            .checked_add(1)?
            .checked_mul(u64::try_from(LEAVES_PER_SEGMENT).ok()?)?;
        let required = last_leaf.min(pmmr::n_leaves(before));
        fs::read_dir(&self.root)
            .ok()?
            .filter_map(Result::ok)
            .find_map(|entry| {
                if !entry.file_type().ok()?.is_dir() {
                    return None;
                }
                let height = entry
                    .file_name()
                    .to_str()?
                    .split_once('-')?
                    .0
                    .parse()
                    .ok()?;
                if height < base || height >= archive.height {
                    return None;
                }
                let older = chain.header_at(height).ok()??;
                if pmmr::n_leaves(older.kernel_mmr_size) < required {
                    return None;
                }
                // read constructs the path from the header actually on the
                // current branch; a same-height fork's file cannot be picked.
                self.read(&older, index)
            })
    }

    pub(super) fn ask(&mut self, archive: &BlockHeader, index: u64, last: u64, now: Instant) {
        if self
            .wanted
            .as_ref()
            .is_some_and(|work| tip(&work.archive) != tip(archive))
        {
            self.schedule.withdraw(|_| true);
        }
        let end = index.saturating_add(AHEAD.saturating_sub(1)).min(last);
        // The current piece already failed the authenticated cache read.
        let indices: Vec<_> = (index..=end)
            .filter(|n| *n == index || !self.path(archive, *n).is_file())
            .collect();
        self.schedule.withdraw(|n| !indices.contains(n));
        self.wanted = Some(Wanted {
            archive: archive.clone(),
            indices,
            at: now,
        });
    }

    fn prepare_missing(
        &mut self,
        archive: &BlockHeader,
        index: u64,
        interval: &Interval,
        allowed_bytes: u64,
        now: Instant,
    ) -> Answer {
        let estimate = interval.estimate();
        if estimate > AUTOMATIC_BYTES.max(allowed_bytes) {
            return Answer::Consent(estimate);
        }
        self.ask(archive, index, interval.last, now);
        Answer::Pending
    }

    fn plan(
        &mut self,
        now: Instant,
        peers: &[SocketAddr],
    ) -> Vec<(SocketAddr, Hash, SegmentIdentifier)> {
        if !self.active(now) {
            self.wanted = None;
            self.schedule.withdraw(|_| true);
            return Vec::new();
        }
        let Some(wanted) = &self.wanted else {
            return Vec::new();
        };
        let hash = Hash::from_vec(&tip(&wanted.archive).hash);
        self.schedule
            .plan_with_backup(now, &wanted.indices, peers)
            .into_iter()
            .map(|(addr, index)| (addr, hash, id(index)))
            .collect()
    }

    fn active(&self, now: Instant) -> bool {
        self.wanted.as_ref().is_some_and(|w| {
            !w.indices.is_empty() && now.saturating_duration_since(w.at) <= ASKED_WITHIN
        })
    }

    fn awaits(&self, addr: SocketAddr, block: Hash, index: u64) -> bool {
        self.wanted.as_ref().is_some_and(|w| {
            block.as_bytes() == tip(&w.archive).hash
                && w.indices.contains(&index)
                && self.schedule.asked(addr, index)
        })
    }

    pub(super) fn cancel(&mut self) {
        self.wanted = None;
        self.schedule.withdraw(|_| true);
    }

    fn invalidate_unverified(&mut self, chain: &HeaderChain) {
        if self
            .wanted
            .as_ref()
            .is_some_and(|w| chain.hash_at(w.archive.height) != Some(tip(&w.archive).hash))
        {
            self.wanted = None;
            self.schedule.withdraw(|_| true);
        }
    }

    fn arrived(&mut self, from: SocketAddr, hash: Hash, segment: Segment<TxKernel>) -> Arrival {
        let Some(wanted) = &self.wanted else {
            return Arrival::Ignored;
        };
        let index = segment.id().idx;
        if hash.as_bytes() != tip(&wanted.archive).hash {
            return Arrival::Ignored;
        }
        if !wanted.indices.contains(&index) {
            self.schedule.consume_duplicate(from, index);
            return Arrival::Ignored;
        }
        let Some(sent) = self.schedule.take_reply(from, index) else {
            return Arrival::Ignored;
        };
        if !valid_segment(&segment, &wanted.archive) {
            self.schedule.invalid(from, index, Instant::now());
            return Arrival::Invalid;
        }
        if self.store(&wanted.archive, &segment).is_err() {
            return Arrival::Storage;
        }
        self.schedule.verified(from, index, sent, crate::schedule::payload_bytes(&segment), Instant::now());
        if let Some(wanted) = &mut self.wanted {
            wanted.indices.retain(|n| *n != index);
        }
        Arrival::Accepted
    }
}

enum Arrival {
    Accepted,
    Ignored,
    Invalid,
    Storage,
}

impl Node {
    pub(super) fn historical_kernel(
        &mut self,
        query: Query,
        now: Instant,
    ) -> Result<Answer, Unknown> {
        let follow = self.follow.as_ref().ok_or(Unknown)?;
        if !self.gpu_basis_ready()
            || self.waypoint.conflict()
            || !follow.on_chain(&self.chain)
            || tip(follow.header()) != query.at
        {
            return Err(Unknown);
        }
        let cursor = match query.action {
            Action::Read { cursor, .. } => cursor,
            Action::Locate { cursor, .. } => Some(cursor),
        };
        // Only the interval skipped by an archive jump. Later kernels are
        // observed by following blocks, independently of the archive peers.
        let empty = || if cursor.is_none() { Answer::NoRange } else { Answer::Restart };
        if query.made >= follow.base() {
            return Ok(empty());
        }
        let server_height = archive_height(self.chain.tip().height);
        let archive_height = cursor.map_or(server_height, |c| c.archive.height);
        if archive_height > server_height || archive_height > query.at.height {
            return Ok(Answer::Restart);
        }
        let Some(archive) = self.chain.header_at(archive_height).map_err(|_| Unknown)? else {
            return if cursor.is_some() {
                Ok(Answer::Restart)
            } else {
                Err(Unknown)
            };
        };
        if cursor.is_some_and(|c| c.archive != tip(&archive)) {
            return Ok(Answer::Restart);
        }
        let start_end = self
            .chain
            .header_at(self.chain.start().height())
            .map_err(|_| Unknown)?
            .ok_or(Unknown)?
            .kernel_mmr_size;
        // Below a compact start, m5_header verifies that the journal
        // overlaps this exact branch before returning any older header.
        let made = if query.made < self.chain.start().height() {
            self.m5_header(query.made)
        } else {
            self.chain.header_at(query.made)
        }
        .map_err(|_| Unknown)?
        .map(|h| h.kernel_mmr_size);
        let before = if follow.base() < archive.height {
            self.chain
                .header_at(follow.base())
                .map_err(|_| Unknown)?
                .ok_or(Unknown)?
                .kernel_mmr_size
        } else {
            archive.kernel_mmr_size
        };
        if made == Some(before) || (before == 0 && made.unwrap_or(start_end) == 0) {
            return Ok(empty());
        }
        let interval = Interval::new(made, start_end, before).ok_or(Unknown)?;
        let index = cursor.map_or(interval.first, |c| c.index);
        if !interval.valid_index(index) || cursor.is_some_and(|c| c.coverage != interval.coverage) {
            return Ok(Answer::Restart);
        }
        let checked = self
            .history_kernels
            .payments
            .read_on_branch(&self.chain, &archive, index, follow.base(), interval.before)
            .or_else(|| self.history_kernels.native_requests.read_on_branch(
                &self.chain, &archive, index, follow.base(), interval.before,
            ))
            .or_else(|| {
                let gap = self.history_kernels.gap.as_ref()?;
                // Reuse a bootstrap proof only under the exact checked
                // archive selected by this query, including a newer Aʹ.
                gap.requests.read(&archive, index)
            });
        match query.action {
            Action::Read { allowed_bytes, .. } => {
                if let Some(segment) = checked {
                    let leaves = segment
                        .leaf_iter()
                        .filter(|(pos, _)| interval.includes(*pos))
                        .map(|(pos, kernel)| Leaf {
                            pos,
                            excess: kernel.excess.0,
                        })
                        .collect();
                    return Ok(Answer::Piece {
                        cursor: Cursor {
                            archive: tip(&archive),
                            index,
                            coverage: interval.coverage,
                        },
                        leaves,
                        more: index < interval.last,
                    });
                }
                if archive.height != server_height {
                    return Ok(Answer::Restart);
                }
                Ok(self.history_kernels.payments.prepare_missing(
                    &archive,
                    index,
                    &interval,
                    allowed_bytes,
                    now,
                ))
            }
            Action::Locate { pos, .. } => {
                let segment = checked.ok_or(Unknown)?;
                if !interval.includes(pos) || !segment.leaf_iter().any(|(leaf, _)| leaf == pos) {
                    return Err(Unknown);
                }
                let (height, exact) = position_height(&self.chain, &archive, pos).ok_or(Unknown)?;
                Ok(Answer::Located { height, exact })
            }
        }
    }

    pub(super) fn tend_kernel_history(&mut self, now: Instant) {
        self.tend_m5_gap(now);
        self.tend_native_history(now);
        self.sweep_kernel_history();
        self.history_kernels
            .payments
            .invalidate_unverified(&self.chain);
        let mut expired = self.history_kernels.payments.schedule.expire(now);
        expired.extend(self.history_kernels.native_requests.schedule.expire(now));
        if let Some(gap) = &mut self.history_kernels.gap {
            expired.extend(gap.requests.schedule.expire(now));
        }
        for addr in expired {
            self.leave(addr, false, "no answer to requests for kernel history");
        }
        let mut peers = if self.history_kernels.active(now) { self.able(now) } else { Vec::new() };
        peers.retain(|addr| self.bulk_available(*addr, now));
        let plan = match &mut self.history_kernels.gap {
            Some(gap) if !gap.status().ready => gap.requests.plan(now, &peers),
            _ if self.history_kernels.native_requests.active(now) =>
                self.history_kernels.native_requests.plan(now, &peers),
            _ => self.history_kernels.payments.plan(now, &peers),
        };
        for (addr, block, id) in plan {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            if link.peer.send_kernel_segment_request(block, id).is_err() {
                self.leave(addr, false, "a request could not be sent");
            } else {
                self.ranges.local.traffic.sent(block,"kernel",id,addr);
                self.note_bulk_request(addr);
            }
        }
    }

    /// Parts proved for an archive below the first followed block serve no new
    /// search (`read_on_branch`), and the first block only moves up. Done once
    /// for each such move, and not while a search is asking for parts.
    fn sweep_kernel_history(&mut self) {
        let Some(base) = self.follow.as_ref().map(|follow| follow.base()) else { return };
        if self.history_kernels.payments.wanted.is_some() || self.history_kernels.gap.as_ref().is_some_and(|gap| !gap.status().ready) { return; }
        let archive = self.history_kernels.gap.as_ref().map_or(u64::MAX, |gap| gap.place());
        // without a point in use, as on the test network, nothing is said of folders of points
        let pair = self.active_boundary().map(|pair| gap::folder(pair.header())).unwrap_or_default();
        let native = self.native_inputs().map(|(_, archive, _)| archive.height);
        let from = base.min(archive_height(self.chain.tip().height)).min(archive).min(native.unwrap_or(u64::MAX));
        if self.history_kernels.swept.as_ref().is_some_and(|(at, of)| *at == from && *of == pair) { return; }
        let kernels = &self.history_kernels;
        sweep(&kernels.payments.root, from, (!pair.is_empty()).then_some(pair.as_str()));
        if !pair.is_empty() { sweep(&kernels.payments.root.join(&pair), from, None); }
        sweep(&kernels.native_requests.root, from, None);
        self.history_kernels.swept = Some((from, pair));
    }

    pub(super) fn arrived_kernel_history(
        &mut self,
        from: SocketAddr,
        hash: Hash,
        segment: Segment<TxKernel>,
    ) {
        self.history_kernels
            .payments
            .invalidate_unverified(&self.chain);
        let outcome = if let Some(gap) = self
            .history_kernels
            .gap
            .as_mut()
            .filter(|gap| gap.requests.awaits(from, hash, segment.id().idx))
        {
            let outcome = gap.requests.arrived(from, hash, segment);
            if matches!(outcome, Arrival::Storage) {
                gap.pause_for_disk(Instant::now());
            }
            outcome
        } else if self.history_kernels.native_requests.awaits(from, hash, segment.id().idx) {
            let bytes = crate::schedule::payload_bytes(&segment);
            let outcome = self.history_kernels.native_requests.arrived(from, hash, segment);
            let failed = matches!(outcome, Arrival::Storage);
            self.history_kernels.native.received(bytes, failed);
            if failed {
                self.history_kernels.native_requests.cancel();
            }
            outcome
        } else {
            self.history_kernels.payments.arrived(from, hash, segment)
        };
        let rescued = self.history_kernels.payments.schedule.take_recovery()
            .or_else(|| self.history_kernels.native_requests.schedule.take_recovery())
            .or_else(|| self.history_kernels.gap.as_mut()?.requests.schedule.take_recovery());
        if let Some(reason) = rescued {
            self.peer_swap.recovered("m5", reason);
        }
        match outcome {
            Arrival::Invalid => {
                self.remark = Some((
                    "a node sent kernel history that does not fit the verified header; it was left"
                        .into(),
                    Instant::now(),
                ));
                self.leave(from, true, "an invalid kernel segment");
            }
            Arrival::Storage => {
                self.remark = Some((
                    "the local kernel history cache could not be written".into(),
                    Instant::now(),
                ))
            }
            Arrival::Accepted | Arrival::Ignored => {}
        }
    }
}

#[cfg(test)]
#[path = "../../../../test-support/checked.rs"]
mod checked;

#[cfg(test)]
mod tests {
    use super::checked::{Checked, TestResult};
    use super::*;

    #[test]
    fn missing_signing_header_does_not_cover_an_omitted_kernel_segment() -> TestResult {
        let capacity = u64::try_from(LEAVES_PER_SEGMENT).checked()?;
        let pos = pmmr::insertion_to_pmmr_index;
        let before = pos(capacity.saturating_add(5));
        let last_in_zero = pos(capacity.checked_sub(1).checked()?);

        // The last retained prefix leaf still touches segment zero.
        let complete = Interval::new(None, pos(capacity), before).checked()?;
        assert_eq!((complete.first, complete.last), (0, 1));
        assert_eq!(complete.coverage, Coverage::Complete);
        assert!(complete.includes(last_in_zero));

        // Move the retained prefix by one kernel. Only segment one is read.
        let partial = Interval::new(None, pos(capacity.saturating_add(1)), before).checked()?;
        assert_eq!((partial.first, partial.last), (1, 1));
        assert_eq!(partial.coverage, Coverage::MissingPrefix);
        assert!(!partial.valid_index(0));
        assert!(partial.includes(pos(capacity)));
        assert!(
            !partial.includes(last_in_zero),
            "the search cannot cover a kernel in a segment it never reads"
        );
        // A verified signing header binds the lower limit even if the
        // interval legitimately starts after segment zero.
        let bounded = Interval::new(Some(pos(capacity)), pos(capacity.saturating_add(1)), before)
            .checked()?;
        assert_eq!(bounded.first, 1);
        assert_eq!(bounded.coverage, Coverage::Complete);
        assert!(!bounded.includes(last_in_zero));
        assert!(bounded.includes(pos(capacity)));
        assert!(!bounded.includes(before));
        Ok(())
    }

    #[test]
    fn only_parts_nobody_can_read_are_removed() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let gap = |key: &str| format!("{}{key}", gap::FOLDER);
        let make = |name: &str| fs::create_dir_all(dir.path().join(name)).and_then(|()| fs::write(dir.path().join(name).join("0.kernel"), b"part"));
        let kept = [format!("100-{a}"), format!("200-{b}"), gap(&a), "native-main-v1".into(), "50-notahash".into(), "m5-main-mine".into(), "50".into()];
        let old = [format!("99-{a}"), format!("0-{b}"), gap(&b)];
        for name in kept.iter().chain(&old) { make(name).checked()?; }
        fs::write(dir.path().join(format!("1-{a}")), b"a file, not a folder").checked()?;
        sweep(dir.path(), 100, Some(&gap(&a)));
        for name in &kept { assert!(dir.path().join(name).join("0.kernel").is_file(), "{name}"); }
        for name in &old { assert!(!dir.path().join(name).exists(), "{name}"); }
        assert!(dir.path().join(format!("1-{a}")).is_file());
        sweep(&dir.path().join("missing"), 100, None);
        Ok(())
    }

    #[test]
    fn historical_kernel_never_requests_outside_the_range_or_without_consent() -> TestResult {
        fly_chain_headers::Net::Automated.enter();
        let dir = tempfile::tempdir().checked()?;
        let mut history = Requests::new(dir.path().to_owned());
        let header = BlockHeader::default();
        let peers = [
            "127.0.0.1:1".parse().checked()?,
            "127.0.0.1:2".parse().checked()?,
        ];
        let now = Instant::now();
        assert!(
            history.plan(now, &peers).is_empty(),
            "without a request there is no download"
        );
        let capacity = u64::try_from(LEAVES_PER_SEGMENT).checked()?;
        let interval = Interval::new(
            Some(pmmr::insertion_to_pmmr_index(capacity.saturating_mul(100))),
            0,
            pmmr::insertion_to_pmmr_index(capacity.saturating_mul(502)),
        )
        .checked()?;
        assert_eq!((interval.first, interval.last), (100, 501));
        assert_eq!(
            history.prepare_missing(&header, 100, &interval, 0, now),
            Answer::Consent(interval.estimate())
        );
        assert!(history.plan(now, &peers).is_empty());

        assert_eq!(
            history.prepare_missing(&header, 500, &interval, interval.estimate(), now),
            Answer::Pending
        );
        let plan = history.plan(now, &peers);
        assert_eq!(
            plan.iter()
                .map(|(_, _, segment)| segment.idx)
                .collect::<Vec<_>>(),
            [500, 501]
        );
        let later = now
            .checked_add(crate::schedule::ASK_GAP.saturating_mul(2))
            .checked()?;
        assert!(history.plan(later, &peers).is_empty());
        Ok(())
    }
}
