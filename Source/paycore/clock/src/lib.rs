//! The clocks of this device, handed to the code that decides by time
//! (ADR-092). Whoever is given a [`LocalClock`] neither asks the system for
//! the time nor sleeps by itself, so a test can hand over clocks that go only
//! when the test moves them and see three minutes pass at once.
//!
//! This is not the time a payment goes by: confirmed time comes from the
//! chain and has a port of its own.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::arithmetic_side_effects, missing_docs)]
#![cfg_attr(not(feature = "fake"), deny(clippy::panic))]
// The one place that asks the system.
#![allow(clippy::disallowed_methods)]

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(feature = "fake")]
mod fake;
#[cfg(feature = "fake")]
pub use fake::FakeClock;

/// The clocks of this device. A copy goes to every thread that waits.
#[derive(Clone, Debug, Default)]
pub struct LocalClock {
    #[cfg(feature = "fake")]
    fake: Option<FakeClock>,
}

impl LocalClock {
    /// The real ones.
    pub fn system() -> Self {
        Self::default()
    }

    /// Time that only goes forward, for how long something lasts.
    pub fn now(&self) -> Instant {
        #[cfg(feature = "fake")]
        if let Some(fake) = &self.fake {
            return fake.now();
        }
        Instant::now()
    }

    /// What the clock of the device shows. Its owner can set it to anything.
    pub fn wall(&self) -> SystemTime {
        #[cfg(feature = "fake")]
        if let Some(fake) = &self.fake {
            return fake.wall();
        }
        SystemTime::now()
    }

    /// The same as seconds since 1970; 0 for an earlier date.
    pub fn unix(&self) -> u64 {
        self.wall().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
    }

    /// How long ago that was; nothing for a moment still to come.
    pub fn since(&self, then: Instant) -> Duration {
        self.now().saturating_duration_since(then)
    }

    /// Waits so long.
    pub fn sleep(&self, time: Duration) {
        #[cfg(feature = "fake")]
        if let Some(fake) = &self.fake {
            return fake.sleep(time);
        }
        std::thread::sleep(time);
    }

    /// Waits for a message, no longer than so.
    pub fn recv_timeout<T>(&self, from: &Receiver<T>, time: Duration) -> Result<T, RecvTimeoutError> {
        #[cfg(feature = "fake")]
        if let Some(fake) = &self.fake {
            return fake.recv_timeout(from, time);
        }
        from.recv_timeout(time)
    }
}

/// How far the clock of the device is off, by the confirmed time (ADR-093):
/// deadlines that somebody else reads are stamped and checked by the right
/// time. Like the confirmed time itself it is let go once the clock moves
/// against the time that only goes forward: it was set, or the device slept.
#[derive(Debug, Default)]
pub struct Correction(std::sync::Mutex<Option<Off>>);

#[derive(Clone, Copy, Debug)]
struct Off {
    confirmed: u64,
    device: u64,
    at: Instant,
}

/// A clock this close is right. It is the bound the chain goes by.
const RIGHT_SECS: u64 = 300;

impl Correction {
    /// None yet.
    pub const fn new() -> Self {
        Self(std::sync::Mutex::new(None))
    }

    /// The time was confirmed while the device showed `device`.
    pub fn note(&self, confirmed: u64, device: u64, at: Instant) {
        let off = (confirmed.abs_diff(device) > RIGHT_SECS).then_some(Off { confirmed, device, at });
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = off;
    }

    /// The right time when the device shows `device`, as far as it is known.
    pub fn time(&self, device: u64, at: Instant) -> u64 {
        let off = *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        off.and_then(|off| {
            let passed = at.saturating_duration_since(off.at).as_secs();
            let same = off.device.saturating_add(passed).abs_diff(device) <= RIGHT_SECS;
            same.then(|| off.confirmed.saturating_add(passed))
        }).unwrap_or(device)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_clock_is_corrected_until_it_is_set() {
        let (at, right) = (Instant::now(), 1_800_000_000);
        let later = at + Duration::from_secs(600);
        let known = Correction::new();
        assert_eq!(known.time(right, at), right);
        for wrong in [right - 3 * 3600, right + 3 * 3600] {
            known.note(right, wrong, at);
            assert_eq!(known.time(wrong, at), right);
            assert_eq!(known.time(wrong + 600, later), right + 600);
            // the owner set it right, or it slept
            assert_eq!(known.time(right + 600, later), right + 600);
            assert_eq!(known.time(wrong + 9000, later), wrong + 9000);
        }
        known.note(right, right + RIGHT_SECS, at);
        assert_eq!(known.time(right + RIGHT_SECS, at), right + RIGHT_SECS, "a clock that is right enough decides");
    }

    #[test]
    fn the_real_clocks_go_and_a_message_ends_the_wait() {
        let clock = LocalClock::system();
        let began = clock.now();
        clock.sleep(Duration::from_millis(5));
        assert!(clock.since(began) >= Duration::from_millis(5));
        assert!(clock.unix() > 1_700_000_000);
        assert_eq!(clock.since(clock.now() + Duration::from_secs(60)), Duration::ZERO);
        let (send, from) = std::sync::mpsc::channel();
        assert_eq!(clock.recv_timeout::<u8>(&from, Duration::from_millis(1)), Err(RecvTimeoutError::Timeout));
        assert!(send.send(7).is_ok());
        assert_eq!(clock.recv_timeout(&from, Duration::from_secs(9)), Ok(7));
    }
}
