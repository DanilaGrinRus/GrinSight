//! Schedule output and recovery proof segments within the caller's window.
//! All assignments go through the same peer quotas, including tail probes.
use super::{Schedule, Use};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

pub(crate) struct OutputPool {
    pub(super) primary: Vec<SocketAddr>,
    reserve: Vec<SocketAddr>,
    head_only: Vec<SocketAddr>,
    pub(super) rescue: Duration,
}

const FRESH: Duration = Duration::from_secs(6);
const PROTECTED_GAPS: usize = 4;

impl<K: Copy + PartialEq> Schedule<K> {
    /// A retry needs the full donor set so it can avoid the failed source.
    pub(crate) fn output_pool_for(&self, now: Instant, wanted: &[K], peers: &[SocketAddr]) -> Option<OutputPool> {
        if wanted.is_empty() || wanted.iter().any(|id| self.retrying(*id)) {
            return None;
        }
        self.output_pool(now, peers)
    }

    // Consider verified replies from *all* connected donors. The caller's
    // list omits connections temporarily busy with blocks or in cooldown.
    pub(super) fn output_pool(&self, now: Instant, available: &[SocketAddr]) -> Option<OutputPool> {
        let recent = |peer: &Use| {
            peer.responses.len() >= 3
                && peer
                    .last_reply
                    .is_some_and(|at| now.saturating_duration_since(at) < FRESH)
                && peer.silent == 0
        };
        let mut times: Vec<_> = self
            .peers
            .values()
            .filter(|p| recent(p))
            .filter_map(Use::median)
            .collect();
        times.sort_unstable();
        // One unusually quick source must never crowd out the rest.
        let reference = *times.get(1)?;
        // If even the second donor cannot normally answer twice in the
        // freshness interval, preserve parallelism across the whole pool.
        if reference.saturating_mul(2) >= FRESH {
            return None;
        }
        let limit = reference.saturating_mul(3).max(Duration::from_millis(900));
        let mut primary = Vec::new();
        let mut reserve = Vec::new();
        let mut head_only = Vec::new();
        for &addr in available {
            let peer = self.peers.get(&addr);
            let stalled = self.out.iter().any(|o| {
                o.addr == addr && (o.redundant || now.saturating_duration_since(o.at) > limit)
            });
            if !stalled && peer.is_some_and(|p| recent(p) && p.median().is_some_and(|r| r <= limit))
            {
                primary.push(addr);
            } else if self.out_to(addr) == 0 {
                // New peers get useful work immediately. A known straggler
                // probes once per interval while two faster sources remain.
                if peer.is_none_or(|p| {
                    p.responses.len() < 3
                        || p.last.is_none_or(|sent| now.saturating_duration_since(sent) >= FRESH)
                }) {
                    reserve.push(addr);
                } else {
                    head_only.push(addr);
                }
            }
        }
        Some(OutputPool {
            primary,
            reserve,
            head_only,
            rescue: limit.max(Duration::from_millis(1500)),
        })
    }
}

impl OutputPool {
    pub(crate) fn early_backup<K: Copy + PartialEq>(
        &self,
        schedule: &mut Schedule<K>,
        now: Instant,
        head: K,
        deadline: Duration,
    ) -> Option<SocketAddr> {
        schedule.hedge(now, head, self.rescue.min(deadline), &self.primary)
    }

    pub(crate) fn plan<K: Copy + PartialEq>(
        &self,
        schedule: &mut Schedule<K>,
        now: Instant,
        wanted: &[K],
    ) -> Vec<(SocketAddr, K)> {
        let mut plan = schedule.plan(now, wanted, &self.primary);
        // Reserve peers can fill an unassigned head even in the last window.
        if plan.is_empty() {
            if let Some(head) = wanted.first().filter(|head| !schedule.pending(**head)) {
                let head = std::slice::from_ref(head);
                plan.extend(schedule.plan(now, head, &self.reserve));
                if plan.is_empty() && !self.head_only.is_empty() {
                    plan.extend(schedule.plan(now, head, &self.head_only));
                }
            }
        }
        // Probe from the far end to keep the next gaps for proven donors.
        if self.reserve.is_empty() || wanted.len() <= PROTECTED_GAPS {
            return plan;
        }
        let tail: Vec<_> = wanted.iter().skip(PROTECTED_GAPS).rev().copied().collect();
        plan.extend(schedule.plan(now, &tail, &self.reserve));
        plan
    }
}
