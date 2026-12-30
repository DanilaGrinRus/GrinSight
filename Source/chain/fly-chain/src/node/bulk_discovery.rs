//! Background data source discovery and bounded header recovery without DNS.
use super::{donors::Request, Candidate, Node, Try, BLOCK_PEERS, TARGET_PEERS};

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Bound data-only referrals independently of named control peers.
const REMEMBERED: usize = if cfg!(target_os = "android") { crate::bulk_peers::LIMIT } else { 48 };

// Give known PIBD sources the first requests. On a long transfer an empty
// or silent answer delays the next source by only one interval.
const DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);

fn discovery_due(next: &mut Option<Instant>, now: Instant, usable: usize) -> bool {
    let start = if usable == 0 {
        now
    } else {
        super::later(now, DISCOVERY_INTERVAL)
    };
    now >= *next.get_or_insert(start)
}

// A refused connection is not a protocol rejection. Only the former
// can yield its slot. Keep rejected addresses so they cannot be reintroduced.
fn replaceable(c: &Candidate) -> bool {
    c.onion.is_none() && c.bulk_only && c.state == Try::Idle && !c.dropped && c.wait > super::RETRY_FIRST
}

fn room(pool: &[Candidate]) -> bool {
    let referrals = pool.iter().filter(|c| c.onion.is_none() && c.bulk_only);
    referrals.clone().filter(|c| !c.dropped).count() < REMEMBERED
        && referrals.count() < REMEMBERED + super::MAX_CANDIDATES
}

// A long catch-up can leave eleven data-only links when the last named
// peer drops. Even after the target shrinks, reuse its slot for headers.
fn connection_slots(target: usize, busy: usize, needs_named: bool) -> usize {
    target.saturating_sub(busy).max(usize::from(needs_named && busy < BLOCK_PEERS))
}

pub(super) fn remember(pool: &mut Vec<Candidate>, addr: SocketAddr, now: Instant) {
    if pool.iter().any(|c| c.addr == addr) {
        return;
    }
    if !room(pool) {
        let stale = pool.iter().enumerate()
            .filter(|(_, c)| replaceable(c))
            .max_by_key(|(_, c)| (c.wait, std::cmp::Reverse(c.last_named)));
        let Some((index, _)) = stale else { return };
        pool.remove(index);
    }
    pool.push(Candidate::new(addr, true, now));
}

/// One response cannot fill even the smallest (Android) pool. Take
/// distinct networks first. Never revive exclusions or reset existing retries.
fn referrals(
    pool: &[Candidate], addrs: impl Iterator<Item = SocketAddr>, local: bool,
) -> Vec<SocketAddr> {
    use std::collections::HashSet;
    let mut ips = HashSet::new();
    let mut prefixes = HashSet::new();
    let mut selected = Vec::new();
    let mut rest = Vec::new();
    for addr in addrs.take(crate::bulk_peers::LIMIT) {
        if !crate::bulk_peers::permitted(addr, local)
            || pool.iter().any(|c| c.addr == addr || (!local && c.addr.ip() == addr.ip()))
            || (!local && !ips.insert(addr.ip()))
        {
            continue;
        }
        let network = super::book::prefix(addr.ip());
        if !local {
            let old = pool.iter().filter(|c| c.bulk_only
                && super::book::prefix(c.addr.ip()) == network).count();
            let new = selected.iter().chain(&rest).filter(|a: &&SocketAddr|
                super::book::prefix(a.ip()) == network).count();
            if old.saturating_add(new) >= 4 { continue; }
        }
        if prefixes.insert(network) {
            selected.push(addr);
        } else {
            rest.push(addr);
        }
    }
    selected.extend(rest);
    selected.truncate(4);
    selected
}

fn prefetch_needed(automatic: bool, direct_main: bool, enabled: bool, sent: bool, donors: usize) -> bool {
    automatic && direct_main && enabled && !sent && donors < TARGET_PEERS
}

/// Which links stay after a long transfer: `(address, from the list in the program)`.
fn keepers(links: &[(SocketAddr, bool)]) -> Vec<SocketAddr> {
    let mut order: Vec<_> = links.to_vec();
    order.sort_by_key(|(_, spare)| *spare);
    let mut networks = std::collections::HashSet::new();
    let (mut stay, rest): (Vec<_>, Vec<_>) = order.into_iter().map(|(addr, _)| addr)
        .partition(|addr| networks.insert(super::peer_survey::group(addr.ip())));
    stay.extend(rest);
    stay.truncate(TARGET_PEERS);
    stay
}

/// How long others may be ahead with our tip unmoved before a link is changed,
/// and again before the next one is.
const OVERTAKEN_AFTER: Duration = Duration::from_secs(120);
/// How long a node left for that is not dialled again.
const STALE_REST: Duration = Duration::from_secs(30 * 60);

/// Since when nodes outside our links have shown a heavier chain than ours.
#[derive(Default)]
pub(super) struct Overtaken(Option<(u64, Instant)>);

impl Overtaken {
    /// Whether it is time to change a link. The sight of others ahead lasts for
    /// one survey; it stands until our own tip moves.
    fn release(&mut self, ahead: bool, ours: u64, now: Instant) -> bool {
        match self.0 {
            Some((work, since)) if work == ours => {
                let due = now.saturating_duration_since(since) >= OVERTAKEN_AFTER;
                if due { self.0 = ahead.then_some((ours, now)); }
                due
            }
            _ => {
                self.0 = ahead.then_some((ours, now));
                false
            }
        }
    }
}

#[test]
fn a_link_is_changed_when_others_stay_ahead_of_an_unmoved_tip() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut overtaken = Overtaken::default();
    assert!(!overtaken.release(false, 100, start));
    assert!(!overtaken.release(true, 100, at(1)));
    assert!(!overtaken.release(false, 100, at(60)), "one survey ended, the tip has not moved");
    assert!(overtaken.release(true, 100, at(121)));
    assert!(!overtaken.release(true, 100, at(122)), "one link at a time");
    assert!(overtaken.release(false, 100, at(241)));
    assert!(!overtaken.release(false, 100, at(500)), "nobody is seen ahead any more");
    // our tip has moved: nothing is wrong with the links
    assert!(!overtaken.release(true, 100, at(501)));
    assert!(!overtaken.release(false, 101, at(700)));
    assert!(!overtaken.release(false, 101, at(900)));
}

impl Node {
    /// At most one early GetPeerAddrs. Never take the first GetHeaders
    /// slot, dial a special destination or wait for a list before sync.
    fn prefetch_donors(&mut self, now: Instant) {
        if self.discovery.operator_answers.is_empty() || self.follow.is_some() || self.fetch.is_some()
            || !self.asked.iter().any(|r| !r.superseded) || self.outbox.waiting() || self.fork_probe.is_some()
            || !prefetch_needed(self.book.automatic(),
                self.chain.net() == super::Net::Main && matches!(self.route, crate::net::Route::Native),
                self.accept.api_enabled(), self.discovery.early_list_sent,
                self.links.iter().filter(|l| Request::Segments.eligible(l)).count())
        {
            return;
        }
        let candidate = self.control_links()
            .find(|l| self.discovery.operator_answers.contains(&l.addr)
                && l.addresses_after.is_none() && l.peer.is_connected()
                && l.peer.info.capabilities.contains(super::Capabilities::PEER_LIST)
                && !self.requested_headers(l.addr) && self.bulk_outstanding(l) == 0
                && self.bulk_available(l.addr, now))
            .map(|l| l.addr);
        if let Some(addr) = candidate {
            self.discovery.early_list_sent = true;
            self.discovery.operator_answers.clear();
            self.send_list_request(now, addr, Request::Segments);
        }
    }

    pub(super) fn advertised(
        &mut self,
        from: SocketAddr,
        ticket: &Arc<AtomicBool>,
        addrs: Vec<SocketAddr>,
    ) {
        let now = Instant::now();
        if !self.book.automatic() || !self.links.iter().any(|link| {
                !link.bulk_only && link.addr == from && Arc::ptr_eq(&link.discovery_ticket, ticket)
                    && link.addresses_after.is_some_and(|end| now < end)
                    && link.peer.is_connected()
            })
        {
            return;
        }
        let local = cfg!(feature = "test-net") && self.chain.net() == super::Net::Automated;
        let addresses = referrals(&self.candidates, addrs.into_iter()
            .filter(|&a| self.book.permitted(a, &self.route)), local);
        for addr in addresses {
            self.book.referred(addr);
            remember(&mut self.candidates, addr, now);
        }
    }
    pub(super) fn connect_available(&mut self, now: Instant) {
        self.book.tick(&self.links, now);
        // Manual onion peers can be the only targets, with no DNS round.
        // During a Tor restart keep serving links, but do not rotate a
        // live source for a replacement we cannot dial yet.
        let can_dial = self.route.prepare_peers();
        if can_dial {
            self.dial_onions(now);
        } else if self.links.is_empty() {
            return;
        }
        let recovering = self.book.automatic() && self.control_links().next().is_none();
        if recovering && can_dial {
            // Do not pin both fallback slots forever to responsive but
            // outdated sources. Never cancel a transfer to rotate them.
            let wall = super::unix_now();
            let retire: Vec<_> = self.links.iter()
                .filter(|l| l.bulk_only && self.book.recovery_source(l.addr, wall)
                    && now.saturating_duration_since(l.meter.since) >= super::REQUEST_TIMEOUT
                    && (l.work <= self.our_work() || l.fruitless != 0)
                    && self.bulk_outstanding(l) == 0)
                .map(|l| l.addr).collect();
            for addr in retire {
                self.leave(addr, false, "rotating idle recovery source");
            }
            for addr in self.book.recovery_dials(&self.candidates, &self.route, now) {
                self.connect(addr);
            }
        }
        if recovering {
            let wall = super::unix_now();
            let next = self.links.iter()
                .filter(|l| l.bulk_only && self.book.recovery_source(l.addr, wall)
                    && l.rest_until <= now && l.work > self.our_work()
                    && !self.requested_headers(l.addr) && self.bulk_available(l.addr, now))
                .min_by_key(|l| l.meter.headers.rank(now))
                .map(|l| l.addr);
            if let Some(addr) = next {
                self.ask(addr);
            }
        }
        // more peers, if there are too few
        let bulk_wanted =
            self.target_peers(now) > TARGET_PEERS && self.control_links().next().is_some();
        self.prefetch_donors(now);
        if bulk_wanted {
            self.discover_bulk(now);
            if can_dial && self.links.iter().filter(|l| self.onion(l.addr).is_none()).count() >= self.target_peers(now)
                && self
                    .candidates
                    .iter()
                    .any(|c| c.onion.is_none() && c.bulk_only && c.state == Try::Idle && !c.dropped && c.next_try <= now)
            {
                let request = self.bulk_request(now);
                let replace = self.idle_for_donor(request);
                if let Some(addr) = replace {
                    self.leave(addr, false, "making room for an eligible data source");
                }
            }
        } else if !self.bulk_still_in_use(now) {
            self.bulk_discovery_at = None;
            let idle: Vec<_> = self
                .links
                .iter()
                .filter(|l| l.bulk_only && self.onion(l.addr).is_none()
                    && !(recovering && self.book.recovery_source(l.addr, super::unix_now())))
                .map(|l| l.addr)
                .collect();
            for addr in idle {
                self.leave(addr, false, "bulk transfer finished");
            }
        }
        // Even a full PIBD pool may need independent observation addresses.
        // Reuse the low-rate budget and only an otherwise idle peer.
        if now >= self.idle_discovery_at && self.asked.is_empty() && !self.outbox.waiting()
            && self.fork_probe.is_none() && self.rolling.is_none()
        {
            self.request_sources(now, true);
        }
        // The extra named connections of a long transfer are given back. A
        // node takes one guest of an IP address: a wallet that keeps them all
        // leaves none for another device behind the same address.
        // Three of different networks stay, named ones first. Never retire a link
        // during posting, fork investigation, archive rotation or outstanding
        // data requests.
        if self.links.len() > super::TARGET_PEERS && !bulk_wanted && self.at_tip()
            && !self.outbox.waiting() && self.fork_probe.is_none() && self.rolling.is_none()
            && self.asked.is_empty() && !self.bulk_still_in_use(now)
        {
            let held: Vec<_> = self.control_links().map(|l| {
                (l.addr, self.candidates.iter().any(|c| c.addr == l.addr && c.spare))
            }).collect();
            let stay = keepers(&held);
            let idle: Vec<_> = self.control_links().filter(|l| !stay.contains(&l.addr))
                .filter(|l| l.work <= self.our_work() && self.bulk_outstanding(l) == 0)
                .map(|l| l.addr).collect();
            for addr in idle {
                self.leave(addr, false, "block catch-up finished");
                // Normal retirement is not a failed handshake. For a minute the
                // node still takes this address for the guest that just left.
                if let Some(c) = self.candidate(addr) {
                    c.wait = super::RETRY_FIRST;
                    c.next_try = super::later(now, Duration::from_secs(60));
                }
            }
        }
        // Others have shown headers beyond our tip, and none of our links has
        // brought them: these nodes are stuck, or say nothing on purpose. With
        // every place taken nobody new would be asked, so one place is freed.
        let ahead = self.peer_survey.others_ahead(now);
        if self.overtaken.release(ahead, self.our_work(), now) && self.asked.is_empty() && !self.outbox.waiting()
            && self.fork_probe.is_none()
        {
            let ours = self.our_work();
            let stale = self.control_links().filter(|l| self.onion(l.addr).is_none() && l.work <= ours && self.bulk_outstanding(l) == 0)
                .min_by_key(|l| l.heard.load(Ordering::Relaxed)).map(|l| l.addr);
            if let Some(addr) = stale {
                self.leave(addr, false, "others are ahead of this node");
                if let Some(c) = self.candidate(addr) { c.next_try = super::later(now, STALE_REST); }
            }
        }
        if !can_dial { return; }
        let busy = self
            .candidates
            .iter()
            .filter(|c| c.onion.is_none() && c.state != Try::Idle)
            .count();
        let needs_named = !self
            .candidates
            .iter()
            .any(|c| !c.bulk_only && c.state != Try::Idle);
        let wanted = connection_slots(self.target_peers(now), busy, needs_named);
        // Race one more named address only if every initial handshake is stuck.
        // Keep the normal target for established connections.
        let rescue = wanted == 0 && busy == super::TARGET_PEERS && self.links.iter().all(|l| self.onion(l.addr).is_some())
            && now >= self.extra_dial_after && self.candidates.iter()
                .filter(|c| c.onion.is_none() && c.state != Try::Idle)
                .all(|c| !c.bulk_only && c.dialing_since.is_some_and(|sent|
                    now.saturating_duration_since(sent) >= super::BACKUP_AFTER));
        let wanted = wanted.saturating_add(usize::from(rescue));
        // A named source is already connected whenever bulk_wanted holds.
        let next = self.book.select(&self.candidates, now, bulk_wanted, wanted);
        if rescue && !next.is_empty() {
            self.extra_dial_after = super::later(now, super::BACKUP_AFTER);
        }
        for addr in next {
            self.connect(addr);
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if self.network.probe.due(now) && wanted == 0 && busy == self.target_peers(now)
            && self.links.len() >= busy {
            let heard = self.control_links().map(|l| l.heard.load(Ordering::Relaxed)).max();
            let candidate = self.book.select(&self.candidates, now, false, 1).first().copied();
            if let Some(addr) = self.network.probe.start(now, heard, candidate) {
                self.connect(addr);
                if !self.candidates.iter().any(|c| c.addr == addr && c.state == Try::Pending) {
                    self.network.probe.finish(addr);
                }
            }
        }
    }
    fn bulk_still_in_use(&self, now: Instant) -> bool {
        self.fetch
            .as_ref()
            .is_some_and(|f| !f.complete() || self.follow.is_none())
            || self
                .follow
                .as_ref()
                .is_some_and(|f| f.header().height < self.chain.tip().height)
            || self.old.wanted(now)
            || self.ranges.local.needs_archive_blocks()
            || self.transfer_run.is_some()
    }

    /// A change of task can leave data-only connections with the wrong
    /// capabilities. Rotate those first. Never take the last control link
    /// or interrupt a request, fork investigation or payment to do so.
    pub(super) fn idle_for_donor(&self, request: Request) -> Option<SocketAddr> {
        if self.fork_probe.is_some() || self.outbox.waiting() {
            return None;
        }
        let spare_control = self.control_links().filter(|l| l.peer.is_connected()).count() > 1;
        self.links.iter()
            .filter(|l| (l.bulk_only || spare_control) && self.onion(l.addr).is_none()
                && !self.usable_donor(request, l) && self.bulk_outstanding(l) == 0)
            .min_by_key(|l| !l.bulk_only)
            .map(|l| l.addr)
    }

    fn discover_bulk(&mut self, now: Instant) {
        let request = self.bulk_request(now);
        let usable = self.links.iter().filter(|l| self.usable_donor(request, l)).count();
        if usable >= self.target_peers(now)
            || (!room(&self.candidates) && !self.candidates.iter().any(replaceable))
            || !discovery_due(&mut self.bulk_discovery_at, now, usable)
        {
            return;
        }
        self.request_sources(now, false);
    }

    fn request_sources(&mut self, now: Instant, idle: bool) {
        if !self.book.automatic() { return; }
        let candidate = self
            .control_links()
            .filter(|l| !idle || (now.saturating_duration_since(l.meter.since) >= Duration::from_secs(3)
                && self.bulk_outstanding(l) == 0))
            .filter(|l| l.addresses_after.is_none_or(|retry| now >= retry)
                && self.bulk_available(l.addr, now))
            .min_by_key(|l| l.addresses_after)
            .map(|l| l.addr);
        if let Some(addr) = candidate {
            let interval = if cfg!(feature = "test-net") { 5 } else { 30 };
            self.idle_discovery_at = super::later(now, Duration::from_secs(interval));
            if !idle {
                self.bulk_discovery_at = Some(super::later(now, DISCOVERY_INTERVAL));
            }
            self.send_list_request(now, addr, if idle { Request::Segments } else { self.bulk_request(now) });
        }
    }

    fn send_list_request(&mut self, now: Instant, addr: SocketAddr, request: Request) {
        let Some(link) = self.links.iter_mut().find(|l| l.addr == addr) else { return; };
        link.discovery_ticket.store(true, Ordering::Release);
        link.addresses_after = Some(super::later(now, super::REQUEST_TIMEOUT));
        if link.peer.send_peer_request(request.required()).is_err() {
            link.discovery_ticket.store(false, Ordering::Release);
            link.addresses_after = Some(super::later(now, super::RETRY_FIRST));
            return;
        }
        self.note_bulk_request(addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{Names, BULK_PEERS};

    #[test]
    fn referrals_keep_a_slot_for_other_sources_and_never_revive_a_rejected_ip() {
        let addr = |first, last| SocketAddr::from(([first, 1, 1, last], 3414));
        let now = Instant::now();
        let mut excluded = Candidate::new(addr(8, 1), false, now);
        excluded.dropped = true;
        let mut pool = vec![excluded];
        let mut repeated = addr(8, 1);
        repeated.set_port(8888);
        let offers = [repeated, addr(10, 1), addr(8, 2), addr(8, 3), addr(8, 4),
            addr(8, 5), addr(9, 1), addr(1, 1), addr(2, 1)];
        let got = referrals(&pool, offers.into_iter(), false);
        assert_eq!(got, [addr(8, 2), addr(9, 1), addr(1, 1), addr(2, 1)]);
        for last in 2..=4 { remember(&mut pool, addr(8, last), now); }
        assert_eq!(referrals(&pool, (5..=30).map(|n| addr(8, n)), false), [addr(8, 5)]);
    }

    #[test]
    fn three_different_networks_stay_and_named_nodes_before_the_others() {
        let at = |text: &str| -> SocketAddr { text.parse().unwrap() };
        let (a, b, c, d) = (at("9.9.1.1:3414"), at("9.9.2.2:3414"), at("8.8.8.8:3414"), at("7.7.7.7:3414"));
        assert_eq!(keepers(&[(a, false), (b, false), (c, false), (d, false)]), [a, c, d]);
        assert_eq!(keepers(&[(d, true), (a, false), (b, false), (c, false)]), [a, c, d]);
        assert_eq!(keepers(&[(a, false), (b, false)]), [a, b]);
        assert_eq!(keepers(&[(d, true), (a, false), (c, false), (at("6.6.6.6:3414"), false)]).contains(&d), false);
    }

    #[test]
    fn a_node_that_closes_the_connection_is_asked_again_within_half_a_minute() {
        let now = Instant::now();
        let mut c = Candidate::new("9.9.9.9:3414".parse().unwrap(), false, now);
        let mut pauses = |why: &str, times: usize| (0..times).map(|_| {
            c.failed(why, now);
            (c.next_try.duration_since(now).as_secs(), c.closed)
        }).collect::<Vec<_>>();
        assert_eq!(pauses("no answer in time", 8).last(), Some(&(300, false)));
        // the long pause of a silent node does not outlive its first answer
        assert_eq!(pauses(crate::greeting::CLOSED, 3), [(30, true); 3]);
        assert_eq!(pauses("connection refused", 2), [(30, false), (60, false)]);
        let mut c = Candidate::new("9.9.9.8:3414".parse().unwrap(), false, now);
        let first: Vec<_> = (0..5).map(|_| {
            c.failed(crate::greeting::CLOSED, now);
            c.next_try.duration_since(now).as_secs()
        }).collect();
        assert_eq!(first, [5, 10, 20, 30, 30]);
    }

    #[test]
    fn shrinking_target_keeps_a_slot_for_the_last_named_peer() {
        for target in [TARGET_PEERS, TARGET_PEERS.saturating_add(1), BULK_PEERS] {
            for data_links in BULK_PEERS..BLOCK_PEERS {
                assert_eq!(connection_slots(target, data_links, true), 1);
                // A pending or connected named peer already covers this need.
                assert_eq!(connection_slots(target, data_links + 1, false), 0);
            }
            assert_eq!(connection_slots(target, BLOCK_PEERS, true), 0);
            assert_eq!(connection_slots(target, 0, true), target);
        }
    }

    #[test]
    fn a_full_pool_only_yields_failed_idle_slots() {
        let now = Instant::now();
        let addr = |port| SocketAddr::from(([127,0,0,1], port));
        let mut pool = Vec::new();
        for port in 1..=u16::try_from(REMEMBERED).unwrap() {
            remember(&mut pool, addr(port), now);
        }
        remember(&mut pool, addr(101), now);
        assert_eq!(pool.len(), REMEMBERED);
        for (index, candidate) in pool.iter_mut().take(3).enumerate() {
            candidate.wait = super::super::RETRY_MAX;
            candidate.state = match index { 0 => Try::Pending, 1 => Try::Connected, _ => Try::Idle };
        }
        remember(&mut pool, addr(101), now);
        assert_eq!(pool.len(), REMEMBERED);
        assert!(pool.iter().any(|p| p.addr == addr(101) && p.bulk_only));
        assert!(!pool.iter().any(|p| p.addr == addr(3)));
        if let Some(rejected) = pool.first_mut() {
            rejected.state = Try::Idle;
            rejected.dropped = true;
        }
        remember(&mut pool, addr(1), now);
        remember(&mut pool, addr(102), now);
        assert!(pool.iter().any(|p| p.addr == addr(1) && p.dropped));
        assert_eq!(pool.iter().filter(|p| !p.dropped).count(), REMEMBERED);
    }

    #[test]
    fn prefetch_is_a_one_shot_hint_for_direct_cold_starts_only() {
        assert!(prefetch_needed(true, true, true, false, 1));
        assert!(!prefetch_needed(false, true, true, false, 0));
        assert!(!prefetch_needed(true, false, true, false, 0));
        assert!(!prefetch_needed(true, true, false, false, 0));
        assert!(!prefetch_needed(true, true, true, true, 1));
        assert!(!prefetch_needed(true, true, true, false, TARGET_PEERS));
    }

    #[test]
    fn discovery_gives_existing_sources_time_and_spreads_fallback_requests() {
        let now = Instant::now();
        let later = super::super::later(now, DISCOVERY_INTERVAL);
        let mut gate = None;
        assert!(!discovery_due(&mut gate, now, 4));
        assert!(discovery_due(&mut gate, later, 4));
        assert!(discovery_due(&mut None, now, 0));
        let mut next = Some(later);
        assert!(!discovery_due(&mut next, now, 0));
        assert!(discovery_due(&mut next, later, 0));
    }

    #[test]
    fn dns_cannot_promote_a_running_referral_connection() {
        let now = Instant::now();
        let mut names = Names::new(Vec::new(), Some(3414), now);
        let origin = names.origin.clone();
        let addr = SocketAddr::from(([8, 8, 8, 8], 3414));
        let mut pool = vec![Candidate::new(addr, true, now)];
        for state in [Try::Pending, Try::Connected, Try::Idle] {
            let still_running = state != Try::Idle;
            if let Some(peer) = pool.first_mut() {
                peer.state = state;
            }
            names.answered(&origin, vec![addr], &mut pool, now);
            assert_eq!(pool.len(), 1);
            assert_eq!(pool.first().map(|p| p.bulk_only), Some(still_running));
        }
    }
}
