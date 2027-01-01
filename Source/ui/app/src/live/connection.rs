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
use crate::bridge_search::{self, Search, Source};
use fly_ui_rules::bridges::{Kind, Stock};

const DEFAULT_RELAYS: [&str; 3] = ["wss://relay.floonet.dev", "wss://relay.damus.io", "wss://nos.lol"];

const MAX_PEERS: usize = 32;
const MAX_PEER_BYTES: usize = 512;
const MAX_PEER_INPUT: usize = MAX_PEERS * (MAX_PEER_BYTES + 2);
const MAX_PROBE_RELAYS: usize = 10;
const RECEIPT_GRACE: Duration = Duration::from_secs(2);
const STABILITY_GAP: Duration = Duration::from_secs(10);
const RECHECK_SECONDS: u64 = 90;
/// A way that Tor itself calls stuck gives up its turn after this long. Tor says
/// so only after a minute and several attempts of its own. A way that goes
/// through volunteers or a cloud is given more.
const STUCK: Duration = Duration::from_secs(20);
const STUCK_SLOW: Duration = Duration::from_secs(75);
/// With nothing to show for this long, the next way is tried beside it.
const QUIET: Duration = Duration::from_secs(25);
const QUIET_SLOW: Duration = Duration::from_secs(60);
/// Tor in use that says nothing for this long is taken for lost; one that is
/// still starting is given more.
const LOST: Duration = Duration::from_secs(4 * 60);
/// The same while the owner looks at the map of the connection: they wait for it.
const LOST_WATCHED: Duration = Duration::from_secs(60);
const LOST_STARTING: Duration = Duration::from_secs(7 * 60);
/// The same with a payment open. The other ways are tried beside the one in
/// use, which goes on.
const LOST_WANTED: Duration = Duration::from_secs(30);
const STARTING_WANTED: Duration = Duration::from_secs(90);
/// A way that was found waits this long for the payments under way to end.
/// Later its answer says too little, and the search is made again.
const FOUND_KEEPS: Duration = Duration::from_secs(5 * 60);
/// The pause after a search that found nothing; it doubles, up to two hours.
const RECOVERY_PAUSE: Duration = Duration::from_secs(15 * 60);
/// After a search that the owner interrupted by opening something.
const INTERRUPTED_PAUSE: Duration = Duration::from_secs(120);
const SOON: Duration = Duration::from_secs(60);
/// Tor has not reached anything yet while it is no further than this above where
/// it began: a directory kept from the last time begins far up.
const REACHED: u8 = 7;
// The host expires the temporary chain-only grant after 120s without a window.
const RENEW_SYNC_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Attempt {
    mode: Mode,
    seconds: u64,
    source: Source,
}

impl Attempt {
    fn of(mode: Mode, source: Source) -> Self { Self { mode, seconds: budget(mode), source } }
    /// The bridges saved, typed or built in for this way.
    fn saved(mode: Mode) -> Self { Self::of(mode, Source::Saved) }
}

/// How long one way may take to come up when its Tor directory is not cached
/// yet. Snowflake and meek regularly need several minutes on a cold start.
fn budget(mode: Mode) -> u64 {
    match mode {
        Mode::Direct => 120,
        Mode::Obfs4 => 150,
        Mode::Own | Mode::WebTunnel => 180,
        Mode::Snowflake | Mode::Meek => 300,
    }
}

fn plan(saved: Option<Mode>, blocked: bool, bridges_available: bool, search: &Search, ways: [bool; 5]) -> VecDeque<Attempt> {
    bridge_search::plan(saved, blocked, bridges_available, search, |mode| ticked(ways, mode)).into_iter()
        .map(|(mode, source)| Attempt::of(mode, source)).collect()
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Direct => tr("Tor without bridges", "Tor без мостов"),
        Mode::Obfs4 => tr("obfs4 bridges", "мосты obfs4"),
        Mode::Snowflake => "Snowflake",
        Mode::WebTunnel => "WebTunnel",
        Mode::Meek => "meek",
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
            "meek" => Self::Tor(Mode::Meek),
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
            Self::Tor(Mode::Meek) => "meek",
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
    quick_relays: bool,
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

// More relays than a check can try keep the first ones. Refusing the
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
        let needs_bridges = matches!(route, Route::Tor(Mode::Obfs4 | Mode::Snowflake | Mode::Meek | Mode::WebTunnel | Mode::Own));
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
        // Never shorten a check across distinct payment and chat lists.
        let quick_relays = relays.len() >= 3 && matches!((relay("relay"), relay("chat_relay")),
            (Some(payment), Some(chat)) if payment == chat);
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
            route, bridges: bridges.into(), revision: value.get("revision").and_then(Value::as_u64), checked, consent, network, nostr, relays, quick_relays, peers,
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
            route_profile: value.get("route_profile").and_then(Value::as_u64)
                .filter(|id| *id <= 2).and_then(|id| i32::try_from(id).ok()).unwrap_or_default(),
            nostr_direct: value.get("nostr_direct").and_then(Value::as_bool) == Some(true),
            sync_over_tor: value.get("sync_over_tor").and_then(Value::as_bool) == Some(true),
        })
    }

    pub(super) fn direct_nostr(&self) -> bool {
        self.direct() || (matches!(self.route, Route::Tor(_)) && self.nostr_direct)
    }

    pub(super) fn direct(&self) -> bool { self.route == Route::Direct }

    fn address_profile(&self) -> bool {
        self.route_profile == 2 && !self.sync_over_tor && self.nostr_direct
    }

    fn probe_relays_over_tor(&self) -> bool {
        self.nostr && !self.address_profile()
    }

    fn using_builtin_fallback(&self) -> bool {
        self.nostr && matches!(self.route, Route::Tor(_)) && !self.nostr_direct
            && self.verified_relays.as_ref().is_some_and(Vec::is_empty)
    }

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
enum ProbeError {
    BridgeProgramFailed, Start, Download,
    /// Bridges came and are kept, none of them of the kind of this probe.
    OtherKinds,
}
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
    /// Only the node probe says how Tor comes up.
    progress: Option<PathBuf>,
    done: Option<u16>,
}

impl ProbeChild {
    fn start(program: &Path, args: &[&std::ffi::OsStr], input: Stdio, receipt: PathBuf, progress: Option<PathBuf>) -> io::Result<Self> {
        let mut command = Command::new(program);
        let told = match &progress { Some(path) => Stdio::from(std::fs::File::create(path)?), None => Stdio::null() };
        command.args(args).stdin(input).stdout(std::fs::File::create(&receipt)?).stderr(told);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = command.spawn()?;
        Ok(Self { child, receipt, progress, done: None })
    }

    fn progress(&self) -> Option<(u8, Trouble)> {
        let mut text = String::new();
        std::fs::File::open(self.progress.as_ref()?).ok()?.take(64 * 1024).read_to_string(&mut text).ok()?;
        tor_line(&text)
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
        if self.progress.is_some() { (receipt == "node-ready").then_some(1) } else { relay_receipt(receipt) }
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

/// Why Tor does not come up, as far as it knows itself.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Trouble { #[default] None, Offline, Filtered, Clock, Other }

impl Trouble {
    fn read(word: &str) -> Self {
        match word {
            "offline" => Self::Offline,
            "filtering" => Self::Filtered,
            "clock" => Self::Clock,
            "tor-unreachable" => Self::Other,
            // a directory that does not load yet is no reason to give up
            _ => Self::None,
        }
    }
}

/// The last line the node probe wrote about its Tor: `tor 45 offline`.
fn tor_line(text: &str) -> Option<(u8, Trouble)> {
    let whole = text.rfind('\n').and_then(|end| text.get(..end))?;
    let line = whole.lines().rev().find_map(|line| line.trim_end().strip_prefix("tor "))?;
    let (percent, reason) = line.split_once(' ')?;
    Some((percent.parse::<u8>().ok().filter(|n| *n <= 100)?, Trouble::read(reason)))
}

fn goes_slowly(mode: Mode) -> bool { matches!(mode, Mode::Snowflake | Mode::Meek) }

/// How the Tor of one attempt is coming up.
#[derive(Clone, Copy, Debug)]
struct Climb {
    began: Instant,
    percent: u8,
    // the first percentage heard
    base: Option<u8>,
    trouble: Trouble,
    // since when Tor has named the same kind of trouble without a break
    since: Option<Instant>,
    /// Its bridges start slowly, whatever the way is called: bridges of the owner's own.
    slow: bool,
    /// No other way is left: nothing is won by giving up early.
    last: bool,
}

impl Climb {
    fn new(began: Instant) -> Self { Self { began, percent: 0, base: None, trouble: Trouble::None, since: None, slow: false, last: false } }

    fn hear(&mut self, percent: u8, trouble: Trouble, now: Instant) {
        self.percent = percent;
        self.base.get_or_insert(percent);
        if trouble == Trouble::None { self.since = None; } else { self.since.get_or_insert(now); }
        self.trouble = trouble;
    }

    fn stuck_for(&self, now: Instant) -> Duration {
        self.since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }

    /// The whole time of the way would not help any more.
    fn hopeless(&self, mode: Mode, now: Instant) -> bool {
        // the only way is given up early for one reason: nothing at all can be reached
        if self.last && self.trouble != Trouble::Offline { return false; }
        self.stuck_for(now) >= if self.last || self.slow || goes_slowly(mode) { STUCK_SLOW } else { STUCK }
    }

    /// Nothing yet: worth trying another way beside this one.
    fn quiet(&self, mode: Mode, now: Instant) -> bool {
        let patience = if self.slow || goes_slowly(mode) { QUIET_SLOW } else { QUIET };
        now.saturating_duration_since(self.began) >= patience && (!self.reached() || self.since.is_some())
    }

    fn reached(&self) -> bool {
        self.percent == 100 || self.base.is_some_and(|base| self.percent >= base.saturating_add(REACHED))
    }
}

struct Probe {
    attempt: Attempt,
    climb: Arc<Mutex<Climb>>,
    // an answer taken from `reply` while this probe ran beside another one
    early: Option<Result<Evidence, ProbeError>>,
    // A starred single bridge cannot certify the whole configured bridge pool.
    priority_only: bool,
    download_budget: Duration,
    bridges: Arc<str>,
    /// WebTunnel bridges fetched for this attempt, in place of `bridges`
    fetched: Arc<Mutex<Option<Arc<str>>>>,
    began: Instant,
    cancelled: Arc<AtomicBool>,
    node_ready: Arc<AtomicBool>,
    first_answers: Arc<std::sync::atomic::AtomicUsize>,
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

    fn climbing(&self) -> Climb {
        self.climb.lock().map_or_else(|_| Climb::new(self.began), |climb| *climb)
    }

    fn answer(&mut self) -> Result<Result<Evidence, ProbeError>, mpsc::TryRecvError> {
        self.early.take().map_or_else(|| self.reply.try_recv(), Ok)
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

/// The child gets a timeout in seconds. The parent also budgets time for its receipt.
struct ProbeBudget {
    seconds: u64,
    deadline: Instant,
}

#[derive(Clone)]
struct Targets {
    chain: PathBuf,
    transport: Option<PathBuf>,
    scratch: PathBuf,
    network: &'static str,
    relays: Vec<String>,
    quick_relays: bool,
    peers: String,
    nostr: bool,
    allow_bridge_download: bool,
    webtunnel_route: Option<(Mode, Arc<str>)>,
}

impl Targets {
    fn from_status(app: &App, status: &HostStatus) -> Option<Self> {
        let nostr = status.probe_relays_over_tor();
        Some(Self {
            chain: helper("--chain")?,
            transport: helper("--transport"),
            scratch: crate::settings_directory(&preference_path()?).to_path_buf(),
            network: if status.network.unwrap_or_else(|| app.get_testnet()) { "test" } else { "main" },
            relays: if nostr { status.relays.clone() } else { Vec::new() },
            quick_relays: nostr && status.quick_relays,
            peers: status.peers.clone(),
            // The node probe checks the transaction broadcast path. A direct
            // Nostr service is neither a prerequisite nor evidence for Tor.
            nostr,
            allow_bridge_download: app.global::<ConnectionCheck>().get_allow_bridge_download(),
            webtunnel_route: match status.route {
                Route::Tor(mode) if app.global::<crate::ui::Lamps>().get_tor_tone() == 1 =>
                    Some((mode, status.bridges.clone())),
                _ => None,
            },
        })
    }

    fn probe(
        &self, state: &Path, cache: &Path, bridge: &Path, budget: ProbeBudget,
        cancelled: &AtomicBool, node_ready: &AtomicBool, mode: Mode, climb: &Mutex<Climb>,
    ) -> Result<Evidence, ProbeError> {
        use std::ffi::OsStr;
        let ProbeBudget { seconds, deadline } = budget;
        let seconds = seconds.to_string();
        // Tor keeps its directory between checks of the same way, so a repeat
        // check does not download the whole network list again.
        let chain_dir = cache.join(tor::NODE);
        let relay_dir = cache.join("nostr");
        if private_dirs(&chain_dir).is_err() || (self.nostr && private_dirs(&relay_dir).is_err()) {
            return Err(ProbeStart);
        }
        let node = (|| {
            let list = state.join("peers");
            std::fs::write(&list, &self.peers).ok()?;
            let input = Stdio::from(std::fs::File::open(list).ok()?);
            ProbeChild::start(&self.chain, &[
                OsStr::new("probe-node"), OsStr::new(self.network), chain_dir.as_os_str(), bridge.as_os_str(), OsStr::new(&seconds),
            ], input, state.join("node.receipt"), Some(state.join("node.progress"))).ok()
        })();
        let Some(mut node) = node else { return Err(ProbeStart) };
        let mut relay = self.transport.as_ref().filter(|_| self.nostr && !self.relays.is_empty()).and_then(|program| {
            let list = state.join("relays");
            std::fs::write(&list, self.relays.join("\n")).ok()?;
            let input = Stdio::from(std::fs::File::open(list).ok()?);
            let command = if self.quick_relays { "probe-relays-fast" } else { "probe-relays" };
            ProbeChild::start(program, &[OsStr::new(command), relay_dir.as_os_str(), bridge.as_os_str(), OsStr::new(&seconds)],
                input, state.join("relay.receipt"), None).ok()
        });
        let mut failed_at = None;
        let mut listened = crate::clock::now();
        loop {
            if cancelled.load(Ordering::Acquire) { return Ok(Evidence::default()); }
            let now = crate::clock::now();
            if now.saturating_duration_since(listened) >= Duration::from_millis(500) {
                listened = now;
                if let (Some((percent, trouble)), Ok(mut climb)) = (node.progress(), climb.lock()) {
                    climb.hear(percent, trouble, now);
                    // the end of the time would say the same, minutes later
                    if node.done.is_none() && climb.hopeless(mode, now) { return Ok(Evidence::default()); }
                }
            }
            let node_ok = node.poll()?;
            if node_ok == Some(1) { node_ready.store(true, Ordering::Release); }
            let relay_ok = relay.as_mut().map_or(Ok(Some(0)), ProbeChild::poll)?;
            // With no Grin receipt, allow an already launched relay helper to
            // report a startup error, but do not wait another full Tor budget.
            if node_ok == Some(0) && (relay_ok.is_some()
                || crate::clock::since(*failed_at.get_or_insert_with(crate::clock::now)) >= RECEIPT_GRACE) {
                return Ok(Evidence::default());
            }
            if (node_ok.is_some() && relay_ok.is_some()) || crate::clock::now() >= deadline {
                return Ok(Evidence { node: node_ok == Some(1), mask: relay_ok.unwrap_or_default() });
            }
            crate::clock::sleep(Duration::from_millis(100));
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CheckKind {
    Foreground, Setup, Return, Payments,
    /// Tor has been silent for minutes and the wallet looks for another way.
    Recover,
}

struct Check {
    targets: Targets,
    own: String,
    preferred: Option<(Mode, Arc<str>)>,
    saved: Option<(Mode, Arc<str>)>,
    expected: Route,
    revision: Option<u64>,
    kind: CheckKind,
    // A repeat after a partial result may search other permitted transports.
    // Keep the current route until one also verifies a relay in both rounds.
    keep_partial: Option<Mode>,
    /// What the search knows of bridges, and the ways the owner left ticked;
    /// nothing when the way was chosen by hand.
    search: Option<(Search, [bool; 5])>,
    remaining: VecDeque<Attempt>,
    probing: Option<Probe>,
    /// The next way, tried beside one that has nothing to show yet.
    second: Option<Probe>,
    /// What the ways that failed said of themselves.
    troubles: Vec<Trouble>,
    stopped: bool,
}

impl Check {
    /// What all the failures together mean for the owner.
    fn verdict(&self) -> Outcome {
        if self.troubles.contains(&Trouble::Clock) {
            Outcome::WrongClock
        } else if !self.troubles.is_empty() && self.troubles.iter().all(|one| *one == Trouble::Offline) {
            Outcome::NoInternet
        } else {
            Outcome::NoReply
        }
    }

    /// Whether another way may be started now. Never beside a bridge the owner
    /// marked, and never while a route in use waits only for its relays.
    fn wants_second(&self, now: Instant) -> bool {
        self.second.is_none() && !self.stopped && self.keep_partial.is_none() && self.preferred.is_none() && !self.remaining.is_empty()
            && self.probing.as_ref().is_some_and(|probe| {
                !probe.priority_only && !probe.cancelled.load(Ordering::Acquire) && !probe.node_ready.load(Ordering::Acquire)
                    && (self.opens_with_two(probe) || if probe.fetching() { now.saturating_duration_since(probe.began) >= QUIET }
                       else { probe.climbing().quiet(probe.attempt.mode, now) })
            })
    }

    /// Where Tor is blocked any single way may be blocked too: the first two
    /// begin together. Tor without bridges is given its chance alone first.
    fn opens_with_two(&self, probe: &Probe) -> bool {
        probe.attempt.mode != Mode::Direct && self.search.as_ref().is_some_and(|(search, _)| search.opening())
    }

    /// The service has answered one of the probes: its bridges join the plan.
    fn restock(&mut self) {
        let answered = |probe: &Option<Probe>| probe.as_ref().filter(|probe| probe.attempt.source == Source::Ask)
            .and_then(|probe| probe.fetched.lock().ok()?.clone());
        if let Some(recipe) = answered(&self.probing).or_else(|| answered(&self.second)) { self.replan(&recipe); }
    }

    /// Plans the rest of the search anew from what is kept now. `recipe` are the
    /// bridges already under way; empty when the answer brought none for them.
    fn replan(&mut self, recipe: &Arc<str>) {
        let folder = self.targets.scratch.join("connection-check");
        let Some((search, ways)) = self.search.as_mut().filter(|(search, _)| !search.renewed()) else { return };
        search.begun(&Source::Ask, recipe);
        search.renew(&folder);
        let fresh = search.attempts(|mode| ticked(*ways, mode)).into_iter().map(|(mode, source)| Attempt::of(mode, source));
        self.remaining = bridge_search::rejoin(std::mem::take(&mut self.remaining), |attempt| attempt.source == Source::Saved, fresh);
    }

    /// Remembers how the bridges of a finished probe did. A missing network or a
    /// wrong clock says nothing about them.
    fn note(&self, probe: &Probe, worked: bool) {
        let bridges = probe.fetched.lock().ok().and_then(|slot| slot.clone()).unwrap_or_else(|| probe.bridges.clone());
        let blameless = matches!(probe.climbing().trouble, Trouble::Offline | Trouble::Clock) || probe.cancelled.load(Ordering::Acquire);
        if self.targets.scratch.as_os_str().is_empty() || !worked && blameless { return; }
        bridge_search::note(&self.targets.scratch.join("connection-check"), &bridges, worked, write_private);
    }

    /// The answer of the way beside: a good one takes the place of the first.
    /// `true`: the program for bridges cannot be started.
    fn hear_second(&mut self, now: Instant) -> bool {
        let Some(second) = &mut self.second else { return false };
        if second.early.is_some() { return false; }
        let heard = match second.reply.try_recv() {
            Ok(answer) => Some(answer),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(ProbeStart)),
            Err(mpsc::TryRecvError::Empty) =>
                (now.saturating_duration_since(second.began) >= second.maximum()).then(|| Ok(Evidence::default())),
        };
        match heard {
            None => false,
            Some(Ok(evidence)) if evidence.node => {
                let relays = evidence.mask != 0;
                second.early = Some(Ok(evidence));
                // the first already has relays and is being looked at again: a way
                // without any only waits in case that one fails
                let better = self.targets.nostr && !relays
                    && self.probing.as_ref().is_some_and(|probe| probe.first_answers.load(Ordering::Acquire) > 0);
                if !better { self.probing = self.second.take(); }
                false
            }
            Some(answer) => {
                if !matches!(answer, Err(ProbeError::Download | ProbeError::OtherKinds)) { self.troubles.push(second.climbing().trouble); }
                let ended = self.second.take();
                if let Some(ended) = ended {
                    if answer.is_ok() { self.note(&ended, false); }
                    if ended.attempt.source == Source::Ask { self.replan(&Arc::from("")); }
                }
                matches!(answer, Err(BridgeProgramFailed))
            }
        }
    }

    fn drop_bridges(&mut self) {
        let plain = |mode| matches!(mode, Mode::Direct | Mode::Own);
        self.remaining.retain(|attempt| plain(attempt.mode));
        if self.second.as_ref().is_some_and(|probe| !plain(probe.attempt.mode)) { self.second = None; }
    }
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
enum Outcome {
    Applying, ApplyFailed, DownloadFailed, TimedOut, Verified(Mode, usize, usize), NodeOnly(Mode), NoReply, SetupError, ConfirmDirect,
    /// No way could open a single connection.
    NoInternet,
    /// Tor's certificates are out of date for the clock of this device.
    WrongClock,
}

// Every one-shot probe owns its own cancellation flag. A late callback cannot
// clear the next probe's progress or publish a result in another profile.
struct BridgeTimer {
    began: Instant,
    limit: Duration,
    cancelled: Arc<AtomicBool>,
}

impl BridgeTimer {
    fn new(limit: Duration) -> Self {
        Self { began: crate::clock::now(), limit, cancelled: Arc::new(AtomicBool::new(false)) }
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

/// When the wallet looks for another way by itself.
#[derive(Debug, Default)]
struct Watch {
    lost_since: Option<Instant>,
    looked: Option<Instant>,
    not_before: Option<Instant>,
    failed: u32,
    /// The wallet left plain Tor by itself, so plain Tor may be tried again.
    from_plain: bool,
    /// The way in use answered a check while the wallet's own Tor stayed lost:
    /// next time the others come first.
    answered: Option<Mode>,
    /// What was allowed when the search began: ways, "Tor is blocked".
    basis: Option<([bool; 5], bool)>,
    /// What the last search of the wallet's own came to, until Tor works.
    found_nothing: Option<Outcome>,
    /// The owner has been asked what to do, once for this failure.
    asked: bool,
    /// A wallet without a route goes on looking for one by itself.
    looking: bool,
    /// The owner waited for Tor at the last look.
    wanted: bool,
    /// When the last search came to its end.
    ended: Option<Instant>,
}

impl Watch {
    /// `lost`: how long this state of Tor may last, `None` while Tor works.
    fn due(&mut self, lost: Option<Duration>, now: Instant) -> bool {
        // a computer that slept saw nothing: the time is counted anew
        let slept = self.looked.replace(now).is_some_and(|last| now.saturating_duration_since(last) > Duration::from_secs(60));
        if slept {
            self.lost_since = None;
            // and the network may be another one
            self.hurry(now);
        }
        let Some(patience) = lost else {
            self.forget();
            return false;
        };
        let since = *self.lost_since.get_or_insert(now);
        now.saturating_duration_since(since) >= patience && self.not_before.is_none_or(|at| now >= at)
    }

    fn forget(&mut self) {
        *self = Self { looked: self.looked, from_plain: self.from_plain, looking: self.looking, wanted: self.wanted, ..Self::default() };
    }

    /// The owner has just opened what needs Tor: the long pause after an earlier
    /// search is over. Once for each opening, not as long as it stays open.
    fn wanted(&mut self, wanted: bool, now: Instant) {
        if wanted && !std::mem::replace(&mut self.wanted, wanted) { self.hurry(now); }
        self.wanted = wanted;
    }

    /// Cuts the pause short, but never to less than a minute after a search.
    fn hurry(&mut self, now: Instant) {
        let soonest = self.ended.and_then(|at| at.checked_add(SOON)).unwrap_or(now);
        self.not_before = self.not_before.map(|at| at.min(soonest));
    }

    /// Whether the first search is made again: the owner did not stop it, and
    /// the pause is over.
    fn again(&self, now: Instant) -> bool { self.looking && self.not_before.is_none_or(|at| now >= at) }

    /// No search before this much time has passed.
    fn wait(&mut self, now: Instant, pause: Duration) {
        self.not_before = self.not_before.max(now.checked_add(pause));
    }

    /// Every way of the wallet's own search failed. No network and a wrong
    /// clock are not "Tor is blocked", and ask nothing.
    fn nothing_found(&mut self, verdict: Outcome) { self.found_nothing = Some(verdict); }

    /// 1: no network, 2: a wrong clock, 3: no way to Tor opened and the owner
    /// has not answered yet, 0: nothing to say.
    fn word(&self) -> i32 {
        match self.found_nothing {
            Some(Outcome::NoInternet) => 1,
            Some(Outcome::WrongClock) => 2,
            Some(_) if !self.asked => 3,
            _ => 0,
        }
    }

    /// A search found nothing: the next one waits, counted from here.
    fn ended(&mut self, now: Instant) {
        self.basis = None;
        self.ended = Some(now);
        // No network, or a wrong clock, is over at any moment, and to look
        // costs nothing then: the wallet does not wait two hours after it
        if matches!(self.found_nothing, Some(Outcome::NoInternet | Outcome::WrongClock)) {
            self.not_before = now.checked_add(SOON);
            return;
        }
        self.not_before = now.checked_add(RECOVERY_PAUSE.saturating_mul(1 << self.failed.min(3)));
        self.failed = self.failed.saturating_add(1);
    }
}

/// How long a Tor that does not work is waited for before the other ways are
/// tried. `None` while it works. A way that starts `slow`ly is not hurried: another
/// one would take its place just before it is ready.
fn patience(lost: bool, starting: bool, paying: bool, watched: bool, slow: bool) -> Option<Duration> {
    match (lost, starting) {
        (true, _) => Some(if paying { LOST_WANTED } else if watched { LOST_WATCHED } else { LOST }),
        (false, true) => Some(if paying && !slow { STARTING_WANTED } else { LOST_STARTING }),
        (false, false) => None,
    }
}

/// The sheets of a payment: to send, its text, to receive, and the choice
/// between them. With one of them open the owner waits for Tor.
fn payment_sheet(sheet: i32) -> bool { matches!(sheet, 1 | 2 | 4 | 115) }

/// Where a new way may take its place at once. It restarts the services, so it
/// does not come between the owner and anything but a payment not yet sent.
fn calm(page: i32, sheet: i32) -> bool { matches!(page, 1 | 4) && (sheet == 0 || payment_sheet(sheet)) }

/// What becomes of a way that was found while a payment was under way.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Found { Wait, Use, Drop }

/// `back`: Tor works again by itself. `same`: the route is still the one the
/// search began with. `free`: no payment is under way and nothing is in the way.
fn found_step(age: Duration, back: bool, same: bool, free: bool) -> Found {
    if back || !same || age >= FOUND_KEEPS { Found::Drop } else if free { Found::Use } else { Found::Wait }
}

#[derive(Default)]
struct State {
    watch: Watch,
    /// The way a search of the wallet's own has found, until it may be used.
    found: Option<(Success, Instant)>,
    bridge_program_failed: bool,
    last_bridge_check: Option<(Mode, String, Duration)>,
    check: Option<Check>,
    outcome: Option<Outcome>,
    status: Option<HostStatus>,
    suggestion: Option<Success>,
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

    // After a lock the one-check grant is gone. Offer a new, explicit
    // action only for the same saved direct route, never for a Tor route.
    fn can_resume_direct_sync(&self) -> bool {
        self.unlocked
            && matches!(self.setup, Some(SetupStage::Offline | SetupStage::Failed))
            && self.status.as_ref().is_some_and(|s| {
                s.route == Route::Pending && s.asked && !s.sync_over_tor
                    && !s.temporary_sync && s.revision.is_some()
            })
            && !self.retry_with_direct_sync()
    }

    // An old pause may offer the saved choice, but is never itself consent.
    fn can_offer_address_start(&self) -> bool {
        self.unlocked && self.status.as_ref().is_some_and(|s| {
            s.route == Route::Pending && s.revision.is_some() && !s.legacy_bridges_unreadable
                && !s.temporary_sync && !s.sync_over_tor
                && ((!s.asked && self.setup == Some(SetupStage::Sync) && s.route_profile == 0)
                    || (s.address_profile() && self.can_resume_direct_sync()))
        })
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

    /// Audit 24 A1: the first setup still says it is checking, and no check
    /// is left: a new status stopped it, or what it found is for an older
    /// status.
    fn setup_lost_its_check(&self) -> bool {
        self.setup == Some(SetupStage::Running) && self.check.is_none()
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

/// Whether the wallet opened last goes through Tor with everything. A new
/// wallet made beside it does the same: nobody chose anything else for it.
fn remember_everything(app: &App, status: &HostStatus) {
    let word = if status.route_profile == 1 { "on" } else { "off" };
    let Some(path) = preference_path() else { return };
    if crate::read_ui_preferences(&path).is_ok_and(|saved| saved.get("tor_everything").map_or("off", String::as_str) != word) {
        let _ = write_preferences(&path, |saved| { saved.insert("tor_everything", word.into()); });
    }
    show_everything(app);
}

fn show_everything(app: &App) {
    let wizard = app.global::<crate::ui::Onboarding>();
    wizard.set_all_tor(everything(preference_path().as_deref()));
    if !wizard.get_pending() && !wizard.get_setup_only() { wizard.set_mode(wizard.get_default_mode()); }
}

fn everything(path: Option<&Path>) -> bool {
    path.and_then(|path| crate::read_ui_preferences(path).ok()).is_some_and(|saved| saved.get("tor_everything").is_some_and(|word| word == "on"))
}

/// The connection of a wallet just made: the usual one, or all through Tor as
/// the wallet before it. "Start with bridges" belongs to the network this
/// device is on, not to a wallet: it stays as it is.
pub(super) fn for_a_new_wallet(app: &App) {
    let wizard = app.global::<crate::ui::Onboarding>();
    wizard.set_mode(wizard.get_default_mode());
    wizard.set_bridges(app.global::<ConnectionCheck>().get_blocked());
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

/// The slow kind of bridge Tor goes through now, by the route the connection
/// check settled on, or else the bridges the owner chose. The window says so.
pub(super) fn slow_bridge() -> Option<&'static str> {
    // a managed connection knows its route; without one, the saved choice tells
    let mode = if managed() { selected_tor().map(|(mode, _)| mode) } else { bridge_choice().map(|(mode, _)| mode) };
    match mode {
        Some(Mode::Snowflake) => Some("Snowflake"),
        Some(Mode::Meek) => Some("meek"),
        _ => None,
    }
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

/// Whether the chosen way takes the board and the exchange out of Tor;
/// nothing while no way stands yet.
pub(super) fn services_direct() -> Option<bool> {
    STATE.with(|state| {
        let state = state.borrow();
        let status = state.status.as_ref().filter(|status| status.route != Route::Pending)?;
        Some(status.direct() || status.address_profile())
    })
}

pub(super) fn direct() -> Option<bool> {
    STATE.with(|state| state.borrow().status.as_ref().map(HostStatus::direct))
}

pub(super) fn pending() -> bool {
    STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| status.route == Route::Pending))
}

pub(super) fn unlocked(app: &App, status: HostStatus) {
    app.global::<ConnectionCheck>().set_wizard_answers(false);
    app.global::<ConnectionCheck>().set_return_after_bridges(false);
    let detached = status.temporary_sync;
    if status.route == Route::Pending {
        app.global::<ConnectionCheck>().set_setup_chain_tor(status.sync_over_tor);
    }
    if !matches!(status.route, Route::Pending) { remember_everything(app, &status); }
    update(app, status);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.unlocked = true;
        let Some(status) = state.status.as_ref() else { return };
        match status.route {
            Route::Pending if !status.asked => state.setup = Some(SetupStage::Automatic),
            // The search was cut off by the end of the program: it goes on.
            // "Don't connect" is the owner's word and stays.
            Route::Pending if crate::profile_settings::tor_looking() => {
                state.setup = Some(SetupStage::Failed);
                state.setup_interrupted = false;
                state.watch.looking = true;
            }
            Route::Pending => state.setup = Some(SetupStage::Offline),
            Route::Tor(Mode::Direct) if status.address_profile() && status.checked.is_none() => {
                state.startup = Some(CheckKind::Payments);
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

/// The first-start window already answered the questions of the first
/// unlock: Tor or not, bridges first, and whether blocks load during the check.
fn answer_from_onboarding(app: &App) {
    let onboarding = app.global::<crate::ui::Onboarding>();
    if !onboarding.get_pending() { return; }
    // A repeated setup has already gated the previous route during unlock.
    if STATE.with(|state| state.borrow().setup) != Some(SetupStage::Automatic) { return; }
    app.global::<ConnectionCheck>().set_wizard_answers(true);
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
        .is_some_and(HostStatus::using_builtin_fallback))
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

// Cache files are only hints. Apply the same limits as on helper output,
// including when the file grows after the metadata check.
fn cached_text(path: &Path, limit: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit { return None; }
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(limit.checked_add(1)?).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

/// The WebTunnel bridges kept, as lines for the editor, and the country.
fn kept_webtunnel(scratch: &Path) -> Option<(String, Option<String>)> {
    let (stock, _) = bridge_search::kept(&scratch.join("connection-check"));
    let lines = stock.lines(Kind::WebTunnel).join("\n");
    tor::check_own(&lines, Mode::WebTunnel).ok()?;
    Some((lines, stock.country))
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
    let began = crate::clock::now();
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
            if crate::clock::since(began) >= within { return Err("no answer in time"); }
            if let Some(status) = child.try_wait().map_err(|_| "helper failed")? {
                let wait = || within.saturating_sub(crate::clock::since(began)).min(Duration::from_secs(2));
                let text = out.recv_timeout(wait()).map_err(|_| "invalid output")?;
                let why = err.recv_timeout(wait()).unwrap_or_default();
                return Ok((status.success(), text, why));
            }
            crate::clock::sleep(Duration::from_millis(100));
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
        "the bridge service gave no bridge" => "no bridges returned",
        _ => "bridge helper failed",
    }
}

/// Background threads have no UI preferences. Pass the actual settings
/// directory to every lookup, including the automatic connection check.
fn note_webtunnel(scratch: &Path, way: &str, what: &str) {
    let now = crate::clock::wall().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = format!("{now} · {way} · {what}\n");
    let path = scratch.join("connection-check").join("webtunnel-last.txt");
    let _ = write_private(&path, line.as_bytes());
}

/// Explicit and background requests share one state lease. With Tor up,
/// never silently fall back to a direct CDN request on failure.
fn ask_webtunnel(chain: &Path, scratch: &Path, route: Option<(Mode, &str)>, country: Option<&str>,
    cancelled: &AtomicBool) -> Result<Stock, &'static str>
{
    let _lease = reserve_helper(scratch, "webtunnel.lock").map_err(|_| "another bridge request is active")?;
    let way = if route.is_some() { "tor" } else { "cdn" };
    let result: Result<Stock, &'static str> = (|| {
        let mode = route.map_or(Mode::WebTunnel, |(mode, _)| mode);
        let state = check_cache(scratch, mode).join("moat");
        private_dirs(&state).map_err(|_| "cannot open helper folder")?;
        let file = state.join("bridges.txt");
        let mut args = vec![std::ffi::OsStr::new("moat-bridges"), std::ffi::OsStr::new(way), state.as_os_str()];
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
        let reply = helper_reply(chain, &args, None, within, cancelled);
        // the lines may be the owner's own: they do not stay in a folder of the check
        if route.is_some() { let _ = std::fs::remove_file(&file); }
        let (ok, out, why) = reply?;
        if !ok { return Err(bridge_failure(&why)); }
        if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
        bridge_search::keep(&scratch.join("connection-check"), &out, route.is_some() && country.is_none(), write_private).map_err(|error|
            if error.kind() == io::ErrorKind::InvalidData { "no bridges returned" } else { "cannot save bridges" })
    })();
    note_webtunnel(scratch, way, result.as_ref().err().copied().unwrap_or("bridges saved"));
    result
}

/// Asks the service for this search; its WebTunnel bridges as a recipe. The
/// others it gave are kept and tried by the search after them.
fn fetch_webtunnel(targets: &Targets, cancelled: &AtomicBool) -> Result<String, ProbeError> {
    let route = targets.webtunnel_route.as_ref().map(|(mode, text)| (*mode, text.as_ref()));
    if route.is_none() && !targets.allow_bridge_download { return Err(ProbeError::Download); }
    let country = bridge_search::kept(&targets.scratch.join("connection-check")).0.country;
    let stock = ask_webtunnel(&targets.chain, &targets.scratch, route, country.as_deref(), cancelled).map_err(|_| ProbeError::Download)?;
    bridge_search::first_webtunnel(&stock).ok_or(ProbeError::OtherKinds)
}

/// Once Tor works, bridges of every kind are asked for again through it, for
/// the day it is blocked, in the background.
fn refresh_webtunnel(app: &App, mode: Mode, bridges: &str) {
    if app.global::<ConnectionCheck>().get_webtunnel_busy() { return; }
    let Some(chain) = helper("--chain") else { return };
    let Some(scratch) = preference_path().map(|path| crate::settings_directory(&path).to_path_buf()) else { return };
    if !bridge_search::wants_more(&scratch.join("connection-check")) {
        return;
    }
    // at most once a day, whether it gave bridges or not: it starts a Tor of its own
    let tried = scratch.join("connection-check").join("webtunnel-tried");
    let recent = std::fs::metadata(&tried).ok().and_then(|m| m.modified().ok()).and_then(|at| crate::clock::wall().duration_since(at).ok())
        .is_some_and(|age| age < Duration::from_secs(24 * 3600));
    if recent || private_dirs(&scratch.join("connection-check")).is_err() {
        return;
    }
    let country = bridge_search::kept(&scratch.join("connection-check")).0.country;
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
            if let Ok(stock) = result { fill_editor(&app, true, stock.lines(Kind::WebTunnel).join("\n")); }
        });
    });
    if worker.is_ok() { asking_webtunnel(app); } else { download_finished(app); }
}

/// WebTunnel is asked for once a session by itself, after Tor came up.
static WEBTUNNEL_AFTER_TOR: AtomicBool = AtomicBool::new(false);

/// Tor works: WebTunnel bridges are asked for through it, for the
/// day Tor is blocked (no more than once a day, and only when none are kept).
pub(super) fn tor_came_up(app: &App) {
    if WEBTUNNEL_AFTER_TOR.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some((mode, bridges)) = selected_tor() {
        if mode != Mode::Own {
            refresh_webtunnel(app, mode, &bridges);
        }
    }
}

/// What the network center says of WebTunnel: the bridges kept, or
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
    // written by this program in English, for the log as well
    let why = match why {
        "no answer in time" | "the bridge service did not answer in time" => tr("no answer in time", "нет ответа вовремя"),
        "no valid WebTunnel bridges" | "no bridges returned" | "the bridge service gave no bridge" => tr("the service has none now", "у службы их сейчас нет"),
        "invalid bridge service response" | "the bridge service gave an answer that could not be read" => tr("the answer could not be read", "ответ не удалось прочитать"),
        "cannot save bridges" | "cannot open helper folder" | "cannot save bridge recipe" => tr("the wallet cannot write its file", "кошелёк не может записать файл"),
        _ => tr("the service could not be reached", "до службы не достучались"),
    };
    fill(tr("WebTunnel: the last asking gave no bridges: {}", "WebTunnel: последний запрос не дал мостов: {}"), &[why])
}

/// What asking a Nostr name (Goblin's, NIP-05) needs, gathered on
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
        let reply = helper_reply(&self.chain, &args, Some(name), Duration::from_secs(125), &self.cancelled);
        // the lines may be the owner's own: they do not stay here
        let _ = std::fs::remove_file(&self.file);
        let (ok, text, why) = reply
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

/// The WebTunnel bridges kept, as lines for the bridge editor.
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
        let country = bridge_search::kept(&scratch.join("connection-check")).0.country;
        let result = ask_webtunnel(&chain, &scratch, route, country.as_deref(), &cancelled);
        let _ = weak.upgrade_in_event_loop(move |app| {
            if cancelled.load(Ordering::Acquire) { return; }
            let check = app.global::<ConnectionCheck>();
            download_finished(&app);
            if !preference_path().is_some_and(|path| crate::settings_directory(&path) == scratch) { return; }
            match result {
                Ok(stock) => {
                    // the service may have named other ways only: they are kept, the editor has nothing new
                    let lines = stock.lines(Kind::WebTunnel).join("\n");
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
    if tor::starts_slowly(&bridges) {
        attempt.seconds = attempt.seconds.max(budget(Mode::Snowflake));
    }
    let attempt_seconds = attempt.seconds;
    let download_budget = if fetch { download_timeout(targets.webtunnel_route.is_some()) } else { Duration::ZERO };
    let state = tempfile::Builder::new().prefix("grinsight-connect-").tempdir_in(&targets.scratch)?;
    let mode = attempt.mode;
    let claim = bridge_search::Claim::of(&targets.scratch.join("connection-check"), Route::Tor(mode).word());
    let cache = claim.path().to_path_buf();
    let bridge = state.path().join(tor::FILE);
    std::fs::write(&bridge, bridges.as_bytes())?;
    let (send, reply) = mpsc::sync_channel(1);
    let began = crate::clock::now();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = cancelled.clone();
    let node_ready = Arc::new(AtomicBool::new(false));
    let node_seen = node_ready.clone();
    let confirming = Arc::new(AtomicBool::new(false));
    let second_round = confirming.clone();
    let first_answers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let answered = first_answers.clone();
    let climb = Arc::new(Mutex::new(Climb { slow: tor::starts_slowly(&bridges), ..Climb::new(began) }));
    let heard = climb.clone();
    let fetched = Arc::new(Mutex::new(None));
    let found = fetched.clone();
    let clock = crate::clock::local();
    std::thread::Builder::new().name("connection-check".into()).spawn(move || {
        crate::clock::follow(clock);
        // WebTunnel without bridges of its own: fetched first
        if fetch {
            let text = fetch_webtunnel(&targets, &worker)
                .and_then(|text| std::fs::write(&bridge, text.as_bytes()).map(|()| text).map_err(|_| ProbeError::Download));
            let text = match text {
                Ok(text) => text,
                Err(why) => { let _ = send.send(Err(why)); return; }
            };
            if let Ok(mut slot) = found.lock() { *slot = Some(Arc::from(text)); }
            if let Ok(mut climb) = heard.lock() { climb.began = crate::clock::now(); }
        }
        let sample = |seconds| {
            let now = crate::clock::now();
            let deadline = now.checked_add(Duration::from_secs(seconds).saturating_add(RECEIPT_GRACE)).unwrap_or(now);
            targets.probe(state.path(), &cache, &bridge, ProbeBudget { seconds, deadline }, &worker, &node_seen, mode, &heard)
        };
        let seconds = attempt_seconds;
        let result = sample(seconds).and_then(|first| {
            if !first.node || worker.load(Ordering::Acquire) { return Ok(Evidence::default()); }
            answered.store(answering_relays(&targets.relays, first.mask).len(), Ordering::Release);
            second_round.store(true, Ordering::Release);
            let pause = crate::clock::now();
            while crate::clock::since(pause) < STABILITY_GAP && !worker.load(Ordering::Acquire) {
                crate::clock::sleep(Duration::from_millis(100));
            }
            // what the first Tor complained of says nothing about the second
            if let Ok(mut climb) = heard.lock() { climb.since = None; }
            if !worker.load(Ordering::Acquire) {
                return sample(seconds.min(RECHECK_SECONDS)).map(|second| first.confirmed_by(second));
            }
            Ok(Evidence::default())
        });
        // the list this Tor fetched serves the other programs; without it they fetch their own
        if mode == Mode::Direct && result.as_ref().is_ok_and(|evidence| evidence.node) {
            let _ = tor::shared_list::publish(&cache.join(tor::NODE), &targets.scratch);
        }
        // its programs have ended: the folder is free before the answer is heard
        drop(claim);
        let _ = send.send(result);
    })?;
    Ok(Probe { attempt, climb, early: None, priority_only: false, download_budget, bridges, fetched, began, cancelled, node_ready, first_answers, confirming, reply })
}

/// The next way that can be started. `true`: one could not.
fn launch(check: &mut Check) -> (Option<Probe>, bool) {
    let mut failed = false;
    while let Some(attempt) = check.remaining.pop_front() {
        // An explicit priority is scoped to this check. Never change transports
        // or permit an unbridged fallback when the preferred bridge fails.
        let preferred = check.preferred.take();
        let attempt = if let Some((mode, _)) = preferred.as_ref() {
            let own = Attempt { mode: *mode, seconds: attempt.seconds, source: Source::Saved };
            check.remaining.push_front(attempt);
            own
        } else { attempt };
        let bridges = match &attempt.source {
            Source::Pool(recipe) => Ok(recipe.clone()),
            Source::Ask => Err(()),
            Source::Saved => match recipe(preferred.as_ref().or(check.saved.as_ref()), attempt.mode, &check.own) {
                // WebTunnel without lines of its own gets them fetched
                Err(_) if attempt.mode == Mode::WebTunnel && check.own.trim().is_empty() => Err(()),
                Ok(bridges) => Ok(bridges),
                Err(_) => { failed = true; continue; }
            },
        };
        if let Some((search, _)) = &mut check.search {
            search.begun(&attempt.source, bridges.as_ref().unwrap_or(&Arc::from("")));
        }
        let targets = check.targets.clone();
        let tried = match bridges {
            Ok(bridges) => start_probe(targets, attempt, bridges),
            Err(()) => start_probe_with(targets, attempt, Arc::from(""), true),
        };
        match tried {
            Ok(mut probe) => {
                probe.priority_only = preferred.is_some();
                return (Some(probe), failed);
            }
            Err(_) => failed = true,
        }
    }
    (None, failed)
}

fn start_next(state: &mut State) {
    let Some(check) = &mut state.check else { return };
    // the way already under way beside the one that ended
    if let Some(second) = check.second.take() {
        check.probing = Some(second);
        state.outcome = None;
        return;
    }
    let (probe, failed) = launch(check);
    if failed { state.outcome = Some(Outcome::SetupError); }
    if let Some(probe) = probe {
        check.probing = Some(probe);
        state.outcome = None;
        return;
    }
    let verdict = check.verdict();
    state.check = None;
    state.outcome.get_or_insert(verdict);
}

/// A result of a check that runs in the background, shown to the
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
        // «Check» on a chosen route shows its progress in the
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
        let now = crate::clock::now();
        state.setup_started = Some(now);
        state.next_sync_renewal = now.checked_add(RENEW_SYNC_EVERY);
        state.retry_sync_revision = None;
        state.setup_result = None;
    });
    // cut off by the end of the program, it goes on at the next opening
    crate::profile_settings::set_tor_looking(app, true);
    run(app, app.global::<ConnectionCheck>().get_blocked(), CheckKind::Setup, choice);
    if !STATE.with(|state| state.borrow().check.is_some()) {
        fail_setup(app, false);
    }
}

fn fail_setup(app: &App, interrupted: bool) {
    // Carry the actual failure across revocation of temporary sync. Cancelling
    // the probe or receiving a status update clears the transient UI outcome.
    let failure = STATE.with(|s| match s.borrow().outcome {
        Some(reason @ (Outcome::SetupError | Outcome::DownloadFailed | Outcome::ApplyFailed | Outcome::TimedOut
            | Outcome::NoInternet | Outcome::WrongClock)) => reason,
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
        state.watch.looking = !interrupted;
        if !interrupted {
            state.watch.nothing_found(failure);
            state.watch.ended(crate::clock::now());
        }
    });
    crate::profile_settings::set_tor_looking(app, !interrupted);
    show(app);
}

// Only the visible login question may apply the default. A retry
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

fn plain_tor_allowed(app: &App) -> bool {
    let check = app.global::<ConnectionCheck>();
    fly_ui_rules::route::plain_tor_allowed(check.get_try_direct(), check.get_blocked(),
        bridge_choice().is_some_and(|(mode, _)| mode != Mode::Direct))
}

fn address_start_params() -> Value {
    json!({"action":"tor", "route_profile":2, "way":"tor", "bridges":"", "checked":false,
        "sync_over_tor":false, "nostr_direct":true, "confirmed":true, "consent":true})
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
    // A background retry reuses the saved choice. It cannot grant a new direct route.
    let reviewed = onboarding || STATE.with(|state| state.borrow().setup == Some(SetupStage::Sync));
    let confirmed = reviewed && (nostr_direct == Some(true) || chain == Some(false));
    // Install the selected route before spawning a probe. Temporary grants
    // are still used for a one-off exception or a bridge-only setup.
    let address_start = matches!(decision, Decision::Start(true)) && method.is_none()
        && way == Route::Pending && revision.is_some() && chain == Some(false)
        && if onboarding {
            profile == Some(2) && !wizard.get_bridges() && plain_tor_allowed(app)
        } else {
            global.get_offer_address_start() && !global.get_setup_chain_tor()
                && STATE.with(|state| state.borrow().can_offer_address_start()) && plain_tor_allowed(app)
        };
    let mut params = match decision {
        Decision::Direct { declined } => json!({"action":"direct","consent":true,"decline_automatic":declined}),
        Decision::Start(_) if address_start => address_start_params(),
        Decision::Start(now) => json!({"action":"checking","temporary_sync":now,"temporary_only":now && !onboarding,"consent":now,"sync_over_tor":chain,"nostr_direct":nostr_direct,"route_profile":profile,"confirmed":confirmed}),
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
        global.set_wizard_answers(false);
        let receipt = result.ok().as_ref().and_then(HostStatus::read);
        let accepted = receipt.as_ref().is_some_and(|status| match decision {
            Decision::Direct { declined } => status.direct() && status.asked && status.declined == declined,
            Decision::Start(_) if address_start => status.route == Route::Tor(Mode::Direct)
                && status.asked && status.address_profile() && !status.temporary_sync && status.checked.is_none()
                && status.revision == revision.and_then(|r| r.checked_add(1)),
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
        // A first-run choice is applied only after the host has accepted it
        // for this unlocked wallet. A temporary sync or retry is not consent.
        if matches!(decision, Decision::Direct { .. }) || address_start || (onboarding && confirmed) {
            global.invoke_remember_ip(true);
        }
        if address_start || (onboarding && profile == Some(2)) { super::marketplace::allow_direct(app); }
        if onboarding {
            let wizard = app.global::<crate::ui::Onboarding>();
            wizard.set_pending(false);
            wizard.set_redo(false);
            let _ = app.global::<crate::ui::Settings>().invoke_save();
        }
        match decision {
            Decision::Direct { .. } => {
                super::marketplace::allow_direct(app);
                STATE.with(|state| state.borrow_mut().setup = Some(SetupStage::DirectNotice));
                global.set_open(false);
            }
            Decision::Start(_) if address_start => {
                STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    state.setup = None;
                    state.startup = Some(CheckKind::Payments);
                });
                global.set_open(false);
            }
            Decision::Start(_) => start_setup(app, method),
            Decision::Offline => {
                STATE.with(|state| {
                    let mut state = state.borrow_mut();
                    state.setup = Some(SetupStage::Offline);
                    state.watch.looking = false;
                });
                crate::profile_settings::set_tor_looking(app, false);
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
    route_error(app, "");
}

fn route_error(app: &App, target: &str) {
    let check = app.global::<ConnectionCheck>();
    check.set_error_target(target.into());
    let label = match target {
        "profile" => tr("Tor profile", "Профиль Tor"),
        "sync" => tr("Sync", "Синхронизация"),
        "board_route" => tr("Classifieds", "Доска объявлений"),
        "exchange_route" => "OrkoSwap",
        "glaux" => "GlauxMail",
        "nostr" => "Nostr",
        _ => "",
    };
    let message = tr(
        "The connection preference could not be saved.", "Не удалось сохранить настройку подключения.",
    );
    check.set_error(if label.is_empty() { message.into() } else { format!("{label} · {message}").into() });
}

// Status polls are independent of a write. Only a new operation may dismiss
// its error, so a fresh snapshot cannot mask a failed save.
fn begin_route_change(app: &App) {
    let check = app.global::<ConnectionCheck>();
    check.set_error_target("".into());
    check.set_error("".into());
    check.set_busy(true);
}

/// The ways the owner ticked to be checked (all of them unless they
/// took some away): direct, obfs4, Snowflake, WebTunnel, meek. Own lines are
/// always checked.
fn ticked_ways(app: &App) -> [bool; 5] {
    let check = app.global::<ConnectionCheck>();
    [check.get_try_direct(), check.get_try_obfs4(), check.get_try_snowflake(), check.get_try_webtunnel(), check.get_try_meek()]
}

fn ticked(ways: [bool; 5], mode: Mode) -> bool {
    match mode {
        Mode::Direct => ways[0],
        Mode::Obfs4 => ways[1],
        Mode::Snowflake => ways[2],
        Mode::WebTunnel => ways[3],
        Mode::Meek => ways[4],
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
        state.found = None;
        // a search of the wallet's own leaves what the owner was typing
        if kind != CheckKind::Recover { state.bridge_draft = choice.as_ref().filter(|(mode, _)| matches!(mode, Mode::Own | Mode::WebTunnel)).cloned(); }
        let Some(status) = state.status.as_ref() else { return false };
        if kind == CheckKind::Payments && (!status.address_profile() || status.route != Route::Tor(Mode::Direct)
            || status.checked.is_some() || state.check.is_some()) { return false; }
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
            bridge_choice()
        });
        // Bridges the wallet found itself are no choice of the owner's.
        let found = if choice.is_none() && saved.is_none() { tor_file().and_then(|path| bridge_search::found(&targets.scratch.join("connection-check"), &path)) } else { None };
        let keep_partial = saved.as_ref().filter(|_| status.using_builtin_fallback()
            && matches!(kind, CheckKind::Setup | CheckKind::Foreground)).map(|(mode, _)| *mode);
        // A private bridge file awaiting its first receipt must not trigger a bare Tor dial.
        let pinned = choice.as_ref().or(bridge.as_ref()).map(|(mode, _)| *mode)
            .filter(|mode| choice.is_some() || found.is_none() && matches!(mode, Mode::WebTunnel | Mode::Own));
        let mut search = Search::begin(&targets.scratch.join("connection-check"));
        // the saved bridges have an attempt of their own
        if let Some((_, recipe)) = &saved { search.leave_out(recipe); }
        else if let Some((_, recipe)) = &found { search.leave_out(recipe); }
        else if let Some(recipe) = bridge.as_ref().and_then(|(mode, lines)| tor::file_text(*mode, lines).ok()) { search.leave_out(&recipe); }
        let mut remaining: VecDeque<Attempt> = if let Some(mode) = pinned {
            let mut single = VecDeque::new();
            if choice.is_some() || (ticked(ways, mode) && (mode == Mode::Own || with(|f| f.tor_program))) {
                single.push_back(Attempt::saved(mode));
            }
            single
        } else {
            let mut planned = plan(saved.as_ref().map(|(mode, _)| *mode).or_else(|| bridge.as_ref().map(|(mode, _)| *mode)),
                blocked, with(|f| f.tor_program), &search, ways);
            // `bridge` is what was saved for a wallet without a route in use
            if kind == CheckKind::Recover && status.route != Route::Tor(Mode::Direct) && !(state.watch.from_plain && !blocked) {
                planned.retain(|attempt| attempt.mode != Mode::Direct);
            }
            if let Some((mode, recipe)) = &found {
                for attempt in planned.iter_mut().filter(|attempt| attempt.source == Source::Saved && attempt.mode == *mode) {
                    attempt.source = Source::Pool(Arc::from(recipe.as_str()));
                }
            }
            fly_ui_rules::route::saved_first(planned.into(), |attempt| attempt.mode, Mode::Direct, bridge.as_ref().map(|(mode, _)| *mode)).into()
        };
        // the way in use may only have stumbled: it is asked first
        if kind == CheckKind::Recover {
            let used = saved.as_ref().map(|(mode, _)| *mode);
            let late = used.is_some() && state.watch.answered == used;
            remaining.make_contiguous().sort_by_key(|attempt| (attempt.source == Source::Saved && Some(attempt.mode) == used) == late);
        }
        let own = bridge.map(|(_, lines)| lines).unwrap_or_default();
        state.bridge_program_failed = false;
        state.outcome = remaining.is_empty().then_some(Outcome::SetupError);
        let preferred = if kind == CheckKind::Foreground && saved.is_none() && remaining.len() == 1 {
            remaining.front().and_then(|a| bear_transport::preferred(app, a.mode, &own))
        } else { None };
        let search = (pinned.is_none() && saved.as_ref().is_none_or(|(mode, _)| *mode != Mode::Own)).then_some((search, ways));
        state.check = Some(Check { targets, own, preferred, saved, expected, revision, kind, keep_partial, search, remaining, probing: None, second: None, troubles: Vec::new(), stopped: false });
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
        app.global::<ConnectionCheck>().invoke_cancel_review();
        app.global::<ConnectionCheck>().set_temporary_sync(false);
    }
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = None; }
    cancel_checks();
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.unlocked = false;
        state.watch = Watch::default();
        state.found = None;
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
            for probe in check.probing.iter().chain(&check.second) {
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
    check.invoke_cancel_review();
    check.set_route_revision(Default::default());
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
        // a way chosen a moment ago gets its whole time
        STATE.with(|state| state.borrow_mut().watch.forget());
    } else if STATE.with(|state| state.borrow().status.as_ref().is_some_and(|old| old.revision != status.revision)) {
        // An in-flight receipt also checks the revision. Do not interrupt
        // unrelated bridge requests and NIP-05 lookups on the same route.
        bear_transport::clear_wss(app);
    }
    if status.route != Route::Pending {
        STATE.with(|state| state.borrow_mut().watch.looking = false);
        crate::profile_settings::set_tor_looking(app, false);
    }
    let direct = status.direct();
    crate::set_direct(direct);
    let tor_on = matches!(status.route, Route::Tor(_));
    crate::set_tor_off(!tor_on);
    let check = app.global::<ConnectionCheck>();
    let revision = status.revision.map(|id| id.to_string()).unwrap_or_default();
    if check.get_route_revision().as_str() != revision {
        check.invoke_cancel_review();
        check.set_route_revision(revision.into());
    }
    check.set_uses_tor(tor_on);
    check.set_sync_over_tor(tor_on && status.sync_over_tor);
    check.set_nostr_direct(status.direct_nostr());
    check.set_route_profile(status.route_profile);
    check.set_board_wants_direct(status.board_wants_direct);
    check.set_exchange_wants_direct(status.exchange_wants_direct);
    check.set_board_forced_tor(status.board_forced_tor);
    check.set_exchange_forced_tor(status.exchange_forced_tor);
    check.set_glaux_paused(status.glaux_paused);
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
    let recovery = proof.as_ref().is_some_and(|proof| proof.kind == CheckKind::Recover);
    let left_plain = proof.as_ref().is_some_and(|proof| proof.expected == Route::Tor(Mode::Direct));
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
                if !recovery {
                    state.bridge_draft = None;
                    state.center_draft = None;
                }
                // A route now stands: the card about having none has nothing to say.
                if target != Route::Pending && matches!(state.setup, Some(SetupStage::Offline | SetupStage::Failed)) {
                    state.setup = None;
                }
                if let Some(proof) = proof {
                    state.outcome = (!recovery).then(|| proof.outcome());
                    if proof.kind == CheckKind::Setup {
                        state.setup = Some(SetupStage::Success);
                        state.setup_result = Some((proof.mode, proof.relays.len(), if proof.nostr { proof.relay_total } else { 0 }));
                        state.setup_completed = Some(crate::clock::now());
                    }
                } else {
                    state.outcome = None;
                }
            });
            if target == Route::Direct {
                check.set_open(false);
                super::marketplace::allow_direct(app);
            }
            STATE.with(|state| {
                let from_plain = recovery && (left_plain || state.borrow().watch.from_plain);
                let watch = &mut state.borrow_mut().watch;
                // Tor has yet to work on the new way: should it not, the next search waits as well
                if recovery { watch.ended(crate::clock::now()); watch.lost_since = None; } else { *watch = Watch::default(); }
                watch.from_plain = from_plain;
            });
            if recovery {
                let way = STATE.with(|state| state.borrow().status.as_ref().and_then(|status| match status.route { Route::Tor(mode) => Some(mode_name(mode)), _ => None }));
                if let Some(way) = way {
                    crate::event_log::note(app, "Tor", &fill(tr("Tor stopped answering. The wallet found another way by itself: {}.", "Tor перестал отвечать. Кошелёк сам нашёл другой путь: {}."), &[way]));
                }
            }
            if app.get_page() != 0 { refresh(app); }
        } else if recovery {
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                state.outcome = None;
                state.watch.ended(crate::clock::now());
            });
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
    select_direct(app, true);
}

// A button labelled for one payment is not a request to change every route.
// Keep the wallet-wide choice visible even after the IP notice was read.
pub(super) fn review_wallet_route_from_payment(app: &App) {
    select_direct(app, false);
}

fn select_direct(app: &App, wallet_choice: bool) {
    let check = app.global::<ConnectionCheck>();
    if !available() || check.get_busy() { return; }
    if STATE.with(|state| {
        let state = state.borrow();
        !state.unlocked || state.status.as_ref().is_some_and(HostStatus::direct)
    }) { return; }
    stop(app);
    check.set_open(true);
    STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::ConfirmDirect));
    // An older answer about the IP did not name the board and the exchange.
    if wallet_choice && check.get_known_direct() && !super::marketplace::direct_adds_a_service(app) {
        confirm_direct(app);
        return;
    }
    show(app);
}

fn confirm_direct(app: &App) {
    if let Some(params) = STATE.with(|state| direct_params(&state.borrow())) {
        app.global::<ConnectionCheck>().invoke_remember_ip(true);
        set_route(app, Route::Direct, params, None);
    }
}

fn direct_params(state: &State) -> Option<Value> {
    if state.outcome != Some(Outcome::ConfirmDirect) { return None; }
    let status = state.status.as_ref().filter(|status| !status.direct())?;
    Some(json!({"action":"direct","consent":true,"expected_way":status.route.word(),"expected_revision":status.revision}))
}

fn set_route_profile(app: &App, id: i32, accepted: bool) {
    let confirmed = id == 1 || accepted;
    if !confirmed { return; }
    let check = app.global::<ConnectionCheck>();
    if !(0..=2).contains(&id) || !check.get_uses_tor() || check.get_busy() { return; }
    let Some(revision) = STATE.with(|state| state.borrow().status.as_ref().and_then(|s| s.revision)) else { return };
    let Some(host) = client() else { return };
    begin_route_change(app);
    let params = json!({"action":"route_profile", "route_profile":id, "confirmed":confirmed, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        app.global::<ConnectionCheck>().set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read).filter(|s| matches!(s.route, Route::Tor(_)) && s.route_profile == id) {
            Some(status) => {
                update(app, status);
                if id == 2 { super::marketplace::allow_direct(app); }
            }
            None => route_error(app, "profile"),
        }
        show(app);
    });
}

fn resume_glaux(app: &App, confirmed: bool) {
    if !confirmed { return; }
    let check = app.global::<ConnectionCheck>();
    let mail = app.global::<crate::ui::Glaux>();
    if !matches!(app.get_page(), 1 | 4) || app.get_sheet() != 18 || !mail.get_known() || mail.get_busy()
        || check.get_busy() || !check.get_can_resume_glaux() {
        return;
    }
    let Some((revision, route, profile)) = STATE.with(|state| {
        let state = state.borrow();
        let status = state.status.as_ref()?;
        (status.glaux_paused && status.route != Route::Pending)
            .then_some((status.revision?, status.route, status.route_profile))
    }) else { return };
    let Some(host) = client() else { return };
    begin_route_change(app);
    let params = json!({"action":"glaux_resume", "confirmed":confirmed, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        app.global::<ConnectionCheck>().set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read)
            .filter(|s| s.route == route && s.route_profile == profile && s.revision == revision.checked_add(1) && !s.glaux_paused) {
            Some(status) => update(app, status),
            None => route_error(app, "glaux"),
        }
        show(app);
        super::refresh(app);
    });
}

fn set_module_route(app: &App, id: i32, direct: bool, accepted: bool) {
    if direct && !accepted { return; }
    select_service(app, id, if direct { "direct" } else { "tor" });
}

// Only an explicit choice in the connection centre can grant or withdraw access.
// The host persists the service and route together under the same revision.
fn select_service(app: &App, id: i32, choice: &'static str) {
    use crate::ui::Marketplace;
    let check = app.global::<ConnectionCheck>();
    let modules = app.global::<Marketplace>();
    if app.get_page() != 1 || check.get_busy() || check.get_pending() { return; }
    let field = match id {
        2 if modules.get_exchange_available() && !modules.get_exchange_busy() => "exchange_route",
        5 if modules.get_board_available() && !modules.get_board_busy() => "board_route",
        _ => return,
    };
    let Some((revision, route)) = STATE.with(|s| {
        let state = s.borrow();
        let status = state.status.as_ref()?;
        Some((status.revision?, status.route))
    }) else { return };
    if route == Route::Pending || (choice == "tor" && route == Route::Direct) { return; }
    let Some(host) = client() else { return };
    begin_route_change(app);
    let params = json!({"action":"services", (field):choice, "confirmed":true, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        app.global::<ConnectionCheck>().set_busy(false);
        if app.get_page() != 1 { return; }
        let status = result.ok().filter(|v| v.get(field).and_then(Value::as_str) == Some(choice))
            .as_ref().and_then(HostStatus::read)
            .filter(|s| s.route == route && s.revision == revision.checked_add(1));
        let Some(status) = status else { route_error(app, field); show(app); return };
        update(app, status);
        super::refresh(app);
        show(app);
    });
}

fn set_nostr_direct(app: &App, on: bool, accepted: bool) {
    let confirmed = !on || accepted;
    if !confirmed { return; }
    let check = app.global::<ConnectionCheck>();
    if !check.get_uses_tor() || check.get_busy() { return; }
    let Some(revision) = STATE.with(|state| state.borrow().status.as_ref().and_then(|s| s.revision)) else { return };
    let Some(host) = client() else { return };
    begin_route_change(app);
    let params = json!({"action":"nostr_route", "nostr_direct":on, "confirmed":confirmed, "expected_revision":revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        app.global::<ConnectionCheck>().set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read).filter(|s| matches!(s.route, Route::Tor(_)) && s.nostr_direct == on) {
            Some(status) => update(app, status),
            None => route_error(app, "nostr"),
        }
        show(app);
    });
}

fn set_sync_over_tor(app: &App, on: bool, accepted: bool) {
    let confirmed = on || accepted;
    let check = app.global::<ConnectionCheck>();
    let revision = STATE.with(|state| state.borrow().status.as_ref().and_then(|status| status.revision));
    let saved = || STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| status.sync_over_tor));
    let Some(host) = client().filter(|_| confirmed && revision.is_some() && !check.get_busy()) else {
        // the switch goes back to what the wallet uses
        check.set_sync_over_tor(saved());
        return;
    };
    begin_route_change(app);
    let params = json!({"action": "sync_over_tor", "enabled": on, "confirmed": confirmed, "expected_revision": revision});
    spawn(app, move || host.call("host.connection", params, super::SLOW), move |app, result| {
        let check = app.global::<ConnectionCheck>();
        check.set_busy(false);
        match result.ok().as_ref().and_then(HostStatus::read) {
            Some(status) => update(app, status),
            None => {
                check.set_sync_over_tor(STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| status.sync_over_tor)));
                route_error(app, "sync");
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

enum Step { Idle, Refresh, Failed, Success(Success) }

impl Success {
    fn outcome(&self) -> Outcome {
        if self.nostr && self.relays.is_empty() {
            Outcome::NodeOnly(self.mode)
        } else {
            Outcome::Verified(self.mode, self.relays.len(), if self.nostr { self.relay_total } else { 0 })
        }
    }

    fn apply_immediately(&self) -> bool {
        self.expected != Route::Direct || matches!(self.kind, CheckKind::Return | CheckKind::Setup)
    }

    fn matches_status(&self, status: &HostStatus, testnet: bool) -> bool {
        self.expected == status.route && self.revision == status.revision
            && (self.network == "test") == status.network.unwrap_or(testnet)
    }
}

#[cfg(test)]
fn advance(state: &mut State) -> Step { advance_at(state, crate::clock::now()) }

fn advance_at(state: &mut State, now: Instant) -> Step {
    if let Some(check) = &state.check {
        // without a network the last way would not fare better than the others
        let last = check.remaining.is_empty() && check.second.is_none()
            && !(check.troubles.len() >= 2 && check.verdict() == Outcome::NoInternet);
        if let Some(mut climb) = check.probing.as_ref().and_then(|probe| probe.climb.lock().ok()) {
            // a wrong clock does not get right by waiting
            climb.last = last && climb.trouble != Trouble::Clock;
        }
    }
    let Some(check) = &mut state.check else { return Step::Idle };
    if check.hear_second(now) {
        state.bridge_program_failed = true;
        check.drop_bridges();
    }
    check.restock();
    if check.wants_second(now) {
        (check.second, _) = launch(check);
    }
    let Some(probe) = &mut check.probing else { return Step::Idle };
    let answer = probe.answer();
    let (mut no_program, mut not_begun) = (false, false);
    let result = match answer {
        Ok(result) if !probe.cancelled.load(Ordering::Acquire) && !check.stopped => match result {
            Ok(evidence) => evidence,
            Err(ProbeStart) => {
                state.outcome = Some(Outcome::SetupError);
                Evidence::default()
            }
            Err(ProbeError::Download) => {
                state.outcome = Some(Outcome::DownloadFailed);
                not_begun = true;
                Evidence::default()
            }
            // what came is tried by the ways after this one
            Err(ProbeError::OtherKinds) => {
                not_begun = true;
                Evidence::default()
            }
            Err(BridgeProgramFailed) => {
                state.bridge_program_failed = true;
                no_program = true;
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
    let trouble = probe.climbing().trouble;
    if no_program { check.drop_bridges(); }
    // a way that never came to starting its Tor says nothing about the network
    if !result.node && !not_begun { check.troubles.push(trouble); }
    // a search of the wallet's own does not go through every way without a network
    if check.kind == CheckKind::Recover && check.troubles.len() >= 2 && check.verdict() == Outcome::NoInternet {
        check.remaining.clear();
        check.second = None;
    }
    let Some(probe) = &check.probing else { return Step::Idle };
    if !not_begun && !no_program { check.note(probe, result.node); }
    if not_begun && probe.attempt.source == Source::Ask { check.replan(&Arc::from("")); }
    let Some(probe) = &check.probing else { return Step::Idle };
    if let Some(active) = check.keep_partial {
        if result.node && result.mask == 0 && !probe.priority_only {
            check.probing = None;
            start_next(state);
            if state.check.is_none() {
                state.outcome = Some(Outcome::NodeOnly(active));
                state.setup = None;
            }
            return Step::Refresh;
        }
    }
    // Only the queued full attempt can authorize saving the pool. Selecting
    // "use this bridge only" is an ordinary one-entry attempt, not a star.
    if result.node && !probe.priority_only {
        let mode = probe.attempt.mode;
        let fetched = probe.fetched.lock().ok().and_then(|slot| slot.clone());
        let bridges = fetched.unwrap_or_else(|| probe.bridges.clone()).to_string();
        state.last_bridge_check = Some((mode, bridges.clone(), crate::clock::since(probe.began)));
        let success = Success { mode, bridges, expected: check.expected, revision: check.revision,
            network: check.targets.network, nostr: check.targets.nostr, kind: check.kind,
            relays: answering_relays(&check.targets.relays, result.mask), relay_total: check.targets.relays.len() };
        state.check = None;
        return Step::Success(success);
    }
    let setup = check.kind == CheckKind::Setup;
    let quiet = check.kind == CheckKind::Recover;
    let own = matches!(check.kind, CheckKind::Recover | CheckKind::Payments);
    check.probing = None;
    start_next(state);
    if own && state.check.is_none() {
        if let Some(verdict) = state.outcome { state.watch.nothing_found(verdict); }
    }
    // nobody asked for this search, so nobody is told that it found nothing
    if quiet && state.check.is_none() {
        state.outcome = None;
        state.watch.ended(now);
    }
    if setup && state.check.is_none() { Step::Failed } else { Step::Refresh }
}

/// WebTunnel lines that the wallet asked for itself, all of them. Others were
/// brought by the owner.
fn fetched_webtunnel(bridges: &str, fetched: Option<&str>) -> bool {
    if tor::found_by_the_wallet(bridges) { return true; }
    let own = tor::read_text(bridges).1;
    let known: Vec<&str> = fetched.unwrap_or_default().lines().map(str::trim).collect();
    !own.trim().is_empty() && own.lines().all(|line| known.contains(&line.trim()))
}

/// Tor in use has been silent for minutes: the other ways the owner allowed are
/// tried behind the scenes, and one that answers takes its place. Only ways of
/// Tor, never a direct connection; bridges the owner brought stay; and after
/// bridges the bare Tor is not tried, for the provider would see it.
///
/// The search goes on whatever the owner does. What it finds restarts the
/// services: a payment on its way through Tor would end with an unknown
/// outcome, and a question about one that came would be gone. So it is put in
/// place only when no payment is under way.
fn watch_route(app: &App, now: Instant) {
    // Whoever opens the network center over a dead Tor wants it back. Only its
    // other pages, where bridges and relays are set up by hand, hold the search.
    let check = app.global::<ConnectionCheck>();
    let watched = check.get_center_open() && !app.global::<crate::ui::Center>().get_by_hand();
    let away = (!check.get_center_open() || watched) && !check.get_tor_menu();
    let paying = matches!(app.get_page(), 1 | 4) && payment_sheet(app.get_sheet());
    STATE.with(|state| state.borrow_mut().watch.wanted(watched || paying, now));
    // A wallet that has no route yet: its first search is made again, through
    // Tor only, with what the owner has allowed
    if STATE.with(|state| {
        let state = state.borrow();
        state.unlocked && state.setup == Some(SetupStage::Failed) && state.watch.again(now)
            && state.status.as_ref().is_some_and(|status| status.route == Route::Pending && !status.temporary_sync)
    }) {
        if app.global::<Settings>().get_tor_search() && check.get_try_any() && !check.get_busy() && !check.get_open() && away
            && calm(app.get_page(), app.get_sheet())
        {
            STATE.with(|state| state.borrow_mut().watch.wait(now, SOON));
            submit_decision(app, Decision::Start(false));
        }
        return;
    }
    let lamps = app.global::<crate::ui::Lamps>();
    // one answer that did not come says nothing about Tor
    let known = lamps.get_tor_known();
    let slow = STATE.with(|state| state.borrow().status.as_ref().is_some_and(|status| matches!(status.route, Route::Tor(mode) if goes_slowly(mode))));
    let lost = patience(lamps.get_tor_lost(), lamps.get_tor_tone() == 3, paying, watched, slow);
    let basis = (ticked_ways(app), check.get_blocked());
    let allowed = app.global::<Settings>().get_tor_search() && check.get_try_any();
    use_found(app, now, known && lost.is_none(), known && away && !check.get_open(), allowed.then_some(basis));
    // The windows where the owner sets up the connection hold the search.
    // Looking at how it goes does not end it
    let looking = STATE.with(|state| state.borrow().check.as_ref().is_some_and(|check| check.kind == CheckKind::Recover));
    let free = app.global::<Settings>().get_tor_search() && (looking || !check.get_open()) && away
        && app.get_page() != 0 && check.get_try_any();
    let (due, off) = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let due = known && state.watch.due(lost, now);
        // Tor came back, the owner took over, or changed what is allowed
        let off = state.check.as_ref().is_some_and(|check| check.kind == CheckKind::Recover)
            && ((known && lost.is_none()) || !free || state.watch.basis != Some(basis));
        if !due || !free || check.get_busy() || off { return (false, off); }
        let may = state.unlocked && state.check.is_none() && state.found.is_none() && state.setup.is_none() && state.startup.is_none();
        let route = state.status.as_ref().and_then(|status| match status.route {
            Route::Tor(Mode::WebTunnel) => Some((Mode::WebTunnel, status.bridges.clone())),
            Route::Tor(mode) if mode != Mode::Own => Some((mode, status.bridges.clone())),
            _ => None,
        });
        let allowed = route.is_some_and(|(mode, bridges)| mode != Mode::WebTunnel || {
            let kept = preference_path().map(|path| bridge_search::own_webtunnel(&crate::settings_directory(&path).join("connection-check")));
            fetched_webtunnel(&bridges, kept.as_deref())
        });
        // bridges of the owner's own stay: not asked about at every look
        if may && !allowed { state.watch.wait(now, RECOVERY_PAUSE); }
        (may && allowed, false)
    });
    if off {
        cancel_checks();
        STATE.with(|state| {
            let watch = &mut state.borrow_mut().watch;
            watch.basis = None;
            // the owner is busy with something: not again the moment a window closes
            watch.wait(now, INTERRUPTED_PAUSE);
        });
        show(app);
    }
    if due {
        STATE.with(|state| state.borrow_mut().watch.basis = Some(basis));
        run(app, check.get_blocked(), CheckKind::Recover, None);
        // nothing could be started: not tried again at every look
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if state.check.is_none() { state.outcome = None; state.watch.ended(now); }
        });
    }
}

/// Puts the way that was found in its place as soon as it may be, or lets it go.
/// `basis`: what the owner allows now; it must be what the search began with.
fn use_found(app: &App, now: Instant, back: bool, away: bool, basis: Option<([bool; 5], bool)>) {
    let free = away && calm(app.get_page(), app.get_sheet()) && !app.get_sheet_busy()
        && !app.global::<ConnectionCheck>().get_busy() && !with(|f| f.tor_under_way || f.tor_wait.is_some());
    let found = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let (way, at) = state.found.as_ref()?;
        let same = basis.is_some() && state.watch.basis == basis && state.status.as_ref().is_some_and(|status| way.matches_status(status, app.get_testnet()));
        match found_step(now.saturating_duration_since(*at), back, same, free) {
            Found::Wait => None,
            Found::Use => state.found.take().map(|(way, _)| way),
            Found::Drop => {
                state.found = None;
                state.watch.ended(now);
                // Tor is still away and the owner waits: not the long pause
                if !back { state.watch.hurry(now); }
                None
            }
        }
    });
    if let Some(way) = found { activate(app, way); }
}

pub(super) fn tick(app: &App) {
    let now = crate::clock::now();
    watch_route(app, now);
    tick_at(app, now);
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
            end_setup_without_check(app);
            return;
        }
        if !matches!(success.kind, CheckKind::Payments | CheckKind::Recover) && !matches!(success.mode, Mode::WebTunnel | Mode::Own) {
            refresh_webtunnel(app, success.mode, &success.bridges);
        }
    }
    match step {
        Step::Idle => {}
        Step::Refresh => show(app),
        Step::Failed => fail_setup(app, false),
        // An unchecked payment route still needs its first actual receipt.
        Step::Success(success) if matches!(success.kind, CheckKind::Foreground | CheckKind::Recover) && STATE.with(|state| state.borrow().status.as_ref()
            .is_some_and(|status| (status.checked.is_some() || success.kind == CheckKind::Recover) && success.matches_status(status, app.get_testnet())
                && status.route == Route::Tor(success.mode) && status.bridges.as_ref() == success.bridges.as_str()
                // the same way with other relays is no better way: applying it would restart Nostr
                && (success.kind == CheckKind::Recover || !success.nostr || status.verified_relays.as_ref() == Some(&success.relays)))) =>
        {
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                if success.kind == CheckKind::Recover {
                    // the way in use answers to a new client: nothing better was found
                    state.outcome = None;
                    // Tor does open here, whatever was said before
                    state.watch.found_nothing = None;
                    state.watch.answered = Some(success.mode);
                    state.watch.ended(now);
                } else {
                    state.outcome = Some(success.outcome());
                    // the owner asked for this way
                    state.watch.from_plain = false;
                }
            });
            show(app);
        }
        Step::Success(success) if success.kind == CheckKind::Recover && success.apply_immediately() => {
            // The next look puts it in place, or keeps it until a payment under way has ended
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                state.outcome = None;
                state.found = Some((success, now));
            });
            show(app);
        }
        Step::Success(success) if success.apply_immediately() => activate(app, success),
        Step::Success(success) => {
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                if state.status.as_ref().is_some_and(|status| status.direct() && success.matches_status(status, app.get_testnet()))
                {
                    state.outcome = Some(success.outcome());
                    state.suggestion = Some(success);
                }
            });
            show(app);
        }
    }
    end_setup_without_check(app);
}

/// Audit 24 A1: a first setup that lost its check does not go on saying
/// «Checking the connection…»: it ends as if the owner had stopped it, and
/// can be started again. While a decision is on its way to the wallet its
/// answer ends the setup.
fn end_setup_without_check(app: &App) {
    if STATE.with(|state| state.borrow().setup_lost_its_check()) && !app.global::<ConnectionCheck>().get_busy() {
        fail_setup(app, true);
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
        let setup = state.setup.unwrap_or(SetupStage::Hidden);
        if global.get_setup_stage() != setup {
            global.set_setup_help(false);
            global.set_setup_stage(setup);
        }
        global.set_setup_interrupted(state.setup_interrupted);
        global.set_searching(state.check.as_ref().is_some_and(|check| matches!(check.kind, CheckKind::Recover | CheckKind::Payments)));
        // while it looks again, nothing is said of the time before; and the
        // first search has a card of its own
        global.set_tor_word(if state.check.is_some() || state.setup.is_some() { 0 } else { state.watch.word() });
        global.set_can_resume_direct_sync(state.can_resume_direct_sync());
        global.set_offer_address_start(state.can_offer_address_start() && plain_tor_allowed(app));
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
            let elapsed = crate::clock::since(probe.began).min(max);
            global.set_stage(ConnectionStage::Running);
            let climb = probe.climbing();
            // Tor tells how far it is; the time only fills the gaps
            let climbed = if probe.confirming.load(Ordering::Acquire) { 0.9 }
                else if probe.node_ready.load(Ordering::Acquire) { 0.85 }
                else if climb.reached() { f32::from(climb.percent) * 0.008 } else { 0.0 };
            global.set_progress(elapsed.div_duration_f32(max).max(climbed));
            let attempt = if probe.fetching() {
                tr("WebTunnel: asking the Tor Project for bridges…", "WebTunnel: запрашиваю мосты у Tor Project…").into()
            } else if probe.confirming.load(Ordering::Acquire) {
                let mut line = fill(tr("Checking {} again for stability", "Повторно проверяем устойчивость: {}"), &[mode_name(probe.attempt.mode)]);
                if let Some(check) = state.check.as_ref().filter(|c| c.targets.nostr) {
                    line.push_str(&format!(" · Nostr {}/{}", probe.first_answers.load(Ordering::Acquire), check.targets.relays.len()));
                }
                line
            } else if probe.node_ready.load(Ordering::Acquire) && state.check.as_ref().is_some_and(|check| check.targets.nostr) {
                tr("Nostr relays", "Релеи Nostr").into()
            } else {
                let ways = state.check.as_ref().and_then(|check| check.second.as_ref())
                    .map_or_else(|| mode_name(probe.attempt.mode).to_owned(), |second| format!("{} + {}", mode_name(probe.attempt.mode), mode_name(second.attempt.mode)));
                let mut line = fill(tr("Trying: {}", "Пробуем: {}"), &[&ways]);
                if climb.reached() { line.push_str(&format!(" · Tor {} %", climb.percent)); }
                line
            };
            let attempt = if probe.priority_only {
                format!("★ {} · {attempt}", tr("Priority bridge", "Приоритетный мост"))
            } else { attempt };
            global.set_attempt(attempt.into());
            global.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &[&elapsed.as_secs().to_string(), &max.as_secs().to_string()]).into());
            global.set_skipping(probe.cancelled.load(Ordering::Acquire));
            // two ways at once take turns in the picture
            let second = state.check.as_ref().and_then(|check| check.second.as_ref())
                .filter(|_| elapsed.as_secs().checked_div(10).unwrap_or_default() % 2 == 1);
            let mode = second.map_or(probe.attempt.mode, |other| other.attempt.mode);
            let nostr = state.check.as_ref().filter(|check| check.targets.nostr);
            global.set_scene(if second.map_or_else(|| probe.fetching(), Probe::fetching) { 6 }
                else if probe.confirming.load(Ordering::Acquire) { 8 }
                else if probe.node_ready.load(Ordering::Acquire) && nostr.is_some() { 7 }
                else { match mode { Mode::Direct => 1, Mode::WebTunnel => 2, Mode::Obfs4 | Mode::Own => 3, Mode::Snowflake => 4, Mode::Meek => 5 } });
            global.set_relays_asked(nostr.map_or(0, |check| i32::try_from(check.targets.relays.len()).unwrap_or_default()));
            global.set_relays_answered(i32::try_from(probe.first_answers.load(Ordering::Acquire)).unwrap_or_default());
        } else {
            let (stage, result) = match state.outcome {
                Some(Outcome::ConfirmDirect) => (ConnectionStage::ConfirmDirect, String::new()),
                Some(Outcome::Applying) => (ConnectionStage::Applying, String::new()),
                Some(Outcome::Verified(mode, answered, total)) => {
                    let mut line = fill(tr("Tor via {} · node checked", "Tor через {} · узел ответил"), &[mode_name(mode)]);
                    if total > 0 { line.push_str(&format!(" · Nostr {answered}/{total}")); }
                    (ConnectionStage::Result, line)
                }
                Some(Outcome::NodeOnly(mode)) => (ConnectionStage::Partial, fill(
                    tr("Tor via {} · Grin confirmed twice; no Nostr relay confirmed twice",
                       "Tor через {} · Grin ответил дважды. Ни один релей Nostr не ответил в обеих проверках."),
                    &[mode_name(mode)])),
                Some(Outcome::NoInternet) => (ConnectionStage::Failed, tr(
                    "No way could open a single connection. Check whether the internet works on this device. If it does, the network blocks Tor: get a fresh bridge.",
                    "Ни один способ не смог открыть ни одного соединения. Проверьте, работает ли интернет на этом устройстве. Если работает, сеть блокирует Tor: возьмите свежий мост.",
                ).into()),
                Some(Outcome::WrongClock) => (ConnectionStage::Failed, tr(
                    "The clock of this device looks wrong, and Tor does not work with a wrong clock. Set the date, time and time zone, then try again.",
                    "Похоже, на устройстве сбиты часы, а с неверным временем Tor не работает. Исправьте дату, время и часовой пояс и повторите.",
                ).into()),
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
            global.set_scene(0);
        }
        if setup == SetupStage::Running && state.check.is_none() {
            if let Some(started) = state.setup_started {
                let seconds = crate::clock::since(started).as_secs();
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
    show_everything(app);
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
    check.on_keep_looking(move || {
        let Some(app) = weak.upgrade() else { return };
        STATE.with(|state| {
            let watch = &mut state.borrow_mut().watch;
            watch.asked = true;
            // at once, not after the pause: the owner is waiting for it
            watch.not_before = None;
        });
        // with the search by itself switched off this press is what starts one
        if !app.global::<Settings>().get_tor_search() { begin(&app); }
        show(&app);
    });
    let weak = app.as_weak();
    check.on_details(move || {
        if let Some(app) = weak.upgrade() { app.global::<ConnectionCheck>().set_open(true); }
    });
    let weak = app.as_weak();
    check.on_begin(move || { if let Some(app) = weak.upgrade() { begin(&app); } });
    let weak = app.as_weak();
    check.on_resume_direct_sync(move || {
        let Some(app) = weak.upgrade() else { return };
        if !app.global::<ConnectionCheck>().get_busy()
            && STATE.with(|state| state.borrow().can_resume_direct_sync())
        {
            submit_decision(&app, Decision::Start(true));
        }
    });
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
    check.on_resume_glaux(move |confirmed| { if let Some(app) = weak.upgrade() { resume_glaux(&app, confirmed); } });
    let weak = app.as_weak();
    check.on_disable_service(move |id| { if let Some(app) = weak.upgrade() { select_service(&app, id, "off"); } });
    let weak = app.as_weak();
    check.on_set_module_route(move |id, direct, accepted| { if let Some(app) = weak.upgrade() { set_module_route(&app, id, direct, accepted); } });
    let weak = app.as_weak();
    check.on_set_route_profile(move |id, accepted| { if let Some(app) = weak.upgrade() { set_route_profile(&app, id, accepted); } });
    let weak = app.as_weak();
    check.on_set_nostr_direct(move |on, accepted| { if let Some(app) = weak.upgrade() { set_nostr_direct(&app, on, accepted); } });
    let weak = app.as_weak();
    check.on_set_sync_over_tor(move |on, accepted| { if let Some(app) = weak.upgrade() { set_sync_over_tor(&app, on, accepted); } });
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
    check.on_open_bridges(move || {
        if let Some(app) = weak.upgrade() {
            let check = app.global::<ConnectionCheck>();
            if check.get_busy() { return; }
            check.set_by_hand(true);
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
mod tests;

#[cfg(test)]
#[path = "connection_stability_tests.rs"]
mod stability_tests;
