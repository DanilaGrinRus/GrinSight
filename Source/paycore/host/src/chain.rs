//! The chain process, as the payment core sees it.
//!
//! Like the transport, the chain layer is a process of its own, started
//! without being waited for and started again when it dies. Until it is
//! ready the core is told the truth: nothing is known about the chain, no
//! time is confirmed, the next step is unknown, a broadcast is unknown.
//! "Nothing new" is said only by a chain process that said it.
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

/// A chain layer that runs inside this program instead of in a process of
/// its own: given the configuration and the longest wait for one answer, it
/// starts the layer and hands back the conversation with it. It speaks the
/// same protocol, over a pair of streams that never leave the program, so
/// everything said about the chain process holds for it.
pub type Inside = fn(&Config, Duration) -> Result<Starting, String>;

/// The chain program as the host was started with it.
#[derive(Clone)]
pub struct ChainProgram {
    /// A chain layer run inside this program instead of a process (the
    /// host's tests use one); then `program` names nothing.
    pub inside: Option<Inside>,
    /// The chain program.
    pub program: PathBuf,
    /// Peers or nodes the user named.
    pub peers: Vec<String>,
    /// Pause before a chain process that is down is started again.
    pub retry: Duration,
    /// The user agreed to send a transaction directly when Tor fails.
    pub direct_post: bool,
    /// The user's Tor switch: while it is set no Tor is used and
    /// transactions go directly. It can change while the wallet is open.
    pub tor_off: TorSwitch,
}

/// What the owner set about Tor, shared by everything the host starts
/// that uses Tor: the switch (K189, K193) and how many times the bridges
/// were changed while the host runs (K201).
#[derive(Debug, Default)]
pub struct TorSet {
    /// Set: Tor is off.
    off: std::sync::atomic::AtomicBool,
    /// Grows with every change of the bridges the host is told of. The Tor
    /// of the address is started anew when it has moved.
    turn: std::sync::atomic::AtomicU64,
    /// 0.5.4A: the same for the Nostr helpers, whose route can change
    /// without the bridges and stay when the address's Tor does not.
    nostr_turn: std::sync::atomic::AtomicU64,
    /// Service and chain restarts differ when a temporary feed is promoted.
    chain_turn: std::sync::atomic::AtomicU64,
    /// Native applications use an explicit route independently of old switches.
    route: Mutex<Option<Route>>,
    /// Does not authorize transactions or any of the other network ports.
    temporary_sync: Mutex<Option<std::time::Instant>>,
    /// The address listener's Tor has come up on the current bridges.
    up: std::sync::atomic::AtomicBool,
}

impl TorSet {
    pub(crate) fn managed(route: Route) -> TorSwitch {
        Arc::new(Self { route: Mutex::new(Some(route)), ..Self::default() })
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

    /// 0.5.3B: whether Tor has come up on the route as it is now.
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

    /// 0.5.4A: a helper named in `kept` was started with settings this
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
        self.temporary_sync.lock().ok().and_then(|end| *end).is_some_and(|end| end > std::time::Instant::now())
    }

    /// Return whether a lease was installed or removed, including a stale
    /// deadline whose chain worker may still be running.
    pub(crate) fn set_temporary_sync(&self, allow: bool) -> bool {
        let allow = allow && self.way() == Some(Way::Pending);
        // The UI can disappear while Android keeps the service alive.
        let mut end = self.temporary_sync.lock().unwrap_or_else(|e| e.into_inner());
        let was_allowed = end.is_some();
        *end = if allow {
            let Some(deadline) = Instant::now().checked_add(TEMPORARY_SYNC_LEASE) else { return false };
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
        let now = Instant::now();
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
        self.way().map_or_else(|| !self.load(std::sync::atomic::Ordering::SeqCst), Way::uses_tor)
    }

    pub(crate) fn bridge_text(&self) -> String {
        self.route().map_or_else(crate::tor_bridges::text, |route| route.bridges)
    }
}

/// The switch itself, as it is set and read.
impl std::ops::Deref for TorSet {
    type Target = std::sync::atomic::AtomicBool;
    fn deref(&self) -> &Self::Target {
        &self.off
    }
}

/// The owner's Tor settings, one for the whole host.
pub type TorSwitch = Arc<TorSet>;

/// A switch that starts as `off` says.
pub fn tor_switch(off: bool) -> TorSwitch {
    Arc::new(TorSet { off: std::sync::atomic::AtomicBool::new(off), ..TorSet::default() })
}

/// What the switch says now.
pub fn tor_is_off(switch: &TorSwitch) -> bool {
    switch.way().map_or_else(|| switch.load(std::sync::atomic::Ordering::SeqCst), |way| !way.uses_tor())
}

/// K201: which change of the bridges is the latest. A process started
/// under an earlier one runs on lines the owner has since replaced.
pub fn bridges_turn(switch: &TorSwitch) -> u64 {
    switch.turn.load(std::sync::atomic::Ordering::SeqCst)
}

/// 0.5.4A: which change of the Nostr route is the latest. It moves with
/// the bridges and with every setting a Nostr helper is started with.
pub(crate) fn nostr_turn(switch: &TorSwitch) -> u64 {
    switch.nostr_turn.load(std::sync::atomic::Ordering::SeqCst)
}

/// K201: the owner changed the bridges. Every process that uses Tor is
/// let go and started anew, with the lines as they are now.
pub fn bridges_changed(switch: &TorSwitch) {
    switch.up.store(false, std::sync::atomic::Ordering::SeqCst);
    switch.chain_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    switch.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    switch.nostr_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// The chain program together with what the open profile adds.
#[derive(Clone)]
pub struct ChainLauncher {
    /// The chain layer inside this program, if that is where it runs.
    pub inside: Option<Inside>,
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
    /// The user agreed to send a transaction directly when Tor fails.
    pub direct_post: bool,
    /// The user's Tor switch: while it is set no Tor is used and
    /// transactions go directly. It can change while the wallet is open.
    pub tor_off: TorSwitch,
}

/// The reading end of a stream that never leaves the program. It ends when
/// the writing end is dropped.
pub struct Incoming {
    from: std::sync::mpsc::Receiver<Vec<u8>>,
    rest: std::collections::VecDeque<u8>,
}

/// The writing end of a stream that never leaves the program. Writing fails
/// once the reading end is dropped.
pub struct Outgoing {
    to: std::sync::mpsc::Sender<Vec<u8>>,
}

impl std::io::Read for Incoming {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.rest.is_empty() {
            match self.from.recv() {
                Ok(bytes) => self.rest.extend(bytes),
                // the other end is gone: the stream is over
                Err(_) => return Ok(0),
            }
        }
        let mut taken = 0usize;
        for slot in buf.iter_mut() {
            let Some(byte) = self.rest.pop_front() else { break };
            *slot = byte;
            taken = taken.saturating_add(1);
        }
        Ok(taken)
    }
}

impl std::io::Write for Outgoing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.to
            .send(buf.to_vec())
            .map(|()| buf.len())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "nobody reads this any more"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn stream() -> (Outgoing, Incoming) {
    let (to, from) = std::sync::mpsc::channel();
    (Outgoing { to }, Incoming { from, rest: std::collections::VecDeque::new() })
}

/// Start a chain layer inside this program: `make` builds it from the
/// configuration, on a thread of its own, and that thread answers the
/// wallet as the chain process does (`serve`) until the wallet lets go of
/// the conversation. `ended` runs on that thread when it is over. This is
/// what an [`Inside`] function is made of.
pub fn serve_inside<F, M, E>(config: &Config, timeout: Duration, make: M, ended: E) -> Result<Starting, String>
where
    F: ChainFeed,
    M: FnOnce(Config) -> Result<F, String> + Send + 'static,
    E: FnOnce() + Send + 'static,
{
    let (to_layer, mut asked) = stream();
    let (mut answers, from_layer) = stream();
    std::thread::Builder::new()
        .name("fly-chain-inside".into())
        .spawn(move || {
            let _ = fly_paycore_bridge::chain_pipe::serve(&mut asked, &mut answers, make);
            ended();
        })
        .map_err(|_| "the chain layer could not be started".to_string())?;
    PipeChain::connect_begin(from_layer, to_layer, config, timeout)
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
}

/// Shared between the worker, which writes it, and the interface's thread.
pub type SharedChainReport = Arc<Mutex<ChainReport>>;

fn update(report: &SharedChainReport, change: impl FnOnce(&mut ChainReport)) {
    let mut slot = match report.lock() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    change(&mut slot);
}

enum Stage {
    Starting(Starting),
    Ready(PipeChain),
    Down(Instant),
}

/// The chain process of one unlocked profile.
pub struct HostChain {
    launcher: ChainLauncher,
    stage: Stage,
    report: SharedChainReport,
    /// What the running chain process was last told about Tor.
    told_off: bool,
    /// The change of the bridges the running process was started under (K201).
    turn: u64,
    problem_due: bool,
}

impl HostChain {
    /// Start the chain process without waiting for it.
    pub fn start(launcher: ChainLauncher, report: SharedChainReport) -> HostChain {
        update(&report, |r| *r = ChainReport::default());
        let mut chain = HostChain {
            launcher,
            stage: Stage::Down(Instant::now()),
            report,
            told_off: false,
            turn: 0,
            problem_due: false,
        };
        chain.launch();
        chain
    }

    fn launch(&mut self) {
        self.problem_due = false;
        // a process is told at its start what the switch says then
        let route = self.launcher.tor_off.route();
        self.told_off = route.as_ref().map_or_else(
            || tor_is_off(&self.launcher.tor_off), |selected| selected.way == Way::Direct,
        );
        self.turn = self.launcher.tor_off.chain_turn();
        if !self.launcher.tor_off.sync_allowed() {
            self.down("a network connection has not been selected".into());
            return;
        }
        let own_point_digest = match bootstrap::selected(
            Path::new(&self.launcher.data_dir),
            self.launcher.network,
        ) {
            Ok(true) => None,
            Ok(false) => match self.launcher.own_point.as_ref().map_or(Ok(None), |point| point.approved_digest()) {
                Ok(digest) => digest,
                Err(_) => {
                    self.down(crate::own_point::REFUSED.into());
                    return;
                }
            },
            Err(why) => {
                self.down(why.to_string());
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
            direct_post: route.as_ref().map_or(self.launcher.direct_post, |selected| selected.way == Way::Direct),
            tor_off: self.told_off,
            // read at every start: a change is taken up when the process is next started
            sync_over_tor: route.as_ref().is_some_and(crate::connection::Route::chain_sync_over_tor),
            tor_bridges: route.map_or_else(crate::tor_bridges::text, |selected| selected.bridges),
        };
        let begun = match self.launcher.inside {
            Some(inside) => inside(&config, CALL_TIMEOUT),
            None => PipeChain::spawn_begin(&self.launcher.program, &config, CALL_TIMEOUT),
        };
        match begun {
            Ok(starting) => {
                self.stage = Stage::Starting(starting);
                update(&self.report, |r| {
                    r.phase = Phase::Starting;
                    r.error = None;
                    r.problem = None;
                    r.starts = r.starts.saturating_add(1);
                });
            }
            Err(why) => self.down(why),
        }
    }

    fn down(&mut self, why: String) {
        // whatever was there is dropped here, and its process with it
        self.stage = Stage::Down(Instant::now());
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
            self.stage = Stage::Down(Instant::now());
            self.launch();
        }
        match &mut self.stage {
            Stage::Starting(starting) => match starting.poll() {
                None => {}
                Some(Ok(chain)) => {
                    self.stage = Stage::Ready(chain);
                    update(&self.report, |r| r.phase = Phase::Ready);
                }
                Some(Err(why)) => self.down(why),
            },
            Stage::Ready(chain) => {
                if !chain.alive() {
                    self.down("the chain process stopped".to_string());
                }
            }
            Stage::Down(since) => {
                if since.elapsed() >= self.launcher.retry {
                    self.launch();
                }
            }
        }
        // K193: the switch moved while the process runs - it is told, and
        // told again at the next call if it did not take it up
        let want = tor_is_off(&self.launcher.tor_off);
        if let Stage::Ready(chain) = &mut self.stage {
            if self.launcher.tor_off.way().is_none() && want != self.told_off && chain.set_tor(want) {
                self.told_off = want;
            }
        }
        match &mut self.stage {
            Stage::Ready(chain) => Some(chain),
            _ => None,
        }
    }
}

impl Drop for HostChain {
    fn drop(&mut self) {
        update(&self.report, |r| *r = ChainReport::default());
    }
}

// Reject obsolete download requests before starting or reconnecting the
// chain worker. Reads and explicit publication never need remote sources.
fn gszkr_publication_only(request: &serde_json::Value) -> bool {
    use serde_json::Value;
    if request.get("sources").is_some_and(|s| !s.as_array().is_some_and(Vec::is_empty)) {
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
        let started = Instant::now();
        let problem_due = self.problem_due;
        let report = self.report.clone();
        let chain = self.live().ok_or(Unknown)?;
        let remaining = || budget.saturating_sub(started.elapsed());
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
    fn post_direct(&mut self, tx: &[u8]) -> Posted {
        if self.launcher.tor_off.way().is_some() {
            return self.post(tx);
        }
        match self.live() {
            Some(chain) => chain.post_direct(tx),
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
        let began = Instant::now();
        self.live().ok_or(Unknown)?.old_outputs_in_slice(piece, since, budget.saturating_sub(began.elapsed()))
    }
    fn historical_kernel(&mut self, query: fly_paycore_bridge::chain_port::kernel::Query) -> Result<fly_paycore_bridge::chain_port::kernel::Answer, Unknown> {
        if !self.launcher.tor_off.payments_allowed() { return Err(Unknown); }
        self.live().ok_or(Unknown)?.historical_kernel(query)
    }
    fn historical_kernel_in_slice(&mut self, query: kernel::Query, budget: Duration) -> Result<Option<kernel::Answer>, Unknown> {
        if !self.launcher.tor_off.payments_allowed() { return Err(Unknown); }
        let began = Instant::now();
        self.live().ok_or(Unknown)?.historical_kernel_in_slice(query, budget.saturating_sub(began.elapsed()))
    }
    fn release_old_cache_in_slice(&mut self, budget: Duration) -> Option<bool> {
        let began = Instant::now();
        match self.live() {
            Some(chain) => chain.release_old_cache_in_slice(budget.saturating_sub(began.elapsed())),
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
        if action == Some("gszkr") && !control.as_ref().is_some_and(gszkr_publication_only) {
            return Err("GSZKR checkpoint downloads are disabled".into());
        }
        if action == Some("tx_observation") {
            // This optional report must never start or reconnect a worker,
            // apply a Tor change or consult a worker from the previous route.
            let route = &self.launcher.tor_off;
            if route.payments_allowed() && route.chain_turn() == self.turn
                && (route.way().is_some() || tor_is_off(route) == self.told_off)
            {
                if let Stage::Ready(chain) = &mut self.stage {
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
    fn schedule_genesis(&mut self) -> Result<(), String> {
        let folder = std::path::Path::new(&self.launcher.data_dir);
        if self.launcher.data_dir.is_empty() {
            return Err("the active profile has no chain directory".into());
        }
        fly_paycore_bridge::chain_port::bootstrap::schedule(folder, self.launcher.network)
            .map_err(|e| format!("could not save the genesis verification choice: {e}"))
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
    fn post_direct(&mut self, tx: &[u8]) -> Posted {
        match self.0.try_borrow_mut() {
            Ok(mut chain) => chain.post_direct(tx),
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
    fn schedule_genesis(&mut self) -> Result<(), String> {
        self.0.try_borrow_mut().map_err(|_| NO_CHAIN_NOW.to_string())?.schedule_genesis()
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
    fn post_tx_direct(&mut self, tx: &[u8]) -> Broadcast {
        match self.post_direct(tx) {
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
        self.now().is_some_and(|status| !status.provisional
            && matches!(status.level, Level::AtTip | Level::Behind))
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
    fn chain_state(&self) -> ChainState {
        self.now().as_ref().map(payment_state).unwrap_or(ChainState::Unknown)
    }
    fn k_conf(&self) -> u64 {
        // never fewer than the layer asks for, and never none
        self.now().map(|s| s.k_conf).filter(|k| *k > 0).unwrap_or(DEFAULT_K_CONF)
    }
    fn rangeproofs_authenticated(&self) -> bool {
        self.now().is_some_and(|s| s.rangeproofs_authenticated)
    }
    fn selected_tip(&self) -> Option<(u64, [u8; 32])> {
        self.now()?.selected.map(|t| (t.height, t.hash))
    }
}

#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;

#[cfg(test)]
mod tests {
    use super::*;
    use super::checked::{Checked, TestResult};

    #[test]
    fn gszkr_rejects_legacy_downloads_even_in_share_mode() {
        use serde_json::json;
        for request in [
            json!({"action":"gszkr"}),
            json!({"action":"gszkr","keep_lan":"127.0.0.1:2456"}),
            json!({"action":"gszkr","mode":"local","sources":[]}),
            json!({"action":"gszkr","mode":"lan"}),
            json!({"action":"gszkr","mode":"share","sources":[],"listen":"127.0.0.1:2456"}),
        ] {
            assert!(gszkr_publication_only(&request));
        }
        for request in [
            json!({"action":"gszkr","mode":"receive","sources":[]}),
            json!({"action":"gszkr","mode":"receive","sources":["127.0.0.1:2456"]}),
            json!({"action":"gszkr","mode":"share","listen":"127.0.0.1:2456","sources":["dns:points.example:19451"]}),
            json!({"action":"gszkr","mode":"share","listen":"127.0.0.1:2456","sources":null}),
        ] {
            assert!(!gszkr_publication_only(&request));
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
        let launcher = ChainLauncher {
            inside: None,
            program: std::env::temp_dir().join("no-such-chain-program"),
            peers: Vec::new(),
            data_dir: String::new(),
            own_point: None,
            network: 3,
            genesis: [7; 32],
            retry: Duration::from_secs(3600),
            direct_post: false,
            tor_off: TorSwitch::default(),
        };
        let mut link = Link::start(launcher, report.clone());
        let seen = |r: &SharedChainReport| r.lock().map(|report| report.clone()).checked();
        assert_eq!((seen(&report)?.phase, seen(&report)?.starts), (Phase::Down, 0));
        assert_eq!(seen(&report)?.error.as_deref(), Some("the chain process could not be started"));
        assert!(link.status().is_none());
        assert!(matches!(link.next(None), Err(Unknown)));
        let at = Tip { height: 5, hash: [5; 32] };
        assert!(matches!(link.next(Some(at)), Err(Unknown)));
        assert!(matches!(link.post(b"tx"), Posted::Unknown));
        assert!(matches!(link.post_tx(b"tx"), Broadcast::Unknown));
        assert!(matches!(link.post_tx_direct(b"tx"), Broadcast::Unknown));
        assert!(link.problem().is_none());
        assert!(matches!(link.old_outputs(0), Err(Unknown)), "no chain process, no \"there are none\"");
        assert!(matches!(link.chain_state(), ChainState::Unknown));
        assert_eq!((link.confirmed_time(), link.selected_tip()), (None, None));
        assert!(!link.rangeproofs_authenticated());
        assert_eq!(link.k_conf(), DEFAULT_K_CONF);
        // not started again before its pause is over
        assert_eq!(seen(&report)?.starts, 0);
        drop(link);
        assert_eq!(seen(&report)?.phase, Phase::None);
        assert!(seen(&report)?.error.is_none());
        Ok(())
    }

    struct Fixed;
    impl ChainFeed for Fixed {
        fn checkpoint_control(&mut self, request: &str) -> Result<String, String> {
            Ok(request.to_string())
        }
        fn status(&mut self) -> Option<Status> {
            Some(Status { level: Level::Behind, tip: None, selected: None, confirmed_time: None, k_conf: 12, rangeproofs_authenticated: false, provisional: true })
        }
        fn next(&mut self, _: Option<Tip>) -> Result<Step, Unknown> {
            Ok(Step::Nothing)
        }
        fn post(&mut self, _: &[u8]) -> Posted {
            Posted::Rejected
        }
        fn post_direct(&mut self, _: &[u8]) -> Posted {
            Posted::Accepted
        }
        fn set_tor(&mut self, off: bool) -> bool {
            // the first turn is not taken up: it has to be said again
            let n = TURNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n > 0 {
                SWITCH.store(if off { 1 } else { 2 }, std::sync::atomic::Ordering::SeqCst);
            }
            n > 0
        }
    }

    static TURNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static SWITCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    static ENDED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    fn inside_fixed(config: &Config, timeout: Duration) -> Result<Starting, String> {
        // only the layer that started counts its end: the tests run side by side
        let counted = config.network == 3;
        serve_inside(
            config,
            timeout,
            |config: Config| if config.network == 3 { Ok(Fixed) } else { Err("another network".to_string()) },
            move || {
                if counted {
                    ENDED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            },
        )
    }

    fn inside(network: u8) -> ChainLauncher {
        ChainLauncher {
            inside: Some(inside_fixed),
            program: PathBuf::new(),
            peers: Vec::new(),
            data_dir: String::new(),
            own_point: None,
            network,
            genesis: [7; 32],
            retry: Duration::from_secs(3600),
            direct_post: false,
            tor_off: TorSwitch::default(),
        }
    }

    fn until(mut done: impl FnMut() -> TestResult<bool>) -> TestResult<bool> {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(20) {
            if done()? {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(false)
    }

    /// 0.5.4A: a route change moves the turn of the helpers it names and
    /// of no other; the same route again moves none. A check refresh moves
    /// none whatever is named, and a replaced route moves them all.
    #[test]
    fn a_route_change_turns_only_the_helpers_it_names() -> TestResult {
        let all = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
            nostr: true, onion: true, board: true, exchange: true };
        let turns = |gate: &TorSwitch| (gate.chain_turn(), bridges_turn(gate), nostr_turn(gate), gate.tor_up());
        let gate = TorSet::managed(Route::direct(1, 10, false).checked()?);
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
        bridges_changed(&gate);
        assert_eq!(turns(&gate), (chain.wrapping_add(3), onion.wrapping_add(3), nostr.wrapping_add(3), false));
        Ok(())
    }

    #[test]
    fn only_matching_chain_settings_can_keep_the_worker() -> TestResult {
        let gate = TorSet::managed(Route::pending(0));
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

    #[test]
    fn temporary_sync_heartbeat_never_grants_or_restarts_a_reader() -> TestResult {
        let gate = TorSet::managed(Route::pending_answered(3));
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
    fn tx_observation_never_restarts_a_worker_or_changes_routes() -> TestResult {
        let root = tempfile::tempdir().checked()?;
        let mut launcher = inside(3);
        launcher.inside = Some(|config, timeout| serve_inside(config, timeout, |_| Ok(Fixed), || {}));
        launcher.data_dir = root.path().to_string_lossy().to_string();
        launcher.retry = Duration::ZERO;
        let report = SharedChainReport::default();
        let mut link = Link::start(launcher, report.clone());
        let request = serde_json::json!({"action":"tx_observation","kernel":"09".repeat(33)}).to_string();
        assert!(until(|| Ok(link.status().is_some()))?);
        assert_eq!(link.checkpoint_control(&request), Ok(request.clone()));
        let starts = report.lock().checked()?.starts;
        let mut worker = link.0.borrow_mut();
        let turn = worker.turn;
        worker.turn = turn.wrapping_add(1);
        assert_eq!(worker.checkpoint_control(&request), Err(NO_CHAIN_NOW.into()));
        worker.turn = turn;
        worker.stage = Stage::Down(Instant::now());
        assert_eq!(worker.checkpoint_control(&request), Err(NO_CHAIN_NOW.into()));
        assert_eq!(report.lock().checked()?.starts, starts);
        Ok(())
    }

    #[test]
    fn temporary_sync_allows_reports_but_not_peer_or_checkpoint_changes() -> TestResult {
        fn fixed(config: &Config, timeout: Duration) -> Result<Starting, String> {
            serve_inside(config, timeout, |_| Ok(Fixed), || {})
        }
        let root = tempfile::tempdir().checked()?;
        let route = TorSet::managed(Route::pending_answered(0));
        let mut launcher = inside(3);
        launcher.inside = Some(fixed);
        launcher.data_dir = root.path().to_string_lossy().to_string();
        launcher.tor_off = route.clone();
        let mut link = Link::start(launcher, SharedChainReport::default());
        let reports = [
            r#"{"action":"status","wallet_ready_at":null}"#,
            r#"{"action":"status","wallet_ready_at":[3,[]],"peer_addresses":true}"#,
            r#"{"action":"peers","replace":false,"reveal":true,"min_kib":32,"max_ms":350}"#,
        ];
        for report in reports {
            assert_eq!(link.checkpoint_control(report), Err(NO_CHAIN_NOW.into()));
        }
        route.set_temporary_sync(true);
        assert!(until(|| Ok(link.status().is_some()))?);
        let deadline = *route.temporary_sync.lock().checked()?;
        for report in reports {
            assert_eq!(link.checkpoint_control(report), Ok(report.to_string()));
        }
        for denied in [
            r#"{"action":"tx_observation","kernel":"09"}"#,
            r#"{"action":"peers","replace":true,"min_kib":32,"max_ms":350}"#,
            r#"{"action":"peers","replace":false,"onions":""}"#,
            r#"{"action":"peers","replace":false,"onions":null}"#,
            r#"{"action":"peers","replace":"false"}"#,
            r#"{"action":"peers"}"#,
            r#"{"action":"status","replace":true}"#,
            r#"{"action":"export"}"#,
            r#"{"action":"retry_genesis_transfer"}"#,
            r#"{"action":"apply"}"#,
            r#"{"action":"old_search_committed","extra":true}"#,
            "invalid",
        ] {
            assert_eq!(link.checkpoint_control(denied), Err(NO_CHAIN_NOW.into()), "{denied}");
        }
        assert_eq!(*route.temporary_sync.lock().checked()?, deadline);
        *route.temporary_sync.lock().checked()? = Some(Instant::now());
        for report in reports {
            assert_eq!(link.checkpoint_control(report), Err(NO_CHAIN_NOW.into()));
        }
        Ok(())
    }

    #[test]
    fn temporary_direct_sync_rejects_both_transaction_posts_with_chain_ready() -> TestResult {
        fn fixed(config: &Config, timeout: Duration) -> Result<Starting, String> {
            serve_inside(config, timeout, |_| Ok(Fixed), || {})
        }

        let root = tempfile::tempdir().checked()?;
        let route = TorSet::managed(Route::pending(0));
        let mut launcher = inside(3);
        launcher.inside = Some(fixed);
        launcher.data_dir = root.path().to_string_lossy().to_string();
        launcher.tor_off = route.clone();
        let mut link = Link::start(launcher, SharedChainReport::default());
        assert!(link.status().is_none());
        route.set_temporary_sync(true);
        assert!(until(|| Ok(link.status().is_some()))?);
        assert!(matches!(link.post(b"synthetic tx"), Posted::Unknown));
        assert!(matches!(link.post_direct(b"synthetic tx"), Posted::Unknown));
        assert!(!link.unattended_receive_allowed());
        assert!(matches!(link.payment_basis().signing_block, Some(SigningWait::Connection)));

        // A lost Android window cannot renew the deadline by polling status.
        *route.temporary_sync.lock().checked()? = Some(Instant::now());
        assert!(!route.temporary_sync());
        assert!(link.status().is_none());
        let selected = Route::tor(Way::Tor, String::new(), 1, None).checked()?;
        route.replace_route(selected);
        assert!(!route.temporary_sync());
        assert!(until(|| Ok(link.status().is_some()))?);
        assert!(matches!(link.post(b"synthetic tx"), Posted::Rejected));
        assert!(matches!(link.post_direct(b"synthetic tx"), Posted::Rejected));
        Ok(())
    }

    #[test]
    fn an_explicit_genesis_choice_does_not_read_the_unused_owned_point() -> TestResult {
        fn genesis_chain(config: &Config, timeout: Duration) -> Result<Starting, String> {
            serve_inside(config, timeout, |config| {
                if config.own_point_digest.is_some() {
                    return Err("genesis must not have an owned point digest".into());
                }
                Ok(Fixed)
            }, || {})
        }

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
            inside: Some(genesis_chain),
            data_dir: data.to_str().checked()?.into(),
            own_point: Some(Arc::new(crate::own_point::OwnPoint::new(&profile, &secrets).checked()?)),
            ..inside(secrets.network.tag())
        };
        let report = SharedChainReport::default();
        let fallback = Link::start(launcher.clone(), report.clone());
        assert_eq!(report.lock().checked()?.error.as_deref(), Some(crate::own_point::REFUSED));
        drop(fallback);

        bootstrap::schedule(&data, secrets.network.tag()).checked()?;
        let mut genesis = Link::start(launcher.clone(), report.clone());
        assert!(until(|| Ok(genesis.status().is_some()))?);
        assert_eq!(std::fs::read(&marker).checked()?, bad_receipt);
        drop(genesis);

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

    /// A chain layer inside the program is asked exactly as the chain
    /// process is: nothing is said for it before it reports ready, its own
    /// answers come through afterwards, and letting go of it ends it.
    #[test]
    fn a_chain_layer_inside_the_program_is_asked_like_the_process() -> TestResult {
        let report = SharedChainReport::default();
        let seen = |r: &SharedChainReport| r.lock().map(|report| report.clone()).checked();
        let before = ENDED.load(std::sync::atomic::Ordering::SeqCst);
        let launcher = inside(3);
        let switch = launcher.tor_off.clone();
        let mut link = Link::start(launcher, report.clone());
        assert_eq!(seen(&report)?.starts, 1);
        assert!(until(|| Ok(link.status().is_some()))?, "{:?}", seen(&report)?);
        assert_eq!(seen(&report)?.phase, Phase::Ready);
        assert_eq!(link.k_conf(), 12);
        let got = link.next(Some(Tip { height: 5, hash: [5; 32] }));
        assert!(matches!(got, Ok(Step::Nothing)), "{got:?}");
        // the layer's own answer, not a cautious one made up for it
        assert!(matches!(link.post_tx(b"tx"), Broadcast::Rejected));
        // K193: the owner's switch, turned while the layer runs, is told to
        // it - again if it did not take it up - and once when it has
        let said = |n: u32| SWITCH.load(std::sync::atomic::Ordering::SeqCst) == n;
        assert!(said(0), "nothing is said while the switch is as it was at the start");
        switch.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = link.status();
        assert!(said(0), "the layer did not take the first turn up");
        let _ = link.status();
        assert!(said(1));
        let turns = TURNS.load(std::sync::atomic::Ordering::SeqCst);
        let _ = link.status();
        assert_eq!(TURNS.load(std::sync::atomic::Ordering::SeqCst), turns, "said once");
        switch.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = link.status();
        assert!(said(2));
        // K192: the agreement to the direct way reaches the layer as such
        assert!(matches!(link.post_tx_direct(b"tx"), Broadcast::Accepted));
        assert!(matches!(link.post_tx(b"tx"), Broadcast::Rejected), "the agreement was for that one");
        assert!(ENDED.load(std::sync::atomic::Ordering::SeqCst) >= before);
        // K201: while the bridges are as they were, nothing is started anew;
        // changed, the layer that ran on the old lines is let go and a new
        // one started at once - once
        let starts = seen(&report)?.starts;
        let _ = link.status();
        assert_eq!(seen(&report)?.starts, starts, "no change, no new start");
        let ended = ENDED.load(std::sync::atomic::Ordering::SeqCst);
        bridges_changed(&switch);
        let _ = link.status();
        assert_eq!(seen(&report)?.starts, starts.saturating_add(1), "started anew at once, without the pause between tries");
        assert!(until(|| Ok(ENDED.load(std::sync::atomic::Ordering::SeqCst) > ended))?, "the layer on the old lines is let go");
        assert!(until(|| Ok(link.status().is_some()))?, "{:?}", seen(&report)?);
        let _ = link.status();
        assert_eq!(seen(&report)?.starts, starts.saturating_add(1), "and once");
        let before = ENDED.load(std::sync::atomic::Ordering::SeqCst);
        drop(link);
        assert!(until(|| Ok(ENDED.load(std::sync::atomic::Ordering::SeqCst) > before))?, "the layer goes on after the wallet let go of it");
        assert_eq!(seen(&report)?.phase, Phase::None);
        Ok(())
    }

    /// A layer that refuses to start is down with its own words, and is
    /// spoken for as cautiously as a process that is not there.
    #[test]
    fn a_chain_layer_inside_that_refuses_is_down() -> TestResult {
        let report = SharedChainReport::default();
        let seen = |r: &SharedChainReport| r.lock().map(|report| report.clone()).checked();
        let mut link = Link::start(inside(1), report.clone());
        assert!(until(|| {
            let _ = link.status();
            Ok(seen(&report)?.phase == Phase::Down)
        })?);
        assert_eq!(seen(&report)?.error.as_deref(), Some("the chain process did not start: another network"));
        assert!(link.status().is_none());
        assert!(matches!(link.next(None), Err(Unknown)));
        assert!(matches!(link.post_tx(b"tx"), Broadcast::Unknown));
        assert_eq!(link.k_conf(), DEFAULT_K_CONF);
        Ok(())
    }
}
