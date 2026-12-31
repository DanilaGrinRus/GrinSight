//! Clocks for tests. They stand until the test moves them, and whoever waits
//! by them is woken then. Should the test forget to, the waiting ends with a
//! panic after ten real seconds instead of hanging.
use crate::LocalClock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// The longest a test may leave somebody waiting, in real time.
const PATIENCE: Duration = Duration::from_secs(10);

struct Hands {
    now: Instant,
    wall: SystemTime,
    waiting: usize,
}

/// The hands of the clocks, for the test to hold.
#[derive(Clone)]
pub struct FakeClock(Arc<(Mutex<Hands>, Condvar)>);

impl std::fmt::Debug for FakeClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeClock")
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeClock {
    /// Clocks that show this moment and stand.
    pub fn new() -> Self {
        Self(Arc::new((Mutex::new(Hands { now: Instant::now(), wall: SystemTime::now(), waiting: 0 }), Condvar::new())))
    }

    /// What the code under test is given.
    pub fn clock(&self) -> LocalClock {
        LocalClock { fake: Some(self.clone()) }
    }

    fn hands(&self) -> MutexGuard<'_, Hands> {
        self.0 .0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets so much time pass on both clocks.
    pub fn advance(&self, time: Duration) {
        let mut hands = self.hands();
        hands.now = hands.now.checked_add(time).unwrap_or(hands.now);
        hands.wall = hands.wall.checked_add(time).unwrap_or(hands.wall);
        drop(hands);
        self.0 .1.notify_all();
    }

    /// The time that only goes forward shows this moment; the clock of the
    /// device is not touched.
    pub fn show(&self, now: Instant) {
        self.hands().now = now;
        self.0 .1.notify_all();
    }

    /// Somebody sets the clock of the device; how long things last is not touched.
    pub fn set_wall(&self, to: SystemTime) {
        self.hands().wall = to;
    }

    /// How many threads wait by these clocks now.
    pub fn waiting(&self) -> usize {
        self.hands().waiting
    }

    /// Until so many threads wait by these clocks: then the time can be moved
    /// without running past a wait that has not begun.
    pub fn until_waiting(&self, threads: usize) {
        let began = Instant::now();
        while self.waiting() < threads {
            assert!(began.elapsed() < PATIENCE, "nobody waits by the clock");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn now(&self) -> Instant {
        self.hands().now
    }

    pub(crate) fn wall(&self) -> SystemTime {
        self.hands().wall
    }

    pub(crate) fn sleep(&self, time: Duration) {
        self.wait(time, || None::<()>);
    }

    pub(crate) fn recv_timeout<T>(&self, from: &Receiver<T>, time: Duration) -> Result<T, RecvTimeoutError> {
        let look = || match from.try_recv() {
            Ok(message) => Some(Ok(message)),
            Err(TryRecvError::Disconnected) => Some(Err(RecvTimeoutError::Disconnected)),
            Err(TryRecvError::Empty) => None,
        };
        self.wait(time, look).unwrap_or(Err(RecvTimeoutError::Timeout))
    }

    /// Until `look` finds something or so much of the fake time has passed.
    fn wait<T>(&self, time: Duration, look: impl Fn() -> Option<T>) -> Option<T> {
        let began = Instant::now();
        let mut hands = self.hands();
        let until = hands.now.checked_add(time);
        hands.waiting = hands.waiting.saturating_add(1);
        let found = loop {
            if let Some(found) = look() { break Some(found); }
            if until.is_some_and(|until| hands.now >= until) { break None; }
            if began.elapsed() >= PATIENCE {
                hands.waiting = hands.waiting.saturating_sub(1);
                drop(hands);
                panic!("the fake clock stood still while somebody waited {time:?}");
            }
            // a message does not ring this bell: it is looked for every millisecond
            hands = self.0 .1.wait_timeout(hands, Duration::from_millis(1)).unwrap_or_else(PoisonError::into_inner).0;
        };
        hands.waiting = hands.waiting.saturating_sub(1);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn an_hour_passes_at_once_and_not_a_second_earlier() {
        let hands = FakeClock::new();
        let clock = hands.clock();
        let (began, real) = (clock.now(), Instant::now());
        let (say, said) = channel();
        let sleeper = std::thread::spawn({ let clock = clock.clone(); move || { clock.sleep(Duration::from_secs(3600)); let _ = say.send(clock.since(began)); } });
        hands.until_waiting(1);
        hands.advance(Duration::from_secs(3599));
        assert!(said.recv_timeout(Duration::from_millis(30)).is_err(), "woken too early");
        hands.advance(Duration::from_secs(1));
        assert_eq!(said.recv_timeout(Duration::from_secs(5)), Ok(Duration::from_secs(3600)));
        assert!(sleeper.join().is_ok());
        assert_eq!(hands.waiting(), 0);
        assert!(real.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_wait_for_a_message_ends_with_it_with_the_time_or_with_the_sender() {
        let hands = FakeClock::new();
        let clock = hands.clock();
        let (send, from) = channel();
        assert!(send.send(1).is_ok());
        assert_eq!(clock.recv_timeout(&from, Duration::from_secs(60)), Ok(1), "a message that is there is not waited for");
        assert_eq!(clock.recv_timeout(&from, Duration::ZERO), Err(RecvTimeoutError::Timeout));
        let waiter = std::thread::spawn({ let clock = clock.clone(); move || (clock.recv_timeout(&from, Duration::from_secs(60)), clock.recv_timeout(&from, Duration::from_secs(60)), clock.recv_timeout(&from, Duration::from_secs(60))) });
        hands.until_waiting(1);
        assert!(send.send(2).is_ok());
        // the first wait is over; the second one ends by the time
        for _ in 0..200 { hands.advance(Duration::from_secs(1)); std::thread::sleep(Duration::from_millis(1)); }
        drop(send);
        let told = waiter.join().unwrap_or((Ok(0), Ok(0), Ok(0)));
        assert_eq!(told.0, Ok(2));
        assert_eq!(told.1, Err(RecvTimeoutError::Timeout));
        assert!(told.2.is_err());
    }

    #[test]
    fn setting_the_device_clock_changes_no_duration() {
        let hands = FakeClock::new();
        let clock = hands.clock();
        let began = clock.now();
        hands.set_wall(SystemTime::UNIX_EPOCH);
        assert_eq!((clock.unix(), clock.since(began)), (0, Duration::ZERO));
        hands.advance(Duration::from_secs(5));
        assert_eq!((clock.unix(), clock.since(began)), (5, Duration::from_secs(5)));
    }
}
