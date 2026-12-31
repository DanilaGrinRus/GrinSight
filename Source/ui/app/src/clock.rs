//! The clocks of this device, asked for in one place (ADR-092). A test hands
//! the window clocks of its own that go only when it moves them.
use fly_paycore_clock::LocalClock;
use std::time::{Duration, Instant, SystemTime};

thread_local! {
    static LOCAL: std::cell::RefCell<LocalClock> = std::cell::RefCell::new(LocalClock::system());
}

/// For a thread that waits: it is given a copy before it is started.
pub(crate) fn local() -> LocalClock { LOCAL.with_borrow(Clone::clone) }

/// Time that only goes forward.
pub(crate) fn now() -> Instant { LOCAL.with_borrow(LocalClock::now) }

/// How long ago that was; nothing for a moment still to come.
pub(crate) fn since(then: Instant) -> Duration { LOCAL.with_borrow(|clock| clock.since(then)) }

/// What the clock of the device shows; its owner can set it to anything.
pub(crate) fn wall() -> SystemTime { LOCAL.with_borrow(LocalClock::wall) }

pub(crate) fn sleep(time: Duration) { local().sleep(time); }

/// This thread goes by these clocks from here on.
pub(crate) fn follow(clock: LocalClock) { LOCAL.replace(clock); }
