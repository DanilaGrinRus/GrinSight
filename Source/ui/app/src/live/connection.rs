//! Connection choices and isolated probes. Only a host receipt can activate
//! a wallet route. Probe processes get the same bridge file and no wallet data.
#[path = "bear_transport.rs"]
mod bear_transport;
use super::{civil_date, client, refresh, spawn, tor_file, with};
use crate::tor::{self, Mode};
use crate::ui::{App, ConnectionCheck, ConnectionStage, Settings, SetupStage};
use crate::{fill, tr};
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// What an empty relay field means: the relays the host uses by default.
const DEFAULT_RELAYS: [&str; 3] = ["wss://relay.floonet.dev", "wss://relay.damus.io", "wss://nos.lol"];

const MAX_PEERS: usize = 32;
const MAX_PEER_BYTES: usize = 512;
const MAX_PEER_INPUT: usize = MAX_PEERS * (MAX_PEER_BYTES + 2);
const MAX_PROBE_RELAYS: usize = 10;
const RECEIPT_GRACE: Duration = Duration::from_secs(2);
const STABILITY_GAP: Duration = Duration::from_secs(10);
const RECHECK_SECONDS: u64 = 90;
// The host expires the temporary chain-only grant after 120s without a window.
const RENEW_SYNC_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Attempt {
    mode: Mode,
    seconds: u64,
}

/// How long one way may take to come up when its Tor directory is not cached
/// yet. Snowflake regularly needs several minutes on a cold start.
fn budget(mode: Mode) -> u64 {
    match mode {
        Mode::Direct => 120,
        Mode::Obfs4 => 150,
        Mode::Own | Mode::WebTunnel => 180,
        Mode::Snowflake => 300,
    }
}

fn plan(saved: Option<Mode>, blocked: bool, bridges_available: bool) -> VecDeque<Attempt> {
    let attempt = |mode| Attempt { mode, seconds: budget(mode) };
    if saved == Some(Mode::Own) {
        return [attempt(Mode::Own)].into();
    }
    if saved == Some(Mode::WebTunnel) {
        return bridges_available.then(|| attempt(Mode::WebTunnel)).into_iter().collect();
    }
    let mut ways = VecDeque::new();
    if let Some(mode) = saved.filter(|m| *m != Mode::Direct || !blocked) {
        if mode == Mode::Direct || bridges_available {
            ways.push_back(attempt(mode));
        }
    }
    // 0.5.3: WebTunnel last: its bridges are asked of the Tor Project's
    // service through a CDN when none are kept (`fetch_webtunnel`)
    for way in [attempt(Mode::Direct), attempt(Mode::Obfs4), attempt(Mode::Snowflake), attempt(Mode::WebTunnel)] {
        if ways.iter().any(|saved| saved.mode == way.mode) {
            continue;
        }
        if (way.mode == Mode::Direct && !blocked) || (way.mode != Mode::Direct && bridges_available) {
            ways.push_back(way);
        }
    }
    ways
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Direct => tr("Tor without bridges", "Tor без мостов"),
        Mode::Obfs4 => tr("obfs4 bridges", "мосты obfs4"),
        Mode::Snowflake => "Snowflake",
        Mode::WebTunnel => "WebTunnel",
        Mode::Own => tr("your bridges", "ваши мосты"),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Route {
    Pending,
    Tor(Mode),
    Direct,
}

impl Route {
    fn read(word: &str) -> Option<Self> {
        Some(match word {
            "pending" => Self::Pending,
            "tor" => Self::Tor(Mode::Direct),
            "obfs4" => Self::Tor(Mode::Obfs4),
            "snowflake" => Self::Tor(Mode::Snowflake),
            "webtunnel" => Self::Tor(Mode::WebTunnel),
            "own" => Self::Tor(Mode::Own),
            "direct" => Self::Direct,
            _ => return None,
        })
    }

    fn word(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Tor(Mode::Direct) => "tor",
            Self::Tor(Mode::Obfs4) => "obfs4",
            Self::Tor(Mode::Snowflake) => "snowflake",
            Self::Tor(Mode::WebTunnel) => "webtunnel",
            Self::Tor(Mode::Own) => "own",
            Self::Direct => "direct",
        }
    }
}

#[derive(Clone)]
pub(super) struct HostStatus {
    route: Route,
    bridges: Arc<str>,
    revision: Option<u64>,
    checked: Option<u64>,
    consent: Option<u64>,
    network: Option<bool>,
    nostr: bool,
    relays: Vec<String>,
    peers: String,
    previous_direct: bool,
    legacy_bridges_unreadable: bool,
    asked: bool,
    declined: bool,
    temporary_sync: bool,
    verified_relays: Option<Vec<String>>,
    sync_over_tor: bool,
    nostr_direct: bool,
    route_profile: i32,
    board_wants_direct: bool,
    exchange_wants_direct: bool,
    board_forced_tor: bool,
    exchange_forced_tor: bool,
    glaux_paused: bool,
}

// 0.4.9A: more relays than a check can try keep the first ones. Refusing the
// whole status here left the window without the chosen route, and its old
// Tor switch then locked the wallet.
fn endpoint_list(list: &[Value]) -> Option<Vec<String>> {
    list.iter().take(MAX_PROBE_RELAYS).map(|value| {
        value.as_str().filter(|url| !url.is_empty() && url.len() <= 512 && !url.contains(['\r', '\n']))
            .map(str::to_owned)
    }).collect()
}

impl HostStatus {
    pub(super) fn read(value: &Value) -> Option<Self> {
        let route = Route::read(value.get("way")?.as_str()?)?;
        let bridges = value.get("bridges").and_then(Value::as_str).unwrap_or_default();
        let needs_bridges = matches!(route, Route::Tor(Mode::Obfs4 | Mode::Snowflake | Mode::WebTunnel | Mode::Own));
        if bridges.len() > tor::MAX_FILE || bridges.contains('\0')
            || needs_bridges != !bridges.trim().is_empty()
            || (route == Route::Tor(Mode::WebTunnel) && tor::check_own(bridges, Mode::WebTunnel).is_err())
        {
            return None;
        }
        let checked = value.get("checked").and_then(Value::as_u64).filter(|n| *n > 0);
        let consent = value.get("direct_consent").and_then(Value::as_u64).filter(|n| *n > 0);
        if route == Route::Direct && consent.is_none() {
            return None;
        }
        let nostr = value.get("nostr_enabled")?.as_bool()?;
        let network = match value.get("network").and_then(Value::as_str) {
            Some("test") => Some(true),
            Some("main") => Some(false),
            None => None,
            Some(_) => return None,
        };
        let relay = |key| value.get(key).and_then(Value::as_str).filter(|text| text.len() <= 3000);
        let mut relays = Vec::new();
        if nostr {
            if let Some(list) = value.get("probe_relays").and_then(Value::as_array) {
                relays = endpoint_list(list)?;
            } else {
                for key in ["relay", "chat_relay"] {
                    let list = relay(key)?;
                    for url in list.split([',', '\n']).map(str::trim)
                        .filter(|url| !url.is_empty())
                        // empty: the relays the wallet uses by default (paycore host DEFAULT_RELAYS)
                        .chain(DEFAULT_RELAYS.iter().copied().filter(|_| list.trim().is_empty()))
                    {
                        if !relays.iter().any(|seen| seen == url) {
                            relays.push(url.to_owned());
                        }
                    }
                }
            }
            relays.truncate(MAX_PROBE_RELAYS);
        }
        let verified_relays = match value.get("verified_relays") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) => Some(endpoint_list(list)?),
            _ => return None,
        };
        let peer_valid = |peer: &str| !peer.is_empty() && peer.len() <= MAX_PEER_BYTES && !peer.contains(['\r', '\n']);
        let peers = match value.get("peers") {
            None | Some(Value::Null) => String::new(),
            Some(Value::Array(list)) if list.len() <= MAX_PEERS => list.iter()
                .map(|peer| peer.as_str().filter(|peer| peer_valid(peer)))
                .collect::<Option<Vec<_>>>()?.join("\n"),
            Some(Value::String(list)) if list.len() <= MAX_PEER_INPUT && !list.contains('\r')
                && list.lines().count() <= MAX_PEERS && list.lines().all(peer_valid) => list.clone(),
            _ => return None,
        };
        let migration = value.get("migration").and_then(Value::as_str);
        Some(Self {
            route, bridges: bridges.into(), revision: value.get("revision").and_then(Value::as_u64), checked, consent, network, nostr, relays, peers,
            previous_direct: route == Route::Pending && migration == Some("previous_direct"),
            legacy_bridges_unreadable: migration == Some("unreadable_bridges"),
            asked: value.get("asked").and_then(Value::as_bool) == Some(true),
            declined: value.get("declined_automatic").and_then(Value::as_bool) == Some(true),
            temporary_sync: value.get("temporary_sync").and_then(Value::as_bool) == Some(true),
            verified_relays,
            board_wants_direct: value.get("board_wants_direct").and_then(Value::as_bool) == Some(true),
            exchange_wants_direct: value.get("exchange_wants_direct").and_then(Value::as_bool) == Some(true),
            board_forced_tor: value.get("board_forced_tor").and_then(Value::as_bool) == Some(true),
            exchange_forced_tor: value.get("exchange_forced_tor").and_then(Value::as_bool) == Some(true),
            glaux_paused: value.get("glaux_paused").and_then(Value::as_bool) == Some(true),
            route_profile: value.get("route_profile").and_then(Value::as_u64).filter(|id| *id <= 2).unwrap_or_default() as i32,
            nostr_direct: value.get("nostr_direct").and_then(Value::as_bool) == Some(true),
            sync_over_tor: value.get("sync_over_tor").and_then(Value::as_bool) == Some(true),
        })
    }

    pub(super) fn direct_nostr(&self) -> bool {
        self.direct() || (matches!(self.route, Route::Tor(_)) && self.nostr_direct)
    }

    pub(super) fn direct(&self) -> bool { self.route == Route::Direct }

    fn words(&self) -> String {
        match self.route {
            Route::Pending => tr("Connection: waiting for a route", "Подключение пока не выбрано").into(),
            Route::Direct => fill(tr("Connection: direct · chosen {}", "Подключение напрямую · выбрано {}"),
                &[&civil_date(self.consent.unwrap_or_default())]),
            Route::Tor(mode) if self.checked.is_some() => fill(
                tr("Connection: {} · checked {}", "Подключение: {} · проверено {}"),
                &[mode_name(mode), &civil_date(self.checked.unwrap_or_default())]),
            Route::Tor(mode) => fill(tr("Connection: {} · awaiting verification", "Подключение: {} · ожидает проверки"), &[mode_name(mode)]),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Evidence {
    node: bool,
    mask: u16,
}

#[derive(Debug, Eq, PartialEq)]
enum ProbeError { BridgeProgramFailed, Start, Download }
use ProbeError::{BridgeProgramFailed, Start as ProbeStart};

impl Evidence {
    fn confirmed_by(self, second: Self) -> Self {
        if self.node && second.node {
            Self { node: true, mask: self.mask & second.mask }
        } else {
            Self::default()
        }
    }
}

fn relay_receipt(receipt: &str) -> Option<u16> {
    let mask: u16 = receipt.strip_prefix("relay-mask ")?.parse().ok()?;
    (mask < (1u16 << MAX_PROBE_RELAYS)).then_some(mask)
}

fn answering_relays(relays: &[String], mask: u16) -> Vec<String> {
    relays.iter().zip((0u32..).map(|shift| 1u16.checked_shl(shift).unwrap_or_default()))
        .filter(|(_, bit)| mask & bit != 0).map(|(relay, _)| relay.clone()).collect()
}

struct ProbeChild {
    child: Child,
    receipt: PathBuf,
    node: bool,
    done: Option<u16>,
}

impl ProbeChild {
    fn start(program: &Path, args: &[&std::ffi::OsStr], input: Stdio, receipt: PathBuf, node: bool) -> io::Result<Self> {
        let mut command = Command::new(program);
        command.args(args).stdin(input).stdout(std::fs::File::create(&receipt)?).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = command.spawn()?;
        Ok(Self { child, receipt, node, done: None })
    }

    fn poll(&mut self) -> Result<Option<u16>, ProbeError> {
        if self.done.is_none() {
            self.done = match self.child.try_wait() {
                Ok(None) => None,
                Ok(Some(status)) if status.success() => Some(self.read_receipt().unwrap_or_default()),
                Ok(Some(status)) if status.code() == Some(3) => return Err(BridgeProgramFailed),
                Ok(Some(_)) | Err(_) => Some(0),
            };
        }
        Ok(self.done)
    }

    fn read_receipt(&self) -> Option<u16> {
        let mut receipt = String::new();
        std::fs::File::open(&self.receipt).ok()?.take(32).read_to_string(&mut receipt).ok()?;
        let receipt = receipt.strip_suffix('\n')?.trim_end_matches('\r');
        if self.node { (receipt == "node-ready").then_some(1) } else { relay_receipt(receipt) }
    }
}

impl Drop for ProbeChild {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct Probe {
    attempt: Attempt,
    // A starred single bridge cannot certify the whole configured bridge pool.
    priority_only: bool,
    download_budget: Duration,
    bridges: Arc<str>,
    /// 0.5.3: WebTunnel bridges fetched for this attempt, in place of `bridges`
    fetched: Arc<Mutex<Option<Arc<str>>>>,
    began: Instant,
    cancelled: Arc<AtomicBool>,
    node_ready: Arc<AtomicBool>,
    confirming: Arc<AtomicBool>,
    reply: mpsc::Receiver<Result<Evidence, ProbeError>>,
}

impl Probe {
    fn maximum(&self) -> Duration {
        self.download_budget
            .saturating_add(Duration::from_secs(self.attempt.seconds))
            .saturating_add(STABILITY_GAP)
            .saturating_add(Duration::from_secs(self.attempt.seconds.min(RECHECK_SECONDS)))
            .saturating_add(RECEIPT_GRACE.saturating_mul(2))
    }

    fn fetching(&self) -> bool {
        !self.download_budget.is_zero() && self.fetched.lock().is_ok_and(|slot| slot.is_none())
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Clone)]
struct Targets {
    chain: PathBuf,
    transport: Option<PathBuf>,
    scratch: PathBuf,
    network: &'static str,
    relays: Vec<String>,
    peers: String,
    nostr: bool,
    allow_bridge_download: bool,
    webtunnel_route: Option<(Mode, Arc<str>)>,
}

impl Targets {
    fn from_status(app: &App, status: &HostStatus) -> Option<Self> {
        Some(Self {
            chain: helper("--chain")?,
            transport: helper("--transport"),
            scratch: crate::settings_directory(&preference_path()?).to_path_buf(),
            network: if status.network.unwrap_or_else(|| app.get_testnet()) { "test" } else { "main" },
            relays: status.relays.clone(),
            peers: status.peers.clone(),
            nostr: status.nostr,
            allow_bridge_download: app.global::<ConnectionCheck>().get_allow_bridge_download(),
            webtunnel_route: match status.route {
                Route::Tor(mode) if app.global::<crate::ui::Lamps>().get_tor_tone() == 1 =>
                    Some((mode, status.bridges.clone())),
                _ => None,
            },
        })
    }

    fn probe(&self, state: &Path, cache: &Path, bridge: &Path, deadline: Instant, seconds: u64, cancelled: &AtomicBool, node_ready: &AtomicBool) -> Result<Evidence, ProbeError> {
        use std::ffi::OsStr;
        let seconds = seconds.to_string();
        // Tor keeps its directory between checks of the same way, so a repeat
        // check does not download the whole network list again.
        let chain_dir = cache.join("grin");
        let relay_dir = cache.join("nostr");
        if private_dirs(&chain_dir).is_err() || private_dirs(&relay_dir).is_err() {
            return Err(ProbeStart);
        }
        let node = (|| {
            let list = state.join("peers");
            std::fs::write(&list, &self.peers).ok()?;
            let input = Stdio::from(std::fs::File::open(list).ok()?);
            ProbeChild::start(&self.chain, &[
                OsStr::new("probe-node"), OsStr::new(self.network), chain_dir.as_os_str(), bridge.as_os_str(), OsStr::new(&seconds),
            ], input, state.join("node.receipt"), true).ok()
        })();
        let Some(mut node) = node else { return Err(ProbeStart) };
        let mut relay = self.transport.as_ref().filter(|_| self.nostr && !self.relays.is_empty()).and_then(|program| {
            let list = state.join("relays");
            std::fs::write(&list, self.relays.join("\n")).ok()?;
            let input = Stdio::from(std::fs::File::open(list).ok()?);
            ProbeChild::start(program, &[OsStr::new("probe-relays"), relay_dir.as_os_str(), bridge.as_os_str(), OsStr::new(&seconds)],
                input, state.join("relay.receipt"), false).ok()
        });
        let mut failed_at = None;
        loop {
            if cancelled.load(Ordering::Acquire) { return Ok(Evidence::default()); }
            let node_ok = node.poll()?;
            if node_ok == Some(1) { node_ready.store(true, Ordering::Release); }
            let relay_ok = relay.as_mut().map_or(Ok(Some(0)), ProbeChild::poll)?;
            // With no Grin receipt, allow an already launched relay helper to
            // report a startup error, but do not wait another full Tor budget.
            if node_ok == Some(0) && (relay_ok.is_some()
                || failed_at.get_or_insert_with(Instant::now).elapsed() >= RECEIPT_GRACE) {
                return Ok(Evidence::default());
            }
            if (node_ok.is_some() && relay_ok.is_some()) || Instant::now() >= deadline {
                return Ok(Evidence { node: node_ok == Some(1), mask: relay_ok.unwrap_or_default() });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CheckKind { Foreground, Setup, Background, Return }

struct Check {
    targets: Targets,
    own: String,
    preferred: Option<(Mode, Arc<str>)>,
    saved: Option<(Mode, Arc<str>)>,
    expected: Route,
    revision: Option<u64>,
    kind: CheckKind,
    remaining: VecDeque<Attempt>,
    probing: Option<Probe>,
    stopped: bool,
}

struct Success {
    mode: Mode,
    bridges: String,
    expected: Route,
    revision: Option<u64>,
    network: &'static str,
    nostr: bool,
    kind: CheckKind,
    relays: Vec<String>,
    relay_total: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome { Applying, ApplyFailed, DownloadFailed, TimedOut, Verified(Mode, bool), NodeOnly(Mode), NoReply, SetupError, ConfirmDirect }

// Every one-shot probe owns its own cancellation flag. A late callback cannot
// clear the next probe's progress or publish a result in another profile.
struct BridgeTimer {
    began: Instant,
    limit: Duration,
    cancelled: Arc<AtomicBool>,
}

impl BridgeTimer {
    fn new(limit: Duration) -> Self {
        Self { began: Instant::now(), limit, cancelled: Arc::new(AtomicBool::new(false)) }
    }

    fn remaining_label(&self, now: Instant) -> Option<String> {
        let elapsed = now.saturating_duration_since(self.began);
        (elapsed < self.limit).then(|| fill(tr("{} s of {} s", "{} с из {} с"),
            &[&elapsed.as_secs().to_string(), &self.limit.as_secs().to_string()]))
    }
}

impl Drop for BridgeTimer {
    fn drop(&mut self) { self.cancelled.store(true, Ordering::Release); }
}

fn download_timeout(tor: bool) -> Duration {
    Duration::from_secs(if tor { 260 } else { 100 })
}

fn download_started(tor: bool) -> Arc<AtomicBool> {
    let timer = BridgeTimer::new(download_timeout(tor));
    let token = timer.cancelled.clone();
    STATE.with(|state| state.borrow_mut().download_timer = Some(timer));
    token
}

fn download_finished(app: &App) {
    STATE.with(|state| state.borrow_mut().download_timer = None);
    app.global::<ConnectionCheck>().set_webtunnel_busy(false);
}

fn tick_bridges(app: &App, now: Instant) {
    let (one, download) = STATE.with(|state| {
        let s = state.borrow();
        (s.bridge_timer.as_ref().map(|timer| timer.remaining_label(now)),
         s.download_timer.as_ref().map(|timer| timer.remaining_label(now)))
    });
    let timeout = tr("Check timed out.", "Время проверки истекло.");
    if let Some(time) = one {
        let view = app.global::<crate::ui::BearTransport>();
        if let Some(time) = time {
            view.set_timing(format!("Grin · Tor · {time}").into());
        } else {
            bear_transport::stop_measurement(app);
            view.set_timing(timeout.into());
        }
    }
    if let Some(time) = download {
        let check = app.global::<ConnectionCheck>();
        if let Some(time) = time {
            check.set_webtunnel_note(format!("{} · {time}", tr("WebTunnel: asking the Tor Project for bridges…", "WebTunnel: запрашиваю мосты у Tor Project…")).into());
        } else {
            download_finished(app);
            check.set_webtunnel_note(format!("WebTunnel · {timeout}").into());
        }
    }
}

#[derive(Default)]
struct State {
    bridge_program_failed: bool,
    last_bridge_check: Option<(Mode, String, Duration)>,
    check: Option<Check>,
    outcome: Option<Outcome>,
    status: Option<HostStatus>,
    suggestion: Option<Success>,
    no_ask: bool,
    startup: Option<CheckKind>,
    unlocked: bool,
    setup: Option<SetupStage>,
    setup_started: Option<Instant>,
    next_sync_renewal: Option<Instant>,
    retry_sync_revision: Option<u64>,
    setup_completed: Option<Instant>,
    setup_interrupted: bool,
    setup_result: Option<(Mode, usize, usize)>,
    bridge_import_warning: bool,
    // Kept only in this session so a failed manual check can be edited.
    bridge_draft: Option<(Mode, String)>,
    // Session-only editor data is never an input to automatic route selection.
    center_draft: Option<(Mode, String, i32)>,
    bridge_timer: Option<BridgeTimer>,
    download_timer: Option<BridgeTimer>,
    mirror: Option<(Route, Option<u64>, Option<u64>)>,
}

impl State {
    // Only the active setup probe may extend a live grant. Merely refreshing
    // a status, returning from Android background or opening a wallet cannot.
    fn due_sync_renewal(&mut self, now: Instant) -> Option<u64> {
        if !self.unlocked || self.setup != Some(SetupStage::Running) || now < self.next_sync_renewal? {
            return None;
        }
        let status = self.status.as_ref()?;
        let check = self.check.as_ref()?;
        let revision = status.revision?;
        if status.route != Route::Pending || !status.temporary_sync || check.revision != Some(revision)
            || check.expected != Route::Pending || check.kind != CheckKind::Setup || check.stopped
            || check.probing.as_ref()?.cancelled.load(Ordering::Acquire)
        {
            return None;
        }
        self.next_sync_renewal = now.checked_add(RENEW_SYNC_EVERY);
        Some(revision)
    }

    fn after_revocation(&mut self, previous: Option<u64>, interrupted: bool) {
        self.retry_sync_revision = self.status.as_ref()
            .filter(|s| !interrupted && !s.sync_over_tor && !s.temporary_sync && s.route == Route::Pending
                && s.asked && s.revision == previous.and_then(|n| n.checked_add(1)))
            .and_then(|s| s.revision);
    }

    fn retry_with_direct_sync(&self) -> bool {
        self.unlocked && self.setup == Some(SetupStage::Failed) && self.retry_sync_revision.is_some()
            && self.status.as_ref().is_some_and(|s| s.route == Route::Pending && s.asked
                && !s.sync_over_tor && s.revision == self.retry_sync_revision)
    }

    fn partial_setup(&self) -> bool {
        self.setup == Some(SetupStage::Success)
            && self.setup_result.is_some_and(|(_, answered, total)| answered == 0 && total > 0)
    }

    fn waiting_for_answer(&self) -> bool {
        matches!(self.setup, Some(SetupStage::Automatic | SetupStage::Sync))
    }

    fn can_repeat_check(&self) -> bool {
        self.unlocked && !self.waiting_for_answer()
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    // Refresh also starts from inside the connection state machine.
    // Keep the lifetime token separate to avoid re-entering STATE.
    static LOOKUPS: RefCell<Arc<AtomicBool>> = RefCell::new(Arc::new(AtomicBool::new(false)));
}

fn lookup_token() -> Arc<AtomicBool> {
    LOOKUPS.with(|token| token.borrow().clone())
}

fn cancel_lookups(app: Option<&App>) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.bridge_timer = None;
        state.download_timer = None;
    });
    LOOKUPS.with(|token| token.replace(Arc::new(AtomicBool::new(false))).store(true, Ordering::Release));
    WEBTUNNEL_AFTER_TOR.store(false, Ordering::Release);
    if let Some(app) = app {
        let check = app.global::<ConnectionCheck>();
        bear_transport::invalidate_measurements(app);
        check.set_webtunnel_busy(false);
        check.set_webtunnel_note(Default::default());
        check.set_has_webtunnel(false);
    }
}

// Release helpers use the same host-approved bridge recipe off the UI thread.
static RELEASE_RECIPE: RwLock<Option<(bool, Arc<str>)>> = RwLock::new(None);

pub(crate) fn release_recipe() -> Option<(bool, Arc<str>)> { RELEASE_RECIPE.read().ok()?.clone() }

fn preference_path() -> Option<PathBuf> {
    with(|f| f.network_settings.path.clone())
}

fn write_preferences(path: &Path, update: impl FnOnce(&mut crate::UiPreferences)) -> io::Result<()> {
    let _lock = crate::lock_ui_preferences(path)?;
    let mut saved = crate::read_ui_preferences(path)?;
    update(&mut saved);
    crate::sync_settings_directory(&crate::replace_ui_preferences(path, saved)?)
}

fn blocked(path: &Path) -> io::Result<Option<bool>> {
    Ok(crate::read_ui_preferences(path)?.get("tor_blocked").and_then(|word| match word.as_str() {
        "on" => Some(true), "off" => Some(false), _ => None,
    }))
}

fn remember_blocked(path: &Path, value: bool) -> io::Result<()> {
    write_preferences(path, |saved| { saved.insert("tor_blocked", if value { "on" } else { "off" }.into()); })
}

fn count_direct_launch(path: &Path) -> io::Result<(bool, bool)> {
    let mut probe = false;
    let mut no_ask = false;
    write_preferences(path, |saved| {
        no_ask = saved.get("direct_no_ask").is_some_and(|value| value == "on");
        if !no_ask {
            let count = saved.get("direct_launches").and_then(|value| value.parse::<u8>().ok()).unwrap_or_default()
                .saturating_add(1).min(5);
            probe = count == 5;
            saved.insert("direct_launches", (if probe { 0 } else { count }).to_string());
        }
    })?;
    Ok((probe, no_ask))
}

fn helper(flag: &str) -> Option<PathBuf> {
    let path = with(|f| f.base_args.windows(2).find_map(|args| match args {
        [word, path] if word == flag => Some(PathBuf::from(path)),
        _ => None,
    }))?;
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn bridge_choice() -> Option<(Mode, String)> {
    tor_file().filter(|path| path.is_file()).map(|path| tor::load(&path))
}

pub(super) fn selected_tor() -> Option<(Mode, Arc<str>)> {
    STATE.with(|state| {
        let state = state.borrow();
        let status = state.status.as_ref()?;
        if let Route::Tor(mode) = status.route { Some((mode, status.bridges.clone())) } else { None }
    })
}

/// 0.4.9A: Tor goes through Snowflake now: the route the connection check
/// settled on, or else the bridges the owner chose. Snowflake is slow, and
/// the window says so.
pub(super) fn snowflake_in_use() -> bool {
    // a managed connection knows its route; without one, the saved choice tells
    let mode = if managed() { selected_tor().map(|(mode, _)| mode) } else { bridge_choice().map(|(mode, _)| mode) };
    mode == Some(Mode::Snowflake)
}

pub(super) fn bridge_editor_choice() -> (Mode, String) {
    if let Some((mode, recipe)) = selected_tor() {
        let own = if matches!(mode, Mode::Own | Mode::WebTunnel) { tor::bridge_lines(&recipe).collect::<Vec<_>>().join("\n") } else { String::new() };
        (mode, own)
    } else {
        bridge_choice().unwrap_or((Mode::Direct, String::new()))
    }
}

pub(super) fn available() -> bool {
    managed() && helper("--chain").is_some() && preference_path().is_some()
}

pub(super) fn managed() -> bool { STATE.with(|state| state.borrow().status.is_some()) }

pub(super) fn direct() -> Option<bool> {
    STATE.with(|state| state.borrow().status.as_ref().map(HostStatus::direct))
}

pub(super) fn pending() -> bool {
    STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| status.route == Route::Pending))
}

pub(super) fn unlocked(app: &App, status: HostStatus) {
    app.global::<ConnectionCheck>().set_return_after_bridges(false);
    let detached = status.temporary_sync;
    if status.route == Route::Pending {
        let phone = app.global::<crate::ui::Device>().get_phone();
        app.global::<ConnectionCheck>().set_setup_chain_tor(!phone || status.sync_over_tor);
    }
    update(app, status);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.unlocked = true;
        let Some(status) = state.status.as_ref() else { return };
        match status.route {
            Route::Pending if !status.asked => state.setup = Some(SetupStage::Automatic),
            Route::Pending => state.setup = Some(SetupStage::Offline),
            Route::Direct if !status.declined => {
                let (probe, no_ask) = preference_path().as_deref().and_then(|path| count_direct_launch(path).ok()).unwrap_or_default();
                state.no_ask = no_ask;
                state.startup = probe.then_some(CheckKind::Background);
            }
            _ => {}
        }
    });
    publish_release_recipe();
    show(app);
    if detached {
        // Android may reconnect to a service after losing its window and probe.
        submit_decision(app, Decision::Revoke { interrupted: true, failure: Outcome::NoReply });
    } else {
        answer_from_onboarding(app);
    }
}

/// 0.5.3: the first-start window already answered the questions of the first
/// unlock: Tor or not, bridges first, and whether blocks load during the check.
fn answer_from_onboarding(app: &App) {
    let onboarding = app.global::<crate::ui::Onboarding>();
    if !onboarding.get_pending() { return; }
    // A repeated setup has already gated the previous route during unlock.
    if STATE.with(|state| state.borrow().setup) != Some(SetupStage::Automatic) { return; }
    if onboarding.get_direct() {
        answer_automatic(app, false);
        return;
    }
    if onboarding.get_bridges() != app.global::<ConnectionCheck>().get_blocked() {
        choose(app, onboarding.get_bridges(), false);
    }
    answer_automatic(app, true);
    answer_sync(app, !onboarding.get_chain() && onboarding.get_sync_now());
}

pub(super) fn requires_setup_answer() -> bool {
    STATE.with(|state| state.borrow().waiting_for_answer())
}

pub(super) fn relay_fallback() -> bool {
    STATE.with(|state| state.borrow().status.as_ref()
        .and_then(|status| status.verified_relays.as_ref()).is_some_and(Vec::is_empty))
}

pub(super) fn explicitly_offline() -> bool {
    STATE.with(|state| {
        let state = state.borrow();
        state.status.as_ref().is_some_and(|status| status.route == Route::Pending && status.asked)
            && matches!(state.setup, None | Some(SetupStage::Offline))
    })
}

fn recipe(saved: Option<&(Mode, Arc<str>)>, mode: Mode, own: &str) -> Result<Arc<str>, tor::OwnError> {
    if let Some((_, recipe)) = saved.filter(|(saved_mode, _)| *saved_mode == mode) {
        Ok(recipe.clone())
    } else {
        tor::file_text(mode, own).map(Arc::from)
    }
}

/// Folders only this user can read, as Tor wants for its own files.
fn private_dirs(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Where the checks of one way keep Tor's directory between runs.
fn check_cache(scratch: &Path, mode: Mode) -> PathBuf {
    scratch.join("connection-check").join(Route::Tor(mode).word())
}

/// 0.5.3: where automatically fetched WebTunnel bridges are kept, with the
/// country the service named.
fn webtunnel_cache(scratch: &Path) -> PathBuf {
    scratch.join("connection-check").join("webtunnel-auto.txt")
}

// Cache files are only hints. Apply the same limits as on helper output,
// including when the file grows after the metadata check.
fn cached_text(path: &Path, limit: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit { return None; }
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

/// Fetched WebTunnel bridges kept, if fresh (a few days): the lines, and the country.
fn kept_webtunnel(scratch: &Path) -> Option<(String, Option<String>)> {
    let path = webtunnel_cache(scratch);
    let age = std::fs::symlink_metadata(&path).ok()?.modified().ok()?.elapsed().ok()?;
    if age > Duration::from_secs(3 * 24 * 3600) {
        return None;
    }
    let text = cached_text(&path, 64 * 1024)?;
    split_webtunnel(&text)
}

/// The output of `moat-webtunnel`: bridge lines and `country=xx`.
fn split_webtunnel(text: &str) -> Option<(String, Option<String>)> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| line.starts_with("webtunnel ")).take(16).collect();
    let country = text.lines().find_map(|line| line.trim().strip_prefix("country="))
        .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_lowercase())).map(str::to_owned);
    let lines = lines.join("\n");
    tor::check_own(&lines, Mode::WebTunnel).ok()?;
    Some((lines, country))
}

/// Acquire before writing a bridge recipe. This also excludes another wallet
/// window or process sharing the same helper state.
fn reserve_helper(scratch: &Path, name: &str) -> io::Result<std::fs::File> {
    let root = scratch.join("connection-check");
    private_dirs(&root)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true)
        .open(root.join(name))?;
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Drain while the child runs, including on Windows where a pipe can be
/// smaller than a valid reply. Do not wait forever for inherited handles.
fn read_pipe(pipe: impl Read + Send + 'static, limit: u64) -> io::Result<mpsc::Receiver<String>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("lookup-reader".into()).spawn(move || {
        let mut out = String::new();
        if pipe.take(limit.saturating_add(1)).read_to_string(&mut out).is_ok() && out.len() as u64 <= limit {
            let _ = sender.send(out);
        }
    })?;
    Ok(receiver)
}

fn helper_reply(chain: &Path, args: &[&std::ffi::OsStr], input: Option<&str>, within: Duration,
    cancelled: &AtomicBool) -> Result<(bool, String, String), &'static str>
{
    let began = Instant::now();
    if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
    let mut command = Command::new(chain);
    command.args(args).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(|_| "could not start helper")?;
    let reply = (|| {
        let out = read_pipe(child.stdout.take().ok_or("no output")?, 64 * 1024).map_err(|_| "no output")?;
        let err = read_pipe(child.stderr.take().ok_or("no diagnostics")?, 4096).map_err(|_| "no diagnostics")?;
        if let Some(name) = input {
            child.stdin.take().ok_or("no input")?.write_all(name.as_bytes()).map_err(|_| "no input")?;
        }
        loop {
            if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
            if began.elapsed() >= within { return Err("no answer in time"); }
            if let Some(status) = child.try_wait().map_err(|_| "helper failed")? {
                let wait = || within.saturating_sub(began.elapsed()).min(Duration::from_secs(2));
                let text = out.recv_timeout(wait()).map_err(|_| "invalid output")?;
                let why = err.recv_timeout(wait()).unwrap_or_default();
                return Ok((status.success(), text, why));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    })();
    if reply.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    reply
}

/// Never copy arbitrary stderr (paths, names or a private bridge) to disk.
fn bridge_failure(why: &str) -> &'static str {
    match why.trim() {
        "the bridge service could not be reached" => "the bridge service could not be reached",
        "the bridge service did not answer in time" => "the bridge service did not answer in time",
        "the bridge service gave an answer that could not be read" => "invalid bridge service response",
        "the bridge service gave no WebTunnel bridge" => "no WebTunnel bridges returned",
        _ => "bridge helper failed",
    }
}

/// Background threads have no UI preferences. Pass the actual settings
/// directory to every lookup, including the automatic connection check.
fn note_webtunnel(scratch: &Path, way: &str, what: &str) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = format!("{now} · {way} · {what}\n");
    let path = scratch.join("connection-check").join("webtunnel-last.txt");
    let _ = write_private(&path, line.as_bytes());
}

/// Explicit and background requests share one state lease. With Tor up,
/// never silently fall back to a direct CDN request on failure.
fn ask_webtunnel(chain: &Path, scratch: &Path, route: Option<(Mode, &str)>, country: Option<&str>,
    cancelled: &AtomicBool) -> Result<String, &'static str>
{
    let _lease = reserve_helper(scratch, "webtunnel.lock").map_err(|_| "another bridge request is active")?;
    let way = if route.is_some() { "tor" } else { "cdn" };
    let result: Result<String, &'static str> = (|| {
        let mode = route.map_or(Mode::WebTunnel, |(mode, _)| mode);
        let state = check_cache(scratch, mode).join("moat");
        private_dirs(&state).map_err(|_| "cannot open helper folder")?;
        let file = state.join("bridges.txt");
        let mut args = vec![std::ffi::OsStr::new("moat-webtunnel"), std::ffi::OsStr::new(way), state.as_os_str()];
        let within = if let Some((_, bridges)) = route {
            write_private(&file, bridges.as_bytes()).map_err(|_| "cannot save bridge recipe")?;
            args.extend([file.as_os_str(), std::ffi::OsStr::new("240")]);
            if let Some(code) = country.filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_lowercase())) {
                args.push(std::ffi::OsStr::new(code));
            }
            download_timeout(true)
        } else {
            args.push(std::ffi::OsStr::new("90"));
            download_timeout(false)
        };
        let (ok, out, why) = helper_reply(chain, &args, None, within, cancelled)?;
        if !ok { return Err(bridge_failure(&why)); }
        let (lines, country) = split_webtunnel(&out).ok_or("no valid WebTunnel bridges")?;
        if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
        let cache = country.map_or_else(|| lines.clone(), |code| format!("{lines}\ncountry={code}\n"));
        write_private(&webtunnel_cache(scratch), cache.as_bytes()).map_err(|_| "cannot save bridges")?;
        Ok(lines)
    })();
    note_webtunnel(scratch, way, result.as_ref().err().copied().unwrap_or("bridges saved"));
    result
}

fn fetch_webtunnel(targets: &Targets, cancelled: &AtomicBool) -> Option<String> {
    if let Some((lines, _)) = kept_webtunnel(&targets.scratch) { return Some(lines); }
    let route = targets.webtunnel_route.as_ref().map(|(mode, text)| (*mode, text.as_ref()));
    if route.is_none() && !targets.allow_bridge_download { return None; }
    ask_webtunnel(&targets.chain, &targets.scratch, route, None, cancelled).ok()
}

/// 0.5.3: once Tor works some other way, the WebTunnel bridges are asked
/// for again through it, for the next time, in the background.
fn refresh_webtunnel(app: &App, mode: Mode, bridges: &str) {
    if app.global::<ConnectionCheck>().get_webtunnel_busy() { return; }
    let Some(chain) = helper("--chain") else { return };
    let Some(scratch) = preference_path().map(|path| crate::settings_directory(&path).to_path_buf()) else { return };
    if kept_webtunnel(&scratch).is_some() {
        return;
    }
    // at most once a day, whether it gave bridges or not: it starts a Tor of its own
    let tried = scratch.join("connection-check").join("webtunnel-tried");
    let recent = std::fs::metadata(&tried).ok().and_then(|m| m.modified().ok()).and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(24 * 3600));
    if recent || private_dirs(&scratch.join("connection-check")).is_err() {
        return;
    }
    let country = cached_text(&webtunnel_cache(&scratch), 64 * 1024)
        .and_then(|text| text.lines().find_map(|line| line.trim().strip_prefix("country=").map(str::to_owned)));
    let bridges = bridges.to_owned();
    let cancelled = download_started(true);
    let weak = app.as_weak();
    let worker = std::thread::Builder::new().name("webtunnel-refresh".into()).spawn(move || {
        let result = ask_webtunnel(&chain, &scratch, Some((mode, &bridges)), country.as_deref(), &cancelled);
        let _ = weak.upgrade_in_event_loop(move |app| {
            if cancelled.load(Ordering::Acquire) { return; }
            download_finished(&app);
            // Interrupted lookups are not a failed day's attempt.
            if !matches!(result, Err("another bridge request is active")) {
                let _ = write_private(&tried, b"");
            }
            if !preference_path().is_some_and(|path| crate::settings_directory(&path) == scratch) { return; }
            show_webtunnel(&app);
            if let Ok(lines) = result { fill_editor(&app, true, lines); }
        });
    });
    if worker.is_ok() { asking_webtunnel(app); } else { download_finished(app); }
}

/// 0.5.3B: WebTunnel is asked for once a session by itself, after Tor came up.
static WEBTUNNEL_AFTER_TOR: AtomicBool = AtomicBool::new(false);

/// 0.5.3B: Tor works: WebTunnel bridges are asked for through it, for the
/// day Tor is blocked (no more than once a day, and only when none are kept).
pub(super) fn tor_came_up(app: &App) {
    if WEBTUNNEL_AFTER_TOR.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some((mode, bridges)) = selected_tor() {
        if mode != Mode::WebTunnel && mode != Mode::Own {
            refresh_webtunnel(app, mode, &bridges);
        }
    }
}

/// 0.5.3B: what the network center says of WebTunnel: the bridges kept, or
/// why the last asking gave none.
fn webtunnel_words(scratch: &Path, kept: &Option<(String, Option<String>)>) -> String {
    if let Some((lines, country)) = kept {
        let count = lines.lines().count().to_string();
        let words = fill(tr("WebTunnel: {} bridges kept for when Tor is blocked.", "WebTunnel: мостов в запасе на случай блокировки Tor: {}."), &[&count]);
        return match country { Some(c) => format!("{words} ({})", c.to_uppercase()), None => words };
    }
    let last = cached_text(&scratch.join("connection-check").join("webtunnel-last.txt"), 4096).unwrap_or_default();
    let why = last.splitn(3, " · ").nth(2).map(str::trim).unwrap_or("");
    if why.is_empty() || why == "bridges saved" {
        return tr("WebTunnel: no bridges kept yet.", "WebTunnel: мостов в запасе пока нет.").to_owned();
    }
    let why = match why {
        "no answer in time" | "no valid WebTunnel bridges" | "cannot save bridges"
        | "cannot open helper folder" | "cannot save bridge recipe" | "could not start helper"
        | "invalid bridge service response" | "no WebTunnel bridges returned" => why,
        _ => bridge_failure(why),
    };
    fill(tr("WebTunnel: the last asking gave no bridges: {}", "WebTunnel: последний запрос не дал мостов: {}"), &[why])
}

/// 0.5.3B: what asking a Nostr name (Goblin's, NIP-05) needs, gathered on
/// the window's thread (the wallet's state lives there): the chain helper,
/// its state folder, the bridges in use written to a file.
pub(super) struct Nip05Ask {
    chain: PathBuf,
    state: PathBuf,
    file: PathBuf,
    _lease: std::fs::File,
    cancelled: Arc<AtomicBool>,
}

/// Read the actual saved recipe, not the editor's preview. A damaged or
/// unreadable file must never quietly turn a bridged route into bare Tor.
fn saved_tor(path: &Path) -> io::Result<(Mode, Arc<str>)> {
    let mut text = String::new();
    match std::fs::File::open(path) {
        Ok(file) => { file.take((tor::MAX_FILE as u64).saturating_add(1)).read_to_string(&mut text)?; }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if text.len() > tor::MAX_FILE || text.contains('\0') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mode = tor::read_text(&text).0;
    if !text.trim().is_empty() && tor::bridge_lines(&text).next().is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if mode == Mode::WebTunnel {
        tor::check_own(&text, mode).map_err(|_| io::ErrorKind::InvalidData)?;
    }
    Ok((mode, text.into()))
}

fn lookup_tor() -> Result<(Mode, Arc<str>), String> {
    if let Some(route) = selected_tor() { return Ok(route); }
    if pending() { return Err(tr("Choose a connection first.", "Сначала выберите подключение.").to_owned()); }
    let path = tor_file().ok_or_else(|| tr("No profile folder", "Нет папки профиля").to_owned())?;
    saved_tor(&path).map_err(|_| tr("Cannot read the Tor bridges.", "Не удалось прочитать мосты Tor.").to_owned())
}

pub(super) fn nip05_prepare() -> Result<Nip05Ask, String> {
    let chain = helper("--chain").ok_or_else(|| tr("The chain helper is missing", "Нет помощника цепочки").to_owned())?;
    let scratch = preference_path().map(|path| crate::settings_directory(&path).to_path_buf())
        .ok_or_else(|| tr("No profile folder", "Нет папки профиля").to_owned())?;
    let (_, bridges) = lookup_tor()?;
    let lease = reserve_helper(&scratch, "nip05.lock")
        .map_err(|_| tr("The name lookup is busy or unavailable.", "Поиск имени занят или недоступен.").to_owned())?;
    let state = scratch.join("connection-check").join("nip05");
    let file = state.join("bridges.txt");
    private_dirs(&state).and_then(|()| write_private(&file, bridges.as_bytes()))
        .map_err(|_| tr("The file could not be written", "Файл не записался").to_owned())?;
    Ok(Nip05Ask { chain, state, file, _lease: lease, cancelled: lookup_token() })
}

impl Nip05Ask {
    pub(super) fn token(&self) -> Arc<AtomicBool> { self.cancelled.clone() }

    /// The key the name stands for, and the relays its service names, asked
    /// through a Tor of the chain helper's own. Blocking: for a thread of its own.
    pub(super) fn run(&self, name: &str) -> Result<(String, Vec<String>), String> {
        use std::ffi::OsStr;
        if name.is_empty() || name.len() > 320 || !name.is_ascii() || name.chars().any(char::is_control) {
            return Err(tr("Not a name: alice or alice@domain", "Укажите имя в виде alice или alice@domain").to_owned());
        }
        let args = [OsStr::new("nip05"), OsStr::new("-"), self.state.as_os_str(), self.file.as_os_str(), OsStr::new("120")];
        let (ok, text, why) = helper_reply(&self.chain, &args, Some(name), Duration::from_secs(125), &self.cancelled)
            .map_err(|_| tr("The name service did not answer", "Сервис имён не ответил").to_owned())?;
        let key = text.lines().find_map(|line| line.strip_prefix("key=")).map(str::trim);
        match key {
            Some(key) if ok && key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) => {
                let relays = text.lines().filter_map(|line| line.strip_prefix("relay=")).map(|r| r.trim().to_owned()).collect();
                Ok((key.to_owned(), relays))
            }
            _ => Err(match why.trim() {
                "not a name: alice or alice@domain" => tr("Not a name: alice or alice@domain", "Укажите имя в виде alice или alice@domain"),
                "the name service does not know this name" => tr("The name service does not know this name.", "Сервису это имя неизвестно."),
                _ => tr("The name service did not answer", "Сервис имён не ответил"),
            }.to_owned()),
        }
    }
}

/// 0.5.3B: the WebTunnel bridges kept, as lines for the bridge editor.
pub(super) fn prepare_bridges(app: &App, mode: Mode, own: &mut String) {
    let saved = show_webtunnel(app);
    if mode == Mode::WebTunnel && own.trim().is_empty() {
        *own = saved.unwrap_or_default();
    }
}

/// Put freshly requested lines only into an empty, still open WebTunnel
/// editor. A request from the dashboard never fills a later editor.
fn empty_webtunnel_editor(app: &App) -> bool {
    app.get_sheet() == 12 && app.get_tor_mode() == Mode::WebTunnel.index() && app.get_tor_own_text().is_empty()
}

fn fill_editor(app: &App, requested_here: bool, lines: String) {
    if requested_here && empty_webtunnel_editor(app) {
        app.set_tor_own_text(lines.into());
    }
}

fn show_webtunnel(app: &App) -> Option<String> {
    let check = app.global::<ConnectionCheck>();
    let path = preference_path();
    let scratch = path.as_deref().map(crate::settings_directory);
    let kept = scratch.and_then(kept_webtunnel);
    check.set_has_webtunnel(kept.is_some());
    if !check.get_webtunnel_busy() {
        check.set_webtunnel_note(scratch.map(|dir| webtunnel_words(dir, &kept)).unwrap_or_default().into());
    }
    kept.map(|(lines, _)| lines)
}

fn asking_webtunnel(app: &App) {
    let check = app.global::<ConnectionCheck>();
    check.set_webtunnel_busy(true);
    check.set_webtunnel_note(tr("WebTunnel: asking the Tor Project for bridges…", "WebTunnel: запрашиваю мосты у Tor Project…").into());
}

fn fetch_webtunnel_now(app: &App) {
    let check = app.global::<ConnectionCheck>();
    if check.get_webtunnel_busy() { return; }
    let (Some(chain), Some(scratch)) = (helper("--chain"), preference_path().map(|path| crate::settings_directory(&path).to_path_buf())) else {
        check.set_webtunnel_note(tr("Could not start the bridge request.", "Не удалось запустить запрос мостов.").into());
        return;
    };
    let through_tor = if app.global::<crate::ui::Lamps>().get_tor_tone() == 1 {
        match lookup_tor() {
            Ok(route) => Some(route),
            Err(why) => { check.set_webtunnel_note(why.into()); return; }
        }
    } else { None };
    if through_tor.is_none() && !check.get_allow_bridge_download() {
        check.set_webtunnel_note(tr("Enable direct bridge download or connect to Tor first.", "Разрешите прямую загрузку мостов или сначала подключите Tor.").into());
        return;
    }
    // A refresh can replace automatically inserted lines, never a manual draft.
    let previous = kept_webtunnel(&scratch).map(|(lines, _)| lines);
    let center = app.global::<crate::ui::BearTransport>();
    let requested_center = check.get_center_open() && center.get_mode() == Mode::WebTunnel.index();
    let requested_here = app.get_sheet() == 12 && app.get_tor_mode() == Mode::WebTunnel.index();
    let cancelled = download_started(through_tor.is_some());
    asking_webtunnel(app);
    let weak = app.as_weak();
    let worker = std::thread::Builder::new().name("webtunnel-now".into()).spawn(move || {
        let route = through_tor.as_ref().map(|(mode, recipe)| (*mode, recipe.as_ref()));
        let result = ask_webtunnel(&chain, &scratch, route, None, &cancelled);
        let _ = weak.upgrade_in_event_loop(move |app| {
            if cancelled.load(Ordering::Acquire) { return; }
            let check = app.global::<ConnectionCheck>();
            download_finished(&app);
            if !preference_path().is_some_and(|path| crate::settings_directory(&path) == scratch) { return; }
            match result {
                Ok(lines) => {
                    show_webtunnel(&app);
                    let center = app.global::<crate::ui::BearTransport>();
                    if requested_center && check.get_center_open() && center.get_mode() == Mode::WebTunnel.index()
                        && center.get_only() < 0 && center.get_priority() < 0 && center.get_testing() < 0
                        && (center.get_own().is_empty() || previous.as_deref() == Some(center.get_own().as_str())) {
                        center.set_own(lines.clone().into());
                    }
                    if requested_here && app.get_sheet() == 12 && app.get_tor_mode() == Mode::WebTunnel.index()
                        && previous.as_deref() == Some(app.get_tor_own_text().as_str()) {
                        app.set_tor_own_text(lines.into());
                    } else {
                        fill_editor(&app, requested_here, lines);
                    }
                }
                Err(why) => check.set_webtunnel_note(fill(tr("WebTunnel: the last asking gave no bridges: {}", "WebTunnel: последний запрос не дал мостов: {}"), &[why]).into()),
            }
        });
    });
    if worker.is_err() {
        download_finished(app);
        check.set_webtunnel_note(tr("Could not start the bridge request.", "Не удалось запустить запрос мостов.").into());
    }
}

fn start_probe(targets: Targets, attempt: Attempt, bridges: Arc<str>) -> io::Result<Probe> {
    start_probe_with(targets, attempt, bridges, false)
}

fn start_probe_with(targets: Targets, mut attempt: Attempt, bridges: Arc<str>, fetch: bool) -> io::Result<Probe> {
    if tor::uses_snowflake(&bridges) {
        attempt.seconds = attempt.seconds.max(budget(Mode::Snowflake));
    }
    let download_budget = if fetch { download_timeout(targets.webtunnel_route.is_some()) } else { Duration::ZERO };
    let state = tempfile::Builder::new().prefix("grinsight-connect-").tempdir_in(&targets.scratch)?;
    let cache = check_cache(&targets.scratch, attempt.mode);
    let bridge = state.path().join(tor::FILE);
    std::fs::write(&bridge, bridges.as_bytes())?;
    let (send, reply) = mpsc::sync_channel(1);
    let began = Instant::now();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = cancelled.clone();
    let node_ready = Arc::new(AtomicBool::new(false));
    let node_seen = node_ready.clone();
    let confirming = Arc::new(AtomicBool::new(false));
    let second_round = confirming.clone();
    let fetched = Arc::new(Mutex::new(None));
    let found = fetched.clone();
    std::thread::Builder::new().name("connection-check".into()).spawn(move || {
        // 0.5.3: WebTunnel without bridges of its own: fetched first
        if fetch {
            let text = fetch_webtunnel(&targets, &worker).and_then(|lines| tor::file_text(Mode::WebTunnel, &lines).ok());
            let Some(text) = text.filter(|text| std::fs::write(&bridge, text.as_bytes()).is_ok()) else {
                let _ = send.send(Err(ProbeError::Download));
                return;
            };
            if let Ok(mut slot) = found.lock() { *slot = Some(Arc::from(text)); }
        }
        let sample = |seconds| {
            let now = Instant::now();
            let deadline = now.checked_add(Duration::from_secs(seconds).saturating_add(RECEIPT_GRACE)).unwrap_or(now);
            targets.probe(state.path(), &cache, &bridge, deadline, seconds, &worker, &node_seen)
        };
        let result = sample(attempt.seconds).and_then(|first| {
            if !first.node || worker.load(Ordering::Acquire) { return Ok(Evidence::default()); }
            second_round.store(true, Ordering::Release);
            let pause = Instant::now();
            while pause.elapsed() < STABILITY_GAP && !worker.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(100));
            }
            if !worker.load(Ordering::Acquire) {
                return sample(attempt.seconds.min(RECHECK_SECONDS)).map(|second| first.confirmed_by(second));
            }
            Ok(Evidence::default())
        });
        let _ = send.send(result);
    })?;
    Ok(Probe { attempt, priority_only: false, download_budget, bridges, fetched, began, cancelled, node_ready, confirming, reply })
}

fn start_next(state: &mut State) {
    let Some(check) = &mut state.check else { return };
    while let Some(attempt) = check.remaining.pop_front() {
        // An explicit priority is scoped to this check. Never change transports
        // or permit an unbridged fallback when the preferred bridge fails.
        let preferred = check.preferred.take();
        let attempt = if let Some((mode, _)) = preferred.as_ref() {
            check.remaining.push_front(attempt);
            Attempt { mode: *mode, seconds: attempt.seconds }
        } else { attempt };
        let tried = match recipe(preferred.as_ref().or(check.saved.as_ref()), attempt.mode, &check.own) {
            // 0.5.3: WebTunnel without lines of its own gets them fetched
            Err(_) if attempt.mode == Mode::WebTunnel && check.own.trim().is_empty() => start_probe_with(check.targets.clone(), attempt, Arc::from(""), true),
            other => other.map_err(|_| io::Error::other("invalid Tor bridge settings"))
                .and_then(|bridges| start_probe(check.targets.clone(), attempt, bridges)),
        };
        match tried {
            Ok(mut probe) => {
                probe.priority_only = preferred.is_some();
                check.probing = Some(probe);
                state.outcome = None;
                return;
            }
            Err(_) => state.outcome = Some(Outcome::SetupError),
        }
    }
    state.check = None;
    state.outcome.get_or_insert(Outcome::NoReply);
}

/// 0.5.2: a result of a check that runs in the background, shown to the
/// owner. While the bridge editor is open (the owner may be away copying a
/// bridge from a web page) it waits behind it and opens when the editor
/// closes, instead of covering the line being pasted.
fn surface(app: &App, open: bool) {
    let check = app.global::<ConnectionCheck>();
    if open && app.get_sheet() == 12 {
        check.set_return_after_bridges(true);
    } else {
        check.set_open(open);
    }
}

pub(super) fn begin(app: &App) {
    if !STATE.with(|state| state.borrow().can_repeat_check()) { return; }
    let global = app.global::<ConnectionCheck>();
    if global.get_busy() { return; }
    if STATE.with(|state| state.borrow().partial_setup()) {
        start_setup(app, None);
    } else if pending() {
        if STATE.with(|s| s.borrow().setup == Some(SetupStage::Running)) { return; }
        let sync = STATE.with(|s| s.borrow().retry_with_direct_sync());
        submit_decision(app, Decision::Start(sync));
    } else {
        // 0.4.9A: «Check» on a chosen route shows its progress in the
        // connection window. If the way in use answers, nothing is applied
        // and nothing restarts; only another way that answers is switched to.
        cancel_checks();
        global.set_error("".into());
        global.set_open(true);
        run(app, global.get_blocked(), CheckKind::Foreground, None);
    }
}

#[derive(Clone, Copy)]
enum Decision { Direct { declined: bool }, Start(bool), Offline, Revoke { interrupted: bool, failure: Outcome } }

fn answer_automatic(app: &App, yes: bool) {
    if app.global::<ConnectionCheck>().get_busy() { return; }
    let stage = STATE.with(|state| state.borrow().setup);
    match (stage, yes) {
        (Some(SetupStage::Automatic), true) => {
            STATE.with(|state| state.borrow_mut().setup = Some(SetupStage::Sync));
            show(app);
        }
        (Some(SetupStage::Automatic | SetupStage::Failed), false) =>
            submit_decision(app, Decision::Direct { declined: stage == Some(SetupStage::Automatic) }),
        _ => {}
    }
}

fn answer_sync(app: &App, now: bool) {
    if STATE.with(|state| state.borrow().setup == Some(SetupStage::Sync)) {
        submit_decision(app, Decision::Start(now));
    }
}

fn start_setup(app: &App, choice: Option<(Mode, String)>) {
    cancel_checks();
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.setup = Some(SetupStage::Running);
        let now = Instant::now();
        state.setup_started = Some(now);
        state.next_sync_renewal = now.checked_add(RENEW_SYNC_EVERY);
        state.retry_sync_revision = None;
        state.setup_result = None;
    });
    run(app, app.global::<ConnectionCheck>().get_blocked(), CheckKind::Setup, choice);
    if !STATE.with(|state| state.borrow().check.is_some()) {
        fail_setup(app, false);
    }
}

fn fail_setup(app: &App, interrupted: bool) {
    // Carry the actual failure across revocation of temporary sync. Cancelling
    // the probe or receiving a status update clears the transient UI outcome.
    let failure = STATE.with(|s| match s.borrow().outcome {
        Some(reason @ (Outcome::SetupError | Outcome::DownloadFailed | Outcome::ApplyFailed | Outcome::TimedOut)) => reason,
        _ => Outcome::NoReply,
    });
    cancel_checks();
    // A partial result already installed a Tor route. A failed recheck
    // leaves it in use and needs no first-login decision or revocation.
    let has_route = STATE.with(|state| state.borrow().status.as_ref()
        .is_some_and(|status| status.route != Route::Pending));
    if has_route {
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            state.setup = None;
            state.outcome = (!interrupted).then_some(failure);
        });
        surface(app, !interrupted);
        show(app);
        return;
    }
    let temporary = STATE.with(|state| {
        state.borrow().status.as_ref().is_some_and(|status| status.temporary_sync)
    });
    if temporary {
        submit_decision(app, Decision::Revoke { interrupted, failure });
    } else {
        show_failure(app, interrupted, failure);
    }
}

fn show_failure(app: &App, interrupted: bool, failure: Outcome) {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.setup = Some(SetupStage::Failed);
        state.setup_interrupted = interrupted;
        state.outcome = Some(failure);
    });
    show(app);
}

// Only the visible login question may apply the phone default. A retry
// after a failed check (including after restart) keeps the saved choice.
fn setup_sync_tor(status: &HostStatus, stage: Option<SetupStage>, selected: bool) -> bool {
    if stage == Some(SetupStage::Sync) {
        selected
    } else {
        !status.asked || status.sync_over_tor
    }
}

fn submit_decision(app: &App, decision: Decision) {
    submit_with_method(app, decision, None);
}

fn submit_with_method(app: &App, decision: Decision, method: Option<(Mode, String)>) {
    let global = app.global::<ConnectionCheck>();
    if global.get_busy() { return; }
    let expected = STATE.with(|state| {
        let state = state.borrow();
        state.status.as_ref().filter(|_| state.unlocked)
            .map(|status| (status.route, status.revision,
                setup_sync_tor(status, state.setup, global.get_setup_chain_tor())))
    });
    let (Some((way, revision, sync_tor)), Some(host)) = (expected, client()) else {
        show_error(app);
        return;
    };
    let wizard = app.global::<crate::ui::Onboarding>();
    let onboarding = wizard.get_pending() && matches!(decision, Decision::Start(_) | Decision::Direct { .. });
    let chain = match decision {
        Decision::Start(_) if onboarding => Some(wizard.get_chain()),
        Decision::Start(_) => Some(sync_tor),
        _ => None,
    };
    let profile = chain.filter(|_| onboarding).map(|_| match wizard.get_mode() {
        0 => 1, // all Tor
        3 => 2, // address payments
        _ => 0, // custom
    });
    let nostr_direct = profile.map(|id| id == 2 || (id == 0 && !wizard.get_nostr_tor()));
    let mut params = match decision {
        Decision::Direct { declined } => json!({"action":"direct","consent":true,"decline_automatic":declined}),
        Decision::Start(now) => json!({"action":"checking","temporary_sync":now,"temporary_only":now && !onboarding,"consent":now,"sync_over_tor":chain,"nostr_direct":nostr_direct,"route_profile":profile,"confirmed":nostr_direct}),
        Decision::Offline => json!({"action":"offline"}),
        Decision::Revoke { .. } => json!({"action":"stop_temporary_sync"}),
    };
    if let Some(fields) = params.as_object_mut().filter(|_| !matches!(decision, Decision::Revoke { .. })) {
        fields.insert("expected_way".into(), json!(way.word()));
        fields.insert("expected_revision".into(), json!(revision));
    }
    global.set_error("".into());
    global.set_busy(true);
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        let global = app.global::<ConnectionCheck>();
        global.set_busy(false);
        let receipt = result.ok().as_ref().and_then(HostStatus::read);
        let accepted = receipt.as_ref().is_some_and(|status| match decision {
            Decision::Direct { declined } => status.direct() && status.asked && status.declined == declined,
            Decision::Start(now) => status.route == Route::Pending && status.asked && status.temporary_sync == now
                && chain.is_none_or(|on| status.sync_over_tor == on)
                && profile.is_none_or(|id| id == status.route_profile)
                && nostr_direct.is_none_or(|on| status.nostr_direct == on),
            Decision::Offline => status.route == Route::Pending && status.asked && !status.temporary_sync,
            Decision::Revoke { .. } => !status.temporary_sync,
        });
        if let Some(status) = receipt { update(app, status); }
        if !accepted {
            if matches!(decision, Decision::Revoke { .. }) {
                app.invoke_leave();
                app.set_login_error(tr("The connection preference could not be saved.", "Не удалось сохранить настройку подключения.").into());
            } else {
                show_error(app);
            }
            return;
        }
        if onboarding {
            let wizard = app.global::<crate::ui::Onboarding>();
            wizard.set_pending(false);
            wizard.set_redo(false);
            let _ = app.global::<crate::ui::Settings>().invoke_save();
        }
        match decision {
            Decision::Direct { .. } => {
                STATE.with(|state| state.borrow_mut().setup = Some(SetupStage::DirectNotice));
                global.set_open(false);
            }
            Decision::Start(_) => start_setup(app, method),
            Decision::Offline => {
                STATE.with(|state| state.borrow_mut().setup = Some(SetupStage::Offline));
                global.set_open(false);
            }
            Decision::Revoke { interrupted, failure } => {
                // Never carry a one-check exception for a Tor-only profile
                // into another attempt or across a lock / detached activity.
                STATE.with(|s| s.borrow_mut().after_revocation(revision, interrupted));
                show_failure(app, interrupted, failure);
            }
        }
        show(app);
        super::finish_open_if_ready(app);
        if app.get_page() == 1 { refresh(app); }
    });
}

fn choose(app: &App, value: bool, start: bool) {
    if !preference_path().is_some_and(|path| remember_blocked(&path, value).is_ok()) {
        show_error(app);
        return;
    }
    let check = app.global::<ConnectionCheck>();
    check.set_error("".into());
    check.set_blocked(value);
    if start {
        run(app, value, CheckKind::Foreground, None);
    }
}

fn show_error(app: &App) {
    app.global::<ConnectionCheck>().set_error(tr(
        "The connection preference could not be saved.", "Не удалось сохранить настройку подключения.",
    ).into());
}

/// 0.5.3: the ways the owner ticked to be checked (all of them unless they
/// took some away): direct, obfs4, Snowflake, WebTunnel. Own lines are
/// always checked.
fn ticked_ways(app: &App) -> [bool; 4] {
    let check = app.global::<ConnectionCheck>();
    [check.get_try_direct(), check.get_try_obfs4(), check.get_try_snowflake(), check.get_try_webtunnel()]
}

fn ticked(ways: [bool; 4], mode: Mode) -> bool {
    match mode {
        Mode::Direct => ways[0],
        Mode::Obfs4 => ways[1],
        Mode::Snowflake => ways[2],
        Mode::WebTunnel => ways[3],
        Mode::Own => true,
    }
}

fn run(app: &App, blocked: bool, kind: CheckKind, choice: Option<(Mode, String)>) {
    let ways = ticked_ways(app);
    let result = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if !state.unlocked { return false; }
        if state.partial_setup() && kind == CheckKind::Foreground {
            state.setup = None;
        }
        // A previous offer must never apply an older bridge after a new check fails.
        state.suggestion = None;
        state.bridge_draft = choice.as_ref().filter(|(mode, _)| matches!(mode, Mode::Own | Mode::WebTunnel)).cloned();
        let Some(status) = state.status.as_ref() else { return false };
        let Some(targets) = Targets::from_status(app, status) else { return false };
        let expected = status.route;
        let revision = status.revision;
        let saved = if choice.is_none() {
            match status.route {
                Route::Tor(mode) => Some((mode, status.bridges.clone())),
                _ => None,
            }
        } else { None };
        // A pending host has no active receipt. Once setup has consent, honour the
        // owner's existing private bridge lines just as a foreground recheck does.
        let bridge = choice.clone().or_else(|| {
            if saved.is_some() { return None; }
            bridge_choice().filter(|(mode, _)| kind != CheckKind::Setup || matches!(mode, Mode::Own | Mode::WebTunnel))
        });
        let remaining = if let Some((mode, _)) = choice {
            [Attempt { mode, seconds: budget(mode) }].into()
        } else {
            let mut planned = plan(saved.as_ref().map(|(mode, _)| *mode).or_else(|| bridge.as_ref().map(|(mode, _)| *mode)),
                blocked, with(|f| f.tor_program));
            planned.retain(|attempt| ticked(ways, attempt.mode));
            planned
        };
        let own = bridge.map(|(_, lines)| lines).unwrap_or_default();
        state.bridge_program_failed = false;
        state.outcome = remaining.is_empty().then_some(Outcome::SetupError);
        let preferred = if kind == CheckKind::Foreground && saved.is_none() && remaining.len() == 1 {
            remaining.front().and_then(|a| bear_transport::preferred(app, a.mode, &own))
        } else { None };
        state.check = Some(Check { targets, own, preferred, saved, expected, revision, kind, remaining, probing: None, stopped: false });
        start_next(&mut state);
        true
    });
    if !result {
        STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::SetupError));
    }
    show(app);
}

pub(super) fn manual_tor(app: &App, mode: Mode, own: &str) -> bool {
    if !managed() { return false; }
    app.global::<ConnectionCheck>().set_open(true);
    let choice = Some((mode, own.into()));
    app.global::<ConnectionCheck>().set_return_after_bridges(false);
    if STATE.with(|state| state.borrow().retry_with_direct_sync()) {
        submit_with_method(app, Decision::Start(true), choice);
    } else if STATE.with(|state| {
        let state = state.borrow();
        matches!(state.setup, Some(SetupStage::Failed | SetupStage::Running)) || state.partial_setup()
    }) {
        start_setup(app, choice);
    } else {
        run(app, false, CheckKind::Foreground, choice);
    }
    true
}

fn skip(app: &App) {
    STATE.with(|state| {
        if let Some(probe) = state.borrow().check.as_ref().and_then(|check| check.probing.as_ref()) {
            probe.cancelled.store(true, Ordering::Release);
        }
    });
    show(app);
}

pub(super) fn stop(app: &App) {
    if app.global::<ConnectionCheck>().get_busy() { return; }
    if STATE.with(|state| state.borrow().setup == Some(SetupStage::Running)) {
        fail_setup(app, true);
        return;
    }
    cancel_checks();
    app.global::<ConnectionCheck>().set_open(false);
    show(app);
}

pub(super) fn leave(app: Option<&App>) {
    if let Some(app) = app { bear_transport::clear(app); }
    cancel_lookups(app);
    if let Some(app) = app {
        app.global::<ConnectionCheck>().set_allow_bridge_download(false);
        app.global::<ConnectionCheck>().set_temporary_sync(false);
    }
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = None; }
    cancel_checks();
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.unlocked = false;
        state.last_bridge_check = None;
        state.bridge_draft = None;
        state.center_draft = None;
        state.setup = None;
        state.setup_started = None;
        state.next_sync_renewal = None;
        state.retry_sync_revision = None;
        state.setup_completed = None;
        state.setup_result = None;
        state.suggestion = None;
    });
}

fn cancel_checks() {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(check) = &mut state.check {
            check.remaining.clear();
            check.stopped = true;
            if let Some(probe) = &check.probing {
                probe.cancelled.store(true, Ordering::Release);
            }
        }
        state.outcome = None;
        state.startup = None;
    });
}

fn publish_release_recipe() {
    let allowed = STATE.with(|state| {
        let state = state.borrow();
        state.status.as_ref().filter(|status| state.unlocked && status.route != Route::Pending)
            .map(|status| (status.direct(), status.bridges.clone()))
    });
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = allowed; }
}

pub(super) fn forget_host(app: &App) {
    cancel_lookups(Some(app));
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = None; }
    STATE.with(|state| *state.borrow_mut() = State::default());
    let check = app.global::<ConnectionCheck>();
    check.set_available(false);
    check.set_open(false);
    check.set_return_after_bridges(false);
    check.set_busy(false);
    show(app);
}

pub(super) fn update(app: &App, status: HostStatus) {
    if STATE.with(|state| state.borrow().status.as_ref().and_then(|old| old.revision)
        .zip(status.revision).is_some_and(|(old, new)| new < old))
    {
        return;
    }
    if STATE.with(|state| state.borrow().status.as_ref().is_some_and(|old|
        old.route != status.route || old.route_profile != status.route_profile || old.bridges != status.bridges || old.nostr_direct != status.nostr_direct
            || old.sync_over_tor != status.sync_over_tor || old.network != status.network
            || old.nostr != status.nostr || old.relays != status.relays))
    {
        cancel_lookups(Some(app));
        cancel_checks();
    } else if STATE.with(|state| state.borrow().status.as_ref().is_some_and(|old| old.revision != status.revision)) {
        // An in-flight receipt also checks the revision. Do not interrupt
        // unrelated bridge requests and NIP-05 lookups on the same route.
        bear_transport::clear_wss(app);
    }
    let direct = status.direct();
    crate::set_direct(direct);
    let tor_on = matches!(status.route, Route::Tor(_));
    crate::set_tor_off(!tor_on);
    let check = app.global::<ConnectionCheck>();
    check.set_uses_tor(tor_on);
    check.set_sync_over_tor(tor_on && status.sync_over_tor);
    check.set_nostr_direct(status.direct_nostr());
    check.set_route_profile(status.route_profile);
    check.set_board_wants_direct(status.board_wants_direct);
    check.set_exchange_wants_direct(status.exchange_wants_direct);
    check.set_board_forced_tor(status.board_forced_tor);
    check.set_exchange_forced_tor(status.exchange_forced_tor);
    check.set_glaux_paused(status.glaux_paused);
    app.set_direct_post(direct);
    app.set_tor_on(tor_on);
    let settings = app.global::<Settings>();
    settings.set_direct_chat(status.direct_nostr() && status.nostr);
    settings.set_payments_without_tor(status.direct_nostr() && status.nostr);
    settings.set_chat_proxy("".into());
    app.global::<ConnectionCheck>().set_managed(true);
    let saved = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.bridge_import_warning = status.legacy_bridges_unreadable;
        let saved = (status.route, status.checked, status.consent);
        if state.suggestion.as_ref().is_some_and(|offer| !offer.matches_status(&status, app.get_testnet())) {
            state.suggestion = None;
        }
        state.status = Some(status);
        (state.mirror != Some(saved)).then_some(saved)
    });
    publish_release_recipe();
    if let Some((route, checked, consent)) = saved {
        if preference_path().is_some_and(|path| write_preferences(&path, |prefs| {
            prefs.insert("connection_way", route.word().into());
            for (key, at) in [("connection_checked", checked), ("direct_consent", consent)] {
                if let Some(at) = at { prefs.insert(key, at.to_string()); } else { prefs.remove(key); }
            }
            if route != Route::Direct { prefs.remove("direct_launches"); }
        }).is_ok()) {
            STATE.with(|state| state.borrow_mut().mirror = saved);
        }
    }
    app.global::<ConnectionCheck>().set_available(available());
    super::tor_way(app);
    if check.get_webtunnel_note().is_empty() { show_webtunnel(app); }
    show(app);
}

pub(super) fn bridge_import_warning() -> bool {
    STATE.with(|state| state.borrow().bridge_import_warning)
}

fn set_route(app: &App, target: Route, params: Value, proof: Option<Success>) {
    let Some(host) = client() else { show_error(app); return };
    let global = app.global::<ConnectionCheck>();
    if global.get_busy() { return; }
    global.set_busy(true);
    global.set_error("".into());
    STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::Applying));
    show(app);
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        let check = app.global::<ConnectionCheck>();
        check.set_busy(false);
        let receipt = result.ok().as_ref().and_then(HostStatus::read);
        let applied = receipt.as_ref().is_some_and(|status| {
            status.route == target && proof.as_ref().is_none_or(|proof| status.checked.is_some()
                && status.bridges.as_ref() == proof.bridges.as_str()
                && (!proof.nostr || status.verified_relays.as_ref() == Some(&proof.relays)))
        });
        if let Some(status) = receipt {
            update(app, status);
        }
        if applied {
            if let (Some(path), Some((_, recipe))) = (tor_file(), selected_tor()) {
                // This file is a prior preference for legacy and Direct mode.
                // The host's connection receipt always controls the live route.
                let _ = crate::replace_settings(&path, &recipe)
                    .and_then(|dir| crate::sync_settings_directory(&dir));
            }
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                state.bridge_draft = None;
                state.center_draft = None;
                if let Some(proof) = proof {
                    state.outcome = Some(proof.outcome());
                    if proof.kind == CheckKind::Setup {
                        state.setup = Some(SetupStage::Success);
                        state.setup_result = Some((proof.mode, proof.relays.len(), proof.relay_total));
                        state.setup_completed = Some(Instant::now());
                    }
                } else {
                    state.outcome = None;
                }
            });
            if target == Route::Direct { check.set_open(false); }
            if app.get_page() != 0 { refresh(app); }
        } else {
            STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::ApplyFailed));
            if STATE.with(|state| state.borrow().setup == Some(SetupStage::Running)) {
                fail_setup(app, false);
                return;
            }
            surface(app, true);
            show_error(app);
        }
        show(app);
    });
}

fn activate(app: &App, proof: Success) {
    let route = Route::Tor(proof.mode);
    let mut params = json!({ "action":"tor", "way":route.word(), "bridges":proof.bridges,
        "checked":true, "network":proof.network, "expected_way":proof.expected.word(), "expected_revision":proof.revision });
    if let Some(fields) = params.as_object_mut().filter(|_| proof.nostr) {
        fields.insert("verified_relays".into(), json!(proof.relays));
    }
    set_route(app, route, params, Some(proof));
}

pub(super) fn request_direct(app: &App) {
    let check = app.global::<ConnectionCheck>();
    if !available() || check.get_busy() { return; }
    if STATE.with(|state| {
        let state = state.borrow();
        !state.unlocked || state.status.as_ref().is_some_and(HostStatus::direct)
    }) { return; }
    stop(app);
    check.set_open(true);
    STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::ConfirmDirect));
    show(app);
}

fn confirm_direct(app: &App) {
    if let Some(params) = STATE.with(|state| direct_params(&state.borrow())) {
        set_route(app, Route::Direct, params, None);
    }
}

fn direct_params(state: &State) -> Option<Value> {
    if state.outcome != Some(Outcome::ConfirmDirect) { return None; }
    let status = state.status.as_ref().filter(|status| !status.direct())?;
    Some(json!({"action":"direct","consent":true,"expected_way":status.route.word(),"expected_revision":status.revision}))
}

fn set_route_profile(app: &App, id: i32) {
    let check = app.global::<ConnectionCheck>();
    if !(0..=2).contains(&id) || !check.get_uses_tor() || check.get_busy() { return; }
    let Some(revision) = STATE.with(|state| state.borrow().status.as_ref().and_then(|s| s.revision)) else { return };
    let Some(host) = client() else { return };
    check.set_busy(true);
    let params = json!({"action":"route_profile", "route_profile":id, "confirmed":true, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        app.global::<ConnectionCheck>().set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read).filter(|s| matches!(s.route, Route::Tor(_)) && s.route_profile == id) {
            Some(status) => update(app, status),
            None => show_error(app),
        }
        show(app);
    });
}

fn set_module_route(app: &App, id: i32, direct: bool) {
    use crate::ui::Marketplace;
    let check = app.global::<ConnectionCheck>();
    let modules = app.global::<Marketplace>();
    if app.get_page() != 1 || check.get_busy() || check.get_pending() || !check.get_uses_tor() { return; }
    let (action, grant) = match id {
        2 if modules.get_exchange_enabled() && !modules.get_exchange_busy() => ("exchange_route", "exchange-direct-only"),
        5 if modules.get_board_enabled() && !modules.get_board_busy() => ("board_route", "board-direct-only"),
        _ => return,
    };
    let Some(revision) = STATE.with(|s| s.borrow().status.as_ref().and_then(|s| s.revision)) else { return };
    let Some(host) = client() else { return };
    check.set_busy(true);
    let params = json!({"action":action, "enabled":direct, "confirmed":true, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        let check = app.global::<ConnectionCheck>();
        check.set_busy(false);
        if app.get_page() != 1 { return; }
        let status = result.ok().as_ref().and_then(HostStatus::read).filter(|s| {
            let (wants, forced) = if id == 2 { (s.exchange_wants_direct, s.exchange_forced_tor) }
                else { (s.board_wants_direct, s.board_forced_tor) };
            matches!(s.route, Route::Tor(_)) && s.revision == revision.checked_add(1)
                && s.route_profile == 0 && wants == direct && forced != direct
        });
        let Some(status) = status else { show_error(app); show(app); return };
        let accepted = status.revision;
        update(app, status);
        if STATE.with(|s| s.borrow().status.as_ref().and_then(|s| s.revision)) == accepted {
            app.global::<Marketplace>().invoke_configure(grant.into(), direct);
        }
        show(app);
    });
}

fn set_nostr_direct(app: &App, on: bool) {
    let check = app.global::<ConnectionCheck>();
    if !check.get_uses_tor() || check.get_busy() { return; }
    let Some(revision) = STATE.with(|state| state.borrow().status.as_ref().and_then(|s| s.revision)) else { return };
    let Some(host) = client() else { return };
    check.set_busy(true);
    let params = json!({"action":"nostr_route", "nostr_direct":on, "confirmed":true, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        app.global::<ConnectionCheck>().set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read).filter(|s| matches!(s.route, Route::Tor(_)) && s.nostr_direct == on) {
            Some(status) => update(app, status),
            None => show_error(app),
        }
        show(app);
    });
}

fn set_sync_over_tor(app: &App, on: bool) {
    let check = app.global::<ConnectionCheck>();
    let revision = STATE.with(|state| state.borrow().status.as_ref().and_then(|status| status.revision));
    let saved = || STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| status.sync_over_tor));
    let Some(host) = client().filter(|_| !check.get_busy()) else {
        // the switch goes back to what the wallet uses
        check.set_sync_over_tor(saved());
        return;
    };
    check.set_busy(true);
    let params = json!({"action": "sync_over_tor", "enabled": on, "confirmed": true, "expected_revision": revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        let check = app.global::<ConnectionCheck>();
        check.set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read) {
            Some(status) => update(app, status),
            None => {
                check.set_sync_over_tor(STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| status.sync_over_tor)));
                show_error(app);
            }
        }
        show(app);
    });
}

pub(super) fn back_to_tor(app: &App) {
    if !available() || app.global::<ConnectionCheck>().get_busy() { return; }
    let proposed = STATE.with(|state| state.borrow_mut().suggestion.take());
    if let Some(mut proposed) = proposed {
        proposed.kind = CheckKind::Return;
        app.global::<ConnectionCheck>().set_open(true);
        activate(app, proposed);
    } else {
        app.global::<ConnectionCheck>().set_open(true);
        run(app, app.global::<ConnectionCheck>().get_blocked(), CheckKind::Return, None);
    }
}

fn set_no_ask(app: &App, value: bool) {
    if !preference_path().is_some_and(|path| write_preferences(&path, |prefs| {
        prefs.insert("direct_no_ask", if value { "on" } else { "off" }.into());
    }).is_ok()) {
        show_error(app);
        return;
    }
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.no_ask = value;
        if value { state.suggestion = None; }
    });
    show(app);
}

enum Step { Idle, Refresh, Failed, Success(Success) }

impl Success {
    fn outcome(&self) -> Outcome {
        if self.nostr && self.relays.is_empty() {
            Outcome::NodeOnly(self.mode)
        } else {
            Outcome::Verified(self.mode, self.nostr)
        }
    }

    fn apply_immediately(&self) -> bool {
        self.kind != CheckKind::Background
            && (self.expected != Route::Direct || matches!(self.kind, CheckKind::Return | CheckKind::Setup))
    }

    fn matches_status(&self, status: &HostStatus, testnet: bool) -> bool {
        self.expected == status.route && self.revision == status.revision
            && (self.network == "test") == status.network.unwrap_or(testnet)
    }
}

#[cfg(test)]
fn advance(state: &mut State) -> Step { advance_at(state, Instant::now()) }

fn advance_at(state: &mut State, now: Instant) -> Step {
    let Some(check) = &mut state.check else { return Step::Idle };
    let Some(probe) = &check.probing else { return Step::Idle };
    let result = match probe.reply.try_recv() {
        Ok(result) if !probe.cancelled.load(Ordering::Acquire) && !check.stopped => match result {
            Ok(evidence) => evidence,
            Err(ProbeStart) => {
                state.outcome = Some(Outcome::SetupError);
                Evidence::default()
            }
            Err(ProbeError::Download) => {
                state.outcome = Some(Outcome::DownloadFailed);
                Evidence::default()
            }
            Err(BridgeProgramFailed) => {
                state.bridge_program_failed = true;
                check.remaining.retain(|attempt| matches!(attempt.mode, Mode::Direct | Mode::Own));
                Evidence::default()
            }
        },
        Err(mpsc::TryRecvError::Empty) if !probe.cancelled.load(Ordering::Acquire) && !check.stopped => {
            if now.saturating_duration_since(probe.began) < probe.maximum() { return Step::Refresh; }
            probe.cancelled.store(true, Ordering::Release);
            state.outcome = Some(Outcome::TimedOut);
            Evidence::default()
        }
        Err(mpsc::TryRecvError::Disconnected) if !check.stopped && !probe.cancelled.load(Ordering::Acquire) => {
            state.outcome = Some(Outcome::SetupError);
            Evidence::default()
        }
        _ => Evidence::default(),
    };
    if check.stopped {
        state.check = None;
        return Step::Refresh;
    }
    // Only the queued full attempt can authorize saving the pool. Selecting
    // "use this bridge only" is an ordinary one-entry attempt, not a star.
    if result.node && !probe.priority_only {
        let mode = probe.attempt.mode;
        let fetched = probe.fetched.lock().ok().and_then(|slot| slot.clone());
        let bridges = fetched.unwrap_or_else(|| probe.bridges.clone()).to_string();
        state.last_bridge_check = Some((mode, bridges.clone(), probe.began.elapsed()));
        let success = Success { mode, bridges, expected: check.expected, revision: check.revision,
            network: check.targets.network, nostr: check.targets.nostr, kind: check.kind,
            relays: answering_relays(&check.targets.relays, result.mask), relay_total: check.targets.relays.len() };
        state.check = None;
        return Step::Success(success);
    }
    let setup = check.kind == CheckKind::Setup;
    check.probing = None;
    start_next(state);
    if setup && state.check.is_none() { Step::Failed } else { Step::Refresh }
}

pub(super) fn tick(app: &App) {
    tick_at(app, Instant::now());
}

fn tick_at(app: &App, now: Instant) {
    tick_bridges(app, now);
    let expired = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.setup == Some(SetupStage::Success) && !matches!(state.outcome, Some(Outcome::NodeOnly(_)))
            && state.setup_completed.is_some_and(|time| now.saturating_duration_since(time) >= Duration::from_secs(10)) {
            state.setup = None;
            state.setup_completed = None;
            true
        } else {
            false
        }
    });
    if expired { show(app); }
    if !app.global::<Settings>().get_choose_language() {
        let startup = STATE.with(|state| state.borrow_mut().startup.take());
        if let Some(kind) = startup {
            let check = app.global::<ConnectionCheck>();
            if kind == CheckKind::Foreground {
                begin(app);
            } else {
                run(app, check.get_blocked(), kind, None);
            }
        }
    }
    let step = STATE.with(|state| advance_at(&mut state.borrow_mut(), now));
    if let Some(revision) = STATE.with(|state| state.borrow_mut().due_sync_renewal(now)) {
        if let Some(host) = client() {
            // A rejected or delayed renewal never creates another lease.
            // The wallet poll owns status updates, including lease expiry.
            let params = json!({"action":"renew_temporary_sync","expected_revision":revision});
            spawn(app, move || { let _ = host.call("host.connection", params, super::QUICK); }, |_, ()| {});
        }
    }
    if let Step::Success(success) = &step {
        if !STATE.with(|state| state.borrow().status.as_ref().is_some_and(|s| success.matches_status(s, app.get_testnet()))) {
            show(app);
            return;
        }
        if !matches!(success.mode, Mode::WebTunnel | Mode::Own) {
            refresh_webtunnel(app, success.mode, &success.bridges);
        }
    }
    match step {
        Step::Idle => {}
        Step::Refresh => show(app),
        Step::Failed => fail_setup(app, false),
        // Keep live helpers when both the route and the confirmed endpoints are unchanged.
        Step::Success(success) if success.kind == CheckKind::Foreground && STATE.with(|state| state.borrow().status.as_ref()
            .is_some_and(|status| success.matches_status(status, app.get_testnet())
                && status.route == Route::Tor(success.mode) && status.bridges.as_ref() == success.bridges.as_str()
                && (!success.nostr || status.verified_relays.as_ref() == Some(&success.relays)))) =>
        {
            STATE.with(|state| state.borrow_mut().outcome = Some(success.outcome()));
            show(app);
        }
        Step::Success(success) if success.apply_immediately() => activate(app, success),
        Step::Success(success) => {
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                if state.status.as_ref().is_some_and(|status| status.direct() && success.matches_status(status, app.get_testnet()))
                    && (success.kind != CheckKind::Background || !state.no_ask)
                {
                    if success.kind != CheckKind::Background {
                        state.outcome = Some(success.outcome());
                    }
                    state.suggestion = Some(success);
                }
            });
            show(app);
        }
    }
}

pub(super) fn show(app: &App) {
    let global = app.global::<ConnectionCheck>();
    STATE.with(|state| {
        let state = state.borrow();
        global.set_status(state.status.as_ref().map_or_else(String::new, HostStatus::words).into());
        global.set_pending(state.status.as_ref().is_some_and(|status| status.route == Route::Pending));
        global.set_temporary_sync(state.unlocked && state.status.as_ref()
            .is_some_and(|status| status.route == Route::Pending && status.temporary_sync));
        global.set_migrated_without_tor(state.status.as_ref().is_some_and(|status| status.previous_direct));
        global.set_direct_active(state.status.as_ref().is_some_and(HostStatus::direct));
        global.set_no_ask(state.no_ask);
        let setup = state.setup.unwrap_or(SetupStage::Hidden);
        if global.get_setup_stage() != setup {
            global.set_setup_help(false);
            global.set_setup_stage(setup);
        }
        global.set_setup_interrupted(state.setup_interrupted);
        if let Some((mode, answered, total)) = state.setup_result {
            global.set_setup_way(mode_name(mode).into());
            global.set_relay_answered(i32::try_from(answered).unwrap_or_default());
            global.set_relay_total(i32::try_from(total).unwrap_or_default());
        }
        global.set_offer(state.suggestion.as_ref().map_or_else(String::new, |offer|
            fill(tr("Tor is available again via {}. Back to Tor?", "Tor снова доступен через {}. Вернуться на Tor?"),
                &[mode_name(offer.mode)])).into());
        if let Some(probe) = state.check.as_ref().and_then(|check| check.probing.as_ref()) {
            let max = probe.maximum();
            let elapsed = probe.began.elapsed().min(max);
            global.set_stage(ConnectionStage::Running);
            global.set_progress(elapsed.div_duration_f32(max));
            let attempt = if probe.fetching() {
                tr("WebTunnel: asking the Tor Project for bridges…", "WebTunnel: запрашиваю мосты у Tor Project…").into()
            } else if probe.confirming.load(Ordering::Acquire) {
                fill(tr("Checking {} again for stability", "Повторно проверяем устойчивость: {}"), &[mode_name(probe.attempt.mode)])
            } else if probe.node_ready.load(Ordering::Acquire) && state.check.as_ref().is_some_and(|check| check.targets.nostr) {
                tr("Nostr relays", "Релеи Nostr").into()
            } else {
                fill(tr("Trying: {}", "Пробуем: {}"), &[mode_name(probe.attempt.mode)])
            };
            let attempt = if probe.priority_only {
                format!("★ {} · {attempt}", tr("Priority bridge", "Приоритетный мост"))
            } else { attempt };
            global.set_attempt(attempt.into());
            global.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &[&elapsed.as_secs().to_string(), &max.as_secs().to_string()]).into());
            global.set_skipping(probe.cancelled.load(Ordering::Acquire));
        } else {
            let (stage, result) = match state.outcome {
                Some(Outcome::ConfirmDirect) => (ConnectionStage::ConfirmDirect, String::new()),
                Some(Outcome::Applying) => (ConnectionStage::Applying, String::new()),
                Some(Outcome::Verified(mode, nostr)) => (ConnectionStage::Result, fill(if nostr {
                    tr("Tor via {} · node and Nostr relay checked", "Tor через {} · узел и релей Nostr ответили")
                } else {
                    tr("Tor via {} · node checked", "Tor через {} · узел ответил")
                }, &[mode_name(mode)])),
                Some(Outcome::NodeOnly(mode)) => (ConnectionStage::Partial, fill(
                    tr("Tor via {} · Grin confirmed twice; no Nostr relay confirmed twice",
                       "Tor через {} · Grin ответил дважды. Ни один релей Nostr не ответил в обеих проверках."),
                    &[mode_name(mode)])),
                Some(Outcome::NoReply) if state.bridge_program_failed => (ConnectionStage::Failed, tr(
                    "The Tor bridge program could not start on this device.",
                    "Не удалось запустить программу мостов Tor на этом устройстве.",
                ).into()),
                Some(Outcome::NoReply) => (ConnectionStage::Failed, tr(
                    "No Tor route passed both Grin checks.", "Ни один маршрут Tor не прошёл обе проверки связи с Grin.",
                ).into()),
                Some(Outcome::ApplyFailed) => (ConnectionStage::Failed, tr(
                    "Could not confirm the saved route. Check the active settings.", "Не удалось подтвердить сохранение маршрута. Проверьте активные настройки.",
                ).into()),
                Some(Outcome::DownloadFailed) => (ConnectionStage::Failed, tr(
                    "No WebTunnel bridges. Paste a bridge or allow a download.", "Нет мостов WebTunnel. Вставьте строку моста или разрешите загрузку.",
                ).into()),
                Some(Outcome::TimedOut) => (ConnectionStage::Failed, tr("Check timed out.", "Время проверки истекло.").into()),
                Some(Outcome::SetupError) => (ConnectionStage::Failed, tr(
                    "The connection check could not start.", "Не удалось запустить проверку подключения.",
                ).into()),
                None => (ConnectionStage::Idle, String::new()),
            };
            global.set_stage(stage);
            global.set_result(result.into());
            global.set_attempt("".into());
        }
        if setup == SetupStage::Running && state.check.is_none() {
            if let Some(started) = state.setup_started {
                let seconds = started.elapsed().as_secs();
                let minutes = seconds.checked_div(60).unwrap_or_default();
                let rest = seconds.checked_rem(60).unwrap_or_default();
                global.set_elapsed(format!("{minutes}:{rest:02}").into());
            }
        }
    });
}

pub(super) fn wire(app: &App, status: Option<HostStatus>) {
    bear_transport::wire(app);
    cancel_lookups(Some(app));
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = None; }
    STATE.with(|state| *state.borrow_mut() = State::default());
    let check = app.global::<ConnectionCheck>();
    if let Some(status) = status {
        update(app, status);
    }
    check.set_open(false);
    check.set_return_after_bridges(false);
    check.set_busy(false);
    check.set_available(available());
    check.set_managed(managed());
    check.set_blocked(preference_path().as_deref().and_then(|path| blocked(path).ok().flatten()).unwrap_or(false));
    let weak = app.as_weak();
    check.on_automatic(move |yes| { if let Some(app) = weak.upgrade() { answer_automatic(&app, yes); } });
    let weak = app.as_weak();
    check.on_sync_during_check(move |now| { if let Some(app) = weak.upgrade() { answer_sync(&app, now); } });
    let weak = app.as_weak();
    check.on_work_offline(move || {
        if let Some(app) = weak.upgrade() {
            if STATE.with(|state| state.borrow().setup == Some(SetupStage::Failed)) {
                submit_decision(&app, Decision::Offline);
            }
        }
    });
    let weak = app.as_weak();
    check.on_dismiss_notice(move || {
        if let Some(app) = weak.upgrade() {
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                if state.setup == Some(SetupStage::DirectNotice) || state.partial_setup() { state.setup = None; }
            });
            show(&app);
        }
    });
    let weak = app.as_weak();
    check.on_details(move || {
        if let Some(app) = weak.upgrade() { app.global::<ConnectionCheck>().set_open(true); }
    });
    let weak = app.as_weak();
    check.on_begin(move || { if let Some(app) = weak.upgrade() { begin(&app); } });
    let weak = app.as_weak();
    check.on_saved_webtunnel(move |draft| {
        weak.upgrade().and_then(|app| show_webtunnel(&app)).map(slint::SharedString::from).unwrap_or(draft)
    });
    let weak = app.as_weak();
    check.on_stop_download(move || {
        if let Some(app) = weak.upgrade() { download_finished(&app); show_webtunnel(&app); }
    });
    let weak = app.as_weak();
    check.on_fetch_webtunnel(move || { if let Some(app) = weak.upgrade() { fetch_webtunnel_now(&app); } });
    let weak = app.as_weak();
    check.on_set_module_route(move |id, direct| { if let Some(app) = weak.upgrade() { set_module_route(&app, id, direct); } });
    let weak = app.as_weak();
    check.on_set_route_profile(move |id| { if let Some(app) = weak.upgrade() { set_route_profile(&app, id); } });
    let weak = app.as_weak();
    check.on_set_nostr_direct(move |on| { if let Some(app) = weak.upgrade() { set_nostr_direct(&app, on); } });
    let weak = app.as_weak();
    check.on_set_sync_over_tor(move |on| { if let Some(app) = weak.upgrade() { set_sync_over_tor(&app, on); } });
    let weak = app.as_weak();
    check.on_choose(move |value, start| { if let Some(app) = weak.upgrade() { choose(&app, value, start); } });
    let weak = app.as_weak();
    check.on_skip(move || { if let Some(app) = weak.upgrade() { skip(&app); } });
    let weak = app.as_weak();
    check.on_stop(move || { if let Some(app) = weak.upgrade() { stop(&app); } });
    let weak = app.as_weak();
    check.on_ask_direct(move || { if let Some(app) = weak.upgrade() { request_direct(&app); } });
    let weak = app.as_weak();
    check.on_confirm_direct(move || { if let Some(app) = weak.upgrade() { confirm_direct(&app); } });
    let weak = app.as_weak();
    check.on_return_tor(move || { if let Some(app) = weak.upgrade() { back_to_tor(&app); } });
    let weak = app.as_weak();
    check.on_not_now(move || {
        if let Some(app) = weak.upgrade() {
            STATE.with(|state| state.borrow_mut().suggestion = None);
            show(&app);
        }
    });
    let weak = app.as_weak();
    check.on_remember_direct(move |value| { if let Some(app) = weak.upgrade() { set_no_ask(&app, value); } });
    let weak = app.as_weak();
    check.on_open_bridges(move || {
        if let Some(app) = weak.upgrade() {
            let check = app.global::<ConnectionCheck>();
            if check.get_busy() { return; }
            let draft = STATE.with(|state| state.borrow().bridge_draft.clone());
            check.set_return_after_bridges(check.get_open());
            check.set_open(false);
            app.invoke_open_tor();
            if let Some((mode, mut text)) = draft {
                prepare_bridges(&app, mode, &mut text);
                app.set_tor_mode(mode.index());
                app.set_tor_own_text(text.into());
            } else if app.get_tor_mode() != Mode::Own.index() {
                app.set_tor_mode(Mode::WebTunnel.index());
                fill_editor(&app, true, show_webtunnel(&app).unwrap_or_default());
            }
        }
    });
    show(app);
}

#[cfg(test)]
mod tests {
    /// 0.5.2: the owner pastes a WebTunnel line taken from a web page; a
    /// background check that ends meanwhile does not cover the editor.
    #[test]
    fn a_background_result_waits_behind_the_bridge_editor() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let check = app.global::<ConnectionCheck>();
        app.set_sheet(12);
        surface(&app, true);
        assert!(!check.get_open() && check.get_return_after_bridges());
        app.set_sheet(0);
        check.set_return_after_bridges(false);
        surface(&app, true);
        assert!(check.get_open() && !check.get_return_after_bridges());
        surface(&app, false);
        assert!(!check.get_open());
        Ok(())
    }

    use super::*;
    use crate::checked::{Checked, TestResult};

    const WEBTUNNEL: &str = "webtunnel [2001:db8::1]:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.org/bridge ver=0.0.1";

    #[test]
    fn name_lookup_reserves_the_folder_and_keeps_saved_bridges() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().join("profile");
        let bridge_file = tor::file(&profile).checked()?;
        tor::save(&bridge_file, Mode::WebTunnel, WEBTUNNEL)?.checked()?;
        let helper = dir.path().join("node");
        std::fs::write(&helper, [])?;
        with(|f| {
            f.profile = Some(profile);
            f.base_args = vec!["--chain".into(), helper.to_string_lossy().into_owned()];
            f.network_settings.path = Some(dir.path().join("ui.txt"));
        });
        let first = nip05_prepare()?;
        assert_eq!(std::fs::read(&first.file)?, std::fs::read(&bridge_file)?);
        tor::save(&bridge_file, Mode::Direct, "")?.checked()?;
        assert!(nip05_prepare().is_err());
        assert!(std::fs::read_to_string(&first.file)?.contains(WEBTUNNEL));
        leave(None);
        assert!(first.cancelled.load(Ordering::Acquire));
        assert!(!lookup_token().load(Ordering::Acquire));
        drop(first);
        assert_eq!(std::fs::read(nip05_prepare()?.file)?, Vec::<u8>::new());
        std::fs::write(&bridge_file, b"# GrinSight: webtunnel\n")?;
        assert!(nip05_prepare().is_err());
        std::fs::write(&bridge_file, [0xff])?;
        assert!(nip05_prepare().is_err());
        Ok(())
    }

    #[test]
    fn a_background_webtunnel_failure_is_private_and_visible() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let scratch = dir.path().to_path_buf();
        let lease = reserve_helper(&scratch, "webtunnel.lock")?;
        assert!(reserve_helper(&scratch, "webtunnel.lock").is_err());
        drop(lease);
        let worker = std::thread::spawn(move || {
            ask_webtunnel(&scratch.join("absent"), &scratch, Some((Mode::WebTunnel, WEBTUNNEL)), None, &AtomicBool::new(false))
        });
        assert_eq!(worker.join().map_err(|_| "worker failed")?, Err("could not start helper"));
        let report = std::fs::read_to_string(dir.path().join("connection-check").join("webtunnel-last.txt"))?;
        assert!(report.contains(" · tor · could not start helper"));
        assert!(!report.contains("example.org"));
        assert!(!bridge_failure(WEBTUNNEL).contains("example.org"));
        Ok(())
    }

    #[test]
    fn fetching_bridges_preserves_edits_and_other_modes() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        app.set_sheet(12);
        app.set_tor_mode(Mode::WebTunnel.index());
        app.set_tor_own_text("webtunnel draft".into());
        fill_editor(&app, true, WEBTUNNEL.into());
        assert_eq!(app.get_tor_own_text().as_str(), "webtunnel draft");
        app.set_tor_own_text("".into());
        app.set_tor_mode(Mode::Own.index());
        fill_editor(&app, true, WEBTUNNEL.into());
        assert!(app.get_tor_own_text().is_empty());
        assert_eq!(app.get_tor_mode(), Mode::Own.index());
        app.set_tor_mode(Mode::WebTunnel.index());
        fill_editor(&app, false, WEBTUNNEL.into());
        assert!(app.get_tor_own_text().is_empty());
        fill_editor(&app, true, WEBTUNNEL.into());
        assert_eq!(app.get_tor_own_text().as_str(), WEBTUNNEL);
        Ok(())
    }

    #[test]
    fn center_checks_the_selected_webtunnel_and_never_overwrites_it_with_the_reserve() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("connection-check"))?;
        std::fs::write(webtunnel_cache(dir.path()), format!("{WEBTUNNEL}\ncountry=de\n"))?;
        with(|f| f.network_settings.path = Some(dir.path().join("ui.txt")));
        bear_transport::wire(&app);
        let view = app.global::<crate::ui::BearTransport>();
        let second = WEBTUNNEL.replace("::1", "::2").replace("/bridge", "/second");
        let both = format!("{WEBTUNNEL}\n{second}");
        let mode = Mode::WebTunnel.index();
        view.set_mode(mode);
        view.set_own("webtunnel bad".into());
        assert!(!view.invoke_finish_edit());
        view.set_own(both.clone().into());
        assert!(view.invoke_finish_edit());
        view.set_priority(0);
        view.invoke_choose_bridge(1);
        assert_eq!(view.get_priority(), -1);
        view.invoke_load_bridges();
        assert_eq!(view.get_only(), 1);
        assert_eq!(view.get_own().as_str(), both);
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let received = calls.clone();
        app.on_save_tor(move |method, text| received.borrow_mut().push((method, text.to_string())));
        assert!(calls.borrow().is_empty());
        view.invoke_apply_bridges(mode, view.get_own());
        assert_eq!(calls.borrow().as_slice(), &[(mode, second)]);
        view.invoke_choose_bridge(1);
        assert_eq!(view.get_only(), -1);
        view.invoke_apply_bridges(mode, view.get_own());
        assert_eq!(calls.borrow().last(), Some(&(mode, both)));
        Ok(())
    }

    #[test]
    fn single_bridge_and_reserve_request_have_independent_deadlines() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        bear_transport::wire(&app);
        let check = app.global::<ConnectionCheck>();
        let view = app.global::<crate::ui::BearTransport>();
        let download = download_started(true);
        asking_webtunnel(&app);
        let timer = BridgeTimer::new(Duration::from_secs(182));
        let token = timer.cancelled.clone();
        let end = timer.began + timer.limit;
        STATE.with(|s| s.borrow_mut().bridge_timer = Some(timer));
        view.set_testing(0);
        tick_bridges(&app, end - Duration::from_secs(1));
        assert!(view.get_timing().contains("181") && check.get_webtunnel_busy());
        tick_bridges(&app, end);
        assert!(view.get_testing() < 0 && token.load(Ordering::Acquire));
        assert!(check.get_webtunnel_busy() && !download.load(Ordering::Acquire));
        tick_bridges(&app, end + Duration::from_secs(100));
        assert!(!check.get_webtunnel_busy() && download.load(Ordering::Acquire));
        let timer = BridgeTimer::new(Duration::from_secs(182));
        let token = timer.cancelled.clone();
        STATE.with(|s| s.borrow_mut().bridge_timer = Some(timer));
        view.set_testing(0);
        view.invoke_cancel_bridge();
        assert!(view.get_testing() < 0 && token.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn webtunnel_reserve_fills_retry_without_replacing_manual_lines() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let dir = tempfile::tempdir()?;
        let scratch = dir.path();
        let cache = webtunnel_cache(scratch);
        std::fs::create_dir_all(scratch.join("connection-check"))?;
        std::fs::write(&cache, format!("{WEBTUNNEL}\ncountry=de\n"))?;
        with(|f| {
            f.profile = Some(scratch.join("profile"));
            f.network_settings.path = Some(scratch.join("ui.txt"));
        });
        wire(&app, Some(HostStatus::read(&json!({"way":"pending","network":"test","nostr_enabled":false})).checked()?));
        super::super::wire_tor(&app);
        let check = app.global::<ConnectionCheck>();
        check.invoke_open_bridges();
        assert_eq!(app.get_tor_mode(), Mode::WebTunnel.index());
        assert_eq!(app.get_tor_own_text().as_str(), WEBTUNNEL);
        assert!(check.get_has_webtunnel());
        assert!(!check.get_webtunnel_note().contains("example.org"));
        assert!(!check.get_webtunnel_busy());
        assert!(pending());
        let mut draft = String::from("manual draft");
        prepare_bridges(&app, Mode::WebTunnel, &mut draft);
        assert_eq!(draft, "manual draft");
        asking_webtunnel(&app);
        let note = check.get_webtunnel_note();
        show_webtunnel(&app);
        assert_eq!(check.get_webtunnel_note(), note);
        check.set_webtunnel_busy(false);
        let expired = std::time::SystemTime::now() - Duration::from_secs(4 * 86400);
        std::fs::File::options().write(true).open(&cache)?.set_modified(expired)?;
        assert_eq!(check.invoke_saved_webtunnel("keep".into()).as_str(), "keep");
        assert!(!check.get_has_webtunnel());
        std::fs::write(&cache, format!("{WEBTUNNEL}\n{}", " ".repeat(65536)))?;
        assert!(kept_webtunnel(scratch).is_none());
        let last = scratch.join("connection-check").join("webtunnel-last.txt");
        std::fs::write(last, format!("0 · tor · {WEBTUNNEL}"))?;
        assert!(!webtunnel_words(scratch, &None).contains("example.org"));
        std::fs::write(cache, "webtunnel invalid")?;
        assert!(check.invoke_saved_webtunnel("".into()).is_empty());
        assert!(STATE.with(|cell| cell.borrow().check.is_none()));
        let old = lookup_token();
        asking_webtunnel(&app);
        leave(Some(&app));
        assert!(old.load(Ordering::Acquire));
        assert!(!check.get_webtunnel_busy() && check.get_webtunnel_note().is_empty());
        asking_webtunnel(&app);
        forget_host(&app);
        assert!(!check.get_webtunnel_busy());
        Ok(())
    }

    #[test]
    fn first_setup_after_consent_probes_the_private_webtunnel_saved_on_disk() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let dir = tempfile::tempdir()?;
        let profile = dir.path().join("profile");
        let bridge_file = tor::file(&profile).checked()?;
        tor::save(&bridge_file, Mode::WebTunnel, WEBTUNNEL)?.checked()?;
        // The empty stand-in cannot connect. Inspect the actual configured
        // attempt before polling it, independently of the network and OS.
        let node = dir.path().join("node");
        std::fs::write(&node, [])?;
        with(|f| {
            f.profile = Some(profile);
            f.base_args = vec!["--chain".into(), node.to_string_lossy().into_owned()];
            f.network_settings.path = Some(dir.path().join("ui.txt"));
            f.tor_program = true;
        });
        let pending = HostStatus::read(&json!({"way":"pending","network":"test","nostr_enabled":true,
            "asked":true,"probe_relays":["wss://example.invalid"]})).checked()?;
        wire(&app, Some(pending));
        STATE.with(|cell| cell.borrow_mut().unlocked = true);
        start_setup(&app, None);
        STATE.with(|cell| -> TestResult {
            let state = cell.borrow();
            let check = state.check.as_ref().checked()?;
            let probe = check.probing.as_ref().checked()?;
            assert_eq!(probe.attempt.mode, Mode::WebTunnel);
            assert_eq!(tor::bridge_lines(&probe.bridges).collect::<Vec<_>>(), [WEBTUNNEL]);
            assert!(check.remaining.is_empty());
            Ok(())
        })?;
        forget_host(&app);
        Ok(())
    }

    #[test]
    fn webtunnel_rechecks_the_saved_lines_and_edits_only_the_new_candidate() -> TestResult {
        let mode = Mode::WebTunnel;
        let saved = tor::file_text(mode, WEBTUNNEL).checked()?;
        let receipt = |bridges: &str| HostStatus::read(&json!({
            "way":"webtunnel", "bridges":bridges, "network":"test", "nostr_enabled":false
        }));
        let status = receipt(&saved).checked()?;
        assert_eq!(status.route, Route::Tor(mode));
        assert_eq!(status.route.word(), "webtunnel");
        assert!(receipt("").is_none());
        assert!(receipt("# invalid\nsnowflake wrong").is_none());
        let changed = WEBTUNNEL.replace("/bridge ", "/changed ");
        let candidate = recipe(None, mode, &changed).checked()?;
        let active = (mode, status.bridges);
        assert_eq!(recipe(Some(&active), mode, "").checked()?, active.1);
        assert_eq!(tor::bridge_lines(&candidate).collect::<Vec<_>>(), [changed.as_str()]);
        assert_ne!(active.1, candidate);
        assert_ne!(check_cache(Path::new("scratch"), mode), check_cache(Path::new("scratch"), Mode::Own));
        Ok(())
    }

    #[test]
    fn the_dashboard_waits_for_each_setup_answer() {
        for (setup, waiting) in [
            (None, false),
            (Some(SetupStage::Automatic), true),
            (Some(SetupStage::Sync), true),
            (Some(SetupStage::Running), false),
            (Some(SetupStage::Offline), false),
        ] {
            STATE.with(|state| state.borrow_mut().setup = setup);
            assert_eq!(requires_setup_answer(), waiting);
        }
    }

    #[test]
    fn an_open_wallet_can_repeat_the_check_on_every_saved_route() -> TestResult {
        for way in ["pending", "direct", "tor", "obfs4", "snowflake", "webtunnel", "own"] {
            let bridges = match way {
                "webtunnel" => WEBTUNNEL,
                "obfs4" | "snowflake" | "own" => "saved recipe",
                _ => "",
            };
            let status = HostStatus::read(&json!({
                "way":way, "bridges":bridges, "network":"test", "nostr_enabled":false,
                "direct_consent":(way == "direct").then_some(7)
            })).checked()?;
            let mut state = State { status: Some(status), ..Default::default() };
            assert!(!state.can_repeat_check());
            state.unlocked = true;
            assert!(state.can_repeat_check(), "{way}");
            state.setup = Some(SetupStage::Automatic);
            assert!(!state.can_repeat_check());
        }
        Ok(())
    }

    #[test]
    fn a_failed_bridge_can_be_edited_and_rechecked_without_direct_consent() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let status = HostStatus::read(&json!({"way":"pending","network":"test","nostr_enabled":true,"probe_relays":["wss://example.org/"]})).checked()?;
        wire(&app, Some(status));
        super::super::wire_tor(&app);
        let check = app.global::<ConnectionCheck>();
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            state.unlocked = true;
            state.setup = Some(SetupStage::Failed);
            state.bridge_draft = Some((Mode::WebTunnel, WEBTUNNEL.into()));
        });
        show(&app);
        for from_modal in [false, true] {
            check.set_open(from_modal);
            check.invoke_open_bridges();
            assert_eq!(app.get_sheet(), 12);
            assert_eq!(check.get_return_after_bridges(), from_modal);
            assert!(!check.get_open());
            assert_eq!(app.get_tor_mode(), Mode::WebTunnel.index());
            assert_eq!(app.get_tor_own_text().as_str(), WEBTUNNEL);
        }
        // This harness has no chain helper. The retry must return to the
        // original failure card with the private bridge draft still available.
        assert!(manual_tor(&app, Mode::WebTunnel, WEBTUNNEL));
        assert_eq!(check.get_setup_stage(), SetupStage::Failed);
        assert!(pending());
        assert!(STATE.with(|cell| direct_params(&cell.borrow()).is_none()));
        assert!(STATE.with(|cell| cell.borrow().bridge_draft.is_some()));

        let active = HostStatus::read(&json!({"way":"webtunnel","bridges":WEBTUNNEL,"network":"test","nostr_enabled":true,"probe_relays":["wss://example.org/"]})).checked()?;
        update(&app, active);
        for retry in [false, true] {
            STATE.with(|cell| {
                let mut state = cell.borrow_mut();
                state.setup = Some(SetupStage::Success);
                state.setup_result = Some((Mode::WebTunnel, 0, 1));
            });
            show(&app);
            if retry { check.invoke_begin(); } else { check.invoke_dismiss_notice(); }
            assert_eq!(check.get_setup_stage(), SetupStage::Hidden);
            if retry {
                assert!(check.get_open());
                assert_eq!(check.get_stage(), ConnectionStage::Failed);
            }
            assert!(STATE.with(|cell| cell.borrow().status.as_ref().is_some_and(|s| s.route == Route::Tor(Mode::WebTunnel))));
        }
        Ok(())
    }

    #[test]
    fn success_card_is_visible_until_exactly_ten_seconds() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let check = app.global::<ConnectionCheck>();
        let started = Instant::now();
        STATE.with(|state| *state.borrow_mut() = State {
            setup: Some(SetupStage::Success),
            setup_completed: Some(started),
            ..State::default()
        });
        show(&app);
        tick_at(&app, started.checked_add(Duration::from_millis(9_999)).checked()?);
        assert_eq!(check.get_setup_stage(), SetupStage::Success);
        assert!(check.get_has_card());
        tick_at(&app, started.checked_add(Duration::from_secs(10)).checked()?);
        assert_eq!(check.get_setup_stage(), SetupStage::Hidden);
        assert!(!check.get_has_card());
        assert!(STATE.with(|state| state.borrow().setup_completed.is_none()));
        Ok(())
    }

    /// 0.5.3: what `moat-webtunnel` printed is kept only as good WebTunnel lines.
    #[test]
    fn fetched_webtunnel_lines_are_read_with_their_country() {
        let out = format!("{WEBTUNNEL}\ncountry=ru\n");
        assert_eq!(split_webtunnel(&out), Some((WEBTUNNEL.to_owned(), Some("ru".into()))));
        assert_eq!(split_webtunnel("obfs4 192.0.2.1:443 AAAA cert=x iat-mode=0\ncountry=ru"), None);
        assert_eq!(split_webtunnel(&format!("{WEBTUNNEL}\ncountry=russia")), Some((WEBTUNNEL.to_owned(), None)));
    }

    #[test]
    fn saved_route_and_blocking_answer_define_a_bounded_attempt_order() {
        let sequence = |saved, blocked, available| plan(saved, blocked, available)
            .into_iter().map(|way| (way.mode, way.seconds)).collect::<Vec<_>>();
        assert_eq!(sequence(None, false, true), [(Mode::Direct, 120), (Mode::Obfs4, 150), (Mode::Snowflake, 300), (Mode::WebTunnel, 180)]);
        assert_eq!(sequence(None, true, true), [(Mode::Obfs4, 150), (Mode::Snowflake, 300), (Mode::WebTunnel, 180)]);
        // a saved Snowflake keeps the time a cold Snowflake start needs
        assert_eq!(sequence(Some(Mode::Snowflake), false, true), [(Mode::Snowflake, 300), (Mode::Direct, 120), (Mode::Obfs4, 150), (Mode::WebTunnel, 180)]);
        assert_eq!(sequence(Some(Mode::Direct), true, true), [(Mode::Obfs4, 150), (Mode::Snowflake, 300), (Mode::WebTunnel, 180)]);
        assert_eq!(sequence(Some(Mode::Own), false, true), [(Mode::Own, 180)]);
        for blocked in [false, true] {
            assert_eq!(sequence(Some(Mode::WebTunnel), blocked, true), [(Mode::WebTunnel, 180)]);
            assert!(sequence(Some(Mode::WebTunnel), blocked, false).is_empty());
        }
        assert!(sequence(None, true, false).is_empty());
    }

    #[test]
    fn retry_of_a_pending_route_never_replaces_the_wizard_choice_with_the_phone_default() -> TestResult {
        for tor in [true, false] {
            let mut status = HostStatus::read(&json!({"way":"pending", "network":"test", "nostr_enabled":false,
                "sync_over_tor":tor, "revision":2})).checked()?;
            status.asked = false;
            assert!(setup_sync_tor(&status, None, false));
            assert_eq!(setup_sync_tor(&status, Some(SetupStage::Sync), !tor), !tor);
            status.asked = true;
            for stage in [SetupStage::Failed, SetupStage::Offline] {
                assert_eq!(setup_sync_tor(&status, Some(stage), !tor), tor);
            }
        }
        Ok(())
    }

    #[test]
    fn a_direct_nostr_exception_is_independent_of_blocks_and_inactive_offline() -> TestResult {
        for way in ["tor", "pending"] {
            for sync in [true, false] {
                let status = HostStatus::read(&json!({"way":way,"network":"test","nostr_enabled":true,
                    "probe_relays":["wss://relay.invalid"], "sync_over_tor":sync,"nostr_direct":true,"revision":3})).checked()?;
                assert_eq!(status.direct_nostr(), way == "tor");
                assert_eq!(status.sync_over_tor, sync);
                assert!(!status.direct());
            }
        }
        Ok(())
    }

    #[test]
    fn a_direct_receipt_requires_an_explicit_confirmation_and_timestamp() -> TestResult {
        let receipt = json!({"way":"pending","network":"test","nostr_enabled":false,"revision":7});
        let status = HostStatus::read(&receipt).checked()?;
        let mut state = State { status: Some(status), outcome: Some(Outcome::NoReply), ..Default::default() };
        assert!(direct_params(&state).is_none());
        state.outcome = Some(Outcome::ConfirmDirect);
        assert_eq!(direct_params(&state), Some(json!({
            "action":"direct","expected_way":"pending","expected_revision":7,"consent":true
        })));
        assert!(HostStatus::read(&json!({"way":"direct","network":"test","nostr_enabled":false})).is_none());
        let direct = HostStatus::read(&json!({"way":"direct","network":"test","nostr_enabled":false,"direct_consent":10})).checked()?;
        assert!(direct.direct());
        state.status = Some(direct);
        assert!(direct_params(&state).is_none());
        Ok(())
    }

    #[test]
    fn probe_accepts_the_full_configured_peer_list() -> TestResult {
        let read = |peers| HostStatus::read(&json!({
            "way":"pending", "network":"test", "nostr_enabled":false, "peers":peers
        }));
        let peer = "x".repeat(MAX_PEER_BYTES);
        let max = vec![peer.clone(); MAX_PEERS];
        let status = read(max.clone()).checked()?;
        assert_eq!(status.peers.lines().count(), MAX_PEERS);
        assert!(status.peers.len() > 8192);
        let mut too_many = max;
        too_many.push(peer);
        assert!(read(too_many).is_none());
        assert!(read(vec!["x".repeat(MAX_PEER_BYTES.saturating_add(1))]).is_none());
        assert!(read(vec!["other\nhost".to_string()]).is_none());
        Ok(())
    }

    #[test]
    fn the_fifth_direct_launch_checks_tor_unless_the_user_declined() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("ui.txt");
        std::fs::write(&file, "tor=on\ndirect=off\nnostr=on\nlang=ru\n")?;
        remember_blocked(&file, true)?;
        assert_eq!(blocked(&file)?, Some(true));
        for ask in [false, false, false, false, true, false] {
            assert_eq!(count_direct_launch(&file)?, (ask, false));
        }
        write_preferences(&file, |saved| { saved.insert("direct_no_ask", "on".into()); })?;
        for _ in 0..8 {
            assert_eq!(count_direct_launch(&file)?, (false, true));
        }
        let saved = crate::read_ui_preferences(&file)?;
        assert_eq!(saved.get("direct").map(String::as_str), Some("off"));
        assert_eq!(saved.get("lang").map(String::as_str), Some("ru"));
        Ok(())
    }

    #[test]
    fn long_setup_renews_only_its_own_temporary_reader() -> TestResult {
        let (_sender, mut state) = test_attempt(false, false, false);
        let start = Instant::now();
        state.unlocked = true;
        state.setup = Some(SetupStage::Running);
        state.status = Some(HostStatus::read(&json!({
            "way":"pending","asked":true,"network":"test","nostr_enabled":false,
            "temporary_sync":true,"sync_over_tor":false,"revision":4
        })).checked()?);
        state.check.as_mut().checked()?.kind = CheckKind::Setup;
        state.next_sync_renewal = Some(start + RENEW_SYNC_EVERY);
        for seconds in 0..=480 {
            let now = start + Duration::from_secs(seconds);
            assert_eq!(state.due_sync_renewal(now), (seconds != 0 && seconds % 30 == 0).then_some(4));
            assert_eq!(state.due_sync_renewal(now), None);
        }
        let now = start + Duration::from_secs(510);
        state.status.as_mut().checked()?.temporary_sync = false;
        assert_eq!(state.due_sync_renewal(now), None);
        state.status.as_mut().checked()?.temporary_sync = true;
        state.status.as_mut().checked()?.revision = Some(5);
        assert_eq!(state.due_sync_renewal(now), None);
        state.status.as_mut().checked()?.revision = Some(4);
        state.unlocked = false;
        assert_eq!(state.due_sync_renewal(now), None);
        state.unlocked = true;
        state.check.as_mut().checked()?.stopped = true;
        assert_eq!(state.due_sync_renewal(now), None);
        state.check.as_mut().checked()?.stopped = false;
        state.check.as_ref().checked()?.probing.as_ref().checked()?.cancelled.store(true, Ordering::Release);
        assert_eq!(state.due_sync_renewal(now), None);
        Ok(())
    }

    #[test]
    fn retry_sync_requires_an_uninterrupted_direct_setup_in_this_session() -> TestResult {
        let mut state = State {
            unlocked: true, setup: Some(SetupStage::Failed),
            status: HostStatus::read(&json!({
                "way":"pending","asked":true,"network":"test","nostr_enabled":false,
                "temporary_sync":false,"sync_over_tor":false,"revision":5
            })),
            ..Default::default()
        };
        assert!(!state.retry_with_direct_sync());
        state.after_revocation(Some(5), false); // No active grant to revoke.
        assert!(!state.retry_with_direct_sync());
        state.after_revocation(Some(4), false);
        assert!(state.retry_with_direct_sync());
        state.status.as_mut().checked()?.revision = Some(6);
        assert!(!state.retry_with_direct_sync());
        state.status.as_mut().checked()?.revision = Some(5);
        state.unlocked = false;
        assert!(!state.retry_with_direct_sync());
        state.unlocked = true;
        state.after_revocation(Some(4), true);
        assert!(!state.retry_with_direct_sync());
        state.status.as_mut().checked()?.sync_over_tor = true;
        state.after_revocation(Some(4), false);
        assert!(!state.retry_with_direct_sync());
        Ok(())
    }

    fn test_attempt(nostr: bool, cancelled: bool, stopped: bool) -> (mpsc::SyncSender<Result<Evidence, ProbeError>>, State) {
        let (send, reply) = mpsc::sync_channel(1);
        let check = Check {
            targets: Targets {
                chain: PathBuf::new(), transport: None, scratch: PathBuf::new(), network: "test",
                webtunnel_route: None, allow_bridge_download: false,
                relays: vec!["wss://first.invalid".into(), "wss://second.invalid".into()], peers: String::new(), nostr,
            },
            own: String::new(),
            preferred: None, saved: None,
            expected: Route::Pending,
            revision: Some(4),
            kind: CheckKind::Foreground,
            remaining: VecDeque::new(),
            probing: Some(Probe {
                attempt: Attempt { mode: Mode::Direct, seconds: 60 },
                priority_only: false,
                download_budget: Duration::ZERO,
                bridges: "".into(),
                fetched: Arc::new(Mutex::new(None)),
                began: Instant::now(),
                cancelled: Arc::new(AtomicBool::new(cancelled)),
                node_ready: Arc::new(AtomicBool::new(false)),
                confirming: Arc::new(AtomicBool::new(false)),
                reply,
            }),
            stopped,
        };
        (send, State { check: Some(check), ..Default::default() })
    }

    #[test]
    fn stalled_webtunnel_expires_and_late_success_cannot_change_the_route() -> TestResult {
        for (download, limit) in [(Duration::ZERO, 284), (download_timeout(false), 384), (download_timeout(true), 544)] {
            let (send, mut state) = test_attempt(true, false, false);
            let probe = state.check.as_mut().checked()?.probing.as_mut().checked()?;
            probe.attempt = Attempt { mode: Mode::WebTunnel, seconds: budget(Mode::WebTunnel) };
            probe.download_budget = download;
            let token = probe.cancelled.clone();
            assert_eq!(probe.maximum(), Duration::from_secs(limit));
            let end = probe.began + probe.maximum();
            assert!(matches!(advance_at(&mut state, end - Duration::from_millis(1)), Step::Refresh));
            assert!(!token.load(Ordering::Acquire));
            assert!(matches!(advance_at(&mut state, end), Step::Refresh));
            assert_eq!(state.outcome, Some(Outcome::TimedOut));
            assert!(token.load(Ordering::Acquire) && state.check.is_none());
            assert!(send.send(Ok(Evidence { node: true, mask: 1 })).is_err());
            assert!(state.last_bridge_check.is_none());
        }
        Ok(())
    }

    #[test]
    fn failed_download_and_failed_start_are_not_failed_grin_handshakes() -> TestResult {
        for (failure, expected) in [(ProbeError::Download, Outcome::DownloadFailed), (ProbeStart, Outcome::SetupError)] {
            let (send, mut state) = test_attempt(true, false, false);
            send.send(Err(failure)).checked()?;
            assert!(matches!(advance(&mut state), Step::Refresh));
            assert_eq!(state.outcome, Some(expected));
            assert!(state.check.is_none() && state.last_bridge_check.is_none());
        }
        Ok(())
    }

    #[test]
    fn a_starred_bridge_cannot_replace_the_pool_but_an_explicit_single_bridge_can() -> TestResult {
        for priority_only in [true, false] {
            let (send, mut state) = test_attempt(false, false, false);
            let check = state.check.as_mut().checked()?;
            let probe = check.probing.as_mut().checked()?;
            probe.attempt.mode = Mode::WebTunnel;
            probe.priority_only = priority_only;
            probe.bridges = WEBTUNNEL.into();
            send.send(Ok(Evidence { node: true, mask: 0 })).checked()?;
            let step = advance(&mut state);
            if priority_only {
                // The full attempt is unavailable in this fixture. Fail closed.
                assert!(matches!(step, Step::Refresh));
                assert!(state.last_bridge_check.is_none());
            } else {
                assert!(matches!(step, Step::Success(success) if success.bridges == WEBTUNNEL));
            }
        }
        Ok(())
    }

    #[test]
    fn a_bridge_program_error_finishes_all_builtin_bridge_attempts_without_activating_a_route() -> TestResult {
        let (send, mut state) = test_attempt(true, false, false);
        let check = state.check.as_mut().checked()?;
        check.remaining = plan(None, true, true);
        send.send(Err(BridgeProgramFailed)).checked()?;
        assert!(matches!(advance(&mut state), Step::Refresh));
        assert!(state.check.is_none() && state.bridge_program_failed);
        assert_eq!(state.outcome, Some(Outcome::NoReply));
        assert!(state.suggestion.is_none());
        Ok(())
    }

    #[test]
    fn two_samples_must_agree_on_grin_and_each_confirmed_relay() -> TestResult {
        let first = Evidence { node: true, mask: 0b011 };
        assert_eq!(first.confirmed_by(Evidence { node: false, mask: 0b011 }), Evidence::default());
        assert_eq!(Evidence::default().confirmed_by(first), Evidence::default());
        let common = first.confirmed_by(Evidence { node: true, mask: 0b110 });
        assert_eq!(common, Evidence { node: true, mask: 0b010 });

        for (nostr, mask, outcome) in [
            (true, 0b100, Outcome::NodeOnly(Mode::Direct)),
            (true, 0b010, Outcome::Verified(Mode::Direct, true)),
            (false, 0, Outcome::Verified(Mode::Direct, false)),
        ] {
            let (send, mut state) = test_attempt(nostr, false, false);
            send.send(Ok(first.confirmed_by(Evidence { node: true, mask }))).checked()?;
            let Step::Success(proof) = advance(&mut state) else { return Err("missing Grin result".into()); };
            assert_eq!(proof.outcome(), outcome);
        }
        Ok(())
    }

    #[test]
    fn first_working_tor_route_keeps_only_answering_relays() -> TestResult {
        for (nostr, mask) in [(true, 2), (true, 0), (false, 0)] {
            let (send, mut state) = test_attempt(nostr, false, false);
            assert!(matches!(advance(&mut state), Step::Refresh));
            send.send(Ok(Evidence { node: true, mask })).checked()?;
            let Step::Success(proof) = advance(&mut state) else { return Err("missing Tor proof".into()); };
            assert_eq!(proof.relay_total, 2);
            let expected: Vec<String> = if mask == 2 { vec!["wss://second.invalid".into()] } else { Vec::new() };
            assert_eq!(proof.relays, expected);
        }
        assert_eq!(relay_receipt("relay-mask 2"), Some(2));
        assert!(relay_receipt("relay-mask 1024").is_none());
        assert!(relay_receipt("relay-mask 1\nextra").is_none());
        Ok(())
    }

    #[test]
    fn a_skipped_or_stopped_probe_cannot_activate_a_route() -> TestResult {
        for (cancelled, stopped, expected) in [(true, false, Some(Outcome::NoReply)), (true, true, None)] {
            let (send, mut state) = test_attempt(true, cancelled, stopped);
            send.send(Ok(Evidence { node: true, mask: 2 })).checked()?;
            assert!(matches!(advance(&mut state), Step::Refresh));
            assert!(state.check.is_none());
            assert_eq!(state.outcome, expected);
        }
        Ok(())
    }

    #[test]
    fn direct_route_return_requires_the_return_action() {
        let mut proof = Success {
            mode: Mode::Direct, bridges: String::new(), expected: Route::Direct, revision: Some(3),
            network: "test", nostr: true, kind: CheckKind::Background,
            relays: Vec::new(), relay_total: 0,
        };
        assert!(!proof.apply_immediately());
        proof.kind = CheckKind::Foreground;
        assert!(!proof.apply_immediately());
        proof.kind = CheckKind::Return;
        assert!(proof.apply_immediately());
        proof.kind = CheckKind::Foreground;
        proof.expected = Route::Pending;
        assert!(proof.apply_immediately());
    }

    #[test]
    fn a_saved_bridge_recipe_is_reused_as_checked_and_old_return_evidence_is_ignored() -> TestResult {
        let status = HostStatus::read(&json!({
            "way":"obfs4", "network":"test", "revision":4, "nostr_enabled":false,
            "bridges":"# retained from earlier release\nobfs4 example recipe\n"
        })).checked()?;
        let keep = (Mode::Obfs4, status.bridges);
        assert_eq!(recipe(Some(&keep), Mode::Obfs4, "").checked()?, keep.1);
        assert!(recipe(Some(&keep), Mode::Direct, "").checked()?.is_empty());

        let proof = Success {
            mode: Mode::Obfs4, bridges: keep.1.to_string(), expected: Route::Direct,
            revision: Some(4), network: "test", nostr: false, kind: CheckKind::Background,
            relays: Vec::new(), relay_total: 0,
        };
        let status = |revision, network| HostStatus::read(&json!({
            "way":"direct", "network":network, "revision":revision, "nostr_enabled":false,
            "direct_consent":100
        })).checked();
        assert!(proof.matches_status(&status(4, "test")?, false));
        assert!(!proof.matches_status(&status(5, "test")?, false));
        assert!(!proof.matches_status(&status(4, "main")?, true));
        Ok(())
    }
}

#[cfg(test)]
#[path = "connection_stability_tests.rs"]
mod stability_tests;
