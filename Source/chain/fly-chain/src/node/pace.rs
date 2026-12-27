//! How often one node is asked. A Grin node bans a peer that sent it more
//! than 500 messages within a minute (`MAX_PEER_MSG_PER_MIN` in its `p2p`).
//! Requests for large pieces keep an even gap. A block is often about 1.4 KiB:
//! at that gap a node gives some 5 KiB/s however good the connection is. So
//! blocks are asked for in a burst first, counted over the last minute.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(super) const REQUEST_GAP: Duration = Duration::from_millis(260);
/// The smallest gap between two requests for blocks.
pub(crate) const BODY_GAP: Duration = Duration::from_millis(60);
/// The gap once the last minute has been used up.
const SPENT_GAP: Duration = Duration::from_millis(400);
const MINUTE: Duration = Duration::from_secs(60);
/// Requests in the last minute that may follow each other closely.
const BURST: usize = 300;

#[derive(Default)]
pub(super) struct Pace {
    /// Every request of the last minute.
    sent: VecDeque<Instant>,
    /// The last one that was not for a block.
    other: Option<Instant>,
}

impl Pace {
    pub(super) fn note(&mut self, now: Instant) {
        self.other = Some(now);
        self.note_body(now);
    }

    pub(super) fn note_body(&mut self, now: Instant) {
        while self.sent.front().is_some_and(|at| now.saturating_duration_since(*at) >= MINUTE) {
            self.sent.pop_front();
        }
        self.sent.push_back(now);
    }

    fn gap(&self, now: Instant) -> Duration {
        let spent = self.sent.iter().rev().take_while(|at| now.saturating_duration_since(**at) < MINUTE).count();
        if spent < BURST { BODY_GAP } else { SPENT_GAP }
    }

    /// Whether anything but a block may be asked for. Blocks before it do
    /// not make it wait the whole gap: a run of them would leave it no turn.
    pub(super) fn ready(&self, now: Instant) -> bool {
        self.other.is_none_or(|last| now.saturating_duration_since(last) >= REQUEST_GAP) && self.body_ready(now)
    }

    /// Whether a block may be asked for.
    pub(super) fn body_ready(&self, now: Instant) -> bool {
        self.sent.back().is_none_or(|last| now.saturating_duration_since(*last) >= self.gap(now))
    }

    /// When the next request may go out, for blocks and for the rest.
    pub(super) fn deadlines(&self, now: Instant) -> impl Iterator<Item = Instant> {
        [(self.sent.back().copied(), self.gap(now)), (self.other, REQUEST_GAP)].into_iter()
            .filter_map(|(last, gap)| last?.checked_add(gap))
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// A node counts what came within its last minute, wherever that minute begins.
    #[test]
    fn no_minute_holds_enough_requests_for_a_ban() {
        let start = Instant::now();
        let mut pace = Pace::default();
        let (mut sent, mut others) = (Vec::new(), Vec::new());
        // ten minutes of a node that answers at once
        for ms in (0..600_000u64).step_by(5) {
            let now = start + Duration::from_millis(ms);
            // everything else goes first whenever it may
            if pace.ready(now) {
                pace.note(now);
                others.push(ms);
            } else if pace.body_ready(now) {
                pace.note_body(now);
            } else {
                continue;
            }
            sent.push(ms);
        }
        let busiest = sent.iter().map(|from| sent.iter().filter(|at| (*from..from + 60_000).contains(*at)).count()).max().unwrap_or(0);
        assert!(busiest <= 420, "{busiest} requests in a minute");
        let first = sent.iter().filter(|at| **at < 15_000).count();
        assert!(first >= 240, "{first} requests in the first 15 s");
        // blocks leave the rest its turns
        assert!(others.iter().filter(|at| **at < 60_000).count() >= 90, "{}", others.len());
        assert!(sent.len() >= 3_000, "{} in ten minutes", sent.len());
    }

    #[test]
    fn other_requests_keep_the_even_gap() {
        let now = Instant::now();
        let mut pace = Pace::default();
        assert!(pace.ready(now) && pace.body_ready(now));
        pace.note(now);
        assert_eq!(pace.deadlines(now).collect::<Vec<_>>(), [now + BODY_GAP, now + REQUEST_GAP]);
        assert!(!pace.body_ready(now + BODY_GAP - Duration::from_millis(1)) && pace.body_ready(now + BODY_GAP));
        assert!(!pace.ready(now + REQUEST_GAP - Duration::from_millis(1)) && pace.ready(now + REQUEST_GAP));
        pace.note_body(now + BODY_GAP * 4);
        assert!(!pace.ready(now + REQUEST_GAP) && pace.ready(now + BODY_GAP * 5), "a block delays the rest by its own gap only");
    }
}
