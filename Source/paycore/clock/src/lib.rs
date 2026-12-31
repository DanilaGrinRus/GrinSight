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

#[cfg(test)]
mod tests {
    use super::*;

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
