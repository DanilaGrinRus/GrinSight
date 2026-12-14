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
        source: line.source.as_str().into(),
        text: line.text.as_str().into(),
        count: i32::try_from(line.count).unwrap_or(i32::MAX),
    }).collect();
    app.set_problem_log_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
    app.set_problem_log_text(text(log).into());
}

/// Notes an error of the window and shows the log.
pub(crate) fn note(app: &App, source: &str, text: &str) {
    LOG.with_borrow_mut(|log| {
        if log.note(now(), source, text) { show(app, log); }
    });
}

// Network history belongs to this window and is discarded on lock. Only
// static labels, enumerated states and numeric counters cross the export boundary.
fn network_view(app: &App, filter: i32) {
    let log = app.global::<crate::ui::BearJournal>();
    let rows: Vec<_> = log.get_history().iter().filter(|r| match filter {
        1 => r.count & 1 != 0,
        2 => r.count & 2 != 0,
        3 => r.count & 4 != 0,
        _ => true,
    }).collect();
    let text = rows.iter().map(|r| format!("{}  {}  {}\n", r.when, r.source, r.text)).collect::<String>();
    log.set_filter(filter);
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
        let text = format!("{label}{suffix}");
        if self.history.iter().find(|r| r.source.as_str() == source)
            .is_some_and(|r| r.text.as_str() == text && r.count == flags) { return; }
        self.added.push(LogRow {
            when: format!("{} {} UTC", crate::live::civil_date(self.at), time(self.at)).into(),
            source: source.into(), text: text.into(), count: flags,
        });
    }

    fn push(&mut self, source: &str, tone: i32, category: i32, suffix: &str) {
        use crate::tr;
        let label = match tone {
            1 => tr("Ready", "Готово"),
            2 => tr("Unavailable", "Недоступно"),
            3 => tr("In progress", "В процессе"),
            -1 => tr("Off", "Выключено"),
            _ => return,
        };
        self.record(source, label, suffix, category | if tone == 2 { 4 } else { 0 });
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
    if app.get_page() != 1 { return; }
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
        let state = if !mail.get_enabled() || app.global::<crate::ui::ConnectionCheck>().get_route_profile() == 1 { -1 }
            else if !mail.get_problem().is_empty() { 2 }
            else if !mail.get_advertise().is_empty() || mail.get_punch() == "ready" { 1 } else { 3 };
        batch.push("GlauxMail", state, 2, "");
    }
    for stage in app.get_sync_stages().iter() {
        // The stage label is localised by sync::stages. Never copy its value
        // or a diagnostic from the process, even while addresses are visible.
        batch.push(stage.label.as_str(), stage.tone, 1, "");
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
        app.set_page(0);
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
