//! 0.5.1G: the window's log of errors for this session, "Logs" in Problems.
//!
//! One line for each distinct error: where it came from, its words, when it
//! was first and last seen and how many times. The same error again adds to
//! its count and moves its line to the top; it never makes a second line.
//! Nothing is written to disk and nothing leaves the window unless the owner
//! copies it. At most `LIMIT` lines are kept, the oldest go first.

use crate::ui::{App, LogRow};
use slint::{Model, ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// How many distinct errors one session keeps.
pub(crate) const LIMIT: usize = 200;
/// The longest text kept for one error, in characters.
const LONGEST: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub source: String,
    pub text: String,
    pub first: u64,
    pub last: u64,
    pub count: u32,
}

#[derive(Default)]
pub(crate) struct Log {
    /// oldest first
    lines: Vec<Line>,
}

/// One line of words: runs of spaces and line breaks become one space, and
/// a very long text is cut.
fn tidy(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= LONGEST { return joined; }
    let mut cut: String = joined.chars().take(LONGEST).collect();
    cut.push('…');
    cut
}

impl Log {
    /// Notes an error. `false`: nothing to note (no words).
    pub(crate) fn note(&mut self, now: u64, source: &str, text: &str) -> bool {
        let source = tidy(source);
        let text = tidy(text);
        if text.is_empty() { return false; }
        if let Some(at) = self.lines.iter().position(|line| line.source == source && line.text == text) {
            let mut line = self.lines.remove(at);
            line.count = line.count.saturating_add(1);
            line.last = now.max(line.last);
            self.lines.push(line);
        } else {
            self.lines.push(Line { source, text, first: now, last: now, count: 1 });
            if self.lines.len() > LIMIT { self.lines.remove(0); }
        }
        true
    }

    /// Newest first.
    pub(crate) fn newest(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().rev()
    }

    pub(crate) fn len(&self) -> usize { self.lines.len() }
}

fn time(at: u64) -> String {
    format!("{:02}:{:02}:{:02}", at / 3600 % 24, at / 60 % 60, at % 60)
}

fn when(line: &Line) -> String {
    if line.count > 1 && line.last != line.first {
        format!("{} {}–{} UTC", crate::live::civil_date(line.first), time(line.first), time(line.last))
    } else {
        format!("{} {} UTC", crate::live::civil_date(line.last), time(line.last))
    }
}

/// The log as text to copy: the version, then one line for each error.
pub(crate) fn text(log: &Log) -> String {
    if log.len() == 0 { return String::new(); }
    let mut out = format!("GrinSight {}\n", crate::APP_VERSION);
    for line in log.newest() {
        let times = if line.count > 1 { format!(" ×{}", line.count) } else { String::new() };
        out.push_str(&format!("{}{} · {}: {}\n", when(line), times, line.source, line.text));
    }
    out
}

thread_local! {
    static LOG: RefCell<Log> = RefCell::new(Log::default());
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn show(app: &App, log: &Log) {
    let rows: Vec<LogRow> = log.newest().map(|line| LogRow {
        when: when(line).into(),
        source: line.source.as_str().into(), peers: Default::default(),
        text: line.text.as_str().into(),
        count: i32::try_from(line.count).unwrap_or(i32::MAX),
    }).collect();
    app.set_problem_log_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
    app.set_problem_log_text(text(log).into());
}

/// Drop both the source buffers and the rows already handed to the window.
pub(crate) fn clear_session(app: &App) {
    LOG.with_borrow_mut(|log| *log = Log::default());
    show(app, &Log::default());
    app.global::<crate::ui::BearJournal>().invoke_clear_session();
}

/// Notes an error of the window and shows the log.
pub(crate) fn note(app: &App, source: &str, text: &str) {
    LOG.with_borrow_mut(|log| {
        if log.note(now(), source, text) { show(app, log); }
    });
}

// Network history belongs to this window and is discarded on lock. Only
// the explicit file export may append validated P2P addresses. Copy stays masked.
fn network_view(app: &App, filter: i32) {
    let log = app.global::<crate::ui::BearJournal>();
    let rows: Vec<_> = log.get_history().iter().filter(|r| match filter {
        1 => r.count & 1 != 0,
        2 => r.count & 2 != 0,
        3 => r.count & 4 != 0,
        _ => true,
    }).collect();
    let text = rows.iter().map(|r| format!("{}  {}  {}\n", r.when, r.source, r.text)).collect::<String>();
    let detailed = rows.iter().map(|r| {
        let suffix = if r.peers.is_empty() { String::new() } else { format!("  P2P [{}]", r.peers) };
        format!("{}  {}  {}{suffix}
", r.when, r.source, r.text)
    }).collect::<String>();
    log.set_filter(filter);
    log.set_export_text(detailed.into());
    log.set_text(text.into());
    log.set_rows(crate::model(rows));
}

// Deduplicate against the last transition of each service, even when
// another service changed between two samples.
struct NetworkBatch {
    history: ModelRc<LogRow>,
    at: u64,
    added: Vec<LogRow>,
}

impl NetworkBatch {
    fn new(app: &App) -> Self {
        Self {
            history: app.global::<crate::ui::BearJournal>().get_history(),
            at: now(),
            added: Vec::new(),
        }
    }

    fn record(&mut self, source: &str, label: &str, suffix: &str, flags: i32) {
        self.record_with_peers(source, label, suffix, flags, "");
    }

    fn record_with_peers(&mut self, source: &str, label: &str, suffix: &str, flags: i32, peers: &str) {
        let text = format!("{label}{suffix}");
        if self.history.iter().find(|r| r.source.as_str() == source)
            .is_some_and(|r| r.text.as_str() == text && r.count == flags && r.peers.as_str() == peers) { return; }
        self.added.push(LogRow {
            when: format!("{} {} UTC", crate::live::civil_date(self.at), time(self.at)).into(),
            source: source.into(), text: text.into(), count: flags, peers: peers.into(),
        });
    }

    fn push(&mut self, source: &str, tone: i32, category: i32, suffix: &str) {
        self.push_with_peers(source, tone, category, suffix, "");
    }

    fn push_with_peers(&mut self, source: &str, tone: i32, category: i32, suffix: &str, peers: &str) {
        use crate::tr;
        let label = match tone {
            1 => tr("Ready", "Готово"),
            2 => tr("Unavailable", "Недоступно"),
            3 => tr("In progress", "В процессе"),
            -1 => tr("Off", "Выключено"),
            _ => return,
        };
        self.record_with_peers(source, label, suffix, category | if tone == 2 { 4 } else { 0 }, peers);
    }

    fn peers(&mut self, source: &str, peers: &crate::sync::PeerDiscovery) {
        use crate::sync::PeerFailure;
        use crate::{fill, tr};
        let route = if peers.tor { "Tor" } else { "Direct" };
        // The worker sorts addresses. Repeated polls of the same set do not
        // contribute new rows when the pool of unconnected candidates grows.
        let addresses = peers.addresses.join(", ");
        let ready = peers.connected > 0;
        if ready && self.history.iter().find(|r| r.source.as_str() == source)
            .is_some_and(|r| r.text.starts_with(tr("Ready", "Готово")) && r.text.ends_with(route) && r.peers.as_str() == addresses) {
            return;
        }
        let count = fill(tr("Connected {} of {} known peers", "Подключено {} из {} известных пиров"),
            &[&peers.connected.to_string(), &peers.known.to_string()]);
        let reason = if ready { None } else { peers.last_failure };
        let detail = match reason {
            Some(PeerFailure::Dns) if peers.known > 0 => "DNS",
            Some(PeerFailure::Dns) => tr("no node address is known: the names of the network's nodes did not resolve", "адреса нод неизвестны: имена нод сети не нашлись"),
            Some(PeerFailure::Timeout) => tr("Connection timed out", "Истекло время подключения"),
            Some(PeerFailure::Refused) => tr("Connection refused", "Узел отклонил подключение"),
            Some(PeerFailure::Unreachable) => tr("Network unreachable", "Сеть недоступна"),
            Some(PeerFailure::Transport) => tr("Transport error", "Ошибка транспорта"),
            Some(PeerFailure::Handshake) => tr("Grin handshake failed", "Не удалось согласовать соединение с узлом Grin"),
            None if !ready && peers.resolving && peers.known == 0 => "DNS",
            None if !ready && peers.pending > 0 => "P2P",
            None => "",
        };
        let label = if detail.is_empty() { count } else { format!("{count} · {detail}") };
        let tone = if ready { 1 } else if reason.is_some() { 2 } else { 3 };
        self.push_with_peers(source, tone, 1, &format!(" · {label} · {route}"), &addresses);
    }

    fn finish(self, app: &App) {
        if self.added.is_empty() { return; }
        let log = app.global::<crate::ui::BearJournal>();
        log.set_history(crate::model(self.added.into_iter().rev().chain(self.history.iter()).take(120).collect()));
        network_view(app, log.get_filter());
    }
}

// Called on completion only. Rows can also contain historical setup
// receipts or edits, neither of which is a measurement in this session.
pub(crate) fn wss(app: &App, passed: usize, tested: usize) {
    if !matches!(app.get_page(), 1 | 4 | 5) { return; }
    let mut batch = NetworkBatch::new(app);
    let suffix = if tested > 0 { format!(" · {passed}/{tested}") } else { String::new() };
    batch.push("Nostr · WSS", if tested > 0 && passed == tested { 1 } else { 2 }, 2, &suffix);
    batch.finish(app);
}

pub(crate) fn observe_network(app: &App, facts: &crate::sync::Facts) {
    use crate::tr;
    use crate::ui::{Lamps, ModuleHealth};
    if !matches!(app.get_page(), 1 | 4 | 5) { return; }
    let lamps = app.global::<Lamps>();
    let mut batch = NetworkBatch::new(app);
    batch.push("Tor", if facts.tor_off { -1 } else { lamps.get_tor_tone() }, 2, "");
    let route = match lamps.get_nostr_route().as_str() {
        "direct" => " · Direct", "tor" => " · Tor", "socks5" => " · SOCKS5", _ => "",
    };
    batch.push("Nostr", if facts.nostr_off { -1 } else { lamps.get_nostr_tone() }, 2, route);
    batch.push(tr("Address payments", "Платежи по адресу"), if facts.tor_off { -1 } else { app.get_addr_tone() }, 2, "");
    let market = app.global::<crate::ui::Marketplace>();
    let suffix = |route: &str| match route { "direct" => " · Direct", "tor" => " · Tor", _ => "" };
    // Reuse exactly the map's fixed labels. A ready child process alone
    // says nothing about the latest feed or the available markets.
    let health = app.global::<ModuleHealth>();
    if market.get_board_available() || market.get_board_enabled()
        || batch.history.iter().any(|row| row.source == "Nostr · NIP-99")
    {
        let enabled = market.get_board_enabled();
        let problem = enabled && (health.get_board_trouble() || market.get_board_phase() == "unavailable");
        batch.record("Nostr · NIP-99", &health.get_board(),
            if enabled { suffix(&market.get_board_route()) } else { "" }, if problem { 6 } else { 2 });
    }
    if market.get_exchange_available() || market.get_exchange_enabled()
        || batch.history.iter().any(|row| row.source == "OrkoSwap")
    {
        let enabled = market.get_exchange_enabled();
        let problem = enabled && (health.get_exchange_trouble() || market.get_exchange_phase() == "unavailable");
        batch.record("OrkoSwap", &health.get_exchange(),
            if enabled { suffix(&market.get_exchange_route()) } else { "" }, if problem { 6 } else { 2 });
    }
    let mail = app.global::<crate::ui::Glaux>();
    if mail.get_known() {
        let problem = !mail.get_problem().is_empty();
        if !mail.get_enabled() || app.global::<crate::ui::ConnectionCheck>().get_glaux_paused() {
            batch.push("GlauxMail", -1, 2, "");
        } else if problem || mail.get_i2p_ready() {
            // Only the fixed translated status belongs in the log, never the diagnostic.
            batch.record("GlauxMail", &mail.get_i2p_status(), "", if problem { 6 } else { 2 });
        } else {
            let state = if mail.get_route() == "i2p" && mail.get_i2p_state() == "starting" { 3 }
                else if mail.get_route() == "i2p" { 2 }
                else if !mail.get_advertise().is_empty() || mail.get_punch() == "ready" { 1 } else { 3 };
            batch.push("GlauxMail", state, 2, "");
        }
    }
    let nodes = tr("Nodes", "Ноды");
    if let Some(peers) = &facts.peer_discovery {
        batch.peers(nodes, peers);
    }
    for stage in app.get_sync_stages().iter() {
        // Older cores only supply a negative Nodes stage. A missing stage
        // cannot prove that a P2P connection has been established.
        if facts.peer_discovery.is_some() && stage.label.as_str() == nodes { continue; }
        // Never copy stage.value or a raw diagnostic, even with addresses visible.
        let suffix = if stage.label.as_str() == tr("Tip", "Вершина") && stage.tone == 2 {
            crate::sync::tip_log_reason(facts).map(|reason| format!(" · {reason}"))
        } else { None };
        batch.push(stage.label.as_str(), stage.tone, 1, suffix.as_deref().unwrap_or(""));
    }
    batch.finish(app);
}

pub(crate) fn wire(app: &App) {
    let weak = app.as_weak();
    app.global::<crate::ui::BearJournal>().on_select(move |filter| {
        if let Some(app) = weak.upgrade() { network_view(&app, filter); }
    });
    let weak = app.as_weak();
    app.on_log_note(move |source, text| {
        if let Some(app) = weak.upgrade() { note(&app, &source, &text); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "layout-audit")]
    #[test]
    fn network_log_uses_loaded_data_and_completed_wss_checks() -> Result<(), Box<dyn std::error::Error>> {
        if !crate::package01_tests::in_layout_test_process("event_log::tests::network_log_uses_loaded_data_and_completed_wss_checks")? {
            return Ok(());
        }
        use crate::ui::{BearJournal, BearRelay, BearTransport, Marketplace};
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(surface)))?;
        let app = App::new()?;
        app.set_page(1);
        crate::set_language(&app, "en");
        let facts = crate::sync::Facts::default();
        let journal = app.global::<BearJournal>();
        let market = app.global::<Marketplace>();
        let latest = |service: &str| journal.get_history().iter()
            .find(|row| row.source.as_str() == service).map(|row| row.text.to_string()).unwrap_or_default();

        market.set_board_enabled(true);
        market.set_board_available(true);
        market.set_board_phase("ready".into());
        market.set_feed_state("unavailable".into());
        market.set_exchange_enabled(true);
        market.set_exchange_available(true);
        market.set_exchange_ready(true);
        market.set_exchange_phase("ready".into());
        app.global::<BearTransport>().set_relays(crate::model(vec![BearRelay {
            state: 2, enabled: true, url: "wss://private.example".into(), ..Default::default()
        }]));
        observe_network(&app, &facts);
        assert_eq!(latest("Nostr · NIP-99"), "Check status");
        assert_eq!(latest("OrkoSwap"), "Service ready");
        assert_eq!(latest("Nostr · WSS"), "");
        market.set_feed_state("ready".into());
        market.set_quotes(crate::model(vec![crate::ui::ExchangeQuote::default()]));
        observe_network(&app, &facts);
        assert_eq!(latest("Nostr · NIP-99"), "Feed loaded");
        assert_eq!(latest("OrkoSwap"), "Markets loaded");
        market.set_board_enabled(false);
        market.set_exchange_enabled(false);
        observe_network(&app, &facts);
        assert_eq!(latest("Nostr · NIP-99"), "Off");
        assert_eq!(latest("OrkoSwap"), "Off");

        let mail = app.global::<crate::ui::Glaux>();
        mail.set_known(true);
        mail.set_enabled(true);
        mail.set_i2p_state("ready".into());
        mail.set_i2p("private.example".into());
        mail.set_punch("ready".into());
        for route in ["i2p", "auto", "direct"] {
            mail.set_route(route.into());
            observe_network(&app, &facts);
            assert_eq!(latest("GlauxMail"), if route == "direct" { "Ready" } else { "Listening" });
            mail.set_problem("private.example".into());
            observe_network(&app, &facts);
            assert_eq!(latest("GlauxMail"), "Check status");
            assert_eq!(journal.get_history().iter().find(|row| row.source == "GlauxMail").map(|r| r.count), Some(6));
            mail.set_problem("".into());
        }
        mail.set_enabled(false);
        observe_network(&app, &facts);
        assert_eq!(latest("GlauxMail"), "Off");

        wss(&app, 2, 2);
        assert_eq!(latest("Nostr · WSS"), "Ready · 2/2");
        wss(&app, 1, 2);
        assert_eq!(latest("Nostr · WSS"), "Unavailable · 1/2");
        wss(&app, 0, 0);
        assert_eq!(latest("Nostr · WSS"), "Unavailable");
        let count = journal.get_history().row_count();
        wss(&app, 0, 0);
        observe_network(&app, &facts);
        assert_eq!(journal.get_history().row_count(), count);
        network_view(&app, 3);
        assert!(!journal.get_text().contains("private.example"));
        assert!(journal.get_text().contains("Nostr · WSS  Unavailable"));
        assert!(!journal.get_text().contains("Nostr · WSS  Ready"));

        // Old cores only report failures. An absent stage cannot imply success.
        app.set_sync_stages(crate::model(vec![crate::ui::SyncRow {
            label: "Nodes".into(), value: "private.example".into(), tone: 2,
        }]));
        observe_network(&app, &facts);
        app.set_sync_stages(crate::model(Vec::new()));
        observe_network(&app, &facts);
        assert_eq!(latest("Nodes"), "Unavailable");

        let mut facts = facts;
        let mut peers = serde_json::json!({
            "connected":0, "known":4, "pending":0, "resolving":false,
            "tor":false, "last_failure":"timeout"
        });
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert!(latest("Nodes").contains("Connection timed out"));
        network_view(&app, 3);
        assert!(journal.get_text().contains("Connection timed out"));

        peers["last_failure"] = serde_json::json!("private.example");
        peers["pending"] = serde_json::json!(1);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert!(latest("Nodes").starts_with("In progress"));

        // An actual connection must clear the transient status even on the
        // same route. Subsequent fluctuations should not flood the export.
        peers["connected"] = serde_json::json!(1);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert_eq!(latest("Nodes"), "Ready · Connected 1 of 4 known peers · Direct");
        let node_rows = || journal.get_history().iter().filter(|row| row.source.as_str() == "Nodes").count();
        for page in [4, 5] {
            let before = node_rows();
            app.set_page(page);
            for connected in [0, 1] {
                peers["connected"] = serde_json::json!(connected);
                facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
                observe_network(&app, &facts);
                observe_network(&app, &facts);
            }
            app.set_page(1);
            observe_network(&app, &facts);
            assert_eq!(node_rows(), before.saturating_add(2));
        }
        let count = journal.get_history().row_count();
        peers["connected"] = serde_json::json!(2);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert_eq!(journal.get_history().row_count(), count);
        peers["tor"] = serde_json::json!(true);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert_eq!(latest("Nodes"), "Ready · Connected 2 of 4 known peers · Tor");
        app.set_sync_stages(crate::model(vec![crate::ui::SyncRow {
            label: "Tip".into(), value: "private.example".into(), tone: 2,
        }]));
        facts.chain.phase = "ready".into();
        facts.selected_height = None;
        facts.chain.problem = "public nodes did not confirm the tip (2 answered, 3 needed, 1 named it)".into();
        observe_network(&app, &facts);
        assert!(latest("Tip").contains("2 answered, 3 needed, 1 named it"));
        facts.chain.problem = "public node private.example: no tip is confirmed".into();
        observe_network(&app, &facts);
        assert_eq!(latest("Tip"), "Unavailable");
        network_view(&app, 1);
        assert!(journal.get_include_peers());
        peers["addresses"] = serde_json::json!(["192.0.2.1:3414","[2001:db8::9]:3414"]);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert!(journal.get_export_text().contains("192.0.2.1:3414, [2001:db8::9]:3414"));
        assert!(!journal.get_text().contains("192.0.2.1"));
        peers["addresses"] = serde_json::json!(["private.example","192.0.2.1:3414\nsecret"]);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        peers["connected"] = serde_json::json!(0);
        peers["last_failure"] = serde_json::json!("timeout");
        peers["failed_address"] = serde_json::json!("192.0.2.2:3414");
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        let exported = crate::export::prepare("network", &journal.get_export_text()).ok_or("network export")?;
        let text = std::str::from_utf8(&exported.bytes)?;
        assert!(text.contains("192.0.2.2:3414") && text.contains("[2001:db8::9]:3414"));
        assert!(!text.contains("private.example") && !text.contains("secret"));
        network_view(&app, 3);
        assert!(journal.get_export_text().contains("192.0.2.2:3414"));
        assert!(!journal.get_export_text().contains("[2001:db8::9]:3414"));
        network_view(&app, 1);
        assert!(!journal.get_text().contains("private.example"));
        app.set_page(0);
        let before = node_rows();
        peers["connected"] = serde_json::json!(1);
        facts.peer_discovery = crate::sync::PeerDiscovery::read(&peers);
        observe_network(&app, &facts);
        assert_eq!(node_rows(), before);
        wss(&app, 2, 2);
        assert_ne!(latest("Nostr · WSS"), "Ready · 2/2");
        Ok(())
    }

    /// The same error again is one line with a count, newest on top; the
    /// same words from another place are another line.
    #[test]
    fn the_same_error_counts_and_never_floods() {
        let mut log = Log::default();
        for at in 0..99 {
            assert!(log.note(100 + at, "Exchange", "  The exchange is unavailable\n right now "));
        }
        assert!(log.note(300, "Board", "The exchange is unavailable right now"));
        assert!(!log.note(301, "Board", "   "));
        assert_eq!(log.len(), 2);
        let lines: Vec<(String, String, u32, u64, u64)> = log.newest()
            .map(|l| (l.source.clone(), l.text.clone(), l.count, l.first, l.last)).collect();
        assert_eq!(lines, [
            ("Board".to_string(), "The exchange is unavailable right now".to_string(), 1, 300, 300),
            ("Exchange".to_string(), "The exchange is unavailable right now".to_string(), 99, 100, 198),
        ]);
        // it happens again: back on top, still one line
        log.note(400, "Exchange", "The exchange is unavailable right now");
        assert_eq!(log.newest().next().map(|l| (l.source.as_str(), l.count)), Some(("Exchange", 100)));
        let copied = text(&log);
        assert_eq!(copied.lines().count(), 3, "{copied}");
        assert!(copied.contains("×100 · Exchange: The exchange is unavailable right now"));
    }

    /// The log keeps the newest distinct errors only, each cut to a line.
    #[test]
    fn the_log_keeps_its_size() {
        let mut log = Log::default();
        for n in 0..(LIMIT + 30) {
            log.note(u64::try_from(n).unwrap_or(0), "Wallet", &format!("error {n}"));
        }
        assert_eq!(log.len(), LIMIT);
        assert_eq!(log.newest().last().map(|l| l.text.clone()), Some("error 30".to_string()));
        log.note(1, "Wallet", &"x".repeat(2000));
        assert_eq!(log.newest().next().map(|l| l.text.chars().count()), Some(LONGEST + 1));
    }
}
