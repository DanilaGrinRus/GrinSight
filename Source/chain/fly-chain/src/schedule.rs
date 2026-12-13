//! Whom to ask for which piece of the state, and when to stop waiting.
//!
//! A node answers a request for a segment or it does not answer at all:
//! there is no "I do not have it". So every request has a time limit, and a
//! piece that was not answered is asked of somebody else. A node also
//! counts what it is sent and drops a peer it finds too talkative; requests
//! to one node are therefore spaced out and few at a time.
use grin_core::core::SegmentIdentifier;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 0.5.2: what the requests of one kind of work came to, for the measurements
/// of the stages of synchronisation: how many were repeated to a second peer
/// and which peers answered. Counted for the life of the process; a stage
/// takes the difference.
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
            Some(known) => known.1 = now,
            None => list.push((from, now)),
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
    piece: K,
    addr: SocketAddr,
    at: Instant,
}

#[derive(Default)]
struct Use {
    last: Option<Instant>,
    last_reply: Option<Instant>,
    responses: std::collections::VecDeque<Duration>,
    silent: u32,
    stray: u32,
}

/// The requests that are out and what each peer has been asked. `K` names
/// what is asked for: a piece of the state, or a block by its height.
pub struct Schedule<K> {
    out: Vec<Out<K>>,
    peers: HashMap<SocketAddr, Use>,
    /// The last source that timed out or gave an unreadable copy of a piece.
    failed: Vec<(K, SocketAddr)>,
    /// A source whose answer we could not use. Only this piece waits.
    deferred: Vec<Out<K>>,
    /// Every unreadable copy of a piece not taken yet, by its source.
    unreadable: Vec<(K, SocketAddr)>,
    /// When the requests were last looked at for their age.
    looked: Option<Instant>,
    /// Where repeats and answers are counted, for a schedule that is measured.
    stats: Option<&'static Stats>,
}

/// A gap this long between two looks means this program did not run (the
/// computer slept, the phone froze the process): nobody was silent then.
/// The looks come every fraction of a second while requests are out.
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
            peers: HashMap::new(),
            failed: Vec::new(),
            deferred: Vec::new(),
            unreadable: Vec::new(),
            looked: None,
            stats: None,
        }
    }

    /// A schedule whose repeats and answers are counted in `stats`.
    pub(crate) fn counted(stats: &'static Stats) -> Schedule<K> {
        Schedule { stats: Some(stats), ..Schedule::new() }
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

    /// Whether this peer has been asked for this piece and has not answered yet.
    pub(crate) fn asked(&self, from: SocketAddr, piece: K) -> bool {
        self.out.iter().any(|request| request.addr == from && request.piece == piece)
    }

    /// The requests to send now. Of the `wanted` pieces, in their order,
    /// each one not already asked for goes to a peer that has room, has not
    /// been asked anything for [`ASK_GAP`] and gets nothing else in this
    /// round - the one with the fewest requests out, and not the one that
    /// last left this piece unanswered if there is another peer at all.
    pub fn plan(&mut self, now: Instant, wanted: &[K], peers: &[SocketAddr]) -> Vec<(SocketAddr, K)> {
        let mut plan: Vec<(SocketAddr, K)> = Vec::new();
        for piece in wanted {
            if self.out.iter().any(|o| o.piece == *piece) {
                continue;
            }
            let avoid = self.failed.iter().find(|(failed, _)| failed == piece).map(|(_, addr)| *addr);
            let eligible = peers.iter().filter(|addr| self.can_retry(*piece, **addr, now));
            let others = eligible.clone().any(|addr| Some(*addr) != avoid);
            let choice = eligible
                .filter(|addr| !(others && Some(**addr) == avoid))
                .filter(|addr| !plan.iter().any(|(taken, _)| taken == *addr))
                .filter(|addr| self.out_to(**addr) < PER_PEER)
                .filter(|addr| {
                    let last = self.peers.get(*addr).and_then(|peer| peer.last);
                    last.is_none_or(|last| now.saturating_duration_since(last) >= ASK_GAP)
                })
                .min_by_key(|addr| self.out_to(**addr))
                .copied();
            let Some(addr) = choice else {
                continue;
            };
            plan.push((addr, *piece));
        }
        for (addr, piece) in &plan {
            self.out.push(Out {
                redundant: false,
                piece: *piece,
                addr: *addr,
                at: now,
            });
            self.peers.entry(*addr).or_default().last = Some(now);
        }
        plan
    }

    /// Retry a checked but unreadable answer elsewhere. A sole source can
    /// serve this piece again after a timeout and other pieces immediately.
    /// False when the piece has come unreadable too often to ask again.
    pub(crate) fn retry_elsewhere(&mut self, piece: K, addr: SocketAddr, now: Instant) -> bool {
        self.unreadable.push((piece, addr));
        if self.unreadable.iter().filter(|(p, _)| *p == piece).count() >= UNREADABLE_LIMIT {
            return false;
        }
        self.failed.retain(|(failed, _)| *failed != piece);
        self.failed.push((piece, addr));
        self.deferred.retain(|o| (o.piece != piece || o.addr != addr) && now.saturating_duration_since(o.at) < SEGMENT_TIMEOUT);
        self.deferred.push(Out { redundant: false, piece, addr, at: now });
        true
    }

    pub(crate) fn awaiting_readable_copy(&self, piece: K) -> bool {
        self.deferred.iter().any(|o| o.piece == piece)
    }

    fn can_retry(&self, piece: K, addr: SocketAddr, now: Instant) -> bool {
        !self.deferred.iter().any(|o| o.piece == piece && o.addr == addr && now.saturating_duration_since(o.at) < SEGMENT_TIMEOUT)
    }

    pub(crate) fn elapsed(&self, from: SocketAddr, piece: K, now: Instant) -> Option<Duration> {
        self.out.iter().find(|o| o.addr == from && o.piece == piece)
            .map(|o| now.saturating_duration_since(o.at))
    }

    pub(crate) fn consume_duplicate(&mut self, from: SocketAddr, piece: K) -> bool {
        let Some(at) = self.out.iter().position(|o| o.redundant && o.addr == from && o.piece == piece)
        else { return false };
        self.out.swap_remove(at);
        true
    }

    pub(crate) fn accepted(&mut self, piece: K) {
        for other in self.out.iter_mut().filter(|o| o.piece == piece) {
            other.redundant = true;
        }
        self.deferred.retain(|o| o.piece != piece);
        self.unreadable.retain(|(p, _)| *p != piece);
    }

    /// Ask a second peer for `piece` when the one asked has not answered
    /// it for `after`: for what everything else waits on, so that one slow
    /// or silent peer holds nothing up until its time is out. Only one
    /// second peer, with room, not asked anything for [`ASK_GAP`]; the
    /// first request stays out and is answered or expires as before.
    pub fn hedge(&mut self, now: Instant, piece: K, after: Duration, peers: &[SocketAddr]) -> Option<SocketAddr> {
        let mut asked = self.out.iter().filter(|o| o.piece == piece);
        let first = asked.next()?;
        if asked.next().is_some() || now.saturating_duration_since(first.at) < after {
            return None;
        }
        let first = first.addr;
        let choice = peers
            .iter()
            .filter(|addr| **addr != first)
            .filter(|addr| self.can_retry(piece, **addr, now))
            .filter(|addr| self.out_to(**addr) < PER_PEER)
            .filter(|addr| {
                let last = self.peers.get(*addr).and_then(|peer| peer.last);
                last.is_none_or(|last| now.saturating_duration_since(last) >= ASK_GAP)
            })
            .min_by_key(|addr| self.out_to(**addr))
            .copied()?;
        self.out.push(Out {
            redundant: false,
            piece,
            addr: choice,
            at: now,
        });
        self.peers.entry(choice).or_default().last = Some(now);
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
        let Some(at) = self.out.iter().position(|o| o.addr == from && o.piece == piece) else {
            return false;
        };
        let sent = self.out.swap_remove(at).at;
        self.failed.retain(|(failed, _)| *failed != piece);
        let peer = self.peers.entry(from).or_default();
        if peer.responses.len() == 9 {
            peer.responses.pop_front();
        }
        peer.responses.push_back(now.saturating_duration_since(sent));
        peer.last_reply = Some(now);
        peer.silent = 0;
        peer.stray = 0;
        if let Some(stats) = self.stats {
            stats.answer(from, now);
        }
        true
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
        self.observe_clock(now);
        let mut leave = Vec::new();
        let (late, waiting): (Vec<Out<K>>, Vec<Out<K>>) = std::mem::take(&mut self.out)
            .into_iter()
            .partition(|o| now.saturating_duration_since(o.at) > timeout);
        self.out = waiting;
        for o in late {
            if o.redundant { continue; }
            self.failed.retain(|(failed, _)| *failed != o.piece);
            self.failed.push((o.piece, o.addr));
            let peer = self.peers.entry(o.addr).or_default();
            peer.silent = peer.silent.saturating_add(1);
            if peer.silent >= MAX_SILENT && !leave.contains(&o.addr) {
                leave.push(o.addr);
            }
        }
        leave
    }

    /// Whether a request for one of the pieces `which` names has waited
    /// longer than [`SEGMENT_TIMEOUT`].
    pub fn overdue(&mut self, now: Instant, which: impl Fn(&K) -> bool) -> bool {
        self.observe_clock(now);
        self.out.iter().any(|o| which(&o.piece) && now.saturating_duration_since(o.at) > SEGMENT_TIMEOUT)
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

    /// Take back the requests for the pieces `which` names: they are
    /// waited for no longer, and nobody is held to have left them
    /// unanswered. When each was asked stays counted, so a peer is asked
    /// no faster for it.
    pub fn withdraw(&mut self, which: impl Fn(&K) -> bool) {
        self.out.retain(|o| !which(&o.piece));
        self.failed.retain(|(piece, _)| !which(piece));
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
        self.out.retain(|o| o.addr != addr);
        self.peers.remove(&addr);
        self.failed.retain(|(_, failed)| *failed != addr);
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
                active.push((*addr, median.unwrap_or_default()));
            } else if self.out_to(*addr) == 0 && peer.and_then(|p| p.last)
                .is_none_or(|sent| now.saturating_duration_since(sent) >= Duration::from_secs(6))
            {
                reserve.push(*addr);
            }
        }
        active.sort_by_key(|(_, rtt)| *rtt);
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
