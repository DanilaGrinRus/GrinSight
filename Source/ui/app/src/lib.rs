//! The interface of GrinSight (library: the desktop program and the
//! Android app share it).
//!
//! With `--host <fly-paycore-host> --profile <folder> [host options]` it
//! starts the wallet process and shows the real wallet: the password goes to
//! the host, the screens are filled from `paycore.*` answers. Without
//! `--host` a packaged app resolves its bundled host. Text from others, amounts
//! and addresses go through `fly-safe-display` before they reach a screen.
//! The interface holds no keys.
//!
//! Only builds with `--features qa-tools` support `--snapshot` and `--scenario`.
//! `fly-ui --snapshot <folder> [...]` draws every screen in every theme
//! without a window (software renderer) and writes BMP files: for checking
//! the screens on a machine without a display. With `--host` it creates a
//! Testnet profile with a throwaway password in the given profile folder if
//! there is none, opens it and draws what the host says.
#![deny(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use fly_ui_layout as ui;

#[cfg(test)]
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
mod contact_card;
#[cfg(target_os = "android")]
mod contact_card_android;
mod event_log;
mod export;
#[cfg(any(target_os = "android", test))]
mod export_android;
mod files;
mod mobile_visibility;
mod screen_guard;
#[cfg(any(windows, test))]
mod secret_clipboard;
mod wallets;
mod profile_settings;
mod words;
mod book_text;
mod commands;
mod recognise;
#[cfg(test)]
mod keys_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod login_layout_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod onboarding_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod glyphs_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod package01_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod narrow_layout_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod pointer_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod card_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod theme_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod view_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod send_contact_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod marketplace_layout_tests;
mod language;
#[cfg(windows)]
mod alt_codes;
#[cfg(windows)]
mod window_bounds;
#[cfg(not(target_os = "android"))]
mod side_window;
mod last_ui_failure;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod desktop_renderer;
mod live;
mod people_filter;
mod qr;
mod glyphs;
#[cfg(not(any(target_os = "android", target_os = "macos")))]
mod qr_read;
mod release_news;
#[cfg(not(target_os = "android"))]
mod update_download;
#[path = "../../../paycore/host/src/relay_preferences.rs"]
mod relay_preferences;
mod own_nodes;
mod bridge_search;
mod sync;
#[cfg(not(target_os = "android"))]
#[path = "../../../paycore/host/src/app_layout.rs"]
mod app_layout;
mod tor;
mod update_install;
mod updates;

/// app.slint and the parts it was split into in 0.5.3, as one text: for tests
/// that look for what the window's source says.
#[cfg(test)]
pub(crate) const APP_SLINT: &str = concat!(
    include_str!("../ui/app.slint"),
    include_str!("../ui/app-types.slint"),
    include_str!("../ui/app-settings.slint"),
    include_str!("../ui/app-login.slint"),
    include_str!("../ui/app-status.slint"),
    include_str!("../ui/app-cards.slint"),
    include_str!("../ui/app-dashboard.slint"),
);

use fly_safe_display::{foreign_line, NAME_CHARS};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use ui::{App, Device, Problem, Settings, SyncRow, Theme, ThemeName};

pub(crate) use language::tr;

/// `{}` in `template` replaced by `args` in order.
pub(crate) fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len().saturating_add(32));
    let mut args = args.iter();
    for (i, part) in template.split("{}").enumerate() {
        if i > 0 {
            out.push_str(args.next().copied().unwrap_or(""));
        }
        out.push_str(part);
    }
    out
}

thread_local! {
    /// The note on the login screen in both wordings, so a change of
    /// language changes it too.
    static NOTE: std::cell::RefCell<(&'static str, &'static str)> = const { std::cell::RefCell::new(("", "")) };
}

/// The line of the login page is said by someone else from now on.
pub(crate) fn forget_note() { NOTE.with(|n| *n.borrow_mut() = ("", "")); }

/// Puts a note on the login screen in the chosen language.
pub(crate) fn note(app: &App, en: &'static str, ru: &'static str) {
    NOTE.with(|n| *n.borrow_mut() = (en, ru));
    app.set_login_note(tr(en, ru).into());
}

/// «Send directly if Tor fails»: the wallet process gets `--chain-direct-post`.
static DIRECT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_direct(on: bool) {
    DIRECT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The two parts the owner can switch off (O42, K189): Tor - no payments
/// to an address, no messages, transactions straight to the network - and
/// Nostr - no messages and no payments to contacts. Off means the program
/// of that part is not started at all.
static TOR_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NOSTR_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Confirmations after which an incoming payment is called received, as
/// the owner chose (K190); 0: not chosen, the wallet's own number stands.
static CONFIRMATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn set_confirmations(count: u64) {
    CONFIRMATIONS.store(count.min(1000), std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn confirmations() -> u64 {
    CONFIRMATIONS.load(std::sync::atomic::Ordering::Relaxed)
}

/// When the last copy of this wallet that the owner checked was made
/// (the time in the transfer file); 0: none was checked. Kept per wallet by
/// the window; the wallet's file and the transfer file know nothing of it.
static COPY_CHECKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The owner of this wallet was asked once about a copy that renews itself.
pub(crate) static COPY_REMINDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The wallet without a route goes on looking for Tor after a restart.
pub(crate) static TOR_LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_copy_checked(made: u64) {
    COPY_CHECKED.store(made, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn copy_checked() -> u64 {
    COPY_CHECKED.load(std::sync::atomic::Ordering::Relaxed)
}

/// What the window says of the last checked copy. `now` and `made` are
/// seconds; a time ahead of the clock is told as today's.
pub(crate) fn copy_note(made: u64, now: u64) -> String {
    if made == 0 {
        return tr("No copy of this wallet has been checked yet.", "Проверенной копии этого кошелька ещё нет.").to_string();
    }
    let days = (now / 86_400).saturating_sub(made / 86_400);
    let date = live::civil_date(made);
    match days {
        0 => fill(tr("Last checked copy: made {}, today.", "Последняя проверенная копия создана {}, сегодня."), &[&date]),
        _ => fill(tr("Last checked copy: made {}, {} days ago.", "Последняя проверенная копия создана {}, дней назад: {}."), &[&date, &days.to_string()]),
    }
}

/// The block up to which the owner hid the history in the window (O50);
/// 0: nothing is hidden. The wallet's file knows nothing of it.
static HISTORY_HIDDEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn set_history_hidden(through: u64) {
    HISTORY_HIDDEN.store(through, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn history_hidden() -> u64 {
    HISTORY_HIDDEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// K196: the owner's standing word that payments take the wallet's small
/// outputs along. Off until the owner says so.
static GATHER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_gather(on: bool) {
    GATHER.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn gather() -> bool {
    GATHER.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn set_tor_off(off: bool) {
    TOR_OFF.store(off, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn tor_off() -> bool {
    TOR_OFF.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn set_nostr_off(off: bool) {
    NOSTR_OFF.store(off, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn nostr_off() -> bool {
    NOSTR_OFF.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) use fly_ui_rules::launch::chosen_args;

/// The same with the choices as they stand now.
pub(crate) fn args_now(base: &[String]) -> Vec<String> {
    let policy = NetworkPolicy::current();
    chosen_args(base, policy.direct, policy.tor_off, policy.nostr_off)
}

fn direct() -> bool {
    DIRECT.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_language(app: &App, code: &str) {
    let code = language::known(code).unwrap_or("en");
    language::set(code);
    app.global::<Settings>().set_language(code.into());
    app.global::<Settings>().set_font_license(concat!(
        "Onest GrinSight\n", include_str!("../fonts/LICENSE-Onest.txt"),
        "\nWallet CJK\n", include_str!("../fonts/LICENSE-WalletCJK.txt"),
        "\nInter\n", include_str!("../fonts/LICENSE-Inter.txt"),
        "\nDejaVu Sans Mono\n", include_str!("../fonts/LICENSE-DejaVu.txt"),
        "\nTabler Icons · https://github.com/tabler/tabler-icons\n", include_str!("../LICENSE-Tabler.txt"),
    ).into());
    let _ = slint::select_bundled_translation(if code == "en" { "" } else { code });
}

/// Where the language and the theme are kept: `ui.txt` next to the profile
/// folder (in the portable layout `data\ui.txt`), never inside it.
fn settings_path(args: &Args) -> Option<PathBuf> {
    let at = args.host_args.iter().position(|a| a == "--profile")?;
    let profile = Path::new(args.host_args.get(at.saturating_add(1))?);
    Some(profile.parent()?.join("ui.txt"))
}

fn theme_word(name: ThemeName) -> &'static str {
    match name {
        ThemeName::Instrument => "instrument",
    }
}

// Old spellings stay readable in the settings and in a transfer file. Versions
// up to 0.6.5 skip "forest" and "day" and open in Aurora.
fn saved_tint(word: &str) -> Option<ui::Tint> {
    match fly_ui_rules::launch::tint(word)? {
        "forest" => Some(ui::Tint::Forest),
        "honey" => Some(ui::Tint::Honey),
        "aurora" => Some(ui::Tint::Aurora),
        _ => Some(ui::Tint::Day),
    }
}

fn tint_word(tint: ui::Tint) -> &'static str {
    match tint {
        ui::Tint::Honey => "honey",
        ui::Tint::Aurora => "aurora",
        ui::Tint::Forest => "forest",
        ui::Tint::Day => "day",
    }
}

fn settings_directory(path: &Path) -> &Path {
    path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

fn replace_settings(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind, Write};

    let name = path.file_name().ok_or_else(|| Error::new(ErrorKind::InvalidInput, "settings filename"))?;
    let directory = settings_directory(path);
    std::fs::create_dir_all(directory)?;
    // tempfile uses the extended path for long Windows portable folders.
    let directory = directory.canonicalize()?;
    let mut temp = tempfile::Builder::new().prefix(".ui-").tempfile_in(&directory)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(directory.join(name)).map_err(|e| e.error)?;
    Ok(directory)
}

fn sync_settings_directory(_directory: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(_directory)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
fn save_settings(path: &Path, text: &str) -> std::io::Result<()> {
    sync_settings_directory(&replace_settings(path, text)?)
}

type UiPreferences = std::collections::BTreeMap<&'static str, String>;

/// 1 waiting, 2 people, 3 board, 4 exchange, 7 till, 8 miners; a minus hides it.
/// 5 and 6 were the network center and the card: both have a button of their own.
const DEFAULT_TILES: [i32; 6] = [1, 2, 3, 4, 7, 8];

fn tile_order(s: &str) -> Option<[i32; 6]> {
    let mut seen = Vec::new();
    for word in s.split(',').take(7) {
        let value = word.parse::<i32>().ok()?;
        let id = value.checked_abs()?;
        if !(1..=8).contains(&id) || seen.iter().any(|v: &i32| v.abs() == id) {
            return None;
        }
        // what waits for the owner is always shown; only its place is chosen
        seen.push(if id == 1 { 1 } else { value });
    }
    if seen.len() != 6 { return None; }
    // an order saved before 0.6.5 keeps its places
    seen.retain(|v| !matches!(v.abs(), 5 | 6));
    for id in [7, 8] {
        if !seen.iter().any(|v| v.abs() == id) { seen.push(id); }
    }
    seen.try_into().ok()
}

#[test]
fn tile_order_rejects_missing_duplicate_or_unrecognized_ids() {
    assert_eq!(tile_order("-8,3,2,-1,4,7"), Some([-8,3,2,1,4,7]));
    assert_eq!(tile_order("-6,3,2,-1,4,5"), Some([3,2,1,4,7,8]));
    for invalid in ["1,2", "1,2,3,4,5,6,7", "1,2,3,-2,5,6", "-2147483648,2,3,4,5,6", "0,2,3,4,5,6", "1,2,3,5,7,8", "1,2,3,4,7,9"] {
        assert!(tile_order(invalid).is_none());
    }
}

const UI_FIELDS: &[&str] = &[
    "lang", "theme", "direct", "delivery", "tor", "nostr", "received", "history-hidden", "ip-notice",
    "gather", "requisites", "problems", "tor_blocked", "tor_everything", "inactive_relays", "auto-finalize-contacts",
    "connection_way", "connection_checked", "direct_consent", "direct_no_ask", "direct_launches",
    "other-coins", "till", "miner", "miner-least", "miner-rig", "look", "tint", "screenshots", "first-steps", "welcome", "interface",
    "home-tiles", "first-start", "card-name", "card-name-ask", "board-default", "exchange-default", "compare-new", "notices", "anim",
    "copy-checked", "copy-remind", "tor-looking", "view", "side", "rate", "window", "torsearch", "idle-lock", "bridge_download",
];

/// Persist incomplete setup as the mode, ordered flags and wallet slot.
/// The flag order is part of the on-disk format. Keep it in sync with read_first_start.
fn first_start_word(app: &App) -> Option<String> {
    let onboarding = app.global::<ui::Onboarding>();
    let check = app.global::<ui::ConnectionCheck>();
    if !(onboarding.get_pending() || onboarding.get_key_due()) {
        return None;
    }
    let bit = |on: bool| if on { '1' } else { '0' };
    let mut word = onboarding.get_mode().clamp(0, 3).to_string();
    for on in [onboarding.get_nostr_tor(), onboarding.get_chain_tor(), onboarding.get_bridges(),
        onboarding.get_nostr(), onboarding.get_publish(), onboarding.get_sync_now(),
        onboarding.get_pending(), onboarding.get_key_due(),
        // two windows that opened after the first login; their places stay in the format
        false, false, onboarding.get_redo(), check.get_try_direct(), check.get_try_obfs4(),
        check.get_try_snowflake(), check.get_try_webtunnel(), check.get_try_meek()] {
        word.push(bit(on));
    }
    word.push(':');
    word.push_str(&onboarding.get_for_wallet().to_string());
    Some(word)
}

fn read_first_start(app: &App, word: &str) {
    let onboarding = app.global::<ui::Onboarding>();
    let (word, slot) = match word.split_once(':') {
        Some((word, slot)) => {
            let Some(n) = slot.parse::<u32>().ok().filter(|n| (1..=wallets::MOST).contains(n)) else { return };
            (word, i32::try_from(n).unwrap_or(1))
        }
        None if matches!(word.len(), 10 | 12) => (word, 1),
        None => return,
    };
    // Older profiles store 10 or 12 digits. Mode 3 came with 16 digits, the tick for meek with 17.
    let bytes = word.as_bytes();
    let Some((&mode, flags)) = bytes.split_first() else { return };
    let current = matches!(bytes.len(), 16 | 17);
    if !matches!(bytes.len(), 10 | 12 | 16 | 17) || !flags.iter().all(|c| matches!(c, b'0' | b'1')) {
        return;
    }
    let on = |i: usize| bytes.get(i) == Some(&b'1');
    let mode = match mode {
        // A legacy direct payment choice meant the whole wallet was direct.
        b'2' if !current && !on(1) => 1,
        b'0'..=b'2' => i32::from(mode.saturating_sub(b'0')),
        b'3' if current => 3,
        _ => return,
    };
    onboarding.set_for_wallet(slot);
    onboarding.set_mode(mode);
    onboarding.set_nostr_tor(!current || on(1));
    if current {
        let check = app.global::<ui::ConnectionCheck>();
        check.set_try_direct(on(12));
        check.set_try_obfs4(on(13));
        check.set_try_snowflake(on(14));
        check.set_try_webtunnel(on(15));
        check.set_try_meek(bytes.len() == 16 || on(16));
    }
    onboarding.set_chain_tor(on(2));
    onboarding.set_bridges(on(3));
    onboarding.set_nostr(on(4));
    onboarding.set_publish(on(5));
    onboarding.set_sync_now(current && !onboarding.get_chain() && on(6));
    onboarding.set_pending(on(7));
    onboarding.set_key_due(on(8));
    onboarding.set_redo(on(11));
    onboarding.set_key_quiet(on(8) && !on(5));
}

fn parse_ui_preferences(text: &str) -> UiPreferences {
    text.lines().take(UI_FIELDS.len()).filter_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        let key = UI_FIELDS.iter().copied().find(|known| *known == key)?;
        Some((key, value.to_owned()))
    }).collect()
}

fn lock_ui_preferences(path: &Path) -> std::io::Result<std::fs::File> {
    let directory = settings_directory(path);
    std::fs::create_dir_all(directory)?;
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(directory.join("ui.lock"))?;
    lock.try_lock().map_err(std::io::Error::other)?;
    Ok(lock)
}

fn read_ui_preferences(path: &Path) -> std::io::Result<UiPreferences> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_ui_preferences(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UiPreferences::new()),
        Err(e) => Err(e),
    }
}

fn replace_ui_preferences(path: &Path, values: UiPreferences) -> std::io::Result<PathBuf> {
    use std::fmt::Write;
    let mut text = String::new();
    for (key, value) in values {
        writeln!(&mut text, "{key}={value}").map_err(std::io::Error::other)?;
    }
    replace_settings(path, &text)
}

/// Backups exclude onboarding progress and device-local visibility choices.
const BACKUP_SETTINGS: &[&str] = &[
    "lang", "tint", "interface", "delivery", "auto-finalize-contacts", "requisites",
    "received", "gather", "problems", "other-coins", "card-name", "card-name-ask", "view",
];

/// Reject unknown keys, control characters and out-of-range values before import.
pub(crate) fn backup_setting_ok(line: &str) -> bool {
    line.split_once('=').is_some_and(|(name, value)| BACKUP_SETTINGS.contains(&name)
        && value.chars().count() <= 64 && !value.chars().any(char::is_control)
        && match name {
            "auto-finalize-contacts" | "gather" | "other-coins" | "card-name-ask" => matches!(value, "on" | "off"),
            "delivery" => matches!(value, "hand" | "tor"),
            "received" => value.parse::<u64>().is_ok_and(|n| (1..=1000).contains(&n)),
            "interface" => matches!(value, "instrument" | "flow"),
            "requisites" | "problems" => matches!(value, "collapsed" | "expanded"),
            "view" => matches!(value, "simple" | "detailed"),
            _ => true,
        })
}

/// The view stays out: up to 0.6.5 a copy with a line it does not know is refused whole.
pub(crate) fn backup_settings(app: &App) -> Vec<String> {
    ui_preferences(app).into_iter().filter(|(name, _)| BACKUP_SETTINGS.contains(name) && *name != "view")
        .map(|(name, value)| format!("{name}={value}")).filter(|line| backup_setting_ok(line)).collect()
}

// Import must explicitly replace the chosen values even when this window
// already shows them. Other fields can have been changed by another window.
thread_local! {
    static IMPORT_FIELDS: std::cell::RefCell<std::collections::BTreeSet<String>> = const {
        std::cell::RefCell::new(std::collections::BTreeSet::new())
    };
}

fn importing_personal() -> bool {
    IMPORT_FIELDS.with_borrow(|keys| keys.contains("card-name") || keys.contains("card-name-ask"))
}

/// Count distinct fields only after a successful write and readback.
pub(crate) fn restore_settings(app: &App, lines: &[String]) -> usize {
    let settings = app.global::<Settings>();
    let mut applied = std::collections::BTreeSet::new();
    for line in lines {
        let Some((name, value)) = line.split_once('=').filter(|_| backup_setting_ok(line)) else { continue };
        let done = match (name, value) {
            ("lang", code) => language::known(code).map(|code| set_language(app, code)).is_some(),
            ("tint", word) => saved_tint(word)
                .map(|tint| app.global::<Theme>().set_tint(tint))
                .is_some(),
            ("interface", "instrument" | "flow") => true,
            ("delivery", word) => { settings.set_by_hand(word == "hand"); true }
            ("auto-finalize-contacts", word) => { settings.set_auto_finalize_contacts(word != "off"); true }
            ("requisites", word) => { settings.set_requisites_collapsed(word == "collapsed"); true }
            ("received", count) => count.parse::<u64>().ok().filter(|n| (1..=1000).contains(n)).map(set_confirmations).is_some(),
            ("gather", word) => { set_gather(word == "on"); true }
            ("problems", word) => { settings.set_problems_collapsed(word == "collapsed"); true }
            ("other-coins", word) => { settings.set_other_coins_enabled(word == "on"); true }
            ("view", word) => { settings.set_detailed(word == "detailed"); true }
            ("card-name", chosen) => card_name_kept(chosen).map(|chosen| settings.set_card_name(chosen.into())).is_some(),
            ("card-name-ask", word) => { settings.set_card_name_no_ask(word == "off"); true }
            _ => false,
        };
        if done { applied.insert(name.to_owned()); }
    }
    let count = applied.len();
    if count == 0 { return 0; }
    IMPORT_FIELDS.with_borrow_mut(|keys| *keys = applied);
    let saved = settings.invoke_save();
    IMPORT_FIELDS.with_borrow_mut(|keys| keys.clear());
    if saved { count } else { 0 }
}

#[test]
fn a_backup_carries_only_its_own_settings() {
    assert!(backup_setting_ok("lang=ru"));
    assert!(backup_setting_ok("card-name=#0000123"));
    assert!(!backup_setting_ok("first-start=2111110111"));
    assert!(!backup_setting_ok("lang"));
    assert!(!backup_setting_ok("auto-finalize-contacts=invalid"));
    assert!(!backup_setting_ok("received=0"));
    assert!(!backup_setting_ok("delivery=unknown"));
    assert!(backup_setting_ok("view=detailed") && backup_setting_ok("view=simple"));
    assert!(!backup_setting_ok("view=on"));
    assert!(!backup_setting_ok("card-name=a\nb"));
}

fn ui_preferences(app: &App) -> UiPreferences {
    let settings = app.global::<Settings>();
    let mut values = UiPreferences::from([
        ("lang", settings.get_language().to_string()),
        // Leave the legacy theme key untouched for older clients.
        ("look", theme_word(app.global::<Theme>().get_name()).into()),
        ("home-tiles", settings.get_home_tiles().iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",")),
        ("tint", tint_word(app.global::<Theme>().get_tint()).into()),
        // Retain the established preference value for older profiles.
        ("interface", "flow".into()),
        ("delivery", if settings.get_by_hand() { "hand" } else { "tor" }.into()),
        ("auto-finalize-contacts", if settings.get_auto_finalize_contacts() { "on" } else { "off" }.into()),
        ("requisites", if settings.get_requisites_collapsed() { "collapsed" } else { "expanded" }.into()),
    ]);
    if confirmations() != 0 { values.insert("received", confirmations().to_string()); }
    if history_hidden() != 0 { values.insert("history-hidden", history_hidden().to_string()); }
    if copy_checked() != 0 { values.insert("copy-checked", copy_checked().to_string()); }
    if COPY_REMINDED.load(std::sync::atomic::Ordering::Relaxed) { values.insert("copy-remind", "off".into()); }
    if TOR_LOOKING.load(std::sync::atomic::Ordering::Relaxed) { values.insert("tor-looking", "on".into()); }
    if app.global::<ui::ConnectionCheck>().get_ip_acknowledged() {
        values.insert("ip-notice", "accepted-v1".into());
    }
    values.insert("gather", if gather() { "on" } else { "off" }.into());
    values.insert("problems", if settings.get_problems_collapsed() { "collapsed" } else { "expanded" }.into());
    values.insert("miner", if settings.get_miner_enabled() { "on" } else { "off" }.into());
    if let Some(least) = live::miner::least_kept(settings.get_miner_least().as_str()) { values.insert("miner-least", least); }
    if let Some(rig) = live::miner::rig_kept(settings.get_miner_rig().as_str()) { values.insert("miner-rig", rig); }
    values.insert("view", if settings.get_detailed() { "detailed" } else if settings.get_view_news() { "new" } else { "simple" }.into());
    if settings.get_side_open() { values.insert("side", "open".into()); }
    if settings.get_rate_btc() { values.insert("rate", "btc".into()); }
    #[cfg(not(target_os = "android"))]
    if let Some(size) = side_window::kept_word(settings.get_window_size().as_str()) { values.insert("window", size); }
    values.insert("till", if settings.get_till_enabled() { "on" } else { "off" }.into());
    values.insert("other-coins", if settings.get_other_coins_enabled() { "on" } else { "off" }.into());
    if settings.get_first_steps_hidden() { values.insert("first-steps", "hidden".into()); }
    if settings.get_welcome_done() { values.insert("welcome", "done".into()); }
    if !settings.get_animations() { values.insert("anim", "off".into()); }
    if !settings.get_tor_search() { values.insert("torsearch", "off".into()); }
    if let Some(minutes) = live::idle_lock::word(settings.get_idle_lock()) { values.insert("idle-lock", minutes); }
    if !app.global::<ui::ConnectionCheck>().get_allow_bridge_download() { values.insert("bridge_download", "off".into()); }
    if !settings.get_compare_new() { values.insert("compare-new", "off".into()); }
    if settings.get_notices_muted() { values.insert("notices", "off".into()); }
    if let Some(chosen) = card_name_kept(settings.get_card_name().as_str()) { values.insert("card-name", chosen.into()); }
    values.insert("card-name-ask", if settings.get_card_name_no_ask() { "off" } else { "on" }.into());
    if let Some(word) = first_start_word(app) { values.insert("first-start", word); }
    if let Some(word) = screenshots_word(settings.get_screenshots_allowed(), cfg!(target_os = "android")) {
        values.insert("screenshots", word.into());
    }
    values
}

/// A phone: screenshots are allowed unless the owner switched them off; the
/// pages of the password and of the 24 words are closed to them whatever is
/// chosen. Elsewhere there is no such switch and nothing is decided here.
fn screenshots_choice(saved: Option<&str>, phone: bool) -> bool {
    phone && saved != Some("off")
}

/// What is written down: on a phone the choice itself, either way, so that
/// "off" is not taken for "never asked".
fn screenshots_word(allowed: bool, phone: bool) -> Option<&'static str> {
    phone.then_some(if allowed { "on" } else { "off" })
}

/// Writes the size of the window and nothing else.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn save_window_size(path: &Path, word: &str) -> std::io::Result<()> {
    let _lock = lock_ui_preferences(path)?;
    let mut latest = read_ui_preferences(path)?;
    latest.insert("window", word.into());
    sync_settings_directory(&replace_ui_preferences(path, latest)?)
}

/// Merge this window's changed fields against the latest settings on disk.
fn merge_ui_preferences(path: &Path, before: &UiPreferences, desired: &UiPreferences) -> std::io::Result<()> {
    let _lock = lock_ui_preferences(path)?;
    let mut latest = read_ui_preferences(path)?;
    for &key in UI_FIELDS {
        if before.get(key) != desired.get(key)
            || (desired.contains_key(key) && IMPORT_FIELDS.with_borrow(|keys| keys.contains(key))) {
            if let Some(value) = desired.get(key) {
                latest.insert(key, value.clone());
            } else {
                latest.remove(key);
            }
        }
    }
    // The view is always written: its absence means a file of an earlier version.
    if let Some(view) = desired.get("view") {
        latest.entry("view").or_insert_with(|| view.clone());
    }
    // Convert legacy palettes without overriding a newer choice on disk.
    if desired.contains_key("look") {
        let palette = latest.get("look").and_then(|word| saved_tint(word)).map(tint_word);
        if let Some(palette) = palette {
            latest.entry("tint").or_insert_with(|| palette.into());
            latest.insert("look", "instrument".into());
        }
        latest.remove("history-hidden");
    }
    sync_settings_directory(&replace_ui_preferences(path, latest.clone())?)?;
    if read_ui_preferences(path)? != latest {
        return Err(std::io::Error::other("settings readback mismatch"));
    }
    Ok(())
}

#[test]
fn only_a_good_card_name_is_kept() {
    assert_eq!(card_name_kept("  Даня "), Some("Даня"));
    assert_eq!(card_name_kept(&"я".repeat(40)), Some("я".repeat(40).as_str()));
    assert_eq!(card_name_kept(&"я".repeat(41)), None);
    assert_eq!(card_name_kept(""), None);
    assert_eq!(card_name_kept("two\nlines"), None);
    assert_eq!(card_name_kept("tab\there"), None);
}

#[test]
fn the_first_start_answers_outlive_a_restart_until_they_are_used() -> Result<(), Box<dyn std::error::Error>> {
    // Slint's event loop is process-wide.
    const CHILD: &str = "GRINSIGHT_FIRST_START_WORD_TEST";
    if std::env::var_os(CHILD).is_none() {
        let run = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "the_first_start_answers_outlive_a_restart_until_they_are_used", "--nocapture"])
            .env(CHILD, "1").output()?;
        assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{} {}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        return Ok(());
    }
    let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
        slint::platform::software_renderer::RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    let app = App::new()?;
    wire_settings(&app, Some(path.clone()));
    let onboarding = app.global::<ui::Onboarding>();
    onboarding.set_mode(2);
    onboarding.set_for_wallet(2);
    app.global::<ui::ConnectionCheck>().set_try_direct(false);
    onboarding.set_chain_tor(true);
    onboarding.set_bridges(true);
    onboarding.set_publish(true);
    onboarding.set_sync_now(false);
    onboarding.set_pending(true);
    onboarding.set_key_due(true);
    assert!(app.global::<Settings>().invoke_save());
    assert!(std::fs::read_to_string(&path)?.lines().any(|line| line == "first-start=21111101100001111:2"));
    let saved = std::fs::read_to_string(&path)?;
    std::fs::write(&path, format!("{saved}\ninterface=instrument\n"))?;
    let again = App::new()?;
    wire_settings(&again, Some(path.clone()));
    assert!(again.global::<Settings>().invoke_save());
    assert_eq!(ui_preferences(&again).get("interface").map(String::as_str), Some("flow"));
    let restored = again.global::<ui::Onboarding>();
    assert!(restored.get_pending() && restored.get_key_due());
    assert!(restored.get_chain() && !restored.get_direct() && restored.get_bridges() && !restored.get_sync_now());
    assert!(!restored.get_key_quiet());
    assert_eq!(restored.get_for_wallet(), 2);
    assert!(!again.global::<ui::ConnectionCheck>().get_try_direct());
    // bridges are asked for without Tor until the owner refuses, and the refusal is kept
    assert!(again.global::<ui::ConnectionCheck>().get_allow_bridge_download() && !saved.contains("bridge_download"));
    again.global::<ui::ConnectionCheck>().set_allow_bridge_download(false);
    assert!(again.global::<Settings>().invoke_save());
    assert!(std::fs::read_to_string(&path)?.lines().any(|line| line == "bridge_download=off"));
    let refused = App::new()?;
    wire_settings(&refused, Some(path.clone()));
    assert!(!refused.global::<ui::ConnectionCheck>().get_allow_bridge_download());
    // used up: the word goes from the file
    restored.set_pending(false);
    restored.set_key_due(false);
    assert!(again.global::<Settings>().invoke_save());
    assert!(!std::fs::read_to_string(&path)?.contains("first-start"));
    // a word that is not one of ours is left alone
    let odd = App::new()?;
    std::fs::write(&path, "lang=en\nfirst-start=9x\n")?;
    wire_settings(&odd, Some(path));
    let prefs = odd.global::<ui::Onboarding>();
    assert!(!prefs.get_pending());
    for invalid in ["3000000000", "00000000000000é:1", "1000000000000000", "200000000x:1"] {
        read_first_start(&odd, invalid);
        assert!(prefs.get_nostr() && !prefs.get_pending() && prefs.get_for_wallet() == 1, "{invalid}");
    }
    read_first_start(&odd, "2000000000");
    assert_eq!(prefs.get_mode(), 1);
    assert!(prefs.get_nostr_tor() && !prefs.get_redo());
    read_first_start(&odd, "210000000011");
    assert_eq!(prefs.get_mode(), 2);
    assert!(prefs.get_redo());
    // written before meek: its tick stays on; written after, it is what was chosen
    let ways = odd.global::<ui::ConnectionCheck>();
    read_first_start(&odd, "30000000000000000:2");
    assert!(!ways.get_try_meek());
    read_first_start(&odd, "3000000000000000:2");
    assert!(ways.get_try_meek());
    assert_eq!(prefs.get_mode(), 3);
    assert_eq!(prefs.get_for_wallet(), 2);
    Ok(())
}

#[test]
fn settings_replace_the_complete_file_and_report_write_failure() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    save_settings(&path, "lang=ru\ntheme=ice\n")?;
    save_settings(&path, "lang=de\n")?;
    assert_eq!(std::fs::read_to_string(&path)?, "lang=de\n");
    assert!(save_settings(&path.join("ui.txt"), "lang=en\n").is_err());
    assert_eq!(std::fs::read_to_string(&path)?, "lang=de\n");
    assert!(save_settings(dir.path(), "lang=en\n").is_err());
    Ok(())
}

#[test]
fn two_windows_preserve_unrelated_network_settings() -> std::io::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("ui.txt");
    let initial = parse_ui_preferences("theme=ice\ndirect=on\ntor=on\nnostr=on\nreceived=12\n");
    let network_window = parse_ui_preferences("theme=ice\ndirect=off\ntor=on\nnostr=off\nreceived=12\n");
    let appearance_window = parse_ui_preferences("theme=honey\ndirect=on\ntor=on\nnostr=on\n");
    save_settings(&path, "theme=ice\ndirect=on\ntor=on\nnostr=on\nreceived=12\n")?;
    merge_ui_preferences(&path, &initial, &network_window)?;
    merge_ui_preferences(&path, &initial, &appearance_window)?;
    let read = parse_ui_preferences(&std::fs::read_to_string(&path)?);
    assert_eq!(read, parse_ui_preferences("theme=honey\ndirect=off\ntor=on\nnostr=off\n"));
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NetworkPolicy {
    pub(crate) direct: bool,
    pub(crate) tor_off: bool,
    pub(crate) nostr_off: bool,
}

impl NetworkPolicy {
    pub(crate) fn current() -> Self {
        Self { direct: direct(), tor_off: tor_off(), nostr_off: nostr_off() }
    }

    fn from_saved(values: &UiPreferences) -> Self {
        Self {
            direct: values.get("direct").is_some_and(|value| value == "on"),
            tor_off: values.get("tor").is_some_and(|value| value == "off"),
            nostr_off: values.get("nostr").is_some_and(|value| value == "off"),
        }
    }

    pub(crate) fn publish(self) {
        set_direct(self.direct);
        set_tor_off(self.tor_off);
        set_nostr_off(self.nostr_off);
    }
}

#[derive(Clone, Default)]
pub(crate) struct NetworkSettings {
    path: Option<PathBuf>,
    relay_directory: Option<PathBuf>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct NetworkConfiguration {
    pub(crate) policy: NetworkPolicy,
    /// None means that the saved Nostr configuration could not be read.
    pub(crate) relay: Option<relay_preferences::RelayPreferences>,
}

/// Keep other windows from changing the selected settings until the host's
/// configuration and unlock are confirmed. General settings saves never wait.
pub(crate) struct LockedNetwork {
    pub(crate) configuration: NetworkConfiguration,
    _lock: Option<std::fs::File>,
}

pub(crate) enum NetworkWrite {
    Written(LockedNetwork),
    NeedsSync,
}

impl NetworkSettings {
    pub(crate) fn for_profile(mut self, profile: Option<&Path>) -> Self {
        self.relay_directory = profile.and_then(Path::parent).map(Path::to_path_buf);
        self
    }

    fn configuration(&self, policy: NetworkPolicy) -> NetworkConfiguration {
        let relay = match &self.relay_directory {
            Some(directory) => relay_preferences::RelayPreferences::load(directory).ok(),
            None => Some(relay_preferences::RelayPreferences::default()),
        };
        NetworkConfiguration { policy, relay }
    }

    /// Audit 22 A2: the settings file when it is there and cannot be read
    /// (not text, or no access). Nothing is opened as usual then, and
    /// nothing is saved; the owner is told which file it is.
    pub(crate) fn unreadable(&self) -> Option<String> {
        let path = self.path.as_ref()?;
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Some(path.display().to_string()),
            _ => None,
        }
    }

    pub(crate) fn read(&self) -> std::io::Result<LockedNetwork> {
        let Some(path) = &self.path else {
            return Ok(LockedNetwork { configuration: self.configuration(NetworkPolicy::default()), _lock: None });
        };
        let lock = lock_ui_preferences(path)?;
        let policy = NetworkPolicy::from_saved(&read_ui_preferences(path)?);
        sync_settings_directory(settings_directory(path))?;
        Ok(LockedNetwork { configuration: self.configuration(policy), _lock: Some(lock) })
    }

    pub(crate) fn write(&self, key: &'static str, value: &str) -> std::io::Result<NetworkWrite> {
        let path = self.path.as_ref().ok_or_else(|| std::io::Error::other("no settings file"))?;
        let lock = lock_ui_preferences(path)?;
        let mut values = read_ui_preferences(path)?;
        values.insert(key, value.into());
        let policy = NetworkPolicy::from_saved(&values);
        let directory = replace_ui_preferences(path, values)?;
        // Atomic replacement is visible even if the directory sync fails.
        // A retry must read the current value rather than replace it again.
        if sync_settings_directory(&directory).is_err() {
            return Ok(NetworkWrite::NeedsSync);
        }
        Ok(NetworkWrite::Written(LockedNetwork { configuration: self.configuration(policy), _lock: Some(lock) }))
    }
}

#[test]
fn a_checked_network_policy_excludes_other_writes_until_unlock_finishes() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    let first = NetworkSettings { path: Some(path.clone()), relay_directory: None };
    let second = first.clone();
    let initial = first.read()?;
    assert_eq!(initial.configuration.policy, NetworkPolicy::default());
    assert!(second.write("direct", "on").is_err());
    assert!(!path.exists());
    drop(initial);
    let NetworkWrite::Written(saved) = first.write("direct", "on")? else {
        return Err(std::io::Error::other("settings directory did not sync"));
    };
    assert!(saved.configuration.policy.direct);
    assert!(second.write("direct", "off").is_err());
    drop(saved);
    assert!(matches!(second.write("direct", "off")?, NetworkWrite::Written(_)));
    assert!(!first.read()?.configuration.policy.direct);
    let mut appearance = parse_ui_preferences("theme=ice");
    let before = appearance.clone();
    appearance.insert("theme", "honey".into());
    merge_ui_preferences(&path, &before, &appearance)?;
    assert!(!first.read()?.configuration.policy.direct);
    Ok(())
}

/// Audit 22 A2: a settings file that is not text is refused by every reader
/// and by saving; the owner is told its name.
#[test]
fn a_settings_file_that_is_not_text_is_refused_and_named() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    let settings = NetworkSettings { path: Some(path.clone()), relay_directory: None };
    assert_eq!(settings.unreadable(), None, "no file is a first start");
    std::fs::write(&path, b"lang=de\nnostr=off\n")?;
    assert_eq!(settings.unreadable(), None);
    assert!(settings.read()?.configuration.policy.nostr_off);
    std::fs::write(&path, b"lang=de\ncard-name=\xc0\xed\xff\nnostr=off\n")?;
    assert!(settings.read().is_err(), "the choices about the network are not guessed");
    let before = parse_ui_preferences("lang=de");
    let mut wanted = before.clone();
    wanted.insert("lang", "fr".into());
    assert!(merge_ui_preferences(&path, &before, &wanted).is_err());
    assert_eq!(settings.unreadable(), Some(path.display().to_string()));
    Ok(())
}

/// Reads the saved choices (English and Прибор when there are none) and makes
/// the buttons save them again.
fn wire_settings(app: &App, path: Option<PathBuf>) -> NetworkSettings {
    let network = NetworkSettings { path: path.clone(), relay_directory: None };
    let mut language = None;
    let mut tiles = DEFAULT_TILES;
    let mut look_tint: Option<ui::Tint> = None;
    let mut tint: Option<ui::Tint> = None;
    let mut network_policy = NetworkPolicy::default();
    let mut screenshots: Option<&'static str> = None;
    if let Some(text) = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
        network_policy = NetworkPolicy::from_saved(&parse_ui_preferences(&text));
        // Versions up to 0.6.5 had one view and wrote no word of it. A file of
        // this version has the word from its first save (`merge_ui_preferences`).
        let mut lines = text.lines().map(str::trim);
        app.global::<Settings>().set_view_news(lines.clone().any(|line| line.starts_with("lang=")) && !lines.any(|line| line.starts_with("view=")));
        for line in text.lines().take(UI_FIELDS.len()) {
            match line.trim() {
                word if word.starts_with("lang=") => language = word.strip_prefix("lang=").and_then(language::known),
                "gather=on" => set_gather(true),
                word if word.starts_with("received=") => {
                    if let Some(count) = word.strip_prefix("received=").and_then(|n| n.parse::<u64>().ok()).filter(|n| (1..=1000).contains(n)) {
                        set_confirmations(count);
                    }
                }
                "delivery=hand" => app.global::<Settings>().set_by_hand(true),
                "auto-finalize-contacts=off" => app.global::<Settings>().set_auto_finalize_contacts(false),
                "anim=off" => app.global::<Settings>().set_animations(false),
                "torsearch=off" => app.global::<Settings>().set_tor_search(false),
                word if word.starts_with("idle-lock=") => {
                    if let Some(minutes) = live::idle_lock::kept(&word["idle-lock=".len()..]) { app.global::<Settings>().set_idle_lock(minutes); }
                }
                "bridge_download=off" => app.global::<ui::ConnectionCheck>().set_allow_bridge_download(false),
                "compare-new=off" => app.global::<Settings>().set_compare_new(false),
                "notices=off" => app.global::<Settings>().set_notices_muted(true),
                "miner=on" => app.global::<Settings>().set_miner_enabled(true),
                word if word.starts_with("miner-least=") => {
                    if let Some(least) = live::miner::least_kept(&word["miner-least=".len()..]) {
                        app.global::<Settings>().set_miner_least(least.into());
                    }
                }
                word if word.starts_with("miner-rig=") => {
                    if let Some(rig) = live::miner::rig_kept(&word["miner-rig=".len()..]) {
                        app.global::<Settings>().set_miner_rig(rig.into());
                    }
                }
                "view=detailed" => app.global::<Settings>().set_detailed(true),
                "side=open" => app.global::<Settings>().set_side_open(true),
                "rate=btc" => app.global::<Settings>().set_rate_btc(true),
                #[cfg(not(target_os = "android"))]
                word if word.starts_with("window=") => {
                    if let Some(size) = side_window::kept_word(&word["window=".len()..]) { app.global::<Settings>().set_window_size(size.into()); }
                }
                "view=new" => app.global::<Settings>().set_view_news(true),
                "till=on" => app.global::<Settings>().set_till_enabled(true),
                "other-coins=on" => app.global::<Settings>().set_other_coins_enabled(true),
                "first-steps=hidden" => app.global::<Settings>().set_first_steps_hidden(true),
                "welcome=done" => app.global::<Settings>().set_welcome_done(true),
                word if word.starts_with("home-tiles=") => {
                    tiles = tile_order(&word["home-tiles=".len()..]).unwrap_or(DEFAULT_TILES);
                }
                word if word.starts_with("first-start=") => {
                    read_first_start(app, &word["first-start=".len()..]);
                }
                "screenshots=on" => screenshots = Some("on"),
                "screenshots=off" => screenshots = Some("off"),
                "requisites=collapsed" => app.global::<Settings>().set_requisites_collapsed(true),
                "requisites=expanded" => app.global::<Settings>().set_requisites_collapsed(false),
                "problems=collapsed" => app.global::<Settings>().set_problems_collapsed(true),
                word if word.starts_with("look=") => look_tint = saved_tint(&word["look=".len()..]),
                word if word.starts_with("tint=") => tint = saved_tint(&word["tint=".len()..]),
                _ => {}
            }
        }
    }
    app.global::<Theme>().set_name(ThemeName::Instrument);
    // The initial palette is independent of the selected layout and platform.
    app.global::<Theme>().set_tint(tint.or(look_tint).unwrap_or(ui::Tint::Aurora));
    // The screenshot setting never applies to passwords or recovery words.
    let settings = app.global::<Settings>();
    settings.set_home_tiles(model(tiles.to_vec()));
    let weak = app.as_weak();
    settings.on_adjust_tile(move |index, delta| {
        let Some(app) = weak.upgrade() else { return };
        let prefs = app.global::<Settings>();
        let mut list: Vec<_> = prefs.get_home_tiles().iter().collect();
        let Ok(from) = usize::try_from(index) else { return };
        if from >= list.len() { return; }
        if delta == 0 {
            let Some(tile) = list.get_mut(from) else { return };
            if tile.abs() == 1 { return; }
            let Some(toggled) = tile.checked_neg() else { return };
            *tile = toggled;
        } else {
            // a phone has its own buttons for these: they are passed over
            let hidden = |tile: &i32| app.global::<ui::Device>().get_phone() && matches!(tile.checked_abs(), Some(2..=4));
            let mut to = from;
            for _ in 0..delta.unsigned_abs() {
                loop {
                    let Some(next) = (if delta > 0 { to.checked_add(1) } else { to.checked_sub(1) }) else { return };
                    let Some(tile) = list.get(next) else { return };
                    to = next;
                    if !hidden(tile) { break; }
                }
            }
            let entry = list.remove(from);
            list.insert(to, entry);
        }
        prefs.set_home_tiles(model(list));
        prefs.invoke_save();
    });
    settings.set_screenshots_allowed(screenshots_choice(screenshots, cfg!(target_os = "android")));
    settings.set_screenshots_switch(cfg!(target_os = "android"));
    words::wire(app);
    event_log::wire(app);
    settings.on_guard_screen(screen_guard::set);
    // the cover over a secret goes only when the activity has said the window is closed
    settings.on_screen_is_closed(screen_guard::closed);
    settings.set_screen_confirms(cfg!(target_os = "android"));
    // A start is on the page of the password, which is never captured: a
    // mark left by a run that was killed while the window was open is taken
    // away, whatever the owner allowed. The window opens itself again when a
    // page with nothing secret is shown.
    screen_guard::set(false);
    network_policy.publish();
    set_language(app, language.unwrap_or("en"));
    app.global::<Settings>().set_choose_language(language.is_none());
    profile_settings::clear(Some(app));
    let weak = app.as_weak();
    app.global::<ui::ConnectionCheck>().on_remember_ip(move |remember| {
        if let Some(app) = weak.upgrade() {
            profile_settings::remember_ip(&app, remember);
        }
    });
    let mut initial = profile_settings::shared(ui_preferences(app));
    if language.is_none() { initial.remove("lang"); }
    let saved = std::cell::RefCell::new(initial);
    // Keep a stable placeholder until the owner chooses a card name.
    if card_name_kept(app.global::<Settings>().get_card_name().as_str()).is_none() {
        app.global::<Settings>().set_card_name(random_card_name().into());
    }
    let weak = app.as_weak();
    let previous_path = path.clone();
    settings.on_adopt_previous_name(move || {
        let Some(app) = weak.upgrade() else { return };
        if let Some(path) = previous_path.as_deref() {
            if profile_settings::adopt(&app, path).is_err() {
                app.global::<Settings>().set_save_failed(true);
            }
        }
    });
    let weak = app.as_weak();
    app.global::<Settings>().on_retry_save(move || {
        if let Some(app) = weak.upgrade() { app.global::<Settings>().invoke_save(); }
    });
    let weak = app.as_weak();
    app.global::<Settings>().on_save(move || {
        let Some(app) = weak.upgrade() else { return false };
        let language = app.global::<Settings>().get_language();
        set_language(&app, language.as_str());
        // what the program wrote once, again in the new language
        fill_common(&app);
        live::own_notes(&app);
        live::say_again(&app);
        let (en, ru) = NOTE.with(|n| *n.borrow());
        if !en.is_empty() && !app.get_login_note().is_empty() {
            app.set_login_note(tr(en, ru).into());
        }
        let Some(path) = &path else {
            let importing = IMPORT_FIELDS.with_borrow(|fields| !fields.is_empty());
            if importing { app.global::<Settings>().set_save_failed(true); }
            return !importing;
        };
        let values = ui_preferences(&app);
        let personal_ok = profile_settings::save(&values).is_ok();
        let desired = profile_settings::shared(values);
        let shared_ok = merge_ui_preferences(path, &saved.borrow(), &desired).is_ok();
        if shared_ok { *saved.borrow_mut() = desired; }
        let written = personal_ok && shared_ok;
        app.global::<Settings>().set_save_failed(!written);
        written
    });
    network
}

/// The program's version: the one line every build takes its number from.
/// The scripts that pack the Windows installer, the APK and the Linux and
/// macOS packages read it here, so the window and the package it came in
/// cannot name different versions.
pub const APP_VERSION: &str = "0.6.7";

/// Prevent line breaks within grouped numbers such as "4 143 734".
pub(crate) fn whole_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut after_digit = false;
    while let Some(c) = chars.next() {
        let grouped = c == ' ' && after_digit && chars.peek().is_some_and(char::is_ascii_digit);
        out.push(if grouped { '\u{a0}' } else { c });
        after_digit = c.is_ascii_digit();
    }
    out
}

#[cfg(test)]
#[test]
fn numbers_stay_whole_and_words_still_break() {
    assert_eq!(whole_numbers("до 4 143 734 · 2 пира"), "до 4\u{a0}143\u{a0}734 · 2 пира");
}

/// Writes changed rows into the model on screen, so that an open window does
/// not move. A new model comes back only when their number changed.
fn refreshed_rows(shown: &slint::ModelRc<SyncRow>, rows: Vec<SyncRow>) -> Option<slint::ModelRc<SyncRow>> {
    use slint::Model;
    if shown.row_count() != rows.len() { return Some(model(rows)); }
    for (i, row) in rows.into_iter().enumerate() {
        if shown.row_data(i).as_ref() != Some(&row) { shown.set_row_data(i, row); }
    }
    None
}

/// Shows the synchronisation block and the troubles of this session.
pub(crate) fn show_sync(app: &App, facts: &sync::Facts, journal: &sync::Journal) {
    let (rows, timeline) = sync::detail_rows(facts);
    app.set_sync_timeline_length(i32::try_from(timeline).unwrap_or_default());
    let lines = |rows: Vec<sync::Row>| -> Vec<SyncRow> {
        rows.into_iter().map(|r| SyncRow { label: r.label.into(), value: whole_numbers(&r.value).into(), tone: r.tone }).collect()
    };
    let (main, rest) = sync::split_rows(&rows, timeline);
    if let Some(fresh) = refreshed_rows(&app.get_sync_main(), lines(main)) { app.set_sync_main(fresh); }
    if let Some(fresh) = refreshed_rows(&app.get_sync_technical(), lines(rest)) { app.set_sync_technical(fresh); }
    if let Some(fresh) = refreshed_rows(&app.get_sync_rows(), lines(rows)) { app.set_sync_rows(fresh); }
    app.set_search_active(facts.search.as_ref().is_some_and(|s| s.state == "reading"));
    let money = app.global::<ui::Money>();
    money.set_searched_from(facts.search.as_ref().map(sync::Search::from_text).unwrap_or_default().into());
    money.set_found_nothing(facts.search.as_ref().is_some_and(sync::Search::found_nothing));
    app.set_search_progress(facts.search.as_ref().and_then(sync::Search::fraction).unwrap_or(-1.));
    // the stages of following the network, each as it stands, and what else the chain process says
    let stages: Vec<SyncRow> = sync::stages(facts).into_iter().map(|r| SyncRow { label: r.label.into(), value: whole_numbers(&r.value).into(), tone: r.tone }).collect();
    app.set_sync_stages(model(stages));
    app.set_sync_rest(model(sync::chain_rest(facts).into_iter().map(SharedString::from).collect()));
    // the state of both Tors, said outright
    let (messages, transactions) = sync::tor_lines(facts, direct());
    app.set_tor_on(!facts.tor_off);
    app.set_nostr_on(!facts.nostr_off);
    app.set_tor_line(messages.0.into());
    app.set_tx_line(transactions.into());
    let lamps = app.global::<ui::Lamps>();
    let (tone, words, hint) = sync::tor_lamp(facts);
    app.global::<ui::Marketplace>().set_tor_waiting(tone == 3);
    lamps.set_tor_tone(tone);
    lamps.set_tor_lost(sync::tor_lost(facts));
    lamps.set_tor_known(facts.answered || facts.tor_off);
    lamps.set_tor(words.into());
    lamps.set_tor_hint(hint.into());
    let (tone, words, hint) = sync::nostr_lamp(facts);
    // A working relay and the route must come from the same host status.
    // In particular, an omitted proxy address does not mean Tor.
    let route = facts.configured_nostr_route();
    lamps.set_nostr_configured(route.into());
    lamps.set_nostr_fault(if tone == 2 && !route.is_empty() && facts.transport.phase == "ready"
        && !facts.transport.problem.is_empty() { facts.problem_channel.as_str() } else { "" }.into());
    lamps.set_nostr_route(if tone == 1 { route } else { "" }.into());
    lamps.set_chain_running(facts.answered && facts.chain.configured && facts.chain.phase == "ready");
    // a block on its way in does not take the word back
    lamps.set_chain_verified(facts.verified_sync() || app.get_verified_calm());
    lamps.set_nostr_tone(tone);
    lamps.set_nostr(words.into());
    lamps.set_nostr_hint(hint.into());
    let tones = sync::tor_tones(facts);
    app.set_tor_tone(tones.0);
    app.set_tx_tone(tones.1);
    app.set_addr_tone(tones.2);
    let address = sync::address_line(facts);
    app.set_addr_line(address.0.into());
    app.set_addr_good(address.1);
    event_log::observe_network(app, facts);
    let mut words = sync::chain_words(facts);
    words.extend(sync::address_words(facts));
    app.set_sync_words(model(words.into_iter().map(SharedString::from).collect()));
    show_problems(app, journal);
}

fn show_problems(app: &App, journal: &sync::Journal) {
    app.set_active_problems(i32::try_from(journal.active_count()).unwrap_or(i32::MAX));
    app.set_state_note(journal.headline().map_or("", |kind| sync::words(kind).0).into());
    let now = live::unix_now();
    let row = |entry: &sync::Entry| {
        let (what, help) = sync::words(entry.trouble.kind);
        let when = live::when(entry.at, now);
        Problem {
            when: if entry.mending() { fill(tr("{} · the wallet is fixing it", "{} · кошелёк чинит сам"), &[&when]).into() }
                else if entry.open { when.into() } else { fill(tr("{} · gone", "{} · прошло"), &[&when]).into() },
            what: what.into(),
            detail: entry.trouble.detail.clone().into(),
            help: help.into(),
            open: entry.told,
            restart: entry.open && sync::restart_offered(entry.trouble.kind),
            retry_connection: entry.open && entry.trouble.kind == sync::Kind::OfflineConnection,
        }
    };
    let problems: Vec<Problem> = journal.newest().map(row).collect();
    let featured: Vec<Problem> = journal.featured().into_iter().map(row).collect();
    let remaining = journal.len().saturating_sub(featured.len());
    app.set_problems_collapsed_more(if remaining > 0 { fill(tr("and {} more", "и ещё {}"), &[&remaining.to_string()]) } else { String::new() }.into());
    app.set_featured_problems(model(featured));
    let hidden = journal.len().saturating_sub(problems.len());
    app.set_problems_more(if hidden > 0 { fill(tr("and {} earlier", "и ещё {} раньше"), &[&hidden.to_string()]) } else { String::new() }.into());
    app.set_problems(model(problems));
    show_problem_report(app, journal);
}

fn report_time(at: u64) -> String {
    format!("{} {} UTC", live::civil_date(at), files::hms(at))
}

fn show_problem_report(app: &App, journal: &sync::Journal) {
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    for entry in journal.report() {
        let (title, help) = sync::words(entry.kind);
        let active = entry.resolved_at.is_none();
        let start_label = if entry.kind.is_command() {
            tr("Failed {}", "Сбой {}")
        } else if entry.resolved_at.is_some() && entry.episodes > 1 {
            tr("Last seen {}", "Последний сбой {}")
        } else {
            tr("Since {}", "С {}")
        };
        let start = if entry.episodes == 1 { entry.first_at } else { entry.last_at };
        let mut timing = vec![fill(start_label, &[&report_time(start)])];
        if entry.episodes > 1 {
            timing.push(fill(tr("{} occurrences", "Эпизодов: {}"), &[&entry.episodes.to_string()]));
        }
        if let Some(at) = entry.resolved_at {
            let label = if entry.kind.is_command() {
                tr("Successful attempt {}", "Успешная попытка {}")
            } else {
                tr("Cleared {}", "Сбой снят {}")
            };
            timing.push(fill(label, &[&report_time(at)]));
        }
        let timing = timing.join(" · ");
        let advice = match (active, entry.kind) {
            (false, _) => "",
            (true, sync::Kind::ChainHeld) => tr("Close the other wallet window, then choose Restart the wallet in Problems.", "Закройте второе окно кошелька и нажмите «Перезапустить кошелёк» в «Неполадках»."),
            (true, sync::Kind::NotSent) => tr("The wallet retries automatically. Check the payment in All payments.", "Кошелёк повторит отправку сам. Проверьте платёж в разделе «Все операции»."),
            (true, _) => help,
        };
        lines.push(format!("{title} — {timing}"));
        if !advice.is_empty() {
            lines.push(advice.to_owned());
        }
        rows.push(ui::ProblemReportRow { title: title.into(), timing: timing.into(), advice: advice.into(), active });
    }
    if let Some(at) = journal.last_ui_failure {
        let title = tr("Last wallet window failure", "Последний аварийный сбой окна кошелька");
        let timing = report_time(at);
        lines.push(format!("{title} — {timing}"));
        rows.push(ui::ProblemReportRow { title: title.into(), timing: timing.into(), advice: "".into(), active: false });
    }
    if !lines.is_empty() && !journal.services.is_empty() {
        // shown as a row too: what is copied is what the owner has read
        let title = tr("Services at the last check", "Службы при последней проверке");
        lines.push(format!("{title} — {}", journal.services));
        rows.push(ui::ProblemReportRow { title: title.into(), timing: journal.services.clone().into(), advice: "".into(), active: false });
    }
    let text = if lines.is_empty() { String::new() } else { format!("GrinSight {APP_VERSION}\n{}", lines.join("\n")) };
    // Polling the same failures must not replace the rows under a reader or clear Copy feedback.
    if app.get_problem_report_text().as_str() != text {
        app.set_problem_report_rows(model(rows));
        app.set_problem_report_text(text.into());
    }
}

/// Trim card names before applying the length and control-character checks.
fn card_name_kept(name: &str) -> Option<&str> {
    let name = name.trim();
    let count = name.chars().count();
    ((1..=40).contains(&count) && !name.chars().any(char::is_control)).then_some(name)
}

/// Default contact card name, a hash sign followed by seven digits.
fn random_card_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default());
    format!("#{:07}", hasher.finish() % 10_000_000)
}

#[test]
fn a_made_up_card_name_is_kept_and_looks_like_a_number() {
    let name = random_card_name();
    assert_eq!(card_name_kept(&name), Some(name.as_str()));
    assert!(name.len() == 8 && name.starts_with('#') && name.chars().skip(1).all(|c| c.is_ascii_digit()), "{name}");
}

/// The name the owner goes by on a contact card: the one chosen, or the
/// wallet's own.
pub(crate) fn card_name(app: &App) -> SharedString {
    let chosen = app.global::<Settings>().get_card_name();
    match card_name_kept(chosen.as_str()) {
        Some(chosen) => chosen.into(),
        None => app.get_wallet_name(),
    }
}

fn name(text: &str) -> SharedString {
    foreign_line(text, NAME_CHARS).text.into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

/// Writes a file whole or leaves the one that was there: the new one takes its
/// place only when all of it is on the disk.
pub(crate) fn whole_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let folder = path.parent().filter(|dir| !dir.as_os_str().is_empty()).ok_or(std::io::ErrorKind::InvalidInput)?;
    // a folder that takes no new files can still hold one that may be written
    let Ok(mut file) = tempfile::NamedTempFile::new_in(folder) else { return std::fs::write(path, bytes) };
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map(|_| ()).map_err(|failed| failed.error)
}

pub(crate) fn fill_common(app: &App) {
    let xt = cfg!(target_os = "android") && option_env!("GRINSIGHT_XT_SOCKET").is_some();
    let display_version = if xt { "XT" } else { APP_VERSION };
    app.set_app_version(if xt { "XT".into() } else { format!("v{APP_VERSION}").into() });
    // a QR code is drawn the same way on every screen, the sample ones too
    live::wire_qr(app);
    app.set_version(fill(tr("GrinSight {} · a wallet for people", "GrinSight {} · кошелёк для людей"), &[display_version]).into());
    app.set_start_point(tr("Default: the release starting point.", "По умолчанию используется точка из выпуска.").into());
    app.set_own_nodes(tr("None · up to 4, they get transactions first", "Не заданы · до 4, получат транзакции первыми").into());
}

/// What the command line asked for.
#[derive(Default)]
pub struct Args {
    #[cfg(any(test, feature = "qa-tools"))]
    snapshot: Option<PathBuf>,
    #[cfg(all(any(test, feature = "qa-tools"), any(windows, target_os = "linux", target_os = "macos")))]
    snapshot_renderer: Option<String>,
    #[cfg(any(test, feature = "qa-tools"))]
    scenario: Option<PathBuf>,
    host: Option<PathBuf>,
    /// Passed to the host as they are (none of them secret).
    host_args: Vec<String>,
    installed_layout: bool,
    saved_wallet: bool,
    #[cfg(not(target_os = "android"))]
    layout_notice: Option<app_layout::Notice>,
    layout_error: bool,
    profile_choice_error: bool,
    update_failed: bool,
    #[cfg(windows)]
    update_start: bool,
    #[cfg(target_os = "linux")]
    await_update_parent: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            #[cfg(any(test, feature = "qa-tools"))]
            "--snapshot" => args.snapshot = Some(it.next().ok_or("--snapshot needs a folder")?.into()),
            #[cfg(all(any(test, feature = "qa-tools"), any(windows, target_os = "linux", target_os = "macos")))]
            "--renderer" => args.snapshot_renderer = Some(it.next().ok_or("--renderer needs a name")?),
            #[cfg(any(test, feature = "qa-tools"))]
            "--scenario" => args.scenario = Some(it.next().ok_or("--scenario needs a folder")?.into()),
            "--host" => args.host = Some(it.next().ok_or("--host needs a program")?.into()),
            "--wallet-root" => {
                args.saved_wallet = true;
                args.host_args.extend(["--profile".into(), it.next().ok_or("--wallet-root needs a folder")?]);
            }
            "--installed-layout" => args.installed_layout = true,
            "--update-failed" if cfg!(windows) => args.update_failed = true,
            #[cfg(windows)]
            "--update-start" => args.update_start = true,
            #[cfg(target_os = "linux")]
            "--await-update-parent" => args.await_update_parent = true,
            "--profile" | "--guard-dir" | "--previous-guard-dir" | "--transport" | "--relay" | "--chain" | "--chain-peer" | "--onion" => {
                let value = it.next().ok_or(format!("{arg} needs a value"))?;
                args.host_args.push(arg);
                args.host_args.push(value);
            }
            "--chain-direct-post" => args.host_args.push(arg),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    #[cfg(all(any(test, feature = "qa-tools"), any(windows, target_os = "linux", target_os = "macos")))]
    if let Some(name) = &args.snapshot_renderer {
        if args.snapshot.is_none() || args.scenario.is_some() || args.host.is_some()
            || !matches!(name.as_str(), "skia" | "software")
        {
            return Err("--renderer requires a synthetic desktop --snapshot".into());
        }
    }
    if args.host.is_some() && !args.host_args.iter().any(|a| a == "--profile") {
        return Err("--host needs --profile".into());
    }
    if args.host_args.iter().filter(|arg| *arg == "--profile").count() > 1 {
        return Err("choose one wallet profile or one wallet root".into());
    }
    Ok(args)
}

/// The relay a portable copy uses for messages until the user picks another.
const DEFAULT_RELAY: &str = "wss://relay.floonet.dev";

/// The file the Windows installer puts next to the program. With it the
/// wallet's data are not kept in the program's folder.
#[cfg(not(target_os = "android"))]
const INSTALLED_MARK: &str = "installed.txt";

#[cfg(windows)]
fn stop_previous_helpers(base: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let script = base.join("stop-own.ps1");
    let Some(system) = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|dir| dir.is_absolute()) else { return };
    if script.is_file() {
        let _ = std::process::Command::new(system.join("System32/WindowsPowerShell/v1.0/powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script)
            .arg("-LegacyOnly")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[cfg(not(target_os = "android"))]
fn guard_args(args: &mut Args, roots: app_layout::GuardRoots) {
    args.host_args.push("--guard-dir".into());
    args.host_args.push(roots.primary.to_string_lossy().into_owned());
    if let Some(previous) = roots.previous {
        args.host_args.push("--previous-guard-dir".into());
        args.host_args.push(previous.to_string_lossy().into_owned());
    }
}

/// Find the bundled programs and decide where the profile and guard live
/// before reading any preferences or starting the wallet process.
#[cfg(not(target_os = "android"))]
fn portable(args: &mut Args) {
    #[cfg(any(test, feature = "qa-tools"))]
    if args.snapshot.is_some() || args.scenario.is_some() {
        return;
    }
    if args.host.is_some() {
        // The one-file launcher supplies the sibling profile itself. Only
        // resolve its external guard here. Explicit test paths stay explicit.
        if !args.host_args.iter().any(|a| a == "--guard-dir") {
            match app_layout::desktop(std::env::consts::OS, false, None) {
                Ok(layout) => {
                    args.layout_notice = layout.notice;
                    guard_args(args, layout.guard);
                }
                Err(_) => args.layout_error = true,
            }
        }
        return;
    }
    let Some(base) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) else { return };
    let program = |name: &str| {
        let p = base.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        p.is_file().then_some(p)
    };
    let Some(host) = program("grinsight-host") else { return };
    let installed_windows = cfg!(windows) && base.join(INSTALLED_MARK).is_file();
    #[cfg(windows)]
    if installed_windows {
        stop_previous_helpers(&base);
    }
    let supplied = &args.host_args;
    let includes = |option: &str| supplied.iter().any(|arg| arg == option);
    let explicit = |option: &str| supplied.windows(2).find_map(|pair| match pair {
        [name, value] if name == option => Some(value.as_str()),
        _ => None,
    });
    let installed = !includes("--profile") && (installed_windows || cfg!(target_os = "macos")
        || (cfg!(target_os = "linux") && args.installed_layout));
    let selected_guard = !includes("--guard-dir");
    args.installed_layout = installed && selected_guard;
    let layout = app_layout::desktop(std::env::consts::OS, installed, explicit("--profile").map(Path::new));
    args.host = Some(host);
    let mut defaults = Vec::new();
    if let Ok(layout) = &layout {
        let data = layout.data.clone().unwrap_or_else(|| base.join("data"));
        args.layout_notice = layout.notice;
        if !includes("--profile") {
            defaults.extend(["--profile".into(), data.join("profile").to_string_lossy().into_owned()]);
        }
    }
    if let Some(chain) = program("grinsight-chain") {
        if !includes("--chain") {
            defaults.extend(["--chain".into(), chain.to_string_lossy().into_owned()]);
        }
    }
    if let Some(onion) = program("grinsight-onion") {
        if !includes("--onion") {
            defaults.extend(["--onion".into(), onion.to_string_lossy().into_owned()]);
        }
    }
    if let Some(mailbox) = program("grinsight-mailbox") {
        if !includes("--transport") {
            defaults.extend(["--transport".into(), mailbox.to_string_lossy().into_owned()]);
        }
        if !includes("--relay") {
            defaults.extend(["--relay".into(), DEFAULT_RELAY.into()]);
        }
    }
    args.host_args.extend(defaults);
    #[cfg(not(target_os = "android"))]
    if args.installed_layout && layout.is_ok() {
        match app_layout::ProfileSearch::remembered(std::env::consts::OS) {
            Ok(None) => {}
            Ok(Some(selected)) => {
                if wallets::point(&mut args.host_args, &selected.profile) {
                    guard_args(args, selected.guard);
                    return;
                }
                args.profile_choice_error = true;
            }
            Err(_) => args.profile_choice_error = true,
        }
        if args.profile_choice_error {
            // Keep search usable, but do not start another wallet, read its
            // preferences or mark it as already selected.
            if let Some(at) = args.host_args.iter().position(|a| a == "--profile") {
                let end = at.saturating_add(2).min(args.host_args.len());
                args.host_args.drain(at..end);
            }
            args.layout_error = true;
            return;
        }
    }
    match layout {
        Ok(layout) if selected_guard => guard_args(args, layout.guard),
        Ok(_) => {}
        Err(_) => args.layout_error = true,
    }
}

/// The desktop program: arguments from the command line, the portable
/// layout when started without them.
// The diagnostic belongs next to this profile's UI settings, including in
// portable mode. Never fall back to a shared temporary or home directory.
static FAILURE_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn record_failure(text: &str) {
    use std::io::Write;
    let Some(path) = FAILURE_FILE.get() else { return };
    let Some(dir) = path.parent() else { return };
    // Atomic replacement also avoids following a pre-existing file symlink.
    if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(dir) {
        if tmp.write_all(text.as_bytes()).is_ok() { let _ = tmp.persist(path); }
    }
}

fn failure_record(file: &str, line: u32, column: u32) -> String {
    let name = file.rsplit(['/', '\\']).next().unwrap_or("");
    let name = if name.len() <= 80 && name.ends_with(".rs") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)) {
        name
    } else { "unknown" };
    format!("GrinSight {APP_VERSION} panic {name}:{line}:{column}\n")
}

#[test]
fn failure_does_not_include_a_path_or_untrusted_text() {
    let report = failure_record("C:/private/owner/window.rs", 45, 3);
    assert!(report.contains("window.rs:45:3"));
    assert!(!report.contains("private"));
    assert!(!failure_record("secret\nvalue", 0, 0).contains("secret"));
}

fn keep_failures() {
    std::panic::set_hook(Box::new(|info| {
        #[cfg(not(any(target_os = "android", target_os = "macos")))]
        if qr_read::reading() { return; }
        static WRITTEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if WRITTEN.swap(true, std::sync::atomic::Ordering::Relaxed) { return; }
        // Neither the panic payload nor the default hook (which prints it to stderr).
        let text = info.location().map(|l| failure_record(l.file(), l.line(), l.column()))
            .unwrap_or_else(|| failure_record("", 0, 0));
        record_failure(&text);
    }));
}

pub fn desktop_main() {
    // A final package must load its own UI without reading a profile,
    // contacting the network or allowing a test driver into the package.
    #[cfg(not(any(test, feature = "qa-tools", target_os = "android")))]
    if std::env::args_os().skip(1).eq([std::ffi::OsString::from("--check-install")]) {
        if let Err(err) = check_install() {
            eprintln!("GrinSight: {err}");
            std::process::exit(1);
        }
        return;
    }
    keep_failures();
    let mut args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("GrinSight: {err}");
            std::process::exit(2);
        }
    };
    #[cfg(target_os = "linux")]
    if args.await_update_parent {
        use std::io::IsTerminal;

        let input = std::io::stdin();
        if input.is_terminal() || !update_install::await_update_parent(input.lock()) {
            std::process::exit(2);
        }
    }
    #[cfg(target_os = "linux")]
    if update_install::check_portable_startup().is_err() {
        eprintln!("GrinSight: the portable update may be incomplete. Reinstall from a verified release package.");
        std::process::exit(1);
    }
    let saved_wallet = args.saved_wallet || !args.host_args.iter().any(|arg| arg == "--profile");
    #[cfg(not(target_os = "android"))]
    portable(&mut args);
    if let Some(path) = settings_path(&args) {
        let _ = FAILURE_FILE.set(path.with_file_name("grinsight-last-failure.txt"));
    }
    #[cfg(windows)]
    alt_codes::watch_crashes();
    #[cfg(any(test, feature = "qa-tools"))]
    if let Some(dir) = &args.scenario {
        match scenario::run(dir, &args) {
            Ok(true) => return,
            Ok(false) => std::process::exit(1),
            Err(err) => {
                eprintln!("scenario: {err}");
                std::process::exit(2);
            }
        }
    }
    #[cfg(any(test, feature = "qa-tools"))]
    if let Some(dir) = &args.snapshot {
        if let Err(err) = snapshot::run(dir, &args) {
            eprintln!("snapshot: {err}");
            std::process::exit(1);
        }
        return;
    }
    wallets::apply(&mut args.host_args, saved_wallet);
    run_window(&args);
}

#[cfg(not(any(test, feature = "qa-tools", target_os = "android")))]
fn check_install() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    #[cfg(windows)]
    check_ui_runtime()?;
    #[cfg(target_os = "linux")]
    update_install::check_portable_startup()?;
    struct Offline;
    impl slint::platform::Platform for Offline {
        fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }
    slint::platform::set_platform(Box::new(Offline))?;
    let app = App::new()?;
    fill_common(&app);
    app.window().set_size(slint::PhysicalSize::new(640, 480));
    app.show()?;
    app.hide()?;
    Ok(())
}

// Only the installed/portable self-test checks the Windows loader. A system
// Redistributable on the build machine must not mask a packaging mistake.
#[cfg(all(windows, not(any(test, feature = "qa-tools"))))]
#[allow(unsafe_code)]
fn check_ui_runtime() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::w;
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};

    let exe = std::env::current_exe()?.canonicalize()?;
    let mut buffer = vec![0u16; 32768];
    for name in [w!("msvcp140.dll"), w!("vcruntime140.dll"), w!("vcruntime140_1.dll")] {
        // SAFETY: the names are NUL-terminated literals. These are process
        // imports, so the module stays loaded and the handle is borrowed.
        let length = unsafe {
            let module = GetModuleHandleW(name)?;
            GetModuleFileNameW(Some(module), &mut buffer)
        };
        let n = usize::try_from(length)?;
        if n == 0 || n >= buffer.len() {
            return Err("Cannot locate Windows UI runtime".into());
        }
        let path = std::ffi::OsString::from_wide(buffer.get(..n).ok_or("Invalid module path")?);
        if std::fs::canonicalize(path)?.parent() != exe.parent() {
            return Err("Windows UI runtime loaded from outside the application".into());
        }
    }
    Ok(())
}

fn missing_host(app: &App) {
    fill_common(app);
    app.set_live(true);
    app.set_verified_chip(SharedString::new());
    app.set_verified_good(false);
    app.set_verified_calm(false);
    live::show_gauge(app, None, false);
    live::show_money(app, None);
    app.set_login_note(tr("A part of the program is missing. Install it again.", "Не хватает части программы. Установите её заново.").into());
}

/// Whether anything in the window holds the keyboard focus.
fn has_focus_item(app: &App) -> bool {
    let window = slint::private_unstable_api::re_exports::WindowInner::from_pub(app.window());
    window.focus_item.borrow().upgrade().is_some()
}

/// Android hands the Back key to whatever holds the focus and closes the app
/// when nothing does. A sheet that closes takes the focus away with it, so
/// the focus is given back to the window's own scope whenever it is lost.
fn keep_back_focus(app: &App) -> slint::Timer {
    let weak = app.as_weak();
    app.on_dismiss_popup(move || {
        let Some(app) = weak.upgrade() else { return false };
        let window = slint::private_unstable_api::re_exports::WindowInner::from_pub(app.window());
        if window.active_popups().is_empty() {
            return false;
        }
        window.close_top_popup();
        true
    });
    let weak = app.as_weak();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(150),
        move || {
            let Some(app) = weak.upgrade() else { return };
            if !has_focus_item(&app) {
                app.invoke_hold_back_focus();
            }
        },
    );
    timer
}

/// Opens the wallet window.
fn run_window(args: &Args) {
    let profile = args.host_args.windows(2).find_map(|pair| match pair {
        [flag, value] if flag == "--profile" => Some(Path::new(value)),
        _ => None,
    });
    let run = last_ui_failure::WindowRun(profile);
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    let renderer = desktop_renderer::Renderer::start(settings_path(args)).unwrap_or_else(|_| {
        run.failed();
        eprintln!("GrinSight: could not initialize the window backend");
        std::process::exit(1);
    });
    let Ok(app) = App::new() else {
        run.failed();
        eprintln!("GrinSight: the window cannot be made");
        std::process::exit(1);
    };
    glyphs::wire(&app.global());
    app.global::<Device>().set_phone(cfg!(target_os = "android"));
    #[cfg(windows)]
    secret_clipboard::wire(&app);
    let _back_focus = Some(keep_back_focus(&app));
    #[cfg(not(target_os = "android"))]
    crate::sync::set_layout_notice(args.layout_notice);
    let network_settings = wire_settings(&app, settings_path(args));
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    renderer.wire(&app);
    let _release_watch = release_news::install(&app, args);
    #[cfg(not(target_os = "android"))]
    let _download_watch = update_download::install(&app, args);
    updates::clean_legacy(args);
    if args.update_failed {
        let news = app.global::<crate::ui::ReleaseNews>();
        news.set_previous_install_failed(true);
        news.set_menu_open(true);
    }
    app.set_tor_on(!tor_off());
    app.set_nostr_on(!nostr_off());
    // The host lives as long as the window; dropping it locks the profile.
    let _live = match (&args.host, args.layout_error) {
        (_, true) if args.profile_choice_error => {
            fill_common(&app);
            app.set_profile_unavailable(true);
            app.set_live(true);
            app.set_login_note(tr("Saved profile unavailable. Choose a profile in Options → Find profiles.", "Выбранный профиль недоступен. Откройте «Опции → Поиск профилей».").into());
            None
        }
        (_, true) => {
            fill_common(&app);
            app.set_live(true);
            app.set_login_note(tr(
                "The wallet storage could not be opened. Close other copies of GrinSight and try again.",
                "Не удалось открыть папки кошелька. Закройте другие копии GrinSight и повторите.",
            ).into());
            None
        }
        (Some(host), false) => match live::Live::start(&app, host, &args.host_args, network_settings) {
            Ok(live) => Some(live),
            Err(err) => {
                fill_common(&app);
                app.set_login_note(format!("{} {err}", tr("The wallet did not start:", "Кошелёк не запустился:")).into());
                None
            }
        },
        (None, false) => {
            missing_host(&app);
            None
        }
    };
    #[cfg(windows)]
    if args.update_start && _live.is_none() {
        std::process::exit(1);
    }
    #[cfg(not(target_os = "android"))]
    if let Some(host) = &args.host {
        live::profiles::wire(&app, host, &args.host_args, args.installed_layout);
    }
    // An invisible process can keep the profile locked. Give workers a short
    // shutdown window, then rely on normal journal recovery if a child hangs.
    let weak = app.as_weak();
    app.window().on_close_requested(move || {
        if let Some(app) = weak.upgrade() {
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            side_window::remember(&app);
            main_window_closing(&app);
        }
        live::apart::close_all();
        end_within(CLOSE_GRACE);
        slint::CloseRequestResponse::HideWindow
    });
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    side_window::open(&app);
    live::idle_lock::watch(app.window());
    let shown = app.show();
    let ran = shown.and_then(|()| {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        renderer.shown(&app);
        #[cfg(windows)]
        window_bounds::fit_on_open(app.window());
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        side_window::follow(&app, settings_path(args));
        // Backups belong to a previous release. Keep them until the new
        // window and host have started successfully.
        if _live.is_some() {
            update_install::finish_startup(args);
        }
        // Handle Windows Alt+numpad input.
        #[cfg(windows)]
        alt_codes::start();
        let result = slint::run_event_loop();
        // another program may hold the clipboard for a moment
        for _ in 0..6 {
            if app.invoke_clear_copied_words() { break; }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        app.hide()?;
        result
    });
    end_within(CLOSE_GRACE);
    if ran.is_err() {
        run.failed();
        std::process::exit(1);
    }
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    renderer.closed();
}

/// What the main window lets go of when it is closed.
pub(crate) fn main_window_closing(app: &ui::App) {
    app.invoke_clear_copied_words();
}

/// How long the program may go on after its window is closed (O56).
const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(12);

/// Ends the process after `grace`, unless it has ended by itself before.
fn end_within(grace: std::time::Duration) {
    let _ = std::thread::Builder::new().name("close".into()).spawn(move || {
        std::thread::sleep(grace);
        std::process::exit(0);
    });
}

/// Android: Slint's NativeActivity calls this. The wallet's programs are
/// packed as `lib*.so` files next to this library (the one folder of an
/// app Android lets it run programs from); the profile and the guard live
/// in the app's private storage.
#[cfg(target_os = "android")]
#[allow(unsafe_code)] // `no_mangle` only: the name NativeActivity looks for
#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    let data = app.internal_data_path();
    if let Some(data) = data.clone() {
        contact_card_android::init(data.clone());
        export_android::init(data.clone());
        live::sweep_copies(&data, "gst-");
        live::sweep_copies(&data, "gsz-");
        screen_guard::init(data);
    }
    if slint::android::init_with_event_listener(app, mobile_visibility::event).is_err() {
        return;
    }
    let mut args = Args::default();
    if let (Some(dir), Some(data)) = (native_lib_dir(), data) {
        let program = |name: &str| dir.join(format!("lib{name}.so"));
        let text = |p: PathBuf| p.to_string_lossy().into_owned();
        args.host = Some(program("fly_paycore_host"));
        args.host_args = vec![
            "--profile".into(),
            text(data.join("profile")),
            "--guard-dir".into(),
            text(data.join("guard")),
            "--chain".into(),
            text(program("fly_chain")),
            "--onion".into(),
            text(program("fly_onion")),
            "--transport".into(),
            text(program("fly_mailbox")),
            "--relay".into(),
            DEFAULT_RELAY.into(),
        ];
    }
    // the service starts the wallet process on the same choice (WalletChoice.java)
    wallets::apply(&mut args.host_args, true);
    run_window(&args);
}

/// The folder this library was loaded from (the app's native library
/// folder), read from this process's own memory map.
#[cfg(target_os = "android")]
fn native_lib_dir() -> Option<PathBuf> {
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    maps.lines()
        .filter_map(|line| line.split_whitespace().last())
        .find(|path| path.ends_with("/libfly_ui.so"))
        .and_then(|path| Path::new(path).parent().map(Path::to_path_buf))
}

#[cfg(any(test, feature = "qa-tools"))]
mod sample;
#[cfg(any(test, feature = "qa-tools"))]
use sample::{fill_sample, SAMPLE_ADDRESS};
#[cfg(any(test, feature = "qa-tools"))]
mod snapshot;

/// `fly-ui --scenario <folder> --host <fly-paycore-host> --profile <folder>
/// --guard-dir <folder>`: drives the real window logic against the real
/// host without a window, step by step, and writes `scenario.log` and
/// pictures into `<folder>`. Two Testnet profiles are made under the given
/// profile and guard folders (`a`, `b`), which must not exist yet. The
/// words of the throwaway wallet stay in memory: never written to the log
/// or drawn.
#[cfg(any(test, feature = "qa-tools"))]
mod scenario;

#[cfg(test)]
mod screenshot_choice_tests;

#[cfg(test)]
mod version_tests;
