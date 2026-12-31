//! Sending a transaction through Tor.
//!
//! The node a transaction first reaches can tell where it came from: this
//! program passes on no transactions of others. So the wallet's
//! transactions do not leave from this computer's address. They go through
//! Tor, on a thread of their own:
//!
//! 1. to a node the user listed as their own, by its API over HTTPS, and
//!    then to a public node of the list (7.21) the same way
//!    (`push_transaction`): first as a stem transaction, which the node
//!    passes on along a path before it is announced; when the time of the
//!    stem is up and no node handed the transaction back, once more for
//!    announcing at once;
//! 2. if no public node takes it: to a node of the network, by the node's
//!    own network code, as a stem transaction.
//!
//! Each try goes to another node than the one before. Tor is brought up
//! the first time something is to be sent, and stays up.
//!
//! When Tor cannot be brought up or reaches nobody, nothing is sent any
//! other way - unless the user agreed that a transaction may then go to a
//! node directly, from this computer's address. Without that agreement the
//! wallet is told why the transaction did not go, and it is tried again.
use crate::adapter::Event;
use crate::greeting;
use fly_chain_headers::Net;
use fly_chain_tips::{Asker, Source};
use grin_core::core::Transaction;
use grin_p2p::handshake::Handshake;
use grin_p2p::types::NetAdapter;
use fly_chain_tor::Circuit;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How long Tor is given to come up.
pub const START_WITHIN: Duration = Duration::from_secs(120);
/// How long one connection through Tor is given.
pub const REACH_WITHIN: Duration = Duration::from_secs(60);
/// How long one call to a public node is given once connected.
pub const CALL_WITHIN: Duration = Duration::from_secs(30);
/// How long a stem transaction sent to a node by its own network code is
/// given to leave this program before the connection is closed.
pub const LINGER: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 1 } else { 3 });
/// How many public nodes, and then how many network nodes, are tried for
/// one transaction.
pub const TRIES: usize = 2;
/// Most transactions waiting to be sent.
pub const QUEUE: usize = 16;

/// Simulates a Tor startup failure only on the automated loopback network.
pub const TEST_NO_TOR_FILE: &str = "no-tor";

/// How the transaction went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// A public node took it by its API.
    Api {
        /// The name of the node.
        host: String,
    },
    /// It was sent to a node of the network as a stem transaction.
    Network {
        /// The node.
        to: SocketAddr,
    },
}

/// Said when a sending had no node to try.
const NOBODY: &str = "there is nobody to send it to";

/// What kept a try through Tor from sending. Only [`Cause::Tor`] opens the
/// direct way the user agreed to. The order is by how much a cause counts
/// when the tries of one sending end differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// Tor did not come up, or the node was not reached through it.
    Tor,
    /// The node was reached and would not take the transaction.
    Node,
    /// This program held the transaction back: its chain state does not
    /// allow the sending now. Nothing is wrong with Tor.
    Held,
}

/// A try through Tor that did not send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    /// What kept it.
    pub cause: Cause,
    /// In words, for the user.
    pub why: String,
}

impl Failed {
    /// Tor or the connection failed.
    pub fn tor(why: impl Into<String>) -> Failed {
        Failed { cause: Cause::Tor, why: why.into() }
    }

    /// The node would not take the transaction.
    pub fn node(why: impl Into<String>) -> Failed {
        Failed { cause: Cause::Node, why: why.into() }
    }

    /// This program held the transaction back.
    pub fn held(why: impl Into<String>) -> Failed {
        Failed { cause: Cause::Held, why: why.into() }
    }

    /// The end of a sending in which nothing was tried: there was no node
    /// to try. Tor did not fail, so this does not open the direct way.
    fn untried(self) -> Failed {
        if self.cause == Cause::Tor && self.why == NOBODY {
            return Failed::held(NOBODY);
        }
        self
    }

    /// One more try of the same sending ended so. A try this program held
    /// back outweighs a node's refusal, and that a failure of Tor: the
    /// direct way is for a sending in which nothing but Tor failed.
    fn and(mut self, next: Failed) -> Failed {
        if next.cause >= self.cause {
            self = next;
        }
        self
    }
}

/// Said when this program holds a transaction back before the first byte.
pub const HELD: &str = "transaction delivery is waiting for verified chain state";

/// What the thread is asked to do.
pub struct Job {
    /// The kernels of the transaction: how the answer finds it again.
    pub key: Vec<[u8; 33]>,
    /// The transaction.
    pub tx: Box<Transaction>,
    /// To be announced at once rather than sent as a stem.
    pub fluff: bool,
    /// Where to start among the public nodes and the network's nodes, so
    /// that a second try goes elsewhere.
    pub turn: usize,
    /// Nodes of the network it may go to.
    pub nodes: Vec<SocketAddr>,
}

/// Said when there is no Tor to send through: it did not come up, or the
/// user switched it off. A try that ends so is not made with the next node.
pub const TOR_DOWN: &str = "Tor did not come up";

/// How a connection to a node is made.
pub(crate) enum Dial {
    Routed(crate::net::Route),
    /// Through Tor, brought up under this directory when first needed.
    Tor {
        /// The data directory of the chain process.
        dir: PathBuf,
        /// Tor, once it is up.
        tor: Option<fly_chain_tor::Tor>,
        failures: u8,
        failed_at: Option<std::time::Instant>,
        /// Tor bridges the user chose, one a line; empty for none. With
        /// any, Tor is reached through them only.
        bridges: String,
    },
    /// The user switched Tor off (K189): no Tor is brought up and nothing
    /// is reached this way; every try ends as when Tor does not come up,
    /// and the transaction goes over the program's own connections.
    Off,
}

fn record_stream<T>(
    tor: &mut Option<T>, failures: &mut u8, failed_at: &mut Option<std::time::Instant>,
    error: Option<fly_chain_tor::TorError>,
) {
    if crate::net::restart_error(failures, error).is_some() {
        *tor = None;
        *failed_at = Some(std::time::Instant::now());
    }
}

impl Dial {
    /// Recheck the switch before each destination, including a shared route.
    fn check_enabled(&mut self, off: &AtomicBool) -> Result<(), String> {
        if off.load(Ordering::SeqCst) {
            self.rest();
            return Err(TOR_DOWN.into());
        }
        Ok(())
    }

    /// Let go of a Tor that runs; the next `open` brings one up again.
    fn rest(&mut self) {
        if let Dial::Tor { tor, failures, failed_at, .. } = self {
            *tor = None;
            *failures = 0;
            *failed_at = None;
        }
    }

    /// Only the automated fixture shares the DNS-free loopback route for
    /// HTTPS and P2P. A test build still uses real Tor on both public chains.
    pub fn of(net: Net, dir: PathBuf, bridges: String, off: bool) -> Dial {
        if off {
            return Dial::Off;
        }
        if net == Net::Automated {
            #[cfg(feature = "test-net")]
            if !dir.join(TEST_NO_TOR_FILE).exists() {
                return Dial::Routed(crate::net::Route::Loopback);
            }
            return Dial::Off;
        }
        Dial::Tor { dir, tor: None, bridges, failures: 0, failed_at: None }
    }

    /// Connect to `host` at `port`. Tor returns a paired stream so another
    /// process cannot claim the local endpoint.
    fn open(&mut self, host: &str, port: u16, stop: &Stop) -> Result<(TcpStream, SocketAddr), String> {
        stop.check()?;
        match self {
            Dial::Routed(_) => Err(TOR_DOWN.to_string()),
            Dial::Off => Err(TOR_DOWN.to_string()),
            Dial::Tor { dir, tor, bridges, failures, failed_at } => {
                if failed_at.is_some_and(|at| at.elapsed() < crate::net::TOR_RESTART_DELAY) {
                    return Err(TOR_DOWN.into());
                }
                if tor.is_none() {
                    // lines that are not bridge lines stop Tor here: it is never reached
                    // directly when the user asked for bridges
                    let chosen = fly_chain_tor::TorBridges::parse(bridges).map_err(|_| fly_chain_tor::TorError::Bridges.to_string())?;
                    let started = fly_chain_tor::Tor::start_through_cancellable(dir, chosen.bootstrap_timeout(START_WITHIN), &chosen, &fly_chain_tor::own_program(), Some(&|| stop.stopped()));
                    // Waiting for it again at every next address would hold the
                    // other payments for minutes: this attempt ends here.
                    if started.is_err() && !stop.stopped() { *failed_at = Some(std::time::Instant::now()); }
                    *tor = Some(started.map_err(|e| e.to_string())?);
                }
                stop.check()?;
                let result = tor.as_ref().ok_or(TOR_DOWN)?
                    .stream_cancellable(host, port, REACH_WITHIN, Circuit::Own, Some(&|| stop.stopped()));
                // Keep the chosen bridges. Only this client is retired, and
                // the next eligible retry still has to go through Tor.
                record_stream(tor, failures, failed_at, result.as_ref().err().copied());
                let stream = result.map_err(|e| e.to_string())?;
                let peer = stream.peer_addr().map_err(|e| e.to_string())?;
                Ok((stream, peer))
            }
        }
    }
}

/// What the thread works with.
pub(crate) struct Setup {
    /// How to reach nodes.
    pub dial: Dial,
    /// The owner's switch (K193): while it is set no Tor is used - a Tor
    /// that runs is let go, and every try ends as when Tor does not come
    /// up. It can be set and cleared while the program runs.
    pub off: Arc<std::sync::atomic::AtomicBool>,
    /// The public nodes and how to authenticate them: the user's own
    /// first.
    pub sources: Vec<Source>,
    /// How many of them, at the start, are the user's own.
    pub own: usize,
    /// Their authorities; nothing if the secure channel cannot be set up.
    pub asker: Option<Asker>,
    /// The handshake of the node's network code, as the program has it.
    pub handshake: Arc<Handshake>,
    /// Where the network code hands what it receives.
    pub adapter: Arc<dyn NetAdapter>,
}

/// The body of a call that hands a transaction to a node's API.
pub fn push_body(tx: &Transaction, fluff: bool) -> Option<String> {
    let tx = serde_json::to_value(tx).ok()?;
    let call = serde_json::json!({"jsonrpc": "2.0", "method": "push_transaction", "params": [tx, fluff], "id": 1});
    serde_json::to_string(&call).ok()
}

/// Whether a node's answer to `push_transaction` says it took the
/// transaction; if not, its words, cut short.
pub fn pushed(body: &[u8]) -> Result<(), String> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| "the answer is not JSON".to_string())?;
    if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
        return Err(format!("the node would not take it: {}", words(error)));
    }
    let result = value.get("result").ok_or("no result in the answer")?;
    if let Some(err) = result.get("Err") {
        return Err(format!("the node would not take it: {}", words(err)));
    }
    match result.get("Ok") {
        Some(serde_json::Value::Null) => Ok(()),
        _ => Err("not the answer a node gives".to_string()),
    }
}

/// A node's words, printable and short: they go into what the user sees.
fn words(value: &serde_json::Value) -> String {
    value.to_string().chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(120).collect()
}

/// One sender belongs to one node generation. Dropping it stops the current
/// attempt and waits for the thread, also on early returns from startup.
pub(crate) struct Worker {
    queue: Option<SyncSender<Job>>,
    stop: Arc<Stop>,
    handle: Option<JoinHandle<()>>,
}

struct Stop {
    process: Arc<AtomicBool>,
    generation: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
    // Jobs can wait behind a previous Tor attempt. Re-check the bounded
    // candidate exclusions when using an address from that earlier snapshot.
    rejected: Mutex<std::collections::BTreeSet<SocketAddr>>,
}

impl Stop {
    fn new(process: Arc<AtomicBool>) -> Self {
        Self { process, generation: AtomicBool::new(false), socket: Mutex::new(None), rejected: Mutex::default() }
    }

    fn destinations<'a>(&'a self, job: &Job) -> impl Iterator<Item = SocketAddr> + 'a {
        from_turn(&job.nodes, job.turn).into_iter().filter(|to| self.allowed(to)).take(TRIES)
    }

    fn allowed(&self, peer: &SocketAddr) -> bool {
        self.rejected.lock().is_ok_and(|set| !set.contains(peer))
    }

    fn stopped(&self) -> bool {
        self.generation.load(Ordering::Acquire) || self.process.load(Ordering::Acquire)
    }

    fn check(&self) -> Result<(), String> {
        if self.stopped() { Err("sender stopped".into()) } else { Ok(()) }
    }

    // Registration and cancellation share a lock: an opened socket cannot
    // slip past shutdown between connection and the first protocol write.
    fn track(&self, socket: TcpStream) -> io::Result<TcpStream> {
        let mut active = self.socket.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "sender stopped"));
        }
        let guard = socket.try_clone()?;
        *active = Some(guard);
        Ok(socket)
    }

    fn clear_socket(&self) {
        self.socket.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn cancel(&self) {
        self.generation.store(true, Ordering::Release);
        if let Some(socket) = self.socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
            greeting::hang_up(&socket);
        }
    }
}

impl Worker {
    pub(crate) fn reject(&self, peer: SocketAddr) {
        self.stop.rejected.lock().unwrap_or_else(|e| e.into_inner()).insert(peer);
    }

    pub(crate) fn enqueue(&self, job: Job) -> bool {
        !self.stop.stopped() && self.queue.as_ref().is_some_and(|q| q.try_send(job).is_ok())
    }

    fn start(
        events: SyncSender<Event>, process: Arc<AtomicBool>, origin: Arc<()>,
        mut deliver: impl FnMut(&Job, &Arc<Stop>) -> Result<Way, Failed> + Send + 'static,
    ) -> Option<Self> {
        let (queue, jobs) = sync_channel::<Job>(QUEUE);
        let stop = Arc::new(Stop::new(process));
        let running = stop.clone();
        let handle = thread::Builder::new().name("fly-chain-send".into()).spawn(move || {
            while let Ok(job) = jobs.recv() {
                if running.stopped() { break; }
                let result = deliver(&job, &running);
                running.clear_socket();
                let mut event = Event::Sent { origin: origin.clone(), key: job.key, result };
                while !running.stopped() {
                    match events.try_send(event) {
                        Ok(()) => break,
                        Err(TrySendError::Disconnected(_)) => return,
                        Err(TrySendError::Full(back)) => event = back,
                    }
                    // The node may be joining us instead of draining this inbox.
                    thread::park_timeout(Duration::from_millis(10));
                }
            }
        }).ok()?;
        Some(Self { queue: Some(queue), stop, handle: Some(handle) })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.cancel();
        self.queue.take();
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

pub(crate) fn start(mut setup: Setup, events: SyncSender<Event>, process: Arc<AtomicBool>, origin: Arc<()>) -> Option<Worker> {
    Worker::start(events.clone(), process, origin.clone(), move |job, stop| {
        let gate = Gate { events: events.clone(), origin:origin.clone(), key:job.key.clone() };
        send(&mut setup, job, stop, &gate)
    })
}

/// The items of `list` starting at `turn`, around.
fn from_turn<T: Clone>(list: &[T], turn: usize) -> Vec<T> {
    let at = turn.checked_rem(list.len()).unwrap_or(0);
    list.iter().skip(at).chain(list.iter().take(at)).cloned().collect()
}

#[derive(Clone)]
struct Gate {
    events: SyncSender<Event>,
    origin: Arc<()>,
    key: Vec<[u8; 33]>,
}

impl Gate {
    /// `stem_to`: the node of the network the stem is about to go to.
    fn check(&self, stop:&Stop, stem_to: Option<SocketAddr>) -> Result<(), Failed> {
        let refused = || Failed::held(HELD);
        if stop.stopped() { return Err(refused()); }
        let (reply, inbox) = sync_channel(1);
        self.events.try_send(Event::AuthorizePost { origin: self.origin.clone(), key: self.key.clone(), stem_to, reply })
            .map_err(|_| refused())?;
        for _ in 0..100 {
            match inbox.recv_timeout(Duration::from_millis(20)) {
                Ok(true) if !stop.stopped() => return Ok(()),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !stop.stopped() => {}
                _ => break,
            }
        }
        Err(refused())
    }
}

/// How a call to a node's API ended. `held`: this program's own check
/// stopped it before the first byte; the caller of the API only says
/// "no connection" then, which it was not.
fn api_outcome(answer: Result<Vec<u8>, String>, held: bool) -> Result<(), Failed> {
    if held {
        return Err(Failed::held(HELD));
    }
    pushed(&answer.map_err(Failed::tor)?).map_err(Failed::node)
}

// Every try goes over a circuit of its own (F8): one exit that saw two
// payments of this wallet could tell that they belong together.
fn send(setup: &mut Setup, job: &Job, stop: &Arc<Stop>, gate:&Gate) -> Result<Way, Failed> {
    setup.dial.check_enabled(&setup.off).map_err(Failed::tor)?;
    let mut why = Failed::tor(NOBODY);
    // the public nodes, by their API
    if let (Some(asker), Some(body)) = (setup.asker.clone(), push_body(&job.tx, job.fluff)) {
        // the user's own nodes, all of them, before the listed ones
        let (own, listed) = setup.sources.split_at(setup.own.min(setup.sources.len()));
        let mut order = own.to_vec();
        order.extend(from_turn(listed, job.turn).into_iter().take(TRIES));
        for source in &order {
            stop.check().map_err(Failed::held)?;
            // the owner's switch: with Tor off there is no other way than the direct one
            setup.dial.check_enabled(&setup.off).map_err(Failed::tor)?;
            let route = match &setup.dial { Dial::Routed(route) => Some(route.clone()), _ => None };
            let at = match setup.dial {
                Dial::Routed(_) => None,
                _ => match setup.dial.open(&source.host, source.port, stop) {
                    Ok(at) => Some(at),
                    Err(e) if e == TOR_DOWN => return Err(why.and(Failed::tor(e))),
                    Err(e) => {
                        why = why.and(Failed::tor(e));
                        continue;
                    }
                },
            };
            let wait = if at.is_none() { REACH_WITHIN } else { CALL_WITHIN };
            stop.check().map_err(Failed::held)?;
            let cancel = stop.clone();
            // the stream opened above serves one question, and only one
            let opened = Mutex::new(at);
            let request = asker.clone().with_connector(move |source, within| {
                let (socket, peer) = if let Some(route) = &route {
                    route.source(source, within, Circuit::Own, Some(&|| cancel.stopped()))?
                } else {
                    opened.lock().ok().and_then(|mut held| held.take())
                        .ok_or_else(|| io::Error::other("the way through Tor is used up"))?
                };
                Ok((cancel.track(socket)?, peer))
            });
            let held = std::cell::Cell::new(false);
            let answer = request.call_guarded(source, &body, wait, || {
                held.set(gate.check(stop, None).is_err());
                !held.get()
            });
            stop.clear_socket();
            match api_outcome(answer.map_err(|e| e.to_string()), held.get()) {
                Ok(()) => {
                    return Ok(Way::Api {
                        host: source.host.clone(),
                    })
                }
                Err(e) => why = why.and(e),
            }
        }
    }
    // the nodes of the network, by their own network code
    for to in stop.destinations(job) {
        stop.check().map_err(Failed::held)?;
        // the owner's switch, as above
        setup.dial.check_enabled(&setup.off).map_err(Failed::tor)?;
        let conn = match &setup.dial {
            Dial::Routed(route) => route.connect_over(&to, REACH_WITHIN, Circuit::Own, Some(&|| stop.stopped())).map_err(|error| error.to_string()),
            _ => setup.dial.open(&to.ip().to_string(), to.port(), stop)
                .and_then(|(stream, _)| {
                    stop.check()?;
                    Ok(stream)
                }),
        };
        let result = conn.and_then(|conn| stop.track(conn).map_err(|e| e.to_string())).map_err(Failed::tor)
            .and_then(|conn| stem(setup, conn, (to, greeting::WITHIN), &job.tx, stop, gate));
        stop.clear_socket();
        match result {
            Ok(()) => return Ok(Way::Network { to }),
            Err(e) if e.why == TOR_DOWN => return Err(why.and(e)),
            Err(e) => why = why.and(e),
        }
    }
    Err(why.untried())
}

/// Hand `tx` as a stem transaction to the node behind `conn`, which has so
/// long for the whole handshake: other payments wait for this thread.
fn stem(setup: &Setup, conn: TcpStream, (peer_addr, within): (SocketAddr, Duration), tx: &Transaction, stop: &Stop, gate:&Gate) -> Result<(), Failed> {
    {
        conn.set_read_timeout(Some(CALL_WITHIN)).map_err(|e| Failed::tor(e.to_string()))?;
        conn.set_write_timeout(Some(CALL_WITHIN)).map_err(|e| Failed::tor(e.to_string()))?;
    }
    let peer = greeting::greet(conn, peer_addr, 1, &setup.handshake, setup.adapter.clone(), within)
        // reached through Tor and refused: Tor did its part
        .map_err(|_| Failed::node("the node did not take the connection"))?;
    let sent = stop.check().map_err(Failed::held).and_then(|()| {
        if !stop.allowed(&peer_addr) {
            return Err(Failed::held("this node has been retired"));
        }
        gate.check(stop, Some(peer_addr))?;
        peer.send_stem_transaction(tx).map_err(|_| Failed::tor("the transaction could not be written"))
    });
    // The peer writes on a separate thread. Cancellation unparks this worker.
    let began = std::time::Instant::now();
    while sent.is_ok() && !stop.stopped() && began.elapsed() < LINGER {
        thread::park_timeout(LINGER.saturating_sub(began.elapsed()));
    }
    peer.stop("sent");
    sent
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn job() -> Job {
        Job { key: Vec::new(), tx: Box::new(Transaction::empty()), fluff: false, turn: 0, nodes: Vec::new() }
    }

    fn join_worker(worker: Worker) {
        let (done, joined) = sync_channel(1);
        thread::spawn(move || {
            drop(worker);
            done.send(()).unwrap();
        });
        joined.recv_timeout(Duration::from_secs(3)).expect("sender did not join");
    }

    #[test]
    fn a_job_queued_before_rejection_loses_the_retired_destination() {
        let (events, inbox) = sync_channel(1);
        let (ready, wait) = sync_channel(1);
        let (release, blocked) = sync_channel(1);
        let addr = SocketAddr::from(([127, 0, 0, 1], 3414));
        let worker = Worker::start(events, Arc::default(), Arc::new(()), move |job, stop| {
            ready.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(stop.destinations(job).next().is_none());
            Err(Failed::tor("retired"))
        }).unwrap();
        assert!(worker.enqueue(Job { nodes: vec![addr], ..job() }));
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        worker.reject(addr);
        release.send(()).unwrap();
        assert!(matches!(inbox.recv_timeout(Duration::from_secs(3)), Ok(Event::Sent { result: Err(_), .. })));
        join_worker(worker);
    }

    #[test]
    fn payment_gate_denies_late_jobs_and_dropped_responses() {
        let (events, inbox) = sync_channel(1);
        let gate = Gate { events, origin: Arc::new(()), key: vec![[2;33]] };
        let stop = Stop::new(Arc::default());
        std::thread::scope(|s| {
            let expected = gate.origin.clone();
            s.spawn(move || {
                for allowed in [true, false] {
                    let Ok(Event::AuthorizePost{origin, key, reply, ..}) = inbox.recv() else { panic!("no check") };
                    assert_eq!(key, vec![[2;33]]);
                    assert!(Arc::ptr_eq(&origin, &expected));
                    assert!(reply.send(allowed).is_ok());
                }
            });
            assert!(gate.check(&stop, None).is_ok());
            assert!(gate.check(&stop, None).is_err());
        });

        assert!(gate.check(&stop, None).is_err());
    }

    fn stem_setup() -> Setup {
        let (handshake, adapter) = greeting::fixture::ours();
        Setup { dial: Dial::Off, off: Arc::default(), sources: Vec::new(), own: 0, asker: None, handshake: Arc::new(handshake), adapter }
    }

    /// One thread sends all payments: a node that answers a byte at a time
    /// must not keep it.
    #[test]
    fn a_node_that_drips_its_handshake_does_not_hold_the_payments() {
        let setup = stem_setup();
        let (addr, node) = greeting::fixture::dripping().unwrap();
        let (events, _inbox) = sync_channel(1);
        let gate = Gate { events, origin: Arc::new(()), key: vec![[2; 33]] };
        let began = std::time::Instant::now();
        let ended = stem(&setup, TcpStream::connect(addr).unwrap(), (addr, Duration::from_millis(200)), &Transaction::empty(), &Stop::new(Arc::default()), &gate);
        assert!(began.elapsed() < Duration::from_millis(1_400));
        assert_eq!(ended.err().map(|e| e.cause), Some(Cause::Node), "the next node is tried, not the direct way");
        node.join().unwrap();
    }

    #[test]
    fn the_node_a_stem_goes_to_is_named_before_it_gets_the_stem() {
        let setup = stem_setup();
        let (addr, node) = greeting::fixture::polite().unwrap();
        let (events, inbox) = sync_channel(1);
        let gate = Gate { events, origin: Arc::new(()), key: vec![[2; 33]] };
        std::thread::scope(|s| {
            let asked = s.spawn(move || {
                let Ok(Event::AuthorizePost { stem_to, reply, .. }) = inbox.recv() else { panic!("no check") };
                reply.send(false).unwrap();
                stem_to
            });
            let ended = stem(&setup, TcpStream::connect(addr).unwrap(), (addr, Duration::from_secs(3)), &Transaction::empty(), &Stop::new(Arc::default()), &gate);
            assert_eq!(ended, Err(Failed::held(HELD)));
            drop(gate);
            assert_eq!(asked.join().unwrap(), Some(addr));
        });
        node.join().unwrap().unwrap();
    }

    /// Whatever makes this program's own check stop a sending - the main
    /// loop says the wallet is not at the verified tip, its queue is full,
    /// it stays silent - the try ends as held back here, never as a
    /// failure of Tor: the caller must not take the direct way for it.
    #[test]
    fn the_gate_reports_every_local_reason_as_held_back_not_as_a_tor_failure() {
        let stop = Stop::new(Arc::default());
        let held = Err(Failed { cause: Cause::Held, why: HELD.to_string() });
        // the main loop answers "no": the wallet is not at the tip
        let (events, inbox) = sync_channel(1);
        let gate = Gate { events, origin: Arc::new(()), key: vec![[2; 33]] };
        std::thread::scope(|s| {
            s.spawn(move || {
                if let Ok(Event::AuthorizePost { reply, .. }) = inbox.recv() { let _ = reply.send(false); }
            });
            assert_eq!(gate.check(&stop, None), held, "the main loop answered false");
        });
        // the event queue is full: nothing reads it
        let (events, _inbox) = sync_channel(1);
        let gate = Gate { events: events.clone(), origin: Arc::new(()), key: vec![[2; 33]] };
        let (reply, _keep) = sync_channel(1);
        events.try_send(Event::AuthorizePost { origin: gate.origin.clone(), key: Vec::new(), stem_to: None, reply }).ok().unwrap();
        assert_eq!(gate.check(&stop, None), held, "the event queue is full");
        // the main loop holds the question and stays silent
        let (events, inbox) = sync_channel(1);
        let gate = Gate { events, origin: Arc::new(()), key: vec![[2; 33]] };
        assert_eq!(gate.check(&stop, None), held, "the main loop is silent");
        drop(inbox);
        assert_ne!(HELD, TOR_DOWN);
    }

    /// A call to a node's API that this program's own check stopped is
    /// held back, in its own words - not the "no connection" the API
    /// caller makes of it. A node that answers but will not take the
    /// transaction refused it. Everything else is the connection's.
    #[test]
    fn a_call_stopped_by_the_gate_is_not_a_lost_connection() {
        let stopped = api_outcome(Err("no connection".to_string()), true);
        assert_eq!(stopped, Err(Failed { cause: Cause::Held, why: HELD.to_string() }));
        assert_eq!(api_outcome(Err("no connection".to_string()), false), Err(Failed::tor("no connection")));
        let refused = api_outcome(Ok(br#"{"id":1,"jsonrpc":"2.0","result":{"Err":{"Internal":"tx pool: DuplicateCommitment"}}}"#.to_vec()), false);
        assert_eq!(refused, Err(Failed::node(r#"the node would not take it: {"Internal":"tx pool: DuplicateCommitment"}"#)));
        assert_eq!(api_outcome(Ok(br#"{"id":1,"jsonrpc":"2.0","result":{"Ok":null}}"#.to_vec()), false), Ok(()));
    }

    /// The tries of one sending may end differently. One that was held
    /// back here decides, then a node's refusal; only a sending in which
    /// nothing but Tor failed is a failure of Tor.
    #[test]
    fn one_try_held_back_makes_the_whole_sending_held_back() {
        let (tor, node, held) = (Failed::tor("no connection"), Failed::node("the node would not take it"), Failed::held(HELD));
        let nobody = || Failed::tor(NOBODY);
        assert_eq!(nobody().untried(), Failed::held(NOBODY));
        assert_eq!(nobody().and(tor.clone()).untried(), tor);
        assert_eq!(nobody().and(node.clone()).untried(), node);
        assert_eq!(nobody().and(tor.clone()).and(Failed::tor(TOR_DOWN)), Failed::tor(TOR_DOWN));
        assert_eq!(nobody().and(held.clone()).and(tor.clone()), held);
        assert_eq!(nobody().and(tor.clone()).and(held.clone()).and(node.clone()).and(tor.clone()), held);
        assert_eq!(nobody().and(node.clone()).and(tor.clone()), node);
        assert_eq!(nobody().and(tor.clone()).and(node.clone()).and(held.clone()), held);
    }

    #[test]
    fn sender_shutdown_joins_an_idle_worker() {
        // Drop of the closure proves thread exit even if no job was submitted.
        let (lifetime, exited) = sync_channel::<()>(1);
        let (events, _inbox) = sync_channel(1);
        let worker = Worker::start(events, Arc::default(), Arc::new(()), move |_, _| {
            let _ = &lifetime;
            panic!("unexpected job")
        }).unwrap();
        join_worker(worker);
        assert_eq!(exited.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn sender_shutdown_interrupts_active_socket_and_discards_queued_work() {
        use std::io::Read;
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (started, waiting) = sync_channel(1);
        let (events, inbox) = sync_channel(1);
        let process = Arc::new(AtomicBool::new(false));
        let worker = Worker::start(events, process.clone(), Arc::new(()), move |_, stop| {
            let mut socket = stop.track(TcpStream::connect(address).unwrap()).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            started.send(()).unwrap();
            let read = socket.read(&mut [0]);
            assert!(matches!(read, Ok(0)) || read.is_err_and(|e| !matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)));
            Err(Failed::tor("closed"))
        }).unwrap();
        assert!(worker.enqueue(job()));
        let (_peer, _) = listener.accept().unwrap();
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(worker.enqueue(job()));
        process.store(true, Ordering::Release);
        assert!(!worker.enqueue(job()));
        join_worker(worker);
        assert!(waiting.try_recv().is_err());
        assert!(inbox.try_recv().is_err());
    }

    #[test]
    fn sender_shutdown_joins_even_with_full_event_inbox() {
        let (events, inbox) = sync_channel(1);
        let (started, ran) = sync_channel(1);
        let origin = Arc::new(());
        let worker = Worker::start(events, Arc::default(), origin.clone(), move |_, _| {
            started.send(()).unwrap();
            Ok(Way::Api { host: "fixture".into() })
        }).unwrap();
        // The first completion occupies the inbox; the second has nowhere to go.
        assert!(worker.enqueue(job()));
        ran.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(worker.enqueue(job()));
        ran.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(worker.enqueue(job()));
        join_worker(worker);
        assert!(ran.try_recv().is_err());
        assert!(matches!(inbox.try_recv(), Ok(Event::Sent { origin: delivered, result: Ok(_), .. }) if Arc::ptr_eq(&origin, &delivered)));
        assert!(inbox.try_recv().is_err());
    }

    #[test]
    fn sender_reports_completion_when_a_busy_inbox_resumes() {
        let (events, inbox) = sync_channel(0);
        let (started, ran) = sync_channel(1);
        let origin = Arc::new(());
        let worker = Worker::start(events, Arc::default(), origin.clone(), move |_, _| {
            started.send(()).unwrap();
            Ok(Way::Api { host: "fixture".into() })
        }).unwrap();
        assert!(worker.enqueue(job()));
        ran.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(inbox.recv_timeout(Duration::from_secs(3)), Ok(Event::Sent { origin: delivered, result: Ok(_), .. }) if Arc::ptr_eq(&origin, &delivered)));
        join_worker(worker);
    }

    #[test]
    fn the_answers_of_a_node() {
        assert_eq!(pushed(br#"{"id":1,"jsonrpc":"2.0","result":{"Ok":null}}"#), Ok(()));
        let refused = pushed(br#"{"id":1,"jsonrpc":"2.0","result":{"Err":{"Internal":"tx pool: DuplicateCommitment"}}}"#);
        assert_eq!(refused, Err(r#"the node would not take it: {"Internal":"tx pool: DuplicateCommitment"}"#.to_string()));
        let rpc = pushed(br#"{"id":1,"jsonrpc":"2.0","error":{"code":-32601,"message":"Method not found"}}"#);
        assert!(rpc.unwrap_err().starts_with("the node would not take it: "));
        for not in [&b""[..], b"<html>", b"{}", br#"{"result":{}}"#, br#"{"result":{"Ok":1}}"#, br#"{"result":{"Ok":"yes"}}"#] {
            assert!(pushed(not).is_err());
        }
        // what a node says is cut short and kept printable
        let long = format!(r#"{{"result":{{"Err":"{}\u0007"}}}}"#, "x".repeat(500));
        let said = pushed(long.as_bytes()).unwrap_err();
        assert!(said.len() < 160 && !said.contains('\u{7}'), "{said}");
    }

    #[test]
    fn a_second_try_starts_elsewhere() {
        let list = [1, 2, 3];
        assert_eq!(from_turn(&list, 0), vec![1, 2, 3]);
        assert_eq!(from_turn(&list, 1), vec![2, 3, 1]);
        assert_eq!(from_turn(&list, 5), vec![3, 1, 2]);
        assert!(from_turn::<u8>(&[], 3).is_empty());
    }
}

#[cfg(test)]
mod bridge_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn public_networks_keep_real_tor_even_in_a_fixture_build() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        for marker in [false, true] {
            if marker {
                std::fs::write(dir.path().join(TEST_NO_TOR_FILE), b"")?;
            }
            for net in [Net::Main, Net::Test] {
                let chosen = "invalid bridge";
                let mut dial = Dial::of(net, dir.path().into(), chosen.into(), false);
                assert!(matches!(&dial, Dial::Tor { bridges, tor: None, .. } if bridges == chosen));
                let stop = Stop::new(Arc::default());
                assert_eq!(dial.open("localhost", 443, &stop).err(), Some(fly_chain_tor::TorError::Bridges.to_string()));
                assert!(matches!(Dial::of(net, dir.path().into(), chosen.into(), true), Dial::Off));
            }
        }
        Ok(())
    }

    #[cfg(feature = "test-net")]
    #[test]
    fn automated_posts_use_loopback_for_both_api_and_peers() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let dial = |off| Dial::of(Net::Automated, dir.path().into(), String::new(), off);
        let mut selected = dial(false);
        let off = AtomicBool::new(false);
        assert!(selected.check_enabled(&off).is_ok());
        off.store(true, Ordering::SeqCst);
        assert_eq!(selected.check_enabled(&off).err().as_deref(), Some(TOR_DOWN));
        off.store(false, Ordering::SeqCst);
        assert!(selected.check_enabled(&off).is_ok());
        let Dial::Routed(route @ crate::net::Route::Loopback) = selected else {
            return Err(io::Error::other("fixture has no loopback route"));
        };
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let local = listener.local_addr()?;
        let api = Source::own(&format!("https://localhost:{}", local.port()))
            .ok_or_else(|| io::Error::other("invalid fixture API"))?;
        let wait = Duration::from_secs(1);
        assert_eq!(route.source(&api, wait, Circuit::Own, None)?.1, local);
        assert_eq!(route.connect(&local, wait)?.peer_addr()?, local);
        assert!(route.lookup("fixture.invalid", Some(local.port())).is_empty());
        let outside = SocketAddr::from(([192, 0, 2, 1], local.port()));
        assert!(route.lookup(&outside.to_string(), None).is_empty());
        assert_eq!(route.connect(&outside, Duration::ZERO).err().map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        assert!(matches!(dial(true), Dial::Off));
        std::fs::write(dir.path().join(TEST_NO_TOR_FILE), b"")?;
        assert!(matches!(dial(false), Dial::Off));
        Ok(())
    }

    #[test]
    fn payments_only_tor_retires_a_stale_client_and_keeps_its_bridges() {
        use fly_chain_tor::TorError;
        let mut client = Some(());
        let mut failures = 0;
        let mut failed_at = None;
        for error in [Some(TorError::Late), None, Some(TorError::Bridges), Some(TorError::Cancelled),
            Some(TorError::Late), Some(TorError::Late)] {
            record_stream(&mut client, &mut failures, &mut failed_at, error);
            assert!(client.is_some() && failed_at.is_none());
        }
        record_stream(&mut client, &mut failures, &mut failed_at, Some(TorError::Late));
        assert!(client.is_none() && failed_at.is_some());
        assert_eq!(failures, 0);
        let mut dial = Dial::Tor {
            dir: PathBuf::new(), tor: None, bridges: "invalid bridge".into(), failures, failed_at,
        };
        let stop = Stop::new(Arc::default());
        assert_eq!(dial.open("example.com", 80, &stop).err().as_deref(), Some(TOR_DOWN));
        if let Dial::Tor { failed_at, .. } = &mut dial {
            *failed_at = Instant::now().checked_sub(crate::net::TOR_RESTART_DELAY);
        }
        assert_eq!(dial.open("example.com", 80, &stop).err(), Some(TorError::Bridges.to_string()));
    }

    /// With Tor bridges chosen, a sending never goes round them: lines
    /// that are not bridge lines, a file the host could not use, or a
    /// transport whose program is not next to this one stop Tor before
    /// anything connects.
    #[test]
    fn bridges_that_cannot_be_used_stop_the_way_through_tor() {
        let obfs4 = "obfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=YXJlIGZyZXF1ZW50bHkgZnVsbCBvZiBsaXR0bGUgbWVzc2FnZXMgeW91IGNhbiBmaW5kLg iat-mode=0";
        // the third case holds where no program for bridges stands next to the test
        // program (a live run on the same machine may have put one there)
        let cases: &[&str] = if fly_chain_tor::own_program().is_file() { &["not a bridge line", "unusable"] } else { &["not a bridge line", "unusable", obfs4] };
        for &chosen in cases {
            let dir = std::env::temp_dir().join(format!("fly-chain-send-bridges-{}-{}", std::process::id(), chosen.len()));
            assert!(std::fs::create_dir_all(&dir).is_ok());
            let mut dial = Dial::of(Net::Test, dir.clone(), chosen.to_string(), false);
            let began = Instant::now();
            let got = dial.open("example.com", 80, &Stop::new(Arc::default()));
            assert_eq!(got.err(), Some("the Tor bridges cannot be used".to_string()), "{chosen}");
            assert!(began.elapsed() < Duration::from_secs(5));
            // Tor was not started at all: it left nothing behind
            assert!(!dir.join(fly_chain_tor::DIR).join("cache").join("dir.sqlite3").exists());
            assert!(matches!(dial, Dial::Tor { tor: None, .. }));
        }
        // K189: switched off by the owner, Tor is not started either, whatever the bridges
        let dir = std::env::temp_dir().join(format!("fly-chain-send-off-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let mut off = Dial::of(Net::Test, dir.clone(), obfs4.to_string(), true);
        assert_eq!(off.open("example.com", 80, &Stop::new(Arc::default())).err(), Some(TOR_DOWN.to_string()));
        assert!(matches!(off, Dial::Off));
        assert!(!dir.join(fly_chain_tor::DIR).exists());
    }
}
