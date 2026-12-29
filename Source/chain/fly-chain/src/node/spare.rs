//! Nodes that come with the program, for a wallet the named ones let down.
//!
//! A node takes one guest of an IP address. Another wallet or node at home may
//! be with every live node behind the names of the network; names may also not
//! resolve. Then a few nodes of this list are tried as if a name had given
//! them, a different few on each device. The list says nothing about the chain:
//! headers, proofs and balance are checked as with any other node.
//!
//! They stay stand-ins: any named node is tried before them, and the address
//! book does not keep them, so a day without a network makes no difference.
//!
//! `tools-release/collect-nodes.py` makes the list anew before a release.
use super::{later, Candidate, MAX_CANDIDATES};
use fly_chain_tips::signs::PEER_GROUPS_MIN;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

const LIST: &str = include_str!("spare-nodes.txt");
/// How long the named nodes are waited for, while nobody is connected.
const AFTER: Duration = Duration::from_secs(15);
/// The same while somebody is, but too few networks to compare tips.
const FEW: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(60);
const AT_ONCE: usize = 8;

fn list() -> impl Iterator<Item = SocketAddr> {
    LIST.lines().filter_map(|line| line.trim().parse().ok())
}

#[derive(Default)]
pub(super) struct Spare {
    /// Since when too few networks are connected.
    since: Option<Instant>,
    next: Option<Instant>,
    left: Vec<SocketAddr>,
}

impl Spare {
    /// `networks`: of the connected nodes that may name a tip.
    pub(super) fn tend(&mut self, now: Instant, networks: usize, pool: &mut Vec<Candidate>) {
        if networks >= PEER_GROUPS_MIN {
            self.since = None;
            return;
        }
        let since = *self.since.get_or_insert(now);
        let wait = if networks == 0 { AFTER } else { FEW };
        if now < later(since, wait) || self.next.is_some_and(|next| now < next) {
            return;
        }
        self.next = Some(later(now, AGAIN));
        if self.left.is_empty() {
            self.left = shuffled();
        }
        for addr in self.left.split_off(self.left.len().saturating_sub(AT_ONCE)) {
            if pool.iter().filter(|c| !c.bulk_only).count() >= MAX_CANDIDATES {
                break;
            }
            // what is known of an address, a rejection above all, stays
            match pool.iter_mut().find(|c| c.addr == addr) {
                Some(known) if known.bulk_only && !known.dropped && known.state == super::Try::Idle => {
                    known.bulk_only = false;
                    known.spare = true;
                }
                Some(_) => {}
                None => {
                    let mut candidate = Candidate::new(addr, false, now);
                    candidate.spare = true;
                    pool.push(candidate);
                }
            }
        }
    }
}

/// Without randomness the order of the file, which is no worse than none.
fn shuffled() -> Vec<SocketAddr> {
    let mut keyed: Vec<_> = list().map(|addr| {
        let mut key = [0; 8];
        let _ = getrandom::getrandom(&mut key);
        (key, addr)
    }).collect();
    keyed.sort_by_key(|(key, _)| *key);
    keyed.into_iter().map(|(_, addr)| addr).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_list_is_public_and_of_many_networks() {
        let all: Vec<_> = list().collect();
        let lines = LIST.lines().filter(|line| !line.starts_with('#')).count();
        assert_eq!(all.len(), lines, "every line is an address");
        assert!((20..=MAX_CANDIDATES).contains(&all.len()), "{}", all.len());
        let networks: HashSet<_> = all.iter().map(|addr| match addr.ip() {
            std::net::IpAddr::V4(ip) => [ip.octets()[0], ip.octets()[1]],
            std::net::IpAddr::V6(ip) => panic!("{ip}: only IPv4 is collected"),
        }).collect();
        assert_eq!(networks.len(), all.len(), "one node of a network");
        assert!(all.iter().all(|addr| crate::bulk_peers::permitted(*addr, false) && addr.port() >= 1024));
    }

    #[test]
    fn spare_nodes_come_only_when_the_named_ones_fail_and_a_few_at_a_time() {
        let (mut spare, mut pool, now) = (Spare::default(), Vec::new(), Instant::now());
        let at = |seconds| now + Duration::from_secs(seconds);
        spare.tend(at(0), 0, &mut pool);
        spare.tend(at(14), 0, &mut pool);
        assert!(pool.is_empty(), "the named nodes have their time");
        spare.tend(at(14), PEER_GROUPS_MIN, &mut pool);
        spare.tend(at(16), 0, &mut pool);
        // one node that comes and goes does not start the time anew, and is not enough
        spare.tend(at(20), 1, &mut pool);
        assert!(pool.is_empty(), "enough networks start the time anew");
        spare.tend(at(31), 0, &mut pool);
        assert_eq!(pool.len(), AT_ONCE);
        assert!(pool.iter().all(|c| c.spare && !c.bulk_only && list().any(|addr| addr == c.addr)));
        spare.tend(at(60), 0, &mut pool);
        assert_eq!(pool.len(), AT_ONCE);
        let (mut few, mut other) = (Spare::default(), Vec::new());
        few.tend(at(0), 1, &mut other);
        few.tend(at(59), 1, &mut other);
        assert!(other.is_empty());
        few.tend(at(60), 1, &mut other);
        assert_eq!(other.len(), AT_ONCE);
        pool[0].dropped = true;
        for minute in 1..=20 {
            spare.tend(at(31 + 60 * minute), 0, &mut pool);
        }
        assert_eq!(pool.len(), list().count(), "each of them once");
        assert!(pool[0].dropped, "a rejection is not forgotten");
    }
}
