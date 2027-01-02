//! The one worker of an unlocked profile.
//!
//! While a profile is unlocked exactly one thread owns its [`Bridge`]: every
//! request from the interface and every round of delivery runs on it, one at
//! a time. Locking or switching the profile is [`Runner::stop`]: it returns
//! only after that thread has finished and dropped the bridge with
//! everything in it, so nothing of the profile is published, received or
//! signed afterwards.
use crate::{ports, Bridge};
use fly_paycore_clock::LocalClock;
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
// Only the chain may run between delivery rounds. Allow the just-launched
// helper time to answer, then fall back to the ordinary idle cadence.
const OPEN_CHAIN_WINDOW: Duration = Duration::from_secs(30);
const OPEN_CHAIN_RETRY: Duration = Duration::from_millis(250);
const CHAIN_CONTINUE: Duration = Duration::from_millis(20);
// Only poll the two payment sockets while a connect is outstanding. Ordinary
// UI requests and the full chain/relay pump keep their own schedule.
const DIAL_POLL: Duration = Duration::from_millis(20);
// Queueing behind a slow helper and retrying a previous relay ACK share
// one budget. Never time out a payment that has entered the dispatcher.
const QUEUE_WAIT: Duration = Duration::from_secs(4);
/// Requests waiting for the worker; more are refused instead of queued.
pub const MAX_WAITING: usize = 64;

/// Why a request got no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerError {
    /// The worker is not running: the profile is locked.
    Stopped,
    /// The queue is full or the request could not start in time.
    Busy,
}

/// How much of the stack is wiped after the key to the coins was put away:
/// several times what the deepest use of it reaches.
const KEY_STACK: usize = 384 * 1024;

pub use fly_paycore_wallet::wipe_stack;

enum Job {
    Call(QueuedCall),
    Nostr(Option<NostrFactory>, Option<NostrFactory>, Box<dyn FnOnce() -> bool + Send>, mpsc::Sender<bool>),
    Network(ports::Kept, Box<dyn FnOnce() -> std::io::Result<()> + Send>, mpsc::Sender<std::io::Result<()>>),
    Stop,
}

enum CallReply {
    Complete(String),
    Expired,
    /// The dispatcher has not been called. No operation or envelope exists.
    AwaitPublication(Zeroizing<String>),
}

// Taking the request is the single decision between cancellation and dispatch.
// The lock protects only the move, never a helper call. Cancelling also wipes
// the request even if the worker cannot drain its queue yet.
struct QueuedCall {
    request: Arc<Mutex<Option<Zeroizing<String>>>>,
    started: Instant,
    clock: LocalClock,
    answer: mpsc::Sender<CallReply>,
}

impl QueuedCall {
    fn run(self, dispatch: impl FnOnce(Zeroizing<String>) -> CallReply) {
        let request = self.request.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(request) = request else { return };
        let reply = if self.clock.since(self.started) >= QUEUE_WAIT {
            CallReply::Expired
        } else {
            dispatch(request)
        };
        let _ = self.answer.send(reply);
    }
}

fn handle_call<D: Dir, G: Guard, K: Keychain>(
    bridge: &mut Bridge<D, G, K>,
    services: &mut impl ProfileServices<Bridge<D, G, K>>,
    request: Zeroizing<String>,
) -> CallReply {
    if request.len() <= crate::MAX_REQUEST_LEN
        && bridge.mailboxes.nostr.as_mut().is_some_and(|m| m.publication_busy())
        && serde_json::from_str::<Value>(&request).ok().is_some_and(|v| {
            let key = |field: &str| v.get("params").and_then(Value::as_object)
                .and_then(|p| crate::Params(p).bytes::<32>(field).ok());
            let to = match v.get("method").and_then(Value::as_str) {
                Some("paycore.messages.send") => key("key"),
                Some("paycore.send.prepare") => key("deliver_to"),
                // the answer to a payment goes back the way it came
                Some("paycore.delivery.reply" | "paycore.delivery.ack") => return key("id").is_some_and(|id|
                    !bridge.mailboxes.glaux.as_mut().is_some_and(|m| m.owns_incoming(&id).unwrap_or(false))),
                _ => None,
            };
            to.is_some_and(|key| !bridge.mailboxes.glaux_keys.contains(&key))
        })
    {
        return CallReply::AwaitPublication(request);
    }
    let was_locked = bridge.core().money_locked();
    let answer = services.call(bridge, &request).unwrap_or_else(|| bridge.call(&request));
    if !was_locked && bridge.core().money_locked() {
        wipe_stack(KEY_STACK);
    }
    CallReply::Complete(answer)
}

/// A Nostr factory that can be moved to the wallet worker. The mailbox it
/// creates stays on that worker.
pub type NostrFactory =
    Box<dyn FnMut(&ports::TransportSpec) -> Result<Box<dyn ports::Mailbox>, String> + Send>;

/// Handle of the running worker. Dropping it stops the worker.
pub struct Runner {
    // the same clocks the bridge was given
    clock: LocalClock,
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

    /// See a notification of the wallet's own round before the
    /// interface does. A service only takes notes here: it starts nothing.
    fn observe(&mut self, _bridge: &mut B, _note: &str) {}

    /// Stop helpers before the owner changes the effective network route.
    fn pause_network(&mut self);

    /// Stop only the helpers whose route the change touches. A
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
    let (events, chain) = profile_round(bridge, &mut |_, _| true);
    (events, chain.more || bridge.awaiting_glaux_dial())
}

fn event_notification(source: &str, item: &Value) -> String {
    json!({"jsonrpc": "2.0", "method": "paycore.event", "params": {"source": source, "event": item}}).to_string()
}

#[derive(Default)]
struct ChainWork {
    more: bool,
    unknown: bool,
    progressed: bool,
}

fn chain_step<D: Dir, G: Guard, K: Keychain>(bridge: &mut Bridge<D, G, K>) -> (Vec<String>, ChainWork) {
    let request = r#"{"jsonrpc":"2.0","id":0,"method":"paycore.chain.sync"}"#;
    let mut notes = Vec::new();
    let mut work = ChainWork::default();
    if let Ok(reply) = serde_json::from_str::<Value>(&bridge.call(request)) {
        if let Some(result) = reply.get("result") {
            work.more = result.get("more").and_then(Value::as_bool) == Some(true);
            work.unknown = result.get("unknown").and_then(Value::as_bool) == Some(true);
            for item in result.get("chain").and_then(Value::as_array).into_iter().flatten() {
                // A pending pipe read, rollback or reanchor alone must not
                // trigger fast retries. Search events require a read piece.
                work.progressed |= item.get("applied").and_then(Value::as_u64).is_some_and(|n| n > 0)
                    || item.get("search").is_some();
                notes.push(event_notification("chain", item));
            }
        }
    }
    (notes, work)
}

struct ChainSchedule {
    opening: Option<Instant>,
    next: Instant,
}

impl ChainSchedule {
    fn new(now: Instant) -> Self {
        Self { opening: Some(now), next: now }
    }

    fn after_step(&mut self, now: Instant, full_round: Instant, work: &ChainWork) {
        // Catching the local follower between two downloads can yield both
        // applied > 0 and unknown. This is still startup, not an idle tip.
        if (!work.unknown && !work.more)
            || self.opening.is_some_and(|start| now.saturating_duration_since(start) >= OPEN_CHAIN_WINDOW)
        {
            self.opening = None;
        }
        let delay = if work.more && work.progressed && !work.unknown {
            CHAIN_CONTINUE
        } else if work.unknown && self.opening.is_some() {
            OPEN_CHAIN_RETRY
        } else {
            self.next = full_round;
            return;
        };
        self.next = now.checked_add(delay).unwrap_or(full_round).min(full_round);
    }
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
) -> (Vec<String>, ChainWork) {
    if let Some(mailbox) = &mut bridge.mailboxes.nostr {
        mailbox.poll_startup();
    }
    // What is published and answered below is judged against the newest
    // verified state. The same bounded step also runs between full rounds.
    let (mut out, chain) = chain_step(bridge);
    for (method, list) in [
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
        if !between(bridge, &mut out) {
            return (out, chain);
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
    (out, chain)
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
        let (ready, started) = mpsc::channel::<Result<LocalClock, String>>();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_seen = stopping.clone();
        let thread = thread::Builder::new()
            .name("paycore-profile".into())
            .spawn(move || {
                let (mut bridge, mut services) = match open() {
                    Ok(opened) => {
                        let _ = ready.send(Ok(opened.0.local_clock()));
                        opened
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let clock = bridge.local_clock();
                let mut next_round = clock.now();
                let mut chain = ChainSchedule::new(next_round);
                // jobs other than requests that came in during a round
                let mut deferred: VecDeque<Job> = VecDeque::new();
                let mut was_locked = bridge.core().money_locked();
                loop {
                    // A lock taken in the middle of a round wiped only what lies
                    // below that; from here it is everything (ADR-098).
                    let locked = bridge.core().money_locked();
                    if locked && !was_locked {
                        wipe_stack(KEY_STACK);
                    }
                    was_locked = locked;
                    let job = match deferred.pop_front() {
                        Some(job) => Ok(job),
                        None => {
                            let wait = next_round.min(chain.next).saturating_duration_since(clock.now());
                            let wait = if bridge.awaiting_glaux_dial() { wait.min(DIAL_POLL) } else { wait };
                            clock.recv_timeout(&inbox, wait)
                        }
                    };
                    // once the profile is being locked nothing more is
                    // started: a waiting request loses its answer channel
                    // and its caller is told the worker has stopped
                    if stop_seen.load(Ordering::SeqCst) {
                        break;
                    }
                    let idle = matches!(&job, Err(RecvTimeoutError::Timeout));
                    match job {
                        Ok(Job::Call(call)) => {
                            call.run(|request| handle_call(&mut bridge, &mut services, request));
                        }
                        Ok(Job::Nostr(factory, signal, still_allowed, answer)) => {
                            let factory = factory.map(|factory| -> ports::MailboxFactory { factory });
                            let signal = signal.map(|factory| -> ports::MailboxFactory { factory });
                            let applied = bridge.replace_nostr(factory, signal, still_allowed);
                            let _ = answer.send(applied);
                            next_round = clock.now();
                        }
                        Ok(Job::Network(kept, install, answer)) => {
                            services.pause_network_except(&kept);
                            let installed = bridge.reconfigure_network(kept, install);
                            if installed.is_err() {
                                // no route was selected: nothing is kept
                                services.pause_network();
                            }
                            let _ = answer.send(installed);
                            next_round = clock.now();
                        }
                        Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    for event in bridge.advance_glaux_dials() {
                        on_event(&event_notification("published", &event));
                    }
                    if stop_seen.load(Ordering::SeqCst) {
                        break;
                    }
                    let now = clock.now();
                    if now >= next_round {
                        for event in services.poll(&mut bridge) {
                            on_event(&event);
                        }
                        let mut stop_job = false;
                        let (notes, work) = profile_round(&mut bridge, &mut |bridge, notes| {
                            for note in notes.drain(..) {
                                services.observe(bridge, &note);
                                on_event(&note);
                            }
                            if stop_seen.load(Ordering::SeqCst) {
                                return false;
                            }
                            while let Ok(job) = inbox.try_recv() {
                                match job {
                                    Job::Call(call) => {
                                        call.run(|request| handle_call(bridge, &mut services, request));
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
                        let pause = if work.more { MIN_TICK } else { tick };
                        let now = clock.now();
                        next_round = now.checked_add(pause).unwrap_or(next_round);
                        chain.after_step(now, next_round, &work);
                    } else if idle && now >= chain.next {
                        // Only fill idle time. A queued call, route change or
                        // stop wins. Never move the deadline for other services.
                        let (notes, work) = chain_step(&mut bridge);
                        for note in notes {
                            services.observe(&mut bridge, &note);
                            on_event(&note);
                        }
                        chain.after_step(clock.now(), next_round, &work);
                    }
                }
                // the bridge, the core, its keys and the transport end here
                drop(services);
                drop(bridge);
            })
            .map_err(|_| "the worker thread could not be started".to_string())?;
        match started.recv() {
            Ok(Ok(clock)) => Ok(Runner {
                clock,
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
        let started = self.clock.now();
        let mut pending = Zeroizing::new(request.to_string());
        loop {
            let (answer, reply) = mpsc::channel();
            let request = Arc::new(Mutex::new(Some(pending)));
            self.submit(Job::Call(QueuedCall { request: request.clone(), started, clock: self.clock.clone(), answer }))?;
            let response = match self.clock.recv_timeout(&reply, QUEUE_WAIT.saturating_sub(self.clock.since(started))) {
                Ok(response) => response,
                Err(RecvTimeoutError::Disconnected) => return Err(RunnerError::Stopped),
                Err(RecvTimeoutError::Timeout) => {
                    if request.lock().unwrap_or_else(|e| e.into_inner()).take().is_some() {
                        return Err(if self.stopping.load(Ordering::SeqCst) { RunnerError::Stopped } else { RunnerError::Busy });
                    }
                    // The dispatcher won the race. Only its actual result
                    // tells the caller whether it is safe to try again.
                    reply.recv().map_err(|_| RunnerError::Stopped)?
                }
            };
            match response {
                CallReply::Complete(response) => return Ok(response),
                CallReply::Expired => return Err(RunnerError::Busy),
                CallReply::AwaitPublication(original) => pending = original,
            }
            self.clock.sleep(Duration::from_millis(40));
            if self.clock.since(started) >= QUEUE_WAIT { return Err(RunnerError::Busy); }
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
        self.reconfigure_changed(ports::Kept::default(), install)
    }

    /// Restart only the services outside `kept`.
    /// The host names a helper only when nothing it was started with has
    /// changed. A failed install revokes the route and stops the kept ones too.
    pub fn reconfigure_changed(
        &self, kept: ports::Kept,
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

    /// Whether the worker has ended by itself. Its wallet is closed then.
    pub fn finished(&self) -> bool {
        self.thread.try_lock().is_ok_and(|slot| slot.as_ref().is_none_or(JoinHandle::is_finished))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_retries_end_at_idle_or_the_deadline() -> Result<(), Box<dyn std::error::Error>> {
        let now = Instant::now();
        let deadline = now.checked_add(OPEN_CHAIN_WINDOW).ok_or("clock range")?;
        let full = deadline.checked_add(Duration::from_secs(2)).ok_or("clock range")?;
        let unknown = ChainWork { unknown: true, ..ChainWork::default() };
        let mut schedule = ChainSchedule::new(now);
        schedule.after_step(now, full, &unknown);
        assert_eq!(schedule.next.saturating_duration_since(now), OPEN_CHAIN_RETRY);
        let partial = ChainWork { progressed: true, unknown: true, ..ChainWork::default() };
        schedule.after_step(now, full, &partial);
        assert_eq!(schedule.next.saturating_duration_since(now), OPEN_CHAIN_RETRY);
        schedule.after_step(deadline, full, &unknown);
        assert_eq!(schedule.next, full);

        let mut schedule = ChainSchedule::new(now);
        schedule.after_step(now, full, &ChainWork::default());
        schedule.after_step(now, full, &unknown);
        assert_eq!(schedule.next, full, "late network loss must not restart opening retries");
        Ok(())
    }

    #[test]
    fn only_forward_progress_can_accelerate_pending_work() -> Result<(), Box<dyn std::error::Error>> {
        let now = Instant::now();
        let full = now.checked_add(MIN_TICK).ok_or("clock range")?;
        let mut schedule = ChainSchedule::new(now);
        let mut work = ChainWork { more: true, ..ChainWork::default() };
        schedule.after_step(now, full, &work);
        assert_eq!(schedule.next, full, "pending request without a result");
        work.progressed = true;
        schedule.after_step(now, full, &work);
        assert!(schedule.next > now && schedule.next < full);
        let sooner = now.checked_add(Duration::from_millis(1)).ok_or("clock range")?;
        schedule.after_step(now, sooner, &work);
        assert_eq!(schedule.next, sooner, "delivery takes precedence");
        work.more = false;
        schedule.after_step(now, full, &work);
        assert_eq!(schedule.next, full, "no extra work at the tip");
        Ok(())
    }

    #[test]
    fn worker_rejects_expired_call_even_before_the_caller_wakes() -> Result<(), Box<dyn std::error::Error>> {
        let (answer, reply) = mpsc::channel();
        let call = QueuedCall {
            request: Arc::new(Mutex::new(Some(Zeroizing::new(String::new())))),
            started: Instant::now().checked_sub(QUEUE_WAIT).ok_or("clock range")?,
            clock: LocalClock::system(),
            answer,
        };
        let mut ran = false;
        call.run(|_| {
            ran = true;
            CallReply::Complete(String::new())
        });
        assert!(!ran);
        assert!(matches!(reply.try_recv()?, CallReply::Expired));
        Ok(())
    }
}
