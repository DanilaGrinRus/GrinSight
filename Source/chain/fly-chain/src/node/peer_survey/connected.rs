//! Grin GetHeaders has no request id. Reserve the response lane on the
//! same connection until its reply is consumed, including after cancellation.
use super::*;
use grin_core::{core::hash::Hash, pow::Difficulty};
use std::sync::atomic::AtomicBool;

use crate::node::{historical_runs::P2P_HEADERS_PER_CHUNK, MAX_BATCH};

// Normal sync can retire an unanswered hedge, or finish on idle after
// receiving an unsolicited single header. Only actual Headers batches
// close the wire request for the purpose of reusing the connection.
#[derive(Default)]
pub(in crate::node) enum HeaderLane {
    #[default]
    Clear,
    Reading(usize),
    Ambiguous,
}

impl HeaderLane {
    pub(in crate::node) fn request(&mut self) {
        *self = if matches!(self, Self::Clear) {
            Self::Reading(0)
        } else {
            Self::Ambiguous
        };
    }

    pub(in crate::node) fn chunk(&mut self, len: usize) {
        if let Self::Reading(n) = self {
            *n = n.saturating_add(len);
            if len > P2P_HEADERS_PER_CHUNK || *n > MAX_BATCH {
                *self = Self::Ambiguous;
            } else if len < P2P_HEADERS_PER_CHUNK || *n == MAX_BATCH {
                *self = Self::Clear;
            }
        }
    }
}

pub(super) struct Slot {
    response: HeaderLane,
    addr: SocketAddr,
    ticket: Arc<AtomicBool>,
    owner: Option<Arc<Request>>,
    announcement: Option<(u64, u64)>,
    changed: bool,
    until: Instant,
}

impl Survey {
    pub(in crate::node) fn resume(&mut self, now: Instant) {
        self.round = None;
        self.previous_until = None;
        self.next = None;
        // Late frames must still be drained. Time spent asleep does not
        // count towards the grace period for retiring a stuck connection.
        for slot in &mut self.slots {
            slot.owner = None;
            slot.until = now;
        }
    }

    pub(in crate::node) fn busy(&self, addr: SocketAddr) -> bool {
        self.slots.iter().any(|s| s.addr == addr)
    }

    pub(in crate::node) fn announcement(&mut self, addr: SocketAddr, work: u64, height: u64) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.addr == addr) {
            let pair = (work, height);
            s.changed |= s
                .announcement
                .replace(pair)
                .is_some_and(|prior| prior != pair);
        }
    }

    fn finish(&mut self, owner: Option<Arc<Request>>, answer: Answer) {
        let (Some(owner), Some(round)) = (owner, self.round.as_mut()) else {
            return;
        };
        if !Arc::ptr_eq(&owner, &round.request) {
            return;
        }
        let result = &mut round.result;
        result.waiting = result.waiting.saturating_sub(1);
        if answer == Answer::Match {
            result.reused_matches = result.reused_matches.saturating_add(1);
        }
        result.record(answer, true);
        round.trim_pending();
    }

    pub(in crate::node) fn disconnected(&mut self, addr: SocketAddr) {
        if let Some(i) = self.slots.iter().position(|s| s.addr == addr) {
            let slot = self.slots.swap_remove(i);
            self.finish(slot.owner, Answer::Unavailable);
        }
    }

    pub(in crate::node) fn reply(
        &mut self,
        addr: SocketAddr,
        ticket: &Arc<AtomicBool>,
        headers: &[BlockHeader],
        now: Instant,
    ) -> bool {
        let Some(i) = self
            .slots
            .iter()
            .position(|s| s.addr == addr && Arc::ptr_eq(&s.ticket, ticket))
        else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(i) else {
            return false;
        };
        let owner = slot.owner.take();
        let answer = match (&owner, slot.announcement) {
            _ if now >= slot.until => Answer::Timeout,
            (Some(req), Some((work, height))) => {
                req.compare(headers, work, Some(height), slot.changed)
            }
            _ => Answer::Unavailable,
        };
        // The Grin decoder can split a long response into 32-header chunks.
        // Do not let its continuation become an ordinary header response.
        slot.response.chunk(headers.len());
        if matches!(slot.response, HeaderLane::Clear) {
            self.slots.swap_remove(i);
        }
        self.finish(owner, answer);
        true
    }

    fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        let mut retire = Vec::new();
        for i in 0..self.slots.len() {
            let Some(s) = self.slots.get_mut(i) else {
                continue;
            };
            if now < s.until {
                continue;
            }
            if now.saturating_duration_since(s.until) >= Duration::from_secs(20) {
                retire.push(s.addr);
            }
            let owner = s.owner.take();
            self.finish(owner, Answer::Timeout);
        }
        retire
    }
}

impl Node {
    pub(super) fn drain_survey(&mut self, now: Instant) {
        for addr in self.peer_survey.expire(now) {
            self.leave(addr, false, "unresolved GetHeaders on a survey connection");
        }
    }

    pub(super) fn reuse(&mut self, round: &mut Round, now: Instant) {
        let tip = &round.request.target.tip;
        let budget = Duration::from_secs(if self.route.is_tor() { 8 } else { 4 });
        let until = now
            .checked_add(budget)
            .unwrap_or(round.until)
            .min(round.until);
        let wall = crate::node::unix_now();
        let eligible: Vec<_> = self
            .control_links()
            .filter(|l| {
                l.peer.is_connected()
                    && matches!(l.survey_lane, HeaderLane::Clear)
                    && !(l.height > 0
                        && l.height <= tip.height.saturating_sub(HISTORY)
                        && l.work < tip.pow.total_difficulty.to_num())
                    && self.book.permitted(l.addr, &self.route)
                    && self.candidates.iter().any(|c| {
                        c.addr == l.addr && self.book.survey_fresh(c, wall)
                    })
                    && !l.addr.ip().is_loopback()
                    && l.rest_until <= now
                    && !self.requested_headers(l.addr)
                    && !self.peer_survey.busy(l.addr)
                    && !self
                        .transfer_run
                        .as_ref()
                        .is_some_and(|run| run.uses(l.addr))
                    && self.bulk_available(l.addr, now)
            })
            .map(|l| l.addr)
            .collect();
        let chosen = destinations(
            &eligible,
            self.peer_survey.offset,
            round.request.target.net,
            |buf| getrandom::getrandom(buf).is_ok(),
        );
        for addr in chosen.into_iter().take(PARALLEL) {
            let Some(link) = self.links.iter_mut().find(|l| l.addr == addr) else {
                continue;
            };
            if link
                .peer
                .send_ping(
                    Difficulty::from_num(tip.pow.total_difficulty.to_num()),
                    tip.height,
                )
                .is_err()
                || link
                    .peer
                    .send_header_request(round.request.locators().map(|h| Hash::from_vec(&h)).collect())
                    .is_err()
            {
                continue;
            }
            link.last_ping = now;
            link.last_bulk = Some(now);
            link.meter.ping = Some(now);
            self.peer_survey.slots.push(Slot {
                response: HeaderLane::Reading(0),
                addr,
                ticket: link.discovery_ticket.clone(),
                owner: Some(round.request.clone()),
                announcement: None,
                changed: false,
                until,
            });
            round.pending.retain(|p| group(p.ip()) != group(addr.ip()));
            round.attempted = round.attempted.saturating_add(1);
            round.result.reused = round.result.reused.saturating_add(1);
            round.result.waiting = round.result.waiting.saturating_add(1);
        }
        round
            .pending
            .truncate(MAX_PEERS.saturating_sub(round.attempted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type TestResult = Result<(), &'static str>;

    fn slot(now: Instant) -> (Survey, SocketAddr, Arc<AtomicBool>, Vec<BlockHeader>) {
        let req = Arc::new(super::super::tests::request());
        let addr = SocketAddr::from(([9, 1, 1, 1], 3414));
        let ticket = Arc::new(AtomicBool::new(false));
        let until = now.checked_add(Duration::from_secs(4)).unwrap_or(now);
        let s = Survey {
            slots: vec![Slot {
                addr,
                ticket: ticket.clone(),
                owner: Some(req.clone()),
                response: HeaderLane::Reading(0),
                announcement: None,
                changed: false,
                until,
            }],
            round: Some(Round {
                request: req.clone(),
                pending: vec![SocketAddr::from(([8, 1, 1, 1], 3414))],
                started: now,
                until,
                jobs: vec![],
                attempted: 1,
                result: Observations {
                    reused: 1,
                    waiting: 1,
                    ..Default::default()
                },
            }),
            ..Default::default()
        };
        (s, addr, ticket, req.tail.clone())
    }

    #[test]
    fn reply_requires_the_original_connection_and_fresh_work() -> TestResult {
        let now = Instant::now();
        let (mut s, addr, ticket, headers) = slot(now);
        assert!(!s.reply(addr, &Arc::new(AtomicBool::new(false)), &headers, now));
        assert!(s.busy(addr));
        assert!(s.reply(addr, &ticket, &headers, now));
        let r = s.round.ok_or("round")?;
        assert_eq!((r.result.groups, r.result.failed), (0, 1));
        assert!(!r.pending.is_empty());
        let (mut s, addr, ticket, headers) = slot(now);
        s.announcement(addr, 999, 41);
        s.announcement(addr, 998, 40);
        s.announcement(addr, 999, 41);
        assert!(s.reply(addr, &ticket, &headers, now));
        let round = s.round.ok_or("round")?;
        assert_eq!((round.result.failed, round.result.conflicts), (1, 0));
        assert_eq!(round.phase(now), "checking");
        assert!(!round.pending.is_empty());
        Ok(())
    }

    #[test]
    fn restart_survey_only_fills_missing_groups_and_waits_for_the_last_reply() -> TestResult {
        let now = Instant::now();
        let (mut s, _, _, _) = slot(now);
        let round = s.round.as_mut().ok_or("round")?;
        for (waiting, limit) in [(4, 0), (3, 0), (2, 1), (1, 2)] {
            round.result.waiting = waiting;
            round.result.reused = waiting;
            assert_eq!(round.job_limit(), limit);
            assert!(waiting.saturating_add(limit) <= PARALLEL);
        }
        round.result.record(Answer::Match, true);
        assert_eq!(round.job_limit(), 1);
        round.result.record(Answer::Match, true);
        assert_eq!(round.job_limit(), 0);
        round.pending.clear();
        assert_eq!(round.phase(now), "checking");
        let owner = round.request.clone();
        s.finish(Some(owner), Answer::Conflict);
        assert_eq!(s.round.ok_or("round")?.phase(now), "conflict");
        Ok(())
    }

    #[test]
    fn three_networks_stop_new_dials_but_not_pending_checks() -> TestResult {
        let now = Instant::now();
        let (mut s, addr, ticket, headers) = slot(now);
        let r = s.round.as_mut().ok_or("round")?;
        r.result.groups = 2;
        r.result.waiting = 2;
        s.announcement(addr, 999, 41);
        assert!(s.reply(addr, &ticket, &headers, now));
        assert!(!s.reply(addr, &ticket, &headers, now));
        let r = s.round.as_ref().ok_or("round")?;
        assert!(r.pending.is_empty());
        assert_eq!(r.phase(now), "checking");
        assert_eq!((r.result.groups, r.result.reused_matches), (3, 1));
        s.finish(Some(r.request.clone()), Answer::Ahead);
        assert_eq!(s.round.ok_or("round")?.phase(now), "ahead");
        Ok(())
    }

    #[test]
    fn no_stale_match_after_cancel_timeout_sleep_or_disconnect() -> TestResult {
        let now = Instant::now();
        let wake = now.checked_add(Duration::from_secs(90)).ok_or("time")?;
        let (mut s, addr, ticket, headers) = slot(now);
        s.announcement(addr, 999, 41);
        s.resume(wake);
        assert!(s.expire(wake).is_empty() && s.busy(addr));
        assert!(s.reply(addr, &ticket, &headers, wake));
        assert!(s.round.is_none() && !s.busy(addr));

        let (mut s, addr, ticket, headers) = slot(now);
        s.announcement(addr, 999, 41);
        s.round.as_mut().ok_or("round")?.request = Arc::new(super::super::tests::request());
        assert!(s.reply(addr, &ticket, &headers, now));
        assert_eq!(s.round.ok_or("round")?.result.groups, 0);

        let (mut s, addr, ticket, headers) = slot(now);
        s.announcement(addr, 999, 41);
        let deadline = s.round.as_ref().ok_or("round")?.until;
        assert!(s.expire(deadline).is_empty());
        assert!(s.busy(addr));
        assert!(s.reply(addr, &ticket, &headers, deadline));
        let r = s.round.ok_or("round")?;
        assert_eq!((r.result.groups, r.result.timeouts), (0, 1));

        let (mut s, addr, _, _) = slot(now);
        s.disconnected(addr);
        assert!(!s.busy(addr));
        assert_eq!(s.round.ok_or("round")?.result.failed, 1);
        Ok(())
    }

    #[test]
    fn full_batches_only_free_the_lane_at_a_known_boundary() {
        let mut lane = HeaderLane::default();
        lane.request();
        for _ in 0..MAX_BATCH / P2P_HEADERS_PER_CHUNK {
            assert!(matches!(lane, HeaderLane::Reading(_)));
            lane.chunk(P2P_HEADERS_PER_CHUNK);
        }
        assert!(matches!(lane, HeaderLane::Clear));
        lane.request();
        lane.chunk(P2P_HEADERS_PER_CHUNK);
        lane.chunk(3);
        assert!(matches!(lane, HeaderLane::Clear));
        lane.request();
        lane.request();
        lane.chunk(4);
        assert!(matches!(lane, HeaderLane::Ambiguous));
    }
}
