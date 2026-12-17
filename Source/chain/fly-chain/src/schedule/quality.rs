//! Recent outcomes of one kind of transfer on one connection. No address,
//! chain choice or claimed height enters the score.
use grin_core::ser::{self, Writeable};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::time::{Duration, Instant};

// Count the checked payload in the local encoding without allocating a
// second multi-megabyte buffer. For bitmaps this is the decoded payload.
pub(crate) fn payload_bytes(value: &impl Writeable) -> usize {
    #[derive(Default)]
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter::default();
    ser::serialize_default(&mut counter, value).map_or(0, |()| counter.0)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Outcome {
    Valid { delay: Duration, bytes: usize },
    Timeout,
    Invalid,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Quality(VecDeque<(Instant, Outcome)>);

impl Quality {
    pub(crate) fn record(&mut self, now: Instant, outcome: Outcome) {
        if self.0.len() == 9 {
            self.0.pop_front();
        }
        self.0.push_back((now, outcome));
    }

    // An archive size change or a reorg can withdraw a timed-out request.
    // Do not erase other work, including a simultaneous unrelated failure.
    pub(super) fn withdraw_timeout(&mut self, time: Instant) -> bool {
        let Some(index) = self.0.iter().position(|(at, outcome)| {
            *at == time && matches!(outcome, Outcome::Timeout)
        }) else { return false };
        self.0.remove(index);
        true
    }

    // Compare useful completion rates first, then service time per 64 KiB
    // for large replies or just latency for short ones. Group nearby times
    // to retain caller order on small fluctuations. New/recovered links get
    // real work to sample; old failures fall out even without another reply.
    pub(crate) fn rank(&self, now: Instant) -> (u32, u128) {
        let mut good = 0u32;
        let mut failures = 0u32;
        let mut invalid = 0u32;
        let mut micros = 0u128;
        let mut units = 0u128;
        const UNIT: u128 = 64 * 1024;
        for (at, outcome) in &self.0 {
            if now.saturating_duration_since(*at) >= super::SEGMENT_TIMEOUT.saturating_mul(2) {
                continue;
            }
            match outcome {
                Outcome::Valid { delay, bytes } => {
                    good = good.saturating_add(1);
                    micros = micros.saturating_add(delay.as_micros());
                    units = units.saturating_add((*bytes as u128).max(UNIT));
                }
                Outcome::Invalid => {
                    invalid = invalid.saturating_add(1);
                    failures = failures.saturating_add(1);
                }
                Outcome::Timeout => failures = failures.saturating_add(1),
            }
        }
        let attempts = failures.saturating_add(good).max(1);
        let penalty = failures.saturating_add(invalid).saturating_mul(100).checked_div(attempts).unwrap_or_default();
        let cost = if good < 3 {
            0
        } else {
            micros.saturating_mul(UNIT).checked_div(units).unwrap_or_default() / 50_000
        };
        (penalty, cost)
    }
}
