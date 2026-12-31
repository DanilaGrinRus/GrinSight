//! Whether Tor gets through, and by which bridges: the check of
//! `live/connection.rs` in the Slint window as a job in the background.
//!
//! The probes are the wallet's own helper programs. They get a file with
//! bridges and the public addresses of nodes and relays, nothing of the wallet.
//! A route that answered twice becomes the parameters of one
//! `host.connection` call; the window makes that call, and the wallet process
//! decides on it. One check runs at a time.

use crate::bridge_search::{self, Search, Source};
use crate::calls::{flag, text, Answer};
use crate::helper::{command, private_dirs, reply, write_private};
use crate::tor::{self, Mode, OwnError};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_RELAYS: usize = 10;
const MAX_PEERS: usize = 32;
const GRACE: Duration = Duration::from_secs(2);
/// A route has to answer again after this pause.
const PAUSE: Duration = Duration::from_secs(10);
const RECHECK_SECONDS: u64 = 90;

static JOB: Mutex<Option<Job>> = Mutex::new(None);
/// Ends the asking for a reserve of bridges.
static RESERVE: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "start" => start(args),
        "state" => Ok(JOB.lock().map_err(|_| "internal")?.as_ref().map_or(json!({ "phase": "none" }), Job::state)),
        "skip" => {
            if let Some(job) = JOB.lock().map_err(|_| "internal")?.as_ref() { job.shared.skip.store(true, Ordering::Release); }
            Ok(Value::Null)
        }
        "stop" => {
            // the thread sees the flag and ends its programs
            *JOB.lock().map_err(|_| "internal")? = None;
            let reserve = RESERVE.lock().map_err(|_| "internal")?.take();
            if let Some(reserve) = reserve { reserve.stop.store(true, Ordering::Release); }
            Ok(Value::Null)
        }
        "reserve" => reserve(args),
        "plain" => plain(args),
        "service_step" => {
            let (wait, give) = fly_ui_rules::route::direct_step(flag(args, "on"), flag(args, "allowed"), flag(args, "asks"), flag(args, "busy"));
            Ok(json!({ "wait": wait, "give": give }))
        }
        "own" => own(args),
        "keep" => keep(args),
        "webtunnel" => webtunnel(args),
        // the lines of a way one by one, each by a name that gives nothing private away
        "list" => Ok(Value::Array(lines(mode(text(args, "way")?).ok_or("bad_call")?, text(args, "lines")?).into_iter().map(|line| json!({ "label": label(&line), "line": line })).collect())),
        "measure" => measure(args),
        "measured" => Ok(MEASURE.lock().map_err(|_| "internal")?.as_ref().map_or(json!({ "phase": "none" }), |job| {
            job.said.lock().ok().and_then(|said| said.clone()).unwrap_or_else(|| json!({ "phase": "running", "seconds": job.began.elapsed().as_secs() }))
        })),
        "measure_stop" => {
            *MEASURE.lock().map_err(|_| "internal")? = None;
            Ok(Value::Null)
        }
        _ => Err("unknown_call"),
    }
}

/// Whether Tor may start without bridges at once. Bridges saved next to the
/// profile count for every wallet of that folder.
fn plain(args: &Value) -> Answer {
    let ticked = args.get("ways").and_then(Value::as_array).is_some_and(|ways| ways.iter().any(|way| way == word(Mode::Direct)));
    let saved = tor::file(&crate::place::path(args, "profile")?).filter(|file| file.is_file()).is_some_and(|file| tor::load(&file).0 != Mode::Direct);
    Ok(json!(fly_ui_rules::route::plain_tor_allowed(ticked, flag(args, "blocked"), saved)))
}

fn word(mode: Mode) -> &'static str {
    match mode {
        Mode::Direct => "tor",
        Mode::Obfs4 => "obfs4",
        Mode::Snowflake => "snowflake",
        Mode::WebTunnel => "webtunnel",
        Mode::Meek => "meek",
        Mode::Own => "own",
    }
}

fn mode(word: &str) -> Option<Mode> {
    [Mode::Direct, Mode::Obfs4, Mode::Snowflake, Mode::WebTunnel, Mode::Meek, Mode::Own].into_iter().find(|mode| self::word(*mode) == word)
}

/// How long one way may take while its Tor directory is not cached yet.
fn budget(mode: Mode) -> u64 {
    match mode {
        Mode::Direct => 120,
        Mode::Obfs4 => 150,
        Mode::Own | Mode::WebTunnel => 180,
        Mode::Snowflake | Mode::Meek => 300,
    }
}

/// The route as `host.connection` tells it. What does not hold together is no
/// route: nothing is checked and nothing is changed on it.
struct Route {
    way: String,
    mode: Option<Mode>,
    bridges: String,
    revision: Option<u64>,
    checked: bool,
    network: &'static str,
    /// The relays a check asks over Tor; empty when messages go directly.
    relays: Vec<String>,
    asks_relays: bool,
    quick: bool,
    peers: String,
    verified: Option<Vec<String>>,
}

fn addresses(value: &Value, most: usize) -> Option<Vec<String>> {
    value.as_array()?.iter().take(most).map(|url| url.as_str()
        .filter(|url| !url.is_empty() && url.len() <= 512 && !url.contains(['\r', '\n'])).map(str::to_owned)).collect()
}

impl Route {
    fn read(value: &Value, network: &str) -> Option<Self> {
        let way = value.get("way")?.as_str()?.to_owned();
        let mode = mode(&way);
        if mode.is_none() && !matches!(way.as_str(), "pending" | "direct") { return None; }
        let bridges = value.get("bridges").and_then(Value::as_str).unwrap_or_default();
        let bridged = mode.is_some_and(|mode| mode != Mode::Direct);
        if bridges.len() > tor::MAX_FILE || bridges.contains('\0') || bridged == bridges.trim().is_empty() { return None; }
        let nostr = flag(value, "nostr_enabled");
        let paid_only = value.get("route_profile").and_then(Value::as_u64) == Some(2) && !flag(value, "sync_over_tor") && flag(value, "nostr_direct");
        let asks_relays = nostr && !paid_only;
        let relays = if asks_relays { addresses(value.get("probe_relays")?, MAX_RELAYS)? } else { Vec::new() };
        let list = |key: &str| value.get(key).and_then(Value::as_str);
        Some(Self {
            mode, bridges: bridges.to_owned(), revision: value.get("revision").and_then(Value::as_u64),
            checked: value.get("checked").and_then(Value::as_u64).is_some_and(|at| at > 0),
            network: match value.get("network").and_then(Value::as_str).unwrap_or(network) { "main" => "main", "test" => "test", _ => return None },
            quick: relays.len() >= 3 && list("relay").is_some() && list("relay") == list("chat_relay"),
            peers: match value.get("peers") {
                None | Some(Value::Null) => String::new(),
                Some(peers) if peers.as_array().is_some_and(|list| list.len() <= MAX_PEERS) => addresses(peers, MAX_PEERS)?.join("\n"),
                Some(_) => return None,
            },
            verified: value.get("verified_relays").filter(|list| !list.is_null()).and_then(|list| addresses(list, MAX_RELAYS)),
            way, relays, asks_relays,
        })
    }

    /// Tor stands, but none of the chosen relays had answered over it.
    fn partial(&self) -> bool {
        self.asks_relays && self.mode.is_some() && self.verified.as_ref().is_some_and(Vec::is_empty)
    }
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// Leaves the way being tried and goes on with the next.
    skip: AtomicBool,
    /// The bridges the service gave for this way, once it has answered.
    given: Mutex<Option<Arc<str>>>,
    view: Mutex<View>,
}

#[derive(Clone)]
struct View {
    began: Instant,
    limit: Duration,
    mode: Mode,
    /// `asking`, `node`, `relays`, `again`.
    step: &'static str,
    answered: usize,
    /// The end: the state as the window gets it.
    done: Option<Value>,
}

impl Default for View {
    fn default() -> Self {
        Self { began: Instant::now(), limit: Duration::from_secs(1), mode: Mode::Direct, step: "node", answered: 0, done: None }
    }
}

struct Job { shared: Arc<Shared> }

impl Drop for Job {
    fn drop(&mut self) { self.shared.stop.store(true, Ordering::Release); }
}

impl Job {
    fn state(&self) -> Value {
        let Ok(view) = self.shared.view.lock() else { return json!({ "phase": "failed", "why": "internal" }) };
        view.done.clone().unwrap_or_else(|| {
            let spent = view.began.elapsed().min(view.limit);
            json!({ "phase": "running", "way": word(view.mode), "step": view.step, "answered": view.answered,
                "seconds": spent.as_secs(), "limit": view.limit.as_secs(), "share": f64::from(spent.div_duration_f32(view.limit)),
                "skipping": self.shared.skip.load(Ordering::Acquire) })
        })
    }
}

impl Shared {
    fn stopped(&self) -> bool { self.stop.load(Ordering::Acquire) }
    fn leaves(&self) -> bool { self.stopped() || self.skip.load(Ordering::Acquire) }
    fn show(&self, change: impl FnOnce(&mut View)) { if let Ok(mut view) = self.view.lock() { change(&mut view); } }
}

struct Check {
    chain: PathBuf,
    transport: Option<PathBuf>,
    /// The folder of the settings: the directory of Tor is kept between checks.
    scratch: PathBuf,
    route: Route,
    /// The lines and the way the owner asked for in this very check.
    chosen: Option<(Mode, String)>,
    /// The owner's saved private lines, for a route not chosen yet.
    kept: Option<(Mode, String)>,
    ways: VecDeque<(Mode, Source)>,
    search: Search,
    ticked: Vec<Mode>,
    download: bool,
    /// The route in use answers now: bridges are asked for over it.
    tor_up: bool,
}

/// Why no way was found, the last reason of weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why { NoReply, Offline, Clock, Setup, Download, Bridges(OwnError) }

/// Whether a search nobody asked for may try `mode`. Whoever needed bridges is
/// not shown to use Tor by it.
fn may_recover(used: Option<Mode>, mode: Mode) -> bool {
    mode != Mode::Direct || used.is_none_or(|used| used == Mode::Direct)
}

/// `status`: the route as the wallet tells it; `choice`: a way the owner
/// wants checked, `{way, lines}`; `ways`: the ticked ways; `blocked`: start
/// with bridges; `download`: WebTunnel bridges may be asked for directly.
fn start(args: &Value) -> Answer {
    let scratch = crate::place::settings_folder(args)?;
    let chain = crate::place::path(args, "chain")?;
    if !chain.is_file() { return Err("no_chain"); }
    let route = Route::read(args.get("status").ok_or("bad_call")?, text(args, "network")?).ok_or("connection")?;
    let bridges_work = flag(args, "bridges");
    let ticked: Vec<Mode> = args.get("ways").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter_map(mode)
        .filter(|mode| bridges_work || *mode == Mode::Direct).collect();
    let chosen = match args.get("choice").filter(|choice| choice.is_object()) {
        Some(choice) => Some((mode(text(choice, "way")?).ok_or("bad_call")?, text(choice, "lines")?.to_owned())),
        None => None,
    };
    if let Some((mode @ (Mode::Own | Mode::WebTunnel), lines)) = &chosen {
        if !(*mode == Mode::WebTunnel && lines.trim().is_empty()) { tor::check_own(lines, *mode).map_err(code)?; }
    }
    // bridges saved for a wallet without a route in use must not start a bare Tor
    let file = crate::place::path(args, "profile").ok().and_then(|profile| tor::file(&profile));
    // bridges the wallet found itself are no choice of the owner's
    let found = if chosen.is_none() && route.mode.is_none() { file.as_deref().and_then(|file| bridge_search::found(&scratch.join("connection-check"), file)) } else { None };
    let kept = if chosen.is_none() && route.mode.is_none() {
        file.filter(|file| file.is_file()).map(|file| tor::load(&file)).filter(|(mode, _)| *mode != Mode::Direct)
    } else { None };
    let mut search = Search::begin(&scratch.join("connection-check"));
    // the saved bridges have an attempt of their own
    if route.mode.is_some() { search.leave_out(&route.bridges); }
    else if let Some((_, recipe)) = &found { search.leave_out(recipe); }
    else if let Some(recipe) = kept.as_ref().and_then(|(mode, lines)| tor::file_text(*mode, lines).ok()) { search.leave_out(&recipe); }
    let ways: VecDeque<(Mode, Source)> = match (&chosen, &kept) {
        (Some((mode, _)), _) => [(*mode, Source::Saved)].into(),
        // private lines are the only way
        (None, Some((mode @ (Mode::Own | Mode::WebTunnel), _))) if found.is_none() => if *mode == Mode::Own || ticked.contains(mode) { [(*mode, Source::Saved)].into() } else { VecDeque::new() },
        (None, saved) => {
            let saved = saved.as_ref().map(|(mode, _)| *mode);
            let mut planned = bridge_search::plan(route.mode.or(saved), flag(args, "blocked"), bridges_work, &search, |mode| ticked.contains(&mode));
            if let Some((mode, recipe)) = &found {
                for (_, source) in planned.iter_mut().filter(|(one, source)| *source == Source::Saved && one == mode) { *source = Source::Pool(Arc::from(recipe.as_str())); }
            }
            if flag(args, "recover") { planned.retain(|(mode, _)| may_recover(route.mode, *mode)); }
            fly_ui_rules::route::saved_first(planned, |(mode, _)| *mode, Mode::Direct, saved).into()
        }
    };
    if ways.is_empty() { return Err("no_ways"); }
    let kept = kept.filter(|_| found.is_none());
    let check = Check {
        chain, transport: crate::place::path(args, "transport").ok().filter(|path| path.is_file()),
        scratch, route, chosen, kept, ways, search, ticked, download: flag(args, "download"), tor_up: flag(args, "tor_up"),
    };
    let shared = Arc::new(Shared::default());
    if let Some((first, _)) = check.ways.front() { shared.show(|view| view.mode = *first); }
    let worker = shared.clone();
    let mut job = JOB.lock().map_err(|_| "internal")?;
    // one check at a time: the one before is told to end
    *job = None;
    std::thread::Builder::new().name("connection-check".into()).spawn(move || {
        let done = run(check, &worker);
        worker.show(|view| view.done = Some(done));
    }).map_err(|_| "internal")?;
    *job = Some(Job { shared });
    Ok(Value::Null)
}

/// A way with nothing to show for this long gets another one beside it.
const QUIET: Duration = Duration::from_secs(25);

/// One way under way, in a thread of its own.
struct Lane { mode: Mode, source: Source, shared: Arc<Shared>, began: Instant, reply: mpsc::Receiver<Result<(String, Evidence), Stop>> }

impl Lane {
    fn end(&self) { self.shared.stop.store(true, Ordering::Release); }
}

/// Whether the next way begins beside the only one under way. Tor without
/// bridges has its chance alone; where bridges are needed the first two begin
/// together, for any one of them may be blocked as well.
fn joins(mode: Mode, opening: bool, searching: bool, step: &str, spent: Duration) -> bool {
    searching && matches!(step, "asking" | "node") && (opening && mode != Mode::Direct || spent >= QUIET)
}

/// Tries the ways in their order, two at a time at most. The window's
/// parameters come only from a way that answered twice.
fn run(mut check: Check, shared: &Shared) -> Value {
    let mut ways = std::mem::take(&mut check.ways);
    let mut search = std::mem::take(&mut check.search);
    // a way chosen by hand is the only one
    let searching = check.chosen.is_none() && check.route.mode != Some(Mode::Own) && !matches!(check.kept, Some((Mode::Own | Mode::WebTunnel, _)));
    let folder = check.scratch.join("connection-check");
    let check = &check;
    let mut why = Why::NoReply;
    let mut program_failed = false;
    let mut troubles = Vec::new();
    let partial = check.route.partial() && check.chosen.is_none();
    let mut again = false;
    let mut lanes: Vec<Lane> = Vec::new();
    let done = std::thread::scope(|scope| loop {
        if shared.stopped() {
            lanes.iter().for_each(Lane::end);
            return Some(json!({ "phase": "stopped" }));
        }
        // the service has answered: its bridges join the plan
        let given = lanes.iter().filter(|lane| lane.source == Source::Ask).find_map(|lane| lane.shared.given.lock().ok()?.clone());
        if let Some(recipe) = given.filter(|_| searching && !search.renewed()) { replan(&mut search, &mut ways, &folder, &recipe, &check.ticked); }
        let wanted = match lanes.as_slice() {
            [] => true,
            [only] => !partial && only.shared.view.lock().is_ok_and(|view| joins(only.mode, search.opening(), searching, view.step, only.began.elapsed())),
            _ => false,
        };
        if wanted {
            match ways.pop_front() {
                Some((mode, source)) => {
                    let lane = Arc::new(Shared::default());
                    let (send, reply) = mpsc::sync_channel(1);
                    if let Source::Pool(recipe) = &source { search.begun(&source, recipe); } else { search.begun(&source, &Arc::from("")); }
                    let (own, from) = (lane.clone(), source.clone());
                    scope.spawn(move || { let _ = send.send(attempt(check, mode, &from, &own)); });
                    lanes.push(Lane { mode, source, shared: lane, began: Instant::now(), reply });
                }
                None if lanes.is_empty() => return None,
                None => {}
            }
        }
        // the first of the two is the one shown, and the one a skip leaves
        if let Some(first) = lanes.first() {
            if shared.skip.swap(false, Ordering::AcqRel) { first.shared.skip.store(true, Ordering::Release); }
            if let Ok(view) = first.shared.view.lock() { let view = view.clone(); shared.show(|shown| *shown = view); }
        }
        let ended = lanes.iter().enumerate().find_map(|(at, lane)| match lane.reply.try_recv() {
            Ok(answer) => Some((at, answer)),
            Err(mpsc::TryRecvError::Disconnected) => Some((at, Err(Stop::Why(Why::Setup)))),
            Err(mpsc::TryRecvError::Empty) => None,
        });
        let Some((at, answer)) = ended else { std::thread::sleep(Duration::from_millis(100)); continue };
        let lane = lanes.remove(at);
        if let Ok((bridges, evidence)) = &answer {
            let blameless = evidence.trouble != Trouble::Unknown || lane.shared.leaves();
            if evidence.node || !blameless { bridge_search::note(&folder, bridges, evidence.node, write_private); }
        }
        match answer {
            Err(Stop::Program) => {
                program_failed = true;
                ways.retain(|(mode, _)| matches!(mode, Mode::Direct | Mode::Own));
            }
            Err(Stop::Why(reason)) => {
                why = reason;
                // the service may have named other ways than the one tried at once
                if lane.source == Source::Ask && searching && !search.renewed() { replan(&mut search, &mut ways, &folder, &Arc::from(""), &check.ticked); }
            }
            Ok((_, evidence)) if !evidence.node => troubles.push(evidence.trouble),
            // the route in use is as good: a better one is looked for first
            Ok((_, evidence)) if partial && evidence.relays == 0 => again = true,
            Ok((bridges, evidence)) => {
                lanes.iter().for_each(Lane::end);
                return Some(found(&check.route, lane.mode, &bridges, evidence));
            }
        }
    });
    if let Some(done) = done { return done; }
    if again {
        return json!({ "phase": "found", "way": check.route.way, "answered": 0, "total": check.route.relays.len(), "apply": "none" });
    }
    why = whole(why, &troubles);
    json!({ "phase": "failed", "why": match why {
        Why::Offline => "offline",
        Why::Clock => "clock",
        Why::NoReply if program_failed => "bridge_program",
        Why::NoReply => "no_reply",
        Why::Setup => "setup",
        Why::Download => "download",
        Why::Bridges(error) => code(error),
    } })
}

/// Plans the rest anew from what is kept now; `recipe` is under way already.
fn replan(search: &mut Search, ways: &mut VecDeque<(Mode, Source)>, folder: &Path, recipe: &Arc<str>, ticked: &[Mode]) {
    search.begun(&Source::Ask, recipe);
    search.renew(folder);
    *ways = bridge_search::rejoin(std::mem::take(ways), |(_, source)| *source == Source::Saved, search.attempts(|mode| ticked.contains(&mode)));
}

fn found(route: &Route, mode: Mode, bridges: &str, evidence: Evidence) -> Value {
    let answered: Vec<&String> = route.relays.iter().enumerate()
        .filter(|(at, _)| u32::try_from(*at).ok().and_then(|at| 1u16.checked_shl(at)).is_some_and(|bit| evidence.relays & bit != 0))
        .map(|(_, relay)| relay).collect();
    let same = route.checked && route.mode == Some(mode) && route.bridges == bridges
        && (!route.asks_relays || route.verified.as_ref().is_some_and(|known| known.iter().eq(answered.iter().copied())));
    let mut params = Map::new();
    for (key, value) in [("action", json!("tor")), ("way", json!(word(mode))), ("bridges", json!(bridges)), ("checked", json!(true)),
        ("network", json!(route.network)), ("expected_way", json!(route.way)), ("expected_revision", json!(route.revision))] {
        params.insert(key.into(), value);
    }
    if route.asks_relays { params.insert("verified_relays".into(), json!(answered)); }
    json!({ "phase": "found", "way": word(mode), "answered": answered.len(), "total": route.relays.len(), "params": params,
        // a wallet that works directly is asked first; nothing restarts for the route in use
        "apply": if same { "none" } else if route.way == "direct" { "ask" } else { "now" } })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Evidence { node: bool, relays: u16, trouble: Trouble }

impl Evidence {
    fn confirmed_by(self, second: Self) -> Self {
        if self.node && second.node { Self { node: true, relays: self.relays & second.relays, ..Self::default() } } else { Self::default() }
    }
}

/// Why Tor did not come up on one way, as far as it knows itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Trouble { #[default] Unknown, Offline, Clock }

/// The last line the node probe wrote about its Tor: `tor 45 offline`.
fn trouble(said: &str) -> Trouble {
    let line = said.rfind('\n').and_then(|end| said.get(..end))
        .and_then(|whole| whole.lines().rev().find_map(|line| line.trim_end().strip_prefix("tor ")));
    match line.and_then(|line| line.split_once(' ')).map(|(_, reason)| reason) {
        Some("offline") => Trouble::Offline,
        Some("clock") => Trouble::Clock,
        _ => Trouble::Unknown,
    }
}

/// Bridges that could not be fetched, or a way that was skipped, say nothing
/// once Tor itself has been tried: what it said of the network counts.
fn whole(why: Why, troubles: &[Trouble]) -> Why {
    match why {
        Why::NoReply | Why::Download if !troubles.is_empty() => verdict(troubles),
        why => why,
    }
}

/// What all the ways together mean: a wrong clock stops each of them, and
/// only a device without any network says so on every one.
fn verdict(troubles: &[Trouble]) -> Why {
    if troubles.contains(&Trouble::Clock) { Why::Clock }
    else if !troubles.is_empty() && troubles.iter().all(|one| *one == Trouble::Offline) { Why::Offline }
    else { Why::NoReply }
}

enum Stop {
    /// The program of the bridges cannot run here: other bridges cannot either.
    Program,
    Why(Why),
}

impl From<io::Error> for Stop {
    fn from(_: io::Error) -> Self { Stop::Why(Why::Setup) }
}

/// The lines for a way: those of the route in use, those the owner gave, or
/// the built-in ones. `None`: WebTunnel without lines, to be asked for.
fn recipe(check: &Check, mode: Mode) -> Result<Option<String>, OwnError> {
    if let Some((_, lines)) = check.chosen.as_ref().filter(|(chosen, _)| *chosen == mode) {
        if mode == Mode::WebTunnel && lines.trim().is_empty() { return Ok(None); }
        return tor::file_text(mode, lines).map(Some);
    }
    if check.chosen.is_none() && check.route.mode == Some(mode) { return Ok(Some(check.route.bridges.clone())); }
    let lines = check.kept.as_ref().filter(|(kept, _)| *kept == mode).map_or("", |(_, lines)| lines.as_str());
    match tor::file_text(mode, lines) {
        Err(_) if mode == Mode::WebTunnel && lines.is_empty() => Ok(None),
        other => other.map(Some),
    }
}

/// One way, asked twice with a pause between.
fn attempt(check: &Check, mode: Mode, source: &Source, shared: &Shared) -> Result<(String, Evidence), Stop> {
    let lines = match source {
        Source::Saved => recipe(check, mode).map_err(|error| Stop::Why(Why::Bridges(error)))?,
        Source::Pool(recipe) => Some(recipe.to_string()),
        Source::Ask => None,
    };
    let download = if lines.is_some() { Duration::ZERO } else { download_limit(check.tor_up) };
    let mut seconds = budget(mode);
    let slow = lines.as_deref().is_some_and(tor::starts_slowly);
    if slow { seconds = seconds.max(budget(Mode::Snowflake)); }
    shared.show(|view| *view = View {
        began: Instant::now(), mode, step: if lines.is_some() { "node" } else { "asking" }, answered: 0, done: None,
        limit: download.saturating_add(Duration::from_secs(seconds)).saturating_add(PAUSE)
            .saturating_add(Duration::from_secs(seconds.min(RECHECK_SECONDS))).saturating_add(GRACE.saturating_mul(2)),
    });
    let bridges = match lines {
        Some(lines) => lines,
        None => {
            let lines = fetch(check, shared).ok_or(Stop::Why(Why::Download))?;
            if let Ok(mut given) = shared.given.lock() { *given = Some(Arc::from(lines.as_str())); }
            shared.show(|view| view.step = "node");
            lines
        }
    };
    private_dirs(&check.scratch)?;
    let state = tempfile::Builder::new().prefix("grinsight-connect-").tempdir_in(&check.scratch)?;
    let file = state.path().join(tor::FILE);
    fs::write(&file, bridges.as_bytes())?;
    let claim = bridge_search::Claim::of(&check.scratch.join("connection-check"), word(mode));
    let cache = claim.path();
    let first = probe(check, state.path(), cache, &file, seconds, shared)?;
    if !first.node || shared.leaves() { return Ok((bridges, Evidence { trouble: first.trouble, ..Evidence::default() })); }
    shared.show(|view| { view.step = "again"; view.answered = first.relays.count_ones() as usize; });
    let pause = Instant::now();
    while pause.elapsed() < PAUSE {
        if shared.leaves() { return Ok((bridges, Evidence::default())); }
        std::thread::sleep(Duration::from_millis(100));
    }
    let second = probe(check, state.path(), cache, &file, seconds.min(RECHECK_SECONDS), shared)?;
    // the list this Tor fetched serves the other programs; without it they fetch their own
    if mode == Mode::Direct && second.node { let _ = tor::shared_list::publish(&cache.join(tor::NODE), &check.scratch); }
    Ok((bridges, if shared.leaves() { Evidence::default() } else { first.confirmed_by(second) }))
}

struct Probe { child: Child, receipt: PathBuf, node: bool, done: Option<u16> }

impl Probe {
    fn start(program: &Path, args: &[&OsStr], input: &Path, receipt: PathBuf, node: bool) -> io::Result<Self> {
        // the node probe tells there how its Tor comes up
        let told = if node { Stdio::from(File::create(receipt.with_extension("progress"))?) } else { Stdio::null() };
        let child = command(program).args(args).stdin(Stdio::from(File::open(input)?)).stdout(File::create(&receipt)?).stderr(told).spawn()?;
        Ok(Self { child, receipt, node, done: None })
    }

    fn poll(&mut self) -> Result<Option<u16>, Stop> {
        if self.done.is_none() {
            self.done = match self.child.try_wait() {
                Ok(None) => None,
                Ok(Some(status)) if status.success() => Some(self.read().unwrap_or_default()),
                Ok(Some(status)) if status.code() == Some(3) => return Err(Stop::Program),
                Ok(Some(_)) | Err(_) => Some(0),
            };
        }
        Ok(self.done)
    }

    fn trouble(&self) -> Trouble {
        let mut said = String::new();
        let read = File::open(self.receipt.with_extension("progress")).and_then(|file| file.take(64 * 1024).read_to_string(&mut said));
        if read.is_ok() { trouble(&said) } else { Trouble::Unknown }
    }

    fn read(&self) -> Option<u16> {
        let mut said = String::new();
        File::open(&self.receipt).ok()?.take(32).read_to_string(&mut said).ok()?;
        receipt(&said, self.node)
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// `node-ready`, or `relay-mask N`: which of the relays answered.
fn receipt(said: &str, node: bool) -> Option<u16> {
    let said = said.strip_suffix('\n')?.trim_end_matches('\r');
    if node { return (said == "node-ready").then_some(1); }
    said.strip_prefix("relay-mask ")?.parse().ok().filter(|mask: &u16| *mask < (1u16 << MAX_RELAYS))
}

fn probe(check: &Check, state: &Path, cache: &Path, bridges: &Path, seconds: u64, shared: &Shared) -> Result<Evidence, Stop> {
    let deadline = Instant::now().checked_add(Duration::from_secs(seconds).saturating_add(GRACE)).ok_or(Stop::Why(Why::Setup))?;
    let seconds = seconds.to_string();
    let (grin, nostr) = (cache.join(tor::NODE), cache.join("nostr"));
    private_dirs(&grin)?;
    let peers = state.join("peers");
    fs::write(&peers, &check.route.peers)?;
    let mut node = Probe::start(&check.chain, &[OsStr::new("probe-node"), OsStr::new(check.route.network), grin.as_os_str(), bridges.as_os_str(),
        OsStr::new(&seconds)], &peers, state.join("node.receipt"), true)?;
    let mut relays = match check.transport.as_ref().filter(|_| !check.route.relays.is_empty()) {
        Some(program) => {
            private_dirs(&nostr)?;
            let list = state.join("relays");
            fs::write(&list, check.route.relays.join("\n"))?;
            let name = if check.route.quick { "probe-relays-fast" } else { "probe-relays" };
            Probe::start(program, &[OsStr::new(name), nostr.as_os_str(), bridges.as_os_str(), OsStr::new(&seconds)], &list, state.join("relay.receipt"), false).ok()
        }
        None => None,
    };
    let mut failed_at = None;
    loop {
        if shared.leaves() { return Ok(Evidence::default()); }
        let node_said = node.poll()?;
        let relays_said = match relays.as_mut() { Some(probe) => probe.poll()?, None => Some(0) };
        if node_said == Some(1) && relays_said.is_none() { shared.show(|view| if view.step == "node" { view.step = "relays"; }); }
        // without the network of Grin the relays are not waited for
        if node_said == Some(0) && (relays_said.is_some() || failed_at.get_or_insert_with(Instant::now).elapsed() >= GRACE) {
            return Ok(Evidence { trouble: node.trouble(), ..Evidence::default() });
        }
        if (node_said.is_some() && relays_said.is_some()) || Instant::now() >= deadline {
            return Ok(Evidence { node: node_said == Some(1), relays: relays_said.unwrap_or_default(), trouble: node.trouble() });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ----- how fast one bridge or each relay answers. The route in use stays.

/// One measurement at a time; a dropped one tells its thread to end.
struct Measure { stop: Arc<AtomicBool>, began: Instant, said: Arc<Mutex<Option<Value>>> }

static MEASURE: Mutex<Option<Measure>> = Mutex::new(None);

impl Drop for Measure {
    fn drop(&mut self) { self.stop.store(true, Ordering::Release); }
}

fn lines(mode: Mode, own: &str) -> Vec<String> {
    match mode {
        Mode::Obfs4 => tor::built_in("obfs4"),
        Mode::Snowflake => tor::built_in("snowflake"),
        Mode::Meek => tor::built_in("meek"),
        Mode::WebTunnel | Mode::Own => tor::bridge_lines(own).take(tor::MAX_LINES).map(str::to_owned).collect(),
        Mode::Direct => Vec::new(),
    }
}

/// The kind of a bridge and its address: never a fingerprint, a certificate or
/// the page of a WebTunnel.
fn label(line: &str) -> String {
    let mut words = line.split_ascii_whitespace().filter(|word| *word != "Bridge");
    let first = words.next().unwrap_or_default();
    let address = first.parse::<std::net::SocketAddr>().ok().or_else(|| words.next()?.parse().ok());
    let kind = match first { "webtunnel" => "WebTunnel", "snowflake" => "Snowflake", "meek_lite" => "meek", "obfs4" => "obfs4", _ => "Tor" };
    address.map_or_else(|| kind.into(), |address| format!("{kind} · {address}"))
}

/// `line`: one bridge, timed by a real handshake with a Grin node through it
/// alone; without it, each relay in use over the route in use.
fn measure(args: &Value) -> Answer {
    let scratch = crate::place::settings_folder(args)?;
    let mut route = Route::read(args.get("status").ok_or("bad_call")?, text(args, "network")?).ok_or("connection")?;
    let stop = Arc::new(AtomicBool::new(false));
    let said = Arc::new(Mutex::new(None));
    let job = Measure { stop: stop.clone(), began: Instant::now(), said: said.clone() };
    let work: Box<dyn FnOnce() -> Value + Send> = if let Some(line) = args.get("line").and_then(Value::as_str) {
        let line_mode = if line.trim_start().starts_with("webtunnel") { Mode::WebTunnel } else { Mode::Own };
        let recipe = tor::file_text(line_mode, line).map_err(code)?;
        let chain = crate::place::path(args, "chain")?;
        if !chain.is_file() { return Err("no_chain"); }
        // only the network of Grin is asked: no relay learns of a trial
        route.relays = Vec::new();
        let seconds = budget(if tor::starts_slowly(&recipe) { Mode::Snowflake } else { line_mode });
        let check = Check { chain, transport: None, scratch, route, chosen: None, kept: None, ways: VecDeque::new(), search: Search::default(), ticked: Vec::new(), download: false, tor_up: false };
        Box::new(move || {
            let shared = Shared::default();
            let shared = Arc::new(shared);
            let watched = shared.clone();
            let ended = Arc::new(AtomicBool::new(false));
            let over = ended.clone();
            // the probe looks at its own flag, which follows the one of this measurement
            let _ = std::thread::Builder::new().name("measure-stop".into()).spawn(move || {
                while !over.load(Ordering::Acquire) {
                    if stop.load(Ordering::Acquire) { watched.stop.store(true, Ordering::Release); return; }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let began = Instant::now();
            let found = one_bridge(&check, &recipe, seconds, &shared);
            ended.store(true, Ordering::Release);
            let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
            match found {
                Ok(true) => json!({ "phase": "bridge", "ms": ms }),
                Ok(false) => json!({ "phase": "bridge", "ms": null, "why": "no_reply" }),
                Err(Stop::Program) => json!({ "phase": "bridge", "ms": null, "why": "bridge_program" }),
                Err(Stop::Why(_)) => json!({ "phase": "bridge", "ms": null, "why": "setup" }),
            }
        })
    } else {
        let transport = crate::place::path(args, "transport")?;
        if !transport.is_file() { return Err("no_transport"); }
        let status = args.get("status").ok_or("bad_call")?;
        let relays = addresses(status.get("probe_relays").ok_or("connection")?, MAX_RELAYS).ok_or("connection")?;
        let direct = route.way == "direct" || flag(status, "nostr_direct");
        if !flag(status, "nostr_enabled") || relays.is_empty() || route.way == "pending" { return Err("not_connected"); }
        let seconds = if direct { 30 } else { budget(route.mode.ok_or("connection")?) };
        Box::new(move || relay_times(&transport, &scratch, &route.bridges, &relays, direct, seconds, &stop)
            .map_or_else(|| json!({ "phase": "relays", "rows": null }), |rows| json!({ "phase": "relays", "rows": rows })))
    };
    let mut held = MEASURE.lock().map_err(|_| "internal")?;
    *held = None;
    std::thread::Builder::new().name("measure".into()).spawn(move || {
        let done = work();
        if let Ok(mut said) = said.lock() { *said = Some(done); }
    }).map_err(|_| "internal")?;
    *held = Some(job);
    Ok(Value::Null)
}

/// A Tor of its own, with nothing kept from other checks: the time is honest.
fn one_bridge(check: &Check, recipe: &str, seconds: u64, shared: &Shared) -> Result<bool, Stop> {
    private_dirs(&check.scratch)?;
    let state = tempfile::Builder::new().prefix("grinsight-bridge-").tempdir_in(&check.scratch)?;
    let file = state.path().join(tor::FILE);
    fs::write(&file, recipe.as_bytes())?;
    Ok(probe(check, state.path(), &state.path().join("cache"), &file, seconds, shared)?.node)
}

fn relay_times(program: &Path, scratch: &Path, bridges: &str, relays: &[String], direct: bool, seconds: u64, stop: &AtomicBool) -> Option<Vec<Value>> {
    private_dirs(scratch).ok()?;
    let state = tempfile::Builder::new().prefix("grinsight-relays-").tempdir_in(scratch).ok()?;
    let (file, list) = (state.path().join(tor::FILE), state.path().join("relays"));
    fs::write(&file, if direct { "" } else { bridges }).ok()?;
    fs::write(&list, relays.join("\n")).ok()?;
    let seconds_said = seconds.to_string();
    let mode = if direct { "measure-direct-relays" } else { "measure-tor-relays" };
    let mut probe = Probe::start(program, &[OsStr::new(mode), state.path().as_os_str(), file.as_os_str(), OsStr::new(&seconds_said)], &list, state.path().join("results"), false).ok()?;
    let began = Instant::now();
    while !stop.load(Ordering::Acquire) && began.elapsed() < Duration::from_secs(seconds.saturating_add(30)) {
        if let Some(status) = probe.child.try_wait().ok()? {
            if !status.success() { return None; }
            let mut said = String::new();
            File::open(&probe.receipt).ok()?.take(256).read_to_string(&mut said).ok()?;
            return Some(times(&said, relays));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// Lines of `bit ms`: which relay of the list, and how long its handshake
/// took; 0 for one that did not answer.
fn times(said: &str, relays: &[String]) -> Vec<Value> {
    said.lines().filter_map(|line| {
        let (bit, ms) = line.split_once(' ')?;
        let (bit, ms) = (bit.parse::<u16>().ok()?, ms.parse::<u64>().ok()?);
        if !bit.is_power_of_two() || ms > 300_000 { return None; }
        let url = relays.get(bit.trailing_zeros() as usize)?;
        Some(json!({ "url": url, "ms": (ms > 0).then_some(ms) }))
    }).collect()
}

// ----- the bridges

fn code(error: OwnError) -> &'static str {
    match error {
        OwnError::Empty => "no_lines",
        OwnError::TooMany => "too_many_lines",
        OwnError::TooLong(_) | OwnError::ListTooLong => "line_too_long",
        OwnError::NotABridge(_) => "not_a_bridge",
        OwnError::NotWebTunnel(_) => "not_webtunnel",
    }
}

/// Reads the lines the owner typed: how many, or what is wrong and where.
fn own(args: &Value) -> Answer {
    let mode = mode(text(args, "way")?).filter(|mode| matches!(mode, Mode::Own | Mode::WebTunnel)).ok_or("bad_call")?;
    Ok(match tor::check_own(text(args, "lines")?, mode) {
        Ok(lines) => json!({ "count": lines.len() }),
        Err(error) => json!({ "wrong": code(error), "line": match error {
            OwnError::TooLong(line) | OwnError::NotABridge(line) | OwnError::NotWebTunnel(line) => Some(line),
            _ => None,
        } }),
    })
}

/// Writes the lines of the route the wallet took next to its profile: what the
/// next choice starts from. The wallet's own record decides which route is live.
fn keep(args: &Value) -> Answer {
    let file = tor::file(&crate::place::path(args, "profile")?).ok_or("bad_call")?;
    let bridges = text(args, "bridges")?;
    if bridges.len() > tor::MAX_FILE || bridges.contains('\0') { return Err("bad_call"); }
    crate::replace_settings(&file, bridges).and_then(|dir| crate::sync_settings_directory(&dir)).map_err(|_| "not_saved")?;
    Ok(Value::Null)
}

fn cache(scratch: &Path, mode: Mode) -> PathBuf { scratch.join("connection-check").join(word(mode)) }

/// The WebTunnel bridges kept, as lines.
fn kept_webtunnel(scratch: &Path) -> Option<String> {
    let lines = bridge_search::kept(&scratch.join("connection-check")).0.lines(fly_ui_rules::bridges::Kind::WebTunnel).join("\n");
    tor::check_own(&lines, Mode::WebTunnel).ok()?;
    Some(lines)
}

/// The bridges kept for a day when Tor is blocked, for the editor.
fn webtunnel(args: &Value) -> Answer { Ok(json!({ "lines": kept_webtunnel(&crate::place::settings_folder(args)?) })) }

/// Asked for a reserve no more often than this, whether it gave bridges or not:
/// it starts a Tor of its own.
const RESERVE_EVERY: Duration = Duration::from_secs(24 * 3600);

/// Whether the reserve is due. The mark is the one of the Slint window.
fn reserve_due(root: &Path) -> bool {
    let recent = fs::metadata(root.join("webtunnel-tried")).ok().and_then(|meta| meta.modified().ok()).and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < RESERVE_EVERY);
    !recent && bridge_search::wants_more(root)
}

/// Tor works: bridges of every kind are asked for through it, in the
/// background, for the day it is blocked. `true` if the asking began.
fn reserve(args: &Value) -> Answer {
    let scratch = crate::place::settings_folder(args)?;
    let chain = crate::place::path(args, "chain")?;
    if !chain.is_file() { return Err("no_chain"); }
    let route = Route::read(args.get("status").ok_or("bad_call")?, text(args, "network")?).ok_or("connection")?;
    let root = scratch.join("connection-check");
    // private bridges are the owner's own business: nothing is asked beside them
    if !matches!(route.mode, Some(mode) if mode != Mode::Own) || !reserve_due(&root) { return Ok(json!(false)); }
    let check = Check { chain, transport: None, scratch, route, chosen: None, kept: None, ways: VecDeque::new(), search: Search::default(),
        ticked: Vec::new(), download: false, tor_up: true };
    let shared = Arc::new(Shared::default());
    let mut slot = RESERVE.lock().map_err(|_| "internal")?;
    if slot.as_ref().is_some_and(|before| Arc::strong_count(before) > 1) { return Ok(json!(false)); }
    let worker = shared.clone();
    std::thread::Builder::new().name("bridge-reserve".into()).spawn(move || {
        fetch(&check, &worker);
        // cut off is not a day's attempt
        if !worker.leaves() { let _ = write_private(&root.join("webtunnel-tried"), b""); }
    }).map_err(|_| "internal")?;
    *slot = Some(shared);
    Ok(json!(true))
}

fn download_limit(over_tor: bool) -> Duration { Duration::from_secs(if over_tor { 260 } else { 100 }) }

/// Asks the Tor Project for bridges: over Tor when it works, directly only
/// when the owner allowed it, and never directly instead of a failed Tor.
fn fetch(check: &Check, shared: &Shared) -> Option<String> {
    let route = check.route.mode.filter(|_| check.tor_up);
    if route.is_none() && !check.download { return None; }
    let root = check.scratch.join("connection-check");
    private_dirs(&root).ok()?;
    let lease = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(root.join("webtunnel.lock")).ok()?;
    lease.try_lock().ok()?;
    let state = cache(&check.scratch, route.unwrap_or(Mode::WebTunnel)).join("moat");
    private_dirs(&state).ok()?;
    let file = state.join("bridges.txt");
    let country = bridge_search::kept(&root).0.country;
    let mut args = vec![OsStr::new("moat-bridges"), OsStr::new(if route.is_some() { "tor" } else { "cdn" }), state.as_os_str()];
    if route.is_some() {
        write_private(&file, check.route.bridges.as_bytes()).ok()?;
        args.extend([file.as_os_str(), OsStr::new("240")]);
        if let Some(code) = &country { args.push(OsStr::new(code)); }
    } else {
        args.push(OsStr::new("90"));
    }
    let answer = reply(&check.chain, &args, download_limit(route.is_some()), &|| shared.leaves());
    // the lines may be the owner's own: they do not stay in a folder of the check
    if route.is_some() { let _ = fs::remove_file(&file); }
    let (ok, out, _) = answer.ok()?;
    if !ok || shared.leaves() { return None; }
    bridge_search::first_webtunnel(&bridge_search::keep(&root, &out, route.is_some() && country.is_none(), write_private).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    const WEBTUNNEL: &str = "webtunnel 192.0.2.3:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://example.com/secret ver=0.0.1";

    fn status(way: &str) -> Value {
        json!({"way": way, "bridges": "", "revision": 7, "network": "test", "nostr_enabled": true, "checked": null, "route_profile": 1,
            "sync_over_tor": true, "nostr_direct": false, "relay": "a", "chat_relay": "a",
            "probe_relays": ["wss://a.example", "wss://b.example", "wss://c.example"], "peers": ["192.0.2.1:3414"]})
    }

    fn check(way: &str) -> Result<Check, &'static str> {
        Ok(Check { chain: PathBuf::new(), transport: None, scratch: PathBuf::new(), route: Route::read(&status(way), "test").ok_or("route")?,
            chosen: None, kept: None, ways: VecDeque::new(), search: Search::default(), ticked: Vec::new(), download: false, tor_up: false })
    }

    #[test]
    fn private_lines_are_never_replaced_by_bare_tor() -> Result<(), &'static str> {
        let search = Search::default();
        let plan = |saved, blocked, bridges| bridge_search::plan(saved, blocked, bridges, &search, |_| true);
        assert_eq!(plan(None, false, true).first(), Some(&(Mode::Direct, Source::Saved)));
        assert!(plan(None, true, true).iter().all(|(mode, _)| *mode != Mode::Direct));
        assert_eq!(plan(Some(Mode::Own), false, true), [(Mode::Own, Source::Saved)]);
        assert!(plan(None, true, false).is_empty());
        let mut own = check("pending")?;
        own.kept = Some((Mode::Own, String::new()));
        assert_eq!(recipe(&own, Mode::Own), Err(OwnError::Empty), "a file without lines is not «directly»");
        assert_eq!(recipe(&own, Mode::WebTunnel), Ok(None), "to be asked for");
        assert_eq!(recipe(&own, Mode::Direct), Ok(Some(String::new())));
        Ok(())
    }

    #[test]
    fn a_search_nobody_asked_for_does_not_leave_bridges_for_bare_tor() {
        for used in [Mode::Obfs4, Mode::Snowflake, Mode::Meek, Mode::WebTunnel] {
            assert!(!may_recover(Some(used), Mode::Direct) && may_recover(Some(used), Mode::Meek));
        }
        assert!(may_recover(Some(Mode::Direct), Mode::Direct) && may_recover(Some(Mode::Direct), Mode::Obfs4) && may_recover(None, Mode::Direct));
    }

    #[test]
    fn a_second_way_joins_at_once_among_bridges_and_after_a_while_beside_bare_tor() {
        let at = Duration::ZERO;
        assert!(joins(Mode::WebTunnel, true, true, "asking", at) && joins(Mode::Obfs4, true, true, "node", at));
        assert!(!joins(Mode::Direct, true, true, "node", at) && joins(Mode::Direct, true, true, "node", QUIET));
        assert!(!joins(Mode::Obfs4, false, true, "node", at) && joins(Mode::Obfs4, false, true, "node", QUIET));
        // Grin has answered over it already, or the owner chose the only way
        assert!(!joins(Mode::Obfs4, true, true, "relays", QUIET) && !joins(Mode::Obfs4, true, true, "again", QUIET));
        assert!(!joins(Mode::WebTunnel, true, false, "node", QUIET));
    }

    #[test]
    fn a_route_that_does_not_hold_together_is_not_checked() {
        assert!(Route::read(&status("tor"), "test").is_some_and(|route| route.quick && route.relays.len() == 3 && !route.partial()));
        for (key, value) in [("way", json!("a_way_of_tomorrow")), ("bridges", json!("obfs4 x")), ("probe_relays", json!(["a\nb"])), ("network", json!("x")), ("peers", json!("x"))] {
            let mut odd = status("tor");
            odd[key] = value;
            assert!(Route::read(&odd, "test").is_none(), "{key}");
        }
        assert!(Route::read(&status("obfs4"), "test").is_none(), "bridges without a line");
        // payments over Tor, the rest directly: a relay is no evidence for Tor
        let mut paid = status("tor");
        for (key, value) in [("route_profile", json!(2)), ("sync_over_tor", json!(false)), ("nostr_direct", json!(true))] { paid[key] = value; }
        assert!(Route::read(&paid, "test").is_some_and(|route| !route.asks_relays && route.relays.is_empty()));
    }

    #[test]
    fn only_a_route_that_answered_twice_is_offered() -> Result<(), &'static str> {
        let (first, second) = (Evidence { node: true, relays: 0b111, ..Evidence::default() }, Evidence { node: true, relays: 0b101, ..Evidence::default() });
        assert_eq!(first.confirmed_by(second), second);
        assert_eq!(first.confirmed_by(Evidence::default()), Evidence::default());
        let route = check("pending")?.route;
        let said = found(&route, Mode::Direct, "", second);
        assert_eq!((said["apply"].as_str(), said["answered"].as_u64(), said["total"].as_u64()), (Some("now"), Some(2), Some(3)));
        assert_eq!(said["params"], json!({"action": "tor", "way": "tor", "bridges": "", "checked": true, "network": "test",
            "expected_way": "pending", "expected_revision": 7, "verified_relays": ["wss://a.example", "wss://c.example"]}));
        // working without Tor is the owner's choice: a way found is only offered
        assert_eq!(found(&check("direct")?.route, Mode::Direct, "", second)["apply"], "ask");
        let mut same = status("tor");
        same["checked"] = json!(5);
        same["verified_relays"] = json!(["wss://a.example", "wss://c.example"]);
        let same = Route::read(&same, "test").ok_or("route")?;
        assert_eq!(found(&same, Mode::Direct, "", second)["apply"], "none");
        Ok(())
    }

    #[test]
    fn a_missing_network_and_a_wrong_clock_are_not_a_blocked_tor() {
        use Trouble::{Clock, Offline, Unknown};
        assert_eq!(trouble("tor 5 none\ntor 10 offline\n"), Offline);
        assert_eq!(trouble("tor 45 clock\ntor 50 cl"), Clock, "a line that is still being written does not count");
        assert_eq!((trouble("tor 45 filtering\n"), trouble(""), trouble("offline\n")), (Unknown, Unknown, Unknown));
        assert_eq!(verdict(&[Offline, Offline]), Why::Offline);
        assert_eq!(verdict(&[Offline, Unknown]), Why::NoReply);
        assert_eq!(verdict(&[Unknown, Clock]), Why::Clock);
        assert_eq!(verdict(&[]), Why::NoReply);
        // bridges that did not come do not cover what Tor said
        assert_eq!(whole(Why::Download, &[Offline, Offline]), Why::Offline);
        assert_eq!(whole(Why::Download, &[Unknown]), Why::NoReply);
        assert_eq!((whole(Why::Download, &[]), whole(Why::Setup, &[Offline])), (Why::Download, Why::Setup));
    }

    #[test]
    fn receipts_and_bridges_are_read_strictly() {
        assert_eq!((receipt("node-ready\n", true), receipt("node-ready", true), receipt("node-ready\n", false)), (Some(1), None, None));
        assert_eq!((receipt("relay-mask 5\r\n", false), receipt("relay-mask 1024\n", false), receipt("relay-mask -1\n", false)), (Some(5), None, None));
        assert_eq!(ask("tor.own", json!({"way": "webtunnel", "lines": WEBTUNNEL})), Ok(json!({"count": 1})));
        assert_eq!(ask("tor.own", json!({"way": "own", "lines": "# mine\nhello"})), Ok(json!({"wrong": "not_a_bridge", "line": 2})));
        assert_eq!(ask("tor.own", json!({"way": "obfs4", "lines": ""})), Err("bad_call"));
    }

    /// A chain helper that cannot be run ends in a reason, not in a route.
    #[test]
    fn a_check_without_its_program_fails_and_can_be_stopped() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        let chain = root.path().join("chain");
        fs::write(&chain, "not a program")?;
        let args = json!({"first": first, "chain": chain, "network": "test", "status": status("pending"), "ways": ["tor"], "bridges": true});
        assert_eq!(ask("tor.start", json!({"first": first, "chain": root.path().join("none"), "network": "test"})), Err("no_chain"));
        let mut none = args.clone();
        none["blocked"] = json!(true);
        assert_eq!(ask("tor.start", none), Err("no_ways"));
        let mut wrong = args.clone();
        wrong["choice"] = json!({"way": "own", "lines": "hello"});
        assert_eq!(ask("tor.start", wrong), Err("not_a_bridge"));
        // saved built-in bridges: with only bare Tor ticked there is no way left
        ask("tor.keep", json!({"profile": first, "bridges": tor::file_text(Mode::Obfs4, "").map_err(|_| "obfs4")?}))?;
        let mut only = args.clone();
        only["ways"] = json!(["tor"]);
        only["profile"] = json!(first);
        assert_eq!(ask("tor.start", only), Err("no_ways"));
        ask("tor.start", args)?;
        let began = Instant::now();
        while ask("tor.state", json!({}))?["phase"] == "running" && began.elapsed() < Duration::from_secs(20) { std::thread::sleep(Duration::from_millis(20)); }
        assert_eq!(ask("tor.state", json!({}))?, json!({"phase": "failed", "why": "setup"}));
        ask("tor.stop", json!({}))?;
        assert_eq!(ask("tor.state", json!({}))?, json!({"phase": "none"}));
        Ok(())
    }

    /// The reserve is asked for once a day, over a working Tor of the wallet's own choice only.
    #[test]
    fn a_reserve_is_asked_for_over_a_working_tor_and_once_a_day() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("profile");
        let chain = root.path().join("chain");
        fs::write(&chain, "not a program")?;
        let args = |way: &str, bridges: &str| {
            let mut status = status(way);
            status["bridges"] = json!(bridges);
            json!({"first": first, "chain": chain, "network": "test", "status": status})
        };
        assert_eq!(ask("tor.reserve", args("pending", "")), Ok(json!(false)), "no Tor yet");
        assert_eq!(ask("tor.reserve", args("direct", "")), Ok(json!(false)));
        assert_eq!(ask("tor.reserve", args("own", WEBTUNNEL)), Ok(json!(false)));
        assert_eq!(ask("tor.reserve", args("tor", "")), Ok(json!(true)));
        let mark = crate::place::settings_folder(&args("tor", ""))?.join("connection-check").join("webtunnel-tried");
        let began = Instant::now();
        while !mark.exists() && began.elapsed() < Duration::from_secs(20) { std::thread::sleep(Duration::from_millis(20)); }
        assert!(mark.exists());
        assert_eq!(ask("tor.reserve", args("tor", "")), Ok(json!(false)), "once a day");
        Ok(())
    }

    #[test]
    fn the_lines_of_the_route_are_kept_for_the_next_choice() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let second = root.path().join("profile-2");
        let plain = |profile: &Path, blocked: bool, ways: Value| ask("tor.plain", json!({"profile": profile, "blocked": blocked, "ways": ways}));
        assert_eq!(plain(&second, false, json!(["tor", "obfs4"])), Ok(json!(true)));
        assert_eq!(plain(&second, true, json!(["tor"])), Ok(json!(false)), "Tor is blocked here");
        assert_eq!(plain(&second, false, json!(["obfs4"])), Ok(json!(false)), "Tor itself is not ticked");
        ask("tor.keep", json!({"profile": profile, "bridges": tor::file_text(Mode::Obfs4, "").map_err(|_| "obfs4")?}))?;
        assert_eq!(plain(&second, false, json!(["tor"])), Ok(json!(false)), "bridges another wallet of this folder saved");
        ask("tor.keep", json!({"profile": profile, "bridges": ""}))?;
        assert_eq!(plain(&second, false, json!(["tor"])), Ok(json!(true)));
        ask("tor.keep", json!({"profile": profile, "bridges": "# GrinSight: webtunnel\nx\n"}))?;
        assert_eq!(fs::read_to_string(root.path().join("tor-bridges.txt"))?, "# GrinSight: webtunnel\nx\n");
        assert_eq!(ask("tor.keep", json!({"profile": profile, "bridges": "a\0b"})), Err("bad_call"));
        Ok(())
    }

    #[test]
    fn a_bridge_is_named_without_its_secrets_and_a_relay_by_its_place() {
        let line = "Bridge obfs4 192.0.2.7:443 0123456789ABCDEF0123456789ABCDEF01234567 cert=secret iat-mode=0";
        assert_eq!(label(line), "obfs4 · 192.0.2.7:443");
        assert_eq!(label("webtunnel 192.0.2.8:443 AA url=https://a.example/secret"), "WebTunnel · 192.0.2.8:443");
        let relays = ["wss://a.example".to_owned(), "wss://b.example".to_owned()];
        assert_eq!(times("1 250\n2 0\n4 9\n3 9\nx\n", &relays), [json!({ "url": "wss://a.example", "ms": 250 }), json!({ "url": "wss://b.example", "ms": null })]);
        assert_eq!(answer("measured", &json!({})), Ok(json!({ "phase": "none" })));
    }
}
