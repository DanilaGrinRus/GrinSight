//! The Tor process for payments to and from the wallet's address, as the
//! payment core sees it.
//!
//! The core gets an `Onion` at once; the process behind it may still be
//! starting, may have failed or may have died. Until it answers nothing is
//! posted and nothing arrives. A process that is down, or whose Tor gave
//! up, is started again after a pause, and only after the previous process
//! is gone: two processes never announce one address.
#[cfg(test)]
use crate::checked::{Checked, TestResult};

use fly_paycore_clock::LocalClock;
use fly_paycore_bridge::onion_pipe::{Config, Event, Onion, Phase, PipeOnion, Starting, State};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Longest wait for the answer to one call. The process answers from
/// memory; it never waits for the network inside a call.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the Tor program is and what it is told that is not secret.
#[derive(Clone)]
pub struct OnionProgram {
    /// The program.
    pub program: PathBuf,
    /// Directory for Tor's own files: one per wallet, used by one process.
    pub data_dir: String,
    /// Pause before a process that is down is started again.
    pub retry: Duration,
    /// The owner's Tor switch: while it is set there is no process.
    pub off: crate::chain::TorSwitch,
    /// The clocks the pauses go by.
    pub clock: LocalClock,
}

/// Said while the owner has Tor switched off.
pub const TOR_OFF: &str = "Tor is switched off";

/// The longest pause before a failed Tor process is started again. Short,
/// as for message delivery: Tor mostly fails for the network, and the owner
/// should not wait long after the network is back.
const LONGEST_PAUSE: Duration = Duration::from_secs(120);

enum Stage {
    Starting(Starting),
    /// No child is alive. Wait for a later pump tick, never sleep in a wallet call.
    RetryLaunch(Instant),
    Ready(PipeOnion),
    Down(Instant, String),
}

/// Child IDs are increasing but restart from zero. Each launch uses a new
/// interval so a request exposed to the wallet can name only one child.
#[derive(Default)]
struct RequestIds {
    base: u64,
    next: u64,
}

impl RequestIds {
    fn begin(&mut self) {
        self.base = self.next;
    }

    fn expose(&mut self, raw: u64) -> Option<u64> {
        let id = self.base.checked_add(raw)?;
        if id < self.next {
            return None;
        }
        self.next = id.checked_add(1)?;
        Some(id)
    }

    fn child_id(&self, id: u64) -> Option<u64> {
        if id >= self.next {
            return None;
        }
        id.checked_sub(self.base)
    }
}

/// The `Onion` the host gives the bridge.
pub struct HostOnion {
    clock: LocalClock,
    given: OnionProgram,
    /// Both halves of the key of the address; `None` while the money is locked.
    address: Option<(Zeroizing<[u8; 32]>, [u8; 32])>,
    stage: Stage,
    /// Since when the process says its Tor has failed.
    failed_since: Option<Instant>,
    /// The worker monitors Tor even with no UI asking for status.
    last_check: Option<Instant>,
    /// How many times a process was tried for this wallet session.
    tries: u32,
    /// The change of the bridges the process was started under (K201).
    turn: u64,
    requests: RequestIds,
    /// Failures in a row: the process did not start, stopped, or its Tor
    /// stayed failed for the retry interval. Tor that came up clears it.
    failures: u32,
}

impl Drop for HostOnion {
    fn drop(&mut self) {
        self.given.off.set_tor_up(false);
    }
}

impl HostOnion {
    /// Start the process without waiting for it.
    pub fn start(given: &OnionProgram, secret: &Zeroizing<[u8; 32]>, public: &[u8; 32]) -> HostOnion {
        let clock = given.clock.clone();
        let mut onion = HostOnion {
            stage: Stage::Down(clock.now(), String::new()),
            clock,
            given: given.clone(),
            address: Some((secret.clone(), *public)),
            failed_since: None,
            last_check: None,
            tries: 0,
            turn: 0,
            requests: RequestIds::default(),
            failures: 0,
        };
        onion.given.off.set_tor_up(false);
        if !onion.given.off.onion_allowed() {
            onion.down(TOR_OFF);
        } else {
            onion.launch();
        }
        onion
    }

    fn launch(&mut self) {
        self.requests.begin();
        self.last_check = None;
        self.given.off.set_tor_up(false);
        let (secret, public) = match &self.address {
            Some((secret, public)) => (secret.clone(), *public),
            // The process wants a pair that fits. This one names nobody.
            None => match passing_key() {
                Some(pair) => pair,
                None => {
                    self.failures = self.failures.saturating_add(1);
                    self.stage = Stage::Down(self.clock.now(), "the random generator failed".into());
                    return;
                }
            },
        };
        let config = Config {
            secret: *secret,
            public,
            data_dir: self.given.data_dir.clone(),
            listen: self.address.is_some(),
            // read at every start: a change is taken up when the process is next started
            tor_bridges: self.given.off.bridge_text(),
        };
        self.failed_since = None;
        self.tries = self.tries.saturating_add(1);
        self.turn = crate::chain::bridges_turn(&self.given.off);
        self.stage = match PipeOnion::spawn_begin(&self.given.program, &config, CALL_TIMEOUT) {
            Ok(starting) => Stage::Starting(starting),
            Err(why) => {
                self.failures = self.failures.saturating_add(1);
                self.launch_failure(cfg!(target_os = "android"), &why)
            }
        };
    }

    fn launch_failure(&self, android: bool, why: &str) -> Stage {
        // On translated Android ABIs even an installed helper can miss the
        // bounded exec handshake. Only the first spawn gets a short retry.
        // Nothing has been posted and the failed child is already gone.
        let now = self.clock.now();
        if android && self.tries == 1 && self.given.program.is_file() {
            Stage::RetryLaunch(now)
        } else {
            Stage::Down(now, why.chars().take(200).collect())
        }
    }

    fn down(&mut self, why: &str) {
        self.down_since(self.clock.now(), why);
    }

    /// The process did not become ready, stopped, or its Tor stayed failed.
    fn fail_since(&mut self, since: Instant, why: &str) {
        self.failures = self.failures.saturating_add(1);
        self.down_since(since, why);
    }

    fn down_since(&mut self, since: Instant, why: &str) {
        // whatever was there is dropped here, and its process with it
        self.stage = Stage::Down(since, why.chars().take(200).collect());
        self.given.off.set_tor_up(false);
    }

    fn check_due(&self, now: Instant) -> bool {
        // A live pipe can outlast a failed address listener.
        let interval = Duration::from_secs(if self.given.off.tor_up() { 5 } else { 1 });
        self.last_check.is_none_or(|last| now.saturating_duration_since(last) >= interval)
    }

    fn observe(&mut self, state: &State, now: Instant) {
        self.last_check = Some(now);
        self.given.off.set_tor_up(matches!(state.phase, Phase::Up | Phase::Listening));
        if state.phase == Phase::Failed {
            let since = *self.failed_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= self.given.retry {
                // The child already had the retry interval to recover. Keep
                // that deadline so live() can restart it on the next poll.
                self.fail_since(since, &state.problem);
            }
        } else {
            self.failed_since = None;
            if matches!(state.phase, Phase::Up | Phase::Listening) {
                self.failures = 0;
            }
        }
    }

    /// Move the state on and return the process if it can be asked.
    fn live(&mut self) -> Option<&mut PipeOnion> {
        // K193: with Tor switched off there is no process - the one that
        // ran is let go at once; switched back on, one is started at once
        if !self.given.off.onion_allowed() {
            if !matches!(&self.stage, Stage::Down(_, why) if why == TOR_OFF) {
                self.down(TOR_OFF);
            }
            // Switched off by the owner: not a failure of the process.
            self.failures = 0;
            return None;
        }
        if matches!(&self.stage, Stage::Down(_, why) if why == TOR_OFF) {
            self.launch();
        }
        // K201: the bridges were changed - a new process, on the new lines, at once
        if crate::chain::bridges_turn(&self.given.off) != self.turn {
            // the old one first, to its end: two at once would contend for the same files
            self.stage = Stage::Down(self.clock.now(), String::new());
            // New bridges are a new start: earlier failures do not count against them.
            self.failures = 0;
            self.launch();
        }
        match &mut self.stage {
            Stage::Starting(starting) => match starting.poll() {
                None => {}
                Some(Ok(onion)) => self.stage = Stage::Ready(onion),
                Some(Err(why)) => self.fail_since(self.clock.now(), &why),
            },
            Stage::Ready(onion) => {
                if !onion.alive() {
                    self.fail_since(self.clock.now(), "the Tor process stopped");
                }
            }
            Stage::RetryLaunch(since) => {
                if self.clock.since(*since) >= Duration::from_secs(1) {
                    self.launch();
                }
            }
            Stage::Down(since, _) => {
                if self.clock.since(*since) >= crate::chain::pause(self.given.retry, self.failures, LONGEST_PAUSE) {
                    self.launch();
                }
            }
        }
        match &mut self.stage {
            Stage::Ready(onion) => Some(onion),
            _ => None,
        }
    }

    fn current_request(&mut self, id: u64) -> Option<(&mut PipeOnion, u64)> {
        self.live()?;
        // live() may have replaced the child. Resolve the ID after that step.
        let raw = self.requests.child_id(id)?;
        match &mut self.stage {
            Stage::Ready(onion) => Some((onion, raw)),
            _ => None,
        }
    }
}

/// A key made for one start of a Tor that announces no address.
fn passing_key() -> Option<(Zeroizing<[u8; 32]>, [u8; 32])> {
    let mut secret = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(secret.as_mut()).ok()?;
    let public = ed25519_dalek::SigningKey::from_bytes(&secret).verifying_key().to_bytes();
    Some((secret, public))
}

impl Onion for HostOnion {
    fn set_address_key(&mut self, key: Option<(&[u8; 32], &[u8; 32])>) -> bool {
        self.address = key.map(|(secret, public)| (Zeroizing::new(*secret), *public));
        // The process that has the key ends first, to its end: two never
        // announce one address, and this one's copy goes with it.
        self.stage = Stage::Down(self.clock.now(), String::new());
        self.failures = 0;
        if self.given.off.onion_allowed() {
            self.launch();
        } else {
            self.down(TOR_OFF);
        }
        true
    }
    fn suspend_network(&mut self) {
        self.down(TOR_OFF);
    }
    fn resume_network(&mut self) {
        // live checks the installed route and polls startup without asking for state.
        let _ = self.live();
    }
    fn post(&mut self, ticket: &[u8; 16], to: &[u8; 32], body: &str) -> bool {
        self.live().is_some_and(|onion| onion.post(ticket, to, body))
    }
    fn next(&mut self) -> Option<Event> {
        // profile_round calls next even while the window sleeps. Readiness
        // must reach the mailbox without a paycore.onion.status request.
        self.live()?;
        if self.check_due(self.clock.now()) {
            let _ = self.state();
        }
        match self.live()?.next()? {
            Event::Request { id, body } => Some(Event::Request { id: self.requests.expose(id)?, body }),
            event => Some(event),
        }
    }
    fn awaiting(&mut self, id: u64) -> bool {
        self.current_request(id).is_some_and(|(onion, raw)| onion.awaiting(raw))
    }
    fn answer(&mut self, id: u64, body: &str) -> bool {
        self.current_request(id).is_some_and(|(onion, raw)| onion.answer(raw, body))
    }
    fn state(&mut self) -> State {
        let Some(onion) = self.live() else {
            return match &self.stage {
                Stage::Down(_, why) => State { phase: Phase::Failed, problem: why.clone() },
                _ => State { phase: Phase::Starting, problem: String::new() },
            };
        };
        let state = onion.state();
        self.observe(&state, self.clock.now());
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRIDGE: &str = "obfs4 192.0.2.1:443 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA cert=abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefgh iat-mode=0";

    fn direct() -> TestResult<crate::connection::Route> {
        crate::connection::Route::direct(1, 10, false).checked()
    }
    fn tor(bridges: &str) -> TestResult<crate::connection::Route> {
        use crate::connection::{Route, Way};
        Route::tor(if bridges.is_empty() { Way::Tor } else { Way::Obfs4 }, bridges.to_owned(), 2, None).checked()
    }

    fn observer() -> TestResult<HostOnion> {
        let given = OnionProgram {
            clock: fly_paycore_clock::LocalClock::system(),
            program: PathBuf::new(),
            data_dir: String::new(),
            retry: Duration::from_secs(30),
            off: crate::chain::TorSet::managed(direct()?, fly_paycore_clock::LocalClock::system()),
        };
        let mut onion = HostOnion::start(&given, &Zeroizing::new([1; 32]), &[2; 32]);
        given.off.replace_route(tor("")?);
        onion.turn = crate::chain::bridges_turn(&given.off);
        Ok(onion)
    }

    /// With the money locked the process is started without the address: no
    /// copy of its key stays here, and the key that fits comes back.
    #[test]
    fn the_address_key_is_dropped_and_given_back() -> TestResult {
        let mut onion = observer()?;
        onion.given.program = PathBuf::new();
        assert!(onion.set_address_key(None));
        assert!(onion.address.is_none());
        let (secret, public) = passing_key().checked()?;
        assert_eq!(ed25519_dalek::SigningKey::from_bytes(&secret).verifying_key().to_bytes(), public);
        assert_ne!(passing_key().checked()?.1, public);
        assert!(onion.set_address_key(Some((&secret, &public))));
        assert!(onion.address.as_ref().is_some_and(|(kept, named)| **kept == *secret && *named == public));
        // with Tor switched off nothing is started by this
        onion.given.off.replace_route(direct()?);
        let tries = onion.tries;
        assert!(onion.set_address_key(None));
        assert_eq!(onion.tries, tries);
        Ok(())
    }

    #[test]
    fn only_first_failed_android_spawn_is_retried_early() -> TestResult {
        let mut onion = observer()?;
        onion.tries = 1;
        assert!(matches!(onion.launch_failure(true, "missing"), Stage::Down(_, _)));
        onion.given.program = std::env::current_exe().checked()?;
        assert!(matches!(onion.launch_failure(false, "exec"), Stage::Down(_, _)));
        onion.stage = onion.launch_failure(true, "exec");
        assert!(matches!(onion.stage, Stage::RetryLaunch(_)));
        // Use a missing program for all actual launch attempts.
        onion.given.program = PathBuf::new();
        onion.turn = crate::chain::bridges_turn(&onion.given.off);
        assert_eq!(onion.state().phase, Phase::Starting);
        assert_eq!(onion.tries, 1);
        onion.stage = Stage::RetryLaunch(Instant::now().checked_sub(Duration::from_secs(2)).checked()?);
        assert_eq!(onion.state().phase, Phase::Failed);
        assert_eq!(onion.tries, 2);
        onion.given.program = std::env::current_exe().checked()?;
        assert!(matches!(onion.launch_failure(true, "exec"), Stage::Down(_, _)));
        onion.stage = Stage::RetryLaunch(Instant::now().checked_sub(Duration::from_secs(2)).checked()?);
        onion.given.off.replace_route(direct()?);
        assert!(onion.live().is_none());
        assert_eq!(onion.tries, 2);
        Ok(())
    }

    #[test]
    fn background_checks_slow_down_but_continue_after_tor_is_up() -> TestResult {
        let mut onion = observer()?;
        let start = Instant::now();
        assert!(onion.check_due(start));
        for phase in [Phase::Up, Phase::Listening] {
            onion.observe(&State { phase, problem: String::new() }, start);
            assert!(!onion.check_due(start.checked_add(Duration::from_secs(4)).checked()?));
            assert!(onion.check_due(start.checked_add(Duration::from_secs(5)).checked()?));
        }
        let later = start.checked_add(Duration::from_secs(5)).checked()?;
        onion.observe(&State { phase: Phase::Failed, problem: "listener stopped".into() }, later);
        assert!(!onion.given.off.tor_up());
        assert!(!onion.check_due(later));
        assert!(onion.check_due(later.checked_add(Duration::from_secs(1)).checked()?));
        Ok(())
    }

    #[test]
    fn failures_in_a_row_lengthen_the_pause_until_tor_is_up() -> TestResult {
        let mut onion = observer()?;
        assert_eq!(onion.failures, 0, "Tor that the owner switched off has not failed");
        let failed = State { phase: Phase::Failed, problem: "listener stopped".into() };
        let start = Instant::now();
        onion.observe(&failed, start);
        assert_eq!(onion.failures, 0, "Tor has the retry interval to recover");
        onion.observe(&failed, start.checked_add(onion.given.retry).checked()?);
        assert_eq!(onion.failures, 1);
        assert_eq!(
            [1, 2, 3, 4, 40].map(|n| crate::chain::pause(onion.given.retry, n, LONGEST_PAUSE).as_secs()), [30, 60, 120, 120, 120],
        );
        onion.observe(&State { phase: Phase::Starting, problem: String::new() }, start);
        assert_eq!(onion.failures, 1, "a process that only starts has not recovered");
        onion.observe(&State { phase: Phase::Up, problem: String::new() }, start);
        assert_eq!(onion.failures, 0);
        Ok(())
    }

    #[test]
    fn only_one_retry_interval_for_a_continuous_tor_failure() -> TestResult {
        let mut onion = observer()?;
        let failed = State { phase: Phase::Failed, problem: "listener stopped".into() };
        let start = Instant::now();
        onion.observe(&failed, start);
        onion.observe(&State { phase: Phase::Up, problem: String::new() }, start);
        assert!(onion.failed_since.is_none());
        let again = start.checked_add(Duration::from_secs(1)).checked()?;
        onion.observe(&failed, again);
        onion.observe(&failed, start.checked_add(onion.given.retry).checked()?);
        assert!(matches!(&onion.stage, Stage::Down(_, why) if why == TOR_OFF));
        onion.observe(&failed, again.checked_add(onion.given.retry).checked()?);
        assert!(matches!(&onion.stage, Stage::Down(since, why) if *since == again && why == &failed.problem));
        Ok(())
    }

    #[test]
    fn request_ids_resolve_only_against_the_child_that_issued_them() -> TestResult {
        let mut ids = RequestIds::default();
        let first = ids.expose(0).checked()?;
        let later = ids.expose(4).checked()?;
        assert_eq!(ids.child_id(first), Some(0));
        assert_eq!(ids.child_id(later), Some(4));
        ids.begin();
        assert_eq!(ids.child_id(first), None);
        assert_eq!(ids.child_id(later), None);
        let new = ids.expose(0).checked()?;
        assert_ne!(new, first);
        assert_ne!(new, later);
        assert_eq!(ids.child_id(new), Some(0));
        assert!(ids.expose(0).is_none());
        Ok(())
    }

    /// With no process to ask, nothing is taken and nothing is made up.
    #[test]
    fn a_tor_process_that_is_not_there_is_never_spoken_for() {
        let given = OnionProgram {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-tor-program"),
            data_dir: String::new(),
            retry: Duration::from_secs(3600),
            off: crate::chain::TorSwitch::default(),
        };
        let mut onion = HostOnion::start(&given, &Zeroizing::new([1; 32]), &[2; 32]);
        assert!(!onion.post(&[2; 16], &[3; 32], "{}"));
        assert!(onion.next().is_none());
        assert!(!onion.awaiting(1));
        assert!(!onion.answer(1, "{}"));
        let state = onion.state();
        assert_eq!(state.phase, Phase::Failed);
        assert_eq!(state.problem, "the Tor process could not be started");
    }

    /// A Tor program that fell is started again after its pause, not a second
    /// sooner, whatever becomes of the clock of the device; a night of sleep
    /// is one attempt, not many.
    #[test]
    fn a_fallen_tor_program_is_replaced_after_its_pause_and_not_before() -> TestResult {
        let hands = fly_paycore_clock::FakeClock::new();
        let given = OnionProgram {
            clock: hands.clock(),
            program: std::env::temp_dir().join("no-such-tor-program"),
            data_dir: String::new(),
            retry: Duration::from_secs(30),
            off: crate::chain::TorSwitch::default(),
        };
        let mut onion = HostOnion::start(&given, &Zeroizing::new([1; 32]), &[2; 32]);
        let mut tries = 1;
        for pause in [30, 60, 120, 120] {
            assert_eq!(onion.tries, tries);
            hands.set_wall(std::time::SystemTime::UNIX_EPOCH);
            hands.advance(Duration::from_secs(pause - 1));
            assert!(onion.next().is_none());
            assert_eq!(onion.tries, tries, "before the {pause} seconds were over");
            hands.advance(Duration::from_secs(1));
            assert!(onion.next().is_none());
            tries += 1;
            assert_eq!(onion.tries, tries, "after {pause} seconds");
        }
        hands.advance(Duration::from_secs(3600));
        for _ in 0..3 { assert!(onion.next().is_none()); }
        assert_eq!(onion.tries, tries + 1);
        Ok(())
    }

    /// Working without Tor there is no process and none is tried; with a Tor
    /// route chosen, one is started at once, without the pause between
    /// tries; without Tor again, it is let go at once.
    #[test]
    fn the_tor_process_follows_the_connection() -> TestResult {
        let off = crate::chain::TorSet::managed(direct()?, fly_paycore_clock::LocalClock::system());
        let given = OnionProgram {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-tor-program"),
            data_dir: String::new(),
            retry: Duration::from_secs(3600),
            off: off.clone(),
        };
        let mut onion = HostOnion::start(&given, &Zeroizing::new([1; 32]), &[2; 32]);
        assert_eq!(onion.tries, 0, "not even tried");
        assert_eq!(onion.state().problem, TOR_OFF);
        assert!(!onion.post(&[2; 16], &[3; 32], "{}"));
        assert_eq!(onion.tries, 0);
        off.replace_route(tor("")?);
        assert_eq!(onion.state().problem, "the Tor process could not be started", "tried at once");
        assert_eq!(onion.tries, 1);
        // K201: changed bridges start it anew at once; unchanged, the pause
        // between tries is kept
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 1);
        off.replace_route(tor(BRIDGE)?);
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 2, "tried again at once");
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 2, "and once");
        off.replace_route(direct()?);
        assert_eq!(onion.state().problem, TOR_OFF);
        assert_eq!(onion.tries, 2);
        off.replace_route(tor(BRIDGE)?);
        assert_eq!(onion.state().problem, "the Tor process could not be started");
        assert_eq!(onion.tries, 3);
        off.replace_route(direct()?);
        assert_eq!(onion.state().problem, TOR_OFF);
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 3, "and not again while it is off");
        Ok(())
    }
    /// A saved route that leaves the address's Tor as it was starts
    /// no new process - not for the board's route, not for Nostr's, not for
    /// the same setting again. Its own route starts one at once, and so does
    /// the way from direct back to Tor.
    #[test]
    fn the_tor_process_is_started_anew_only_for_its_own_route() -> TestResult {
        use crate::connection::{Route, Way};
        use fly_paycore_bridge::ports::Kept;
        let all = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
            nostr: true, onion: true, board: true, exchange: true };
        let tor = Route::tor(Way::Tor, String::new(), 1, None).checked()?;
        let off = crate::chain::TorSet::managed(tor.clone(), fly_paycore_clock::LocalClock::system());
        let given = OnionProgram {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-tor-program"),
            data_dir: String::new(),
            retry: Duration::from_secs(3600),
            off: off.clone(),
        };
        let mut onion = HostOnion::start(&given, &Zeroizing::new([1; 32]), &[2; 32]);
        assert_eq!(onion.tries, 1);
        let board = tor.clone().with_module_route(2, true, true);
        for (route, kept) in [
            (board.clone(), Kept { board: false, ..all }),
            (board.clone().with_module_route(3, true, true), all),
            (board.clone().with_module_route(4, false, true), Kept { exchange: false, ..all }),
            (board.with_sync_over_tor(5, true), Kept { chain: false, ..all }),
            (tor.clone(), Kept { nostr: false, glaux: false, board: false, exchange: false, chain: false, ..all }),
        ] {
            off.install_route(route, kept);
            assert!(onion.next().is_none());
            assert_eq!(onion.state().phase, Phase::Failed);
            assert_eq!(onion.tries, 1, "started anew for {kept:?}");
        }
        off.install_route(tor.clone(), Kept { onion: false, ..all });
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 2, "its own route: at once");
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 2, "and once");
        // direct: no Tor of the address at all; back to Tor: a new one at once
        off.install_route(Route::direct(6, 10, false).checked()?, Kept::default());
        assert_eq!(onion.state().problem, TOR_OFF);
        assert_eq!(onion.tries, 2);
        off.install_route(tor, Kept::default());
        assert!(onion.next().is_none());
        assert_eq!(onion.tries, 3, "from direct back to Tor");
        Ok(())
    }
}
