//! Targeted kernel history. Only an explicitly requested interval is fetched.
//! Every returned leaf comes from an unpruned segment proved at a checked archive.
use super::{archive_height, Node};
use crate::{old::ASKED_WITHIN, schedule::Schedule};
use fly_chain_headers::{chain::HeaderChain, hash_bytes};
use fly_paycore_chain_port::{
    kernel::{
        Action, Answer, Cursor, Leaf, Query, AUTOMATIC_BYTES, LEAVES_PER_SEGMENT, SEGMENT_BYTES,
    },
    Tip, Unknown,
};
use grin_chain::pibd_params::KERNEL_SEGMENT_HEIGHT;
use grin_core::{
    core::{hash::Hash, pmmr, BlockHeader, Segment, SegmentIdentifier, TxKernel},
    ser::{self, ProtocolVersion},
};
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
    // A made-height header gives a strict bound within the first segment.
    // If that header predates the retained chain, only the first whole
    // overlap with the retained prefix can be searched.
    after: Option<u64>,
    before: u64,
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
        Some(Self {
            first: segment(first_leaf),
            last: segment(upper_leaves.checked_sub(1)?),
            after: made_end,
            before,
        })
    }

    fn valid_index(&self, index: u64) -> bool {
        (self.first..=self.last).contains(&index)
    }

    fn includes(&self, pos: u64) -> bool {
        pos < self.before && self.after.is_none_or(|lower| pos >= lower)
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
fn valid_segment(segment: &Segment<TxKernel>, header: &BlockHeader) -> bool {
    let identifier = segment.id();
    if identifier.height != KERNEL_SEGMENT_HEIGHT {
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
    segment
        .validate(header.kernel_mmr_size, None, header.kernel_root)
        .is_ok()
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

pub(super) struct HistoryKernels {
    root: PathBuf,
    wanted: Option<Wanted>,
    schedule: Schedule<u64>,
}

impl HistoryKernels {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.join("kernel-history-v1"),
            wanted: None,
            schedule: Schedule::new(),
        }
    }

    fn path(&self, archive: &BlockHeader, index: u64) -> PathBuf {
        let hash = tip(archive).hash;
        let key: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        self.root
            .join(format!("{}-{key}", archive.height))
            .join(format!("{index}.kernel"))
    }

    fn read(&self, archive: &BlockHeader, index: u64) -> Option<Segment<TxKernel>> {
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
        fs::create_dir_all(directory)?;
        let mut tmp = tempfile::NamedTempFile::new_in(directory)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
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

    fn ask(&mut self, archive: &BlockHeader, index: u64, last: u64, now: Instant) {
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
            .plan(now, &wanted.indices, peers)
            .into_iter()
            .map(|(addr, index)| (addr, hash, id(index)))
            .collect()
    }

    pub(super) fn active(&self, now: Instant) -> bool {
        self.wanted.as_ref().is_some_and(|w| {
            !w.indices.is_empty() && now.saturating_duration_since(w.at) <= ASKED_WITHIN
        })
    }

    pub(super) fn outstanding(&self, addr: SocketAddr) -> usize {
        self.schedule.out_to(addr)
    }

    pub(super) fn forget(&mut self, addr: SocketAddr) {
        self.schedule.forget(addr);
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
        if hash.as_bytes() != tip(&wanted.archive).hash
            || !wanted.indices.contains(&index)
            || !self.schedule.answered(from, index)
        {
            return Arrival::Ignored;
        }
        if !valid_segment(&segment, &wanted.archive) {
            return Arrival::Invalid;
        }
        if self.store(&wanted.archive, &segment).is_err() {
            return Arrival::Storage;
        }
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
        if self.waypoint.conflict()
            || !follow.on_chain(&self.chain)
            || tip(follow.header()) != query.at
        {
            return Err(Unknown);
        }
        // Only the interval skipped by an archive jump. Later kernels are
        // observed by following blocks, independently of the archive peers.
        if query.made >= follow.base() {
            return Ok(Answer::NoRange);
        }
        let cursor = match query.action {
            Action::Read { cursor, .. } => cursor,
            Action::Locate { cursor, .. } => Some(cursor),
        };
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
        let made = self
            .chain
            .header_at(query.made)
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
        let Some(interval) = Interval::new(made, start_end, before) else {
            return Ok(Answer::NoRange);
        };
        let index = cursor.map_or(interval.first, |c| c.index);
        if !interval.valid_index(index) {
            return Ok(Answer::Restart);
        }
        let checked = self.history_kernels.read_on_branch(
            &self.chain,
            &archive,
            index,
            follow.base(),
            interval.before,
        );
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
                        },
                        leaves,
                        more: index < interval.last,
                    });
                }
                if archive.height != server_height {
                    return Ok(Answer::Restart);
                }
                Ok(self.history_kernels.prepare_missing(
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
        self.history_kernels.invalidate_unverified(&self.chain);
        for addr in self.history_kernels.schedule.expire(now) {
            self.leave(addr, false, "no answer to requests for kernel history");
        }
        let peers = self
            .links
            .iter()
            .filter(|link| link.pibd && self.bulk_available(link.addr, now))
            .map(|link| link.addr)
            .collect::<Vec<_>>();
        for (addr, block, id) in self.history_kernels.plan(now, &peers) {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            if link.peer.send_kernel_segment_request(block, id).is_err() {
                self.leave(addr, false, "a request could not be sent");
            } else {
                self.note_bulk_request(addr);
            }
        }
    }

    pub(super) fn arrived_kernel_history(
        &mut self,
        from: SocketAddr,
        hash: Hash,
        segment: Segment<TxKernel>,
    ) {
        self.history_kernels.invalidate_unverified(&self.chain);
        match self.history_kernels.arrived(from, hash, segment) {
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
    fn historical_kernel_never_requests_outside_the_range_or_without_consent() -> TestResult {
        fly_chain_headers::Net::Automated.enter();
        let dir = tempfile::tempdir().checked()?;
        let mut history = HistoryKernels::new(dir.path());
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
