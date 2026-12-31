//! Independent mainnet bootstrap. Every cached segment is validated against
//! a single archive (A, or a newer served Aʹ) before dropping the prefix
//! already covered by M5. A checkpoint here
//! advances the excess sum only at the end of a matching block.
use grin_util::secp::pedersen::Commitment;
use grin_util::ToHex;
use fly_chain_state::tally::extend_kernel;
use super::{archive_height, id, tip, GapStatus, Node, Requests, KERNEL_SEGMENT_HEIGHT};
use crate::state::{Arrived, STORAGE_RETRY};
use fly_chain_headers::Net;
use fly_chain_state::mmr::{Builder, MAX_SIZE};
use grin_core::core::{
    hash::{Hash, Hashed},
    pmmr, BlockHeader, Segment, TxKernel,
};
use std::{io, net::SocketAddr, path::Path, time::Instant};

mod local;
#[cfg(feature = "gs11")]
pub(in crate::node) use local::Suffix;

// Bound expensive crypto and header reads in the peer event loop.
const BATCH: usize = 256;

#[derive(Clone)]
struct Frontier {
    tree: Builder,
    boundary: BlockHeader,
    leaves: u64,
    closed: Commitment,
    // A segment or the per-tick budget can stop in the middle of a block.
    pending: Vec<Commitment>,
    partial: Option<BlockHeader>,
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Headers,
    Disk,
    Invalid(&'static str),
}

/// The folder of one comparison point is this and the hash of its block.
pub(super) const FOLDER: &str = "m5-main-";

fn checked_count(header: &BlockHeader) -> Result<u64, Stop> {
    let size = header.kernel_mmr_size;
    if size == 0 || size > MAX_SIZE || pmmr::peak_map_height(size).1 != 0 {
        return Err(Stop::Invalid("m5_size"));
    }
    Ok(pmmr::n_leaves(size))
}

impl Frontier {
    fn new(
        base: &BlockHeader,
        leaves: u64,
        peaks: &[Hash],
        excess: Commitment,
        archive: &BlockHeader,
    ) -> Result<Self, Stop> {
        if base.height >= archive.height
            || checked_count(base)? != leaves
            || checked_count(archive)? <= leaves
        {
            return Err(Stop::Invalid("m5_size"));
        }
        let tree = Builder::from_peaks(base.kernel_mmr_size, peaks)
            .filter(|tree| tree.root() == base.kernel_root)
            .ok_or(Stop::Invalid("m5_root"))?;
        Ok(Self {
            tree,
            boundary: base.clone(),
            leaves,
            closed: excess, pending: Vec::new(), partial: None,
        })
    }

    // Caller supplies a complete segment from Requests::read, including
    // any overlap. Publish no partial change if even one header is absent.
    fn advance(
        &self,
        archive: &BlockHeader,
        segment: &Segment<TxKernel>,
        header_at: impl FnMut(u64) -> io::Result<Option<BlockHeader>>,
    ) -> Result<Self, Stop> {
        let idx = self.leaves >> KERNEL_SEGMENT_HEIGHT;
        let start = idx << KERNEL_SEGMENT_HEIGHT;
        let skip = usize::try_from(self.leaves.saturating_sub(start)).map_err(|_| Stop::Invalid("m5_size"))?;
        if segment.id() != id(idx) || self.leaves >= checked_count(archive)? {
            return Err(Stop::Invalid("m5_segment"));
        }
        // Peers may have moved to Aʹ while the local state still uses A.
        // Authenticate at Aʹ, then stop exactly at A even inside a segment.
        let remaining = checked_count(archive)?.saturating_sub(self.leaves);
        let limit = usize::try_from(remaining).unwrap_or(usize::MAX).min(BATCH);
        let batch = segment
            .leaf_iter()
            .skip(skip)
            .take(limit)
            .map(|(_, kernel)| *kernel)
            .collect::<Vec<_>>();
        if !segment.leaf_iter().skip(skip).take(batch.len()).enumerate().all(|(i, (pos, _))| {
            self.leaves.checked_add(i as u64).is_some_and(|leaf| pos == pmmr::insertion_to_pmmr_index(leaf))
        }) {
            return Err(Stop::Invalid("m5_segment"));
        }
        self.apply_batch(archive, &batch, header_at)
    }

    fn apply_batch(&self, archive:&BlockHeader, batch:&[TxKernel],
        mut header_at:impl FnMut(u64)->io::Result<Option<BlockHeader>>) -> Result<Self,Stop> {
        let end = self.leaves.checked_add(batch.len() as u64).ok_or(Stop::Invalid("m5_size"))?;
        if batch.is_empty() || batch.len() > BATCH || end > checked_count(archive)? {
            return Err(Stop::Invalid("m5_segment"));
        }
        TxKernel::batch_sig_verify(batch).map_err(|_| Stop::Invalid("m5_signature"))?;

        let mut next = self.clone();
        let mut expected = None;
        for kernel in batch {
            let pos=pmmr::insertion_to_pmmr_index(next.leaves);
            if expected.is_none() {
                let height = next
                    .boundary
                    .height
                    .checked_add(1)
                    .ok_or(Stop::Invalid("m5_size"))?;
                if height > archive.height {
                    return Err(Stop::Invalid("m5_size"));
                }
                let header = header_at(height)
                    .map_err(|_| Stop::Disk)?
                    .ok_or(Stop::Headers)?;
                if header.height != height
                    || header.prev_hash != next.boundary.hash()
                    || (height == archive.height && header != *archive)
                {
                    return Err(Stop::Invalid("m5_branch"));
                }
                checked_count(&header)?;
                if header.kernel_mmr_size <= next.tree.size()
                    || header.kernel_mmr_size > archive.kernel_mmr_size
                {
                    return Err(Stop::Invalid("m5_size"));
                }
                if next.partial.as_ref().is_some_and(|last| *last != header) {
                    return Err(Stop::Invalid("m5_branch"));
                }
                expected = Some(header);
            }
            if next.tree.push_leaf(kernel) != Ok(pos) {
                return Err(Stop::Invalid("m5_segment"));
            }
            next.leaves = next.leaves.checked_add(1).ok_or(Stop::Invalid("m5_size"))?;
            let header = expected.as_ref().ok_or(Stop::Headers)?;
            next.pending.push(kernel.excess);
            if next.tree.size() > header.kernel_mmr_size {
                return Err(Stop::Invalid("m5_size"));
            }
            if next.tree.size() == header.kernel_mmr_size {
                if next.tree.root() != header.kernel_root {
                    return Err(Stop::Invalid("m5_root"));
                }
                next.closed = extend_kernel(next.closed, &next.pending)
                    .map_err(|_| Stop::Invalid("m5_excess"))?;
                next.pending.clear();
                next.boundary = expected.take().ok_or(Stop::Headers)?;
                next.partial = None;
            }
        }
        next.partial = expected;
        if next.leaves == checked_count(archive)?
            && (next.boundary != *archive
                || next.tree.size() != archive.kernel_mmr_size
                || next.tree.root() != archive.kernel_root)
        {
            return Err(Stop::Invalid("m5_root"));
        }
        Ok(next)
    }
}

pub(super) struct Gap {
    base: BlockHeader,
    pub(super) archive: BlockHeader,
    source: BlockHeader,
    pub(super) requests: Requests,
    initial: Option<Frontier>,
    frontier: Option<Frontier>,
    // Authenticated, immutable and untrimmed while a batch is in progress.
    segment: Option<Segment<TxKernel>>,
    status: GapStatus,
    disk_pause: Option<Instant>,
    local: Option<local::Reader>,
}

impl Gap {
    fn new(
        root: &Path,
        base: &BlockHeader,
        excess: Option<Commitment>,
        leaves: u64,
        peaks: &[Hash],
        archive: &BlockHeader,
    ) -> Self {
        let key = tip(base).hash.to_hex();
        let mut gap = Self {
            base: base.clone(),
            archive: archive.clone(),
            source: archive.clone(),
            initial: None,
            requests: Requests::new(root.join(format!("{FOLDER}{key}"))),
            frontier: None,
            segment: None,
            status: GapStatus {
                height: base.height,
                kernels: leaves,
                ready: false,
                blocked: false,
                reason: "m5_headers",
            },
            disk_pause: None,
            local: None,
        };
        let Some(excess) = excess else { gap.block("m5_excess"); return gap; };
        match Frontier::new(base, leaves, peaks, excess, archive) {
            Ok(frontier) => {
                gap.initial = Some(frontier.clone());
                gap.frontier = Some(frontier);
            }
            Err(Stop::Invalid(reason)) => gap.block(reason),
            Err(_) => gap.block("m5_size"),
        }
        gap
    }

    /// The archive it leads to, and the name of its folder.
    pub(super) fn place(&self) -> (u64, String) {
        (self.archive.height.min(self.source.height), format!("{FOLDER}{}", tip(&self.base).hash.to_hex()))
    }

    fn matches(&self, base: &BlockHeader, archive: &BlockHeader) -> bool {
        self.base == *base && self.archive == *archive
    }

    pub(super) fn status(&self) -> GapStatus {
        self.status
    }

    fn block(&mut self, why: &'static str) {
        self.requests.cancel();
        self.segment = None;
        self.status.ready = false;
        self.status.blocked = true;
        self.status.reason = why;
    }

    pub(super) fn pause_for_disk(&mut self, now: Instant) {
        self.requests.cancel();
        self.disk_pause = Some(now);
        self.status.reason = "m5_disk";
    }

    fn use_newer_source(&mut self, source: BlockHeader) {
        self.requests.cancel();
        self.segment = None;
        if source.height <= self.archive.height
            || source.kernel_mmr_size <= self.archive.kernel_mmr_size
            || checked_count(&source).is_err()
        {
            self.block("m5_size");
            return;
        }
        // Never accumulate progress under two Merkle roots. Back to H,
        // even when only the last missing segment requires another proof.
        self.source = source;
        self.frontier.clone_from(&self.initial);
        self.status.height = self.base.height;
        self.status.kernels = pmmr::n_leaves(self.base.kernel_mmr_size);
        self.status.reason = "m5_segments";
    }

    fn tick(
        &mut self,
        now: Instant,
        server_height: u64,
        mut header_at: impl FnMut(u64) -> io::Result<Option<BlockHeader>>,
    ) {
        if self.status.ready
            || self.status.blocked
            || self
                .disk_pause
                .is_some_and(|at| now.saturating_duration_since(at) < STORAGE_RETRY)
        {
            return;
        }
        self.disk_pause = None;
        match header_at(self.base.height) {
            Ok(Some(header)) if header == self.base => {}
            Ok(Some(_)) => return self.block("m5_branch"),
            Ok(None) => {
                self.requests.cancel();
                self.status.reason = "m5_headers";
                return;
            }
            Err(_) => return self.pause_for_disk(now),
        }
        let Some(previous) = &self.frontier else {
            return self.block("m5_size");
        };
        let index = previous.leaves >> KERNEL_SEGMENT_HEIGHT;
        let step = if let Some(local) = &mut self.local {
            local.advance(previous, &self.archive, &mut header_at)
        } else {
            if self.segment.is_none() {
                self.segment = self.requests.read(&self.source, index);
            }
            let Some(segment) = &self.segment else {
                if self.source.height < server_height {
                    self.requests.cancel();
                    match header_at(server_height) {
                        Ok(Some(source)) if source.height == server_height => {
                            self.use_newer_source(source)
                        }
                        Ok(Some(_)) => self.block("m5_branch"),
                        Ok(None) => self.status.reason = "m5_headers",
                        Err(_) => self.pause_for_disk(now),
                    }
                    return;
                }
                let last = (pmmr::n_leaves(self.archive.kernel_mmr_size).saturating_sub(1)) >> KERNEL_SEGMENT_HEIGHT;
                self.requests.ask(&self.source, index, last, now);
                self.status.reason = "m5_segments";
                return;
            };
            previous.advance(&self.archive, segment, header_at)
        };
        let next = match step {
            Err(Stop::Invalid(why)) if self.local.is_some() => {
                self.local = None;
                self.frontier.clone_from(&self.initial);
                self.status.height = self.base.height;
                self.status.kernels = pmmr::n_leaves(self.base.kernel_mmr_size);
                self.status.reason = "m5_segments";
                fly_debug_log::dlog!(Chain,Info,"GS11 kernel cache rejected {why}, reverting to PIBD");
                return;
            }
            Ok(next) => next,
            Err(Stop::Headers) => {
                self.requests.cancel();
                self.status.reason = "m5_headers";
                return;
            }
            Err(Stop::Disk) => return self.pause_for_disk(now),
            Err(Stop::Invalid(why)) => return self.block(why),
        };
        // A chunk may end inside a block. Report only the last complete
        // block that matched its own header, even when signatures ran ahead.
        self.status.height = next.boundary.height;
        self.status.kernels = pmmr::n_leaves(next.boundary.kernel_mmr_size);
        if next.boundary == self.archive {
            self.requests.cancel();
            self.status.ready = true;
            self.status.reason = "m5_ready";
        } else {
            self.status.reason = "m5_replay";
            if next.leaves >> KERNEL_SEGMENT_HEIGHT != index {
                self.segment = None;
            }
        }
        self.frontier = Some(next);
    }
}

impl Node {
    fn m5_archive(&self) -> Option<&BlockHeader> {
        let archive = self.fetch.as_ref()?.header();
        let base = self.active_boundary()?.header();
        (self.chain.net() == Net::Main
            && base.height < archive.height
            && super::super::gpu_archive::binds_archive(&self.chain, archive))
        .then_some(archive)
    }

    pub(in super::super) fn m5_gap(&self) -> Option<GapStatus> {
        let gap = self.history_kernels.gap.as_ref()?;
        let base = self.active_boundary()?.header();
        if !gap.matches(base, self.m5_archive()?) {
            return None;
        }
        if gap.status.ready
            && !matches!(self.m5_header(base.height), Ok(Some(header)) if header == *base)
        {
            return None;
        }
        Some(gap.status)
    }

    pub(in super::super) fn m5_excess(&self) -> Option<Commitment> {
        if !self.m5_gap()?.ready { return None; }
        let gap = self.history_kernels.gap.as_ref()?;
        let end = gap.frontier.as_ref()?;
        (end.boundary == gap.archive && end.pending.is_empty()
            && gap.initial.as_ref()?.closed == self.active_boundary()?.excess())
            .then_some(end.closed)
    }

    pub(in super::super) fn awaits_m5(
        &self,
        from: SocketAddr,
        block: Hash,
        piece: &Arrived,
    ) -> bool {
        let Arrived::Kernel(segment) = piece else {
            return false;
        };
        self.history_kernels
            .gap
            .as_ref()
            .is_some_and(|gap| gap.requests.awaits(from, block, segment.id().idx))
    }

    pub(super) fn tend_m5_gap(&mut self, now: Instant) {
        let previous = self.history_kernels.gap.take();
        let (Some(pair), Some(archive)) = (self.active_boundary(), self.m5_archive()) else {
            if let Some(fetch) = &mut self.fetch {
                fetch.defer_kernel_tail(false);
            }
            return;
        };
        let mut gap = previous.filter(|gap| {
            gap.matches(pair.header(), archive)
                // A finished frontier is authenticated against A itself.
                // Aʹ is needed only during the download.
                && (gap.status.ready || gap.source == gap.archive
                    || matches!(self.m5_header(gap.source.height), Ok(Some(selected)) if selected == gap.source))
        }).unwrap_or_else(|| {
            let mut gap = Gap::new(&self.history_kernels.payments.root, pair.header(), Some(pair.excess()), pair.kernels(), pair.peaks(), archive);
            if let Some(fetch) = self.fetch.as_ref().filter(|f|f.local_archive) {
                gap.local = local::Reader::open(fetch.directory(),pair.header(),archive).ok();
                if gap.local.is_none() {
                    fly_debug_log::dlog!(Chain,Info,"GS11 missing kernel cache, reverting to PIBD");
                }
            }
            gap
        });
        gap.tick(now, archive_height(self.chain.tip().height), |height| {
            self.m5_header(height)
        });
        if !gap.status.ready {
            self.history_kernels.payments.cancel();
        }
        if let Some(fetch) = self.fetch.as_mut() {
            // On a cache miss or store rejection let normal tail fetching
            // resume. The collector's own authentication remains mandatory.
            fetch.defer_kernel_tail(
                gap.source == gap.archive
                    && matches!(gap.status.reason, "m5_segments" | "m5_replay"),
            );
            if gap.status.ready && gap.source != gap.archive {
                gap.segment = None;
            } else if gap.status.ready {
                if let Some(id) = fetch.wanted_tail() {
                    let tail = gap
                        .segment
                        .take()
                        .or_else(|| gap.requests.read(&gap.archive, id.idx));
                    if let Some(segment) = tail {
                        fetch.offer_cached_tail(&gap.archive, segment);
                    }
                } else if fetch.complete() {
                    gap.segment = None;
                }
            }
        }
        self.history_kernels.gap = Some(gap);
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(in crate::node) use tests::{verified_public_archive,verified_public_sums};
