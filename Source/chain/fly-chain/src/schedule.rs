//! Per-peer request scheduling for blocks, archive segments and recovery proofs.
//! Grin peers can silently omit unavailable data. Every request has a deadline,
//! and every copy, including a backup, consumes the same peer quota.
use grin_core::core::SegmentIdentifier;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) mod quality;
mod output;
pub(crate) use quality::payload_bytes;
use quality::{Outcome, Quality};

/// Per-stage backup count and bounded history of responding peers.
pub struct Stats {
    hedged: AtomicU64,
    answered: Mutex<Vec<(SocketAddr, Instant)>>,
}

impl Stats {
    const fn new() -> Self {
        Self { hedged: AtomicU64::new(0), answered: Mutex::new(Vec::new()) }
    }

    /// Requests repeated to a second peer so far.
    pub(crate) fn hedged(&self) -> u64 {
        self.hedged.load(Ordering::Relaxed)
    }

    /// Peers whose answer was taken at `since` or later.
    pub(crate) fn answered_since(&self, since: Instant) -> usize {
        let list = self.answered.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().filter(|(_, at)| *at >= since).count()
    }

    fn answer(&self, from: SocketAddr, now: Instant) {
        let mut list = self.answered.lock().unwrap_or_else(|e| e.into_inner());
        match list.iter_mut().find(|(addr, _)| *addr == from) {
            Some(known) => known.1 = known.1.max(now),
            None => {
                if list.len() >= HISTORY_LIMIT {
                    if let Some(oldest) = list.iter_mut().min_by_key(|(_, at)| *at) {
                        *oldest = (from, now);
                    }
                } else {
                    list.push((from, now));
                }
            }
        }
    }
}

/// The requests for pieces of the archive.
pub static ARCHIVE: Stats = Stats::new();
/// The requests for bodies of blocks.
pub static BLOCKS: Stats = Stats::new();
/// The requests for rangeproofs of the search for old outputs.
pub static OLD: Stats = Stats::new();

/// Requests out to one peer at a time.
pub const PER_PEER: usize = 4;
// Enough to remember a full request window even if all candidates are
// connected. Only historical bookkeeping is evicted, never live requests.
const HISTORY_LIMIT: usize = crate::node::MAX_CANDIDATES.saturating_mul(PER_PEER);
/// Between two requests to the same peer. A node drops a peer that sends
/// it more than 500 messages a minute; this is under half of that.
pub const ASK_GAP: Duration = Duration::from_millis(250);
/// How long an answer is waited for.
pub const SEGMENT_TIMEOUT: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 3 } else { 20 });
/// Requests in a row without an answer before a peer is left.
pub const MAX_SILENT: u32 = 3;
/// Segments in a row that nobody asked a peer for before it is left. An
/// answer that comes after its time is one of these, so a few are normal.
pub const MAX_STRAY: u32 = 16;

/// A piece of the state: which MMR and which segment of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    /// A segment of the bitmap MMR.
    Bitmap(SegmentIdentifier),
    /// A segment of the output MMR.
    Output(SegmentIdentifier),
    /// The last segment of the rangeproof MMR.
    RangeproofTail(SegmentIdentifier),
    /// The last segment of the kernel MMR.
    KernelTail(SegmentIdentifier),
}

struct Out<K> {
    // A verified archive reply won a race. The other transfer still
    // occupies its peer's quota until it replies or times out.
    redundant: bool,
    // Shared by the two live copies of an attempt. Unlike the history
    // of failures this disappears when the last copy leaves the queue.
    hedged: bool,
    piece: K,
    addr: SocketAddr,
    at: Instant,
}

#[derive(Clone, Copy)]
enum Failure {
    Timeout(Instant),
    Invalid,
    Unreadable,
}

#[derive(Default)]
struct Use {
    last: Option<Instant>,
    last_reply: Option<Instant>,
    responses: std::collections::VecDeque<Duration>,
    quality: Quality,
    silent: u32,
    stray: u32,
}

/// Outstanding requests and retry state keyed by segment or block height.
pub struct Schedule<K> {
    out: Vec<Out<K>>,
    // A timed-out reply may arrive after the backup has already won.
    retired: std::collections::VecDeque<(K, SocketAddr)>,
    recovered: Option<&'static str>,
    peers: HashMap<SocketAddr, Use>,
    /// Nodes that left requests unanswered and are gone, the latest last. One
    /// that comes back is not taken for a node nobody knows yet.
    unanswered: std::collections::VecDeque<SocketAddr>,
    /// Keep the reason until the piece is recovered or withdrawn. Leaving
    /// an invalid sender must not erase the reason for using a replacement.
    failed: Vec<(K, SocketAddr, Failure)>,
    /// A source whose answer we could not use. Only this piece waits.
    deferred: Vec<Out<K>>,
    /// Every unreadable copy of a piece not taken yet, by its source.
    unreadable: Vec<(K, SocketAddr)>,
    /// When the requests were last looked at for their age.
    looked: Option<Instant>,
    /// Where repeats and answers are counted, for a schedule that is measured.
    stats: Option<&'static Stats>,
    /// Between two requests to the same peer.
    gap: Duration,
}

/// Restart deadlines after a local suspension without penalizing peers.
pub(crate) const PAUSE: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 6 } else { 40 });

/// After this many unreadable copies of one piece, from whatever sources,
/// the fault is this program's, and asking again only costs traffic.
pub(crate) const UNREADABLE_LIMIT: usize = 3;

impl<K: Copy + PartialEq> Default for Schedule<K> {
    fn default() -> Self {
        Schedule::new()
    }
}

impl<K: Copy + PartialEq> Schedule<K> {
    /// Nothing out, nobody asked.
    pub fn new() -> Schedule<K> {
        Schedule {
            out: Vec::new(),
            retired: Default::default(),
            recovered: None,
            peers: HashMap::new(),
            failed: Vec::new(),
            deferred: Vec::new(),
            unreadable: Vec::new(),
            unanswered: std::collections::VecDeque::new(),
            looked: None,
            stats: None,
            gap: ASK_GAP,
        }
    }

    /// A schedule whose repeats and answers are counted in `stats`.
    pub(crate) fn counted(stats: &'static Stats) -> Schedule<K> {
        Schedule { stats: Some(stats), ..Schedule::new() }
    }

    /// Requests may follow each other sooner: the node keeps the count for each peer.
    pub(crate) fn with_gap(mut self, gap: Duration) -> Schedule<K> {
        self.gap = gap;
        self
    }

    /// How many requests are out.
    pub fn out(&self) -> usize {
        self.out.len()
    }

    /// How many requests are out to this peer.
    pub fn out_to(&self, addr: SocketAddr) -> usize {
        self.out.iter().filter(|o| o.addr == addr).count()
    }

    pub(crate) fn pending(&self, piece: K) -> bool {
        self.out.iter().any(|request| request.piece == piece)
    }

    pub(crate) fn has_hedged(&self, piece: K) -> bool {
        self.out.iter().any(|o| o.piece == piece && o.hedged)
    }

    // A disconnect and a timeout use the same fallback rule. A surviving
    // request keeps the piece alive. Copies of accepted pieces only count
    // towards the peer quota.
    fn lost_piece(&self, which: impl Fn(&K) -> bool, lost: impl Fn(&Out<K>) -> bool) -> bool {
        self.out.iter().any(|o| {
            !o.redundant && which(&o.piece) && lost(o)
                && !self.out.iter().any(|other| !other.redundant && other.piece == o.piece && !lost(other))
        })
    }

    pub(crate) fn needed_from(&self, peer: SocketAddr, which: impl Fn(&K) -> bool) -> bool {
        self.lost_piece(which, |o| o.addr == peer)
    }

    pub(crate) fn retrying(&self, piece: K) -> bool {
        self.failed.iter().any(|(failed, ..)| *failed == piece)
    }

    /// Whether this peer has been asked for this piece and has not answered yet.
    pub(crate) fn asked(&self, from: SocketAddr, piece: K) -> bool {
        self.out.iter().any(|request| request.addr == from && request.piece == piece)
    }

    fn track_request(&mut self, addr: SocketAddr, piece: K, now: Instant, hedged: bool) {
        self.out.push(Out { redundant: false, hedged, piece, addr, at: now });
        self.peers.entry(addr).or_default().last = Some(now);
    }

    /// Assign missing pieces in caller order, at most one per peer per round.
    /// Prefer an alternative to the last failed source. Rank eligible peers
    /// by failure penalty, outstanding requests and service time, in that order.
    pub fn plan(&mut self, now: Instant, wanted: &[K], peers: &[SocketAddr]) -> Vec<(SocketAddr, K)> {
        let mut plan: Vec<(SocketAddr, K)> = Vec::new();
        let ready: Vec<_> = peers.iter().copied()
            .filter_map(|addr| self.rank(addr, now).map(|rank| (addr, rank)))
            .collect();
        for piece in wanted {
            if self.pending(*piece) || plan.iter().any(|(_, planned)| planned == piece) {
                continue;
            }
            let avoid = self.failed.iter().find(|(failed, ..)| failed == piece).map(|(_, addr, _)| *addr);
            let others = peers.iter().any(|addr| Some(*addr) != avoid && self.can_retry(*piece, *addr, now));
            let choice = ready.iter()
                .filter(|(addr, _)| !(others && Some(*addr) == avoid))
                .filter(|(addr, _)| self.can_retry(*piece, *addr, now))
                .filter(|(addr, _)| !plan.iter().any(|(taken, _)| taken == addr))
                .min_by_key(|(_, rank)| *rank)
                .map(|(addr, _)| *addr);
            let Some(addr) = choice else {
                continue;
            };
            plan.push((addr, *piece));
        }
        for &(addr, piece) in &plan {
            self.track_request(addr, piece, now, false);
        }
        plan
    }

    fn rank(&self, addr: SocketAddr, now: Instant) -> Option<(u32, usize, u128)> {
        let outstanding = self.out_to(addr);
        let history = self.peers.get(&addr);
        if outstanding >= PER_PEER || history.and_then(|p| p.last)
            .is_some_and(|sent| now.saturating_duration_since(sent) < self.gap)
        {
            return None;
        }
        let (penalty, service) = history.map(|p| p.quality.rank(now)).unwrap_or_default();
        Some((penalty, outstanding, service))
    }

    /// Hedge only the first missing unit, reserving its second connection
    /// before handing out the rest of the window.
    pub(crate) fn plan_with_backup(&mut self, now: Instant, wanted: &[K], peers: &[SocketAddr]) -> Vec<(SocketAddr, K)> {
        let mut plan = Vec::new();
        if let Some(&head) = wanted.first() {
            if let Some(addr) = self.hedge(now, head, self.backup_after(head), peers) {
                plan.push((addr, head));
            }
        }
        plan.extend(self.plan(now, wanted, peers));
        plan
    }

    pub(crate) fn backup_after(&self, piece: K) -> Duration {
        self.hedge_after(piece).min(SEGMENT_TIMEOUT.checked_div(2).unwrap_or(SEGMENT_TIMEOUT))
    }

    fn remember_failure(&mut self, piece: K, addr: SocketAddr, reason: Failure) {
        self.failed.retain(|(failed, ..)| *failed != piece);
        if self.failed.len() >= HISTORY_LIMIT {
            self.failed.remove(0);
        }
        self.failed.push((piece, addr, reason));
    }

    /// Retry a checked but unreadable answer elsewhere. A sole source can
    /// serve this piece again after a timeout and other pieces immediately.
    /// False when the piece has come unreadable too often to ask again.
    pub(crate) fn retry_elsewhere(&mut self, piece: K, addr: SocketAddr, now: Instant) -> bool {
        self.unreadable.push((piece, addr));
        if self.unreadable.iter().filter(|(p, _)| *p == piece).count() >= UNREADABLE_LIMIT {
            return false;
        }
        self.remember_failure(piece, addr, Failure::Unreadable);
        self.deferred.retain(|o| (o.piece != piece || o.addr != addr) && now.saturating_duration_since(o.at) < SEGMENT_TIMEOUT);
        self.deferred.push(Out { redundant: false, hedged: false, piece, addr, at: now });
        true
    }

    pub(crate) fn awaiting_readable_copy(&self, piece: K) -> bool {
        self.deferred.iter().any(|o| o.piece == piece)
    }

    fn can_retry(&self, piece: K, addr: SocketAddr, now: Instant) -> bool {
        !self.deferred.iter().any(|o| o.piece == piece && o.addr == addr && now.saturating_duration_since(o.at) < SEGMENT_TIMEOUT)
    }

    pub(crate) fn consume_duplicate(&mut self, from: SocketAddr, piece: K) -> bool {
        if let Some(at) = self.out.iter().position(|o| o.addr == from && o.piece == piece) {
            if self.out.get(at).is_some_and(|o| o.redundant) {
                self.out.swap_remove(at);
                return true;
            }
            return false;
        }
        if let Some(at) = self.retired.iter().position(|entry| *entry == (piece, from)) {
            self.retired.remove(at);
            return true;
        }
        false
    }

    pub(crate) fn accepted(&mut self, piece: K) {
        for other in self.out.iter_mut().filter(|o| o.piece == piece) {
            other.redundant = true;
        }
        self.deferred.retain(|o| o.piece != piece);
        self.unreadable.retain(|(p, _)| *p != piece);
    }

    /// Request one backup from a different peer after `after` has elapsed.
    /// Preserve the original deadline and mark both copies as hedged.
    pub fn hedge(&mut self, now: Instant, piece: K, after: Duration, peers: &[SocketAddr]) -> Option<SocketAddr> {
        let mut asked = self.out.iter().enumerate().filter(|(_, o)| o.piece == piece);
        let (index, first) = asked.next()?;
        if first.redundant || asked.next().is_some() || now.saturating_duration_since(first.at) < after {
            return None;
        }
        let first = first.addr;
        let choice = peers
            .iter()
            .filter(|addr| **addr != first)
            .filter(|addr| self.can_retry(piece, **addr, now))
            .filter_map(|addr| self.rank(*addr, now).map(|rank| (*addr, rank)))
            .min_by_key(|(_, rank)| *rank)
            .map(|(addr, _)| addr)?;
        self.out.get_mut(index)?.hedged = true;
        self.track_request(choice, piece, now, true);
        if let Some(stats) = self.stats {
            stats.hedged.fetch_add(1, Ordering::Relaxed);
        }
        Some(choice)
    }

    /// Deadline of the peer first asked for the head of the window.
    pub(crate) fn hedge_after(&self, piece: K) -> Duration {
        self.out.iter().find(|request| request.piece == piece)
            .and_then(|request| self.peers.get(&request.addr))
            .and_then(Use::median)
            .unwrap_or_default()
            .saturating_mul(3)
            .max(Duration::from_secs(1))
    }

    /// An answer came: whether `piece` had been asked of `from`. If it had,
    /// the request is closed and the peer has answered.
    pub fn answered(&mut self, from: SocketAddr, piece: K) -> bool {
        self.answered_at(from, piece, Instant::now())
    }

    fn answered_at(&mut self, from: SocketAddr, piece: K, now: Instant) -> bool {
        let Some(sent) = self.take_reply(from, piece) else {
            return false;
        };
        self.note_answer(from, piece, sent, now);
        true
    }

    /// Return the request timestamp and release only this sender's slot.
    /// Reading a frame alone is not evidence of a useful reply.
    pub(crate) fn take_reply(&mut self, from: SocketAddr, piece: K) -> Option<Instant> {
        let at = self.out.iter().position(|o| o.addr == from && o.piece == piece)?;
        let request = self.out.swap_remove(at);
        (!request.redundant).then_some(request.at)
    }

    pub(crate) fn verified(&mut self, from: SocketAddr, piece: K, sent: Instant, bytes: usize, now: Instant) {
        if let Some((_, _, reason)) = self.failed.iter().find(|(p, addr, _)| *p == piece && *addr != from) {
            match reason {
                Failure::Timeout(_) => self.recovered = Some("timeout"),
                Failure::Invalid => self.recovered = Some("invalid"),
                Failure::Unreadable => {}
            }
        } else if self.out.iter().any(|o| o.piece == piece && o.addr != from && o.at < sent) {
            self.recovered = Some("stalled");
        }
        self.accepted(piece);
        if bytes == 0 || !self.peers.contains_key(&from) {
            self.failed.retain(|(failed, ..)| *failed != piece);
            return;
        }
        self.note_answer(from, piece, sent, now);
        let delay = now.saturating_duration_since(sent);
        self.peers.entry(from).or_default().quality.record(now, Outcome::Valid { delay, bytes });
    }

    pub(crate) fn take_recovery(&mut self) -> Option<&'static str> {
        self.recovered.take()
    }

    pub(crate) fn invalid(&mut self, from: SocketAddr, piece: K, now: Instant) {
        if let Some(peer) = self.peers.get_mut(&from) {
            peer.quality.record(now, Outcome::Invalid);
        }
        self.remember_failure(piece, from, Failure::Invalid);
    }

    fn note_answer(&mut self, from: SocketAddr, piece: K, sent: Instant, now: Instant) {
        self.failed.retain(|(failed, ..)| *failed != piece);
        let peer = self.peers.entry(from).or_default();
        if peer.responses.len() == 9 {
            peer.responses.pop_front();
        }
        peer.responses.push_back(now.saturating_duration_since(sent));
        peer.last_reply = Some(now);
        peer.silent = 0;
        peer.stray = 0;
        self.unanswered.retain(|known| *known != from);
        if let Some(stats) = self.stats {
            stats.answer(from, now);
        }
    }

    /// A segment came from `from` that it was not asked for. Whether that
    /// makes more than [`MAX_STRAY`] of them in a row.
    pub fn stray(&mut self, from: SocketAddr) -> bool {
        let peer = self.peers.entry(from).or_default();
        peer.stray = peer.stray.saturating_add(1);
        peer.stray > MAX_STRAY
    }

    /// Give up on requests that have waited longer than
    /// [`SEGMENT_TIMEOUT`]; their pieces are free to be asked for again.
    /// Returns the peers that have now left [`MAX_SILENT`] requests in a
    /// row unanswered.
    pub fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        self.expire_after(now, SEGMENT_TIMEOUT)
    }

    pub(crate) fn expire_after(&mut self, now: Instant, timeout: Duration) -> Vec<SocketAddr> {
        self.expire_except(now, timeout, |_| false)
    }

    pub(crate) fn expire_except(&mut self, now: Instant, timeout: Duration, checking: impl Fn(&K) -> bool) -> Vec<SocketAddr> {
        self.observe_clock(now);
        let mut leave = Vec::new();
        let (late, waiting): (Vec<Out<K>>, Vec<Out<K>>) = std::mem::take(&mut self.out)
            .into_iter()
            .partition(|o| now.saturating_duration_since(o.at) > timeout);
        self.out = waiting;
        for o in late {
            if self.retired.len() >= 64 {
                self.retired.pop_front();
            }
            self.retired.push_back((o.piece, o.addr));
            if o.redundant || checking(&o.piece) { continue; }
            self.remember_failure(o.piece, o.addr, Failure::Timeout(now));
            let peer = self.peers.entry(o.addr).or_default();
            peer.quality.record(now, Outcome::Timeout);
            peer.silent = peer.silent.saturating_add(1);
            if peer.silent >= MAX_SILENT && !leave.contains(&o.addr) {
                leave.push(o.addr);
            }
        }
        leave
    }

    /// Whether all active copies of any needed piece have timed out.
    pub fn overdue(&mut self, now: Instant, which: impl Fn(&K) -> bool) -> bool {
        self.observe_clock(now);
        self.lost_piece(which, |o| now.saturating_duration_since(o.at) > SEGMENT_TIMEOUT)
    }

    /// Do not abandon a segment size while a backup for the head still has time.
    pub(crate) fn all_expired(&mut self, now: Instant, piece: K, timeout: Duration) -> bool {
        self.observe_clock(now);
        self.pending(piece) && self.out.iter().filter(|o| o.piece == piece)
            .all(|o| now.saturating_duration_since(o.at) > timeout)
    }

    fn observe_clock(&mut self, now: Instant) {
        if self.looked.is_some_and(|looked| now.saturating_duration_since(looked) > PAUSE) {
            self.restart_waits(now);
        }
        self.looked = Some(now);
    }

    /// Cancel matching requests and their timeout penalties. Preserve the
    /// last send time so a size change cannot bypass [`ASK_GAP`].
    pub fn withdraw(&mut self, which: impl Fn(&K) -> bool) {
        self.out.retain(|o| !which(&o.piece));
        self.failed.retain(|(piece, addr, failure)| {
            if !which(piece) {
                return true;
            }
            if let (Failure::Timeout(at), Some(peer)) = (failure, self.peers.get_mut(addr)) {
                if peer.quality.withdraw_timeout(*at) && peer.last_reply.is_none_or(|reply| reply <= *at) {
                    peer.silent = peer.silent.saturating_sub(1);
                }
            }
            false
        });
        self.deferred.retain(|o| !which(&o.piece));
        self.unreadable.retain(|(piece, _)| !which(piece));
    }

    /// Give in-flight replies a fresh timeout after a local storage pause.
    pub(crate) fn restart_waits(&mut self, now: Instant) {
        for request in &mut self.out {
            request.at = now;
        }
    }

    /// A peer is gone: what it was asked is free to be asked of others.
    pub fn forget(&mut self, addr: SocketAddr) {
        let pending = self.out_to(addr) > 0;
        self.out.retain(|o| o.addr != addr);
        self.retired.retain(|(_, peer)| *peer != addr);
        let left = self.peers.remove(&addr).is_some_and(|peer| peer.silent > 0) || pending;
        if left {
            self.unanswered.retain(|known| *known != addr);
            if self.unanswered.len() >= HISTORY_LIMIT { self.unanswered.pop_front(); }
            self.unanswered.push_back(addr);
        }
    }
}

impl Use {
    fn median(&self) -> Option<Duration> {
        median_reply(&self.responses)
    }
}

pub(crate) fn median_reply(replies: &std::collections::VecDeque<Duration>) -> Option<Duration> {
    let mut times = [Duration::ZERO; 9];
    let samples = times.get_mut(..replies.len())?;
    for (slot, value) in samples.iter_mut().zip(replies) {
        *slot = *value;
    }
    samples.sort_unstable();
    samples.get(samples.len() / 2).copied()
}

/// Only block bodies use this policy. Segment and rangeproof quotas stay independent.
impl Schedule<u64> {
    pub(crate) fn body_plan(
        &mut self,
        now: Instant,
        wanted: &[u64],
        available: &[SocketAddr],
    ) -> Vec<(SocketAddr, u64)> {
        if wanted.is_empty() || available.is_empty() {
            return Vec::new();
        }
        // Compare with two *recently responsive* peers, including ones in
        // cooldown. One exceptionally fast peer must not sideline all others.
        let mut recent: Vec<_> = self.peers.values().filter(|p| {
            p.responses.len() >= 3 && p.last_reply.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(3))
        }).filter_map(Use::median).collect();
        recent.sort_unstable();
        let reference = recent.get(1).copied();
        let slow_after = reference.map(|t| t.saturating_mul(3).max(Duration::from_millis(500)));
        let mut active = Vec::new();
        let mut reserve = Vec::new();
        for addr in available {
            let peer = self.peers.get(addr);
            let median = peer.and_then(Use::median);
            let slow = peer.is_some_and(|p| p.responses.len() >= 3)
                && median.zip(slow_after).is_some_and(|(rtt, limit)| rtt > limit);
            if !slow {
                active.push((*addr, (self.unanswered.contains(addr), median.unwrap_or_default())));
            } else if self.out_to(*addr) == 0 && peer.and_then(|p| p.last)
                .is_none_or(|sent| now.saturating_duration_since(sent) >= Duration::from_secs(6))
            {
                reserve.push(*addr);
            }
        }
        active.sort_by_key(|(_, order)| *order);
        let ready: Vec<_> = active.into_iter().map(|(addr, _)| addr).collect();
        let mut plan = Vec::new();
        // Hedge at most one of the first four missing heights per pass. Do
        // not let the slow source alone set the deadline for the whole queue.
        for &height in wanted.iter().take(4) {
            let mut after = self.hedge_after(height);
            if let Some(fast) = reference {
                after = after.min(fast.saturating_mul(3).max(Duration::from_secs(1)));
            }
            if let Some(addr) = self.hedge(now, height, after, &ready) {
                plan.push((addr, height));
                break;
            }
        }
        plan.extend(self.plan(now, wanted, &ready));
        if !reserve.is_empty() {
            // Probe with real work at the far end, not the next block needed.
            let tail: Vec<_> = wanted.iter().rev().copied().collect();
            plan.extend(self.plan(now, &tail, &reserve));
        }
        plan
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn local_storage_recovery_restarts_in_flight_timeouts() {
        let mut schedule = Schedule::new();
        let peer = SocketAddr::from(([127, 0, 0, 1], 3414));
        let before = Instant::now();
        assert_eq!(schedule.plan(before, &[1], &[peer]), vec![(peer, 1)]);

        let recovered = before + SEGMENT_TIMEOUT.saturating_mul(2);
        schedule.restart_waits(recovered);
        assert!(schedule.expire(recovered).is_empty());
        assert!(schedule.answered(peer, 1));
    }

    fn output(idx: u64) -> Piece {
        Piece::Output(SegmentIdentifier { height: 11, idx })
    }
    fn addr(n: u16) -> SocketAddr {
        format!("127.0.0.1:{n}").parse().unwrap()
    }

    #[test]
    fn churn_and_abandoned_windows_have_bounded_history() {
        let mut q = Schedule::new();
        let stats = Stats::new();
        let start = Instant::now();
        for i in 0..HISTORY_LIMIT * 4 {
            let peer = addr(u16::try_from(i).unwrap());
            let now = start + Duration::from_millis(u64::try_from(i).unwrap());
            stats.answer(peer, now);
            assert_eq!(q.plan(now, &[i], &[peer]), [(peer, i)]);
            q.take_reply(peer, i).unwrap();
            q.invalid(peer, i, now);
            q.forget(peer);
        }
        assert_eq!(stats.answered_since(start), HISTORY_LIMIT);
        assert_eq!(q.failed.len(), HISTORY_LIMIT);
        assert!(q.peers.is_empty());
        assert_eq!(q.out(), 0);
        q.withdraw(|_| true);
        assert!(q.failed.is_empty());
    }

    #[test]
    fn local_verification_and_network_return_do_not_penalize_waiting_peers() {
        let mut q = Schedule::new();
        let (a, b) = (addr(1), addr(2));
        let start = Instant::now();
        q.plan(start, &[1, 2], &[a, b]);
        let wake = start + SEGMENT_TIMEOUT;
        q.restart_waits(wake);
        assert!(q.expire(wake + ASK_GAP).is_empty());
        assert!(q.plan_with_backup(wake + ASK_GAP, &[1], &[b]).is_empty());
        assert_eq!(q.out(), 2);
        let due = wake + SEGMENT_TIMEOUT + ASK_GAP;
        assert!(q.expire_except(due, SEGMENT_TIMEOUT, |piece| *piece == 1).is_empty());
        assert_eq!(q.out(), 0);
        assert_eq!(q.peers[&a].silent, 0);
        assert_eq!(q.peers[&b].silent, 1);
        assert!(q.consume_duplicate(a, 1));
        assert_eq!(q.plan(due, &[2], &[a, b]), [(a, 2)]);
        let sent = q.take_reply(a, 2).unwrap();
        q.verified(a, 2, sent, 200, due + ASK_GAP);
        assert_eq!(q.take_recovery(), Some("timeout"));
    }

    #[test]
    fn a_failed_fast_reply_does_not_win_the_race_or_train_the_clock() {
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let mut q = Schedule::new();
        let start = Instant::now();
        assert_eq!(q.plan(start, &[7, 7, 7], &[a, b, c]), [(a, 7)]);
        let now = start + Duration::from_secs(1);
        assert_eq!(q.plan_with_backup(now, &[7], &[a, b, c]), [(b, 7)]);
        assert!(q.plan_with_backup(now + ASK_GAP, &[7], &[c]).is_empty());
        q.take_reply(a, 7).unwrap();
        q.invalid(a, 7, now);
        assert_eq!(q.peers[&a].median(), None);
        assert_eq!(q.out(), 1);
        let sent = q.take_reply(b, 7).unwrap();
        q.verified(b, 7, sent, 10, now + ASK_GAP);
        assert_eq!(q.take_recovery(), Some("invalid"));
        assert_eq!(q.take_recovery(), None);
        assert_eq!(q.out(), 0);
        assert_eq!(q.plan(now + ASK_GAP, &[8], &[a, b]), [(b, 8)]);
        // A failed peer remains usable alone and gets another chance later.
        assert_eq!(q.plan(now + ASK_GAP, &[9], &[a]), [(a, 9)]);
        q.withdraw(|_| true);
        assert_eq!(q.plan(now + SEGMENT_TIMEOUT * 2, &[10], &[a, b]), [(a, 10)]);
    }

    #[test]
    fn useful_speed_is_local_to_the_work_and_new_peers_get_a_trial() {
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let start = Instant::now();
        for (small, best) in [(true, a), (false, b)] {
            let mut q = Schedule::new();
            for i in 0..3 {
                let now = start + Duration::from_secs(i);
                for (peer, delay, size) in [(a, 100, 64 * 1024), (b, 300, 1024 * 1024)] {
                    assert_eq!(q.plan(now, &[i], &[peer]), [(peer, i)]);
                    let sent = q.take_reply(peer, i).unwrap();
                    q.verified(peer, i, sent, if small { 100 } else { size }, now + Duration::from_millis(delay));
                }
            }
            let now = start + Duration::from_secs(3);
            assert_eq!(q.plan(now, &[7], &[a, b]), [(best, 7)]);
            assert_eq!(q.plan(now, &[8], &[a, b, c]), [(c, 8)]);
        }
    }

    #[test]
    fn a_late_loser_neither_starts_another_hedge_nor_consumes_a_new_slot() {
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let mut q = Schedule::new();
        let start = Instant::now();
        q.plan(start, &[7], &[a]);
        let now = start + Duration::from_secs(1);
        assert_eq!(q.plan_with_backup(now, &[7], &[a, b]), [(b, 7)]);
        let sent = q.take_reply(b, 7).unwrap();
        q.verified(b, 7, sent, 123, now + ASK_GAP);
        assert!(q.plan_with_backup(now + Duration::from_secs(1), &[7], &[c]).is_empty());
        assert!(q.expire(start + SEGMENT_TIMEOUT + ASK_GAP).is_empty());
        assert_eq!(q.out(), 0);
        assert!(q.consume_duplicate(a, 7));
        assert_eq!(q.peers[&a].silent, 0);
        assert_eq!(q.peers[&a].median(), None);
    }

    /// One node is asked one thing at a time, a quarter second apart, and
    /// never more than four things at once - a node drops a peer that
    /// sends it too much.
    #[test]
    fn a_node_is_asked_slowly_and_little_at_a_time() {
        let t0 = Instant::now();
        let wanted: Vec<Piece> = (0..10).map(output).collect();
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &wanted, &[addr(1)]), vec![(addr(1), output(0))]);
        assert_eq!(s.plan(t0, &wanted, &[addr(1)]), vec![], "the same instant");
        assert_eq!(s.plan(t0 + ASK_GAP - Duration::from_millis(1), &wanted, &[addr(1)]), vec![]);
        assert_eq!(s.plan(t0 + ASK_GAP, &wanted, &[addr(1)]), vec![(addr(1), output(1))], "not what is already asked for");
        assert_eq!(s.plan(t0 + ASK_GAP * 2, &wanted, &[addr(1)]), vec![(addr(1), output(2))]);
        assert_eq!(s.plan(t0 + ASK_GAP * 3, &wanted, &[addr(1)]), vec![(addr(1), output(3))]);
        assert_eq!(s.plan(t0 + ASK_GAP * 4, &wanted, &[addr(1)]), vec![], "four are out");
        assert_eq!(s.out(), PER_PEER);
        // an answer makes room
        assert!(s.answered(addr(1), output(1)));
        assert!(!s.answered(addr(1), output(1)), "once");
        assert!(!s.answered(addr(2), output(2)), "asked of another");
        assert!(!s.answered(addr(1), output(7)), "never asked");
        assert_eq!(s.plan(t0 + ASK_GAP * 5, &wanted, &[addr(1)]), vec![(addr(1), output(1))], "the first that is wanted and not out");
        // nobody to ask
        assert_eq!(Schedule::<Piece>::new().plan(t0, &wanted, &[]), vec![]);
    }

    /// Several nodes share the work: one request each per round, to
    /// whoever has the fewest out.
    #[test]
    fn nodes_share_the_work() {
        let t0 = Instant::now();
        let wanted: Vec<Piece> = (0..10).map(output).collect();
        let peers = [addr(1), addr(2), addr(3)];
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &wanted, &peers), vec![(addr(1), output(0)), (addr(2), output(1)), (addr(3), output(2))]);
        assert!(s.answered(addr(2), output(1)));
        // the node with the fewest out comes first
        assert_eq!(
            s.plan(t0 + ASK_GAP, &wanted, &peers),
            vec![(addr(2), output(1)), (addr(1), output(3)), (addr(3), output(4))]
        );
        // a node that joins later is asked at once
        let more = [addr(1), addr(2), addr(3), addr(4)];
        assert_eq!(s.plan(t0 + ASK_GAP, &wanted, &more), vec![(addr(4), output(5))]);
    }

    /// A request that is not answered in time is given up, its piece goes
    /// to another node, and a node that leaves three in a row unanswered is
    /// named for leaving. One answer clears its record.
    #[test]
    fn silence_is_noticed() {
        let t0 = Instant::now();
        let wanted = [output(0)];
        let peers = [addr(1), addr(2)];
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &wanted, &peers), vec![(addr(1), output(0))]);
        assert_eq!(s.expire(t0 + SEGMENT_TIMEOUT), vec![]);
        assert_eq!(s.out(), 1, "not late yet");
        let t1 = t0 + SEGMENT_TIMEOUT + Duration::from_millis(1);
        assert_eq!(s.expire(t1), vec![]);
        assert_eq!(s.out(), 0);
        assert!(!s.answered(addr(1), output(0)), "an answer after the limit was not asked for any more");
        // the piece goes to the other node, though the first has less out
        assert_eq!(s.plan(t1, &wanted, &peers), vec![(addr(2), output(0))]);
        // with nobody else there, the same node is asked again
        let mut alone = Schedule::new();
        let only = [addr(1)];
        let mut now = t0;
        for round in 1..=MAX_SILENT {
            assert_eq!(alone.plan(now, &wanted, &only), vec![(addr(1), output(0))], "round {round}");
            now += SEGMENT_TIMEOUT + Duration::from_millis(1);
            let leave = alone.expire(now);
            assert_eq!(leave, if round == MAX_SILENT { vec![addr(1)] } else { vec![] }, "round {round}");
        }
        // an answer in between clears the record
        let mut s = Schedule::new();
        let mut now = t0;
        for _ in 0..MAX_SILENT - 1 {
            s.plan(now, &wanted, &only);
            now += SEGMENT_TIMEOUT + Duration::from_millis(1);
            assert_eq!(s.expire(now), vec![]);
        }
        s.plan(now, &wanted, &only);
        assert!(s.answered(addr(1), output(0)));
        s.plan(now + ASK_GAP, &wanted, &only);
        assert_eq!(s.expire(now + ASK_GAP + SEGMENT_TIMEOUT + Duration::from_millis(1)), vec![], "one in a row, not three");
        // segments nobody asked for: a few are answers that came late; a
        // node that keeps sending them is named for leaving
        let mut s = Schedule::<Piece>::new();
        for _ in 0..MAX_STRAY {
            assert!(!s.stray(addr(1)));
        }
        assert!(s.stray(addr(1)));
        let mut s = Schedule::new();
        for _ in 0..MAX_STRAY {
            assert!(!s.stray(addr(1)));
        }
        s.plan(t0, &wanted, &only);
        assert!(s.answered(addr(1), output(0)));
        assert!(!s.stray(addr(1)), "an answer that was asked for clears the record");
        assert!(!s.stray(addr(2)), "each node has its own");
        // a node that is gone: what it was asked goes to others at once
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &wanted, &peers), vec![(addr(1), output(0))]);
        s.forget(addr(1));
        assert_eq!(s.plan(t0, &wanted, &[addr(2)]), vec![(addr(2), output(0))]);
    }

    #[test]
    fn a_pause_of_the_program_does_not_make_peers_silent() {
        let t0 = Instant::now();
        let (a, b) = (addr(1), addr(2));
        let mut s = Schedule::new();
        let asked = s.plan(t0, &[1, 2, 3, 4], &[a, b]);
        assert!(!asked.is_empty());
        assert!(s.expire(t0 + Duration::from_millis(200)).is_empty());
        // the computer slept far longer than any timeout
        let woke = t0 + SEGMENT_TIMEOUT * 10;
        assert!(!s.overdue(woke, |_| true), "size fallback also sees a fresh wait");
        assert!(s.expire(woke).is_empty());
        assert!(!s.overdue(woke, |_| true), "the requests wait afresh");
        // silence after waking is still silence: looked at in time, the
        // requests come due a timeout after the wake
        let half = woke + SEGMENT_TIMEOUT / 2;
        assert!(s.expire(half).is_empty());
        let due = woke + SEGMENT_TIMEOUT + Duration::from_millis(1);
        assert!(due.saturating_duration_since(half) <= PAUSE);
        assert!(s.overdue(due, |_| true));
        s.expire(due);
        assert!(!s.overdue(due, |_| true), "the late requests were given up");
    }

    #[test]
    fn a_piece_unreadable_too_often_is_not_asked_again() {
        let now = Instant::now();
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let mut s = Schedule::new();
        assert!(s.retry_elsewhere(1, a, now));
        assert!(s.retry_elsewhere(1, b, now));
        // a copy that could be read forgives the piece
        s.accepted(1);
        assert!(s.retry_elsewhere(1, c, now));
        assert!(s.retry_elsewhere(1, a, now));
        assert!(!s.retry_elsewhere(1, b, now), "three unreadable copies: the program's fault");
        // a sole source counts as well, and other pieces are not touched
        assert!(s.retry_elsewhere(2, a, now));
        assert!(s.retry_elsewhere(2, a, now + SEGMENT_TIMEOUT));
        assert!(!s.retry_elsewhere(2, a, now + SEGMENT_TIMEOUT + SEGMENT_TIMEOUT));
        assert!(s.retry_elsewhere(3, a, now));
    }

    #[test]
    fn unreadable_copies_back_off_per_piece_and_source() {
        let now = Instant::now();
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let mut s = Schedule::new();
        s.retry_elsewhere(1, a, now);
        assert_eq!(s.plan(now, &[1, 2], &[a, b]), vec![(b, 1), (a, 2)]);
        assert!(s.answered(b, 1));
        s.retry_elsewhere(1, b, now);
        assert!(s.plan(now + ASK_GAP, &[1], &[a, b]).is_empty());
        assert_eq!(s.plan(now + ASK_GAP, &[1], &[a, b, c]), vec![(c, 1)]);
        s.forget(c);
        assert_eq!(s.plan(now + SEGMENT_TIMEOUT, &[1], &[a]), vec![(a, 1)]);
    }

    fn sampled(now: Instant, delay_ms: u64) -> Use {
        Use {
            last: Some(now - Duration::from_secs(1)),
            last_reply: Some(now),
            responses: [Duration::from_millis(delay_ms); 3].into(),
            ..Use::default()
        }
    }

    #[test]
    fn two_fresh_output_donors_protect_the_head_and_probe_the_far_end() {
        let (a, b, slow, fresh) = (addr(1), addr(2), addr(3), addr(4));
        let mut q = Schedule::new();
        let t = Instant::now() + Duration::from_secs(10);
        q.peers.insert(a, sampled(t, 100));
        q.peers.insert(b, sampled(t, 150));
        let mut laggard = sampled(t, 2000);
        laggard.last = Some(t - Duration::from_secs(7));
        q.peers.insert(slow, laggard);
        let wanted: Vec<_> = (0..16).map(output).collect();
        let pool = q.output_pool(t, &[slow, fresh, a, b]).unwrap();
        assert_eq!(pool.plan(&mut q, t, &wanted),
            [(a, output(0)), (b, output(1)), (slow, output(15)), (fresh, output(14))]);
        // Both fast peers are busy with other data. Do not pile several
        // more transfers behind either unproven or lagging requests.
        let now = t + ASK_GAP;
        let pool = q.output_pool(now, &[slow, fresh]).unwrap();
        assert!(pool.plan(&mut q, now, &wanted).is_empty());
        assert!(q.output_pool(t + Duration::from_secs(6), &[slow]).is_none());
        q.forget(a);
        // The formerly slow source is now one of the two best.
        let pool = q.output_pool(now, &[slow, b]).unwrap();
        assert_eq!(pool.primary, [slow, b]);
        q.forget(b);
        assert!(q.output_pool(now, &[slow, b]).is_none());
        assert_eq!(q.plan(now, &[output(0)], &[slow]), [(slow, output(0))]);
    }

    #[test]
    fn an_idle_interval_does_not_reset_the_slow_donor_probe_clock() {
        let (a, b, slow) = (addr(1), addr(2), addr(3));
        let now = Instant::now() + Duration::from_secs(3);
        let mut q = Schedule::new();
        for peer in [a, b] { q.peers.insert(peer, sampled(now, 150)); }
        let mut laggard = sampled(now, 1800);
        laggard.last = Some(now - Duration::from_secs(2));
        q.peers.insert(slow, laggard);
        let pool = q.output_pool(now, &[a, b, slow]).unwrap();
        assert_eq!(pool.plan(&mut q, now, &(0..8).map(output).collect::<Vec<_>>()),
            [(a, output(0)), (b, output(1))]);
        let pool = q.output_pool(now, &[slow]).unwrap();
        assert_eq!(pool.plan(&mut q, now, &[output(2)]), [(slow, output(2))]);
    }

    #[test]
    fn reserve_recovers_unassigned_head_even_while_the_tail_is_in_flight() {
        let (a, b, fresh) = (addr(1), addr(2), addr(3));
        let now = Instant::now() + Duration::from_secs(2);
        let mut q = Schedule::new();
        for peer in [a, b] { q.peers.insert(peer, sampled(now, 150)); }
        assert_eq!(q.plan(now, &[output(207)], &[a]), [(a, output(207))]);
        let pool = q.output_pool(now, &[fresh]).unwrap();
        assert_eq!(pool.plan(&mut q, now, &[output(206), output(207)]), [(fresh, output(206))]);
    }

    #[test]
    fn idle_archive_does_not_wait_for_busy_fast_peers_at_the_last_piece() {
        let (a, b, slow) = (addr(1), addr(2), addr(3));
        let now = Instant::now() + Duration::from_secs(2);
        let mut q = Schedule::new();
        for peer in [a, b] { q.peers.insert(peer, sampled(now, 150)); }
        q.peers.insert(slow, sampled(now, 1800));
        let pool = q.output_pool(now, &[slow]).unwrap();
        assert!(pool.primary.is_empty());
        assert_eq!(pool.plan(&mut q, now, &[output(207)]), [(slow, output(207))]);
        assert!(pool.plan(&mut q, now + ASK_GAP, &[output(207)]).is_empty());
    }

    #[test]
    fn output_plan_keeps_parallelism_when_the_whole_network_is_slow() {
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let now = Instant::now() + Duration::from_secs(2);
        let mut q = Schedule::new();
        q.peers.insert(a, sampled(now, 100));
        q.peers.insert(b, sampled(now, 3000));
        q.peers.insert(c, sampled(now, 3500));
        assert!(q.output_pool(now, &[a, b, c]).is_none());
        assert_eq!(q.plan(now, &[output(0), output(1), output(2)], &[a, b, c]).len(), 3);
    }

    #[test]
    fn output_head_rescue_obeys_quota_and_no_probe_steals_the_tail_at_completion() {
        let (a, b, c, fresh) = (addr(1), addr(2), addr(3), addr(4));
        let t = Instant::now() + Duration::from_secs(2);
        let mut q = Schedule::new();
        for peer in [a, b, c] { q.peers.insert(peer, sampled(t, 150)); }
        let head = output(0);
        assert_eq!(q.plan(t, &[head], &[a]), [(a, head)]);
        let now = t + Duration::from_millis(1500);
        let pool = q.output_pool(now, &[a, b, c, fresh]).unwrap();
        assert_eq!(pool.primary, [b, c]);
        assert_eq!(q.hedge(now - Duration::from_millis(1), head, pool.rescue, &pool.primary), None);
        assert_eq!(q.hedge(now, head, pool.rescue, &pool.primary), Some(b));
        assert_eq!(q.hedge(now, head, pool.rescue, &pool.primary), None);
        assert_eq!(pool.plan(&mut q, now, &[head, output(1), output(2)]), [(c, output(1))]);
        assert_eq!((q.out_to(a), q.out_to(b), q.out_to(c), q.out_to(fresh)), (1, 1, 1, 0));
    }

    #[test]
    fn slow_body_sources_get_tail_probes_and_rejoin_after_recovery() {
        let (a, b, slow) = (addr(1), addr(2), addr(3));
        let mut q = Schedule::new();
        let t = Instant::now() + Duration::from_secs(10);
        for (p, ms) in [(a, 80), (b, 100), (slow, 900)] {
            q.peers.insert(p, sampled(t, ms));
        }
        let peers = [slow, b, a];
        assert_eq!(q.body_plan(t, &[1, 2, 3], &peers), [(a, 1), (b, 2)]);
        assert!(q.body_plan(t, &[3], &[slow]).is_empty());
        // Different slots, same policy while the fast links cool down.
        let t = t + Duration::from_secs(6);
        q.peers.insert(a, sampled(t, 80));
        q.peers.insert(b, sampled(t, 100));
        let probe = q.body_plan(t, &[3, 4, 5, 6], &peers);
        assert_eq!(probe, [(a, 3), (b, 4), (slow, 6)]);
        assert!(q.answered_at(slow, 6, t + Duration::from_millis(90)));
        assert!(q.body_plan(t + ASK_GAP, &[5], &[slow]).is_empty());
        // No fresh alternatives: a previously slow peer is immediately usable.
        assert_eq!(q.body_plan(t + Duration::from_secs(3), &[5], &[slow]), [(slow, 5)]);
        q.forget(slow);
        assert!(!q.peers.contains_key(&slow));
    }

    #[test]
    fn a_redundant_archive_request_keeps_its_quota_without_penalizing_the_peer() {
        let (a, b) = (addr(1), addr(2));
        let mut q = Schedule::new();
        let t = Instant::now();
        for i in 0..3 {
            let sent = t + Duration::from_secs(i);
            let piece = output(i);
            assert_eq!(q.plan(sent, &[piece], &[a]), [(a, piece)]);
            assert_eq!(q.hedge(sent, piece, Duration::ZERO, &[b]), Some(b));
            assert!(q.answered_at(b, piece, sent));
            q.accepted(piece);
        }
        assert_eq!(q.out_to(a), 3);
        assert!(q.expire_after(t + Duration::from_secs(61), Duration::from_secs(60)).is_empty());
        assert_eq!(q.out_to(a), 2);
        assert!(q.expire_after(t + Duration::from_secs(63), Duration::from_secs(60)).is_empty());
        assert_eq!(q.out_to(a), 0);
        assert_eq!(q.peers[&a].silent, 0);
    }

    #[test]
    fn one_fast_peer_cannot_exclude_every_other_source() {
        let (a, b) = (addr(1), addr(2));
        let mut q = Schedule::new();
        let t = Instant::now() + Duration::from_secs(2);
        q.peers.insert(a, sampled(t, 50));
        q.peers.insert(b, sampled(t, 1100));
        assert_eq!(q.body_plan(t, &[1, 2], &[b, a]), [(a, 1), (b, 2)]);
    }

    /// Leaving and coming back does not turn a node that kept requests to itself
    /// into one that nobody knows and everybody tries first.
    #[test]
    fn a_node_that_left_requests_unanswered_comes_back_behind_the_proven() {
        let (proven, silent) = (addr(1), addr(2));
        let mut q = Schedule::new();
        let t = Instant::now() + Duration::from_secs(2);
        q.peers.insert(proven, sampled(t, 50));
        assert_eq!(q.body_plan(t, &[1], &[proven, silent]), [(silent, 1)], "a new node is tried at once");
        q.forget(silent);
        assert_eq!(q.body_plan(t + ASK_GAP, &[1], &[proven, silent]), [(proven, 1)]);
        // an answer clears the record
        assert_eq!(q.body_plan(t + ASK_GAP, &[2], &[silent]), [(silent, 2)]);
        assert!(q.answered_at(silent, 2, t + ASK_GAP));
        assert!(q.unanswered.is_empty());
    }

    #[test]
    fn slow_second_height_can_be_hedged_before_the_first_completes() {
        let (a, b, slow) = (addr(1), addr(2), addr(3));
        let mut q = Schedule::new();
        let t = Instant::now() + Duration::from_secs(2);
        q.peers.insert(a, sampled(t, 100));
        q.peers.insert(b, sampled(t, 150));
        q.peers.insert(slow, sampled(t, 1100));
        assert_eq!(q.plan(t, &[2], &[slow]), [(slow, 2)]);
        assert_eq!(q.plan(t + Duration::from_millis(700), &[1], &[a]), [(a, 1)]);
        let later = t + Duration::from_secs(1);
        assert_eq!(q.body_plan(later, &[1, 2], &[b]), [(b, 2)]);
        assert!(q.body_plan(later + ASK_GAP, &[2], &[a]).is_empty());
        assert!(q.answered_at(b, 2, later + ASK_GAP));
        assert!(q.answered_at(slow, 2, later + ASK_GAP));
        assert_eq!(q.out(), 1);
    }

    #[test]
    fn hedge_uses_the_first_senders_median_response() {
        let now = Instant::now();
        let first = addr(1);
        let second = addr(2);
        let mut schedule = Schedule::new();
        for (i, delay) in [1, 2, 8].into_iter().enumerate() {
            let t = now + Duration::from_secs(u64::try_from(i).unwrap_or_default().saturating_mul(10));
            assert_eq!(schedule.plan(t, &[i], &[first]), vec![(first, i)]);
            assert!(schedule.answered_at(first, i, t + Duration::from_secs(delay)));
        }
        let t = now + Duration::from_secs(40);
        assert_eq!(schedule.plan(t, &[4], &[first]), vec![(first,4)]);
        let threshold = schedule.hedge_after(4);
        assert_eq!(threshold, Duration::from_secs(6));
        assert_eq!(schedule.hedge(t + threshold - Duration::from_millis(1), 4, threshold, &[first,second]), None);
        assert_eq!(schedule.hedge(t + threshold, 4, threshold, &[first,second]), Some(second));
    }

    /// Requests can be taken back: they are waited for no longer, nobody
    /// is held silent for them, and a peer is asked no sooner because of
    /// it.
    #[test]
    fn requests_are_taken_back() {
        let t0 = Instant::now();
        let large = |idx| Piece::Output(SegmentIdentifier { height: 15, idx });
        let is_large = |piece: &Piece| matches!(piece, Piece::Output(id) if id.height == 15);
        let peers = [addr(1), addr(2)];
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &[large(0), output(7)], &peers), vec![(addr(1), large(0)), (addr(2), output(7))]);
        // overdue: asked for longer ago than an answer is waited for
        assert!(!s.overdue(t0 + SEGMENT_TIMEOUT, is_large));
        let t1 = t0 + SEGMENT_TIMEOUT + Duration::from_millis(1);
        assert!(s.overdue(t1, is_large));
        assert!(!s.overdue(t1, |piece| *piece == output(3)), "only what is asked about");
        assert!(s.overdue(t1, |piece| *piece == output(7)));
        // taken back: the request is gone, the other one is not
        s.withdraw(is_large);
        assert_eq!((s.out(), s.out_to(addr(1)), s.out_to(addr(2))), (1, 0, 1));
        assert!(!s.overdue(t1, is_large));
        assert!(!s.answered(addr(1), large(0)), "an answer to it was not asked for any more");
        assert!(s.answered(addr(2), output(7)));
        // nobody was silent: three more unanswered requests before the peer is left
        let only = [addr(1)];
        let mut now = t1;
        for round in 1..=MAX_SILENT {
            assert_eq!(s.plan(now, &[output(0)], &only), vec![(addr(1), output(0))], "round {round}");
            now += SEGMENT_TIMEOUT + Duration::from_millis(1);
            assert_eq!(s.expire(now), if round == MAX_SILENT { vec![addr(1)] } else { vec![] }, "round {round}");
        }
        // and the piece that was taken back is not remembered against the
        // peer: it would be asked of that peer first again
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &[large(0)], &peers), vec![(addr(1), large(0))]);
        assert_eq!(s.expire(t1), vec![]);
        s.withdraw(is_large);
        assert_eq!(s.plan(t1, &[large(0)], &peers), vec![(addr(1), large(0))]);
        // a peer is asked no sooner for it
        let mut s = Schedule::new();
        assert_eq!(s.plan(t0, &[large(0)], &only), vec![(addr(1), large(0))]);
        s.withdraw(is_large);
        assert_eq!(s.plan(t0 + ASK_GAP - Duration::from_millis(1), &[output(0)], &only), vec![]);
        assert_eq!(s.plan(t0 + ASK_GAP, &[output(0)], &only), vec![(addr(1), output(0))]);
    }

    /// What everything waits on is asked of a second peer once the first
    /// has kept it long enough - not before, not of the same peer, not a
    /// third time; the second peer has to have room and must not have
    /// been asked just now. Either answer closes its own request.
    #[test]
    fn what_everything_waits_on_is_asked_twice() {
        let mut s: Schedule<u64> = Schedule::new();
        let t0 = Instant::now();
        let (a, b, c) = (addr(1), addr(2), addr(3));
        let peers = [a, b, c];
        assert_eq!(s.plan(t0, &[7], &peers), vec![(a, 7)]);
        let after = Duration::from_secs(3);
        assert_eq!(s.hedge(t0 + Duration::from_secs(2), 7, after, &peers), None, "not yet");
        assert_eq!(s.hedge(t0 + after, 7, after, &[a]), None, "nobody else");
        assert_eq!(s.hedge(t0 + after, 8, after, &peers), None, "not asked at all");
        let second = s.hedge(t0 + after, 7, after, &peers).unwrap();
        assert_ne!(second, a);
        assert_eq!(s.hedge(t0 + after * 3, 7, after, &peers), None, "a third time: no");
        assert_eq!(s.out(), 2);
        // the second answers: its request is closed, the first is still out
        assert!(s.answered(second, 7));
        assert_eq!(s.out(), 1);
        assert!(s.answered(a, 7), "the first may still answer");
        // a peer asked just now, or without room, is not the second
        let mut s: Schedule<u64> = Schedule::new();
        assert_eq!(s.plan(t0, &[1], &[a]), vec![(a, 1)]);
        assert_eq!(s.plan(t0, &[2], &[b]), vec![(b, 2)]);
        assert_eq!(s.hedge(t0 + Duration::from_millis(100), 1, Duration::ZERO, &[a, b]), None, "b was asked just now");
        assert_eq!(s.hedge(t0 + ASK_GAP, 1, Duration::ZERO, &[a, b]), Some(b));
        let mut s: Schedule<u64> = Schedule::new();
        let t = t0 + ASK_GAP * 10;
        for (round, piece) in (0u32..).zip(10..10 + PER_PEER as u64) {
            assert_eq!(s.plan(t + ASK_GAP * round, &[piece], &[b]), vec![(b, piece)]);
        }
        assert_eq!(s.plan(t, &[1], &[a]), vec![(a, 1)]);
        assert_eq!(s.hedge(t + ASK_GAP * 20, 1, Duration::ZERO, &[a, b]), None, "b has no room");
    }
}
