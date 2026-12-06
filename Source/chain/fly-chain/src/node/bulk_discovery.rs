//! P2P discovery scoped to heavy data transfers. Named peers keep their own provenance.
use super::{Candidate, Node, Try, BULK_PEERS};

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

impl Node {
    pub(super) fn advertised(
        &mut self,
        from: SocketAddr,
        ticket: &Arc<AtomicBool>,
        addrs: Vec<SocketAddr>,
    ) {
        let now = Instant::now();
        if self.target_peers(now) < BULK_PEERS
            || !self.links.iter().any(|link| {
                !link.bulk_only && link.addr == from && Arc::ptr_eq(&link.discovery_ticket, ticket)
            })
        {
            return;
        }
        for addr in addrs {
            if self.candidates.iter().any(|c| c.addr == addr) {
                continue;
            }
            if self.candidates.iter().filter(|c| c.bulk_only).count() >= REMEMBERED {
                break;
            }
            self.candidates.push(Candidate::new(addr, true, now));
        }
    }
    pub(super) fn connect_available(&mut self, now: Instant) {
        // more peers, if there are too few
        let bulk_wanted =
            self.target_peers(now) >= BULK_PEERS && self.control_links().next().is_some();
        if bulk_wanted {
            self.discover_bulk(now);
            if self.links.len() >= self.target_peers(now)
                && self.control_links().count() > 1
                && self
                    .candidates
                    .iter()
                    .any(|c| c.bulk_only && c.state == Try::Idle && !c.dropped && c.next_try <= now)
            {
                let replace = self.control_links().find(|l| !l.pibd).map(|l| l.addr);
                if let Some(addr) = replace {
                    self.leave(addr, false, "making room for a PIBD source");
                }
            }
        } else if !self.bulk_still_in_use(now) {
            self.bulk_discovery_at = None;
            let idle: Vec<_> = self
                .links
                .iter()
                .filter(|l| l.bulk_only)
                .map(|l| l.addr)
                .collect();
            for addr in idle {
                self.leave(addr, false, "bulk transfer finished");
            }
        }
        let busy = self
            .candidates
            .iter()
            .filter(|c| c.state != Try::Idle)
            .count();
        // When the bulk target shrinks and our last named link drops, the data
        // links still in use must not keep its replacement from connecting.
        let needs_named = !self
            .candidates
            .iter()
            .any(|c| !c.bulk_only && c.state != Try::Idle);
        let wanted = self
            .target_peers(now)
            .saturating_sub(busy)
            .max(usize::from(needs_named && busy < BULK_PEERS));
        // A named source is already connected whenever bulk_wanted holds.
        let next: Vec<SocketAddr> = self
            .candidates
            .iter()
            .filter(|c| bulk_wanted && c.bulk_only)
            .chain(self.candidates.iter().filter(|c| !c.bulk_only))
            .filter(|c| c.state == Try::Idle && !c.dropped && c.next_try <= now)
            .take(wanted)
            .map(|c| c.addr)
            .collect();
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
            || self.candidates.iter().filter(|c| c.bulk_only).count() >= REMEMBERED
            || !discovery_due(&mut self.bulk_discovery_at, now, usable)
        {
            return;
        }
        let candidate = self
            .control_links()
            .find(|l| !l.asked_addresses && self.bulk_available(l.addr, now))
            .map(|l| l.addr);
        if let Some(addr) = candidate {
            self.bulk_discovery_at = Some(super::later(now, DISCOVERY_INTERVAL));
            if let Some(link) = self.links.iter_mut().find(|l| l.addr == addr) {
                link.discovery_ticket.store(true, Ordering::Release);
                link.asked_addresses = true;
                if link
                    .peer
                    .send_peer_request(Capabilities::PIBD_HIST)
                    .is_err()
                {
                    link.discovery_ticket.store(false, Ordering::Release);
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
