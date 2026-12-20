//! Bound head-of-line blocking in the output MMR without widening the
//! archive window or changing the shared per-connection request limits.
use super::{Schedule, Use};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

pub(crate) struct OutputPool {
    pub(crate) primary: Vec<SocketAddr>,
    reserve: Vec<SocketAddr>,
    head_only: Vec<SocketAddr>,
    pub(crate) rescue: Duration,
}

const FRESH: Duration = Duration::from_secs(6);

impl<K: Copy + PartialEq> Schedule<K> {
    // Consider verified replies from *all* connected donors. The caller's
    // list omits connections temporarily busy with blocks or in cooldown.
    pub(crate) fn output_pool(&self, now: Instant, available: &[SocketAddr]) -> Option<OutputPool> {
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
    pub(crate) fn plan<K: Copy + PartialEq>(
        &self,
        schedule: &mut Schedule<K>,
        now: Instant,
        wanted: &[K],
    ) -> Vec<(SocketAddr, K)> {
        let mut plan = schedule.plan(now, wanted, &self.primary);
        // Fast donors may all be busy with blocks. Never leave an idle
        // collector waiting just because the final window is too short
        // for a probe. The normal gap and quota still apply.
        if plan.is_empty() {
            if let Some(head) = wanted.first().filter(|head| !schedule.pending(**head)) {
                plan.extend(schedule.plan(now, std::slice::from_ref(head), &self.reserve));
                if plan.is_empty() && !self.head_only.is_empty() {
                    plan.extend(schedule.plan(now, std::slice::from_ref(head), &self.head_only));
                }
            }
        }
        // Leave at least the first four gaps for the proven donors.
        // A probe is a real segment, never a duplicate or extra allocation
        // in the set of responses waiting for their turn.
        if self.reserve.is_empty() || wanted.len() <= 4 {
            return plan;
        }
        let tail: Vec<_> = wanted.iter().skip(4).rev().copied().collect();
        plan.extend(schedule.plan(now, &tail, &self.reserve));
        plan
    }
}
