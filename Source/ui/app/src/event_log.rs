//! 0.5.1G: the window's log of errors for this session, "Logs" in Problems.
//!
//! One line for each distinct error: where it came from, its words, when it
//! was first and last seen and how many times. The same error again adds to
//! its count and moves its line to the top; it never makes a second line.
//! Nothing is written to disk and nothing leaves the window unless the owner
//! copies it. At most `LIMIT` lines are kept, the oldest go first.

use crate::ui::{App, LogRow};
use slint::{ComponentHandle, ModelRc, VecModel};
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

pub(crate) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_log_note(move |source, text| {
        if let Some(app) = weak.upgrade() { note(&app, &source, &text); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
