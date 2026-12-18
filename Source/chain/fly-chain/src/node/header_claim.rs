//! A higher tip is a reason to fetch headers, never evidence of their validity.
//! The candidate owns this budget across sockets. It is not persisted on disk.
use super::{later, Duration, Instant, RETRY_MAX};

// Enough for two full request deadlines, the first rest and scheduling slack.
const WINDOW: Duration = Duration::from_secs(120);
const PRIORITY: Duration = Duration::from_secs(WINDOW.as_secs() / 2);

#[derive(Default)]
pub(super) enum Claim {
    #[default]
    Clear,
    Waiting { work: u64, until: Instant, missed: bool },
    Paused(Instant),
}

impl Claim {
    // Track the highest outstanding report. A later ping can raise it but
    // cannot retract it for just the instant when the reply is evaluated.
    pub(super) fn observe(&mut self, work: u64, ours: u64, now: Instant) -> u64 {
        if let Self::Waiting { work: peak, .. } = self {
            if *peak > ours {
                *peak = (*peak).max(work);
                return *peak;
            }
        }
        *self = if work > ours {
            Self::Waiting { work, until: later(now, WINDOW), missed: false }
        } else {
            Self::Clear
        };
        work
    }

    // Give a waiting source a turn before the deadline even when another
    // source has consistently won on throughput during a long download.
    pub(super) fn priority(&self, now: Instant) -> Option<Instant> {
        match *self {
            Self::Waiting { until, .. } if until.saturating_duration_since(now) <= PRIORITY => Some(until),
            _ => None,
        }
    }

    pub(super) fn advanced(&mut self, ours: u64, now: Instant) {
        if let Self::Waiting { work, .. } = *self {
            *self = Self::Clear;
            self.observe(work, ours, now);
        }
    }

    pub(super) fn miss(&mut self, ours: u64) -> bool {
        if let Self::Waiting { work, missed, .. } = self {
            if *work > ours {
                return std::mem::replace(missed, true);
            }
        }
        false
    }

    pub(super) fn pause(&mut self, now: Instant) -> Instant {
        let until = later(now, RETRY_MAX);
        *self = Self::Paused(until);
        until
    }

    pub(super) fn paused_until(&self, now: Instant) -> Option<Instant> {
        match *self {
            Self::Paused(until) if now < until => Some(until),
            _ => None,
        }
    }

    pub(super) fn retained(&self, now: Instant) -> bool {
        match *self {
            Self::Waiting { until, .. } => now < later(until, RETRY_MAX),
            _ => self.paused_until(now).is_some(),
        }
    }

    // A gap in local service is not the peer's fault. Preserve the first
    // miss, but allow a fresh response window after sleep or storage errors.
    pub(super) fn expired(&mut self, ours: u64, now: Instant, interrupted: bool) -> bool {
        if let Self::Waiting { work, until, .. } = self {
            if *work <= ours {
                *self = Self::Clear;
            } else if interrupted {
                *until = later(now, WINDOW);
            } else {
                return now >= *until;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_reports_and_new_handshakes_keep_the_first_deadline_and_miss() {
        let mut claim = Claim::default();
        let start = Instant::now();
        assert_eq!(claim.observe(101, 100, start), 101);
        assert!(!claim.miss(100));
        assert!(claim.priority(start).is_none());
        let retry = start + WINDOW / 2;
        assert_eq!(claim.priority(retry), Some(start + WINDOW));
        assert_eq!(claim.observe(99, 100, retry), 101);
        assert_eq!(claim.observe(103, 100, retry), 103);
        assert!(claim.miss(100));
        assert!(!claim.expired(100, retry, false));
        assert!(claim.expired(100, start + WINDOW, false));
        let resume = claim.pause(start + WINDOW);
        assert_eq!(claim.paused_until(start + WINDOW), Some(resume));
        assert!(claim.retained(start + WINDOW));
        assert_eq!(claim.paused_until(resume), None);
        assert_eq!(claim.observe(99, 100, resume), 99);
        assert!(!claim.miss(100));
    }

    #[test]
    fn local_interruptions_extend_time_but_only_verified_progress_clears_a_miss() {
        let mut claim = Claim::default();
        let start = Instant::now();
        claim.observe(200, 100, start);
        assert!(!claim.miss(100));
        assert!(!claim.expired(100, start + WINDOW, true));
        assert!(!claim.expired(100, start + WINDOW, false));
        assert!(claim.miss(100));
        claim.advanced(150, start + WINDOW);
        assert!(claim.priority(start + WINDOW).is_none());
        assert!(!claim.miss(150));
        assert!(!claim.expired(200, start + WINDOW * 2, false));
        assert!(!claim.miss(200));
        assert!(!claim.retained(start + WINDOW * 2));
    }
}
