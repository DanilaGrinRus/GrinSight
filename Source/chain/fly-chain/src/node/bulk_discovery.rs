//! Discover data sources in the background. Only dial them for heavy transfers.
use super::{Candidate, Node, Try, BLOCK_PEERS, BULK_PEERS};

/// Addresses nodes advertised that are remembered for bulk data. 0.5.2: on
/// a computer there is room for the twelve peers of the blocks and for
/// those that do not answer.
const REMEMBERED: usize = if cfg!(target_os = "android") { crate::bulk_peers::LIMIT } else { 48 };
use grin_p2p::Capabilities;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    pool.iter().filter(|c| c.onion.is_none() && c.bulk_only && !c.dropped).count() < REMEMBERED
        && pool.iter().filter(|c| c.onion.is_none() && c.bulk_only).count() < REMEMBERED + super::MAX_CANDIDATES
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

impl Node {
    pub(super) fn advertised(
        &mut self,
        from: SocketAddr,
        ticket: &Arc<AtomicBool>,
        addrs: Vec<SocketAddr>,
    ) {
        let now = Instant::now();
        if !self.links.iter().any(|link| {
                !link.bulk_only && link.addr == from && Arc::ptr_eq(&link.discovery_ticket, ticket)
            })
        {
            return;
        }
        for addr in addrs {
            if !self.candidates.iter().any(|c| c.addr == addr && (!c.bulk_only || c.dropped)) {
                self.book.referred(addr);
                remember(&mut self.candidates, addr, now);
            }
        }
    }
    pub(super) fn connect_available(&mut self, now: Instant) {
        self.book.tick(&self.links, now);
        self.dial_onions(now);
        // more peers, if there are too few
        let bulk_wanted =
            self.target_peers(now) >= BULK_PEERS && self.control_links().next().is_some();
        if bulk_wanted {
            self.discover_bulk(now);
            if self.links.iter().filter(|l| self.onion(l.addr).is_none()).count() >= self.target_peers(now)
                && self.control_links().count() > 1
                && self
                    .candidates
                    .iter()
                    .any(|c| c.onion.is_none() && c.bulk_only && c.state == Try::Idle && !c.dropped && c.next_try <= now)
            {
                let replace = self.control_links().find(|l| !l.pibd).map(|l| l.addr);
                if let Some(addr) = replace {
                    self.leave(addr, false, "making room for a PIBD source");
                }
            }
        } else if !self.bulk_still_in_use(now) {
            self.bulk_discovery_at = None;
            if now >= self.idle_discovery_at && self.asked.is_empty() && self.outbox.is_empty()
                && self.fork_probe.is_none() && self.rolling.is_none()
            {
                self.request_sources(now, true);
            }
            let idle: Vec<_> = self
                .links
                .iter()
                .filter(|l| l.bulk_only && self.onion(l.addr).is_none())
                .map(|l| l.addr)
                .collect();
            for addr in idle {
                self.leave(addr, false, "bulk transfer finished");
            }
        }
        // A phone need not keep all of the extra named connections alive.
        // Keep the original control set. Never retire a link during posting,
        // fork investigation, archive rotation or outstanding data requests.
        #[cfg(target_os = "android")]
        if self.links.len() > super::TARGET_PEERS && !bulk_wanted && self.at_tip()
            && self.outbox.is_empty() && self.fork_probe.is_none() && self.rolling.is_none()
            && self.asked.is_empty() && !self.bulk_still_in_use(now)
        {
            let idle: Vec<_> = self.control_links().skip(super::TARGET_PEERS)
                .filter(|l| l.work <= self.our_work() && self.bulk_outstanding(l) == 0)
                .map(|l| l.addr).collect();
            for addr in idle {
                self.leave(addr, false, "block catch-up finished");
                // Normal retirement is not a failed handshake.
                if let Some(c) = self.candidate(addr) {
                    c.wait = super::RETRY_FIRST;
                    c.next_try = now;
                }
            }
        }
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
        let wanted = wanted + usize::from(rescue);
        // A named source is already connected whenever bulk_wanted holds.
        let next = self.book.select(&self.candidates, now, bulk_wanted, wanted);
        if rescue && !next.is_empty() {
            self.extra_dial_after = super::later(now, super::BACKUP_AFTER);
        }
        for addr in next {
            self.connect(addr);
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
            || self.transfer_run.is_some()
    }

    fn discover_bulk(&mut self, now: Instant) {
        let usable = self.links.iter().filter(|l| l.pibd).count();
        if usable >= self.target_peers(now)
            || (!room(&self.candidates) && !self.candidates.iter().any(replaceable))
            || !discovery_due(&mut self.bulk_discovery_at, now, usable)
        {
            return;
        }
        self.request_sources(now, false);
    }

    fn request_sources(&mut self, now: Instant, idle: bool) {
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
            if let Some(link) = self.links.iter_mut().find(|l| l.addr == addr) {
                link.discovery_ticket.store(true, Ordering::Release);
                link.addresses_after = Some(super::later(now, super::REQUEST_TIMEOUT));
                if link
                    .peer
                    .send_peer_request(Capabilities::PIBD_HIST)
                    .is_err()
                {
                    link.discovery_ticket.store(false, Ordering::Release);
                    link.addresses_after = Some(super::later(now, super::RETRY_FIRST));
                    return;
                }
            }
            self.note_bulk_request(addr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Names;

    #[test]
    fn shrinking_target_keeps_a_slot_for_the_last_named_peer() {
        for target in [crate::node::TARGET_PEERS, BULK_PEERS] {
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
