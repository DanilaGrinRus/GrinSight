//! The time deadlines are stamped and checked by. The clock of the device may
//! be hours off (ADR-093); the other side reads the same deadlines by its own.
//! One for the process, as the clock itself is.
use fly_paycore_clock::Correction;
use nostr_sdk::prelude::Timestamp;
use std::time::Instant;

static KNOWN: Correction = Correction::new();

/// The chain has confirmed the time.
pub fn note(confirmed: u64) {
    KNOWN.note(confirmed, Timestamp::now().as_secs(), Instant::now());
}

/// Seconds since 1970: what the device shows, put right as far as is known.
pub fn now() -> u64 {
    KNOWN.time(Timestamp::now().as_secs(), Instant::now())
}
