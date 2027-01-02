//! The chain process, as the payment core sees it.
//!
//! Like the transport, the chain layer is a process of its own, started
//! without being waited for and started again when it dies. Until it is
//! ready the core is told the truth: nothing is known about the chain, no
//! time is confirmed, the next step is unknown, a broadcast is unknown.
//! "Nothing new" is said only by a chain process that said it.
use fly_paycore_clock::LocalClock;
use crate::connection::{Route, Way};
use crate::transport::Phase;
use fly_paycore_bridge::chain_pipe::{Config, PipeChain, Starting};
use fly_paycore_bridge::chain_port::{bootstrap, kernel, ChainFeed, Level, OldOutputs, Posted, Status, Step, Tip, Unknown};
use fly_paycore_bridge::ports::{Broadcaster, ChainView, Clock, Kept, PaymentBasis, SigningWait};
use fly_paycore_wallet::{Broadcast, ChainState};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Longest wait for the chain process to report ready, in seconds.
const START_TIMEOUT_SECS: u32 = 180;
/// Longest wait for the answer to one call.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Release the temporary reader if the window running the Tor check disappears.
const TEMPORARY_SYNC_LEASE: Duration = Duration::from_secs(120);
/// Confirmations asked for while the chain layer cannot name its own number.
const DEFAULT_K_CONF: u64 = 10;

/// The chain program as the host was started with it.
#[derive(Clone)]
pub struct ChainProgram {
    /// The chain program.
    pub program: PathBuf,
    /// Peers or nodes the user named.
    pub peers: Vec<String>,
    /// Pause before a chain process that is down is started again.
    pub retry: Duration,
    /// The owner's connection: which of the things below may use Tor.
    pub tor_off: TorSwitch,
}

/// What the owner set about Tor, shared by everything the host starts
/// that uses Tor: the connection chosen, and how many times it and its
/// bridges were changed while the host runs (K201).
#[derive(Debug, Default)]
pub struct TorSet {
    /// Without a chosen route, in tests: Tor is off.
    off: bool,
    /// Grows with every change of the bridges the host is told of. The Tor
    /// of the address is started anew when it has moved.
    turn: std::sync::atomic::AtomicU64,
    /// The same for the Nostr helpers, whose route can change
    /// without the bridges and stay when the address's Tor does not.
    nostr_turn: std::sync::atomic::AtomicU64,
    /// Service and chain restarts differ when a temporary feed is promoted.
    chain_turn: std::sync::atomic::AtomicU64,
    /// Native applications use an explicit route independently of old switches.
    route: Mutex<Option<Route>>,
    /// Does not authorize transactions or any of the other network ports.
    temporary_sync: Mutex<Option<std::time::Instant>>,
    clock: LocalClock,
    /// The address listener's Tor has come up on the current bridges.
    up: std::sync::atomic::AtomicBool,
}

impl TorSet {
    pub(crate) fn managed(route: Route, clock: LocalClock) -> TorSwitch {
        Arc::new(Self { route: Mutex::new(Some(route)), clock, ..Self::default() })
    }

    pub(crate) fn route(&self) -> Option<Route> {
        self.route.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    // Service polling is frequent. Do not clone bridge lines or relay lists just to read one flag.
    pub(crate) fn service_choice(
        &self, select: fn(&Route) -> Option<crate::connection::ServiceChoice>,
    ) -> Option<crate::connection::ServiceChoice> {
        self.route.lock().unwrap_or_else(|error| error.into_inner()).as_ref().and_then(select)
    }

    pub(crate) fn way(&self) -> Option<Way> {
        self.route.lock().unwrap_or_else(|error| error.into_inner()).as_ref().map(|route| route.way)
    }

    /// Whether Tor has come up on the route as it is now.
    pub(crate) fn tor_up(&self) -> bool {
        self.up.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn set_tor_up(&self, up: bool) {
        self.up.store(up, std::sync::atomic::Ordering::SeqCst);
    }

    fn chain_turn(&self) -> u64 {
        self.chain_turn.load(std::sync::atomic::Ordering::SeqCst)
    }

    // Chain settings include the transaction route, even for a direct feed.
    // A temporary reader is launched with plain Tor posting configured but
    // both post methods remain gated until the permanent route is saved.
    pub(crate) fn keeps_chain(&self, next: &Route) -> bool {
        self.route().is_some_and(|old| {
            let same_way = old.way == next.way && old.way != Way::Pending;
            let promote = old.way == Way::Pending && self.temporary_sync()
                && !old.sync_over_tor && next.way == Way::Tor;
            (same_way || promote) && old.bridges == next.bridges
                && old.chain_sync_over_tor() == next.chain_sync_over_tor()
        })
    }

    pub(crate) fn replace_route(&self, route: Route) {
        self.install_route(route, Kept::default());
    }

    /// A helper named in `kept` was started with settings this
    /// route does not change: its turn stays, and it is not started anew.
    pub(crate) fn install_route(&self, route: Route, kept: Kept) {
        let mut current = self.route.lock().unwrap_or_else(|error| error.into_inner());
        let refresh = current.as_ref().is_some_and(|saved| route.refreshes_check_of(saved));
        *current = Some(route);
        if !refresh {
            if !kept.chain {
                self.chain_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            *self.temporary_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if !kept.onion {
                self.up.store(false, std::sync::atomic::Ordering::SeqCst);
                self.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            if !kept.nostr {
                self.nostr_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    pub(crate) fn temporary_sync(&self) -> bool {
        self.temporary_sync.lock().ok().and_then(|end| *end).is_some_and(|end| end > self.clock.now())
    }

    /// Return whether a lease was installed or removed, including a stale
    /// deadline whose chain worker may still be running.
    pub(crate) fn set_temporary_sync(&self, allow: bool) -> bool {
        let allow = allow && self.way() == Some(Way::Pending);
        // The UI can disappear while Android keeps the service alive.
        let mut end = self.temporary_sync.lock().unwrap_or_else(|e| e.into_inner());
        let was_allowed = end.is_some();
        *end = if allow {
            let Some(deadline) = self.clock.now().checked_add(TEMPORARY_SYNC_LEASE) else { return false };
            Some(deadline)
        } else {
            None
        };
        if was_allowed != allow {
            self.chain_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.nostr_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        was_allowed != allow
    }

    /// Only an explicit heartbeat from the running check may extend a live
    /// lease. A status poll, a late heartbeat or a new window cannot grant it.
    /// Keep the same lock order as install_route and leave both worker turns alone.
    pub(crate) fn renew_temporary_sync(&self) -> bool {
        let Ok(route) = self.route.lock() else { return false };
        if !route.as_ref().is_some_and(|r| r.way == Way::Pending) { return false; }
        let Ok(mut end) = self.temporary_sync.lock() else { return false };
        let now = self.clock.now();
        if !end.is_some_and(|deadline| deadline > now) { return false; }
        let Some(deadline) = now.checked_add(TEMPORARY_SYNC_LEASE) else { return false };
        *end = Some(deadline);
        true
    }

    fn payments_allowed(&self) -> bool {
        self.way() != Some(Way::Pending)
    }

    fn sync_allowed(&self) -> bool {
        self.payments_allowed() || self.temporary_sync()
    }

    pub(crate) fn onion_allowed(&self) -> bool {
        self.way().map_or(!self.off, Way::uses_tor)
    }

    pub(crate) fn bridge_text(&self) -> String {
        self.route().map_or_else(crate::tor_bridges::text, |route| route.bridges)
    }
}

/// The owner's Tor settings, one for the whole host.
pub type TorSwitch = Arc<TorSet>;

/// Settings without a chosen route, for tests.
pub fn tor_switch(off: bool) -> TorSwitch {
    Arc::new(TorSet { off, ..TorSet::default() })
}

/// Whether nothing here uses Tor now.
pub fn tor_is_off(switch: &TorSwitch) -> bool {
    switch.way().map_or(switch.off, |way| !way.uses_tor())
}

/// K201: which change of the bridges is the latest. A process started
/// under an earlier one runs on lines the owner has since replaced.
pub fn bridges_turn(switch: &TorSwitch) -> u64 {
    switch.turn.load(std::sync::atomic::Ordering::SeqCst)
}

/// Which change of the Nostr route is the latest. It moves with
/// the bridges and with every setting a Nostr helper is started with.
pub(crate) fn nostr_turn(switch: &TorSwitch) -> u64 {
    switch.nostr_turn.load(std::sync::atomic::Ordering::SeqCst)
}

/// The chain program together with what the open profile adds.
#[derive(Clone)]
pub struct ChainLauncher {
    /// The chain program.
    pub program: PathBuf,
    /// Peers or nodes the user named.
    pub peers: Vec<String>,
    /// Directory for the chain process's own files.
    pub data_dir: String,
    pub(crate) own_point: Option<Arc<crate::own_point::OwnPoint>>,
    /// The chain: 1 main, 2 test, 3 automated tests.
    pub network: u8,
    /// Hash of the genesis block the journal is bound to.
    pub genesis: [u8; 32],
    /// Pause before a chain process that is down is started again.
    pub retry: Duration,
    /// The owner's connection: which of the things below may use Tor.
    pub tor_off: TorSwitch,
    /// The clocks the pauses go by.
    pub clock: LocalClock,
}

impl ChainLauncher {
    fn starting_digest(&self) -> Result<Option<[u8; 32]>, String> {
        if bootstrap::selected(Path::new(&self.data_dir), self.network).map_err(|e| e.to_string())? {
            return Ok(None);
        }
        self.own_point.as_ref().map_or(Ok(None), |point| point.approved_digest())
            .map_err(|_| crate::own_point::REFUSED.to_owned())
    }
}

/// The state of the chain process as last seen by the worker.
#[derive(Clone, Debug, Default)]
pub struct ChainReport {
    /// What the process is doing.
    pub phase: Phase,
    /// Why it is down, if it is.
    pub error: Option<String>,
    /// What the running chain layer says is in its way, if anything.
    pub problem: Option<String>,
    /// How many times a process has been started for this profile session.
    pub starts: u32,
    /// How many times in a row the process failed to start or stopped early.
    pub failures: u32,
}

/// Said when the chain process was let go because it did not answer a
/// request in time. The window knows these words.
pub const CHAIN_SILENT: &str = "the chain process did not answer in time";

/// The longest pause before a failed chain process is started again.
const LONGEST_PAUSE: Duration = Duration::from_secs(300);
/// A process that worked this long before it stopped did not fail to start.
pub(crate) const STEADY: Duration = Duration::from_secs(300);

/// The pause before the next start: the set one after the first failure,
/// doubled with every further one in a row, and no longer than `longest`
/// unless the set pause itself is longer.
pub(crate) fn pause(retry: Duration, failures: u32, longest: Duration) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    retry.saturating_mul(2u32.saturating_pow(doublings)).min(longest.max(retry))
}

/// Shared between the worker, which writes it, and the interface's thread.
pub type SharedChainReport = Arc<Mutex<ChainReport>>;

/// Changes the report of the chain or of the transport. A report is only
/// shown, so one left by a thread that panicked holding it is still used.
pub(crate) fn update<T>(report: &Mutex<T>, change: impl FnOnce(&mut T)) {
    let mut slot = match report.lock() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    change(&mut slot);
}

enum Stage {
    Starting(Starting),
    Ready(PipeChain, Instant),
    Down(Instant),
}

/// The chain process of one unlocked profile.
pub struct HostChain {
    clock: LocalClock,
    launcher: ChainLauncher,
    stage: Stage,
    report: SharedChainReport,
    /// The change of the bridges the running process was started under (K201).
    turn: u64,
    problem_due: bool,
    /// Failures in a row; they lengthen the pause before the next start.
    failures: u32,
}

impl HostChain {
    /// Start the chain process without waiting for it.
    pub fn start(launcher: ChainLauncher, report: SharedChainReport) -> HostChain {
        update(&report, |r| *r = ChainReport::default());
        let mut chain = HostChain {
            stage: Stage::Down(launcher.clock.now()),
            clock: launcher.clock.clone(),
            launcher,
            report,
            turn: 0,
            problem_due: false,
            failures: 0,
        };
        chain.launch();
        chain
    }

    fn launch(&mut self) {
        self.problem_due = false;
        // a process is told of the connection at its start; another connection is another process
        let route = self.launcher.tor_off.route();
        let tor_off = route.as_ref().map_or_else(
            || tor_is_off(&self.launcher.tor_off), |selected| selected.way == Way::Direct,
        );
        self.turn = self.launcher.tor_off.chain_turn();
        if !self.launcher.tor_off.sync_allowed() {
            self.down("a network connection has not been selected".into());
            return;
        }
        let own_point_digest = match self.launcher.starting_digest() {
            Ok(digest) => digest,
            Err(why) => {
                self.down(why);
                return;
            }
        };
        let config = Config {
            network: self.launcher.network,
            genesis: self.launcher.genesis,
            own_point_digest,
            data_dir: self.launcher.data_dir.clone(),
            peers: self.launcher.peers.clone(),
            start_timeout_secs: START_TIMEOUT_SECS,
            tor_off,
            // read at every start: a change is taken up when the process is next started
            sync_over_tor: route.as_ref().is_some_and(crate::connection::Route::chain_sync_over_tor),
            tor_bridges: route.map_or_else(crate::tor_bridges::text, |selected| selected.bridges),
        };
        match PipeChain::spawn_begin(&self.launcher.program, &config, CALL_TIMEOUT) {
            Ok(starting) => {
                self.stage = Stage::Starting(starting);
                update(&self.report, |r| {
                    r.phase = Phase::Starting;
                    r.error = None;
                    r.problem = None;
                    r.starts = r.starts.saturating_add(1);
                });
            }
            Err(why) => self.fail(why, None),
        }
    }

    /// The process did not start, or stopped by itself after `lived`.
    fn fail(&mut self, why: String, lived: Option<Duration>) {
        if lived.is_some_and(|lived| lived >= STEADY) {
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        let failures = self.failures;
        self.down(why);
        update(&self.report, |r| r.failures = failures);
    }

    fn down(&mut self, why: String) {
        // whatever was there is dropped here, and its process with it
        self.stage = Stage::Down(self.clock.now());
        update(&self.report, |r| {
            r.phase = Phase::Down;
            r.error = Some(why.chars().take(200).collect());
            r.problem = None;
        });
    }

    /// Move the state on and return the chain process if it can be asked.
    fn live(&mut self) -> Option<&mut PipeChain> {
        if !self.launcher.tor_off.sync_allowed() {
            if !matches!(self.stage, Stage::Down(_)) {
                self.down("a network connection has not been selected".into());
            }
            return None;
        }
        // K201: the bridges were changed - the process that runs on the old
        // lines is let go and one is started at once on the new. With Tor
        // switched off too: the lines it starts with are the ones its Tor
        // would use if the switch were moved back.
        if self.launcher.tor_off.chain_turn() != self.turn {
            // the old one first, to its end: two at once would contend for
            // the same files, and the new one would be the one to lose
            self.stage = Stage::Down(self.clock.now());
            // A new route is a new start: earlier failures do not count against it.
            self.failures = 0;
            update(&self.report, |r| r.failures = 0);
            self.launch();
        }
        match &mut self.stage {
            Stage::Starting(starting) => match starting.poll() {
                None => {}
                Some(Ok(chain)) => {
                    self.stage = Stage::Ready(chain, self.clock.now());
                    update(&self.report, |r| r.phase = Phase::Ready);
                }
                Some(Err(why)) => self.fail(why, None),
            },
            Stage::Ready(chain, since) => {
                if !chain.alive() {
                    let lived = self.clock.since(*since);
                    let why = if chain.went_silent() { CHAIN_SILENT } else { "the chain process stopped" };
                    self.fail(why.to_string(), Some(lived));
                }
            }
            Stage::Down(since) => {
                if self.clock.since(*since) >= pause(self.launcher.retry, self.failures, LONGEST_PAUSE) {
                    self.launch();
                }
            }
        }
        match &mut self.stage {
            Stage::Ready(chain, _) => Some(chain),
            _ => None,
        }
    }
}

impl Drop for HostChain {
    fn drop(&mut self) {
        update(&self.report, |r| *r = ChainReport::default());
    }
}

// Lists of remote sources belong to versions 1 and 2 of the exchange, whose
// points are no longer accepted. Version 3 has one source named by the owner
// (`receive_from`), whose address the chain worker checks itself, and those
// named in the program, which are only switched on and off (`receive_listed`).
fn gszkr_request_allowed(request: &serde_json::Value) -> bool {
    use serde_json::Value;
    if request.get("sources").is_some_and(|s| !s.as_array().is_some_and(Vec::is_empty)) {
        return false;
    }
    if request.get("receive_from").is_some_and(|from| !from.is_string() || request.get("mode").is_some()) {
        return false;
    }
    if request.get("receive_listed").is_some_and(|on| !on.is_boolean() || request.get("mode").is_some()) {
        return false;
    }
    match request.get("mode") {
        None => request.get("listen").is_none(),
        Some(mode) => match mode.as_str() {
            Some("local" | "lan") => request.get("listen").is_none(),
            Some("share") => request.get("listen").and_then(Value::as_str).is_some(),
            _ => false,
        },
    }
}

/// The peer panel also accepts edits and replacement requests. During a Tor
/// check only forward the two known report formats, including the wallet
/// cursor supplied by the bridge. Future control fields must opt in.
fn temporary_sync_report(request: &str) -> bool {
    use serde_json::Value;
    let Ok(Value::Object(fields)) = serde_json::from_str(request) else { return false };
    match fields.get("action").and_then(Value::as_str) {
        Some("status") => fields.keys().all(|k| matches!(k.as_str(), "action" | "wallet_ready_at" | "peer_addresses")),
        Some("peers") => fields.get("replace") == Some(&Value::Bool(false))
            && fields.keys().all(|k| matches!(k.as_str(), "action" | "replace" | "reveal" | "min_kib" | "max_ms")),
        _ => false,
    }
}

impl ChainFeed for HostChain {
    fn suspend_network(&mut self) {
        self.down("the network connection is changing".into());
    }
    fn status(&mut self) -> Option<Status> {
        self.live()?.status()
    }
    fn next(&mut self, at: Option<Tip>) -> Result<Step, Unknown> {
        let Some(chain) = self.live() else {
            return Err(Unknown);
        };
        let step = chain.next(at);
        // once a round, when there is nothing more to take: how is it going
        if !matches!(step, Ok(Step::Block(_))) {
            let problem = chain.problem();
            update(&self.report, |r| r.problem = problem);
        }
        step
    }
    fn next_in_slice(&mut self, at: Option<Tip>, budget: Duration) -> Result<Option<Step>, Unknown> {
        let clock = self.clock.clone();
        let started = clock.now();
        let problem_due = self.problem_due;
        let report = self.report.clone();
        let chain = self.live().ok_or(Unknown)?;
        let remaining = || budget.saturating_sub(clock.since(started));
        if problem_due {
            let Some(problem) = chain.problem_in_slice(remaining()) else { return Ok(None) };
            update(&report, |r| r.problem = problem);
        }
        let step = chain.next_in_slice(at, remaining());
        self.problem_due = !matches!(step, Ok(None | Some(Step::Block(_))));
        step
    }
    fn post(&mut self, tx: &[u8]) -> Posted {
        if !self.launcher.tor_off.payments_allowed() { return Posted::Unknown; }
        match self.live() {
            Some(chain) => chain.post(tx),
            None => Posted::Unknown,
        }
    }
    fn problem(&mut self) -> Option<String> {
        self.live()?.problem()
    }
    fn old_outputs(&mut self, piece: u64) -> Result<OldOutputs, Unknown> {
        self.live().ok_or(Unknown)?.old_outputs(piece)
    }
    fn old_outputs_since(&mut self, piece: u64, since: Tip) -> Result<OldOutputs, Unknown> {
        self.live().ok_or(Unknown)?.old_outputs_since(piece, since)
    }
    fn old_outputs_in_slice(&mut self, piece: u64, since: Option<Tip>, budget: Duration) -> Result<Option<OldOutputs>, Unknown> {
        let clock = self.clock.clone();
        let began = clock.now();
        self.live().ok_or(Unknown)?.old_outputs_in_slice(piece, since, budget.saturating_sub(clock.since(began)))
    }
    fn old_outputs_quick_in_slice(&mut self, piece: u64, budget: Duration) -> Result<Option<OldOutputs>, Unknown> {
        let clock = self.clock.clone();
        let began = clock.now();
        self.live().ok_or(Unknown)?.old_outputs_quick_in_slice(piece, budget.saturating_sub(clock.since(began)))
    }
    fn old_outputs_quick(&mut self, piece: u64) -> Result<OldOutputs, Unknown> {
        self.live().ok_or(Unknown)?.old_outputs_quick(piece)
    }
    fn historical_kernel(&mut self, query: fly_paycore_bridge::chain_port::kernel::Query) -> Result<fly_paycore_bridge::chain_port::kernel::Answer, Unknown> {
        if !self.launcher.tor_off.payments_allowed() { return Err(Unknown); }
        self.live().ok_or(Unknown)?.historical_kernel(query)
    }
    fn historical_kernel_in_slice(&mut self, query: kernel::Query, budget: Duration) -> Result<Option<kernel::Answer>, Unknown> {
        if !self.launcher.tor_off.payments_allowed() { return Err(Unknown); }
        let clock = self.clock.clone();
        let began = clock.now();
        self.live().ok_or(Unknown)?.historical_kernel_in_slice(query, budget.saturating_sub(clock.since(began)))
    }
    fn release_old_cache_in_slice(&mut self, budget: Duration) -> Option<bool> {
        let clock = self.clock.clone();
        let began = clock.now();
        match self.live() {
            Some(chain) => chain.release_old_cache_in_slice(budget.saturating_sub(clock.since(began))),
            None => Some(false),
        }
    }
    fn point(&mut self) -> Result<Vec<u8>, String> {
        if !self.launcher.tor_off.payments_allowed() { return Err(NO_CHAIN_NOW.into()); }
        match self.live() {
            Some(chain) => chain.point(),
            None => Err(NO_CHAIN_NOW.to_string()),
        }
    }
    fn checkpoint_control(&mut self, request: &str) -> Result<String, String> {
        let control = serde_json::from_str::<serde_json::Value>(request).ok();
        let action = control.as_ref().and_then(|v| v.get("action")?.as_str());
        if action == Some("gszkr") && !control.as_ref().is_some_and(gszkr_request_allowed) {
            return Err("GSZKR checkpoint downloads are disabled".into());
        }
        if action == Some("tx_observation") {
            // This optional report must never start or reconnect a worker
            // or consult a worker from the previous route.
            let route = &self.launcher.tor_off;
            if route.payments_allowed() && route.chain_turn() == self.turn {
                if let Stage::Ready(chain, _) = &mut self.stage {
                    return chain.checkpoint_control(request);
                }
            }
            return Err(NO_CHAIN_NOW.into());
        }
        if !self.launcher.tor_off.payments_allowed()
            && request != r#"{"action":"old_search_committed"}"#
            && !temporary_sync_report(request)
        {
            return Err(NO_CHAIN_NOW.into());
        }
        // live() rechecks the temporary deadline and drops an expired reader.
        self.live().ok_or_else(|| NO_CHAIN_NOW.to_string())?.checkpoint_control(request)
    }
}

/// Said about a starting point when the chain process is not running.
pub const NO_CHAIN_NOW: &str = "the chain process is not running now";

/// One chain process behind the four ports the bridge has for the chain.
/// Every answer is asked for when it is needed; nothing is remembered from
/// an earlier answer, so a chain layer that has lowered its verdict is
/// believed at once.
#[derive(Clone)]
pub struct Link(Rc<RefCell<HostChain>>);

impl Link {
    /// Start the chain process for a profile.
    pub fn start(launcher: ChainLauncher, report: SharedChainReport) -> Link {
        Link(Rc::new(RefCell::new(HostChain::start(launcher, report))))
    }
    fn now(&self) -> Option<Status> {
        self.0.try_borrow_mut().ok()?.status()
    }
    fn payments_allowed(&self) -> bool {
        self.0.try_borrow().is_ok_and(|chain| chain.launcher.tor_off.payments_allowed())
    }
}

impl ChainFeed for Link {
    fn suspend_network(&mut self) {
        self.0.borrow_mut().suspend_network();
    }
    fn status(&mut self) -> Option<Status> {
        self.now()
    }
    fn next(&mut self, at: Option<Tip>) -> Result<Step, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.next(at)
    }
    fn next_in_slice(&mut self, at: Option<Tip>, budget: Duration) -> Result<Option<Step>, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.next_in_slice(at, budget)
    }
    fn post(&mut self, tx: &[u8]) -> Posted {
        match self.0.try_borrow_mut() {
            Ok(mut chain) => chain.post(tx),
            Err(_) => Posted::Unknown,
        }
    }
    fn problem(&mut self) -> Option<String> {
        self.0.try_borrow_mut().ok()?.problem()
    }
    fn old_outputs(&mut self, piece: u64) -> Result<OldOutputs, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.old_outputs(piece)
    }
    fn old_outputs_since(&mut self, piece: u64, since: Tip) -> Result<OldOutputs, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.old_outputs_since(piece, since)
    }
    fn old_outputs_in_slice(&mut self, piece: u64, since: Option<Tip>, budget: Duration) -> Result<Option<OldOutputs>, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.old_outputs_in_slice(piece, since, budget)
    }
    fn old_outputs_quick_in_slice(&mut self, piece: u64, budget: Duration) -> Result<Option<OldOutputs>, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.old_outputs_quick_in_slice(piece, budget)
    }
    fn old_outputs_quick(&mut self, piece: u64) -> Result<OldOutputs, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.old_outputs_quick(piece)
    }
    fn historical_kernel(&mut self, query: fly_paycore_bridge::chain_port::kernel::Query) -> Result<fly_paycore_bridge::chain_port::kernel::Answer, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.historical_kernel(query)
    }
    fn historical_kernel_in_slice(&mut self, query: kernel::Query, budget: Duration) -> Result<Option<kernel::Answer>, Unknown> {
        self.0.try_borrow_mut().map_err(|_| Unknown)?.historical_kernel_in_slice(query, budget)
    }
    fn release_old_cache_in_slice(&mut self, budget: Duration) -> Option<bool> {
        match self.0.try_borrow_mut() {
            Ok(mut chain) => chain.release_old_cache_in_slice(budget),
            Err(_) => Some(false),
        }
    }
    fn point(&mut self) -> Result<Vec<u8>, String> {
        match self.0.try_borrow_mut() {
            Ok(mut chain) => chain.point(),
            Err(_) => Err(NO_CHAIN_NOW.to_string()),
        }
    }
    fn checkpoint_control(&mut self, request: &str) -> Result<String, String> {
        self.0.try_borrow_mut().map_err(|_| NO_CHAIN_NOW.to_string())?.checkpoint_control(request)
    }
}

impl Broadcaster for Link {
    fn post_tx(&mut self, tx: &[u8]) -> Broadcast {
        match self.post(tx) {
            Posted::Accepted => Broadcast::Accepted,
            Posted::Rejected => Broadcast::Rejected,
            Posted::Unknown => Broadcast::Unknown,
        }
    }
}

impl Clock for Link {
    fn confirmed_time(&self) -> Option<u64> {
        self.now()?.confirmed_time
    }
}

/// A chain with a verdict that nothing still has to confirm.
fn known_chain(status: &Status) -> bool {
    !status.provisional && matches!(status.level, Level::AtTip | Level::Behind)
}

fn payment_state(status: &Status) -> ChainState {
    match status.level {
        // "at the tip" counts only for a layer that has selected a tip
        // by its acceptance rules and vouches for what the tip stands
        // on; one that merely follows a source, or follows from a
        // point nobody vouches for, keeps every status preliminary
        Level::AtTip if status.selected.is_some() && !status.provisional => ChainState::AtTip,
        Level::AtTip | Level::Behind => ChainState::Behind,
        Level::Unknown | Level::WaypointConflict => ChainState::Unknown,
    }
}

impl ChainView for Link {
    fn draft_allowed(&self) -> bool {
        // A missing quorum can delay signing while a checked local wallet
        // still prepares a manual draft. No such allowance for unverified history.
        self.now().as_ref().is_some_and(known_chain)
    }
    fn unattended_receive_allowed(&self) -> bool {
        if !self.payments_allowed() { return false; }
        let status = self.now();
        if status.as_ref().is_some_and(|s| s.provisional) { return false; }
        match status.map(|s| s.level) {
            Some(Level::WaypointConflict) => return false,
            Some(Level::AtTip | Level::Behind) => return true,
            Some(Level::Unknown) | None => {}
        }
        self.0.try_borrow().is_ok_and(|chain|
            fly_paycore_bridge::chain_port::bootstrap::no_waypoint(std::path::Path::new(&chain.launcher.data_dir)))
    }
    fn payout_receive_allowed(&self) -> bool {
        self.payments_allowed() && self.draft_allowed()
    }
    fn payment_basis(&self) -> PaymentBasis {
        let network_pending = !self.payments_allowed();
        match self.now() {
            Some(status) => PaymentBasis {
                state: payment_state(&status),
                selected: status.selected.map(|tip| (tip.height, tip.hash)),
                confirmed_time: status.confirmed_time,
                k_conf: if status.k_conf > 0 { status.k_conf } else { DEFAULT_K_CONF },
                signing_block: match status.level {
                    _ if network_pending => Some(SigningWait::Connection),
                    Level::WaypointConflict => Some(SigningWait::Comparison),
                    _ if status.provisional => Some(SigningWait::Preliminary),
                    Level::AtTip if status.confirmed_time.is_none() => Some(SigningWait::Time),
                    Level::Unknown => Some(SigningWait::CatchUp),
                    _ => None,
                },
            },
            None => PaymentBasis { state: ChainState::Unknown, selected: None, confirmed_time: None, k_conf: DEFAULT_K_CONF, signing_block: None },
        }
    }
    fn k_conf(&self) -> u64 {
        // never fewer than the layer asks for, and never none
        self.now().map(|s| s.k_conf).filter(|k| *k > 0).unwrap_or(DEFAULT_K_CONF)
    }
    fn rangeproofs_authenticated(&self) -> bool {
        self.now().is_some_and(|s| s.rangeproofs_authenticated)
    }
}


#[cfg(test)]
mod process_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn a_payout_needs_a_chain_that_is_known_and_not_provisional() {
        for level in [Level::AtTip, Level::Behind, Level::Unknown, Level::WaypointConflict] {
            for provisional in [false, true] {
                let status = Status { level, tip: None, selected: None, confirmed_time: None, k_conf: 0,
                    rangeproofs_authenticated: true, provisional };
                assert_eq!(known_chain(&status), !provisional && matches!(level, Level::AtTip | Level::Behind), "{status:?}");
            }
        }
    }

    #[test]
    fn gszkr_rejects_legacy_downloads_even_in_share_mode() {
        use serde_json::json;
        for request in [
            json!({"action":"gszkr"}),
            json!({"action":"gszkr","keep_lan":"127.0.0.1:2456"}),
            json!({"action":"gszkr","mode":"local","sources":[]}),
            json!({"action":"gszkr","mode":"lan"}),
            json!({"action":"gszkr","receive_from":"127.0.0.1:2456"}),
            json!({"action":"gszkr","receive_from":""}),
            json!({"action":"gszkr","receive_listed":false}),
            json!({"action":"gszkr","mode":"share","sources":[],"listen":"127.0.0.1:2456"}),
        ] {
            assert!(gszkr_request_allowed(&request));
        }
        for request in [
            json!({"action":"gszkr","receive_from":7}),
            json!({"action":"gszkr","receive_listed":"off"}),
            json!({"action":"gszkr","receive_listed":true,"mode":"local"}),
            json!({"action":"gszkr","receive_from":"127.0.0.1:2456","mode":"local"}),
            json!({"action":"gszkr","mode":"receive","sources":[]}),
            json!({"action":"gszkr","mode":"receive","sources":["127.0.0.1:2456"]}),
            json!({"action":"gszkr","mode":"share","listen":"127.0.0.1:2456","sources":["dns:points.example:19451"]}),
            json!({"action":"gszkr","mode":"share","listen":"127.0.0.1:2456","sources":null}),
        ] {
            assert!(!gszkr_request_allowed(&request));
        }
    }

    /// With no chain process to ask, every answer is the cautious one:
    /// the state is unknown, no time is confirmed, no tip is selected, the
    /// next step is unknown and so is the fate of a broadcast. "Nothing
    /// new" and "accepted" are never said for a process that did not say
    /// them.
    #[test]
    fn a_chain_that_is_not_there_is_never_spoken_for() -> TestResult {
        let report = SharedChainReport::default();
        let switch = TorSwitch::default();
        let launcher = ChainLauncher {
            clock: fly_paycore_clock::LocalClock::system(),
            program: std::env::temp_dir().join("no-such-chain-program"),
            peers: Vec::new(),
            data_dir: String::new(),
            own_point: None,
            network: 3,
            genesis: [7; 32],
            retry: Duration::from_secs(3600),
            tor_off: switch.clone(),
        };
        let mut link = Link::start(launcher, report.clone());
        let seen = |r: &SharedChainReport| r.lock().map(|report| report.clone()).checked();
        assert_eq!((seen(&report)?.phase, seen(&report)?.starts), (Phase::Down, 0));
        assert_eq!(seen(&report)?.failures, 1, "a program that cannot be started is a failure");
        let half = Duration::from_secs(30);
        assert_eq!(
            [1, 2, 3, 4, 5, 40].map(|n| pause(half, n, LONGEST_PAUSE).as_secs()), [30, 60, 120, 240, 300, 300],
            "each failure in a row doubles the pause, up to five minutes",
        );
        assert_eq!(pause(Duration::from_secs(3600), 3, LONGEST_PAUSE).as_secs(), 3600, "a longer set pause is kept");
        assert_eq!(seen(&report)?.error.as_deref(), Some("the chain process could not be started"));
        assert!(link.status().is_none());
        assert!(matches!(link.next(None), Err(Unknown)));
        let at = Tip { height: 5, hash: [5; 32] };
        assert!(matches!(link.next(Some(at)), Err(Unknown)));
        assert!(matches!(link.post(b"tx"), Posted::Unknown));
        assert!(matches!(link.post_tx(b"tx"), Broadcast::Unknown));
        assert!(link.problem().is_none());
        assert!(matches!(link.old_outputs(0), Err(Unknown)), "no chain process, no \"there are none\"");
        let basis = link.payment_basis();
        assert!(matches!(basis.state, ChainState::Unknown));
        assert_eq!((link.confirmed_time(), basis.confirmed_time, basis.selected), (None, None, None));
        assert!(!link.rangeproofs_authenticated());
        assert_eq!(link.k_conf(), DEFAULT_K_CONF);
        // not started again before its pause is over
        assert_eq!(seen(&report)?.starts, 0);
        // the owner changes the route: started at once, and counted anew
        link.0.borrow_mut().failures = 5;
        switch.chain_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(link.status().is_none());
        assert_eq!(seen(&report)?.failures, 1, "failures of the former route are not counted against the new one");
        drop(link);
        assert_eq!(seen(&report)?.phase, Phase::None);
        assert!(seen(&report)?.error.is_none());
        Ok(())
    }

    /// A route change moves the turn of the helpers it names and
    /// of no other; the same route again moves none. A check refresh moves
    /// none whatever is named, and a replaced route moves them all.
    #[test]
    fn a_route_change_turns_only_the_helpers_it_names() -> TestResult {
        let all = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
            nostr: true, onion: true, board: true, exchange: true };
        let turns = |gate: &TorSwitch| (gate.chain_turn(), bridges_turn(gate), nostr_turn(gate), gate.tor_up());
        let gate = TorSet::managed(Route::direct(1, 10, false).checked()?, fly_paycore_clock::LocalClock::system());
        gate.set_tor_up(true);
        let (chain, onion, nostr, _) = turns(&gate);
        gate.install_route(Route::direct(2, 20, false).checked()?, all);
        assert_eq!(turns(&gate), (chain, onion, nostr, true), "a repeated setting restarts a helper");
        gate.install_route(Route::direct(3, 30, false).checked()?, Kept { nostr: false, ..all });
        assert_eq!(turns(&gate), (chain, onion, nostr.wrapping_add(1), true), "only the Nostr helpers");
        gate.install_route(Route::direct(4, 40, false).checked()?, Kept { onion: false, ..all });
        assert_eq!(turns(&gate), (chain, onion.wrapping_add(1), nostr.wrapping_add(1), false), "only the Tor of the address");
        gate.set_tor_up(true);
        gate.install_route(Route::direct(5, 50, false).checked()?, Kept { chain: false, ..all });
        assert_eq!(turns(&gate), (chain.wrapping_add(1), onion.wrapping_add(1), nostr.wrapping_add(1), true), "only the chain");
        for other in [Kept { board: false, ..all }, Kept { exchange: false, ..all }, Kept { glaux: false, ..all }] {
            gate.install_route(Route::direct(6, 60, false).checked()?, other);
            assert_eq!(turns(&gate), (chain.wrapping_add(1), onion.wrapping_add(1), nostr.wrapping_add(1), true), "{other:?}");
        }
        gate.replace_route(Route::pending(7));
        assert_eq!(turns(&gate), (chain.wrapping_add(2), onion.wrapping_add(2), nostr.wrapping_add(2), false), "no route: all of them");
        Ok(())
    }

    #[test]
    fn only_matching_chain_settings_can_keep_the_worker() -> TestResult {
        let gate = TorSet::managed(Route::pending(0), fly_paycore_clock::LocalClock::system());
        let mixed = Route::tor(Way::Tor, String::new(), 1, None).checked()?;
        let direct = Route::direct(2, 1, false).checked()?;
        assert!(!gate.keeps_chain(&mixed));
        gate.set_temporary_sync(true);
        assert!(gate.keeps_chain(&mixed));
        assert!(!gate.keeps_chain(&mixed.with_sync_over_tor(2, true)));
        assert!(!gate.keeps_chain(&direct));
        assert!(!gate.keeps_chain(&Route::pending(2)));
        *gate.temporary_sync.lock().checked()? = Some(Instant::now());
        assert!(!gate.keeps_chain(&mixed));
        gate.replace_route(mixed.clone());
        assert!(!gate.keeps_chain(&direct));
        assert!(!gate.keeps_chain(&mixed.with_sync_over_tor(3, true)));
        assert!(gate.keeps_chain(&mixed));
        let mut changed = mixed;
        changed.bridges = "different bridge".into();
        assert!(!gate.keeps_chain(&changed));
        Ok(())
    }

    /// The leave to follow the chain before a way is chosen ends by itself
    /// after two minutes; each word from the window begins them anew.
    #[test]
    fn a_temporary_reader_lives_two_minutes_from_the_last_word() -> TestResult {
        let hands = fly_paycore_clock::FakeClock::new();
        let gate = TorSet::managed(Route::pending(0), hands.clock());
        gate.set_temporary_sync(true);
        hands.advance(Duration::from_secs(119));
        hands.set_wall(std::time::SystemTime::UNIX_EPOCH);
        assert!(gate.sync_allowed() && gate.renew_temporary_sync());
        hands.advance(Duration::from_secs(119));
        assert!(gate.sync_allowed());
        hands.advance(Duration::from_secs(1));
        assert!(!gate.sync_allowed() && !gate.renew_temporary_sync());
        Ok(())
    }

    /// The same pauses for the chain program as for Tor, but up to five minutes.
    #[test]
    fn a_fallen_chain_program_is_replaced_after_its_pause_and_not_before() -> TestResult {
        let hands = fly_paycore_clock::FakeClock::new();
        let report = SharedChainReport::default();
        let launcher = ChainLauncher {
            clock: hands.clock(),
            program: std::env::temp_dir().join("no-such-chain-program"),
            peers: Vec::new(),
            data_dir: String::new(),
            own_point: None,
            network: 3,
            genesis: [7; 32],
            retry: Duration::from_secs(30),
            tor_off: TorSwitch::default(),
        };
        let mut chain = HostChain::start(launcher, report);
        for (failures, pause) in (1..).zip([30, 60, 120, 240, 300, 300]) {
            hands.advance(Duration::from_secs(pause - 1));
            assert!(chain.live().is_none());
            assert_eq!(chain.failures, failures, "before the {pause} seconds were over");
            hands.advance(Duration::from_secs(1));
            assert!(chain.live().is_none());
            assert_eq!(chain.failures, failures + 1, "after {pause} seconds");
        }
        Ok(())
    }

    #[test]
    fn temporary_sync_heartbeat_never_grants_or_restarts_a_reader() -> TestResult {
        let gate = TorSet::managed(Route::pending_answered(3), fly_paycore_clock::LocalClock::system());
        assert!(!gate.renew_temporary_sync());
        gate.set_temporary_sync(true);
        let turns = (gate.chain_turn(), bridges_turn(&gate));
        let prior = Instant::now() + Duration::from_secs(30);
        *gate.temporary_sync.lock().checked()? = Some(prior);
        assert!(gate.temporary_sync());
        assert_eq!(*gate.temporary_sync.lock().checked()?, Some(prior));
        assert!(gate.renew_temporary_sync());
        assert!((*gate.temporary_sync.lock().checked()?).is_some_and(|end| end > prior));
        assert_eq!((gate.chain_turn(), bridges_turn(&gate)), turns);
        assert!(gate.sync_allowed());
        assert!(!gate.payments_allowed() && !gate.onion_allowed());
        *gate.temporary_sync.lock().checked()? = Some(Instant::now());
        assert!(!gate.renew_temporary_sync());
        assert!(!gate.sync_allowed());
        gate.set_temporary_sync(false);
        assert!(!gate.renew_temporary_sync());
        gate.replace_route(Route::tor(Way::Tor, String::new(), 4, None).checked()?);
        assert!(!gate.renew_temporary_sync());
        Ok(())
    }

    #[test]
    fn an_explicit_genesis_choice_does_not_read_the_unused_owned_point() -> TestResult {
        let root = tempfile::tempdir().checked()?;
        let profile = root.path().join("profile");
        let secrets = crate::profile::Secrets {
            network: crate::Network::Automated,
            seed: zeroize::Zeroizing::new(Vec::new()),
            root: zeroize::Zeroizing::new([0; 32]),
            guard_wrap: zeroize::Zeroizing::new([7; 32]),
            instance: [1; 16],
            account: 0,
            backup_pending: false,
        };
        let data = crate::session::chain_dir(&profile, &secrets.instance);
        std::fs::create_dir_all(&data).checked()?;
        let marker = data.join("owned-point-v1.json");
        let bad_receipt = b"damaged point receipt";
        std::fs::write(&marker, bad_receipt).checked()?;
        let launcher = ChainLauncher {
            clock: fly_paycore_clock::LocalClock::system(),
            program: root.path().join("no-such-chain-program"),
            peers: Vec::new(),
            data_dir: data.to_str().checked()?.into(),
            own_point: Some(Arc::new(crate::own_point::OwnPoint::new(&profile, &secrets).checked()?)),
            network: secrets.network.tag(),
            genesis: [7; 32],
            retry: Duration::from_secs(3600),
            tor_off: TorSwitch::default(),
        };
        let report = SharedChainReport::default();
        let fallback = Link::start(launcher.clone(), report.clone());
        assert_eq!(report.lock().checked()?.error.as_deref(), Some(crate::own_point::REFUSED));
        drop(fallback);

        bootstrap::schedule(&data, secrets.network.tag()).checked()?;
        assert_eq!(launcher.starting_digest(), Ok(None));
        assert_eq!(std::fs::read(&marker).checked()?, bad_receipt);

        std::fs::write(data.join("genesis-automated-v1.intent"), b"damaged choice").checked()?;
        let refused = Link::start(launcher, report.clone());
        assert_eq!(
            report.lock().checked()?.error.as_deref(),
            Some("the saved genesis verification choice is damaged or belongs to another network"),
        );
        assert_eq!(std::fs::read(marker).checked()?, bad_receipt);
        drop(refused);
        Ok(())
    }
}
