//! Nonblocking Nostr helper lifecycle. The core gets a mailbox immediately.
//! Until the helper is ready, delivery stays busy and stored replies are
//! unknown. Restart only after the previous process has released its files.
use fly_paycore_clock::LocalClock;
use fly_paycore_bridge::pipe::{Config, PipeMailbox, Starting};
use fly_paycore_bridge::ports::{Envelope, Incoming, Mailbox, Published, TransportSpec};
use crate::chain::update;
use crate::connection::Way;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a sealed payment message (a request or its reply) may wait at
/// relays, in seconds: the longest the protocol allows. Chat keeps its own
/// short window in the transport. The signing rules do not depend on this:
/// a payment whose sender locked the wallet still cannot be signed.
const DELIVERY_WINDOW_SECS: u32 = 7 * 24 * 60 * 60;
/// Longest wait for a relay to acknowledge, in milliseconds.
const PUBLISH_TIMEOUT_MS: u32 = 20_000;
/// How long one contact is polled for a message, in milliseconds.
const POLL_MS: u32 = 100;
/// Longest wait for the transport's network to come up, in seconds.
const START_TIMEOUT_SECS: u32 = 180;
/// A cold publication needs time for both connection and relay acknowledgement.
const CALL_TIMEOUT: Duration = Duration::from_millis(PUBLISH_TIMEOUT_MS as u64 * 2 + 5_000);

/// Where the transport program is and what it is told that is not secret.
#[derive(Clone)]
pub struct Launcher {
    /// The transport program.
    pub program: PathBuf,
    /// Ordered addresses for payment delivery.
    pub relay: String,
    /// Ordered addresses for chat delivery.
    pub chat_relay: String,
    /// The user explicitly chose a direct connection to the relays.
    pub direct_chat: bool,
    /// Allow encrypted payment envelopes on the selected non-Tor route.
    pub payments_without_tor: bool,
    /// Numeric SOCKS5 endpoint chosen for the relays, or empty.
    pub socks_proxy: String,
    /// Invalid saved settings disable delivery until corrected.
    pub invalid_preferences: bool,
    /// Directory for the transport's own files.
    pub data_dir: String,
    /// Pause before a transport that is down is started again.
    pub retry: Duration,
    /// Current Nostr route, or the legacy Tor switch if no route is configured.
    pub off: crate::chain::TorSwitch,
    /// The clocks the pauses go by.
    pub clock: LocalClock,
}

impl Launcher {
    pub(crate) fn active_relays(&self) -> (String, String) {
        self.off.route().filter(|route| !route.nostr_direct()).and_then(|route| route.verified_relays)
            .filter(|selection| selection.matches(&self.relay, &self.chat_relay))
            .map_or_else(|| (self.relay.clone(), self.chat_relay.clone()),
                |selection| selection.effective(&self.relay, &self.chat_relay))
    }
}

/// What the transport is doing, for the interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Phase {
    /// There is none: the profile is locked or has no transport identity.
    #[default]
    None,
    /// Its process runs and has not reported ready yet.
    Starting,
    /// It answers.
    Ready,
    /// It failed or stopped; it will be started again.
    Down,
}

/// The state of the transport as last seen by the worker.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// What it is doing.
    pub phase: Phase,
    /// Why it is down, if it is.
    pub error: Option<String>,
    /// How many times a process has been started for this profile session.
    pub starts: u32,
    /// What the running transport says is in its way (the relay cannot be
    /// reached, the relay refused and why), if anything. Words to show.
    pub problem: Option<String>,
    /// What hinders a transport that still gets through: some of its relays
    /// do not answer. Words to show; nothing is decided on them.
    pub notice: Option<String>,
    /// Failures in a row: the process did not start, did not become ready,
    /// or stopped by itself before it had worked for five minutes.
    pub failures: u32,
}

/// The longest pause before a failed transport is started again. Shorter
/// than for the chain process: a start can fail for the network alone, and
/// the owner should not wait long after the network is back.
const LONGEST_PAUSE: Duration = Duration::from_secs(120);

/// Shared between the worker, which writes it, and the interface's thread.
pub type SharedReport = Arc<Mutex<Report>>;

enum Stage {
    Starting(Starting),
    Ready(PipeMailbox),
    Down(Instant),
    /// Suspended until a usable route and valid preferences are available.
    Off,
}

/// Said while the owner has Tor switched off.
pub const TOR_OFF: &str = "Tor is switched off";

/// The `Mailbox` the host gives the bridge.
pub struct HostMailbox {
    clock: LocalClock,
    launcher: Launcher,
    config: Config,
    contacts_pending: bool,
    stage: Stage,
    report: SharedReport,
    /// Nostr route and bridge revision at launch.
    turn: u64,
    /// Failures in a row, see `Report::failures`.
    failures: u32,
    /// When the running helper became ready.
    ready_since: Option<Instant>,
}

impl HostMailbox {
    /// Start the transport for `spec` without waiting for it.
    pub fn start(launcher: &Launcher, spec: &TransportSpec, report: SharedReport) -> HostMailbox {
        let tor_bridges = crate::tor_bridges::text();
        let config = Config {
            identity_secret: *spec.identity_secret,
            identity_public: spec.identity_public,
            store_key: *spec.store_key,
            relay: launcher.relay.clone(),
            chat_relay: launcher.chat_relay.clone(),
            data_dir: launcher.data_dir.clone(),
            contacts: spec.contacts.clone(),
            delivery_window_secs: DELIVERY_WINDOW_SECS,
            publish_timeout_ms: PUBLISH_TIMEOUT_MS,
            poll_ms: POLL_MS,
            start_timeout_secs: crate::connection::bridge_start_seconds(&tor_bridges, START_TIMEOUT_SECS),
            tor_bridges,
            direct_chat: launcher.direct_chat,
            payments_without_tor: launcher.payments_without_tor,
            socks_proxy: launcher.socks_proxy.clone(),
        };
        update(&report, |r| *r = Report::default());
        let mut mailbox = HostMailbox {
            clock: launcher.clock.clone(),
            launcher: launcher.clone(),
            config,
            contacts_pending: false,
            stage: Stage::Down(launcher.clock.now()),
            report,
            turn: 0,
            failures: 0,
            ready_since: None,
        };
        if launcher.invalid_preferences {
            mailbox.stage = Stage::Off;
            update(&mailbox.report, |r| {
                r.phase = Phase::Down;
                r.error = Some("the saved messenger settings cannot be read".into());
            });
        } else if mailbox.network_blocked() {
            mailbox.rest();
        } else {
            mailbox.launch();
        }
        mailbox
    }

    /// Stop the helper while the selected route is unavailable.
    fn rest(&mut self) {
        self.stage = Stage::Off;
        // Resting is the owner's choice, not a failure of the helper.
        self.failures = 0;
        self.ready_since = None;
        let reason = if self.launcher.off.way() == Some(Way::Pending) {
            "a network connection has not been selected"
        } else {
            TOR_OFF
        };
        update(&self.report, |r| {
            r.phase = Phase::Down;
            r.error = Some(reason.to_string());
            r.problem = None;
            r.notice = None;
            r.failures = 0;
        });
    }

    /// Relay startup is independent of the onion listener.
    fn launch(&mut self) {
        self.config.tor_bridges = self.launcher.off.bridge_text();
        self.config.start_timeout_secs = crate::connection::bridge_start_seconds(&self.config.tor_bridges, START_TIMEOUT_SECS);
        (self.config.relay, self.config.chat_relay) = self.launcher.active_relays();
        if let Some(route) = self.launcher.off.route() {
            let direct = route.nostr_direct();
            self.config.direct_chat = direct;
            self.config.payments_without_tor = direct;
            if direct { self.config.tor_bridges.clear(); }
            self.config.socks_proxy.clear();
        }
        self.turn = crate::chain::nostr_turn(&self.launcher.off);
        let started = if self.without_tor() {
            PipeMailbox::spawn_begin_without_tor(&self.launcher.program, &self.config, CALL_TIMEOUT)
        } else {
            PipeMailbox::spawn_begin(&self.launcher.program, &self.config, CALL_TIMEOUT)
        };
        match started {
            Ok(starting) => {
                self.contacts_pending = false;
                self.stage = Stage::Starting(starting);
                update(&self.report, |r| {
                    r.phase = Phase::Starting;
                    r.error = None;
                    r.problem = None;
                    r.notice = None;
                    r.starts = r.starts.saturating_add(1);
                });
            }
            Err(why) => self.fail(why),
        }
    }

    /// The helper did not start, or stopped by itself.
    fn fail(&mut self, why: String) {
        if self.ready_since.is_some_and(|since| self.clock.since(since) >= crate::chain::STEADY) {
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        let failures = self.failures;
        self.down(why);
        update(&self.report, |r| r.failures = failures);
    }

    fn down(&mut self, why: String) {
        self.ready_since = None;
        self.stage = Stage::Down(self.clock.now());
        update(&self.report, |r| {
            r.phase = Phase::Down;
            r.error = Some(why.chars().take(200).collect());
            r.problem = None;
            r.notice = None;
        });
    }

    fn advance_launch(&mut self) {
        if self.launcher.invalid_preferences {
            return;
        }
        match (self.network_blocked(), matches!(self.stage, Stage::Off)) {
            (true, false) => self.rest(),
            (false, true) => self.launch(),
            (false, false) if (!self.without_tor() || self.launcher.off.way().is_some())
                && crate::chain::nostr_turn(&self.launcher.off) != self.turn => {
                // Drop the old helper before opening its files on the new route.
                self.stage = Stage::Down(self.clock.now());
                // A new route is a new start: earlier failures do not count against it.
                self.failures = 0;
                self.ready_since = None;
                update(&self.report, |r| r.failures = 0);
                self.launch();
            }
            _ => {}
        }
        match &mut self.stage {
            Stage::Off => {}
            Stage::Starting(starting) => match starting.poll() {
                None => {}
                Some(Ok(mut mailbox)) => {
                    mailbox.split_publications();
                    self.stage = Stage::Ready(mailbox);
                    self.ready_since = Some(self.clock.now());
                    if !self.contacts_pending {
                        update(&self.report, |r| r.phase = Phase::Ready);
                    }
                }
                Some(Err(why)) => self.fail(why),
            },
            Stage::Ready(mailbox) => {
                mailbox.poll_publication();
                if !mailbox.alive() {
                    self.fail("the transport stopped".to_string());
                }
            }
            Stage::Down(since) => {
                if self.clock.since(*since) >= crate::chain::pause(self.launcher.retry, self.failures, LONGEST_PAUSE) {
                    self.launch();
                }
            }
        }
    }

    /// Move the state on and return the transport if it can be asked.
    fn live(&mut self) -> Option<&mut PipeMailbox> {
        self.advance_launch();
        if let Stage::Ready(mailbox) = &mut self.stage {
            if !mailbox.poll_publication() {
                return None;
            }
            if self.contacts_pending {
                if let Err(why) = mailbox.set_contacts(&self.config.contacts) {
                    self.down(why);
                    return None;
                }
                self.contacts_pending = false;
                update(&self.report, |r| r.phase = Phase::Ready);
            }
        }
        match &mut self.stage {
            Stage::Ready(mailbox) => Some(mailbox),
            _ => None,
        }
    }

    fn require_live(&mut self) -> Result<&mut PipeMailbox, String> {
        self.live().ok_or_else(|| "the transport is not ready".into())
    }

    fn network_blocked(&self) -> bool {
        self.launcher.off.way().map_or_else(
            || !self.without_tor() && crate::chain::tor_is_off(&self.launcher.off),
            |way| way == Way::Pending,
        )
    }

    fn without_tor(&self) -> bool {
        self.launcher.off.route().map_or_else(
            || self.launcher.direct_chat || !self.launcher.socks_proxy.is_empty(),
            |route| route.nostr_direct(),
        )
    }

    fn chat_only(&self) -> bool {
        self.launcher.off.way().is_none() && self.without_tor() && !self.launcher.payments_without_tor
    }

    fn try_publish(&mut self, send: impl FnOnce(&mut PipeMailbox) -> Published) -> Published {
        let Some(mailbox) = self.live() else { return Published::Busy };
        let result = send(mailbox);
        let problem = mailbox.problem();
        let notice = if problem.is_none() { mailbox.notice() } else { None };
        self.tell(problem, notice);
        result
    }

    fn tell(&mut self, problem: Option<String>, notice: Option<String>) {
        update(&self.report, |r| {
            r.problem = problem;
            r.notice = notice;
        });
    }
}

impl Drop for HostMailbox {
    fn drop(&mut self) {
        update(&self.report, |r| *r = Report::default());
    }
}

impl Mailbox for HostMailbox {
    fn invitation_step(
        &mut self,
        listen: bool,
        outgoing: Option<fly_paycore_mailbox::Invitation>,
    ) -> Result<fly_paycore_mailbox::InvitationBatch, String> {
        self.require_live()?.invitation_step(listen, outgoing)
    }

    fn poll_startup(&mut self) {
        self.advance_launch();
    }

    fn ready_for_send(&mut self) -> bool {
        self.live().is_some()
    }

    fn publication_busy(&mut self) -> bool {
        let Stage::Ready(mailbox) = &mut self.stage else { return false };
        !mailbox.poll_publication() && mailbox.alive()
    }

    fn set_contacts(&mut self, contacts: &[[u8; 32]]) -> Result<(), String> {
        if self.config.contacts != contacts {
            // A pending exchange cannot be crossed by a new contacts frame.
            // When permission was revoked, close that helper before returning.
            if self.config.contacts.iter().any(|key| !contacts.contains(key)) {
                if let Stage::Ready(mailbox) = &mut self.stage {
                    if !mailbox.poll_publication() {
                        self.stage = Stage::Off;
                    }
                }
            }
            self.config.contacts = contacts.to_vec();
            self.contacts_pending = true;
            let _ = self.live();
        }
        Ok(())
    }

    fn note_reply_expiry_time(&mut self, time: u64) {
        if let Some(mailbox) = self.live() {
            mailbox.note_reply_expiry_time(time);
        }
    }

    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        if self.chat_only() && !text.starts_with(fly_paycore_wallet::MESSAGE_PREFIX) {
            return Err("payments without Tor are off in Nostr settings".into());
        }
        self.require_live()?.seal(to, text)
    }
    fn publish(&mut self, envelope: &Envelope) -> Published {
        if self.chat_only() {
            return Published::Busy;
        }
        self.try_publish(|mailbox| mailbox.publish(envelope))
    }
    fn publishing_payment(&self) -> Option<[u8; 32]> {
        match &self.stage {
            Stage::Ready(mailbox) => mailbox.publishing_payment(),
            _ => None,
        }
    }
    fn stop_payment(&mut self, event: &[u8; 32]) -> Option<Published> {
        let Stage::Ready(mailbox) = &mut self.stage else { return None };
        let reported = mailbox.stop_payment(event);
        if !mailbox.alive() {
            self.stage = Stage::Off;
        }
        reported
    }
    fn stop_reply(&mut self, incoming: &[u8; 32]) {
        let Stage::Ready(mailbox) = &mut self.stage else { return };
        mailbox.stop_reply(incoming);
        if !mailbox.alive() {
            self.stage = Stage::Off;
        }
    }
    fn publish_chat(&mut self, envelope: &Envelope) -> Published {
        self.try_publish(|mailbox| mailbox.publish_chat(envelope))
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        let chat_only = self.chat_only();
        let mailbox = self.live()?;
        let incoming = mailbox.next_incoming();
        if let Some(msg) = incoming.as_ref() {
            if chat_only && !msg.text.starts_with(fly_paycore_wallet::MESSAGE_PREFIX) {
                mailbox.done(&msg.id);
                return None;
            }
        }
        if incoming.is_none() {
            let problem = mailbox.problem();
            let notice = if problem.is_none() { mailbox.notice() } else { None };
            self.tell(problem, notice);
        }
        incoming
    }
    fn owns_incoming(&mut self, incoming: &[u8; 32]) -> Result<bool, String> {
        if let Stage::Ready(mailbox) = &self.stage {
            if mailbox.stored_during_publication(incoming).is_some() { return Ok(true); }
        }
        self.require_live()?.owns_incoming(incoming)
    }
    fn incoming_info(&mut self, incoming: &[u8; 32]) -> Result<(bool, Option<u64>), String> {
        if let Stage::Ready(mailbox) = &self.stage {
            if let Some(info) = mailbox.stored_during_publication(incoming) { return Ok(info); }
        }
        self.require_live()?.incoming_info(incoming)
    }
    fn decline_incoming(&mut self, incoming: &[u8; 32]) -> Result<(), String> {
        self.require_live()?.decline_incoming(incoming)
    }

    fn resend_reply(&mut self, incoming: &[u8; 32]) -> Option<Published> {
        if self.chat_only() { return Some(Published::Busy); }
        // None means the helper confirmed that no stored reply exists.
        match self.live() {
            Some(mailbox) => mailbox.resend_reply(incoming),
            None => Some(Published::Busy),
        }
    }
    fn reply(&mut self, incoming: &[u8; 32], text: &str) -> Published {
        if self.chat_only() { return Published::Busy; }
        self.try_publish(|mailbox| mailbox.reply(incoming, text))
    }
    fn done(&mut self, incoming: &[u8; 32]) {
        if let Some(mailbox) = self.live() {
            mailbox.done(incoming);
        }
    }
    fn finish_incoming(&mut self, incoming: &[u8; 32]) -> Result<(), String> {
        self.require_live()?.finish_incoming(incoming)
    }
    fn problem(&mut self) -> Option<String> {
        self.live()?.problem()
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};
    use zeroize::Zeroizing;

    /// The program that carries messages, started again by the same rule.
    #[test]
    fn a_fallen_transport_is_replaced_after_its_pause_and_not_before() -> TestResult {
        let hands = fly_paycore_clock::FakeClock::new();
        let launcher = Launcher {
            clock: hands.clock(),
            program: std::env::temp_dir().join("no-such-transport-program"),
            direct_chat: false,
            payments_without_tor: false,
            socks_proxy: String::new(),
            invalid_preferences: false,
            relay: "wss://relay.example".into(),
            chat_relay: String::new(),
            data_dir: String::new(),
            retry: Duration::from_secs(30),
            off: crate::chain::TorSwitch::default(),
        };
        let spec = TransportSpec {
            identity_secret: Zeroizing::new([1; 32]),
            identity_public: [2; 32],
            store_key: Zeroizing::new([3; 32]),
            contacts: vec![[4; 32]],
        };
        let mut mailbox = HostMailbox::start(&launcher, &spec, SharedReport::default());
        for (failures, pause) in (1..).zip([30, 60, 120, 120]) {
            hands.advance(Duration::from_secs(pause - 1));
            assert!(mailbox.live().is_none());
            assert_eq!(mailbox.failures, failures, "before the {pause} seconds were over");
            hands.advance(Duration::from_secs(1));
            assert!(mailbox.live().is_none());
            assert_eq!(mailbox.failures, failures + 1, "after {pause} seconds");
        }
        Ok(())
    }

    /// With no transport to ask, every answer is the cautious one. Above
    /// all "there is no stored reply" is never said: the core would build
    /// a second reply to a payment it may have answered already.
    #[test]
    fn a_transport_that_is_not_there_is_never_spoken_for() -> TestResult {
        let report = SharedReport::default();
        let launcher = Launcher {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-transport-program"),
            direct_chat: false,
            payments_without_tor: false,
            socks_proxy: String::new(),
            invalid_preferences: false,
            relay: "wss://relay.example".into(),
            chat_relay: String::new(),
            data_dir: String::new(),
            retry: Duration::from_secs(3600),
            off: crate::chain::TorSwitch::default(),
        };
        launcher.off.set_tor_up(true);
        let spec = TransportSpec {
            identity_secret: Zeroizing::new([1; 32]),
            identity_public: [2; 32],
            store_key: Zeroizing::new([3; 32]),
            contacts: vec![[4; 32]],
        };
        let mut mailbox = HostMailbox::start(&launcher, &spec, report.clone());
        let seen = |r: &SharedReport| r.lock().map(|report| report.clone()).checked();
        assert_eq!((seen(&report)?.phase, seen(&report)?.starts), (Phase::Down, 0));
        assert_eq!(seen(&report)?.error.as_deref(), Some("the transport process could not be started"));
        assert_eq!(seen(&report)?.failures, 1, "a program that is not there is a failure");
        let half = Duration::from_secs(30);
        assert_eq!(
            [1, 2, 3, 4, 40].map(|n| crate::chain::pause(half, n, LONGEST_PAUSE).as_secs()), [30, 60, 120, 120, 120],
            "the pause doubles with every failure in a row up to two minutes",
        );
        let envelope = Envelope {
            event_id: [5; 32],
            bytes: vec![6; 10],
            expires_at: u64::MAX,
        };
        assert!(mailbox.invitation_step(true, None).is_err());
        assert_eq!(mailbox.seal(&[4; 32], "text").err().as_deref(), Some("the transport is not ready"));
        assert_eq!(mailbox.publish(&envelope), Published::Busy);
        assert!(mailbox.next_incoming().is_none());
        assert_eq!(mailbox.resend_reply(&[7; 32]), Some(Published::Busy));
        assert_eq!(mailbox.reply(&[7; 32], "text"), Published::Busy);
        assert!(mailbox.finish_incoming(&[7; 32]).is_err());
        mailbox.done(&[7; 32]);
        // not started again before its pause is over
        assert_eq!(seen(&report)?.starts, 0);
        drop(mailbox);
        assert_eq!(seen(&report)?.phase, Phase::None);
        assert!(seen(&report)?.error.is_none());
        Ok(())
    }

    /// With no connection chosen the transport is not started and that is
    /// said; with a Tor route chosen, it is started at once; without a
    /// connection again, it is let go at once.
    #[test]
    fn the_transport_follows_the_connection() -> TestResult {
        const NO_ROUTE: &str = "a network connection has not been selected";
        const BRIDGE: &str = "obfs4 192.0.2.1:443 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA cert=abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefgh iat-mode=0";
        use crate::connection::Route;
        let report = SharedReport::default();
        let off = crate::chain::TorSet::managed(Route::pending(0), fly_paycore_clock::LocalClock::system());
        let launcher = Launcher {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-transport-program"),
            direct_chat: false,
            payments_without_tor: false,
            socks_proxy: String::new(),
            invalid_preferences: false,
            relay: "wss://relay.example".into(),
            chat_relay: String::new(),
            data_dir: String::new(),
            retry: Duration::from_secs(3600),
            off: off.clone(),
        };
        let spec = TransportSpec {
            identity_secret: Zeroizing::new([1; 32]),
            identity_public: [2; 32],
            store_key: Zeroizing::new([3; 32]),
            contacts: vec![[4; 32]],
        };
        let mut mailbox = HostMailbox::start(&launcher, &spec, report.clone());
        let error = |r: &SharedReport| r.lock().map(|report| report.error.clone()).checked();
        assert_eq!(error(&report)?.as_deref(), Some(NO_ROUTE), "not even tried");
        assert!(mailbox.invitation_step(true, Some(([4; 32], "gs-invite-v1:{}".into()))).is_err());
        assert!(mailbox.next_incoming().is_none());
        assert_eq!(error(&report)?.as_deref(), Some(NO_ROUTE), "nor retried");
        off.replace_route(Route::tor(Way::Tor, String::new(), 1, None).checked()?);
        // A pending onion bootstrap must not delay the Nostr launch.
        assert!(!off.tor_up());
        assert!(mailbox.next_incoming().is_none());
        assert!(matches!(mailbox.stage, Stage::Down(_)), "tried its own helper immediately");
        assert!(!mailbox.without_tor());
        off.set_tor_up(true);
        assert!(mailbox.next_incoming().is_none());
        assert_eq!(error(&report)?.as_deref(), Some("the transport process could not be started"), "tried at once");
        // K201: changed bridges start it anew at once, without the pause
        // between tries; unchanged, the pause is kept
        let turn = mailbox.turn;
        assert!(mailbox.next_incoming().is_none());
        assert!(matches!(mailbox.stage, Stage::Down(_)), "waits for the next try");
        off.replace_route(Route::tor(Way::Obfs4, BRIDGE.into(), 2, None).checked()?);
        assert!(!off.tor_up(), "new bridges: Tor has to come up again");
        off.set_tor_up(true);
        update(&report, |r| r.error = None);
        assert!(mailbox.next_incoming().is_none());
        assert!(mailbox.turn > turn);
        assert_eq!(error(&report)?.as_deref(), Some("the transport process could not be started"), "tried again at once");
        let turn = mailbox.turn;
        off.replace_route(Route::pending_answered(3));
        assert!(mailbox.next_incoming().is_none());
        assert_eq!((mailbox.turn, error(&report)?.as_deref()), (turn, Some(NO_ROUTE)));

        // Both Nostr channels follow their own grant, even while onion is starting.
        let mut tor = crate::connection::Route::tor(Way::Tor, String::new(), 3, None).checked()?;
        tor.sync_over_tor = true;
        off.replace_route(tor.clone());
        mailbox.advance_launch();
        assert!(!off.tor_up());
        assert!(matches!(mailbox.stage, Stage::Down(_)));
        assert_eq!(mailbox.turn, crate::chain::nostr_turn(&off));
        tor.nostr_direct_at = Some(1);
        off.replace_route(tor.clone());
        mailbox.advance_launch();
        assert!(mailbox.without_tor() && mailbox.config.direct_chat && mailbox.config.payments_without_tor);
        assert!(mailbox.config.tor_bridges.is_empty());
        assert!(tor.chain_sync_over_tor() && off.onion_allowed());
        tor.nostr_direct_at = None;
        off.replace_route(tor);
        mailbox.advance_launch();
        assert!(!off.tor_up());
        assert!(matches!(mailbox.stage, Stage::Down(_)));
        assert_eq!(mailbox.turn, crate::chain::nostr_turn(&off));
        assert!(!mailbox.without_tor() && !mailbox.config.direct_chat && !mailbox.config.payments_without_tor);
        off.replace_route(crate::connection::Route::pending_answered(4));
        mailbox.advance_launch();
        assert!(matches!(mailbox.stage, Stage::Off));
        Ok(())
    }
    /// A saved route that leaves Nostr as it was starts no new
    /// helper - not for the board, the exchange, the chain, the address's
    /// Tor or the same setting again. Nostr's own route starts one at once,
    /// on the new route: from Tor to direct and back to Tor.
    #[test]
    fn the_transport_is_started_anew_only_for_its_own_route() -> TestResult {
        use fly_paycore_bridge::ports::Kept;
        let all = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
            nostr: true, onion: true, board: true, exchange: true };
        let tor = crate::connection::Route::tor(Way::Tor, String::new(), 1, None).checked()?;
        let off = crate::chain::TorSet::managed(tor.clone(), fly_paycore_clock::LocalClock::system());
        let report = SharedReport::default();
        let launcher = Launcher {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-transport-program"),
            relay: "wss://relay.example".to_string(),
            chat_relay: "wss://relay.example".to_string(),
            direct_chat: false,
            payments_without_tor: false,
            socks_proxy: String::new(),
            invalid_preferences: false,
            data_dir: String::new(),
            retry: Duration::from_secs(3600),
            off: off.clone(),
        };
        let spec = TransportSpec {
            identity_secret: Zeroizing::new([1; 32]),
            identity_public: [2; 32],
            store_key: Zeroizing::new([3; 32]),
            contacts: vec![[4; 32]],
        };
        const NOT_STARTED: &str = "the transport process could not be started";
        let mut mailbox = HostMailbox::start(&launcher, &spec, report.clone());
        let error = |r: &SharedReport| r.lock().map(|report| report.error.clone()).checked();
        assert_eq!(error(&report)?.as_deref(), Some(NOT_STARTED), "tried at the start");
        // whether the next step tries a new process
        let tried = |mailbox: &mut HostMailbox| -> TestResult<bool> {
            update(&report, |r| r.error = None);
            mailbox.advance_launch();
            Ok(error(&report)?.as_deref() == Some(NOT_STARTED))
        };
        assert!(!tried(&mut mailbox)?, "the pause between tries is kept");
        let board = tor.clone().with_module_route(2, true, true);
        for (route, kept) in [
            (board.clone(), Kept { board: false, ..all }),
            (board.clone().with_module_route(3, true, true), all),
            (board.clone().with_module_route(4, false, true), Kept { exchange: false, ..all }),
            (board.with_sync_over_tor(5, true), Kept { chain: false, ..all }),
            (tor.clone(), Kept { onion: false, glaux: false, board: false, exchange: false, chain: false, ..all }),
        ] {
            off.install_route(route, kept);
            assert!(!tried(&mut mailbox)?, "started anew for {kept:?}");
        }
        // Tor -> direct: a new helper at once, and it is told to go directly
        let mut direct = tor.clone();
        direct.nostr_direct_at = Some(1);
        direct.revision = 6;
        off.install_route(direct.clone(), Kept { nostr: false, ..all });
        assert!(tried(&mut mailbox)?, "the Nostr route changed: at once");
        assert!(mailbox.without_tor() && mailbox.config.direct_chat && mailbox.config.payments_without_tor);
        assert!(!tried(&mut mailbox)?, "and once");
        // the same exception again
        direct.revision = 7;
        off.install_route(direct, all);
        assert!(!tried(&mut mailbox)?);
        // direct -> Tor: the helper that ran directly must not go on
        off.install_route(tor, Kept { nostr: false, ..all });
        assert!(tried(&mut mailbox)?, "back through Tor: at once");
        assert!(!mailbox.without_tor() && !mailbox.config.direct_chat && !mailbox.config.payments_without_tor);
        Ok(())
    }
}
