//! The debug log of GrinSight, one switch per part of the program.
//!
//! Off unless `GRINSIGHT_LOG` says otherwise, so a program that nobody asked
//! to log writes nothing and behaves as before. The value names parts and the
//! level each logs at, separated by commas:
//!
//! ```text
//! GRINSIGHT_LOG=chain=debug,tor=info      two parts
//! GRINSIGHT_LOG=all=info,bridge=trace      every part at info, the bridge at trace
//! GRINSIGHT_LOG=debug                      every part at debug
//! ```
//!
//! Parts: `chain`, `wallet`, `bridge`, `host`, `nostr`, `tor`, `onion`, `ui`.
//! Levels, quietest first: `error`, `warn`, `info`, `debug`, `trace`; `off`
//! turns a part off again. A name this crate does not know is ignored.
//!
//! Each process writes its own file into `GRINSIGHT_LOG_DIR`, or into
//! `GrinSight-logs` in the system's temporary folder: `<program>-<date>-<pid>.log`,
//! one line per record, `HH:MM:SS.mmm part level text` in UTC. A file stops at
//! `MAX_BYTES` with a line that says so.
//!
//! The wallet's processes start each other with an empty environment; the
//! names in [`PASS_ON`] are the only ones handed on, and only when set.
//!
//! What is written is what the caller passes. **Never a secret**: no words,
//! passwords, keys, slates, addresses of the owner's contacts or message text;
//! method names, error names, heights, counts and durations are what belongs here.

#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// The variables a parent hands on to the processes it starts.
pub const PASS_ON: [&str; 2] = ["GRINSIGHT_LOG", "GRINSIGHT_LOG_DIR"];
/// The largest file one process writes.
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The longest text of one record, in characters.
const LONGEST: usize = 2000;

/// A part of the program, with a switch of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The chain process: nodes, headers, the state, blocks.
    Chain,
    /// The payment core: the journal and what changes it.
    Wallet,
    /// The bridge: the `paycore.*` methods and delivery.
    Bridge,
    /// The wallet process: its JSON-RPC lines and the processes it starts.
    Host,
    /// Messages over Nostr.
    Nostr,
    /// The Tor clients.
    Tor,
    /// Payments to and from a Grin address through Tor.
    Onion,
    /// The window.
    Ui,
}

const PARTS: [(Part, &str); 8] = [
    (Part::Chain, "chain"),
    (Part::Wallet, "wallet"),
    (Part::Bridge, "bridge"),
    (Part::Host, "host"),
    (Part::Nostr, "nostr"),
    (Part::Tor, "tor"),
    (Part::Onion, "onion"),
    (Part::Ui, "ui"),
];

impl Part {
    /// The name used in `GRINSIGHT_LOG` and in the file.
    pub fn name(self) -> &'static str {
        PARTS.iter().find(|(part, _)| *part == self).map_or("?", |(_, name)| name)
    }
    fn index(self) -> usize {
        PARTS.iter().position(|(part, _)| *part == self).unwrap_or(0)
    }
}

/// How much a record matters; a part set to a level writes that level and
/// every quieter one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Something failed.
    Error = 1,
    /// Something went wrong and was dealt with.
    Warn = 2,
    /// What happened, once per event a person would care about.
    Info = 3,
    /// What a developer needs to follow one part.
    Debug = 4,
    /// Everything, including each call.
    Trace = 5,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
            Level::Trace => "trace",
        }
    }
}

fn level_of(word: &str) -> Option<u8> {
    match word.trim().to_ascii_lowercase().as_str() {
        "off" => Some(0),
        "error" => Some(1),
        "warn" => Some(2),
        "info" => Some(3),
        "debug" => Some(4),
        "trace" => Some(5),
        _ => None,
    }
}

/// What `GRINSIGHT_LOG` asks for: the highest level of each part, 0 = off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Switches([u8; 8]);

impl Switches {
    /// Read a value of `GRINSIGHT_LOG`; whatever it cannot read is left off.
    pub fn parse(value: &str) -> Switches {
        let mut levels = [0u8; 8];
        for item in value.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (name, level) = match item.split_once('=') {
                Some((name, level)) => (name.trim().to_ascii_lowercase(), level_of(level)),
                None => ("all".to_string(), level_of(item)),
            };
            let Some(level) = level else { continue };
            if name == "all" || name == "*" {
                levels = [level; 8];
            } else if let Some((part, _)) = PARTS.iter().find(|(_, known)| *known == name) {
                if let Some(slot) = levels.get_mut(part.index()) {
                    *slot = level;
                }
            }
        }
        Switches(levels)
    }
    /// Whether `part` writes records of `level`.
    pub fn allows(&self, part: Part, level: Level) -> bool {
        self.0.get(part.index()).is_some_and(|highest| (level as u8) <= *highest)
    }
    fn any(&self) -> bool {
        self.0.iter().any(|level| *level > 0)
    }
}

struct Sink {
    file: Option<File>,
    written: u64,
    full: bool,
}

struct Log {
    switches: Switches,
    sink: Mutex<Sink>,
}

static LOG: OnceLock<Log> = OnceLock::new();

fn log() -> &'static Log {
    LOG.get_or_init(|| {
        let switches = std::env::var("GRINSIGHT_LOG").map(|value| Switches::parse(&value)).unwrap_or_default();
        Log { switches, sink: Mutex::new(Sink { file: None, written: 0, full: false }) }
    })
}

/// Whether a record of `part` at `level` would be written. Cheap: the
/// [`dlog!`] macro asks this before it formats anything.
pub fn enabled(part: Part, level: Level) -> bool {
    log().switches.allows(part, level)
}

/// Whether any part logs at all.
pub fn active() -> bool {
    log().switches.any()
}

/// The pairs of [`PASS_ON`] that are set here, to hand to a child process.
pub fn pass_on() -> Vec<(&'static str, std::ffi::OsString)> {
    PASS_ON.iter().filter_map(|name| std::env::var_os(name).map(|value| (*name, value))).collect()
}

fn folder() -> PathBuf {
    match std::env::var_os("GRINSIGHT_LOG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => std::env::temp_dir().join("GrinSight-logs"),
    }
}

fn program() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_stem().map(|stem| stem.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "grinsight".to_string())
}

/// Civil date and time (UTC) of a moment in seconds since 1970.
// The operands are days since 1970 and the fixed constants of the
// algorithm: none of these operations can overflow an i64.
#[allow(clippy::arithmetic_side_effects)]
fn civil(secs: u64) -> (i64, u32, u32, u64, u64, u64) {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rest = secs % 86_400;
    // Howard Hinnant's days-from-civil, inverted
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe.saturating_add(era.saturating_mul(400)).saturating_add(i64::from(month <= 2));
    (year, month, day, rest / 3600, rest % 3600 / 60, rest % 60)
}

fn open(sink: &mut Sink) {
    if sink.file.is_some() {
        return;
    }
    let dir = folder();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (year, month, day, ..) = civil(now);
    let name = format!("{}-{year:04}{month:02}{day:02}-{}.log", program(), std::process::id());
    sink.file = OpenOptions::new().create(true).append(true).open(dir.join(name)).ok();
}

/// Characters that are never drawn: they change direction, hide, join, tag
/// or break text. The list of `fly-safe-display` and the two line
/// separators; a test holds it to that list.
fn never_drawn(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffc}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e007f}'
        | '\u{0600}'..='\u{0605}' | '\u{06dd}' | '\u{08e2}' | '\u{110bd}'
        | '\u{13430}'..='\u{1343f}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d159}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{e0100}'..='\u{e01ef}')
}

/// Keep one physical and visual line even if a dependency returns terminal
/// escapes or text-direction controls in an error. Callers still omit secrets.
fn record_text(value: &str) -> String {
    let mut chars = value.chars();
    let mut text: String = chars.by_ref().take(LONGEST).map(|c| {
        if c.is_control() || never_drawn(c) {
            ' '
        } else {
            c
        }
    }).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

/// Write one record. Use [`dlog!`], which checks [`enabled`] first.
pub fn write(part: Part, level: Level, args: fmt::Arguments<'_>) {
    if !enabled(part, level) {
        return;
    }
    let text = record_text(&args.to_string());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (_, _, _, hour, minute, second) = civil(now.as_secs());
    let line = format!(
        "{hour:02}:{minute:02}:{second:02}.{:03} {} {} {text}\n",
        now.subsec_millis(),
        part.name(),
        level.name()
    );
    let Ok(mut sink) = log().sink.lock() else { return };
    if sink.full {
        return;
    }
    open(&mut sink);
    let size = u64::try_from(line.len()).unwrap_or(u64::MAX);
    let over = sink.written.saturating_add(size) > MAX_BYTES;
    let Some(file) = sink.file.as_mut() else { return };
    let written = if over {
        let _ = file.write_all(b"-- the log reached its size limit; nothing more is written --\n");
        None
    } else {
        file.write_all(line.as_bytes()).ok().map(|_| size)
    };
    match written {
        Some(size) => sink.written = sink.written.saturating_add(size),
        None => sink.full = over,
    }
}

/// `dlog!(Chain, Debug, "connected to {} in {} ms", peer, ms)`: one record of
/// a part at a level, formatted only if that part logs at that level.
#[macro_export]
macro_rules! dlog {
    ($part:ident, $level:ident, $($arg:tt)+) => {
        if $crate::enabled($crate::Part::$part, $crate::Level::$level) {
            $crate::write($crate::Part::$part, $crate::Level::$level, format_args!($($arg)+));
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_never_interpret_terminal_or_direction_controls() {
        assert_eq!(record_text("узел\x1b[31m\r\nсбой\u{9b}"), "узел [31m  сбой ");
        for c in ['\0', '\t', '\u{7f}', '\u{85}', '\u{61c}', '\u{200f}', '\u{2028}',
                  '\u{2029}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{feff}'] {
            assert_eq!(record_text(&format!("a{c}b")), "a b");
        }
    }

    // Task 0.5.4A, item 18: the log is held to the list of characters that
    // are never drawn of `fly-safe-display`, without depending on it.
    #[test]
    fn records_keep_no_character_that_is_never_drawn() {
        const TABLE: &[(u32, u32)] = include!("../../ui/safe-display/src/invisible_table.rs");
        let codes = TABLE.iter().flat_map(|&(first, last)| first..=last).chain([0x2028, 0x2029]);
        for c in codes.filter_map(char::from_u32) {
            assert_eq!(record_text(&format!("a{c}b")), "a b", "U+{:04X}", u32::from(c));
        }
        // what people write stays as written
        for text in ["Grüße, café", "Привет", "日本語 한국어", "مرحبا שלום", "grin1qqexample tgrin1 npub1"] {
            assert_eq!(record_text(text), text);
        }
    }

    #[test]
    fn record_limit_counts_chars_and_marks_only_real_truncation() {
        let full = "Я".repeat(LONGEST);
        assert_eq!(record_text(&full), full);
        assert_eq!(record_text(&format!("{full}a")), format!("{full}…"));
    }

    #[test]
    fn nothing_is_on_unless_asked() {
        let off = Switches::parse("");
        for (part, _) in PARTS {
            assert!(!off.allows(part, Level::Error));
        }
        assert!(!off.any());
    }

    #[test]
    fn parts_and_levels_are_read() {
        let s = Switches::parse("chain=debug, TOR=info,bridge=trace");
        assert!(s.allows(Part::Chain, Level::Debug) && !s.allows(Part::Chain, Level::Trace));
        assert!(s.allows(Part::Tor, Level::Warn) && !s.allows(Part::Tor, Level::Debug));
        assert!(s.allows(Part::Bridge, Level::Trace));
        assert!(!s.allows(Part::Wallet, Level::Error));
    }

    #[test]
    fn all_and_a_bare_level_set_every_part_and_later_items_win() {
        let s = Switches::parse("all=info,ui=off,wallet=trace");
        assert!(s.allows(Part::Nostr, Level::Info) && !s.allows(Part::Nostr, Level::Debug));
        assert!(!s.allows(Part::Ui, Level::Error));
        assert!(s.allows(Part::Wallet, Level::Trace));
        assert!(Switches::parse("debug").allows(Part::Onion, Level::Debug));
    }

    #[test]
    fn what_cannot_be_read_is_left_off() {
        let s = Switches::parse("chain=loud,nobody=trace,=debug,tor");
        assert!(!s.any());
    }

    #[test]
    fn dates_are_civil_utc() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        // 2026-12-10 05:33:20 UTC
        assert_eq!(civil(1_796_880_800), (2026, 12, 10, 5, 33, 20));
        // 2024-02-29 23:59:59 UTC
        assert_eq!(civil(1_709_251_199), (2024, 2, 29, 23, 59, 59));
    }
}
