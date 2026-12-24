//! Candidate routing for genesis and the historical runs of a local GSHP1.
use crate::net::Route;
use crate::node::{addresses_on, MAX_CANDIDATES};
use fly_chain_headers::{hash_bytes, Net};
use grin_core::core::BlockHeader;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

const MIN_HEADERS_PER_SECOND: u64 = 200;
const SLOW_BATCHES: u8 = 3;
/// Below this a peer is left again and again, not only once. An honest slow
/// link is faster, and leaving it over and over costs more than it saves.
const CRAWL_HEADERS_PER_SECOND: u64 = 25;

/// Begin at the tip of the verified tail, then at distances 1, 2, 4, ...
/// Include its earliest retained hash if it would otherwise be skipped.
pub(super) fn locator(tail: &VecDeque<BlockHeader>) -> Vec<[u8; 32]> {
    let limit = usize::try_from(grin_p2p::MAX_LOCATORS).unwrap_or_default();
    let mut hashes = Vec::new();
    let Some(last) = tail.len().checked_sub(1) else {
        return hashes;
    };
    let mut distance = 0usize;
    while hashes.len().saturating_add(1) < limit && distance < last {
        if let Some(header) = tail.get(last.saturating_sub(distance)) {
            hashes.push(hash_bytes(header));
        }
        distance = distance.saturating_mul(2).max(1);
    }
    if let Some(earliest) = tail.front() {
        hashes.push(hash_bytes(earliest));
    }
    hashes
}

#[derive(Default)]
struct Speed {
    slow_in_a_row: u8,
    moved_at: u64,
}

/// Live throughput affects transfer order. It conveys no trust or work.
#[derive(Default)]
pub(crate) struct Rates {
    fastest: u64,
    moved: u64,
    speeds: BTreeMap<SocketAddr, Speed>,
}

impl Rates {
    pub(crate) fn rank(&self, addr: SocketAddr) -> u64 {
        self.speeds.get(&addr).map_or(0, |speed| speed.moved_at)
    }

    pub(crate) fn retain(&mut self, active: impl Fn(&SocketAddr) -> bool) {
        self.speeds.retain(|addr, _| active(addr));
    }

    /// True when a peer is moved to the back of the queue: once for being
    /// slow, and after every few batches in a row at a crawl. Otherwise one
    /// real header per reply would let it hold a history range for good.
    pub(crate) fn observe(&mut self, addr: SocketAddr, count: usize, took: Duration) -> bool {
        if count == 0 {
            return false;
        }
        // Faster replies than the enforced request cadence cannot yield
        // higher sustained throughput for a single connection.
        let took = took.max(crate::probe::ASK_GAP);
        let count = u128::from(u64::try_from(count).unwrap_or(u64::MAX));
        let per_second = count
            .saturating_mul(Duration::from_secs(1).as_nanos())
            .checked_div(took.as_nanos().max(1))
            .unwrap_or_default();
        let per_second = u64::try_from(per_second).unwrap_or(u64::MAX);
        self.fastest = self.fastest.max(per_second);
        let speed = self.speeds.entry(addr).or_default();
        if per_second >= MIN_HEADERS_PER_SECOND && per_second.saturating_mul(4) >= self.fastest {
            *speed = Speed::default();
            return false;
        }
        if speed.moved_at != 0 && per_second >= CRAWL_HEADERS_PER_SECOND {
            speed.slow_in_a_row = 0;
            return false;
        }
        speed.slow_in_a_row = speed.slow_in_a_row.saturating_add(1);
        if speed.slow_in_a_row < SLOW_BATCHES {
            return false;
        }
        speed.slow_in_a_row = 0;
        self.moved = self.moved.saturating_add(1);
        speed.moved_at = self.moved;
        true
    }
}

/// The data-only bootstrap pool. A referred address is never passed to the
/// follower's control links or used as a source for address discovery itself.
pub(super) struct Pool {
    net: Net,
    route: Route,
    names: Vec<String>,
    named: Vec<SocketAddr>,
    referred: Vec<SocketAddr>,
    asked: BTreeSet<SocketAddr>,
    excluded: BTreeSet<SocketAddr>,
    rates: Rates,
}

impl Pool {
    pub(super) fn new(net: Net, names: &[String], route: Route, excluded: BTreeSet<SocketAddr>) -> Self {
        let mut named = addresses_on(net, names, &route);
        named.retain(|addr| !excluded.contains(addr));
        Self {
            net,
            route,
            names: names.to_vec(),
            named,
            excluded,
            referred: Vec::new(),
            asked: BTreeSet::new(),
            rates: Rates::default(),
        }
    }

    pub(super) fn refresh(&mut self) {
        self.named = addresses_on(self.net, &self.names, &self.route);
        self.named.retain(|addr| !self.excluded.contains(addr));
        self.referred.retain(|addr| !self.named.contains(addr));
        self.referred.truncate(MAX_CANDIDATES.saturating_sub(self.named.len()));
        self.asked.retain(|addr| self.named.contains(addr));
        self.rates.retain(|addr| self.named.contains(addr) || self.referred.contains(addr));
    }

    pub(super) fn candidates(&self) -> Vec<SocketAddr> {
        let mut result: Vec<_> = self.named.iter().chain(&self.referred).copied().collect();
        result.sort_by_key(|addr| self.rates.rank(*addr));
        result
    }

    pub(super) fn observe(&mut self, addr: SocketAddr, count: usize, took: Duration) -> bool {
        (self.named.contains(&addr) || self.referred.contains(&addr))
            && self.rates.observe(addr, count, took)
    }

    pub(super) fn begin_discovery(&mut self, addr: SocketAddr, usable: usize) -> bool {
        usable < 2
            && self.named.contains(&addr)
            && self.referred.len() < crate::bulk_peers::LIMIT
            && self.named.len().saturating_add(self.referred.len()) < MAX_CANDIDATES
            && self.asked.insert(addr)
    }

    pub(super) fn add_referrals(&mut self, addrs: Vec<SocketAddr>) {
        let slots = MAX_CANDIDATES
            .saturating_sub(self.named.len().saturating_add(self.referred.len()))
            .min(crate::bulk_peers::LIMIT.saturating_sub(self.referred.len()));
        let unseen = addrs
            .into_iter()
            .filter(|addr| !self.excluded.contains(addr) && !self.named.contains(addr) && !self.referred.contains(addr));
        let accepted = crate::bulk_peers::candidates(unseen, self.net == Net::Automated);
        self.referred.extend(accepted.into_iter().take(slots));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_exclusions_survive_refresh_and_referrals() {
        let bad = SocketAddr::from(([127, 0, 0, 1], 9001));
        let good = SocketAddr::from(([127, 0, 0, 1], 9002));
        let mut pool = Pool::new(Net::Automated, &[bad.to_string(), good.to_string()], Route::Native, BTreeSet::from([bad]));
        assert_eq!(pool.candidates(), [good]);
        pool.refresh();
        pool.add_referrals(vec![bad]);
        assert_eq!(pool.candidates(), [good]);
    }

    #[test]
    fn genesis_locator_includes_a_recent_common_ancestor() {
        let headers = fly_chain_state::testkit::Source::thin(12).headers();
        let tail: VecDeque<_> = headers.into_iter().filter(|h| h.height >= 3).collect();
        let heights = locator(&tail)
            .into_iter()
            .filter_map(|hash| tail.iter().find(|header| hash_bytes(header) == hash))
            .map(|header| header.height)
            .collect::<Vec<_>>();
        assert_eq!(heights, [12, 11, 10, 8, 4, 3]);
        let mut single = tail;
        single.truncate(1);
        assert_eq!(locator(&single).len(), 1);
        assert_eq!(locator(&VecDeque::new()).len(), 0);
    }

    #[test]
    fn three_nineteen_second_batches_move_the_slow_source_behind_its_alternative() {
        let slow = SocketAddr::from(([127, 0, 0, 1], 9001));
        let fast = SocketAddr::from(([127, 0, 0, 1], 9002));
        let names = [slow.to_string(), fast.to_string()];
        let mut pool = Pool::new(Net::Automated, &names, Route::Native, BTreeSet::new());
        assert_eq!(pool.candidates(), [slow, fast]);
        let delay = Duration::from_secs(19);
        assert!(!pool.observe(slow, 512, delay));
        assert!(!pool.observe(slow, 512, delay));
        assert_eq!(pool.candidates(), [slow, fast]);
        assert!(pool.observe(slow, 512, delay));
        assert_eq!(pool.candidates(), [fast, slow]);
        // A sole slow source still makes progress if it is visited again.
        assert!(!pool.observe(slow, 512, delay));
        pool.refresh();
        assert_eq!(pool.candidates(), [fast, slow]);
    }

    #[test]
    fn a_peer_at_a_crawl_is_left_again_after_every_few_batches() {
        let slow = SocketAddr::from(([127, 0, 0, 1], 9001));
        let mut rates = Rates::default();
        let delay = Duration::from_secs(19);
        let mut last = 0;
        for _ in 0..3 {
            assert!(!rates.observe(slow, 1, delay));
            assert!(!rates.observe(slow, 1, delay));
            assert!(rates.observe(slow, 1, delay));
            assert!(rates.rank(slow) > last, "it stays the last to be asked");
            last = rates.rank(slow);
        }
        // a slow link that does bring headers is left only once
        for _ in 0..9 {
            assert!(!rates.observe(slow, 512, delay));
        }
    }

    #[test]
    fn relative_throughput_and_consecutive_batches_measure_separate_conditions() {
        let fast = SocketAddr::from(([127, 0, 0, 1], 9001));
        let other = SocketAddr::from(([127, 0, 0, 1], 9002));
        let mut rates = Rates::default();
        assert!(!rates.observe(fast, 512, Duration::from_millis(250)));
        let delay = Duration::from_millis(1100); // about 465/s, above 200 and below 512/s
        assert!(!rates.observe(other, 512, delay));
        assert!(!rates.observe(other, 512, delay));
        assert!(!rates.observe(other, 512, Duration::from_millis(500)));
        assert!(!rates.observe(other, 512, delay));
        assert!(!rates.observe(other, 512, delay));
        assert!(rates.observe(other, 512, delay));
        assert!(rates.rank(other) > rates.rank(fast));
    }

    #[test]
    fn faster_replies_within_the_request_interval_do_not_demote_a_peer() {
        let fast = SocketAddr::from(([127, 0, 0, 1], 9001));
        let other = SocketAddr::from(([127, 0, 0, 1], 9002));
        let mut rates = Rates::default();
        assert!(!rates.observe(fast, 512, Duration::from_millis(15)));
        for _ in 0..3 {
            assert!(!rates.observe(other, 512, Duration::from_millis(100)));
        }
        assert_eq!(rates.rank(other), rates.rank(fast));
    }

    #[test]
    fn referrals_are_bounded_use_named_tickets_and_share_the_public_address_filter() {
        let named = SocketAddr::from(([127, 0, 0, 1], 9001));
        let mut pool = Pool::new(Net::Main, &[named.to_string()], Route::Native, BTreeSet::new());
        assert!(!pool.begin_discovery(named, 2));
        assert!(pool.begin_discovery(named, 1));
        assert!(!pool.begin_discovery(named, 1));
        let private = SocketAddr::from(([192, 168, 1, 1], 3414));
        let referrals: Vec<_> = (1..=20).map(|n| SocketAddr::from(([8, 8, 8, n], 3414))).collect();
        pool.add_referrals(std::iter::once(private).chain(referrals.iter().copied()).collect());
        pool.add_referrals(vec![SocketAddr::from(([9, 9, 9, 9], 3414))]);
        let candidates = pool.candidates();
        assert_eq!(candidates.len(), 17);
        assert!(!candidates.contains(&private));
        assert!(referrals.iter().all(|addr| !pool.begin_discovery(*addr, 1)));
    }
}
