//! Connection choices and isolated probes. Only a host receipt can activate
//! a wallet route. Probe processes get the same bridge file and no wallet data.
use super::{civil_date, client, refresh, spawn, tor_file, with};
use crate::tor::{self, Mode};
use crate::ui::{App, ConnectionCheck, ConnectionStage, Settings};
use crate::{fill, tr};
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, RwLock};
use std::time::{Duration, Instant};

const MAX_PEERS: usize = 32;
const MAX_PEER_BYTES: usize = 512;
const MAX_PEER_INPUT: usize = MAX_PEERS * (MAX_PEER_BYTES + 2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Attempt {
    mode: Mode,
    seconds: u64,
}

fn plan(saved: Option<Mode>, blocked: bool, bridges_available: bool) -> VecDeque<Attempt> {
    let attempt = |mode, seconds| Attempt { mode, seconds };
    if saved == Some(Mode::Own) {
        return [attempt(Mode::Own, 90)].into();
    }
    let mut ways = VecDeque::new();
    if let Some(mode) = saved.filter(|m| *m != Mode::Direct || !blocked) {
        if mode == Mode::Direct || bridges_available {
            ways.push_back(attempt(mode, 90));
        }
    }
    for way in [
        attempt(Mode::Direct, 60), attempt(Mode::Obfs4, 90), attempt(Mode::Snowflake, 180),
    ] {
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
    relays: String,
    peers: String,
    previous_direct: bool,
    legacy_bridges_unreadable: bool,
}

impl HostStatus {
    pub(super) fn read(value: &Value) -> Option<Self> {
        let route = Route::read(value.get("way")?.as_str()?)?;
        let bridges = value.get("bridges").and_then(Value::as_str).unwrap_or_default();
        let needs_bridges = matches!(route, Route::Tor(Mode::Obfs4 | Mode::Snowflake | Mode::Own));
        if bridges.len() > tor::MAX_FILE || bridges.contains('\0')
            || needs_bridges != !bridges.trim().is_empty()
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
        let mut relays = String::new();
        if nostr {
            for key in ["relay", "chat_relay"] {
                let list = relay(key)?;
                for url in list.split([',', '\n']).map(str::trim)
                    .filter(|url| !url.is_empty()).chain(list.trim().is_empty().then_some(crate::DEFAULT_RELAY))
                {
                    if !relays.lines().any(|seen| seen == url) {
                        relays.push_str(url);
                        relays.push('\n');
                    }
                }
            }
        }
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
        })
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
    relay: bool,
}

impl Evidence {
    fn passed(self, nostr: bool) -> bool { self.node && (!nostr || self.relay) }
}

struct ProbeChild {
    child: Child,
    receipt: PathBuf,
    expected: &'static str,
    done: Option<bool>,
}

impl ProbeChild {
    fn start(program: &Path, args: &[&std::ffi::OsStr], input: Stdio, receipt: PathBuf, expected: &'static str) -> io::Result<Self> {
        let mut command = Command::new(program);
        command.args(args).stdin(input).stdout(std::fs::File::create(&receipt)?).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = command.spawn()?;
        Ok(Self { child, receipt, expected, done: None })
    }

    fn poll(&mut self) -> Option<bool> {
        if self.done.is_none() {
            self.done = match self.child.try_wait() {
                Ok(None) => None,
                Ok(Some(status)) => Some(status.success() && self.valid_receipt()),
                Err(_) => Some(false),
            };
        }
        self.done
    }

    fn valid_receipt(&self) -> bool {
        let mut receipt = String::new();
        std::fs::File::open(&self.receipt).and_then(|file| file.take(32).read_to_string(&mut receipt)).is_ok()
            && receipt.trim_end_matches('\n').trim_end_matches('\r') == self.expected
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
    bridges: Arc<str>,
    began: Instant,
    cancelled: Arc<AtomicBool>,
    reply: mpsc::Receiver<Evidence>,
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
    relays: String,
    peers: String,
    nostr: bool,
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
        })
    }

    fn probe(&self, state: &Path, bridge: &Path, deadline: Instant, seconds: u64, cancelled: &AtomicBool) -> Evidence {
        use std::ffi::OsStr;
        let seconds = seconds.to_string();
        let chain_dir = state.join("grin");
        let relay_dir = state.join("nostr");
        if std::fs::create_dir(&chain_dir).is_err() || std::fs::create_dir(&relay_dir).is_err() {
            return Evidence::default();
        }
        let mut node = (|| {
            let list = state.join("peers");
            std::fs::write(&list, &self.peers).ok()?;
            let input = Stdio::from(std::fs::File::open(list).ok()?);
            ProbeChild::start(&self.chain, &[
                OsStr::new("probe-node"), OsStr::new(self.network), chain_dir.as_os_str(), bridge.as_os_str(), OsStr::new(&seconds),
            ], input, state.join("node.receipt"), "node-ready").ok()
        })();
        let mut relay = self.transport.as_ref().filter(|_| self.nostr && !self.relays.is_empty()).and_then(|program| {
            let list = state.join("relays");
            std::fs::write(&list, &self.relays).ok()?;
            let input = Stdio::from(std::fs::File::open(list).ok()?);
            ProbeChild::start(program, &[OsStr::new("probe-relay"), relay_dir.as_os_str(), bridge.as_os_str(), OsStr::new(&seconds)],
                input, state.join("relay.receipt"), "relay-ready").ok()
        });
        loop {
            if cancelled.load(Ordering::Acquire) { return Evidence::default(); }
            let node_ok = node.as_mut().map_or(Some(false), ProbeChild::poll);
            let relay_ok = relay.as_mut().map_or(Some(false), ProbeChild::poll);
            if (node_ok.is_some() && relay_ok.is_some()) || Instant::now() >= deadline {
                return Evidence { node: node_ok.unwrap_or(false), relay: relay_ok.unwrap_or(false) };
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CheckKind { Foreground, Startup, Background, Return }

struct Check {
    targets: Targets,
    own: String,
    saved: Option<(Mode, Arc<str>)>,
    expected: Route,
    revision: Option<u64>,
    kind: CheckKind,
    remaining: VecDeque<Attempt>,
    probing: Option<Probe>,
    node_replied: bool,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome { Waiting, Applying, Verified(Mode, bool), NoReply, NodeOnly, SetupError, ConfirmDirect }

#[derive(Default)]
struct State {
    check: Option<Check>,
    outcome: Option<Outcome>,
    status: Option<HostStatus>,
    suggestion: Option<Success>,
    no_ask: bool,
    startup: Option<CheckKind>,
    bridge_import_warning: bool,
    mirror: Option<(Route, Option<u64>, Option<u64>)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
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

pub(super) fn bridge_editor_choice() -> (Mode, String) {
    if let Some((mode, recipe)) = selected_tor() {
        let own = if mode == Mode::Own { tor::bridge_lines(&recipe).collect::<Vec<_>>().join("\n") } else { String::new() };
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

fn recipe(saved: Option<&(Mode, Arc<str>)>, mode: Mode, own: &str) -> Result<Arc<str>, tor::OwnError> {
    if let Some((_, recipe)) = saved.filter(|(saved_mode, _)| *saved_mode == mode) {
        Ok(recipe.clone())
    } else {
        tor::file_text(mode, own).map(Arc::from)
    }
}

fn start_probe(targets: Targets, attempt: Attempt, bridges: Arc<str>) -> io::Result<Probe> {
    let state = tempfile::Builder::new().prefix("grinsight-connect-").tempdir_in(&targets.scratch)?;
    let bridge = state.path().join(tor::FILE);
    std::fs::write(&bridge, bridges.as_bytes())?;
    let (send, reply) = mpsc::sync_channel(1);
    let began = Instant::now();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = cancelled.clone();
    std::thread::Builder::new().name("connection-check".into()).spawn(move || {
        let deadline = began.checked_add(Duration::from_secs(attempt.seconds)).unwrap_or(began);
        let result = targets.probe(state.path(), &bridge, deadline, attempt.seconds, &worker);
        let _ = send.send(result);
    })?;
    Ok(Probe { attempt, bridges, began, cancelled, reply })
}

fn start_next(state: &mut State) {
    let Some(check) = &mut state.check else { return };
    while let Some(attempt) = check.remaining.pop_front() {
        let tried = recipe(check.saved.as_ref(), attempt.mode, &check.own)
            .map_err(|_| io::Error::other("invalid Tor bridge settings"))
            .and_then(|bridges| start_probe(check.targets.clone(), attempt, bridges));
        match tried {
            Ok(probe) => {
                check.probing = Some(probe);
                state.outcome = None;
                return;
            }
            Err(_) => state.outcome = Some(Outcome::SetupError),
        }
    }
    if check.node_replied {
        state.outcome = Some(Outcome::NodeOnly);
    }
    state.check = None;
    state.outcome.get_or_insert(Outcome::NoReply);
}

pub(super) fn begin(app: &App) {
    if !available() { return; }
    let global = app.global::<ConnectionCheck>();
    if global.get_busy() { return; }
    stop(app);
    global.set_open(true);
    global.set_error("".into());
    let ask = STATE.with(|state| {
        state.borrow().status.as_ref().map(|status| (status.route == Route::Pending, status.previous_direct))
    });
    match (ask, preference_path().as_deref().map(blocked)) {
        (Some((_, true)), _) | (Some((true, false)), Some(Ok(None))) => {
            STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::Waiting));
        }
        (_, Some(Ok(value))) => run(app, value.unwrap_or(false), CheckKind::Foreground, None),
        _ => {
            STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::Waiting));
            show_error(app);
        }
    }
    show(app);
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

fn run(app: &App, blocked: bool, kind: CheckKind, choice: Option<(Mode, String)>) {
    let result = STATE.with(|state| {
        let mut state = state.borrow_mut();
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
        let bridge = choice.clone().or_else(bridge_choice);
        let remaining = if let Some((mode, _)) = choice {
            let seconds = match mode { Mode::Direct => 60, Mode::Snowflake => 180, _ => 90 };
            [Attempt { mode, seconds }].into()
        } else {
            plan(saved.as_ref().map(|(mode, _)| *mode).or_else(|| bridge.as_ref().map(|(mode, _)| *mode)),
                blocked, with(|f| f.tor_program))
        };
        let own = bridge.map(|(_, lines)| lines).unwrap_or_default();
        state.outcome = remaining.is_empty().then_some(Outcome::SetupError);
        state.check = Some(Check { targets, own, saved, expected, revision, kind, remaining, probing: None, node_replied: false, stopped: false });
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
    run(app, false, CheckKind::Foreground, Some((mode, own.into())));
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
    leave();
    app.global::<ConnectionCheck>().set_open(false);
    show(app);
}

pub(super) fn leave() {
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

pub(super) fn forget_host(app: &App) {
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = None; }
    STATE.with(|state| *state.borrow_mut() = State::default());
    let check = app.global::<ConnectionCheck>();
    check.set_available(false);
    check.set_open(false);
    check.set_busy(false);
    show(app);
}

pub(super) fn update(app: &App, status: HostStatus) {
    if STATE.with(|state| state.borrow().status.as_ref().and_then(|old| old.revision)
        .zip(status.revision).is_some_and(|(old, new)| new < old))
    {
        return;
    }
    let direct = status.direct();
    if let Ok(mut route) = RELEASE_RECIPE.write() {
        *route = (status.route != Route::Pending).then(|| (direct, status.bridges.clone()));
    }
    crate::set_direct(direct);
    crate::set_tor_off(direct);
    app.set_direct_post(direct);
    app.set_tor_on(!direct);
    let settings = app.global::<Settings>();
    settings.set_direct_chat(direct && status.nostr);
    settings.set_payments_without_tor(direct && status.nostr);
    settings.set_chat_proxy("".into());
    app.global::<ConnectionCheck>().set_managed(true);
    let saved = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.bridge_import_warning |= status.legacy_bridges_unreadable;
        let saved = (status.route, status.checked, status.consent);
        if state.suggestion.as_ref().is_some_and(|offer| !offer.matches_status(&status, app.get_testnet())) {
            state.suggestion = None;
        }
        state.status = Some(status);
        (state.mirror != Some(saved)).then_some(saved)
    });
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
                && status.bridges.as_ref() == proof.bridges.as_str())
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
            STATE.with(|state| state.borrow_mut().outcome = proof.map(|p| Outcome::Verified(p.mode, p.nostr)));
            if target == Route::Direct { check.set_open(false); }
            if app.get_page() != 0 { refresh(app); }
        } else {
            check.set_open(true);
            show_error(app);
            STATE.with(|state| state.borrow_mut().outcome = Some(Outcome::SetupError));
        }
        show(app);
    });
}

fn activate(app: &App, proof: Success) {
    let route = Route::Tor(proof.mode);
    let params = json!({ "action":"tor", "way":route.word(), "bridges":proof.bridges,
        "checked":true, "network":proof.network, "expected_way":proof.expected.word(), "expected_revision":proof.revision });
    set_route(app, route, params, Some(proof));
}

pub(super) fn request_direct(app: &App) {
    let check = app.global::<ConnectionCheck>();
    if !available() || check.get_busy() { return; }
    if STATE.with(|state| state.borrow().status.as_ref().is_some_and(HostStatus::direct)) { return; }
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

enum Step { Idle, Refresh, Open, Success(Success) }

impl Success {
    fn apply_immediately(&self) -> bool {
        self.kind != CheckKind::Background && (self.expected != Route::Direct || self.kind == CheckKind::Return)
    }

    fn matches_status(&self, status: &HostStatus, testnet: bool) -> bool {
        self.expected == status.route && self.revision == status.revision
            && (self.network == "test") == status.network.unwrap_or(testnet)
    }
}

fn advance(state: &mut State) -> Step {
    let Some(check) = &mut state.check else { return Step::Idle };
    let Some(probe) = &check.probing else { return Step::Idle };
    let result = match probe.reply.try_recv() {
        Ok(result) if !probe.cancelled.load(Ordering::Acquire) => result,
        Err(mpsc::TryRecvError::Empty) => return Step::Refresh,
        _ => Evidence::default(),
    };
    if check.stopped {
        state.check = None;
        return Step::Refresh;
    }
    if result.passed(check.targets.nostr) {
        let mode = probe.attempt.mode;
        let bridges = probe.bridges.to_string();
        let success = Success { mode, bridges, expected: check.expected, revision: check.revision,
            network: check.targets.network, nostr: check.targets.nostr, kind: check.kind };
        state.check = None;
        return Step::Success(success);
    }
    check.node_replied |= result.node;
    let startup = check.kind == CheckKind::Startup;
    check.probing = None;
    start_next(state);
    if startup { Step::Open } else { Step::Refresh }
}

pub(super) fn tick(app: &App) {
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
    match STATE.with(|state| advance(&mut state.borrow_mut())) {
        Step::Idle => {}
        Step::Refresh => show(app),
        Step::Open => {
            app.global::<ConnectionCheck>().set_open(true);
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
                        state.outcome = Some(Outcome::Verified(success.mode, success.nostr));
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
        global.set_migrated_without_tor(state.status.as_ref().is_some_and(|status| status.previous_direct));
        global.set_direct_active(state.status.as_ref().is_some_and(HostStatus::direct));
        global.set_no_ask(state.no_ask);
        global.set_offer(state.suggestion.as_ref().map_or_else(String::new, |offer|
            fill(tr("Tor is available again via {}. Back to Tor?", "Tor снова доступен через {}. Вернуться на Tor?"),
                &[mode_name(offer.mode)])).into());
        if let Some(probe) = state.check.as_ref().and_then(|check| check.probing.as_ref()) {
            let max = Duration::from_secs(probe.attempt.seconds);
            let elapsed = probe.began.elapsed().min(max);
            global.set_stage(ConnectionStage::Running);
            global.set_progress(elapsed.div_duration_f32(max));
            global.set_attempt(fill(tr("Trying: {}", "Пробуем: {}"), &[mode_name(probe.attempt.mode)]).into());
            global.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &[&elapsed.as_secs().to_string(), &probe.attempt.seconds.to_string()]).into());
            global.set_skipping(probe.cancelled.load(Ordering::Acquire));
        } else {
            let (stage, result) = match state.outcome {
                Some(Outcome::Waiting) => (ConnectionStage::Question, String::new()),
                Some(Outcome::ConfirmDirect) => (ConnectionStage::ConfirmDirect, String::new()),
                Some(Outcome::Applying) => (ConnectionStage::Applying, String::new()),
                Some(Outcome::Verified(mode, nostr)) => (ConnectionStage::Result, fill(if nostr {
                    tr("Tor via {} · node and Nostr relay checked", "Tor через {} · узел и релей Nostr ответили")
                } else {
                    tr("Tor via {} · node checked", "Tor через {} · узел ответил")
                }, &[mode_name(mode)])),
                Some(Outcome::NoReply) => (ConnectionStage::Failed, tr(
                    "No Grin node replied through the tested Tor routes.", "Ни один узел Grin не ответил через проверенные маршруты Tor.",
                ).into()),
                Some(Outcome::NodeOnly) => (ConnectionStage::Failed, tr(
                    "A node answered, Nostr relays are unreachable.", "Узел ответил, релеи Nostr недоступны.",
                ).into()),
                Some(Outcome::SetupError) => (ConnectionStage::Failed, tr(
                    "The connection check could not start.", "Не удалось запустить проверку подключения.",
                ).into()),
                None => (ConnectionStage::Idle, String::new()),
            };
            global.set_stage(stage);
            global.set_result(result.into());
        }
    });
}

pub(super) fn wire(app: &App, status: Option<HostStatus>) {
    if let Ok(mut route) = RELEASE_RECIPE.write() { *route = None; }
    STATE.with(|state| *state.borrow_mut() = State::default());
    let check = app.global::<ConnectionCheck>();
    if let Some(status) = status {
        update(app, status);
    }
    check.set_open(false);
    check.set_busy(false);
    check.set_available(available());
    check.set_managed(managed());
    check.set_blocked(preference_path().as_deref().and_then(|path| blocked(path).ok().flatten()).unwrap_or(false));
    let weak = app.as_weak();
    check.on_begin(move || { if let Some(app) = weak.upgrade() { begin(&app); } });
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
            stop(&app);
            app.invoke_open_tor();
            app.set_tor_mode(Mode::Own.index());
        }
    });
    if available() {
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            let route = state.status.as_ref().map(|status| status.route);
            state.startup = match route {
                Some(Route::Pending) => Some(CheckKind::Foreground),
                Some(Route::Tor(_)) => Some(CheckKind::Startup),
                Some(Route::Direct) => {
                    let (probe, no_ask) = preference_path().as_deref().and_then(|path| count_direct_launch(path).ok()).unwrap_or_default();
                    state.no_ask = no_ask;
                    probe.then_some(CheckKind::Background)
                }
                None => None,
            };
        });
    }
    show(app);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn saved_route_and_blocking_answer_define_a_bounded_attempt_order() {
        let sequence = |saved, blocked, available| plan(saved, blocked, available)
            .into_iter().map(|way| (way.mode, way.seconds)).collect::<Vec<_>>();
        assert_eq!(sequence(None, false, true), [(Mode::Direct, 60), (Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(None, true, true), [(Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(Some(Mode::Snowflake), false, true), [(Mode::Snowflake, 90), (Mode::Direct, 60), (Mode::Obfs4, 90)]);
        assert_eq!(sequence(Some(Mode::Direct), true, true), [(Mode::Obfs4, 90), (Mode::Snowflake, 180)]);
        assert_eq!(sequence(Some(Mode::Own), false, true), [(Mode::Own, 90)]);
        assert!(sequence(None, true, false).is_empty());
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

    fn test_attempt(nostr: bool, cancelled: bool, stopped: bool) -> (mpsc::SyncSender<Evidence>, State) {
        let (send, reply) = mpsc::sync_channel(1);
        let check = Check {
            targets: Targets {
                chain: PathBuf::new(), transport: None, scratch: PathBuf::new(), network: "test",
                relays: String::new(), peers: String::new(), nostr,
            },
            own: String::new(),
            saved: None,
            expected: Route::Pending,
            revision: Some(4),
            kind: CheckKind::Foreground,
            remaining: VecDeque::new(),
            probing: Some(Probe {
                attempt: Attempt { mode: Mode::Direct, seconds: 60 },
                bridges: "".into(),
                began: Instant::now(),
                cancelled: Arc::new(AtomicBool::new(cancelled)),
                reply,
            }),
            node_replied: false,
            stopped,
        };
        (send, State { check: Some(check), ..Default::default() })
    }

    #[test]
    fn one_route_needs_both_replies_unless_nostr_is_off() -> TestResult {
        for (nostr, relay, passed) in [(true, true, true), (true, false, false), (false, false, true)] {
            let (send, mut state) = test_attempt(nostr, false, false);
            assert!(matches!(advance(&mut state), Step::Refresh));
            send.send(Evidence { node: true, relay }).checked()?;
            let step = advance(&mut state);
            assert_eq!(matches!(step, Step::Success(_)), passed);
            if !passed { assert_eq!(state.outcome, Some(Outcome::NodeOnly)); }
        }
        Ok(())
    }

    #[test]
    fn a_skipped_or_stopped_probe_cannot_activate_a_route() -> TestResult {
        for (cancelled, stopped, expected) in [(true, false, Some(Outcome::NoReply)), (true, true, None)] {
            let (send, mut state) = test_attempt(true, cancelled, stopped);
            send.send(Evidence { node: true, relay: true }).checked()?;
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
