//! Fills the network center: the facts of the last status go through the table
//! of `fly_ui_rules::center`, and the window only puts the answer into words.
//! Nothing is asked of the network here, and no number is made up: what the
//! wallet did not say stays empty.

use crate::sync::{Facts, Part};
use crate::ui::{App, Center, CountryRow, ForkRow, OpLine, PaymentPhase, Glaux, HeightGroup, Lamps, QualityRow, WordsFirst};
use fly_ui_rules::center::{self, Action, Chain, Change, Headline, Payments, Standing, State, Tone, Touched};
use fly_ui_rules::quality::{Seen, Track};
use slint::{ComponentHandle, Model};
use std::cell::RefCell;
use std::time::Instant;

const SERVICES: [&str; 6] = ["Grin", "Tor", "GlauxMail", "Nostr", "Board", "OrkoSwap"];
const COLUMNS: usize = 60;

/// The session of this window: when it began, by both clocks, four services and what was found out last.
struct Watched { clock: Instant, since: u64, tracks: [Track; 6], facts: center::Facts }

impl Watched {
    fn new() -> Self { Self { clock: crate::clock::now(), since: crate::live::unix_now(), tracks: Default::default(), facts: center::Facts::default() } }
}

thread_local! {
    static WATCHED: RefCell<Watched> = RefCell::new(Watched::new());
    // By wallet. It outlives a lock, or the warning would be gone with it; it is
    // shown only after the history of that wallet has been read again.
    static PAYMENTS: RefCell<std::collections::BTreeMap<String, Payments>> = const { RefCell::new(std::collections::BTreeMap::new()) };
}

thread_local! {
    // the changes of branch the chain process has told of
    static CHANGES: RefCell<Vec<Change>> = const { RefCell::new(Vec::new()) };
}

/// The wallet that is open, by its folder and network.
fn wallet(app: &App) -> String { format!("{}|{}", app.get_files_path(), app.get_testnet()) }

fn code(state: State) -> i32 {
    match state { State::Unknown => 0, State::Off => 1, State::Paused => 2, State::Checking => 3, State::Ready => 4, State::Failed => 5 }
}

/// The height with spaces between the thousands.
fn spaced(height: u64) -> String {
    let digits = height.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && digits.len().saturating_sub(i) % 3 == 0 { out.push('\u{a0}'); }
        out.push(digit);
    }
    out
}

fn chain(facts: &Facts, calm: bool) -> Chain {
    if !facts.answered || !facts.status_answered { return Chain::Unknown; }
    // none is connected, none is being tried, and the last attempt failed
    if facts.peer_discovery.as_ref().is_some_and(|p| p.connected == 0 && p.pending == 0 && !p.resolving && p.last_failure.is_some()) {
        return Chain::NoNodes;
    }
    if facts.verified_sync() || calm { return Chain::Ready; }
    match (facts.wallet_height, facts.selected_height) {
        (Some(done), Some(tip)) if tip > done => Chain::Behind(tip.saturating_sub(done)),
        _ => Chain::Checking,
    }
}

fn tor_process(onion: &Part) -> State {
    if !onion.configured { return State::Off; }
    match onion.phase.as_str() {
        "listening" | "up" => State::Ready,
        "starting" | "none" => State::Checking,
        _ => State::Failed,
    }
}

// A signed payment is published by the chain process: over a Tor of its own, or
// directly once the owner works without Tor. That Tor starts with the first
// payment, so before one has failed only its chances are known. That the chain
// is read directly gives no right to publish directly.
fn publish(facts: &Facts) -> State {
    if !facts.answered { return State::Unknown; }
    if !facts.chain.configured { return State::Off; }
    if crate::sync::not_sent(facts).is_some() { return State::Failed; }
    if facts.tor_off { return State::Ready; }
    match tor_process(&facts.onion) { State::Failed | State::Off => State::Unknown, other => other }
}

fn lamp(off: bool, tone: i32) -> State {
    if off { return State::Off; }
    match tone { 1 => State::Ready, 2 => State::Failed, 3 => State::Checking, _ => State::Unknown }
}

fn mail(app: &App) -> State {
    let mail = app.global::<Glaux>();
    if !mail.get_available() { return State::Off; }
    if !mail.get_known() { return State::Unknown; }
    if app.global::<crate::ui::ConnectionCheck>().get_glaux_paused() { return State::Paused; }
    if !mail.get_enabled() { return State::Off; }
    if !mail.get_problem().is_empty() { return State::Failed; }
    if mail.get_i2p_ready() || (mail.get_route() != "i2p" && mail.get_punch() == "ready") { return State::Ready; }
    if mail.get_i2p_failed() { State::Failed } else { State::Checking }
}

/// Takes down what the wallet has found out. What follows from it is said by
/// `settle`, once the payments of the same moment are known too.
pub(crate) fn observe(app: &App, facts: &Facts) {
    let center = app.global::<Center>();
    let (mail, relays) = (mail(app), if facts.answered { lamp(facts.nostr_off, app.global::<Lamps>().get_nostr_tone()) } else { State::Unknown });
    let known = center::Facts {
        returned: false, // `settle` asks the payments
        chain: chain(facts, app.get_verified_calm()),
        address: if facts.answered { lamp(facts.tor_off || !facts.onion.configured, app.get_addr_tone()) } else { State::Unknown },
        words_first: app.global::<WordsFirst>().get_due(),
        publish: publish(facts),
        mail,
        relays,
    };
    let nodes = match &facts.peer_discovery {
        _ if !facts.answered => Seen::Unseen,
        Some(p) if p.connected > 0 => Seen::Up,
        Some(_) if known.chain == Chain::NoNodes => Seen::Down,
        Some(_) => Seen::Checking,
        None => Seen::Unseen,
    };
    let tor = if !facts.answered { State::Unknown } else if facts.tor_off { State::Off } else { tor_process(&facts.onion) };
    let market = app.global::<crate::ui::Marketplace>();
    let service = |on: bool, phase: slint::SharedString, trouble: bool, works: bool| if !on { Seen::Off } else if works { Seen::Up } else if trouble { Seen::Down }
        else if phase == "starting" { Seen::Checking } else { Seen::Unseen };
    let health = app.global::<crate::ui::ModuleHealth>();
    let board = service(market.get_board_enabled(), market.get_board_phase(), health.get_board_trouble(), health.get_board_read());
    let exchange = service(market.get_exchange_enabled(), market.get_exchange_phase(), health.get_exchange_trouble(), health.get_exchange_read());
    WATCHED.with_borrow_mut(|w| {
        let now = crate::clock::now().saturating_duration_since(w.clock).as_secs();
        for (track, state) in w.tracks.iter_mut().zip([nodes, seen(tor), seen(mail), seen(relays), board, exchange]) { track.look(now, state); }
        w.facts = known;
    });
    center.set_address_off(known.address == State::Off);
    center.set_words_first(known.words_first && known.address == State::Ready);
    center.set_publish(code(known.publish));
    center.set_contacts(code(center::contacts(mail, relays)));
    center.set_mail(code(mail));
    center.set_relays(code(relays));
    center.set_address(code(known.address));
    center.set_checked_height(facts.selected_height.map(spaced).unwrap_or_default().into());
    center.set_wallet_height(facts.wallet_height.map(spaced).unwrap_or_default().into());
    center.set_nodes(facts.peer_discovery.as_ref().map(|p| p.connected.to_string()).unwrap_or_default().into());
}

/// The first line, the main button and the answer about the payments, all from
/// one moment: after the facts, the history and the changes of branch are in.
pub(crate) fn settle(app: &App) {
    let center = app.global::<Center>();
    let known = center::Facts { returned: center.get_returned(), ..WATCHED.with_borrow(|w| w.facts) };
    let said = center::verdict(&known);
    center.set_headline(match said.headline {
        Headline::Returned => 0, Headline::NoNodes => 1, Headline::Behind(_) => 2, Headline::Checking => 3, Headline::NoPublishing => 4,
        Headline::ByHand => 5, Headline::NoAddress => 6, Headline::NoContacts => 7, Headline::Ready => 8, Headline::CanPay => 9, Headline::Unknown => 10,
    });
    center.set_left(if let Headline::Behind(left) = said.headline { spaced(left) } else { String::new() }.into());
    center.set_action(match said.action {
        Action::Payment => 0, Action::Nodes => 1, Action::Chain => 2, Action::Tor => 3, Action::Delivery => 4, Action::Words => 5, Action::Check => 6,
    });
    center.set_tone(match said.tone { Tone::Good => 0, Tone::Quiet => 1, Tone::Trouble => 2 });
    // from the history the wallet has checked, never from the heights alone
    let touched = if center.get_payments_read() {
        CHANGES.with_borrow(|changes| PAYMENTS.with_borrow(|all| all.get(&wallet(app)).map_or(Touched::Checking, |payments| payments.touched(changes))))
    } else { Touched::Checking };
    center.set_forks_payments(match touched {
        Touched::Lost => 2,
        _ if known.chain != Chain::Ready => 0,
        Touched::Checking => 0, Touched::No => 1, Touched::Unknown => 3,
    });
}

fn standing(line: &OpLine) -> Standing {
    match line.phase {
        PaymentPhase::Recorded | PaymentPhase::Confirming | PaymentPhase::Found => Standing::InBlock,
        PaymentPhase::Review => Standing::Review,
        PaymentPhase::Cancelled | PaymentPhase::Abandoned | PaymentPhase::External | PaymentPhase::Copied => Standing::Over,
        PaymentPhase::Syncing => Standing::Unclear,
        // signed or not yet, an invoice or a reply: it stands in no block
        _ => Standing::Waiting,
    }
}

/// Money that came has no operation of the wallet's own, only its slate; found
/// money has its output alone.
fn name(line: &OpLine) -> String {
    if !line.operation_id.is_empty() { return line.operation_id.to_string(); }
    if !line.slate_id.is_empty() { return format!("slate {}", line.slate_id); }
    if line.output_commit.is_empty() { String::new() } else { format!("output {}", line.output_commit) }
}

/// The list of payments as the wallet has just checked it, those the owner has hidden too. Nothing is signed,
/// sent or changed here: a payment that lost its block is only pointed at.
/// `tip` is the height this very history was checked up to.
pub(crate) fn payments(app: &App, lines: &[OpLine], tip: Option<u64>) {
    let returned = PAYMENTS.with_borrow_mut(|all| {
        let payments = all.entry(wallet(app)).or_default();
        payments.look(crate::live::unix_now(), tip, lines.iter().map(|line| (name(line), standing(line))));
        // paying again is a danger only where the owner has paid
        let lost: Vec<&str> = payments.lost().collect();
        lines.iter().any(|line| !line.incoming && lost.contains(&name(line).as_str()))
    });
    let center = app.global::<Center>();
    center.set_payments_read(true);
    center.set_returned(returned);
}

/// Opens the payment in question over the main page.
fn open_returned(app: &App) -> bool {
    let lost: Vec<String> = PAYMENTS.with_borrow(|all| all.get(&wallet(app)).map(|p| p.lost().map(str::to_owned).collect()).unwrap_or_default());
    let lines = app.get_all_ops();
    let mut found: Vec<(bool, usize)> = lines.iter().enumerate().filter(|(_, line)| lost.contains(&name(line)))
        .map(|(at, line)| (line.incoming, at)).collect();
    found.sort_unstable();
    let Some(at) = found.first().and_then(|&(_, at)| i32::try_from(at).ok()).filter(|_| app.get_page() == 1 && app.get_sheet() == 0 && !app.get_private_screen()) else { return false };
    app.set_op_detail(at);
    app.global::<Center>().set_returning(true);
    true
}

/// How many nodes in which country, as the chain process counted them.
pub(crate) fn countries(app: &App, told: &serde_json::Value) {
    use serde_json::Value;
    let center = app.global::<Center>();
    let nodes = told.get("nodes").and_then(Value::as_object);
    center.set_places_known(nodes.is_some());
    let (width, height, land) = fly_ui_rules::countries::land();
    if center.get_land().is_empty() {
        center.set_land(land.into());
        center.set_land_width(width);
        center.set_land_height(height);
    }
    let count = |key: &str| told.get(key).and_then(Value::as_u64).unwrap_or(0);
    let mut unnamed = 0u64;
    let language = app.global::<crate::ui::Settings>().get_language();
    let mut rows: Vec<CountryRow> = nodes.into_iter().flatten().filter_map(|(code, n)| {
        let n = n.as_u64()?;
        let Some((x, y, name)) = fly_ui_rules::countries::country(code, language.as_str()) else { unnamed = unnamed.saturating_add(n); return None };
        Some(CountryRow { name: name.into(), nodes: i32::try_from(n).unwrap_or(i32::MAX), x: x / width, y: y / height })
    }).collect();
    rows.sort_by(|a, b| b.nodes.cmp(&a.nodes).then_with(|| a.name.cmp(&b.name)));
    center.set_places(crate::model(rows));
    center.set_places_onion(i32::try_from(count("onion")).unwrap_or(i32::MAX));
    center.set_places_other(i32::try_from(count("local").saturating_add(count("unknown")).saturating_add(unnamed)).unwrap_or(i32::MAX));
    center.set_places_dated(told.get("dated").and_then(Value::as_str).unwrap_or_default().into());
}

/// One answer of the chain process gives the list, the middle answer and the heights.
pub(crate) fn nodes(app: &App, rows: &[serde_json::Value]) {
    let center = app.global::<Center>();
    let peers = fly_ui_rules::peers::sorted(rows, 0);
    center.set_median(center::median(peers.iter().filter_map(|p| p.delay)).map(|ms| ms.to_string()).unwrap_or_default().into());
    let (groups, silent) = center::heights(peers.iter().map(|p| p.height));
    center.set_heights(crate::model(groups.into_iter().map(|(height, nodes)| HeightGroup {
        height: spaced(height).into(), nodes: i32::try_from(nodes).unwrap_or(i32::MAX),
    }).collect()));
    center.set_silent(i32::try_from(silent).unwrap_or(i32::MAX));
}

fn seen(state: State) -> Seen {
    match state {
        State::Unknown => Seen::Unseen, State::Off | State::Paused => Seen::Off, State::Checking => Seen::Checking, State::Ready => Seen::Up, State::Failed => Seen::Down,
    }
}

fn lasted(seconds: u64) -> String {
    if seconds >= 3600 { format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60) } else { minutes(seconds) }
}

fn show_quality(app: &App) {
    let center = app.global::<Center>();
    WATCHED.with_borrow(|w| {
        let now = crate::clock::now().saturating_duration_since(w.clock).as_secs();
        let period = match center.get_period() { 0 => 900, 1 => 3600, _ => now.max(1) };
        let clock = w.since.saturating_add(now);
        center.set_quality_from(time(clock.saturating_sub(period)).into());
        center.set_quality_to(time(clock).into());
        center.set_quality(crate::model(SERVICES.iter().zip(&w.tracks).map(|(name, track)| {
            let told = track.told(now, period);
            QualityRow {
                name: (*name).into(),
                cells: crate::model(track.columns(now, period, COLUMNS).into_iter().map(|s| match s { Seen::Unseen => 0, Seen::Off => 1, Seen::Checking => 2, Seen::Up => 3, Seen::Down => 4 }).collect()),
                breaks: i32::try_from(told.breaks).unwrap_or(i32::MAX), broken: told.broken, cut: told.cut,
                down: if told.down == 0 { String::new() } else { lasted(told.down) }.into(),
                last: told.since_up.map(lasted).unwrap_or_default().into(),
            }
        }).collect()));
    });
}

/// Written field by field: nothing the host or a service said in its own words
/// gets here, so there is nothing to search for secrets afterwards.
fn report(app: &App) -> String {
    use std::fmt::Write as _;
    let center = app.global::<Center>();
    let state = |code: i32| match code { 1 => "off", 2 => "held by the profile", 3 => "checking", 4 => "ready", 5 => "unavailable", _ => "no data" };
    let or = |text: slint::SharedString| if text.is_empty() { "no data".to_owned() } else { text.replace('\u{a0}', " ") };
    let mut out = format!("GrinSight {}\n{}\nNetwork: {}\n", crate::APP_VERSION, time(crate::live::unix_now()), if app.get_testnet() { "Testnet" } else { "Mainnet" });
    let _ = writeln!(out, "\nChain\nheaders checked: {}\nhistory checked: {}\ntime of the last block: {}\nnodes connected: {}\nmedian response, ms: {}",
        or(center.get_checked_height()), or(center.get_wallet_height()), or(center.get_tip_time()), or(center.get_nodes()), or(center.get_median()));
    if center.get_places_known() {
        let _ = writeln!(out, "countries of nodes: {}, inside Tor: {}, not known: {}", center.get_places().row_count(), center.get_places_onion(), center.get_places_other());
    }
    for group in center.get_heights().iter() { let _ = writeln!(out, "nodes at {}: {}", or(group.height), group.nodes); }
    if center.get_forks_known() {
        let _ = writeln!(out, "changes of branch since {}: {}, deepest {}", or(center.get_forks_since()), center.get_forks_total(), center.get_forks_deepest());
        for fork in center.get_forks().iter() { let _ = writeln!(out, "{}  shared {}  off {}  on {}", fork.when, or(fork.shared), fork.removed, fork.added); }
    } else { out.push_str("changes of branch: no data\n"); }
    let _ = writeln!(out, "\nServices\nGlauxMail: {}\nNostr: {}\npublishing: {}", state(center.get_mail()), state(center.get_relays()), state(center.get_publish()));
    WATCHED.with_borrow(|w| {
        let now = crate::clock::now().saturating_duration_since(w.clock).as_secs();
        let _ = writeln!(out, "\nQuality over {}", lasted(now));
        for (name, track) in SERVICES.iter().zip(&w.tracks) {
            let told = track.told(now, now.max(1));
            let _ = writeln!(out, "{name}: breaks {}, without connection {}, last answer {}", told.breaks, lasted(told.down),
                told.since_up.map_or_else(|| "never".into(), |ago| format!("{} ago", lasted(ago))));
        }
    });
    out
}

pub(crate) fn wire(app: &App) {
    let center = app.global::<Center>();
    let weak = app.as_weak();
    center.on_show_quality(move || { if let Some(app) = weak.upgrade() { show_quality(&app); } });
    let weak = app.as_weak();
    center.on_open_returned(move || weak.upgrade().is_some_and(|app| open_returned(&app)));
    let weak = app.as_weak();
    center.on_make_report(move || { if let Some(app) = weak.upgrade() { app.global::<Center>().set_report(report(&app).into()); } });
}

fn time(unix: u64) -> String { crate::report_time(unix) }

fn minutes(seconds: u64) -> String { format!("{}:{:02}", seconds / 60, seconds % 60) }

/// What the chain process says of itself beside the nodes. An older one says
/// nothing, and that is not a zero.
pub(crate) fn watch(app: &App, told: &serde_json::Value) {
    use serde_json::Value;
    let center = app.global::<Center>();
    CHANGES.with_borrow_mut(|all| *all = told.pointer("/switches/last").and_then(Value::as_array).into_iter().flatten().filter_map(|row| {
        let at = |key: &str| row.get(key)?.as_u64();
        let shared = at("shared")?;
        Some(Change { seen: at("seen")?, old: shared.checked_add(at("removed")?)?, new: shared.checked_add(at("added")?)? })
    }).collect());
    let number = |from: &Value, key: &str| from.get(key).and_then(Value::as_u64);
    let small = |n: u64| i32::try_from(n).unwrap_or(i32::MAX);
    let switches = told.get("switches").filter(|s| number(s, "total").is_some());
    center.set_forks_known(switches.is_some());
    let none = Value::Null;
    let switches = switches.unwrap_or(&none);
    center.set_forks_total(small(number(switches, "total").unwrap_or(0)));
    center.set_forks_deepest(small(number(switches, "deepest").unwrap_or(0)));
    center.set_forks_since(number(switches, "since").map(time).unwrap_or_default().into());
    center.set_forks(crate::model(switches.get("last").and_then(Value::as_array).into_iter().flatten().filter_map(|row| {
        let (shared, removed, added) = (number(row, "shared")?, number(row, "removed")?, number(row, "added")?);
        Some(ForkRow {
            number: small(number(row, "number")?), when: time(number(row, "seen")?).into(), shared: spaced(shared).into(),
            removed: small(removed), added: small(added),
            before: spaced(shared.checked_add(removed)?).into(), after: spaced(shared.checked_add(added)?).into(),
        })
    }).collect()));
    let pace = told.get("pace").unwrap_or(&none);
    // the time in a header is the miner's word: it may even go back
    let mut spans: Vec<u64> = pace.get("spans").and_then(Value::as_array).into_iter().flatten()
        .map(|s| s.as_i64().map_or(0, |s| u64::try_from(s).unwrap_or(0))).collect();
    let longest = spans.iter().copied().max().unwrap_or(0);
    #[allow(clippy::cast_precision_loss)]
    center.set_pace(crate::model(spans.iter().map(|&s| if longest == 0 { 0. } else { s as f32 / longest as f32 }).collect()));
    spans.sort_unstable();
    center.set_pace_usual(center::median(spans).map(minutes).unwrap_or_default().into());
    center.set_pace_longest(minutes(longest).into());
    center.set_pace_heights(match (number(pace, "from"), number(pace, "to")) { (Some(from), Some(to)) => format!("{} – {}", spaced(from), spaced(to)), _ => String::new() }.into());
    center.set_tip_time(number(pace, "time").map(time).unwrap_or_default().into());
    center.set_difficulty(number(pace, "difficulty").map(spaced).unwrap_or_default().into());
    settle(app);
}

/// The wallet is closed: nothing of its session stays.
pub(crate) fn forget(app: &App) {
    let center = app.global::<Center>();
    center.invoke_reset();
    center.set_returned(false);
    center.set_payments_read(false);
    observe(app, &Facts::default());
    nodes(app, &[]);
    watch(app, &serde_json::Value::Null);
    countries(app, &serde_json::Value::Null);
    WATCHED.with_borrow_mut(|w| *w = Watched::new());
    settle(app);
    center.set_quality(crate::model(Vec::new()));
    center.set_report("".into());
    center.set_returning(false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::PeerDiscovery;

    fn part(phase: &str) -> Part { Part { configured: true, phase: phase.into(), ..Part::default() } }

    #[test]
    fn reading_the_chain_directly_gives_no_right_to_publish() {
        let facts = Facts { answered: true, chain: part("ready"), onion: part("failed"), ..Facts::default() };
        assert_eq!(publish(&facts), State::Unknown, "the Tor of the address is not the one of the payments");
        assert_eq!(publish(&Facts { onion: part("starting"), ..facts.clone() }), State::Checking);
        assert_eq!(publish(&Facts { onion: part("up"), ..facts.clone() }), State::Ready);
        // the setting for payments over Nostr has no say in it
        assert_eq!(publish(&Facts { tor_off: true, ..facts.clone() }), State::Ready);
        assert_eq!(publish(&Facts { chain: Part::default(), ..facts }), State::Off);
        assert_eq!(publish(&Facts::default()), State::Unknown);
    }

    #[test]
    fn blocks_left_are_counted_only_from_what_the_wallet_checked() {
        let facts = Facts { answered: true, status_answered: true, chain: part("ready"), wallet_height: Some(100), selected_height: Some(118), ..Facts::default() };
        assert_eq!(chain(&facts, false), Chain::Behind(18));
        assert_eq!(chain(&facts, true), Chain::Ready);
        assert_eq!(chain(&Facts { selected_height: None, ..facts.clone() }, false), Chain::Checking);
        // no node yet is not "no connection" while one is being tried
        let alone = PeerDiscovery { connected: 0, known: 3, pending: 0, resolving: false, tor: false, last_failure: Some(crate::sync::PeerFailure::Timeout), clock_wrong: false, addresses: Vec::new() };
        assert_eq!(chain(&Facts { peer_discovery: Some(PeerDiscovery { pending: 1, ..alone.clone() }), ..facts.clone() }, false), Chain::Behind(18));
        assert_eq!(chain(&Facts { peer_discovery: Some(alone), ..facts }, false), Chain::NoNodes);
        assert_eq!(chain(&Facts::default(), true), Chain::Unknown);
        assert_eq!(spaced(4_196_870), "4\u{a0}196\u{a0}870");
        assert_eq!(spaced(12), "12");
    }
}
