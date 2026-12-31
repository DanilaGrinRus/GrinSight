//! The Tor process of the wallet: payments to and from a Grin address.
//!
//! It is started by the wallet process and spoken to over its standard
//! input and output (`fly-paycore-onion-pipe`). It holds one secret, the
//! key of the wallet's address, because the onion service of that address
//! cannot be announced without it; the key is kept in memory only and is
//! never written to Tor's files. It carries bodies: a post to the onion
//! service of another address and its answer, and requests that arrive at
//! its own service with the answers the wallet gives. It reads none of
//! them and decides nothing.
//!
//! Tor's own files live in the directory it is given, one per wallet, so
//! two wallets on one computer do not touch each other's Tor. It opens no
//! port on this computer.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    missing_docs
)]

#[cfg(test)]
#[path = "../../test-support/checked.rs"]
mod checked;
#[cfg(test)]
use checked::{Checked, TestResult};

include!("../../transport/tls_provider.rs");

mod http;

#[cfg(all(test, target_os = "android"))]
mod peer_test;

use arti_client::config::{CfgPath, TorClientConfig, TorClientConfigBuilder};
use arti_client::{HasKind, TorClient};
use fly_paycore_onion_pipe as pipe;
use fly_paycore_onion_pipe::{Config, Event, Phase, State};
use fly_paycore_pipe_link::{read_frame, read_hello, write_failed, write_frame, write_ready};
use futures::StreamExt;
use safelog::DisplayRedacted;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
#[cfg(test)]
use tokio::io::AsyncReadExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::{oneshot, Notify, Semaphore};
use tokio::time::Instant;
use tor_rtcompat::PreferredRuntime;

/// Longest wait for Tor to come up, once.
const BOOTSTRAP: Duration = Duration::from_secs(180);
/// Pause before Tor is tried again.
const RETRY: Duration = Duration::from_secs(30);
/// Longest a post may take, from the connection to the whole answer.
const POST_WITHIN: Duration = Duration::from_secs(120);
/// Longest wait for a request to arrive whole: a wallet sends it at once.
const REQUEST_WITHIN: Duration = Duration::from_secs(15);
/// Longest one connection to the service may be held, all its turns and
/// the wallet's answers together.
const CONNECTION_WITHIN: Duration = Duration::from_secs(120);
/// Refusals of a full service written at once; more are dropped unanswered.
const MAX_REFUSALS: usize = 16;
/// Longest wait for the wallet's answer to a request.
const ANSWER_WITHIN: Duration = Duration::from_secs(75);
/// Posts under way at once.
const MAX_POSTS: usize = 4;
/// Connections to the service served at once. A place costs little until a
/// request has come whole; how many of those wait is `MAX_WAITING`.
const MAX_SERVED: usize = 32;
/// With every place taken, a newcomer gets the one of the connection that has
/// kept its request back the longest, if it has done so for this long.
const MAY_KEEP_BACK: Duration = Duration::from_secs(3);
/// Connections over one Tor circuit; one more closes the circuit with all of
/// them. A wallet sends up to `MAX_POSTS` payments over one, and one stranger
/// must not take every place with a single circuit.
const MAX_STREAMS: u32 = 4;
const _: () = assert!(MAX_STREAMS as usize == MAX_POSTS && MAX_POSTS < MAX_SERVED);
/// Time budget for accepting a busy connection and flushing its short response.
const BUSY_WITHIN: Duration = Duration::from_secs(2);
const RESPONSE_WITHIN: Duration = Duration::from_secs(30);
/// Requests waiting for the wallet at once.
const MAX_WAITING: usize = 8;
/// Suggested delay when the recipient's queue is full.
const BUSY_RETRY_SECS: u64 = 1;
/// Outcomes of posts kept for the wallet to fetch.
const MAX_OUTCOMES: usize = 64;
/// Requests served over one connection: the version, then the payment.
const MAX_TURNS: usize = 2;

type Client = Arc<TorClient<PreferredRuntime>>;

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wallet: Mutex<WalletEvents>,
    client: Mutex<Option<Client>>,
    served: ConnectionSlots,
    refusals: RefusalSlots,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct WalletEvents {
    queued: VecDeque<Event>,
    waiting: HashMap<u64, Waiting>,
    next_id: u64,
    posts: usize,
}

struct Waiting {
    answer: oneshot::Sender<String>,
    deadline: Instant,
}

impl WalletEvents {
    fn queue_request(&mut self, body: String, now: Instant) -> Option<(u64, oneshot::Receiver<String>, Instant)> {
        self.expire(now);
        if self.waiting.len() >= MAX_WAITING {
            return None;
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        let deadline = now.checked_add(ANSWER_WITHIN)?;
        let (answer, receiver) = oneshot::channel();
        self.waiting.insert(id, Waiting { answer, deadline });
        self.queued.push_back(Event::Request { id, body });
        Some((id, receiver, deadline))
    }

    fn expire(&mut self, now: Instant) {
        self.waiting.retain(|_, item| item.deadline > now && !item.answer.is_closed());
        self.queued.retain(|event| match event {
            Event::Request { id, .. } => self.waiting.contains_key(id),
            Event::Posted { .. } => true,
        });
    }

    fn remove_request(&mut self, id: u64) -> Option<Waiting> {
        let item = self.waiting.remove(&id)?;
        self.queued.retain(|event| !matches!(event, Event::Request { id: queued_id, .. } if *queued_id == id));
        Some(item)
    }

    fn next(&mut self, now: Instant) -> Option<Event> {
        self.expire(now);
        self.queued.pop_front()
    }

    fn answer(&mut self, id: u64, text: String, now: Instant) -> bool {
        self.remove_request(id).is_some_and(|item| item.deadline > now && item.answer.send(text).is_ok())
    }

    fn awaiting(&self, id: u64, now: Instant) -> bool {
        self.waiting.get(&id).is_some_and(|item| item.deadline > now && !item.answer.is_closed())
    }

    fn start_post(&mut self) -> bool {
        let outcomes = self.queued.iter().filter(|event| matches!(event, Event::Posted { .. })).count();
        if self.posts >= MAX_POSTS || outcomes.saturating_add(self.posts) >= MAX_OUTCOMES {
            return false;
        }
        self.posts = self.posts.saturating_add(1);
        true
    }

    fn finish_post(&mut self, ticket: [u8; 16], result: Result<String, String>) {
        self.posts = self.posts.saturating_sub(1);
        self.queued.push_back(Event::Posted { ticket, result });
    }
}

/// Remove both the pending answer and its queued body when a connection stops waiting.
struct PendingAnswer<'a> {
    wallet: &'a Mutex<WalletEvents>,
    id: u64,
}

impl Drop for PendingAnswer<'_> {
    fn drop(&mut self) {
        held(self.wallet).remove_request(self.id);
    }
}

/// What came to the wallet's address since the process started: counts
/// only, and the last port that was not the wallet's. Nothing of what a
/// request said is kept.
#[derive(Default, Clone, PartialEq, Eq, Debug)]
struct Seen {
    /// Requests handed to the wallet.
    taken: u32,
    /// Connections to another port than the wallet's, and the last such port.
    other_port: u32,
    last_port: u16,
    /// Connections that came and said nothing at all.
    silent: u32,
    /// The method of the last request that was not a wallet's, from a short
    /// fixed list: nothing a stranger typed is shown to the owner.
    last_line: String,
    /// Requests that were not a wallet's request, by what was wrong.
    not_wallet: u32,
    malformed: u32,
    too_large: u32,
    /// Connections that ended, or went silent, before a whole request came.
    cut_short: u32,
    /// Requests the wallet did not answer in time.
    unanswered: u32,
    /// Requests the wallet had no room to take.
    busy: u32,
}

impl Seen {
    /// One line for the window; empty when nothing came.
    fn words(&self) -> String {
        let mut parts = Vec::new();
        fn say(parts: &mut Vec<String>, n: u32, what: &str) {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        say(&mut parts, self.taken, "handed to the wallet");
        say(&mut parts, self.unanswered, "left without the wallet's answer");
        say(&mut parts, self.busy, "refused while the wallet was busy");
        say(&mut parts, self.not_wallet, "not a wallet's request");
        if self.not_wallet > 0 && !self.last_line.is_empty() {
            parts.push(format!("the last of them: a {} request", self.last_line));
        }
        say(&mut parts, self.silent, "silent");
        say(&mut parts, self.malformed, "malformed");
        say(&mut parts, self.too_large, "too large");
        say(&mut parts, self.cut_short, "cut short");
        if self.other_port > 0 {
            parts.push(format!("{} to another port (last: {})", self.other_port, self.last_port));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("came to the address: {}", parts.join(", "))
        }
    }
}

fn held<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl Shared {
    fn set(&self, phase: Phase, problem: &str) {
        let mut state = held(&self.state);
        // the debug log (`GRINSIGHT_LOG=onion=...`): each change of phase
        if state.phase != phase || state.problem != problem {
            let note = if problem.is_empty() { String::new() } else { format!(": {problem}") };
            if phase == Phase::Failed {
                fly_debug_log::dlog!(Onion, Warn, "{phase:?}{note}");
            } else {
                fly_debug_log::dlog!(Onion, Info, "{phase:?}{note}");
            }
        }
        *state = State { phase, problem: problem.to_string() };
    }
}

struct ConnectionSlots {
    places: Arc<Semaphore>,
    /// Connections whose request has not come whole, the longest first.
    keeping_back: Mutex<VecDeque<(Instant, Arc<Notify>)>>,
}
impl Default for ConnectionSlots {
    fn default() -> Self {
        Self { places: Arc::new(Semaphore::new(MAX_SERVED)), keeping_back: Mutex::default() }
    }
}

impl ConnectionSlots {
    fn await_request(&self, now: Instant) -> KeepingBack<'_> {
        let leave = Arc::new(Notify::new());
        held(&self.keeping_back).push_back((now, leave.clone()));
        KeepingBack { slots: self, leave }
    }

    /// Ask the connection that has kept its request back the longest to leave.
    fn make_room(&self, now: Instant) -> bool {
        let mut waiting = held(&self.keeping_back);
        if waiting.front().is_none_or(|(since, _)| now.saturating_duration_since(*since) < MAY_KEEP_BACK) {
            return false;
        }
        waiting.pop_front().is_some_and(|(_, leave)| {
            leave.notify_one();
            true
        })
    }
}

/// A connection is on the list for as long as this lives.
struct KeepingBack<'a> {
    slots: &'a ConnectionSlots,
    leave: Arc<Notify>,
}
impl Drop for KeepingBack<'_> {
    fn drop(&mut self) {
        held(&self.slots.keeping_back).retain(|(_, leave)| !Arc::ptr_eq(leave, &self.leave));
    }
}

struct RefusalSlots(Arc<Semaphore>);
impl Default for RefusalSlots {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(MAX_REFUSALS)))
    }
}

/// Drop what an earlier run of the onion service left in Tor's state: the
/// list of its introduction points. Their keys lived in that run's memory
/// and are gone with it; a service started over that list waits for keys
/// that will never come and is not announced. Every run starts the
/// service afresh.
fn forget_service(state: &Path) {
    let kept = state.join("hss");
    if fly_tor_bridges::real_dir(&kept).is_ok() {
        let _ = std::fs::remove_dir_all(&kept);
    }
}

/// The key of the address in the form the onion service is run with.
fn service_key(secret: &[u8; 32]) -> tor_hscrypto::pk::HsIdKeypair {
    let pair = tor_llcrypto::pk::ed25519::Keypair::from_bytes(secret);
    tor_hscrypto::pk::HsIdKeypair::from(tor_llcrypto::pk::ed25519::ExpandedKeypair::from(&pair))
}

/// The name of the onion service of an address key, `<56 characters>.onion`.
fn onion_name(key: &[u8; 32]) -> String {
    tor_hscrypto::pk::HsId::from(*key).display_unredacted().to_string()
}

/// What Tor is said to have failed with when the chosen bridges cannot be used.
const BRIDGES_UNUSABLE: &str = "the Tor bridges cannot be used";

/// How Tor runs here, and how long it may take to come up.
fn configured(cache: &Path, state: &Path, bridges: &str) -> Result<(TorClientConfig, Duration), &'static str> {
    // Tor bridges the user chose: with any, Tor is reached through them only, and
    // lines that cannot be used stop it here rather than let it go directly
    let chosen = fly_tor_bridges::TorBridges::parse(bridges).map_err(|_| BRIDGES_UNUSABLE)?;
    let mut config = TorClientConfigBuilder::default();
    // paths are taken as they are, never as Arti's variables
    config.storage().cache_dir(CfgPath::new_literal(cache)).state_dir(CfgPath::new_literal(state));
    // the keys of the onion service are kept in memory, not in a file
    config
        .storage()
        .keystore()
        .enabled(tor_config::BoolOrAuto::Explicit(true))
        .primary()
        .kind(tor_config::ExplicitOrAuto::Explicit(tor_keymgr::config::ArtiKeystoreKind::Ephemeral));
    chosen.apply(&mut config, &fly_tor_bridges::own_program()).map_err(|_| BRIDGES_UNUSABLE)?;
    // without it Tor may know a bridge by its earlier settings, no more
    let _ = chosen.settle(state);
    let config = config.build().map_err(|_| if chosen.is_empty() { "Tor could not be set up" } else { BRIDGES_UNUSABLE })?;
    Ok((config, chosen.bootstrap_timeout(BOOTSTRAP)))
}

async fn bring_up(cache: &Path, state: &Path, bridges: &str) -> Result<Client, &'static str> {
    let (config, within) = configured(cache, state, bridges)?;
    // With the list of relays of an earlier run on the disk the library calls
    // itself ready before it has opened a single connection. A Tor that is closed
    // here must not look as if it were up: the wallet would never try another way.
    let up = async {
        let client = TorClient::builder().config(config).create_bootstrapped().await?;
        while !client.bootstrap_status().ready_for_traffic() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok::<_, arti_client::Error>(client)
    };
    match tokio::time::timeout(within, up).await {
        Err(_) => Err("Tor took too long to come up"),
        Ok(Err(_)) => Err("Tor did not come up"),
        Ok(Ok(client)) => Ok(client),
    }
}

async fn post(client: Client, to: [u8; 32], body: String) -> Result<String, String> {
    let host = onion_name(&to);
    let work = async {
        let mut stream = client
            .connect((host.as_str(), 80))
            .await
            .map_err(|e| format!("Tor did not reach the wallet at this address ({})", e.kind()))?;
        let lost = |_| "the connection to the wallet was lost".to_string();
        stream.write_all(&http::request(&host, &body)).await.map_err(lost)?;
        stream.flush().await.map_err(lost)?;
        let mut reader = tokio::io::BufReader::new(stream);
        http::read(&mut reader, http::Message::Response, pipe::MAX_BODY, &mut Vec::new()).await.map_err(post_problem)
    };
    match tokio::time::timeout(POST_WITHIN, work).await {
        Ok(outcome) => outcome,
        Err(_) => Err("the wallet at this address did not answer in time".to_string()),
    }
}

fn post_problem(bad: http::Bad) -> String {
    let (status, delay) = match bad {
        http::Bad::RateLimited(delay) => (429, delay),
        http::Bad::Busy(delay) => (503, delay),
        http::Bad::Other => return "the wallet at this address refused the request".into(),
        http::Bad::Short => return "the connection to the wallet was lost".into(),
        http::Bad::Large | http::Bad::Form => return "the answer is not a wallet's answer".into(),
    };
    match delay {
        Some(seconds) => format!("The recipient wallet is busy (HTTP {status}). Try again in {seconds} s."),
        None => format!("The recipient wallet is busy (HTTP {status}). Try again later."),
    }
}

async fn serve_one(shared: &Arc<Shared>, request: tor_hsservice::StreamRequest) {
    use tor_proto::stream::IncomingStreamRequest;
    let port = match request.request() {
        IncomingStreamRequest::Begin(begin) => Some(begin.port().get()),
        _ => None,
    };
    if port != Some(80) {
        let mut seen = held(&shared.seen);
        seen.other_port = seen.other_port.saturating_add(1);
        seen.last_port = port.unwrap_or(0);
        return;
    }
    admit_connection(shared, async move {
        request.accept(tor_cell::relaycell::msg::Connected::new_empty()).await.ok()
    }).await;
}

async fn admit_connection<S>(
    shared: &Arc<Shared>,
    accept: impl std::future::Future<Output = Option<S>> + Send + 'static,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let free = Arc::clone(&shared.served.places).try_acquire_owned().ok();
    if free.is_some() || shared.served.make_room(Instant::now()) {
        let shared = Arc::clone(shared);
        tokio::spawn(async move {
            let _permit = match free {
                Some(permit) => permit,
                // the place of the one that was told to leave
                None => match tokio::time::timeout(BUSY_WITHIN, Arc::clone(&shared.served.places).acquire_owned()).await {
                    Ok(Ok(permit)) => permit,
                    _ => return,
                },
            };
            if let Ok(Some(stream)) = tokio::time::timeout(REQUEST_WITHIN, accept).await {
                // However slowly the other side sends, the place is given back
                let _ = tokio::time::timeout(CONNECTION_WITHIN, talk(&shared, stream)).await;
            }
        });
        return;
    }

    {
        let mut seen = held(&shared.seen);
        seen.busy = seen.busy.saturating_add(1);
    }
    // Refused in a task of its own, so that the listener never waits
    // on a slow stranger; beyond a few refusals at once the stream is dropped
    // unanswered, which ends it as well.
    let Ok(permit) = Arc::clone(&shared.refusals.0).try_acquire_owned() else { return };
    tokio::spawn(async move {
        let _permit = permit;
        let _ = tokio::time::timeout(BUSY_WITHIN, async {
            if let Some(mut stream) = accept.await {
                let reply = http::refusal(http::Bad::Busy(Some(BUSY_RETRY_SECS)));
                if stream.write_all(&reply).await.is_ok() {
                    let _ = stream.flush().await;
                }
            }
        }).await;
    });
}

/// One connection to the wallet's port: requests read and answered one
/// after another, a bounded number of them.
async fn talk<S>(shared: &Shared, stream: S)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let count = |pick: fn(&mut Seen) -> &mut u32| {
        let mut seen = held(&shared.seen);
        let n = pick(&mut seen);
        *n = n.saturating_add(1);
    };
    // a wallet may ask for the version and send the payment over one connection
    let mut stream = tokio::io::BufReader::new(stream);
    for turn in 0..MAX_TURNS {
        let mut head = Vec::new();
        let read = async {
            http::read(&mut stream, http::Message::Request, pipe::MAX_BODY, &mut head).await.map_err(|bad| {
                if bad == http::Bad::Short && head.is_empty() { (None, String::new()) }
                else { (Some(bad), http::method_of(&head).to_string()) }
            })
        };
        let place = shared.served.await_request(Instant::now());
        let read = tokio::select! {
            biased;
            read = tokio::time::timeout(REQUEST_WITHIN, read) => read,
            () = place.leave.notified() => {
                if turn == 0 {
                    count(|s| &mut s.silent);
                }
                return;
            }
        };
        drop(place);
        let body = match read {
            Ok(Ok(body)) => body,
            // a connection that says nothing: after a served request that is its ordinary end
            Ok(Err((None, _))) => {
                if turn == 0 {
                    count(|s| &mut s.silent);
                }
                return;
            }
            Err(_) if turn > 0 => return,
            Ok(Err((Some(http::Bad::Short), _))) | Err(_) => {
                count(|s| &mut s.cut_short);
                return;
            }
            Ok(Err((Some(bad), line))) => {
                count(match bad {
                    http::Bad::Large => |s| &mut s.too_large,
                    http::Bad::Other => |s| &mut s.not_wallet,
                    _ => |s| &mut s.malformed,
                });
                if bad == http::Bad::Other {
                    held(&shared.seen).last_line = line;
                }
                let _ = reply_within(&mut stream, &http::refusal(bad), RESPONSE_WITHIN).await;
                return;
            }
        };
        let queued = held(&shared.wallet).queue_request(body, Instant::now());
        let Some((id, receiver, deadline)) = queued else {
            count(|s| &mut s.busy);
            let _ = reply_within(&mut stream, &http::refusal(http::Bad::Busy(Some(BUSY_RETRY_SECS))), BUSY_WITHIN).await;
            return;
        };
        let pending = PendingAnswer { wallet: &shared.wallet, id };
        count(|s| &mut s.taken);
        let answer = tokio::time::timeout_at(deadline, answer_unless_gone(&mut stream, receiver)).await;
        drop(pending);
        let Ok(Some(answer)) = answer else {
            // without an answer the connection just ends: the sender learns
            // nothing of why
            count(|s| &mut s.unanswered);
            return;
        };
        if !reply_within(&mut stream, &http::answer(&answer), RESPONSE_WITHIN).await {
            return;
        }
    }
}

/// The wallet's answer, or nothing once the sender has left: its place and the
/// question to the owner are not kept for nobody.
async fn answer_unless_gone(
    stream: &mut (impl tokio::io::AsyncBufRead + Unpin),
    mut receiver: oneshot::Receiver<String>,
) -> Option<String> {
    tokio::select! {
        biased;
        answer = &mut receiver => return answer.ok(),
        more = stream.fill_buf() => if more.map_or(true, |bytes| bytes.is_empty()) { return None; },
    }
    // the next request is there already: the sender waits
    receiver.await.ok()
}

async fn reply_within(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    response: &[u8],
    within: Duration,
) -> bool {
    matches!(tokio::time::timeout(within, async {
        stream.write_all(response).await?;
        stream.flush().await
    }).await, Ok(Ok(())))
}

#[tokio::test]
async fn a_stalled_response_has_a_deadline() {
    let (mut stream, _peer) = tokio::io::duplex(1);
    assert!(!reply_within(&mut stream, b"response", Duration::from_millis(20)).await);
}

async fn listen(shared: Arc<Shared>, client: Client, key: tor_hscrypto::pk::HsIdKeypair) -> &'static str {
    let Ok(nickname) = tor_hsservice::HsNickname::new("wallet".to_string()) else {
        return "the onion service could not be set up";
    };
    let Ok(config) = tor_hsservice::config::OnionServiceConfigBuilder::default().nickname(nickname)
        .max_concurrent_streams_per_circuit(MAX_STREAMS).build() else {
        return "the onion service could not be set up";
    };
    let Ok(Some((service, requests))) = client.launch_onion_service_with_hsid(config, key) else {
        return "the onion service could not be started";
    };
    let states = service.status_events().map(|status| status.state());
    let requests = Box::pin(tor_hsservice::handle_rend_requests(requests));
    follow(&shared, states, requests, |request| {
        let shared = shared.clone();
        async move { serve_one(&shared, request).await }
    }).await
}

/// How long an address that was reachable may be out of reach. The library
/// calls itself connected for ever after its first connection, so a Tor that
/// has gone away shows only in this.
const AWAY: Duration = Duration::from_secs(180);
/// The same before the address was reachable for the first time.
const FIRST_AWAY: Duration = Duration::from_secs(600);

/// Follow the service and serve what comes to it, until it ends.
async fn follow<R, F: std::future::Future<Output = ()>>(shared: &Shared, states: impl futures::Stream<Item = tor_hsservice::status::State>,
    requests: impl futures::Stream<Item = R>, serve: impl Fn(R) -> F) -> &'static str {
    use tor_hsservice::status::State as Service;
    let mut states = std::pin::pin!(states);
    let mut requests = std::pin::pin!(requests);
    let after = |wait| Instant::now().checked_add(wait);
    // when the address counts as lost, unless it is reachable
    let mut until = after(FIRST_AWAY);
    let mut lost = false;
    loop {
        let away = async { match until { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } };
        tokio::select! {
            seen = states.next() => match seen {
                Some(Service::Running | Service::DegradedReachable) => {
                    (until, lost) = (None, false);
                    shared.set(Phase::Listening, "");
                }
                // its publisher or its introduction points have ended for good
                None | Some(Service::Broken) => return "the onion service stopped",
                Some(other) => {
                    if until.is_none() && !lost { until = after(AWAY); }
                    // "not launched" is also what a service says of itself
                    // before its first step; its end is the end of the requests
                    if !lost {
                        shared.set(Phase::Up, if matches!(other, Service::Bootstrapping | Service::Shutdown) { "the address is being announced in Tor" }
                            else { "the address cannot be reached through Tor now" });
                    }
                }
            },
            request = requests.next() => match request {
                Some(request) => {
                    // what comes through Tor shows that Tor is there
                    if until.is_some() { until = after(AWAY); }
                    serve(request).await;
                }
                None => return "the onion service stopped",
            },
            // The wallet starts this program anew if it stays so, and looks for another way to Tor.
            () = away => {
                (until, lost) = (None, true);
                shared.set(Phase::Failed, "Tor stopped answering");
            }
        }
    }
}

/// Both terms to the second: ten minutes before the address was reachable for
/// the first time, three minutes once it has been.
#[tokio::test(start_paused = true)]
async fn a_silent_tor_is_given_up_on_time_and_not_before() {
    use tor_hsservice::status::State as Service;
    let shared = Arc::new(Shared::default());
    let (tell, told) = futures::channel::mpsc::unbounded();
    let (_ask, asked) = futures::channel::mpsc::unbounded::<()>();
    let following = tokio::spawn({
        let shared = shared.clone();
        async move { follow(&shared, told, asked, |()| async {}).await }
    });
    let phase = || held(&shared.state).phase;
    let wait = |seconds| tokio::time::sleep(Duration::from_secs(seconds));
    for (before, left) in [(Service::Bootstrapping, 599), (Service::Recovering, 179)] {
        assert!(tell.unbounded_send(before).is_ok());
        wait(left).await;
        assert_eq!(phase(), Phase::Up, "given up too early");
        wait(2).await;
        assert_eq!(phase(), Phase::Failed);
        assert!(tell.unbounded_send(Service::Running).is_ok());
        wait(1).await;
        assert_eq!(phase(), Phase::Listening);
    }
    drop(tell);
    assert!(following.await.is_ok());
}

/// A Tor that goes away while the address listens is told as a failure, and
/// not held for one that is only slow; one that comes back listens again.
#[tokio::test(start_paused = true)]
async fn a_tor_that_went_away_is_not_called_up_for_ever() {
    use tor_hsservice::status::State as Service;
    let shared = Arc::new(Shared::default());
    let (tell, told) = futures::channel::mpsc::unbounded();
    let (ask, asked) = futures::channel::mpsc::unbounded::<()>();
    let following = tokio::spawn({
        let shared = shared.clone();
        async move { follow(&shared, told, asked, |()| async {}).await }
    });
    let phase = || held(&shared.state).phase;
    let wait = |seconds| tokio::time::sleep(Duration::from_secs(seconds));
    let say = |state| assert!(tell.unbounded_send(state).is_ok());
    // the first time takes as long as it takes
    say(Service::Bootstrapping);
    wait(500).await;
    assert_eq!(phase(), Phase::Up);
    say(Service::Running);
    wait(10_000).await;
    assert_eq!(phase(), Phase::Listening);
    // a short trouble is not a loss, nor is one through which payments still come
    say(Service::Recovering);
    wait(100).await;
    assert!(ask.unbounded_send(()).is_ok());
    wait(100).await;
    assert_eq!(phase(), Phase::Up);
    say(Service::Running);
    wait(1).await;
    // gone: other words of the service do not put the end off
    say(Service::Bootstrapping);
    wait(170).await;
    assert_eq!(phase(), Phase::Up);
    say(Service::DegradedUnreachable);
    wait(20).await;
    assert_eq!(phase(), Phase::Failed);
    say(Service::Bootstrapping);
    wait(1).await;
    assert_eq!(phase(), Phase::Failed);
    say(Service::Running);
    wait(1).await;
    assert_eq!(phase(), Phase::Listening);
    drop(tell);
    assert_eq!(following.await.ok(), Some("the onion service stopped"));
}

async fn run(shared: Arc<Shared>, mut config: Config) {
    let Ok((cache, state)) = fly_tor_bridges::storage(Path::new(&config.data_dir)) else {
        shared.set(Phase::Failed, "the directory for Tor cannot be used");
        return;
    };
    // the key it is given must be the key of the address it is told
    let public = tor_llcrypto::pk::ed25519::Keypair::from_bytes(&config.secret).verifying_key().to_bytes();
    if public != config.public {
        fly_paycore_pipe_link::wipe(&mut config.secret);
        shared.set(Phase::Failed, "the key is not the key of the address");
        return;
    }
    let key = config.listen.then(|| service_key(&config.secret));
    fly_paycore_pipe_link::wipe(&mut config.secret);
    forget_service(&state);
    let mut key = key;
    loop {
        shared.set(Phase::Starting, "");
        match bring_up(&cache, &state, &config.tor_bridges).await {
            Err(why) => shared.set(Phase::Failed, why),
            Ok(client) => {
                *held(&shared.client) = Some(client.clone());
                shared.set(Phase::Up, "");
                match key.take() {
                    // payments are only sent: nothing more to do here
                    None => return std::future::pending().await,
                    Some(key) => {
                        let why = listen(shared.clone(), client, key).await;
                        // the key went into that service; a new process is
                        // started by the wallet for a new try
                        shared.set(Phase::Failed, why);
                        return;
                    }
                }
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

fn handle(shared: &Arc<Shared>, runtime: &tokio::runtime::Runtime, tag: u8, body: &[u8]) -> Option<(u8, Vec<u8>)> {
    let taken = |yes: bool| Some((pipe::TAKEN, vec![u8::from(yes)]));
    match tag {
        pipe::ASK_STATE => {
            let mut state = held(&shared.state).clone();
            // while the address listens there is no problem to tell: the place is used
            // for the count of what came to it
            if state.phase == Phase::Listening {
                state.problem = held(&shared.seen).words();
            }
            Some((pipe::STATE, pipe::encode_state(&state)))
        }
        pipe::POST => {
            let (ticket, to, text) = pipe::decode_post(body)?;
            let Some(client) = held(&shared.client).clone() else {
                return taken(false);
            };
            if !held(&shared.wallet).start_post() {
                return taken(false);
            }
            let shared = shared.clone();
            runtime.spawn(async move {
                let result = post(client, to, text).await;
                held(&shared.wallet).finish_post(ticket, result);
            });
            taken(true)
        }
        pipe::NEXT => {
            let event = held(&shared.wallet).next(Instant::now());
            Some((pipe::EVENT, pipe::encode_event(event.as_ref())?))
        }
        pipe::ANSWER => {
            let (id, text) = pipe::decode_answer(body)?;
            let sent = held(&shared.wallet).answer(id, text, Instant::now());
            taken(sent)
        }
        pipe::AWAITING => {
            let id = u64::from_le_bytes(body.try_into().ok()?);
            taken(held(&shared.wallet).awaiting(id, Instant::now()))
        }
        _ => None,
    }
}

fn main() -> std::process::ExitCode {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let Ok(mut hello) = read_hello(&mut input, pipe::MAX_FRAME) else {
        return std::process::ExitCode::from(2);
    };
    let config = Config::decode(&hello);
    fly_paycore_pipe_link::wipe(&mut hello);
    let start = || -> Result<(Config, tokio::runtime::Runtime), &'static str> {
        let config = config.ok_or("the configuration is not one")?;
        // rustls has one provider for the whole process; Tor needs one
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = tls_provider().install_default();
        }
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            return Err("Tor could not be set up");
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fly-onion")
            .enable_all()
            .build()
            .map_err(|_| "Tor could not be set up")?;
        Ok((config, runtime))
    };
    let (config, runtime) = match start() {
        Ok(started) => started,
        Err(why) => {
            let _ = write_failed(&mut output, why, pipe::MAX_FRAME);
            return std::process::ExitCode::from(2);
        }
    };
    if write_ready(&mut output, pipe::VERSION, pipe::MAX_FRAME).is_err() {
        return std::process::ExitCode::from(2);
    }
    let shared = Arc::new(Shared::default());
    shared.set(Phase::Starting, "");
    runtime.spawn(run(shared.clone(), config));
    // one request, one answer, until the wallet process is gone
    while let Ok(Some((tag, body))) = read_frame(&mut input, pipe::MAX_FRAME) {
        let Some((tag, answer)) = handle(&shared, &runtime, tag, &body) else {
            break;
        };
        if write_frame(&mut output, tag, &answer, pipe::MAX_FRAME).is_err() {
            break;
        }
    }
    // nothing of Tor outlives the conversation
    runtime.shutdown_timeout(Duration::from_secs(2));
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The onion service of an address is named by the address key alone:
    /// the example of the Tor specification (rend-spec-v3, appendix).
    #[test]
    fn the_onion_name_of_a_key() {
        let key: [u8; 32] = [
            0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a, 0x0e, 0xe1, 0x72, 0xf3,
            0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
        ];
        assert_eq!(onion_name(&key), "25njqamcweflpvkl73j4szahhihoc4xt3ktcgjnpaingr5yhkenl5sid.onion");
    }

    /// The service is run with the very key of the address: its public
    /// half is the address.
    #[test]
    fn the_service_key_is_the_address_key() {
        // RFC 8032, test 1
        let secret: [u8; 32] = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69,
            0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
        ];
        let public: [u8; 32] = [
            0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a, 0x0e, 0xe1, 0x72, 0xf3,
            0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
        ];
        let key = service_key(&secret);
        let id = tor_hscrypto::pk::HsId::from(tor_hscrypto::pk::HsIdKey::from(&key));
        assert_eq!(id, tor_hscrypto::pk::HsId::from(public));
    }

    #[test]
    fn a_full_connection_pool_returns_http_busy_before_reading_a_request() -> TestResult {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
        runtime.block_on(async {
            let shared = Arc::new(Shared::default());
            let mut peers = Vec::new();
            for _ in 0..MAX_SERVED {
                let (peer, ours) = tokio::io::duplex(512);
                admit_connection(&shared, std::future::ready(Some(ours))).await;
                peers.push(peer);
            }
            assert_eq!(shared.served.places.available_permits(), 0);
            let (mut peer, ours) = tokio::io::duplex(512);
            admit_connection(&shared, std::future::ready(Some(ours))).await;
            let mut answer = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), peer.read_to_end(&mut answer)).await.checked()?.checked()?;
            assert!(answer.starts_with(b"HTTP/1.1 503 Service Unavailable\r\n"));
            assert!(std::str::from_utf8(&answer).checked()?.contains("\r\nRetry-After: 1\r\n"));
            assert_eq!(held(&shared.seen).busy, 1);
            assert!(held(&shared.wallet).queued.is_empty());
            // A slow reader cannot hold up the listener past the refusal deadline.
            let (mut delayed, ours) = tokio::io::duplex(1);
            tokio::time::timeout(Duration::from_secs(5),
                admit_connection(&shared, std::future::ready(Some(ours)))
            ).await.checked()?;
            // The refusal is written in a task of its own, so a slow
            // reader still gets it whole while the listener has moved on
            let mut slow = Vec::new();
            delayed.read_to_end(&mut slow).await.checked()?;
            assert!(slow.starts_with(b"HTTP/1.1 503 Service Unavailable\r\n"));
            // and beyond a few refusals at once a stranger gets nothing at all
            let mut stalled = Vec::new();
            for _ in 0..MAX_REFUSALS {
                let (peer, ours) = tokio::io::duplex(1);
                admit_connection(&shared, std::future::ready(Some(ours))).await;
                stalled.push(peer);
            }
            assert_eq!(shared.refusals.0.available_permits(), 0);
            let (mut dropped, ours) = tokio::io::duplex(512);
            admit_connection(&shared, std::future::ready(Some(ours))).await;
            let mut nothing = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), dropped.read_to_end(&mut nothing)).await.checked()?.checked()?;
            assert!(nothing.is_empty());
            drop(stalled);
            drop(peers);
            tokio::time::timeout(Duration::from_secs(5), async {
                while shared.served.places.available_permits() != MAX_SERVED {
                    tokio::task::yield_now().await;
                }
            }).await.checked()?;
            Ok(())
        })
    }

    /// Strangers that open every place and say nothing do not shut out a payer;
    /// a request that waits for the wallet keeps its place.
    #[test]
    fn a_payer_gets_the_place_of_a_silent_stranger() -> TestResult {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().checked()?;
        runtime.block_on(async {
            let shared = Arc::new(Shared::default());
            let connect = async || {
                let (peer, ours) = tokio::io::duplex(4096);
                admit_connection(&shared, std::future::ready(Some(ours))).await;
                peer
            };
            let asked = async |count: usize| tokio::time::timeout(Duration::from_secs(1), async {
                while held(&shared.wallet).queued.len() != count { tokio::time::sleep(Duration::from_millis(5)).await; }
            }).await.is_ok();
            let request = http::request("wallet.onion", "a payment");
            let mut first = connect().await;
            first.write_all(&request).await.checked()?;
            assert!(asked(1).await);
            let mut strangers = Vec::new();
            for _ in 1..MAX_SERVED { strangers.push(connect().await); }
            assert_eq!(shared.served.places.available_permits(), 0);
            tokio::time::sleep(MAY_KEEP_BACK).await;
            let mut payer = connect().await;
            payer.write_all(&request).await.checked()?;
            assert!(asked(2).await, "the payer was not served");
            assert_eq!(held(&shared.seen).busy, 0);
            // the stranger that came first is the one that left
            let mut nothing = Vec::new();
            let oldest = strangers.first_mut().checked()?;
            tokio::time::timeout(Duration::from_secs(1), oldest.read_to_end(&mut nothing)).await.checked()?.checked()?;
            assert!(nothing.is_empty());
            Ok(())
        })
    }

    #[test]
    fn expired_and_cancelled_requests_leave_room_without_losing_post_results() -> TestResult {
        let shared = Shared::default();
        let now = Instant::now();
        let mut receivers = Vec::new();
        {
            let mut wallet = held(&shared.wallet);
            for _ in 0..MAX_WAITING {
                receivers.push(wallet.queue_request("request".into(), now).checked()?);
            }
            assert!(wallet.queue_request("excess".into(), now).is_none());
            assert!(wallet.start_post());
            wallet.finish_post([4; 16], Ok("posted".into()));
        }
        let (cancelled, mut cancelled_reply, deadline) = receivers.pop().checked()?;
        drop(PendingAnswer { wallet: &shared.wallet, id: cancelled });
        assert!(matches!(cancelled_reply.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
        let mut wallet = held(&shared.wallet);
        assert!(!wallet.queued.iter().any(|event| matches!(event, Event::Request { id, .. } if *id == cancelled)));
        let (expired, _, _) = receivers.first().checked()?;
        assert!(wallet.awaiting(*expired, now));
        assert!(!wallet.awaiting(*expired, deadline));
        assert!(!wallet.answer(*expired, "late".into(), deadline));
        assert!(matches!(wallet.next(deadline), Some(Event::Posted { ticket, result: Ok(text) }) if ticket == [4; 16] && text == "posted"));
        assert!(wallet.waiting.is_empty());
        assert!(wallet.next(deadline).is_none());
        let (fresh, mut reply, _) = wallet.queue_request("fresh".into(), deadline).checked()?;
        assert!(matches!(wallet.next(deadline), Some(Event::Request { id, body }) if id == fresh && body == "fresh"));
        assert!(wallet.answer(fresh, "answer".into(), deadline));
        assert!(!wallet.awaiting(fresh, deadline));
        assert_eq!(reply.try_recv().checked()?, "answer");
        Ok(())
    }

    #[test]
    fn post_slots_are_reserved_before_work_starts_and_released_when_results_are_fetched() -> TestResult {
        let mut wallet = WalletEvents::default();
        for _ in 0..MAX_POSTS {
            assert!(wallet.start_post());
        }
        assert!(!wallet.start_post());
        for _ in 0..MAX_POSTS {
            wallet.finish_post([4; 16], Ok("posted".into()));
        }
        for _ in MAX_POSTS..MAX_OUTCOMES {
            assert!(wallet.start_post());
            wallet.finish_post([4; 16], Ok("posted".into()));
        }
        assert!(!wallet.start_post());
        let now = Instant::now();
        let (_id, _receiver, _deadline) = wallet.queue_request("incoming".into(), now).checked()?;
        assert!(matches!(wallet.next(now), Some(Event::Posted { .. })));
        assert!(wallet.start_post());
        assert!(!wallet.start_post());
        Ok(())
    }

    #[test]
    fn a_full_request_queue_returns_http_busy() -> TestResult {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
        runtime.block_on(async {
            let shared = Arc::new(Shared::default());
            let now = Instant::now();
            let _pending = (0..MAX_WAITING)
                .map(|_| held(&shared.wallet).queue_request("already queued".into(), now).checked())
                .collect::<TestResult<Vec<_>>>()?;
            let (mut sender, ours) = tokio::io::duplex(1024);
            let serving = tokio::spawn({
                let shared = shared.clone();
                async move { talk(&shared, ours).await }
            });
            sender.write_all(&http::request("abc.onion", "incoming")).await.checked()?;
            let mut answer = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), sender.read_to_end(&mut answer)).await.checked()?.checked()?;
            assert!(answer.starts_with(b"HTTP/1.1 503 Service Unavailable\r\n"));
            assert!(std::str::from_utf8(&answer).checked()?.contains("\r\nRetry-After: 1\r\n"));
            serving.await.checked()?;
            assert_eq!(held(&shared.wallet).queued.len(), MAX_WAITING);
            assert_eq!(held(&shared.seen).busy, 1);
            Ok(())
        })
    }

    #[test]
    fn an_overloaded_recipient_reports_the_status_and_optional_delay() {
        assert_eq!(post_problem(http::Bad::RateLimited(Some(2))), "The recipient wallet is busy (HTTP 429). Try again in 2 s.");
        assert_eq!(post_problem(http::Bad::Busy(None)), "The recipient wallet is busy (HTTP 503). Try again later.");
    }

    #[test]
    fn tor_keeps_its_files_under_the_directory_it_is_given() -> TestResult {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let root = std::env::temp_dir().join(format!("fly-onion-{}", u64::from_le_bytes(r)));
        std::fs::create_dir_all(&root).checked()?;
        let (cache, state) = fly_tor_bridges::storage(&root).checked()?;
        let real = std::fs::canonicalize(&root).checked()?;
        assert_eq!((cache, state), (real.join("tor").join("cache"), real.join("tor").join("state")));
        assert!(fly_tor_bridges::storage(&root.join("missing")).is_err());
        let other = root.join("other");
        std::fs::create_dir_all(&other).checked()?;
        std::fs::write(other.join("tor"), b"a file").checked()?;
        assert!(fly_tor_bridges::storage(&other).is_err());
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    /// Tor refuses to keep its state where others of the computer may read
    /// it. A directory of an earlier version, open to them, is closed.
    #[tokio::test]
    async fn tor_accepts_the_directories_it_is_given() -> TestResult {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let root = std::env::temp_dir().join(format!("fly-onion-own-{}", u64::from_le_bytes(r)));
        for earlier in [false, true] {
            let root = root.join(if earlier { "earlier" } else { "new" });
            std::fs::create_dir_all(&root).checked()?;
            if earlier {
                std::fs::create_dir_all(root.join("tor").join("cache")).checked()?;
                std::fs::create_dir_all(root.join("tor").join("state")).checked()?;
            }
            let (cache, state) = fly_tor_bridges::storage(&root).checked()?;
            let (config, _) = configured(&cache, &state, "").checked()?;
            let made = TorClient::builder().config(config).create_unbootstrapped_async().await;
            assert!(made.is_ok(), "earlier directory: {earlier}: {:?}", made.err());
        }
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    /// With Tor bridges chosen, Tor is never reached round them: what
    /// cannot be used as bridges fails the start, and the reason is said.
    #[test]
    fn bridges_that_cannot_be_used_stop_tor_and_the_reason_is_said() -> TestResult {
        let obfs4 = "obfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=YXJlIGZyZXF1ZW50bHkgZnVsbCBvZiBsaXR0bGUgbWVzc2FnZXMgeW91IGNhbiBmaW5kLg iat-mode=0";
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().checked()?;
        // the third case holds where no program for bridges stands next to the test
        // program (the live run puts one there)
        let cases: &[&str] = if fly_tor_bridges::own_program().is_file() { &["not a bridge line", "unusable"] } else { &["not a bridge line", "unusable", obfs4] };
        for &chosen in cases {
            let root = std::env::temp_dir().join(format!("fly-onion-bridges-{}-{}", std::process::id(), chosen.len()));
            std::fs::create_dir_all(&root).checked()?;
            let began = std::time::Instant::now();
            let got = runtime.block_on(bring_up(&root.join("cache"), &root.join("state"), chosen));
            assert_eq!(got.err(), Some("the Tor bridges cannot be used"), "{chosen}");
            assert!(began.elapsed() < Duration::from_secs(5));
            assert!(!root.join("cache").join("dir.sqlite3").exists());
        }
        Ok(())
    }

    /// One run of the process's inside: bring Tor up in `root`, announce
    /// the service of `secret`, post a question to it through the network
    /// and answer it. Returns how long the announcing took.
    fn live_run(root: &Path, secret: [u8; 32], public: [u8; 32]) -> TestResult<Duration> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().checked()?;
        let shared = Arc::new(Shared::default());
        // `FLY_LIVE_BRIDGES` names a file of bridge lines: then the whole run goes through
        // them. The program for them is looked for next to this one, as in a package;
        // `FLY_LIVE_PT` names the program to put there for the run.
        let tor_bridges = match std::env::var("FLY_LIVE_BRIDGES") {
            Ok(file) => std::fs::read_to_string(file).checked()?,
            Err(_) => String::new(),
        };
        if let Ok(program) = std::env::var("FLY_LIVE_PT") {
            let beside = fly_tor_bridges::own_program();
            if !beside.is_file() {
                std::fs::copy(program, &beside).checked()?;
            }
        }
        println!("bridges given: {}", fly_tor_bridges::TorBridges::parse(&tor_bridges).checked()?.len());
        runtime.spawn(run(shared.clone(), Config { secret, public, data_dir: root.to_str().checked()?.to_string(), listen: true, tor_bridges }));
        let started = std::time::Instant::now();
        while held(&shared.state).phase != Phase::Listening {
            assert!(started.elapsed() < Duration::from_secs(400), "{:?}", held(&shared.state));
            std::thread::sleep(Duration::from_secs(1));
        }
        let announced = started.elapsed();
        eprintln!("listening after {announced:?}");
        // a freshly announced service can take a moment to be found
        let mut answer = None;
        for attempt in 0..6 {
            let post = encode(&[9; 16], &public, "{\"question\":1}")?;
            assert_eq!(handle(&shared, &runtime, pipe::POST, &post), Some((pipe::TAKEN, vec![1])));
            let until = std::time::Instant::now().checked_add(Duration::from_secs(150)).checked()?;
            let mut outcome = None;
            while outcome.is_none() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(300));
                let (_, wire) = handle(&shared, &runtime, pipe::NEXT, &[]).checked()?;
                match pipe::decode_event(&wire).checked()? {
                    Some(Event::Request { id, body }) => {
                        assert_eq!(body, "{\"question\":1}");
                        let wire = pipe::encode_answer(id, "{\"answer\":2}").checked()?;
                        assert_eq!(handle(&shared, &runtime, pipe::ANSWER, &wire), Some((pipe::TAKEN, vec![1])));
                    }
                    Some(Event::Posted { ticket, result }) => {
                        assert_eq!(ticket, [9; 16]);
                        outcome = Some(result);
                    }
                    None => {}
                }
            }
            eprintln!("attempt {attempt}: {outcome:?} after {:?}", started.elapsed());
            if let Some(Ok(body)) = outcome {
                answer = Some(body);
                break;
            }
        }
        assert_eq!(answer.as_deref(), Some("{\"answer\":2}"));
        runtime.shutdown_timeout(Duration::from_secs(5));
        Ok(announced)
    }

    /// What came to the address is told in counts, and only when something came.
    #[test]
    fn what_came_to_the_address_is_counted_and_said_in_one_line() {
        assert_eq!(Seen::default().words(), "");
        let seen = Seen { taken: 2, other_port: 3, last_port: 443, not_wallet: 1, cut_short: 4, ..Seen::default() };
        assert_eq!(seen.words(), "came to the address: 2 handed to the wallet, 1 not a wallet's request, 4 cut short, 3 to another port (last: 443)");
        let knocked = Seen { not_wallet: 2, silent: 5, last_line: "GET".into(), ..Seen::default() };
        assert_eq!(knocked.words(), "came to the address: 2 not a wallet's request, the last of them: a GET request, 5 silent");
        let quiet = Seen { unanswered: 1, malformed: 1, too_large: 1, ..Seen::default() };
        assert_eq!(quiet.words(), "came to the address: 1 left without the wallet's answer, 1 malformed, 1 too large");
    }

    /// A sender may ask for the version and send the payment over one
    /// connection: each request is handed to the wallet and answered in
    /// its turn, and the connection is not served without end.
    #[test]
    fn requests_over_one_connection_are_answered_in_turn_and_not_without_end() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let Ok(runtime) = runtime else {
            assert!(runtime.is_ok());
            return;
        };
        runtime.block_on(async {
            let shared = Arc::new(Shared::default());
            let (mut sender, ours) = tokio::io::duplex(64 * 1024);
            let serving = tokio::spawn({
                let shared = shared.clone();
                async move { talk(&shared, ours).await }
            });
            // the wallet: answers every request with its own body turned round
            let wallet = tokio::spawn({
                let shared = shared.clone();
                async move {
                    loop {
                        let event = held(&shared.wallet).next(Instant::now());
                        if let Some(Event::Request { id, body }) = event {
                            held(&shared.wallet).answer(id, format!("answer to {body}"), Instant::now());
                        }
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                }
            });
            let mut answered = 0usize;
            for n in 0..MAX_TURNS.saturating_add(2) {
                let body = format!("{{\"n\":{n}}}");
                if sender.write_all(&http::request("abc.onion", &body)).await.is_err() {
                    break;
                }
                let expected = http::answer(&format!("answer to {body}"));
                let mut got = vec![0u8; expected.len()];
                match tokio::time::timeout(Duration::from_secs(5), sender.read_exact(&mut got)).await {
                    Ok(Ok(_)) => {
                        assert_eq!(got, expected, "{n}");
                        answered = answered.saturating_add(1);
                    }
                    _ => break,
                }
            }
            // every one up to the bound, and none after it
            assert_eq!(answered, MAX_TURNS);
            assert!(tokio::time::timeout(Duration::from_secs(5), serving).await.is_ok());
            wallet.abort();
            let seen = held(&shared.seen).clone();
            assert_eq!(seen, Seen { taken: 2, ..Seen::default() });
        });
    }

    /// A sender that leaves takes its request along: its place is free and the
    /// owner is not asked for nobody.
    #[test]
    fn a_sender_that_left_is_not_waited_for() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let Ok(runtime) = runtime else {
            assert!(runtime.is_ok());
            return;
        };
        runtime.block_on(async {
            let shared = Arc::new(Shared::default());
            let (mut sender, ours) = tokio::io::duplex(64 * 1024);
            let serving = tokio::spawn({
                let shared = shared.clone();
                async move { talk(&shared, ours).await }
            });
            assert!(sender.write_all(&http::request("abc.onion", "{}")).await.is_ok());
            while held(&shared.wallet).waiting.is_empty() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!serving.is_finished(), "a sender that is there is waited for");
            drop(sender);
            assert!(tokio::time::timeout(Duration::from_secs(1), serving).await.is_ok());
            assert!(held(&shared.wallet).waiting.is_empty());
        });
    }

    /// What is not a wallet's request is refused, counted, and ends the
    /// connection; only its method is kept, and nothing reaches the wallet.
    #[test]
    fn what_is_not_a_wallets_request_is_refused_counted_and_goes_no_further() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let Ok(runtime) = runtime else {
            assert!(runtime.is_ok());
            return;
        };
        runtime.block_on(async {
            let shared = Arc::new(Shared::default());
            let (mut sender, ours) = tokio::io::duplex(64 * 1024);
            let serving = tokio::spawn({
                let shared = shared.clone();
                async move { talk(&shared, ours).await }
            });
            let knock = b"GET /secret-looking/path HTTP/1.1\r\nHost: x\r\nCookie: do-not-keep\r\nContent-Length: 0\r\n\r\n";
            assert!(sender.write_all(knock).await.is_ok());
            let mut got = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(5), sender.read_to_end(&mut got)).await;
            assert!(matches!(read, Ok(Ok(_))));
            assert_eq!(got, http::refusal(http::Bad::Other));
            assert!(tokio::time::timeout(Duration::from_secs(5), serving).await.is_ok());
            assert!(held(&shared.wallet).queued.is_empty());
            let seen = held(&shared.seen).clone();
            assert_eq!(seen, Seen { not_wallet: 1, last_line: "GET".into(), ..Seen::default() });
            assert!(!seen.words().contains("do-not-keep"));
            assert!(!seen.words().contains("secret-looking"));
            // and a connection that says nothing is counted as silent
            let (sender, ours) = tokio::io::duplex(1024);
            drop(sender);
            talk(&shared, ours).await;
            assert_eq!(held(&shared.seen).silent, 1);
        });
    }

    /// The count takes the place of the problem only while the address
    /// listens: a failure keeps its own words.
    #[test]
    fn the_count_is_said_only_while_the_address_listens() {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
            return;
        };
        let shared = Arc::new(Shared::default());
        held(&shared.seen).taken = 3;
        let state = |shared: &Arc<Shared>| handle(shared, &runtime, pipe::ASK_STATE, &[]).and_then(|(_, wire)| pipe::decode_state(&wire));
        shared.set(Phase::Failed, "Tor did not come up");
        assert_eq!(state(&shared).map(|s| s.problem), Some("Tor did not come up".to_string()));
        shared.set(Phase::Listening, "");
        assert_eq!(state(&shared).map(|s| s.problem), Some("came to the address: 3 handed to the wallet".to_string()));
    }

    /// Asks the wallet whose address key is `FLY_ASK_KEY` (64 hex digits)
    /// for its version through Tor, from a Tor of this test's own: whether
    /// an open wallet can be reached from outside its own process.
    #[test]
    #[ignore = "uses the Tor network"]
    fn ask_a_wallet_for_its_version_through_tor() -> TestResult {
        assert_eq!(std::env::var("FLY_ALLOW_TOR").as_deref(), Ok("1"));
        let hex = std::env::var("FLY_ASK_KEY").checked()?;
        let mut key = [0u8; 32];
        assert_eq!(hex.len(), 64);
        for (byte, pair) in key.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).checked()?, 16).checked()?;
        }
        println!("asking {}", onion_name(&key));
        let root = std::env::temp_dir().join(format!("fly-onion-ask-{}", std::process::id()));
        std::fs::create_dir_all(&root).checked()?;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().checked()?;
        let client = runtime.block_on(bring_up(&root.join("cache"), &root.join("state"), "")).checked()?;
        let body = r#"{"jsonrpc":"2.0","method":"check_version","id":1,"params":[]}"#;
        let mut reached = false;
        for attempt in 0..4 {
            let started = std::time::Instant::now();
            let outcome = runtime.block_on(post(client.clone(), key, body.to_string()));
            println!("ask {attempt}: {outcome:?} after {:?}", started.elapsed());
            if outcome.is_ok() {
                reached = true;
                break;
            }
        }
        assert!(reached, "the wallet was not reached");
        Ok(())
    }

    /// The wallet is opened, closed and opened again: the second run finds
    /// the Tor directory of the first and has to announce the address
    /// just the same.
    #[test]
    #[ignore = "uses the Tor network"]
    fn live_a_wallet_answers_itself_through_tor() -> TestResult {
        assert_eq!(std::env::var("FLY_ALLOW_TOR").as_deref(), Ok("1"));
        let _ = tls_provider().install_default();
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).checked()?;
        let public = tor_llcrypto::pk::ed25519::Keypair::from_bytes(&secret).verifying_key().to_bytes();
        let root = std::env::temp_dir().join(format!("fly-onion-live-{}", u64::from_le_bytes(secret.first_chunk::<8>().copied().checked()?)));
        std::fs::create_dir_all(&root).checked()?;
        let first = live_run(&root, secret, public)?;
        eprintln!("--- the same directory again");
        let second = live_run(&root, secret, public)?;
        eprintln!("announced in {first:?}, then in {second:?}");
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    /// Tor is reached through this test's own door, which is then shut: a real
    /// loss of Tor must be told as soon after the first sign of it as the
    /// clocks of `a_silent_tor_is_given_up_on_time_and_not_before` say, and
    /// the address must come back when the door is opened. `FLY_LIVE_RELAYS`
    /// names a file of "address:port fingerprint" lines of public relays.
    #[test]
    #[ignore = "uses the Tor network"]
    fn live_a_lost_tor_is_told_on_time_and_comes_back() -> TestResult {
        use std::sync::atomic::{AtomicBool, Ordering};
        assert_eq!(std::env::var("FLY_ALLOW_TOR").as_deref(), Ok("1"));
        let _ = tls_provider().install_default();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().checked()?;
        let open = Arc::new(AtomicBool::new(true));
        let mut bridges = String::new();
        for line in std::fs::read_to_string(std::env::var("FLY_LIVE_RELAYS").checked()?).checked()?.lines() {
            let (relay, fingerprint) = line.split_once(' ').checked()?;
            let door = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).checked()?;
            bridges.push_str(&format!("{} {fingerprint}\n", door.local_addr().checked()?));
            let (relay, open) = (relay.to_string(), open.clone());
            runtime.spawn(async move {
                while let Ok((mut near, _)) = door.accept().await {
                    if !open.load(Ordering::Acquire) { continue; }
                    let (relay, open) = (relay.clone(), open.clone());
                    tokio::spawn(async move {
                        let Ok(mut far) = tokio::net::TcpStream::connect(relay).await else { return };
                        let shut = async { while open.load(Ordering::Acquire) { tokio::time::sleep(Duration::from_millis(50)).await; } };
                        tokio::select! { _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}, () = shut => {} }
                    });
                }
            });
        }
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).checked()?;
        let public = tor_llcrypto::pk::ed25519::Keypair::from_bytes(&secret).verifying_key().to_bytes();
        let root = std::env::temp_dir().join(format!("fly-onion-lost-{}", std::process::id()));
        std::fs::create_dir_all(&root).checked()?;
        let shared = Arc::new(Shared::default());
        runtime.spawn(run(shared.clone(), Config { secret, public, data_dir: root.to_str().checked()?.to_string(), listen: true, tor_bridges: bridges }));
        let phase = || held(&shared.state).phase;
        let until = |what: &dyn Fn(Phase) -> bool, within: u64| -> Duration {
            let began = std::time::Instant::now();
            while !what(phase()) {
                assert!(began.elapsed() < Duration::from_secs(within), "{:?}", held(&shared.state));
                std::thread::sleep(Duration::from_millis(50));
            }
            began.elapsed()
        };
        eprintln!("listening after {:?}", until(&|p| p == Phase::Listening, 400));
        std::thread::sleep(Duration::from_secs(10));
        until(&|p| p == Phase::Listening, 60);
        open.store(false, Ordering::Release);
        eprintln!("the first sign of the loss after {:?}", until(&|p| p != Phase::Listening, 900));
        let told = until(&|p| p == Phase::Failed, 200);
        eprintln!("told {told:?} after the first sign");
        assert!(told.abs_diff(AWAY) < Duration::from_secs(2), "{told:?}");
        open.store(true, Ordering::Release);
        eprintln!("listening again after {:?}", until(&|p| p == Phase::Listening, 600));
        runtime.shutdown_timeout(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn what_an_earlier_run_left_of_the_service_is_dropped() -> TestResult {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let state = std::env::temp_dir().join(format!("fly-onion-forget-{}", u64::from_le_bytes(r)));
        std::fs::create_dir_all(state.join("hss").join("wallet")).checked()?;
        std::fs::write(state.join("hss").join("wallet").join("ipts.json"), b"{}").checked()?;
        std::fs::write(state.join("guards.json"), b"{}").checked()?;
        forget_service(&state);
        assert!(!state.join("hss").exists());
        // the rest of Tor's state stays
        assert!(state.join("guards.json").exists());
        // nothing to drop is no trouble
        forget_service(&state);
        let _ = std::fs::remove_dir_all(&state);
        Ok(())
    }

    fn encode(ticket: &[u8; 16], to: &[u8; 32], body: &str) -> TestResult<Vec<u8>> {
        Ok(pipe::encode_post(ticket, to, body).checked()?)
    }
}
