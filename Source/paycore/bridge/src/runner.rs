//! The one worker of an unlocked profile.
//!
//! While a profile is unlocked exactly one thread owns its [`Bridge`]: every
//! request from the interface and every round of delivery runs on it, one at
//! a time. Locking or switching the profile is [`Runner::stop`]: it returns
//! only after that thread has finished and dropped the bridge with
//! everything in it, so nothing of the profile is published, received or
//! signed afterwards.
use crate::{ports, Bridge};
use fly_paycore_store::{Dir, Guard};
use grin_keychain::Keychain;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Shortest pause between two rounds of delivery.
pub const MIN_TICK: Duration = Duration::from_millis(200);
// Only poll the two payment sockets while a connect is outstanding. Ordinary
// UI requests and the full chain/relay pump keep their own schedule.
const DIAL_POLL: Duration = Duration::from_millis(20);
// A fresh chat or payment can coincide with the previous relay ACK. Never
// let that occupy the profile worker, or keep user input beyond the UI timeout.
const SEAL_WAIT: Duration = Duration::from_secs(4);
/// Requests waiting for the worker; more are refused instead of queued.
pub const MAX_WAITING: usize = 64;

/// Why a request got no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerError {
    /// The worker is not running: the profile is locked.
    Stopped,
    /// The queue is full or a previous relay publication still owns the link.
    Busy,
}

enum Job {
    Call(Zeroizing<String>, mpsc::Sender<CallReply>),
    Nostr(Option<NostrFactory>, Option<NostrFactory>, Box<dyn FnOnce() -> bool + Send>, mpsc::Sender<bool>),
    Network(ports::Kept, Box<dyn FnOnce() -> std::io::Result<()> + Send>, mpsc::Sender<std::io::Result<()>>),
    Stop,
}

enum CallReply {
    Complete(String),
    /// The dispatcher has not been called. No operation or envelope exists.
    AwaitPublication(Zeroizing<String>),
}

fn handle_call<D: Dir, G: Guard, K: Keychain>(
    bridge: &mut Bridge<D, G, K>,
    services: &mut impl ProfileServices<Bridge<D, G, K>>,
    request: Zeroizing<String>,
) -> CallReply {
    if request.len() <= crate::MAX_REQUEST_LEN
        && bridge.mailboxes.nostr.as_mut().is_some_and(|m| m.publication_busy())
        && serde_json::from_str::<Value>(&request).ok().is_some_and(|v| {
            let field = match v.get("method").and_then(Value::as_str) {
                Some("paycore.messages.send") => "key",
                Some("paycore.send.prepare") => "deliver_to",
                _ => return false,
            };
            v.get("params").and_then(Value::as_object)
                .and_then(|p| crate::Params(p).bytes::<32>(field).ok())
                .is_some_and(|key| !bridge.mailboxes.glaux_keys.contains(&key))
        })
    {
        return CallReply::AwaitPublication(request);
    }
    CallReply::Complete(services.call(bridge, &request).unwrap_or_else(|| bridge.call(&request)))
}

/// A Nostr factory that can be moved to the wallet worker. The mailbox it
/// creates stays on that worker.
pub type NostrFactory =
    Box<dyn FnMut(&ports::TransportSpec) -> Result<Box<dyn ports::Mailbox>, String> + Send>;

/// Handle of the running worker. Dropping it stops the worker.
pub struct Runner {
    jobs: mpsc::SyncSender<Job>,
    stopping: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// Optional profile services on the same lane as their wallet. Services own
/// their helpers, start operations without waiting for network responses, and
/// release both network state and keys when the lane is closed.
pub trait ProfileServices<B>: Send + 'static {
    /// Handle the service's own RPC namespace.
    fn call(&mut self, bridge: &mut B, request: &str) -> Option<String>;

    /// Advance at most one short step per service and report notifications.
    fn poll(&mut self, bridge: &mut B) -> Vec<String>;

    /// 0.5.0: see a notification of the wallet's own round before the
    /// interface does. A service only takes notes here: it starts nothing.
    fn observe(&mut self, _bridge: &mut B, _note: &str) {}

    /// Stop helpers before the owner changes the effective network route.
    fn pause_network(&mut self);

    /// 0.5.4A: stop only the helpers whose route the change touches. A
    /// service that cannot tell them apart stops all of them.
    fn pause_network_except(&mut self, _kept: &ports::Kept) {
        self.pause_network();
    }
}

impl<B> ProfileServices<B> for () {
    fn call(&mut self, _bridge: &mut B, _request: &str) -> Option<String> { None }
    fn poll(&mut self, _bridge: &mut B) -> Vec<String> { Vec::new() }
    fn pause_network(&mut self) {}
}

/// One round: follow the chain, publish what waits, take what arrived,
/// close the receive drafts whose time has run out. Returns the
/// notifications worth showing, as JSON-RPC notification texts, and whether
/// the embedding should promptly call again for chain or Glaux payment work.
pub fn round<D: Dir, G: Guard, K: Keychain>(bridge: &mut Bridge<D, G, K>) -> (Vec<String>, bool) {
    let (events, more) = profile_round(bridge, &mut |_, _| true);
    (events, more || bridge.awaiting_glaux_dial())
}

fn event_notification(source: &str, item: &Value) -> String {
    json!({"jsonrpc": "2.0", "method": "paycore.event", "params": {"source": source, "event": item}}).to_string()
}

/// `between` runs before each step after the first: the worker answers the
/// interface's requests there, so that one waits for a step and not for a
/// whole round, and it returns `false` when the profile is being locked:
/// the rest of the round is then not started (0.4.9A). It is given the
/// notifications of the steps so far, to send them before any answer: what
/// a request then reads was already announced.
fn profile_round<D: Dir, G: Guard, K: Keychain>(
    bridge: &mut Bridge<D, G, K>,
    between: &mut dyn FnMut(&mut Bridge<D, G, K>, &mut Vec<String>) -> bool,
) -> (Vec<String>, bool) {
    if let Some(mailbox) = &mut bridge.mailboxes.nostr {
        mailbox.poll_startup();
    }
    let mut out = Vec::new();
    let mut more = false;
    for (method, list) in [
        // the chain first: what is published and answered below is judged
        // against the newest verified state
        ("paycore.chain.sync", "chain"),
        // then the wallet's own transactions that are not in the chain yet
        ("paycore.send.pump", "broadcast"),
        ("paycore.delivery.receive", "events"),
        // payments to and from the address through Tor
        ("paycore.onion.pump", "onion"),
        // receive drafts nobody completed in seven days of confirmed time
        // are closed (7.2): nobody else would ask for it
        ("paycore.receive.expire", ""),
        // Launch background dials after potentially slow receive/onion calls.
        ("paycore.delivery.pump", "published"),
    ] {
        if list != "chain" && !between(bridge, &mut out) {
            return (out, more);
        }
        let request = json!({"jsonrpc": "2.0", "id": 0, "method": method}).to_string();
        let Ok(reply) = serde_json::from_str::<Value>(&bridge.call(&request)) else {
            continue;
        };
        if method == "paycore.delivery.receive" && bridge.auto_receive_failure_notice {
            bridge.auto_receive_failure_notice = false;
            if let Some((_, error)) = &bridge.auto_receive_failure {
                out.push(event_notification("events", &json!({
                    "kind": "auto_receive_setup_error",
                    "error_kind": error.kind,
                    "reason": error.reason,
                })));
            }
        }
        if list == "chain" {
            more = reply.get("result").and_then(|r| r.get("more")).and_then(Value::as_bool) == Some(true);
        }
        let Some(items) = reply
            .get("result")
            .and_then(|r| r.get(list))
            .and_then(Value::as_array)
        else {
            // no mailbox, or the storage refused: nothing to report here;
            // the next request of the interface will see the same error
            continue;
        };
        for item in items {
            out.push(event_notification(list, item));
        }
    }
    for event in bridge.advance_glaux_dials() {
        out.push(event_notification("published", &event));
    }
    (out, more)
}

impl Runner {
    /// Start the worker. `open` runs on the worker thread and builds the
    /// bridge there: the keychain, the journal keys and the transport never
    /// exist on any other thread. `on_event` receives delivery notifications
    /// (`paycore.event`) and also runs on the worker thread; it must not
    /// block. Fails with the text `open` returned.
    pub fn start<D, G, K, F>(
        open: F,
        tick: Duration,
        on_event: Box<dyn FnMut(&str) + Send>,
    ) -> Result<Runner, String>
    where
        D: Dir + 'static,
        G: Guard + 'static,
        K: Keychain + 'static,
        F: FnOnce() -> Result<Bridge<D, G, K>, String> + Send + 'static,
    {
        Self::start_with_services(move || open().map(|bridge| (bridge, ())), tick, on_event)
    }

    /// Start the wallet together with other services scoped to its open
    /// profile. They are polled before the chain round so a long sync cannot
    /// prevent starting them.
    pub fn start_with_services<D, G, K, F, S>(
        open: F,
        tick: Duration,
        mut on_event: Box<dyn FnMut(&str) + Send>,
    ) -> Result<Runner, String>
    where
        D: Dir + 'static,
        G: Guard + 'static,
        K: Keychain + 'static,
        F: FnOnce() -> Result<(Bridge<D, G, K>, S), String> + Send + 'static,
        S: ProfileServices<Bridge<D, G, K>>,
    {
        let tick = tick.max(MIN_TICK);
        let (jobs, inbox) = mpsc::sync_channel::<Job>(MAX_WAITING);
        let (ready, started) = mpsc::channel::<Result<(), String>>();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_seen = stopping.clone();
        let thread = thread::Builder::new()
            .name("paycore-profile".into())
            .spawn(move || {
                let (mut bridge, mut services) = match open() {
                    Ok(opened) => {
                        let _ = ready.send(Ok(()));
                        opened
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let mut next_round = Instant::now();
                // jobs other than requests that came in during a round
                let mut deferred: VecDeque<Job> = VecDeque::new();
                loop {
                    let job = match deferred.pop_front() {
                        Some(job) => Ok(job),
                        None => {
                            let wait = next_round.saturating_duration_since(Instant::now());
                            let wait = if bridge.awaiting_glaux_dial() { wait.min(DIAL_POLL) } else { wait };
                            inbox.recv_timeout(wait)
                        }
                    };
                    // once the profile is being locked nothing more is
                    // started: a waiting request loses its answer channel
                    // and its caller is told the worker has stopped
                    if stop_seen.load(Ordering::SeqCst) {
                        break;
                    }
                    match job {
                        Ok(Job::Call(request, answer)) => {
                            let _ = answer.send(handle_call(&mut bridge, &mut services, request));
                        }
                        Ok(Job::Nostr(factory, signal, still_allowed, answer)) => {
                            let factory = factory.map(|factory| -> ports::MailboxFactory { factory });
                            let signal = signal.map(|factory| -> ports::MailboxFactory { factory });
                            let applied = bridge.replace_nostr(factory, signal, still_allowed);
                            let _ = answer.send(applied);
                            next_round = Instant::now();
                        }
                        Ok(Job::Network(kept, install, answer)) => {
                            services.pause_network_except(&kept);
                            let installed = bridge.reconfigure_network(kept, install);
                            if installed.is_err() {
                                // no route was selected: nothing is kept
                                services.pause_network();
                            }
                            let _ = answer.send(installed);
                            next_round = Instant::now();
                        }
                        Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    for event in bridge.advance_glaux_dials() {
                        on_event(&event_notification("published", &event));
                    }
                    if Instant::now() >= next_round {
                        for event in services.poll(&mut bridge) {
                            on_event(&event);
                        }
                        let mut stop_job = false;
                        let (notes, more) = profile_round(&mut bridge, &mut |bridge, notes| {
                            for note in notes.drain(..) {
                                services.observe(bridge, &note);
                                on_event(&note);
                            }
                            if stop_seen.load(Ordering::SeqCst) {
                                return false;
                            }
                            while let Ok(job) = inbox.try_recv() {
                                match job {
                                    Job::Call(request, answer) => {
                                        let _ = answer.send(handle_call(bridge, &mut services, request));
                                    }
                                    Job::Stop => {
                                        stop_job = true;
                                        return false;
                                    }
                                    other => deferred.push_back(other),
                                }
                                if stop_seen.load(Ordering::SeqCst) {
                                    return false;
                                }
                            }
                            true
                        });
                        for note in notes {
                            services.observe(&mut bridge, &note);
                            on_event(&note);
                        }
                        if stop_job || stop_seen.load(Ordering::SeqCst) {
                            break;
                        }
                        // A wallet that has blocks or old outputs still to
                        // take does not sit out the pause between rounds;
                        // requests of the interface get their turn in
                        // between all the same.
                        let pause = if more { MIN_TICK.min(tick) } else { tick };
                        next_round = Instant::now().checked_add(pause).unwrap_or(next_round);
                    }
                }
                // the bridge, the core, its keys and the transport end here
                drop(services);
                drop(bridge);
            })
            .map_err(|_| "the worker thread could not be started".to_string())?;
        match started.recv() {
            Ok(Ok(())) => Ok(Runner {
                jobs,
                stopping,
                thread: Mutex::new(Some(thread)),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err("the profile could not be opened".to_string())
            }
        }
    }

    /// Handle one JSON-RPC request on the worker, after whatever it is
    /// doing now. May be called from any thread.
    pub fn call(&self, request: &str) -> Result<String, RunnerError> {
        let started = Instant::now();
        let mut pending = Zeroizing::new(request.to_string());
        loop {
            let (answer, reply) = mpsc::channel();
            self.submit(Job::Call(pending, answer))?;
            match reply.recv().map_err(|_| RunnerError::Stopped)? {
                CallReply::Complete(response) => return Ok(response),
                CallReply::AwaitPublication(original) => pending = original,
            }
            thread::sleep(Duration::from_millis(40));
            if started.elapsed() >= SEAL_WAIT { return Err(RunnerError::Busy); }
        }
    }

    /// Stop the old Nostr mailbox before attaching the new configuration.
    /// Check that the route is still allowed after stopping the old helper.
    /// Returns `false` when the check leaves the mailbox stopped.
    pub fn replace_nostr(
        &self,
        factory: Option<NostrFactory>,
        signal: Option<NostrFactory>,
        still_allowed: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<bool, RunnerError> {
        let (answer, reply) = mpsc::channel();
        self.submit(Job::Nostr(factory, signal, Box::new(still_allowed), answer))?;
        reply.recv().map_err(|_| RunnerError::Stopped)
    }

    /// Finish the current request and close all network ports before installing
    /// a new route. The journal, signing contexts and durable outboxes stay open.
    pub fn reconfigure_network(
        &self,
        install: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) -> Result<std::io::Result<()>, RunnerError> {
        self.apply_network(ports::Kept::default(), install)
    }

    /// Only for an unchanged chain configuration. A failed install must
    /// revoke the route and will also close the retained feed.
    pub fn reconfigure_services(
        &self,
        install: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) -> Result<std::io::Result<()>, RunnerError> {
        self.apply_network(ports::Kept { chain: true, ..ports::Kept::default() }, install)
    }

    /// Only retain an existing listener when its effective policy is unchanged.
    pub fn reconfigure_with_same_glaux_policy(
        &self, keep_chain: bool,
        install: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) -> Result<std::io::Result<()>, RunnerError> {
        self.apply_network(ports::Kept { chain: keep_chain, glaux: true, ..ports::Kept::default() }, install)
    }

    /// 0.5.4A: close and start again only what is not named in `kept`.
    /// The host names a helper only when nothing it was started with has
    /// changed. A failed install revokes the route and stops the kept ones too.
    pub fn reconfigure_changed(
        &self, kept: ports::Kept,
        install: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) -> Result<std::io::Result<()>, RunnerError> {
        self.apply_network(kept, install)
    }

    fn apply_network(
        &self,
        kept: ports::Kept,
        install: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) -> Result<std::io::Result<()>, RunnerError> {
        let (answer, reply) = mpsc::channel();
        self.submit(Job::Network(kept, Box::new(install), answer))?;
        reply.recv().map_err(|_| RunnerError::Stopped)
    }

    fn submit(&self, job: Job) -> Result<(), RunnerError> {
        if self.stopping.load(Ordering::SeqCst) {
            return Err(RunnerError::Stopped);
        }
        match self.jobs.try_send(job) {
            Ok(()) => Ok(()),
            Err(mpsc::TrySendError::Full(_)) => Err(RunnerError::Busy),
            Err(mpsc::TrySendError::Disconnected(_)) => Err(RunnerError::Stopped),
        }
    }

    /// Lock the profile: let the request in progress finish, then end the
    /// worker. Returns when the worker thread is gone. Requests that were
    /// still waiting are not started and get [`RunnerError::Stopped`].
    pub fn stop(self) {
        self.lock_now();
    }

    /// The same as [`Runner::stop`] through a shared handle: other threads
    /// may still hold it and get [`RunnerError::Stopped`] from now on.
    pub fn lock_now(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        // wake the worker if it is waiting; with a full queue it wakes on
        // the next job and sees the flag
        let _ = self.jobs.try_send(Job::Stop);
        // the handle stays locked while the worker is joined, so every
        // caller of this function returns only once the worker is gone
        let mut slot = match self.thread.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(thread) = slot.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.lock_now();
    }
}
