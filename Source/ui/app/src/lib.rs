//! The interface of GrinSight (library: the desktop program and the
//! Android app share it).
//!
//! With `--host <fly-paycore-host> --profile <folder> [host options]` it
//! starts the wallet process and shows the real wallet: the password goes to
//! the host, the screens are filled from `paycore.*` answers. Without
//! `--host` it shows the screens on sample data. Text from others, amounts
//! and addresses go through `fly-safe-display` before they reach a screen.
//! The interface holds no keys.
//!
//! `fly-ui --snapshot <folder> [...]` draws every screen in every theme
//! without a window (software renderer) and writes BMP files: for checking
//! the screens on a machine without a display. With `--host` it creates a
//! Testnet profile with a throwaway password in the given profile folder if
//! there is none, opens it and draws what the host says.
// `deny`, not `forbid`: the code Slint generates allows `unsafe` inside itself;
// our own code still may not use it.
#![deny(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

#[allow(clippy::all, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
mod ui {
    slint::include_modules!();
}

#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;
mod contact_card;
#[cfg(target_os = "android")]
mod contact_card_android;
mod event_log;
mod export;
#[cfg(target_os = "android")]
mod export_android;
mod files;
mod mobile_visibility;
mod screen_guard;
mod wallets;
mod words;
mod commands;
#[cfg(test)]
mod keys_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod login_layout_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod package01_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod card_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod send_contact_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod marketplace_layout_tests;
mod language;
mod last_ui_failure;
mod live;
mod qr;
mod release_news;
#[path = "../../../paycore/host/src/relay_preferences.rs"]
mod relay_preferences;
mod sync;
#[path = "../../../paycore/host/src/app_layout.rs"]
mod app_layout;
mod tor;
mod update_install;
mod updates;

use fly_safe_display::{address, amount, foreign_line, NAME_CHARS, NANO};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use ui::{App, ChatLine, Contact, Device, Op, OpLine, Problem, Settings, SyncRow, Theme, ThemeName, Waiting};

/// Sample words for drawing the creation screen. Not a wallet: made-up
/// words in the shape of a phrase.
const SAMPLE_WORDS: [&str; 24] = [
    "sample", "not", "a", "wallet", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty",
    "twenty1", "twenty2", "twenty3", "twenty4",
];

/// Fills the windows over the main screen with sample values, for snapshots.
fn fill_sample_sheets(app: &App) {
    app.set_contact_names(model(vec![name(tr("Anna", "Аня")), name(tr("Paul", "Павел")), name(tr("“Coffee shop”", "«Кофейня»"))]));
    app.set_address_full(SAMPLE_ADDRESS.into());
    app.set_out_title(tr("Hand it to the recipient", "Передайте получателю").into());
    app.set_out_note(tr("Send this text to the recipient any way you like. They paste it into their wallet and send a reply back — paste the reply below.", "Отправьте этот текст получателю любым способом. Он вставит его в свой кошелёк и пришлёт ответ — вставьте ответ ниже.").into());
    app.set_out_text("BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.".into());
    app.set_out_wants_reply(true);
    app.set_sign_amount(amount(NANO / 2).into());
    app.set_sign_fee(amount(23_500_000).into());
    app.set_sign_total(amount((NANO / 2).saturating_add(23_500_000)).into());
    app.set_sign_who(name(tr("Anna", "Аня")));
    app.set_sign_who_note("".into());
    let groups: Vec<SharedString> = match address(SAMPLE_ADDRESS) {
        Ok(a) => a.groups.into_iter().map(SharedString::from).collect(),
        Err(_) => Vec::new(),
    };
    app.set_sign_who_groups(model(groups.clone()));
    app.set_sign_can_cancel(true);
    app.set_rel_note(tr("A payment of 0.50 GRIN was prepared before this wallet was restored from an older copy. The wallet no longer knows whether it was signed after that copy was taken, so it will not sign it and keeps the money in reserve.", "Платёж на 0.50 GRIN был подготовлен до того, как этот кошелёк восстановили из более старой копии. Кошелёк больше не знает, подписывали ли его после той копии, поэтому не подпишет его и держит деньги в резерве.").into());
    app.set_inv_amount(amount(NANO.saturating_mul(3) / 2).into());
    app.set_inv_fee(amount(23_500_000).into());
    app.set_inv_total(amount((NANO.saturating_mul(3) / 2).saturating_add(23_500_000)).into());
    app.set_inv_until(tr("The invoice can be paid before block 4117000.", "Счёт можно оплатить до блока 4117000.").into());
    app.set_in_amount(amount(NANO).into());
    app.set_in_from(tr("An address that is not in your contacts", "Адрес не из ваших контактов").into());
    app.set_in_from_note(tr("Check the address with the sender some other way.", "Сверьте адрес с отправителем по другому каналу.").into());
    app.set_in_from_groups(model(groups));
    app.set_words(model(SAMPLE_WORDS.iter().map(|w| SharedString::from(*w)).collect()));
    app.set_words_line(SAMPLE_WORDS.join(" ").into());
    app.set_chat_name(name(tr("Anna", "Аня")));
    app.set_chat_picked_at_start(0);
    app.set_chat_can_write(true);
    let line = |mine: bool, text: &str, when: &str, state: &str, warn: bool| ChatLine {
        mine,
        text: fly_safe_display::foreign_text(text, fly_safe_display::MESSAGE_CHARS).text.into(),
        when: when.into(),
        state: state.into(),
        warn,
        kind: 0, link: Default::default(),
    };
    let mark = |kind: i32, text: &str, state: &str| ChatLine { mine: true, text: text.into(), when: SharedString::new(), state: state.into(), warn: false, kind, link: Default::default() };
    app.set_chat_lines(model(vec![
        mark(2, tr("Today", "Сегодня"), ""),
        line(false, tr("Hi! Can you send 0.5 for lunch?\nhttps://example.com — a link is shown as text only", "Привет! Скинешь 0.5 за обед?\nhttps://example.com — ссылка только текстом"), tr("2 h ago", "2 ч назад"), "", false),
        line(true, tr("Sure, sending now", "Да, сейчас отправлю"), tr("2 h ago", "2 ч назад"), tr("Relay accepted the message", "Релей принял сообщение"), false),
        mark(1, &fill(tr("You sent {} GRIN", "Вы отправили {} GRIN"), &[&amount(NANO / 2)]), tr("in a block · confirmations: 10", "в блоке · подтверждений: 10")),
        line(false, tr("Got it, thanks 🙂", "Пришло, спасибо 🙂"), tr("1 h ago", "1 ч назад"), "", false),
        line(true, tr("Great", "Отлично"), tr("just now", "только что"), tr("waiting to be delivered", "ждёт доставки"), false),
        line(true, tr("This went out while the network was down", "Это ушло, когда сеть лежала"), "21.11.2026", tr("not sent: the delivery window closed", "не отправлено: окно доставки закрылось"), true),
    ]));
    app.set_all_ops(model(vec![
        OpLine { who: name(tr("Anna", "Аня")), sub: tr("waiting for your signature", "ждёт вашей подписи").into(), amount: format!("−{}", amount(NANO / 2)).into(), tone: 2, show: true, cancel: false, cancelled: false, block: "—".into(), incoming: false, contact: name(tr("Anna", "Аня")), ..Default::default() },
        OpLine { who: name(tr("Paul", "Павел")), sub: tr("in block 4 118 590", "в блоке 4 118 590").into(), amount: format!("+{}", amount(2 * NANO)).into(), tone: 1, show: false, cancel: false, cancelled: false, block: "4 118 590".into(), incoming: true, contact: SharedString::new(), ..Default::default() },
    ]));
    app.set_op_contacts(model(vec![name(tr("Anna", "Аня"))]));
    let out = |value: u64, block: &str, state: &str, free: bool, kept: bool, account: i32| ui::OutLine {
        amount: amount(value).into(), block: block.into(), state: state.into(), free, kept, picked: false, account, held: !free,
        // 0.5.2B-ref: a standard key shows its number
        key: if account == 1 { "7".into() } else { SharedString::new() },
    };
    app.set_outs(model(vec![
        out(20 * NANO, "4 117 902", "", true, true, 1),
        out(4 * NANO + 137_000_000, "4 118 590", "", true, false, 2),
        out(NANO / 2, "4 118 611", tr("held by a payment under way", "занят платежом в пути"), false, false, 0),
    ]));
    // 0.5.2B-ref: one output of the sample is seen only by GrinSight
    app.global::<ui::StandardKeys>().set_hidden(1);
    app.global::<ui::StandardKeys>().set_ready(true);
    app.set_identity_made(true);
    app.set_ask(model(vec![3, 11, 20]));
}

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

/// The wallet process's arguments as the owner's choices make them, from
/// the arguments the program has for everything switched on. Nostr off:
/// no message program. Tor off: the wallet process is told so with the
/// chain program's flag, and starts nothing that needs Tor until the
/// switch is turned (K193) - so the programs stay named. Without a chain
/// program there is no such flag, and what needs Tor is not named at
/// all. The consent to the direct way is passed as it is.
pub(crate) fn chosen_args(base: &[String], direct: bool, tor_off: bool, nostr_off: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(base.len().saturating_add(2));
    let unflagged = tor_off && !base.iter().any(|a| a == "--chain");
    let mut it = base.iter();
    while let Some(arg) = it.next() {
        let dropped = match arg.as_str() {
            "--transport" | "--relay" => unflagged,
            "--onion" => unflagged,
            "--chain-direct-post" | "--chain-no-tor" | "--nostr-off" => {
                // said anew below, never twice
                continue;
            }
            _ => false,
        };
        if dropped {
            // the value goes with its name
            let _ = it.next();
        } else {
            out.push(arg.clone());
        }
    }
    if out.iter().any(|a| a == "--chain") {
        if tor_off {
            out.push("--chain-no-tor".into());
        }
        if direct {
            out.push("--chain-direct-post".into());
        }
    }
    if nostr_off && out.iter().any(|a| a == "--transport") {
        out.push("--nostr-off".into());
    }
    out
}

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
    app.global::<Settings>().set_font_license(include_str!("../fonts/LICENSE-WalletCJK.txt").into());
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
        ThemeName::Emerald => "emerald",
        ThemeName::Ice => "ice",
        ThemeName::Honey => "honey",
        ThemeName::Mono => "mono",
        ThemeName::Instrument => "instrument",
    }
}

fn tint_word(tint: ui::Tint) -> &'static str {
    match tint {
        ui::Tint::Cyan => "cyan",
        ui::Tint::Honey => "honey",
        ui::Tint::Mono => "mono",
        ui::Tint::Emerald => "emerald",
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

const UI_FIELDS: &[&str] = &[
    "lang", "theme", "direct", "delivery", "tor", "nostr", "received", "history-hidden",
    "gather", "requisites", "problems", "tor_blocked", "auto-finalize-contacts",
    "connection_way", "connection_checked", "direct_consent", "direct_no_ask", "direct_launches",
    "other-coins", "look", "tint", "screenshots", "first-steps", "welcome", "interface",
];

fn parse_ui_preferences(text: &str) -> UiPreferences {
    text.lines().take(32).filter_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        let key = UI_FIELDS.iter().copied().find(|known| *known == key)?;
        Some((key, value.to_owned()))
    }).collect()
}

fn lock_ui_preferences(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    let directory = settings_directory(path);
    std::fs::create_dir_all(directory)?;
    #[cfg(not(target_os = "emscripten"))]
    {
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(directory.join("ui.lock"))?;
        lock.try_lock().map_err(std::io::Error::other)?;
        Ok(Some(lock))
    }
    #[cfg(target_os = "emscripten")]
    Ok(None)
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

fn ui_preferences(app: &App) -> UiPreferences {
    let settings = app.global::<Settings>();
    let mut values = UiPreferences::from([
        ("lang", settings.get_language().to_string()),
        // 0.4.9A: the theme is kept under `look`; the `theme` of earlier
        // versions is left as it was and no longer read, so that everyone
        // starts once on Прибор and may pick an old theme again
        ("look", theme_word(app.global::<Theme>().get_name()).into()),
        ("tint", tint_word(app.global::<Theme>().get_tint()).into()),
        // 0.5.2B: Прибор, the stable interface, or Лента, in active testing
        ("interface", if app.global::<Theme>().get_flow() { "flow" } else { "instrument" }.into()),
        ("delivery", if settings.get_by_hand() { "hand" } else { "tor" }.into()),
        ("auto-finalize-contacts", if settings.get_auto_finalize_contacts() { "on" } else { "off" }.into()),
        ("requisites", if settings.get_requisites_collapsed() { "collapsed" } else { "expanded" }.into()),
    ]);
    if confirmations() != 0 { values.insert("received", confirmations().to_string()); }
    if history_hidden() != 0 { values.insert("history-hidden", history_hidden().to_string()); }
    if gather() { values.insert("gather", "on".into()); }
    if settings.get_problems_collapsed() { values.insert("problems", "collapsed".into()); }
    if settings.get_other_coins_enabled() { values.insert("other-coins", "on".into()); }
    if settings.get_first_steps_hidden() { values.insert("first-steps", "hidden".into()); }
    if settings.get_welcome_done() { values.insert("welcome", "done".into()); }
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

/// Merge this window's changed fields against the latest settings on disk.
fn merge_ui_preferences(path: &Path, before: &UiPreferences, desired: &UiPreferences) -> std::io::Result<()> {
    let _lock = lock_ui_preferences(path)?;
    let mut latest = read_ui_preferences(path)?;
    for &key in UI_FIELDS {
        if before.get(key) != desired.get(key) {
            if let Some(value) = desired.get(key) {
                latest.insert(key, value.clone());
            } else {
                latest.remove(key);
            }
        }
    }
    sync_settings_directory(&replace_ui_preferences(path, latest)?)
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

    pub(crate) fn read(&self) -> std::io::Result<LockedNetwork> {
        let Some(path) = &self.path else {
            return Ok(LockedNetwork { configuration: self.configuration(NetworkPolicy::default()), _lock: None });
        };
        let lock = lock_ui_preferences(path)?;
        let policy = NetworkPolicy::from_saved(&read_ui_preferences(path)?);
        sync_settings_directory(settings_directory(path))?;
        Ok(LockedNetwork { configuration: self.configuration(policy), _lock: lock })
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
        Ok(NetworkWrite::Written(LockedNetwork { configuration: self.configuration(policy), _lock: lock }))
    }
}

#[cfg(not(target_os = "emscripten"))]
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

/// Reads the saved choices (English and Прибор when there are none) and makes
/// the buttons save them again.
fn wire_settings(app: &App, path: Option<PathBuf>) -> NetworkSettings {
    let network = NetworkSettings { path: path.clone(), relay_directory: None };
    let mut language = None;
    // 0.4.9A: Прибор is the only theme; an older theme comes back as its colour
    let mut look_tint: Option<ui::Tint> = None;
    let mut tint: Option<ui::Tint> = None;
    let mut network_policy = NetworkPolicy::default();
    let mut screenshots: Option<&'static str> = None;
    let mut flow = false;
    if let Some(text) = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
        network_policy = NetworkPolicy::from_saved(&parse_ui_preferences(&text));
        for line in text.lines().take(32) {
            match line.trim() {
                word if word.starts_with("lang=") => language = word.strip_prefix("lang=").and_then(language::known),
                "gather=on" => set_gather(true),
                word if word.starts_with("received=") => {
                    if let Some(count) = word.strip_prefix("received=").and_then(|n| n.parse::<u64>().ok()).filter(|n| (1..=1000).contains(n)) {
                        set_confirmations(count);
                    }
                }
                word if word.starts_with("history-hidden=") => {
                    if let Some(through) = word.strip_prefix("history-hidden=").and_then(|n| n.parse::<u64>().ok()) {
                        set_history_hidden(through);
                    }
                }
                "delivery=hand" => app.global::<Settings>().set_by_hand(true),
                "auto-finalize-contacts=off" => app.global::<Settings>().set_auto_finalize_contacts(false),
                "other-coins=on" => app.global::<Settings>().set_other_coins_enabled(true),
                "first-steps=hidden" => app.global::<Settings>().set_first_steps_hidden(true),
                "welcome=done" => app.global::<Settings>().set_welcome_done(true),
                "interface=flow" => flow = true,
                "screenshots=on" => screenshots = Some("on"),
                "screenshots=off" => screenshots = Some("off"),
                "requisites=collapsed" => app.global::<Settings>().set_requisites_collapsed(true),
                "requisites=expanded" => app.global::<Settings>().set_requisites_collapsed(false),
                "problems=collapsed" => app.global::<Settings>().set_problems_collapsed(true),
                "look=emerald" => look_tint = Some(ui::Tint::Emerald),
                "look=ice" => look_tint = Some(ui::Tint::Cyan),
                "look=honey" => look_tint = Some(ui::Tint::Honey),
                "look=mono" => look_tint = Some(ui::Tint::Mono),
                "look=instrument" => look_tint = None,
                "tint=cyan" | "tint=ice" => tint = Some(ui::Tint::Cyan),
                "tint=honey" => tint = Some(ui::Tint::Honey),
                "tint=mono" => tint = Some(ui::Tint::Mono),
                "tint=emerald" => tint = Some(ui::Tint::Emerald),
                _ => {}
            }
        }
    }
    app.global::<Theme>().set_name(ThemeName::Instrument);
    // 0.5.2B: Лента only on a computer, and only when the owner chose it
    app.global::<Theme>().set_flow(flow && !cfg!(target_os = "android"));
    if let Some(chosen) = look_tint.or(tint) {
        app.global::<Theme>().set_tint(chosen);
    }
    // 0.4.9C: screenshots are allowed on a phone unless the owner switched
    // them off; a mark left by an earlier run does not decide it. The pages
    // of the password and of the words stay closed either way.
    let settings = app.global::<Settings>();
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
    let mut initial = ui_preferences(app);
    if language.is_none() { initial.remove("lang"); }
    let saved = std::cell::RefCell::new(initial);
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
        live::say_again(&app);
        let (en, ru) = NOTE.with(|n| *n.borrow());
        if !en.is_empty() && !app.get_login_note().is_empty() {
            app.set_login_note(tr(en, ru).into());
        }
        let Some(path) = &path else { return true };
        let desired = ui_preferences(&app);
        let written = merge_ui_preferences(path, &saved.borrow(), &desired).is_ok();
        if written { *saved.borrow_mut() = desired; }
        app.global::<Settings>().set_save_failed(!written);
        written
    });
    network
}

/// The program's version: the one line every build takes its number from.
/// The scripts that pack the Windows installer, the APK and the Linux and
/// macOS packages read it here, so the window and the package it came in
/// cannot name different versions.
pub const APP_VERSION: &str = "0.5.2B";

/// Shows the synchronisation block and the troubles of this session.
pub(crate) fn show_sync(app: &App, facts: &sync::Facts, journal: &sync::Journal) {
    let rows: Vec<SyncRow> = sync::rows(facts).into_iter().map(|r| SyncRow { label: r.label.into(), value: r.value.into(), tone: r.tone }).collect();
    app.set_sync_rows(model(rows));
    app.set_search_active(facts.search.as_ref().is_some_and(|s| s.state == "reading"));
    app.set_search_progress(facts.search.as_ref().and_then(sync::Search::fraction).unwrap_or(-1.));
    // the stages of following the network, each as it stands, and what else the chain process says
    let stages: Vec<SyncRow> = sync::stages(facts).into_iter().map(|r| SyncRow { label: r.label.into(), value: r.value.into(), tone: r.tone }).collect();
    app.set_sync_stages(model(stages));
    app.set_sync_rest(model(sync::chain_rest(facts).into_iter().map(SharedString::from).collect()));
    // the state of both Tors, said outright
    let (messages, transactions) = sync::tor_lines(facts, direct());
    app.set_tor_on(!facts.tor_off);
    app.set_nostr_on(!facts.nostr_off);
    app.set_tor_line(messages.0.into());
    app.set_tx_line(transactions.0.into());
    app.set_tx_good(transactions.1);
    // 0.4.9A: the two lamps of the main screen
    let lamps = app.global::<ui::Lamps>();
    let (tone, words, hint) = sync::tor_lamp(facts);
    lamps.set_tor_tone(tone);
    lamps.set_tor(words.into());
    lamps.set_tor_hint(hint.into());
    let (tone, words, hint) = sync::nostr_lamp(facts);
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
    let mut words = sync::chain_words(facts);
    words.extend(sync::address_words(facts));
    app.set_sync_words(model(words.into_iter().map(SharedString::from).collect()));
    show_problems(app, journal);
}

fn show_problems(app: &App, journal: &sync::Journal) {
    app.set_active_problems(i32::try_from(journal.active_count()).unwrap_or(i32::MAX));
    let now = live::unix_now();
    let row = |entry: &sync::Entry| {
        let (what, help) = sync::words(entry.trouble.kind);
        let when = live::when(entry.at, now);
        Problem {
            when: if entry.open { when.into() } else { fill(tr("{} · gone", "{} · прошло"), &[&when]).into() },
            what: what.into(),
            detail: entry.trouble.detail.clone().into(),
            help: help.into(),
            open: entry.open,
            // O66: offered only while the trouble is there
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
    format!("{} {:02}:{:02}:{:02} UTC", live::civil_date(at), at / 3600 % 24, at / 60 % 60, at % 60)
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
    let text = if lines.is_empty() { String::new() } else { format!("GrinSight {APP_VERSION}\n{}", lines.join("\n")) };
    // Polling the same failures must not replace the rows under a reader or clear Copy feedback.
    if app.get_problem_report_text().as_str() != text {
        app.set_problem_report_rows(model(rows));
        app.set_problem_report_text(text.into());
    }
}

/// Made-up facts for the sample screens only.
fn sample_facts() -> sync::Facts {
    let part = |phase: &str| sync::Part { configured: true, phase: phase.into(), starts: 1, ..sync::Part::default() };
    sync::Facts {
        sync_phases: None,
        genesis: Default::default(),
        maturity: Default::default(),
        answered: true,
        history_read: Some(true),
        contacts_read: Some(true),
        wallet_info_answered: true,
        branch_budget_exceeded: false,
        chain: sync::Part { problem: "headers verified to 4118626 from a release starting point: public nodes of two operators named it when it was made (4115520); blocks applied to the tip, 4118626; the tip is confirmed by public nodes".into(), ..part("ready") },
        checkpoint: Default::default(),
        transport: part("ready"),
        auto_receive_error: String::new(),
        onion: part("listening"),
        onion_failed: Vec::new(),
        state: Some("at_tip".into()),
        wallet_height: Some(4_118_626),
        selected_height: Some(4_118_626),
        status_answered: true,
        confirmed_time: Some(1_795_480_000),
        k_conf: Some(10),
        search: Some(sync::Search { state: "done".into(), next: None, pieces: 310, found: 3, gone: 1 }),
        tor_off: false,
        nostr_off: false,
        direct_chat: false,
        socks_chat: false,
        payments_without_tor: false,
        legacy_bridges_unreadable: false,
    }
}

fn sample_journal() -> sync::Journal {
    let mut journal = sync::Journal::default();
    let trouble = sync::Trouble { kind: sync::Kind::DeliveryProblem, detail: "relay wss://relay.floonet.dev: no answer".into() };
    let now = live::unix_now();
    journal.note(now.saturating_sub(1500), std::slice::from_ref(&trouble));
    journal.note(now.saturating_sub(900), &[]);
    journal
}

/// A made-up address of the right form, for the sample screens only.
pub(crate) const SAMPLE_ADDRESS: &str = "grin16ftxnj66xzq76xgk2958h5jy0qjgmwafcchw2ujts6thug24msxj6pathw";

fn name(text: &str) -> SharedString {
    foreign_line(text, NAME_CHARS).text.into()
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

pub(crate) fn fill_common(app: &App) {
    app.set_app_version(format!("v{APP_VERSION}").into());
    // a QR code is drawn the same way on every screen, the sample ones too
    live::wire_qr(app);
    app.set_version(fill(tr("GrinSight {} · a wallet for people", "GrinSight {} · кошелёк для людей"), &[APP_VERSION]).into());
    app.set_start_point(tr("Default: the release starting point. Choose verification from the first block in Details after unlocking.", "По умолчанию используется точка из выпуска. После входа в разделе «Подробнее» можно выбрать проверку от первого блока.").into());
    app.set_own_nodes(tr("None · up to 4, they get transactions first", "Не заданы · до 4, получат транзакции первыми").into());
}

fn fill_sample(app: &App) {
    fill_common(app);
    // The sample screens offer every delivery route.
    app.global::<crate::ui::Glaux>().set_available(true);
    app.set_tor_address(true);
    app.set_send_to(-2);
    app.set_wallet_name(name("55555"));
    app.set_network("MAINNET".into());
    app.set_balance(amount(24_137_000_000).into());
    app.set_balance_note(fill(tr("can be spent · in reserve {} · in all {}", "можно тратить · в резерве {} · всего {}"), &[&amount(NANO / 2), &amount(24_697_000_000)]).into());
    app.set_incoming(fill(tr("Coming in: {} GRIN · waiting for a block", "Входит {} GRIN · ждёт блока"), &[&amount(60_000_000)]).into());
    app.set_verified(tr("to the tip, 4 118 626 · confirmed by Grincoin.org and Grin.money", "до вершины 4 118 626 · её подтвердили Grincoin.org и Grin.money").into());
    live::show_gauge(app, Some(live::gauge(4_090_000, 4_118_626, 4_118_626)), true);
    live::show_money(app, Some((24_137_000_000, NANO / 2, 0, 0, false)));
    let groups: Vec<SharedString> = match address(SAMPLE_ADDRESS) {
        Ok(a) => a.groups.into_iter().map(SharedString::from).collect(),
        Err(_) => vec![tr("address with a mistake", "адрес с ошибкой").into()],
    };
    app.set_address_groups(model(groups));
    app.set_phrase_label(tr("Message key", "Ключ Nostr").into());
    app.set_phrase("npub1…".into());

    app.set_waiting(model(vec![
        Waiting { who: name(tr("Anna", "Аня")), what: fill(tr("replied to the payment of {} GRIN — your signature is needed", "ответила на платёж {} GRIN — нужна ваша подпись"), &[&amount(NANO / 2)]).into(), action: tr("Sign", "Подписать").into(), second: "".into() },
        Waiting { who: tr("Incoming", "Входящий").into(), what: fill(tr("{} GRIN from grin18z5…9h2ykv — accept?", "{} GRIN от grin18z5…9h2ykv — принять?"), &[&amount(NANO)]).into(), action: tr("Accept", "Принять").into(), second: tr("Decline", "Отклонить").into() },
    ]));
    app.set_contacts(model(vec![
        Contact { initial: tr("A", "А").into(), name: name(tr("Anna", "Аня")), last: tr("waiting for a signature", "ждёт подписи").into(), attention: true, traded: false, checked: false, mismatch: false, phrase: 0, peer_check_hint: false, time: tr("2 h ago", "2 ч назад").into(), unread: 0 },
        Contact { initial: tr("P", "П").into(), name: name(tr("Paul", "Павел")), last: tr("Thanks, it arrived", "Спасибо, дошло").into(), attention: false, traded: true, checked: true, mismatch: false, phrase: 0, peer_check_hint: false, time: tr("1 h ago", "1 ч назад").into(), unread: 2 },
        Contact { initial: tr("C", "К").into(), name: name(tr("“Coffee shop”", "«Кофейня»")), last: tr("invoice paid", "счёт оплачен").into(), attention: false, traded: false, checked: false, mismatch: false, phrase: 0, peer_check_hint: false, time: "21.11.2026".into(), unread: 0 },
    ]));
    app.set_recent_contacts(model(vec![1, 0, 2]));
    app.set_ops(model(vec![
        Op { who: name(tr("Anna", "Аня")), sub: tr("waiting for your signature", "ждёт вашей подписи").into(), amount: format!("−{}", amount(NANO / 2)).into(), tone: 2, show: true, cancel: false, cancelled: false },
        Op { who: tr("Incoming", "Входящий").into(), sub: tr("in the network, waiting for a block", "в сети, ждёт блока").into(), amount: format!("+{}", amount(60_000_000)).into(), tone: 2, show: false, cancel: false, cancelled: false },
        Op { who: name(tr("Paul", "Павел")), sub: tr("in block 4 118 590 · proof", "в блоке 4 118 590 · доказательство").into(), amount: format!("+{}", amount(2_000_000_000)).into(), tone: 1, show: false, cancel: false, cancelled: false },
        Op { who: name(tr("“Coffee shop”", "«Кофейня»")), sub: tr("invoice paid · in block 4 118 402", "счёт оплачен · в блоке 4 118 402").into(), amount: format!("−{}", amount(120_000_000)).into(), tone: 0, show: false, cancel: false, cancelled: false },
    ]));
    app.set_files_path(tr("C:\\Users\\you\\AppData\\Local\\GrinSight\\data", "C:\\Users\\вы\\AppData\\Local\\GrinSight\\data").into());
    app.set_guard_path(tr("C:\\Users\\you\\AppData\\Local\\GrinSight\\guard", "C:\\Users\\вы\\AppData\\Local\\GrinSight\\guard").into());
    app.set_tor_line(tr("Tor is connected · messages and transactions go through it", "Tor подключён · сообщения и транзакции идут через него").into());
    show_sync(app, &sample_facts(), &sample_journal());
    app.set_auto_known(true);
    app.set_auto_on(true);
    app.set_auto_receive(tr("Verified Nostr contacts are accepted automatically. Direct Tor payments require your approval.", "Платежи от подтверждённых контактов Nostr принимаются автоматически. Входящие напрямую по Tor требуют вашего согласия.").into());
    let weak = app.as_weak();
    app.on_enter(move |_| {
        if let Some(app) = weak.upgrade() {
            app.set_page(1);
        }
    });
    let weak = app.as_weak();
    app.on_leave(move || {
        if let Some(app) = weak.upgrade() {
            app.set_page(0);
        }
    });
}

/// What the command line asked for.
#[derive(Default)]
pub struct Args {
    snapshot: Option<PathBuf>,
    scenario: Option<PathBuf>,
    host: Option<PathBuf>,
    /// Passed to the host as they are (none of them secret).
    host_args: Vec<String>,
    installed_layout: bool,
    saved_wallet: bool,
    layout_notice: Option<app_layout::Notice>,
    layout_error: bool,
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
            "--snapshot" => args.snapshot = Some(it.next().ok_or("--snapshot needs a folder")?.into()),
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
fn portable(args: &mut Args) {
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
    match layout {
        Ok(layout) if selected_guard => guard_args(args, layout.guard),
        Ok(_) => {}
        Err(_) => args.layout_error = true,
    }
}

/// The desktop program: arguments from the command line, the portable
/// layout when started without them.
pub fn desktop_main() {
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
    portable(&mut args);
    // several wallets side by side: open the one chosen last; drawn pictures and scenarios keep their own folder
    if args.snapshot.is_none() && args.scenario.is_none() {
        wallets::apply(&mut args.host_args, saved_wallet);
    }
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
    if let Some(dir) = &args.snapshot {
        if let Err(err) = snapshot::run(dir, &args) {
            eprintln!("snapshot: {err}");
            std::process::exit(1);
        }
        return;
    }
    run_window(&args);
}

fn missing_host(app: &App) {
    fill_common(app);
    app.set_live(true);
    app.set_verified_chip(SharedString::new());
    app.set_verified_good(false);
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
    let Ok(app) = App::new() else {
        run.failed();
        eprintln!("GrinSight: the window cannot be made");
        std::process::exit(1);
    };
    app.global::<Device>().set_phone(cfg!(target_os = "android"));
    app.global::<Device>().set_windows_font(cfg!(windows));
    // 0.5.2A: on the desktop too, so the keys of the line always reach it
    let _back_focus = Some(keep_back_focus(&app));
    crate::sync::set_layout_notice(args.layout_notice);
    let network_settings = wire_settings(&app, settings_path(args));
    // 0.5.2B: the interface is the owner's choice (wire_settings); with Лента
    // the first wallet opened shows the first window, unless closed for good
    app.global::<ui::Welcome>().set_armed(true);
    let _release_watch = release_news::install(&app, args);
    let _update_watch = updates::wire(&app, args);
    if args.update_failed {
        updates::show_install_failure(&app);
    }
    app.set_direct_post(direct());
    app.set_tor_on(!tor_off());
    app.set_nostr_on(!nostr_off());
    // The host lives as long as the window; dropping it locks the profile.
    let _live = match (&args.host, args.layout_error) {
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
        live::profiles::wire(&app, host, &args.host_args);
    }
    // O56: a closed window means an ended program. Whatever is still at
    // work then - a thread, a child that will not go - gets a few seconds,
    // and the process ends all the same: a program left behind unseen
    // would keep the wallet's files to itself. Ending like this is, for
    // the wallet's file, a power cut, which its journal is made to survive.
    let weak = app.as_weak();
    app.window().on_close_requested(move || {
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::ReleaseNews>().invoke_update_cancel();
        }
        // O70: the conversations in windows of their own go with the main one
        live::apart::close_all();
        end_within(CLOSE_GRACE);
        slint::CloseRequestResponse::HideWindow
    });
    let shown = app.show();
    let ran = shown.and_then(|()| {
        // Backups belong to a previous release. Keep them until the new
        // window and host have started successfully.
        if _live.is_some() {
            update_install::finish_startup(args);
        }
        let result = slint::run_event_loop();
        app.hide()?;
        result
    });
    end_within(CLOSE_GRACE);
    if ran.is_err() {
        run.failed();
        std::process::exit(1);
    }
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

mod snapshot {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};
    use slint::{Model, PhysicalSize};

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    pub const WIDTH: u32 = 1280;
    pub const HEIGHT: u32 = 960;
    /// Pixels to a point in the pictures: 1, or 2 for pictures that go
    /// into print (`GRINSIGHT_SNAPSHOT_SCALE=2`).
    static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

    fn scale() -> u32 {
        SCALE.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Height of the pictures in points: the window's own, or enough for
    /// the whole main screen (`GRINSIGHT_SNAPSHOT_TALL`).
    static TALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn height() -> u32 {
        if TALL.load(std::sync::atomic::Ordering::Relaxed) {
            1500
        } else {
            HEIGHT
        }
    }

    fn phone_width() -> u32 {
        std::env::var("GRINSIGHT_SNAPSHOT_PHONE").ok()
            .and_then(|w| w.parse::<u32>().ok())
            .filter(|w| (280..=600).contains(w))
            .unwrap_or(430)
    }

    fn contact_cards(window: &Rc<MinimalSoftwareWindow>, app: &App, dir: &Path, prefix: &str) -> Result<(), String> {
        const OWNER: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
        const CONTACT: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
        let key = app.get_phrase();
        let has_key = app.get_identity_made();
        let previous_address = app.get_address_full();
        let address = fly_safe_display::address_of_key(&[1; 32], false);
        app.set_page(1);
        app.set_phrase(OWNER.into());
        app.set_identity_made(true);
        app.set_address_full(address.as_str().into());
        app.set_sheet(23);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}my-contact-card.bmp")))?;
        app.set_sheet(0);
        app.set_phrase(key);
        app.set_identity_made(has_key);
        app.set_address_full(previous_address);

        app.set_contact_card_filled(true);
        app.set_contact_edit_name(tr("Paul", "Павел").into());
        app.set_contact_edit_npub(CONTACT.into());
        app.set_contact_edit_address(address.into());
        app.set_sheet(6);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}contact-card-preview.bmp")))?;
        app.set_sheet(0);
        app.set_contact_card_filled(false);
        app.set_contact_edit_name(SharedString::new());
        app.set_contact_edit_npub(SharedString::new());
        app.set_contact_edit_address(SharedString::new());
        Ok(())
    }

    fn contact_payments(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path, prefix: &str) -> Result<(), String> {
        app.set_page(1);
        app.set_sheet(0);
        let pictures = [
            "contact-payment-replying", "contact-payment-signed",
            "contact-payment-expired", "contact-payment-tor",
        ];
        for (state, name) in pictures.into_iter().enumerate() {
            app.set_contact_payments(model(vec![live::sample_contact_payment(state)]));
            slint::platform::update_timers_and_animations();
            draw(window, &dir.join(format!("{prefix}{name}.bmp")))?;
        }
        app.set_contact_payments(model(Vec::new()));
        app.set_tor_on(true);
        app.set_nostr_on(true);
        app.set_sheet(1);
        app.set_send_to(0);
        app.set_send_amount("1.5".into());
        app.set_send_quote_ready(true);
        app.set_send_quote_line(fill(tr("Network fee {} GRIN · recipient gets {} · total debit {}", "Комиссия сети {} GRIN · получатель получит {} · спишется {}"), &["0.023", "1.5", "1.523"]).into());
        for (retry, name) in [(false, "contact-send"), (true, "contact-payment-retry")] {
            app.set_send_contact_retry(retry);
            slint::platform::update_timers_and_animations();
            draw(window, &dir.join(format!("{prefix}{name}.bmp")))?;
        }
        app.set_send_contact_retry(false);
        app.set_sheet(0);
        app.set_send_to(-1);
        Ok(())
    }

    fn opening_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
        app.set_page(0);
        app.set_live(true);
        app.set_has_profile(true);
        app.set_busy(true);
        app.show().map_err(|e| e.to_string())?;
        for language in ["ru", "en", "zh"] {
            set_language(app, language);
            for (width, height) in [(360, 800), (390, 844), (WIDTH, HEIGHT)] {
                app.global::<Device>().set_phone(width < WIDTH);
                window.set_size(PhysicalSize::new(width, height));
                for (loading, label, seconds) in [(false, "checking", 1), (true, "loading", 3)] {
                    app.set_opening_loading(loading);
                    app.set_opening_elapsed(live::span_words(seconds).into());
                    slint::platform::update_timers_and_animations();
                    draw(window, &dir.join(format!("login-{language}-{width}-{label}.bmp")))?;
                }
            }
        }
        Ok(())
    }

    fn setup_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
        use ui::SetupStage::{Automatic, DirectNotice, Failed, Hidden, Running, Success, Sync};
        let check = app.global::<ui::ConnectionCheck>();
        app.set_live(true);
        app.set_has_profile(true);
        app.global::<ui::ReleaseNews>().set_available(true);
        app.set_testnet(true);
        app.set_network("TESTNET".into());
        app.set_wallet_name("Test".into());
        app.set_balance(amount(0).into());
        app.show().map_err(|e| e.to_string())?;
        for language in ["ru", "en", "zh"] {
            set_language(app, language);
            fill_common(app);
            check.set_elapsed("0:37".into());
            check.set_attempt(fill(tr("Trying: {}", "Пробуем: {}"), &[tr("obfs4 bridges", "мосты obfs4")]).into());
            check.set_setup_way("Snowflake".into());
            check.set_relay_answered(2);
            check.set_relay_total(3);
            for (width, height) in [(360, 800), (390, 844), (WIDTH, HEIGHT)] {
                app.global::<Device>().set_phone(width < WIDTH);
                window.set_size(PhysicalSize::new(width, height));
                for (stage, name) in [(Hidden, "options"), (Automatic, "automatic-help"), (Sync, "sync"),
                    (Running, "checking"), (Success, "success"), (Failed, "failed"), (DirectNotice, "direct-notice")] {
                    let question = matches!(stage, Automatic | Sync);
                    app.set_tor_on(stage == Success);
                    check.set_direct_active(stage == DirectNotice);
                    check.set_pending(!matches!(stage, DirectNotice | Success));
                    app.set_page(if question || stage == Hidden { 0 } else { 1 });
                    app.set_options_open(stage == Hidden);
                    app.set_busy(question);
                    app.set_opening_loading(question);
                    app.set_opening_elapsed(if question { live::span_words(1).into() } else { SharedString::new() });
                    check.set_setup_stage(stage);
                    check.set_setup_help(stage == Automatic);
                    slint::platform::update_timers_and_animations();
                    draw(window, &dir.join(format!("setup-{language}-{width}-{name}.bmp")))?;
                }
            }
        }
        Ok(())
    }

    /// The phone alone (`GRINSIGHT_SNAPSHOT_PHONE_ONLY=1`): the parts of the
    /// wallet page the bar at the bottom picks, the opened mark of the
    /// header, and three windows. Russian unless another language is asked for.
    fn phone_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
        app.show().map_err(|e| e.to_string())?;
        window.set_size(PhysicalSize::new(phone_width().saturating_mul(scale()), 930u32.saturating_mul(scale())));
        app.global::<Device>().set_phone(true);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        let asked = std::env::var("GRINSIGHT_SNAPSHOT_LANG").ok();
        set_language(app, asked.as_deref().and_then(crate::language::known).unwrap_or("ru"));
        fill_sample(app);
        fill_sample_sheets(app);
        app.set_page(1);
        // the modules a release carries, so the row of ways shows all four
        app.global::<ui::Marketplace>().set_board_available(true);
        app.global::<ui::Marketplace>().set_exchange_available(true);
        let shots = [
            (0, false, 0, "phone-wallet"),
            (2, false, 0, "phone-tab-contacts"),
            (3, false, 0, "phone-tab-more"),
            (0, true, 0, "phone-status"),
            (0, false, 1, "phone-send"),
            (0, false, 4, "phone-receive"),
            (0, false, 16, "phone-settings"),
        ];
        for (tab, status, sheet, what) in shots {
            app.set_phone_tab(tab);
            app.set_phone_status(status);
            app.set_sheet(sheet);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(window, &dir.join(format!("{what}.bmp")))?;
        }
        // payments that are not finished: the way out on the line itself
        app.set_phone_tab(0);
        app.set_sheet(0);
        app.set_waiting(model(Vec::new()));
        app.set_ops(model(vec![
            Op { who: name(tr("Anna", "Аня")), sub: tr("waiting for your signature", "ждёт вашей подписи").into(), amount: "−0.50".into(), tone: 2, show: true, cancel: true, cancelled: false },
            Op { who: name(tr("Paul", "Павел")), sub: tr("in the network, waiting for a block", "в сети, ждёт блока").into(), amount: "−2.00".into(), tone: 2, show: true, cancel: false, cancelled: false },
            Op { who: tr("Incoming", "Входящий").into(), sub: tr("in block 4 118 590", "в блоке 4 118 590").into(), amount: "+0.06".into(), tone: 1, show: false, cancel: false, cancelled: false },
        ]));
        app.set_verified_chip(tr("NEW BLOCK", "НОВЫЙ БЛОК").into());
        app.set_verified_good(true);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join("phone-ops-cancel.bmp"))?;
        app.global::<ui::OpCancel>().set_asked(0);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join("phone-ops-cancel-asked.bmp"))?;
        app.global::<ui::OpCancel>().set_asked(-1);
        // the page of the password with two wallets side by side
        let wallets = app.global::<ui::Wallets>();
        wallets.set_list(model(vec![
            ui::WalletSlot { number: 1, testnet: false, current: true, unavailable: false },
            ui::WalletSlot { number: 2, testnet: true, current: false, unavailable: false },
        ]));
        wallets.set_available(true);
        wallets.set_can_add(true);
        wallets.set_open(true);
        app.set_phone_status(false);
        app.set_sheet(0);
        app.set_has_profile(true);
        app.set_live(true);
        app.set_page(0);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join("phone-login-wallets.bmp"))?;
        // wallet words on the phone: the wallet's own keys, not the phone's keyboard
        crate::words::wire(app);
        wallets.set_open(false);
        app.set_ask(model(vec![3, 11, 20]));
        app.set_create_step(2);
        app.set_page(2);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join("phone-words-check.bmp"))?;
        app.set_page(3);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join("phone-words-restore.bmp"))?;
        Ok(())
    }

    /// 0.5.2A «Лента»: the main screen, the help and the finds of the line and
    /// the four steps of the first window, in four languages and three widths.
    fn flow_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
        app.show().map_err(|e| e.to_string())?;
        live::wire_composer_helpers(app);
        live::wire_commands(app);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        app.global::<Theme>().set_flow(true);
        app.global::<Theme>().set_tint(ui::Tint::Mono);
        app.global::<Device>().set_phone(false);
        let market = app.global::<ui::Marketplace>();
        market.set_board_available(true);
        market.set_exchange_available(true);
        let commands = app.global::<ui::Commands>();
        let welcome = app.global::<ui::Welcome>();
        for language in ["en", "ru", "de", "ja"] {
            set_language(app, language);
            fill_sample(app);
            app.set_sheet(0);
            app.set_page(1);
            for (width, height) in [(900, 760), (WIDTH, HEIGHT), (1440, 900)] {
                window.set_size(PhysicalSize::new(width, height));
                let shot = |name: &str| {
                    slint::platform::update_timers_and_animations();
                    draw(window, &dir.join(format!("flow-{language}-{width}-{name}.bmp")))
                };
                welcome.set_open(false);
                commands.set_open(false);
                commands.set_text("".into());
                shot("home")?;
                // 0.5.2B: the feed by days, and the chain being checked
                let gauge = app.global::<ui::Gauge>();
                let line = |who: &str, amount: &str, incoming: bool, day: &str| ui::OpLine {
                    who: who.into(), sub: tr("in a block", "в блоке").into(), amount: amount.into(),
                    incoming, day: day.into(), block: "4 134 300".into(), ..Default::default()
                };
                let (way, today, earlier) = (tr("Under way", "В пути"), tr("Today", "Сегодня"), tr("Yesterday", "Вчера"));
                app.set_all_ops(model(vec![
                    line(tr("Anna", "Аня"), "−0.50", false, way),
                    line(tr("Pavel", "Павел"), "+2.00", true, today),
                    line(tr("Incoming", "Входящий"), "+0.06", true, today),
                    line("«Coffee»", "−1.20", false, earlier),
                ]));
                gauge.set_shown(true);
                gauge.set_from("4 134 220".into());
                gauge.set_to("4 196 870".into());
                gauge.set_at(0.62);
                gauge.set_good(true);
                shot("feed")?;
                gauge.set_shown(false);
                app.set_all_ops(model(Vec::new()));
                commands.set_open(true);
                shot("line-help")?;
                commands.set_text(if language == "ru" { "мосты" } else { "tor" }.into());
                shot("line-tor")?;
                commands.set_text(if language == "ru" { "заплатить 1.5" } else { "pay 1.5" }.into());
                shot("line-pay")?;
                commands.set_text("zzz".into());
                shot("line-nothing")?;
                commands.set_open(false);
                commands.set_text("".into());
                welcome.set_open(true);
                for (step, name) in [(0, "welcome-1"), (1, "welcome-2"), (2, "welcome-3"), (3, "welcome-4")] {
                    welcome.set_step(step);
                    shot(name)?;
                }
                welcome.set_open(false);
                welcome.set_step(0);
            }
        }
        Ok(())
    }

    fn marketplace_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
        use slint::platform::WindowEvent;
        use slint::LogicalPosition;

        app.show().map_err(|e| e.to_string())?;
        live::wire_composer_helpers(app);
        // 0.5.2: the wallet draws only Прибор now, in its tints
        app.global::<Theme>().set_name(ThemeName::Instrument);
        // 0.5.2A «Лента»: this build draws the stream, in black and white
        app.global::<Theme>().set_flow(true);
        app.global::<Theme>().set_tint(ui::Tint::Mono);
        let market = app.global::<ui::Marketplace>();
        let id = SharedString::from("01".repeat(32));
        for language in ["en", "ru"] {
            set_language(app, language);
            fill_sample(app);
            app.set_sheet(0);
            app.set_page(1);
            app.set_testnet(true);
            app.set_network("TESTNET".into());
            app.set_waiting(model(Vec::new()));
            app.set_wait_note("".into());
            app.set_ops(model(Vec::new()));
            for (width, height) in [(360, 800), (390, 844), (440, 844), (WIDTH, HEIGHT), (1440, 1191)] {
                app.global::<Device>().set_phone(width < WIDTH);
                window.set_size(PhysicalSize::new(width, height));
                let shot = |name: &str| {
                    let height = if width == 1440 {
                        match name {
                            "board-enablement" | "exchange-enablement" => 820,
                            "exchange-atomic" | "exchange-board" => 1752,
                            "new-listing" | "proof-of-work" => 1480,
                            "exchange-progress" | "my-listings" | "my-listings-list" => 800,
                            _ => height,
                        }
                    } else { height };
                    window.set_size(PhysicalSize::new(width, height));
                    slint::platform::update_timers_and_animations();
                    draw(window, &dir.join(format!("marketplace-{language}-{width}-{name}.bmp")))
                };

                market.set_board_available(true);
                market.set_exchange_available(true);
                market.set_board_enabled(false);
                market.set_exchange_enabled(false);
                market.set_tab(0);
                market.set_consent(1);
                shot("board-enablement")?;
                market.set_consent(2);
                shot("exchange-enablement")?;
                market.set_consent(0);

                market.set_board_enabled(true);
                market.set_board_phase("ready".into());
                market.set_board_route("tor".into());
                let listing = ui::Listing {
                    id: id.clone(),
                    title: tr("Office lamp", "Настольная лампа").into(),
                    description: tr("Working lamp with an adjustable arm.", "Рабочая лампа с регулируемой стойкой.").into(),
                    category: "sell".into(),
                    price: "0.50".into(),
                    place: tr("Moscow", "Москва").into(),
                    place_tag: "moscow".into(),
                    search: "office lamp".into(),
                    own: false,
                    archived: false,
                    sold: false,
                    notifications: false,
                    external: false,
                    unseen: 0,
                };
                market.set_feed(model(vec![listing.clone()]));
                market.set_personal(model(vec![ui::Listing { own: true, notifications: true, unseen: 2, ..listing }]));
                market.set_unseen(2);
                market.set_external_count(4);
                // the main screen as it opens, nothing on top of it
                market.set_tab(0);
                shot("home")?;
                market.set_tab(1);
                shot("dashboard")?;
                app.window().dispatch_event(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(160., 640.),
                    delta_x: 0.,
                    delta_y: if width < WIDTH { -650. } else { -920. },
                });
                shot("feed")?;
                market.set_compose(true);
                shot("new-listing")?;
                market.set_publish_state("working".into());
                shot("proof-of-work")?;
                market.set_publish_state("".into());
                market.set_compose(false);
                market.set_tab(2);
                if width == 1440 { window.set_size(PhysicalSize::new(width, 800)); }
                app.window().dispatch_event(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(160., 640.),
                    delta_x: 0.,
                    delta_y: -1200.,
                });
                shot("my-listings-list")?;
                market.set_thread_listing(id.clone());
                market.set_thread_id(id.clone());
                market.set_thread_title(tr("Office lamp", "Настольная лампа").into());
                market.set_messages(model(vec![ui::BoardMessage {
                    id: id.clone(),
                    delivery: "".into(),
                    text: tr("Can we meet on Friday?", "Можем встретиться в пятницу?").into(),
                    kind: "text".into(),
                    incoming: true,
                    unseen: false,
                    reviewed: false,
                }]));
                shot("my-listings")?;
                shot("listing-thread")?;
                market.invoke_close_thread();
                market.set_board_route("direct".into());
                market.set_direct_allowed(true);
                market.set_pending_action("extend".into());
                market.set_pending_id(id.clone());
                shot("direct-warning")?;
                market.set_pending_action("".into());
                market.set_pending_id("".into());

                market.set_exchange_enabled(true);
                market.set_exchange_ready(true);
                market.set_exchange_phase("ready".into());
                market.set_signed_in(true);
                market.set_can_snapshot(true);
                market.set_can_deposit(true);
                market.set_can_withdraw(true);
                market.set_deposit_open(true);
                market.set_withdraw_open(true);
                market.set_can_trade(true);
                market.set_can_order(true);
                market.set_can_orders(true);
                market.set_exchange_route("tor".into());
                market.set_orders_known(true);
                market.set_orders(model(vec![ui::OpenOrderRow {
                    id: "77".into(),
                    market: "GRIN / BTC".into(),
                    buy: false,
                    price: "0.00000040".into(),
                    left: "75.5".into(),
                }]));
                market.set_minimum_deposit("0.10".into());
                market.set_withdraw_fee("0.01".into());
                sample_market(&market);
                // the exchange is drawn in the theme its tab lives in
                app.global::<Theme>().set_name(ThemeName::Instrument);
                let panel = market.get_panel();
                market.set_panel(2);
                shot("exchange-summary")?;
                market.set_panel(panel);
                // 0.5.1: the price tile and the modules window
                market.set_price_line("0.0213 USDT".into());
                market.set_modules_open(true);
                market.set_modules_view(1);
                shot("modules-board")?;
                // 0.5.2: the board in its window: the feed with its filters,
                // the owner's listings, a reply thread and a new listing
                market.set_tab(1);
                market.set_feed(model(vec![
                    ui::Listing {
                        id: SharedString::from("02".repeat(32)),
                        title: tr("Trading GRIN for BTC", "Меняю GRIN на BTC").into(),
                        description: tr("Up to 1000 GRIN at the market rate. Meeting in person in Bangkok or a payment by turns: you first send a part, then I do. I answer in the evenings, write here. No exchanges, no third parties.",
                            "До 1000 GRIN по рыночному курсу. Встреча в Бангкоке или оплата по частям: сначала вы часть, потом я. Отвечаю по вечерам, пишите сюда. Без бирж и посредников.").into(),
                        category: "trade".into(),
                        price: "".into(),
                        place: tr("Bangkok", "Бангкок").into(),
                        place_tag: "bangkok".into(),
                        search: "grin btc".into(),
                        ..Default::default()
                    },
                    ui::Listing {
                        id: id.clone(),
                        title: tr("Office lamp", "Настольная лампа").into(),
                        description: tr("Working lamp with an adjustable arm.", "Рабочая лампа с регулируемой стойкой.").into(),
                        category: "sell".into(),
                        price: "0.50".into(),
                        place: tr("Moscow", "Москва").into(),
                        place_tag: "moscow".into(),
                        search: "office lamp".into(),
                        ..Default::default()
                    },
                    ui::Listing {
                        id: SharedString::from("04".repeat(32)),
                        title: tr("Anna", "Анна").into(),
                        description: tr("Honey from my own bees. I answer in the evening.", "Мёд со своей пасеки. Отвечаю по вечерам.").into(),
                        category: "people".into(),
                        search: "anna".into(),
                        ..Default::default()
                    },
                ]));
                shot("modules-feed")?;
                // 0.5.2: the address book of the board and a contact for it
                market.set_people(true);
                shot("modules-people")?;
                market.set_compose_kind("people".into());
                market.set_compose(true);
                shot("modules-people-compose")?;
                market.set_compose(false);
                market.set_compose_kind("".into());
                market.set_people(false);
                market.set_tab(2);
                shot("modules-mine")?;
                market.set_compose(true);
                shot("modules-compose")?;
                market.set_compose(false);
                market.set_thread_listing(id.clone());
                market.set_thread_id(id.clone());
                market.set_thread_title(tr("Office lamp", "Настольная лампа").into());
                market.set_messages(model(vec![
                    ui::BoardMessage { id: id.clone(), delivery: "".into(), text: tr("Can we meet on Friday?", "Можем встретиться в пятницу?").into(), kind: "text".into(), incoming: true, unseen: false, reviewed: false },
                    ui::BoardMessage { id: SharedString::from("03".repeat(32)), delivery: tr("delivered", "доставлено").into(), text: tr("Yes, after six.", "Да, после шести.").into(), kind: "text".into(), incoming: false, unseen: false, reviewed: false },
                ]));
                shot("modules-thread")?;
                market.invoke_close_thread();
                market.set_tab(1);
                market.set_modules_view(3);
                shot("modules-swaps")?;
                market.set_modules_open(false);
                shot("price-tile")?;
                // 0.5.1G: before signing in: Sign in, Have a look and Make an
                // account; the compact sign-in window; How it works
                let before = market.get_panel();
                market.set_signed_in(false);
                market.set_can_login(true);
                market.set_panel(2);
                shot("exchange-signed-out")?;
                market.set_login_open(true);
                shot("exchange-login")?;
                market.set_login_open(false);
                market.set_explain_open(true);
                shot("exchange-how")?;
                market.set_explain_open(false);
                market.set_panel(before);
                market.set_signed_in(true);
                market.set_can_login(false);
                // GlauxMail finding its own address: the router opened a
                // port, then only the local network is found.
                {
                    let glaux = app.global::<ui::Glaux>();
                    glaux.set_available(true);
                    glaux.set_known(true);
                    glaux.set_enabled(true);
                    glaux.set_auto(true);
                    glaux.set_listen("0.0.0.0:41873".into());
                    glaux.set_reach("router".into());
                    glaux.set_advertise("203.0.113.7:41873".into());
                    glaux.set_also("[2a01:4f8:c0c:1::7]:41873".into());
                    glaux.set_punch("ready".into());
                    glaux.set_outside_udp("203.0.113.7:52011".into());
                    // 0.5.2: a direct channel offered from a conversation, one that
                    // came in it, and the invitation as a card of the conversation
                    glaux.set_channel_name(tr("Anna", "Анна").into());
                    glaux.set_channel_ask(true);
                    shot("direct-offer-out")?;
                    glaux.set_channel_ask(false);
                    glaux.set_offer_invite("glaux4:sample".into());
                    glaux.set_offer_name(tr("Anna", "Анна").into());
                    glaux.set_offer_endpoint("198.51.100.24:41873".into());
                    glaux.set_offer_save_name(tr("Anna · GlauxMail", "Анна · GlauxMail").into());
                    glaux.set_offer_reply(true);
                    shot("direct-offer-in")?;
                    glaux.set_offer_invite("".into());
                    let lines = app.get_chat_lines();
                    app.set_chat_lines(model(vec![
                        ui::ChatLine { mine: false, text: tr("Shall we connect directly?", "Соединимся напрямую?").into(), when: "18:02".into(), state: "".into(), warn: false, kind: 0, link: Default::default() },
                        ui::ChatLine { mine: false, text: "glaux4:sample".into(), when: "18:03".into(), state: "".into(), warn: false, kind: 3, link: Default::default() },
                        ui::ChatLine { mine: true, text: "glaux4:sample".into(), when: "18:04".into(), state: tr("Relay accepted the message", "Релей принял сообщение").into(), warn: false, kind: 3, link: Default::default() },
                    ]));
                    app.set_page(4);
                    shot("direct-chat")?;
                    app.set_page(1);
                    app.set_chat_lines(lines);
                    app.set_sheet(18);
                    shot("glaux-router")?;
                    glaux.set_reach("local".into());
                    glaux.set_advertise("192.168.1.20:41873".into());
                    glaux.set_also("".into());
                    glaux.set_carrier_nat(true);
                    shot("glaux-local")?;
                    // opened anew with reception off: the first step
                    app.set_sheet(0);
                    glaux.set_enabled(false);
                    glaux.set_auto(false);
                    glaux.set_carrier_nat(false);
                    glaux.set_listen("".into());
                    app.set_sheet(18);
                    shot("glaux-off")?;
                    app.set_sheet(0);
                }
                market.set_exchange_open(true);
                shot("exchange")?;
                market.set_book_folded(true);
                market.set_tape_folded(true);
                shot("exchange-folded")?;
                market.set_book_folded(false);
                market.set_tape_folded(false);
                market.set_has_draft(true);
                market.set_can_confirm_order(true);
                market.set_draft(ui::OrderDraft {
                    market: "GRIN-BTC".into(),
                    buy: true,
                    price: "0.00000027".into(),
                    qty: "150".into(),
                    total: "0.0000405".into(),
                    asset: "BTC".into(),
                    needs: "0.0000405 BTC".into(),
                });
                shot("exchange-order")?;
                market.set_has_draft(false);
                market.set_can_confirm_order(false);
                market.set_placed_state("placed".into());
                market.set_placed_filled("50".into());
                market.set_placed_resting("100".into());
                market.set_exchange_route("direct".into());
                shot("exchange-placed-direct")?;
                market.set_placed_state("".into());
                market.set_exchange_route("tor".into());
                market.set_exchange_focus(1);
                shot("exchange-deposit")?;
                market.set_signed_in(false);
                market.set_can_login(true);
                market.set_exchange_balances(model(Vec::new()));
                market.set_exchange_focus(3);
                shot("exchange-sign-in")?;
                market.set_signed_in(true);
                market.set_can_login(false);
                market.set_exchange_focus(0);
                market.set_exchange_open(false);
                app.global::<Theme>().set_name(ThemeName::Instrument);
                market.set_tab(0);
                market.set_exchange_operation(tr("Checking order outcome", "Проверяем исход заявки").into());
                market.set_exchange_direction("deposit".into());
                market.set_exchange_amount("20.00".into());
                market.set_exchange_progress(2);
                market.set_exchange_deposit_confirmed(true);
                market.set_exchange_funds_held(true);
                slint::platform::update_timers_and_animations();
                app.window().dispatch_event(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(160., 640.),
                    delta_x: 0.,
                    delta_y: 1200.,
                });
                shot("exchange-progress")?;
                market.set_exchange_operation("".into());
                market.set_exchange_progress(0);
                market.set_exchange_amount("".into());
                market.set_exchange_deposit_confirmed(false);
                market.set_exchange_funds_held(false);
            }
        }
        Ok(())
    }

    /// A market as the exchange module would describe it, for the sample screens.
    fn sample_market(market: &ui::Marketplace<'_>) {
        let level = |price: &str, qty: &str, brief: &str, sum: &str, share: i32| ui::BookLevel {
            price: price.into(),
            qty: qty.into(),
            brief: brief.into(),
            sum: sum.into(),
            share,
        };
        let trade = |time: &str, buy: bool, price: &str, qty: &str| ui::MarketTrade {
            time: time.into(),
            buy,
            price: price.into(),
            qty: qty.into(),
        };
        let quote = |asset: &str, last: &str, bid: &str, ask: &str| ui::ExchangeQuote {
            market: format!("GRIN-{asset}").into(),
            asset: asset.into(),
            message: format!("≈ {last} {asset} · OrkoSwap · 05:16 UTC").into(),
            stale: false,
            rate: last.into(),
            at: "05:16 UTC".into(),
            last: last.into(),
            bid: bid.into(),
            ask: ask.into(),
            checked: "09:15 UTC".into(),
        };
        let chosen = quote("BTC", "0.00000027", "0.00000018", "0.00000040");
        market.set_quotes(model(vec![chosen.clone(), quote("USDT", "0.0162", "0.0150", "0.0190")]));
        market.set_market_name(chosen.market.clone());
        market.set_chosen(chosen);
        market.set_book_known(true);
        market.set_book_asks(model(vec![level("0.00000040", "4\u{202f}039.079", "4\u{202f}039", "0.00161563", 85)]));
        market.set_book_bids(model(vec![
            level("0.00000018", "32\u{202f}942.555", "32\u{202f}942", "0.00592965", 696),
            level("0.00000015", "14\u{202f}349.666", "14\u{202f}349", "0.00808210", 1000),
        ]));
        market.set_book_buy_share(921);
        market.set_tape(model(vec![
            trade("05:16:51", true, "0.00000027", "1\u{202f}234.000"),
            trade("22:07:51", true, "0.00000027", "5\u{202f}490.425"),
            trade("22:07:22", true, "0.00000030", "3\u{202f}984.996"),
            trade("22:07:14", true, "0.00000030", "19\u{202f}765.533"),
            trade("22:06:59", false, "0.00000020", "29\u{202f}648.300"),
            trade("22:06:43", true, "0.00000030", "19\u{202f}765.533"),
            trade("22:06:38", true, "0.00000028", "1\u{202f}161.348"),
            trade("22:06:32", true, "0.00000028", "21\u{202f}177.357"),
        ]));
        market.set_tape_line("M 0 19 L 85 19 L 171 6 L 257 74 L 342 6 L 428 6 L 514 26 L 600 26".into());
        market.set_exchange_balances(model(vec![
            ui::ExchangeLine { asset: "BTC".into(), value: "0.000081".into(), stale: false },
            ui::ExchangeLine { asset: "GRIN".into(), value: "300".into(), stale: false },
        ]));
        market.set_funds_base("300".into());
        market.set_funds_quote("0.000081".into());
    }

    pub fn run(dir: &Path, args: &Args) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).map_err(|e| e.to_string())?;
        let app = App::new().map_err(|e| e.to_string())?;
        if std::env::var("GRINSIGHT_SNAPSHOT_OPENING").as_deref() == Ok("1") {
            return opening_screens(&app, &window, dir);
        }
        if std::env::var("GRINSIGHT_SNAPSHOT_SETUP").as_deref() == Ok("1") {
            return setup_screens(&app, &window, dir);
        }
        if std::env::var("GRINSIGHT_SNAPSHOT_FLOW").as_deref() == Ok("1") {
            return flow_screens(&app, &window, dir);
        }
        if std::env::var("GRINSIGHT_SNAPSHOT_MARKETPLACE").as_deref() == Ok("1") {
            return marketplace_screens(&app, &window, dir);
        }
        if std::env::var("GRINSIGHT_SNAPSHOT_PHONE_ONLY").as_deref() == Ok("1") {
            return phone_screens(&app, &window, dir);
        }
        // Kept until the pictures are drawn, then dropped: the host locks.
        // the pictures are English unless asked otherwise: the guides are
        // made in both languages from the same sample
        let language = std::env::var("GRINSIGHT_SNAPSHOT_LANG").ok()
            .and_then(|s| language::known(&s))
            .unwrap_or(if std::env::var_os("GRINSIGHT_SNAPSHOT_RU").is_some() { "ru" } else { "en" });
        set_language(&app, language);
        let _host = match &args.host {
            Some(host) => Some(live::snapshot_fill(&app, host, &args.host_args)?),
            None => {
                fill_sample(&app);
                if std::env::var_os("GRINSIGHT_SNAPSHOT_WALLET_GUIDE").is_some() {
                    app.global::<crate::ui::ReleaseNews>().set_available(true);
                    app.global::<crate::ui::Glaux>().set_available(true);
                    app.set_storage_shared(true);
                    app.set_short_password(true);
                }
                None
            }
        };
        TALL.store(std::env::var_os("GRINSIGHT_SNAPSHOT_TALL").is_some(), std::sync::atomic::Ordering::Relaxed);
        if std::env::var("GRINSIGHT_SNAPSHOT_SCALE").as_deref() == Ok("2") {
            SCALE.store(2, std::sync::atomic::Ordering::Relaxed);
            window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
        }
        window.set_size(PhysicalSize::new(WIDTH.saturating_mul(scale()), height().saturating_mul(scale())));
        app.show().map_err(|e| e.to_string())?;
        // 0.4.9A: Прибор is the only theme; its colours are drawn below
        let themes = [(ThemeName::Instrument, "instrument")];
        let tag = if args.host.is_some() { "live-" } else { "" };
        if args.host.is_none() {
            fill_sample_sheets(&app);
            app.global::<Theme>().set_name(ThemeName::Instrument);
            draw_connection_check(&app, &window, dir, "")?;
            let mut shots: Vec<(i32, i32, i32, &str)> = vec![(2, 0, 0, "create-1"), (2, 1, 0, "create-2-words"), (2, 2, 0, "create-3-check"), (3, 0, 0, "restore")];
            for (sheet, what) in [(1, "send"), (2, "slatepack"), (3, "sign"), (4, "receive"), (5, "incoming"), (6, "contact"), (7, "security"), (10, "invoice"), (11, "release"), (13, "outputs"), (14, "contacts"), (8, "words"), (16, "settings"), (20, "nostr"), (21, "ops-dialog")] {
                shots.push((1, 0, sheet, what));
            }
            shots.push((4, 0, 0, "chat"));
            // the window for Tor bridges, as it stands on the login screen
            app.set_tor_mode(1);
            app.set_tor_program(true);
            shots.push((0, 0, 12, "tor"));
            shots.push((5, 0, 0, "ops"));
            for (page, step, sheet, what) in shots {
                app.set_page(page);
                app.set_create_step(step);
                app.set_sheet(sheet);
                std::thread::sleep(std::time::Duration::from_millis(50));
                slint::platform::update_timers_and_animations();
                draw(&window, &dir.join(format!("{what}.bmp")))?;
            }
            contact_payments(&app, &window, dir, "")?;
            // a contact being changed, with its check code shown (O64, O65)
            app.set_page(1);
            app.set_contact_editing(true);
            app.set_contact_edit_name(tr("Paul", "Павел").into());
            app.set_contact_edit_address(SAMPLE_ADDRESS.into());
            app.set_contact_code("able – bird – cabin – delay – eagle – fabric".into());
            app.set_sheet(6);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("contact-edit.bmp"))?;
            app.set_contact_editing(false);
            app.set_contact_edit_name(SharedString::new());
            app.set_contact_edit_address(SharedString::new());
            app.set_contact_code(SharedString::new());
            app.set_sheet(0);
            app.set_create_step(0);
            contact_cards(&window, &app, dir, "")?;
            // a phone-sized window: the same screens must fit 430 px
            // `GRINSIGHT_SNAPSHOT_PHONE`: another width, for a narrower phone
            let phone = phone_width();
            window.set_size(PhysicalSize::new(phone.saturating_mul(scale()), 930u32.saturating_mul(scale())));
            app.global::<Device>().set_phone(true);
            app.set_has_profile(false);
            let phone_language = if std::env::var_os("GRINSIGHT_SNAPSHOT_LANG").is_some() { language } else { "ru" };
            set_language(&app, phone_language);
            fill_sample(&app);
            fill_sample_sheets(&app);
            draw_connection_check(&app, &window, dir, "phone-")?;
            let phone_shots = [
                (0, 0, 0, "phone-login"),
                (1, 0, 0, "phone-main"),
                (1, 0, 1, "phone-send"),
                (1, 0, 2, "phone-slatepack"),
                (1, 0, 3, "phone-sign"),
                (1, 0, 4, "phone-receive"),
                (1, 0, 5, "phone-incoming"),
                (1, 0, 6, "phone-contact"),
                (1, 0, 7, "phone-security"),
                (1, 0, 8, "phone-show-words"),
                (1, 0, 10, "phone-invoice"),
                (1, 0, 11, "phone-release"),
                (1, 0, 12, "phone-tor"),
                (1, 0, 13, "phone-outputs"),
                (1, 0, 14, "phone-contacts"),
                (1, 0, 16, "phone-settings"),
                (1, 0, 19, "phone-problems"),
                (1, 0, 20, "phone-nostr"),
                (1, 0, 21, "phone-ops-dialog"),
                (1, 0, 22, "phone-output-scan"),
                (2, 0, 0, "phone-create"),
                (2, 1, 0, "phone-words"),
                (2, 2, 0, "phone-verify-words"),
                (3, 0, 0, "phone-restore"),
                (4, 0, 0, "phone-chat"),
                (5, 0, 0, "phone-ops"),
            ];
            for (page, step, sheet, what) in phone_shots {
                app.set_page(page);
                app.set_create_step(step);
                app.set_sheet(sheet);
                std::thread::sleep(std::time::Duration::from_millis(50));
                slint::platform::update_timers_and_animations();
                draw(&window, &dir.join(format!("{what}.bmp")))?;
            }
            contact_cards(&window, &app, dir, "phone-")?;
            contact_payments(&app, &window, dir, "phone-")?;
            app.set_page(0);
            app.set_options_open(true);
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("phone-login-options.bmp"))?;
            app.set_options_open(false);
            for (theme, name) in themes.into_iter().filter(|(theme, _)| *theme != ThemeName::Instrument) {
                app.global::<Theme>().set_name(theme);
                app.set_page(1);
                for (sheet, what) in [(0, "main"), (3, "sign")] {
                    app.set_sheet(sheet);
                    slint::platform::update_timers_and_animations();
                    draw(&window, &dir.join(format!("phone-{what}-{name}.bmp")))?;
                }
            }
            app.global::<Theme>().set_name(ThemeName::Instrument);
            let news = app.global::<ui::ReleaseNews>();
            let available = news.get_available();
            app.set_page(1);
            app.set_sheet(0);
            news.set_available(true);
            news.set_version("0.4.9".into());
            news.set_github_url("https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.9".into());
            news.set_telegram_url("https://t.me/grinsightwallet".into());
            news.set_site_url("https://danilagrinrus.github.io/GrinSight/".into());
            news.set_site_en_url("https://danilagrinrus.github.io/GrinSight/en/".into());
            // 0.4.9A: the program does not update itself: the release page by hand
            news.set_update_manual(true);
            news.set_update_capable(false);
            news.set_update_phase(ui::UpdatePhase::Unavailable);
            news.set_menu_open(true);
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("phone-update-manual.bmp"))?;
            news.set_menu_open(false);
            news.set_update_phase(ui::UpdatePhase::Idle);
            news.set_update_capable(false);
            news.set_update_manual(false);
            news.set_version(SharedString::new());
            news.set_available(available);
            app.set_sheet(0);
            app.set_create_step(0);
            app.set_page(0);
            app.set_has_profile(true);
            app.global::<Device>().set_phone(false);
            set_language(&app, language);
            fill_sample(&app);
            fill_sample_sheets(&app);
            window.set_size(PhysicalSize::new(WIDTH.saturating_mul(scale()), height().saturating_mul(scale())));
            // what stands under "Details", with a point just made (O38)
            app.set_page(1);
            app.set_sheet(15);
            app.set_point_good(true);
            app.set_point_note(fill(tr("Your own starting point is made: block {}. The wallet starts from it at the next unlock.", "Своя стартовая точка сделана: блок {}. Кошелёк начнёт с неё со следующего входа."), &["4 115 760"]).into());
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("main-details.bmp"))?;
            // O73: what a "?" says, over the main screen
            app.set_sheet(0);
            let help = app.global::<crate::ui::Help>();
            help.set_title(tr("Make my own starting point", "Сделать свою стартовую точку").into());
            help.set_text(tr("The wallet starts checking the network from a starting point built into the program. It can make one of its own from the chain it has checked itself — a block well below the tip.", "Кошелёк начинает проверять сеть со стартовой точки, вшитой в программу. Он может сделать свою — из цепи, которую проверил сам, на блоке заметно ниже вершины.").into());
            help.set_open(true);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("help.bmp"))?;
            help.set_open(false);
            let wallet_guide = app.global::<crate::ui::WalletGuideData>();
            wallet_guide.set_open(true);
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("wallet-guide.bmp"))?;
            wallet_guide.set_open(false);
            app.set_sheet(0);
            app.set_point_note(SharedString::new());
            // with Tor switched off by the owner (O42): the main screen and the options
            let off = sync::Facts { tor_off: true, transport: sync::Part::default(), onion: sync::Part::default(), ..sample_facts() };
            show_sync(&app, &off, &sample_journal());
            for (page, what) in [(1, "main-tor-off"), (0, "login-tor-off")] {
                app.set_page(page);
                std::thread::sleep(std::time::Duration::from_millis(50));
                slint::platform::update_timers_and_animations();
                draw(&window, &dir.join(format!("{what}.bmp")))?;
            }
            show_sync(&app, &sample_facts(), &sample_journal());
        }
        for (theme, name) in themes {
            app.global::<Theme>().set_name(theme);
            for (page, what) in [(0, "login"), (1, "main")] {
                app.set_page(page);
                std::thread::sleep(std::time::Duration::from_millis(50));
                slint::platform::update_timers_and_animations();
                draw(&window, &dir.join(format!("{tag}{what}-{name}.bmp")))?;
            }
        }
        // Прибор in its other colours
        app.global::<Theme>().set_name(ThemeName::Instrument);
        for (tint, name) in [(ui::Tint::Honey, "honey"), (ui::Tint::Mono, "mono"), (ui::Tint::Emerald, "emerald")] {
            app.global::<Theme>().set_tint(tint);
            for (page, sheet, what) in [(0, 0, "login"), (1, 0, "main"), (1, 1, "send"), (1, 16, "settings")] {
                app.set_page(page);
                app.set_sheet(sheet);
                std::thread::sleep(std::time::Duration::from_millis(50));
                slint::platform::update_timers_and_animations();
                draw(&window, &dir.join(format!("{tag}{what}-instrument-{name}.bmp")))?;
            }
        }
        app.set_sheet(0);
        app.global::<Theme>().set_tint(ui::Tint::Cyan);
        // «Ask for GRIN» next to a contact, and «Send GRIN» with a contact chosen
        app.set_page(1);
        app.global::<ui::InvoiceFor>().set_name(tr("Anna", "Аня").into());
        app.set_sheet(4);
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join(format!("{tag}receive-for-contact.bmp")))?;
        app.global::<ui::InvoiceFor>().set_name(SharedString::new());
        let before = app.get_send_to();
        app.set_send_to(0);
        app.set_sheet(1);
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join(format!("{tag}send-to-contact.bmp")))?;
        app.set_send_to(before);
        app.set_sheet(0);
        // Tor through Snowflake while Nostr is still connecting
        if args.host.is_none() {
            let lamps = app.global::<ui::Lamps>();
            lamps.set_nostr_tone(3);
            lamps.set_nostr_hint(SharedString::new());
            live::slow_tor(&app, true);
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join("main-snowflake.bmp"))?;
            live::slow_tor(&app, false);
            show_sync(&app, &sample_facts(), &sample_journal());
        }
        if args.host.is_none() {
            chat_examples(&app, &window, dir, language)?;
        }
        Ok(())
    }

    fn chat_examples(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path, language: &str) -> Result<(), String> {
        let long_message = std::env::var_os("GRINSIGHT_SNAPSHOT_LONGMSG").is_some();
        let compare = std::env::var_os("GRINSIGHT_SNAPSHOT_CONTACT_CHECK").is_some();
        if !long_message && !compare { return Ok(()); }
        app.global::<Theme>().set_name(ThemeName::Instrument);
        for (phone, width, height, prefix) in [(false, WIDTH, height(), ""), (true, phone_width(), 930, "phone-")] {
            let chosen_language = if phone && std::env::var_os("GRINSIGHT_SNAPSHOT_LANG").is_none() { "ru" } else { language };
            set_language(app, chosen_language);
            app.global::<Device>().set_phone(phone);
            window.set_size(PhysicalSize::new(width.saturating_mul(scale()), height.saturating_mul(scale())));
            fill_sample(app);
            fill_sample_sheets(app);
            app.set_page(4);
            app.set_sheet(0);
            app.set_chat_index(0);
            let shot = |name: &str| {
                slint::platform::update_timers_and_animations();
                draw(window, &dir.join(format!("{prefix}{name}.bmp")))
            };
            let contacts: Vec<_> = app.get_contacts().iter().collect();
            if compare {
                for (phase, checked, peer_hint, name) in [
                    (0, true, false, "chat-code-checked"),
                    (2, false, false, "chat-code-keys-agree"),
                    (3, false, false, "chat-code-mismatch"),
                    (2, false, true, "chat-code-peer-hint"),
                ] {
                    let mut example = contacts.clone();
                    if let Some(contact) = example.first_mut() {
                        contact.phrase = phase;
                        contact.checked = checked;
                        contact.peer_check_hint = peer_hint;
                    }
                    app.set_contacts(model(example));
                    shot(name)?;
                }
            }
            if long_message {
                let long = "242".repeat(100);
                let message = |text: String| ChatLine {
                    mine: true, text: text.into(), when: "12:00".into(), state: SharedString::new(), warn: false, kind: 0, link: Default::default(),
                };
                let mut example = contacts;
                if let Some(contact) = example.first_mut() { contact.name = long.clone().into(); }
                app.set_contacts(model(example));
                app.set_chat_name(long.clone().into());
                app.set_chat_lines(model(vec![message(long.clone()), message(String::from("OK"))]));
                shot("chat-long-word")?;
                app.set_page(1);
                app.set_sheet(if phone { 14 } else { 0 });
                shot("contacts-long-name")?;
                app.set_sheet(0);
                if let Some(mut payment) = app.get_all_ops().row_data(0) {
                    payment.who = long.into();
                    app.set_all_ops(model(vec![payment]));
                }
                app.set_page(5);
                shot("operations-long-name")?;
            }
        }
        Ok(())
    }

    fn draw_connection_check(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path, prefix: &str) -> Result<(), String> {
        use crate::ui::{ConnectionCheck, ConnectionStage};
        let check = app.global::<ConnectionCheck>();
        app.set_page(1);
        app.set_sheet(0);
        check.set_available(true);
        check.set_open(true);
        check.set_attempt(fill(tr("Trying: {}", "Пробуем: {}"), &[tr("obfs4 bridges", "мосты obfs4")]).into());
        check.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &["32", "90"]).into());
        check.set_progress(0.36);
        check.set_result(tr("No Grin node replied through the tested Tor routes.", "Ни один узел Grin не ответил через проверенные маршруты Tor.").into());
        for (stage, name) in [
            (ConnectionStage::Question, "question"),
            (ConnectionStage::Running, "running"),
            (ConnectionStage::Failed, "no-reply"),
            (ConnectionStage::ConfirmDirect, "direct-consent"),
        ] {
            check.set_stage(stage);
            slint::platform::update_timers_and_animations();
            draw(window, &dir.join(format!("{prefix}connection-{name}.bmp")))?;
        }
        check.set_stage(ConnectionStage::Question);
        check.set_migrated_without_tor(true);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}connection-migrated-without-tor.bmp")))?;
        check.set_migrated_without_tor(false);
        check.set_open(false);
        check.set_direct_active(true);
        check.set_offer(fill(
            tr("Tor is available again via {}. Back to Tor?", "Tor снова доступен через {}. Вернуться на Tor?"),
            &[tr("obfs4 bridges", "мосты obfs4")],
        ).into());
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}connection-return.bmp")))?;
        check.set_offer("".into());
        check.set_direct_active(false);
        check.set_available(false);
        Ok(())
    }

    pub fn draw(window: &Rc<MinimalSoftwareWindow>, path: &Path) -> Result<(), String> {
        let size = window.size();
        let w = usize::try_from(size.width).map_err(|e| e.to_string())?;
        let h = usize::try_from(size.height).map_err(|e| e.to_string())?;
        let mut pixels = vec![PremultipliedRgbaColor::default(); w.saturating_mul(h)];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w);
        });
        write_bmp(path, w, h, &pixels)
    }

    /// 24-bit BMP, rows bottom up, each padded to four bytes.
    fn write_bmp(path: &Path, w: usize, h: usize, pixels: &[PremultipliedRgbaColor]) -> Result<(), String> {
        let row = (w.saturating_mul(3).saturating_add(3) / 4).saturating_mul(4);
        let data = row.saturating_mul(h);
        let file = data.saturating_add(54);
        let mut out = Vec::with_capacity(file);
        let u32le = |v: usize| u32::try_from(v).map(u32::to_le_bytes).map_err(|e| e.to_string());
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&u32le(file)?);
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&u32le(w)?);
        out.extend_from_slice(&u32le(h)?);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&u32le(data)?);
        out.extend_from_slice(&[0; 16]);
        for y in (0..h).rev() {
            let start = y.saturating_mul(w);
            let line = pixels.get(start..start.saturating_add(w)).ok_or("short buffer")?;
            for p in line {
                out.extend_from_slice(&[p.blue, p.green, p.red]);
            }
            out.resize(out.len().saturating_add(row.saturating_sub(w.saturating_mul(3))), 0);
        }
        std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn missing_auto_receive_status_is_distinct_from_both_known_settings() -> Result<(), Box<dyn std::error::Error>> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            slint::platform::set_platform(Box::new(Headless(window)))?;
            let app = App::new()?;
            let setting = |v| crate::live::auto_receive_fixture(&app, v);
            setting(Some(serde_json::json!({"auto_receive_since": null})));
            let off = app.get_auto_receive();
            setting(Some(serde_json::json!({"auto_receive_since": 0})));
            let on = app.get_auto_receive();
            assert_ne!(on, off);
            for missing in [None, Some(serde_json::json!({})), Some(serde_json::json!({"auto_receive_since": "bad"}))] {
                setting(missing);
                assert_ne!(app.get_auto_receive(), off, "missing status must not promise manual receipt");
                assert_ne!(app.get_auto_receive(), on, "missing status must not promise automatic receipt");
            }
            Ok(())
        }

        #[test]
        fn auto_receive_control_requires_a_known_setting() -> Result<(), Box<dyn std::error::Error>> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            slint::platform::set_platform(Box::new(Headless(window)))?;
            let app = App::new()?;
            assert!(!app.get_auto_known());
            for (info, known, enabled) in [
                (Some(serde_json::json!({"auto_receive_since": null})), true, false),
                (Some(serde_json::json!({"auto_receive_since": 42})), true, true),
                (None, false, false),
            ] {
                crate::live::auto_receive_fixture(&app, info);
                assert_eq!((app.get_auto_known(), app.get_auto_on()), (known, enabled));
            }
            Ok(())
        }

        #[test]
        fn missing_balance_clears_the_previously_shown_amount() -> Result<(), Box<dyn std::error::Error>> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            slint::platform::set_platform(Box::new(Headless(window)))?;
            let app = App::new()?;
            crate::live::refresh_balance_fixture(&app, true);
            assert!(app.get_balance().contains("123"));
            crate::live::refresh_balance_fixture(&app, false);
            assert_eq!(app.get_balance().as_str(), "—");
            assert!(!app.get_balance_note().is_empty());
            Ok(())
        }

        #[test]
        fn missing_host_never_opens_a_sample_wallet() -> Result<(), Box<dyn std::error::Error>> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            slint::platform::set_platform(Box::new(Headless(window)))?;
            let app = App::new()?;
            missing_host(&app);
            app.invoke_enter("synthetic".into());
            assert_eq!(app.get_page(), 0);
            assert!(app.get_balance().is_empty());
            assert!(!app.get_verified_good());
            assert!(!app.get_login_note().is_empty());
            Ok(())
        }
    }
}

/// `fly-ui --scenario <folder> --host <fly-paycore-host> --profile <folder>
/// --guard-dir <folder>`: drives the real window logic against the real
/// host without a window, step by step, and writes `scenario.log` and
/// pictures into `<folder>`. Two Testnet profiles are made under the given
/// profile and guard folders (`a`, `b`), which must not exist yet. The
/// words of the throwaway wallet stay in memory: never written to the log
/// or drawn.
mod scenario {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
    use slint::{EventLoopError, Model, PhysicalSize};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use zeroize::{Zeroize, Zeroizing};

    type Queue = Arc<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>>;

    struct Headless {
        window: Rc<MinimalSoftwareWindow>,
        queue: Queue,
        /// Whether the main window has been handed out.
        given: std::cell::Cell<bool>,
    }

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            // the first window is the wallet's; a conversation in a window of
            // its own (O70) gets one of its own here too
            if self.given.replace(true) {
                return Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer));
            }
            Ok(self.window.clone())
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            Some(Box::new(Proxy(self.queue.clone())))
        }
    }

    struct Proxy(Queue);

    impl EventLoopProxy for Proxy {
        fn quit_event_loop(&self) -> Result<(), EventLoopError> {
            Ok(())
        }
        fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
            self.0.lock().map_err(|_| EventLoopError::EventLoopTerminated)?.push_back(event);
            Ok(())
        }
    }

    /// A throwaway password for throwaway Testnet profiles.
    const PASSWORD: &str = "scenario-only-not-a-wallet";
    /// An invoice for 1.5 GRIN issued by a throwaway wallet of the core's
    /// own tests; nobody holds its key.
    const INVOICE: &str = "BEGINSLATEPACK. 2qUejGAHXXLSiuy 5Z3DMLkXyC21BdP EhnDjGnXn9GtwXQ PiXYjhmSAsdGRMo 4V3iHdWYaRvA8bm ZASzUNrSXmW6Jxz Khwqmh5c8txZe65 Yi6j4gfFuJhh1zU BbD1ZZraad7ZWtR 6K8AzC7UszUSLPe 79ZwcyB7k52ghun 8fUk3xV7Lyom6ET YqNMSLuvNcHZjE6 66t29GJ6hewhq. ENDSLATEPACK.";
    /// A valid key for a contact: the x coordinate of the curve's generator.
    const NPUB: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
    // two more keys that are message keys, for a list of contacts
    const NPUB2: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    const NPUB3: &str = "npub1lycg5qvjtrp3qjf5f7zl382j9x6nrjz9sdhenvyxq8c3808qxmus6gq266";
    const SLOW: Duration = Duration::from_secs(150);
    const QUICK: Duration = Duration::from_secs(30);

    struct Run {
        queue: Queue,
        window: Rc<MinimalSoftwareWindow>,
        dir: PathBuf,
        lines: Vec<String>,
        failed: usize,
    }

    impl Run {
        /// Runs what the worker threads handed to the window's thread, and
        /// the timers, until `until` holds or the time is up.
        fn pump(&mut self, app: &App, limit: Duration, until: impl Fn(&App) -> bool) -> bool {
            let start = Instant::now();
            loop {
                let jobs: Vec<Box<dyn FnOnce() + Send>> = match self.queue.lock() {
                    Ok(mut q) => q.drain(..).collect(),
                    Err(_) => Vec::new(),
                };
                for job in jobs {
                    job();
                }
                slint::platform::update_timers_and_animations();
                if until(app) {
                    return true;
                }
                if start.elapsed() > limit {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn check(&mut self, what: &'static str, ok: bool, seen: &str) {
            if std::env::var_os("GRINSIGHT_SCENARIO_TRACE").is_some() {
                eprintln!("{} {what}", if ok { "ok" } else { "FAIL" });
            }
            if !ok {
                self.failed = self.failed.saturating_add(1);
            }
            self.lines.push(format!("{} {what}{}", if ok { "ok  " } else { "FAIL" }, if seen.is_empty() { String::new() } else { format!(" — {seen}") }));
        }

        fn draw(&mut self, name: &str) {
            if let Err(e) = snapshot::draw(&self.window, &self.dir.join(format!("{name}.bmp"))) {
                self.lines.push(format!("     picture {name}: {e}"));
            }
        }
    }

    fn with_profile(args: &[String], sub: &str) -> Vec<String> {
        let mut out = args.to_vec();
        let mut it = out.iter_mut().peekable();
        while let Some(arg) = it.next() {
            if arg == "--profile" || arg == "--guard-dir" {
                if let Some(value) = it.next() {
                    let mut path = Path::new(value.as_str()).join(sub);
                    if arg == "--profile" { path.push("profile"); }
                    *value = path.to_string_lossy().into_owned();
                }
            }
        }
        out
    }

    fn words_of(app: &App) -> Zeroizing<String> {
        let words: Vec<String> = app.get_words().iter().map(|w| w.to_string()).collect();
        Zeroizing::new(words.join(" "))
    }

    pub fn run(dir: &Path, args: &Args) -> Result<bool, String> {
        let program = args.host.as_ref().ok_or("--scenario needs --host")?;
        if !args.host_args.iter().any(|a| a == "--guard-dir") {
            return Err("--scenario needs --profile and --guard-dir".into());
        }
        let args_a = with_profile(&args.host_args, "a");
        let args_b = with_profile(&args.host_args, "b");
        for pair in [&args_a, &args_b] {
            if let Some(at) = pair.iter().position(|a| a == "--profile") {
                if let Some(p) = pair.get(at.saturating_add(1)) {
                    if Path::new(p).exists() {
                        return Err(format!("{p} exists: the scenario needs fresh folders"));
                    }
                }
            }
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let queue: Queue = Arc::new(Mutex::new(VecDeque::new()));
        slint::platform::set_platform(Box::new(Headless { window: window.clone(), queue: queue.clone(), given: std::cell::Cell::new(false) })).map_err(|e| e.to_string())?;
        let app = App::new().map_err(|e| e.to_string())?;
        let preferences = dir.join("ui.txt");
        let network_settings = wire_settings(&app, Some(preferences.clone()));
        app.global::<Settings>().set_choose_language(false);
        window.set_size(PhysicalSize::new(snapshot::WIDTH, snapshot::HEIGHT));
        app.show().map_err(|e| e.to_string())?;
        let mut run = Run { queue, window, dir: dir.to_path_buf(), lines: Vec::new(), failed: 0 };
        // English first: the default of a new install
        live::Live::start(&app, program, &args_a, network_settings.clone()).map(drop)?;
        run.check("English by default", app.get_login_note() == "There is no wallet on this computer yet." || app.get_login_note() == "There is no wallet on this phone yet.", &app.get_login_note());
        // the checks below are written against the Russian wording
        set_language(&app, "ru");

        // ---- a new wallet
        let live = live::Live::start(&app, program, &args_a, network_settings.clone())?;
        run.check("no wallet yet: the login offers to create one", !app.get_has_profile(), &app.get_login_note());
        // ---- the options of the login screen
        app.invoke_open_own();
        app.invoke_save_own("http://plain.example.org".into());
        run.check("an own node without https is refused", app.get_sheet() == 9 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
        app.invoke_save_own("https://node.example.org:3413\n# a note\n".into());
        let own_dir = args_a.iter().position(|a| a == "--profile").and_then(|i| args_a.get(i.saturating_add(1))).and_then(|p| Path::new(p).parent().map(Path::to_path_buf)).unwrap_or_default();
        let saved = std::fs::read_to_string(own_dir.join("own-nodes.txt")).unwrap_or_default();
        run.check("node preferences are saved without installing a trust point", saved == "https://node.example.org:3413\n" && !own_dir.join("own-point.json").exists() && app.get_sheet_error().is_empty(), &app.get_security_note());
        app.set_sheet(0);
        let connection = app.global::<ui::ConnectionCheck>();
        app.invoke_direct_changed(true);
        run.check("the offline managed host does not offer or enable a direct connection",
            connection.get_managed() && !connection.get_available() && !connection.get_open()
                && !direct() && !app.get_direct_post() && live::answers(), "");

        let nostr = app.get_nostr_on();
        let before = std::fs::read(&preferences).map_err(|e| e.to_string())?;
        app.set_busy(true);
        app.invoke_switch_nostr(!nostr);
        run.check("unlocking ignores a concurrent network change", app.get_nostr_on() == nostr
            && std::fs::read(&preferences).is_ok_and(|contents| contents == before), "");
        app.set_busy(false);

        // The managed host has already mirrored its pending route in ui.txt.
        // Keep that file while a directory blocks the next preference write.
        let backup = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
        let saved_preferences = backup.path().join("ui.txt");
        std::fs::rename(&preferences, &saved_preferences).map_err(|e| e.to_string())?;
        std::fs::create_dir(&preferences).map_err(|e| e.to_string())?;
        connection.invoke_choose(true, false);
        run.check("a failed connection preference save keeps the pending route",
            !connection.get_error().is_empty() && !connection.get_blocked()
                && !direct() && live::answers(), &connection.get_error());
        std::fs::remove_dir(&preferences).map_err(|e| e.to_string())?;
        std::fs::rename(&saved_preferences, &preferences).map_err(|e| e.to_string())?;
        connection.invoke_choose(true, false);
        let kept = read_ui_preferences(&preferences).map_err(|e| e.to_string())?;
        run.check("retry saves the connection preference and keeps the pending route",
            connection.get_error().is_empty() && connection.get_blocked() && live::answers()
                && kept.get("tor_blocked").is_some_and(|value| value == "on")
                && kept.get("connection_way").is_some_and(|value| value == "pending")
                && !kept.contains_key("direct_consent"), &connection.get_error());
        connection.invoke_choose(false, false);
        app.set_testnet(true);
        app.invoke_go_create();
        run.check("create page opens", app.get_page() == 2, "");
        app.invoke_make("".into(), "".into(), false);
        run.check("an empty password is refused", app.get_create_step() == 0 && !app.get_flow_error().is_empty(), &app.get_flow_error());
        app.invoke_make(PASSWORD.into(), "other-password-here".into(), false);
        run.check("different passwords are refused", app.get_create_step() == 0 && !app.get_flow_error().is_empty(), &app.get_flow_error());
        app.set_flow_error("".into());
        app.invoke_make(PASSWORD.into(), PASSWORD.into(), false);
        let made = run.pump(&app, SLOW, |a| a.get_create_step() == 1 || !a.get_flow_error().is_empty());
        run.check("the wallet is made and its words are shown", made && app.get_create_step() == 1, &app.get_flow_error());
        let original = words_of(&app);
        app.invoke_back_to_login();
        run.check("leaving the backup step clears words from the window", app.get_page() == 0 && app.get_words().row_count() == 0, "");
        let node_file = own_dir.join("own-nodes.txt");
        std::fs::remove_file(&node_file).map_err(|e| e.to_string())?;
        std::fs::create_dir(&node_file).map_err(|e| e.to_string())?;
        app.invoke_enter(PASSWORD.into());
        let resumed = run.pump(&app, SLOW, |a| a.get_page() != 0 || !a.get_login_error().is_empty());
        run.check("the unfinished backup is available despite a failed chain option", resumed && app.get_page() == 2 && app.get_create_step() == 1, &app.get_login_error());
        let mut words = words_of(&app);
        run.check("resuming backup shows the same 24 words", *words == *original, "");
        drop(original);
        let count = words.split_whitespace().count();
        run.check("24 words", count == 24, &count.to_string());
        let ask: Vec<usize> = app.get_ask().iter().filter_map(|n| usize::try_from(n).ok()).collect();
        let distinct = ask.len() == 3 && ask.windows(2).all(|w| w.first() < w.get(1)) && ask.iter().all(|n| (1..=24).contains(n));
        run.check("three different word numbers are asked", distinct, &format!("{ask:?}"));
        app.invoke_check("".into(), "".into(), "".into());
        run.check("the check step opens", app.get_create_step() == 2, "");
        app.invoke_check("x".into(), "y".into(), "z".into());
        run.check("wrong words are refused", app.get_page() == 2 && !app.get_flow_error().is_empty(), &app.get_flow_error());
        let pick = |n: usize| words.split_whitespace().nth(n.saturating_sub(1)).unwrap_or("").to_uppercase();
        let (a1, a2, a3) = (pick(ask.first().copied().unwrap_or(1)), pick(ask.get(1).copied().unwrap_or(2)), pick(ask.get(2).copied().unwrap_or(3)));
        app.set_flow_error("".into());
        app.invoke_check(format!(" {a1} ").into(), a2.into(), a3.into());
        let finished = run.pump(&app, SLOW, |a| a.get_page() == 0 || !a.get_flow_error().is_empty());
        run.check("the right words (any case, spaces) open the login", finished && app.get_page() == 0 && app.get_flow_error().is_empty(), &app.get_flow_error());
        run.check("the words are gone from the window", app.get_words().row_count() == 0, "");
        app.invoke_enter(PASSWORD.into());
        let refused = run.pump(&app, QUICK, |a| !a.get_busy());
        run.check("the completed profile still requires a valid chain configuration to unlock", refused && app.get_page() == 0 && !app.get_login_error().is_empty(), "");
        std::fs::remove_dir(&node_file).map_err(|e| e.to_string())?;
        std::fs::write(node_file, saved.as_bytes()).map_err(|e| e.to_string())?;
        run.draw("live-login-after-create");

        connection.invoke_begin();
        run.check("a locked wallet cannot start a connection check or show setup", !connection.get_busy()
            && !connection.get_open() && connection.get_setup_stage() == ui::SetupStage::Hidden
            && !app.get_direct_post() && live::profile_locked_at_host(), "");

        // The profile has a wallet instance before its first chain process starts.
        let profile = Path::new(args_a.iter().position(|a| a == "--profile")
            .and_then(|i| args_a.get(i.saturating_add(1))).ok_or("missing test profile")?);
        let instance = std::fs::read_dir(profile).map_err(|e| e.to_string())?
            .filter_map(Result::ok).filter_map(|e| e.file_name().to_str()?.strip_prefix("wallet-").map(str::to_owned))
            .next().ok_or("missing test wallet journal")?;
        let chain_dir = profile.join(format!("chain-{instance}"));
        app.invoke_enter("wrong-password".into());
        run.pump(&app, SLOW, |a| !a.get_busy() && !a.get_login_error().is_empty());
        run.check("a wrong password is refused without showing network setup", app.get_page() == 0
            && app.get_login_error() == "Пароль не подошёл" && connection.get_setup_stage() == ui::SetupStage::Hidden
            && live::profile_locked_at_host(), &app.get_login_error());
        app.set_login_error("".into());
        app.invoke_enter(PASSWORD.into());
        run.check("password check keeps the login page and starts the timer", app.get_page() == 0
            && app.get_busy() && !app.get_opening_loading() && !app.get_opening_elapsed().is_empty(), "");
        app.invoke_cancel_opening();
        let cancelled = run.pump(&app, SLOW, |a| !a.get_busy());
        run.check("cancel during the password check waits for the host to lock", cancelled
            && app.get_page() == 0 && !app.get_opening_loading() && app.get_opening_elapsed().is_empty()
            && app.get_login_error().is_empty() && live::profile_locked_at_host(), &app.get_login_error());
        app.invoke_enter(PASSWORD.into());
        // Hold UI callbacks across one timer unit so a timer restarted at the phase change is observable.
        std::thread::sleep(Duration::from_millis(1100));
        let loading = run.pump(&app, SLOW, |a| a.get_opening_loading() || !a.get_busy());
        run.check("wallet data loads on the login page with the timer running", loading && app.get_page() == 0
            && app.get_busy() && app.get_opening_loading() && !app.get_opening_elapsed().is_empty()
            && app.get_opening_elapsed() != live::span_words(0).as_str()
            && connection.get_setup_stage() == ui::SetupStage::Automatic, &app.get_login_error());
        app.invoke_cancel_opening();
        let cancelled = run.pump(&app, QUICK, |a| !a.get_busy());
        run.check("cancelling wallet data loading leaves the profile locked on the login page", cancelled
            && app.get_page() == 0 && !app.get_opening_loading() && app.get_opening_elapsed().is_empty()
            && connection.get_setup_stage() == ui::SetupStage::Hidden
            && app.get_login_error().is_empty() && live::profile_locked_at_host(), &app.get_login_error());
        app.invoke_enter(PASSWORD.into());
        let asked = run.pump(&app, SLOW, |a| a.get_opening_loading() && connection.get_setup_stage() == ui::SetupStage::Automatic);
        run.check("cancelling before an answer leaves the first setup question pending", asked && app.get_page() == 0
            && connection.get_pending() && !connection.get_direct_active(), &app.get_login_error());
        connection.invoke_automatic(true);
        run.check("yes asks separately about direct synchronisation before opening the dashboard",
            connection.get_setup_stage() == ui::SetupStage::Sync && app.get_page() == 0 && !connection.get_direct_active(), "");
        connection.invoke_sync_during_check(false);
        let opened = run.pump(&app, SLOW, |a| a.get_page() == 1 && connection.get_setup_stage() == ui::SetupStage::Failed);
        run.check("waiting without probe helpers opens the dashboard with an explicit failed check",
            opened && connection.get_pending() && !connection.get_direct_active(), &connection.get_error());
        connection.invoke_work_offline();
        let offline = run.pump(&app, QUICK, |_| connection.get_setup_stage() == ui::SetupStage::Offline);
        run.check("declining direct access keeps the wallet open and offline", offline && app.get_page() == 1
            && !connection.get_direct_active() && connection.get_pending(), &connection.get_error());
        let retry = run.pump(&app, QUICK, |a| a.get_problems().iter().any(|p| p.open && p.retry_connection));
        run.check("the offline problem offers another connection check", retry, "");
        run.check("unlock clears the elapsed indicator on the dashboard", app.get_opening_elapsed().is_empty()
            && !app.get_opening_loading() && !app.get_busy(), "");
        run.check("own nodes are in the chain folder before the unlock", std::fs::read_to_string(chain_dir.join("own-nodes.txt")).unwrap_or_default() == "https://node.example.org:3413\n", "");
        run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
        let mine = app.get_address_full().to_string();
        run.check("Testnet wallet with a tgrin1 address", app.get_network() == "TESTNET" && mine.starts_with("tgrin1"), &app.get_network());
        run.check("the main screen names the version", app.get_app_version() == format!("v{APP_VERSION}").as_str(), &app.get_app_version());
        let rows = app.get_sync_rows();
        let first = rows.row_data(0).map(|r| r.value.to_string()).unwrap_or_default();
        run.check("the path of synchronisation is shown; without a chain process it says so", rows.row_count() >= 5 && first == "не задана", &first);
        let trouble = app.get_problems().iter().find(|p| p.what == "Нет проверки сети")
            .map(|p| (p.what.to_string(), p.help.to_string(), p.open)).unwrap_or_default();
        run.check("the trouble is listed with a line of help", trouble.0 == "Нет проверки сети" && trouble.1.len() > 20 && trouble.2, &trouble.0);
        let report = app.get_problem_report_text();
        run.check("the error report explains the missing chain service once and omits the wallet address",
            report.matches("Нет проверки сети").count() == 1 && report.contains("UTC")
                && report.contains(trouble.1.as_str()) && !mine.is_empty() && !report.contains(&mine), "");
        run.check("the Tor for the address says where it stands", app.get_addr_line() == "Tor для вашего адреса: не настроен — платежи на адрес передаются вручную" && !app.get_addr_good(), &app.get_addr_line());
        // Slatepack text as a file of the wallet's own folder, next to the profile
        let files = app.global::<ui::Files>();
        let said = files.invoke_save("BEGINSLATEPACK. scenario. ENDSLATEPACK.".into());
        let listed = files.invoke_list();
        let back = files.invoke_load(0);
        run.check("a Slatepack text is saved to the wallet's folder and read back", said.starts_with("Сохранено: ") && said.contains("slatepack") && listed.row_count() == 1 && back == "BEGINSLATEPACK. scenario. ENDSLATEPACK.", &said);
        run.check("an empty text is not saved, a file that is not listed is not read", files.invoke_save("  ".into()) == "Нет текста для сохранения" && files.invoke_load(5).is_empty() && files.invoke_load(-1).is_empty(), "");
        // a QR code of the address; none of a text longer than a code holds
        let qr = app.global::<ui::Qr>();
        let code = qr.invoke_picture(mine.as_str().into()).size();
        let none = qr.invoke_picture("a".repeat(3000).into()).size();
        run.check("the address is drawn as a QR code; too long a text gives none", code.width >= 29 && code.width == code.height && none.width == 0, &code.width.to_string());
        run.draw("live-main");

        // ---- sending without money, and what is refused before the host
        app.set_sheet(1);
        app.invoke_send_prepare("1,0000000001".into(), -1, "".into(), false);
        run.check("finer than a nanogrin is refused", app.get_sheet_error() == "Не больше девяти знаков после точки", &app.get_sheet_error());
        app.invoke_send_prepare("1".into(), -1, "grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into(), false);
        run.check("a broken address is refused", app.get_sheet_error().starts_with("Адрес с ошибкой"), &app.get_sheet_error());
        let main_form = fly_safe_display::address(&mine).ok().as_ref().and_then(fly_safe_display::key_of_address).map(|k| fly_safe_display::address_of_key(&k, false)).unwrap_or_default();
        app.invoke_send_prepare("1".into(), -1, main_form.into(), false);
        run.check("a Mainnet address in a Testnet wallet is refused", app.get_sheet_error() == "Это адрес Mainnet, а кошелёк в Testnet", &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.set_send_amount("1".into());
        // Without a chain process the core refuses the read-only calculation.
        let refused = ["Не хватает средств с учётом комиссии", "Кошелёк ещё не принял первый блок. Дождитесь слова «Проверено» на главном экране."];
        run.pump(&app, QUICK, |a| refused.contains(&a.get_send_quote_note().as_str()));
        run.check("no money or no chain: the wallet refuses and says why", !app.get_send_quote_ready() && refused.contains(&app.get_send_quote_note().as_str()), &app.get_send_quote_note());
        // "over Tor, to an address" without an address asks for one before the wallet is asked
        app.set_sheet_error("".into());
        app.invoke_send_prepare("1".into(), -2, "".into(), false);
        run.check("over Tor without an address asks for the address", app.get_sheet_error() == "Впишите адрес получателя grin1…" && !app.get_sheet_busy(), &app.get_sheet_error());
        run.draw("live-send-no-money");
        app.set_sheet(0);

        // ---- receiving a text that is not a payment
        app.set_sheet(4);
        app.set_sheet_error("".into());
        app.invoke_receive_read("BEGINSLATEPACK. not a payment. ENDSLATEPACK.".into());
        run.pump(&app, QUICK, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
        run.check("a text that is not a payment is refused", app.get_sheet() == 4 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
        run.draw("live-receive-refused");

        // ---- an invoice waits with its I1 intact while there is no chain
        app.set_sheet_error("".into());
        app.invoke_receive_read(INVOICE.into());
        run.pump(&app, QUICK, |a| !a.get_sheet_busy() && (!a.get_sheet_error().is_empty() || a.get_sheet() != 4));
        run.check("an invoice waits for the chain and says why", app.get_sheet() == 10 && !app.get_inv_reviewed() && !app.get_signing_wait().is_empty(), &app.get_signing_wait());
        app.invoke_invoice_pay();
        run.pump(&app, Duration::from_millis(300), |_| false);
        run.check("an invoice waiting for the chain cannot be signed", app.get_sheet() == 10 && !app.get_sheet_busy() && !app.get_inv_reviewed(), &app.get_signing_wait());
        run.draw("live-invoice-waiting");
        app.set_sheet(0);

        // ---- a contact
        app.set_sheet(6);
        app.set_sheet_error("".into());
        app.invoke_contact_add("Тест".into(), "npub1notakey".into(), "".into());
        run.pump(&app, QUICK, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
        run.check("a broken key is refused", app.get_sheet() == 6 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.invoke_contact_add("Тест".into(), NPUB.into(), mine.clone().into());
        let saved = run.pump(&app, QUICK, |a| a.get_sheet() == 0 || !a.get_sheet_error().is_empty());
        run.check("a contact is saved", saved && app.get_sheet() == 0, &app.get_sheet_error());
        let listed = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 1);
        run.check("the contact is listed", listed && app.get_contact_names().row_data(0).is_some_and(|n| n == "Тест"), "");
        run.draw("live-main-with-contact");

        // ---- the key for messages, a conversation, all payments
        app.invoke_make_identity();
        let made = run.pump(&app, QUICK, |a| a.get_identity_made());
        run.check("a message key is made", made && app.get_phrase().starts_with("npub1"), &app.get_phrase());
        app.invoke_open_chat(0);
        // O63: on a wide window it opens on the main screen, on a narrow one on a page of its own
        run.check("the conversation opens with the contact's name", (app.get_page() == 1) == app.get_chat_inline() && app.get_chat_name() == "Тест" && app.get_chat_can_write(), &app.get_chat_name());
        // the sign "on a page of its own"
        app.set_page(4);
        app.invoke_chat_send("Привет".into());
        run.pump(&app, QUICK, |a| !a.get_chat_busy() && !a.get_chat_error().is_empty());
        run.check("without delivery a message is refused and says why", app.get_chat_error() == "Не удалось подготовить сообщение. Проверьте «Неполадки» и настройки подключения чата, затем попробуйте снова.", &app.get_chat_error());
        run.draw("live-chat");
        app.invoke_chat_pay();
        run.check("«Send GRIN» from the conversation picks the contact", app.get_sheet() == 1 && app.get_send_to() == 0, "");
        app.set_sheet(0);
        app.global::<Settings>().set_by_hand(true);
        app.invoke_chat_pay();
        run.check("with «By hand» chosen the payment is not addressed to the contact", app.get_sheet() == 1 && app.get_send_to() == -1, "");
        app.global::<Settings>().set_by_hand(false);
        app.set_sheet(0);
        app.invoke_chat_closed();

        // ---- O63-O65: all contacts, a list of them, one changed, the check code
        app.set_page(1);
        let names = |a: &App| -> Vec<String> { a.get_contact_names().iter().map(|n| n.to_string()).collect() };
        let at = |a: &App, name: &str| a.get_contact_names().iter().position(|n| n == name).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1);
        let marked = |a: &App, name: &str| a.get_contacts().iter().find(|c| c.name == name).map(|c| c.checked);
        app.set_sheet(14);
        app.set_sheet_error("".into());
        app.invoke_contacts_add_list(format!("{NPUB2}\nnot a key").into(), "".into());
        run.check("a list with a wrong line names the line and adds nobody", app.get_sheet_error() == "Строка 2: ключ для сообщений начинается с npub1" && names(&app).len() == 1, &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.invoke_contacts_add_list(format!("{NPUB}\n{NPUB2}\n{NPUB3}").into(), format!("\n\n{mine}").into());
        let added = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 3 && !a.get_sheet_busy());
        run.check("a list of contacts is added, each named in turn", added && app.get_contacts_note() == "Добавлено: 2" && names(&app).contains(&"Контакт 2".to_string()) && names(&app).contains(&"Контакт 3".to_string()), &format!("{:?} {}", names(&app), app.get_sheet_error()));
        run.draw("live-contacts");
        app.set_sheet(0);
        app.invoke_sheet_closed(14);
        // one changed: the same window, with its name and address
        app.invoke_contact_edit(at(&app, "Тест"));
        run.check("a contact opens to be changed, with its name", app.get_sheet() == 6 && app.get_contact_editing() && app.get_contact_edit_name() == "Тест" && app.get_contact_edit_address() == mine.as_str(), &app.get_contact_edit_name());
        // The check dialog names the same saved key and address as the contact.
        run.check("contact check shows both saved details", app.get_contact_stored_key() == NPUB && app.get_contact_stored_address() == mine.as_str(), "");
        app.set_contact_edit_address("unsaved edit".into());
        app.invoke_contact_code_ask();
        run.check("unsaved contact details cannot be checked", app.get_contact_code().is_empty() && !app.get_sheet_error().is_empty(), "");
        app.set_contact_edit_address(mine.clone().into());
        // the check code: six words, and the owner's mark
        app.invoke_contact_code_ask();
        let coded = run.pump(&app, QUICK, |a| !a.get_contact_code().is_empty() || !a.get_sheet_error().is_empty());
        let code = app.get_contact_code().to_string();
        run.check("the check code is six words", coded && code.split(" – ").count() == 6 && code.chars().all(|c| c.is_ascii_lowercase() || c == ' ' || c == '–'), &format!("{code} {}", app.get_sheet_error()));
        run.draw("live-contact-check");
        app.invoke_contact_check(true);
        let checked = run.pump(&app, QUICK, |a| a.get_contact_checked() && marked(a, "Тест") == Some(true));
        run.check("«the words are the same» marks the contact as checked", checked, &app.get_sheet_error());
        // a new name keeps the mark; without the address there is nothing it was for
        app.invoke_contact_add("Тест 2".into(), "".into(), mine.clone().into());
        let renamed = run.pump(&app, QUICK, |a| a.get_sheet() == 0 && marked(a, "Тест 2") == Some(true));
        run.check("a changed name is saved and keeps the mark", renamed && names(&app).len() == 3 && !app.get_contact_editing(), &format!("{:?} {}", names(&app), app.get_sheet_error()));
        app.set_sheet(14);
        app.invoke_contacts_add_list(format!("{NPUB}\n{NPUB}").into(), "".into());
        let skipped = run.pump(&app, QUICK, |a| !a.get_sheet_busy() && a.get_contacts_note() == "Добавлено: 0");
        run.check("bulk import skips a checked contact and preserves its name and mark", skipped && marked(&app, "Тест 2") == Some(true) && names(&app).len() == 3, &app.get_contacts_note());
        app.set_sheet(0);
        app.invoke_sheet_closed(14);
        app.invoke_contact_edit(at(&app, "Тест 2"));
        run.check("bulk import preserves the saved wallet address", app.get_contact_stored_address().as_str() == mine, &app.get_sheet_error());
        app.invoke_contact_add("Тест 2".into(), "".into(), "".into());
        let unmarked = run.pump(&app, QUICK, |a| a.get_sheet() == 0 && marked(a, "Тест 2") == Some(false));
        run.check("with the address gone the mark is gone", unmarked, &app.get_sheet_error());
        app.invoke_contact_edit(at(&app, "Тест 2"));
        app.invoke_contact_code_ask();
        run.pump(&app, QUICK, |a| !a.get_sheet_error().is_empty() || !a.get_contact_code().is_empty());
        run.check("a contact without an address has no code, and the window says what to do", app.get_contact_code().is_empty() && app.get_sheet_error() == "Сверять пока нечего: сначала сохраните адрес кошелька контакта", &app.get_sheet_error());
        app.set_sheet(0);
        app.invoke_sheet_closed(6);
        // O70: conversations in windows of their own
        let apart = || live::apart::keys().len();
        app.invoke_chat_apart(at(&app, "Контакт 2"));
        run.check("a conversation opens in a window of its own and the main screen stays", apart() == 1 && app.get_page() == 1 && app.get_apart_note().is_empty(), &app.get_apart_note());
        app.invoke_chat_apart(at(&app, "Контакт 2"));
        run.check("one contact has one window", apart() == 1, &apart().to_string());
        #[cfg(feature = "layout-audit")]
        {
            let open = live::apart::keys();
            let contacts = names(&app);
            let refreshed = live::audit_contacts_list_timeout(&app);
            run.check("a contacts.list timeout keeps the book and detached chat open", refreshed && live::apart::keys() == open && names(&app) == contacts, "");
        }
        app.invoke_chat_apart(at(&app, "Контакт 3"));
        app.invoke_chat_apart(at(&app, "Тест 2"));
        app.invoke_chat_apart(-1);
        run.check("three windows at most, and none for nobody", apart() == live::apart::MOST, &apart().to_string());
        run.pump(&app, QUICK, |a| !a.get_busy());
        // the sign «send GRIN» of a contact, then one deleted, then all
        app.invoke_contact_pay(at(&app, "Контакт 3"));
        run.check("«send GRIN» next to a contact opens the send window with that contact", app.get_sheet() == 1 && app.get_send_to() == at(&app, "Контакт 3"), &app.get_send_to().to_string());
        app.set_send_amount("1.5".into());
        app.invoke_contact_pay(at(&app, "Тест 2"));
        run.check("another chat cannot replace the recipient in an existing payment form", app.get_send_to() == at(&app, "Контакт 3") && app.get_send_amount() == "1.5", "");
        app.set_sheet(0);
        app.invoke_contact_remove(at(&app, "Контакт 2"));
        let removed = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 2);
        run.check("a contact is deleted", removed && !names(&app).contains(&"Контакт 2".to_string()), &format!("{:?}", names(&app)));
        run.check("the window of a deleted contact closes", apart() == 2, &apart().to_string());
        app.invoke_contacts_remove_all();
        let none = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 0);
        run.check("all contacts are deleted", none, &format!("{:?}", names(&app)));
        run.check("with the contacts their windows go", apart() == 0, &apart().to_string());

        // ---- O61, 0.5.1: a QR code as a picture where the owner chooses (here: a folder of the run)
        let exports = std::env::temp_dir().join(format!("grinsight-scenario-exports-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&exports);
        crate::export::use_folder(exports.clone());
        files.invoke_export("qr".into(), mine.as_str().into());
        let said = files.get_export_note().to_string();
        let picture = said.strip_prefix("Сохранено: ").map(|p| std::fs::read(p).unwrap_or_default()).unwrap_or_default();
        run.check("the QR code of the address is saved as a PNG picture", said.ends_with(".png") && picture.starts_with(&[0x89, b'P', b'N', b'G']), &said);
        files.invoke_export("qr".into(), "a".repeat(3000).into());
        run.check("no picture of a text too long for a code, and a picture is not offered as a text", files.get_export_note() == "Сохранять нечего" && files.invoke_list().row_count() == 1, &files.get_export_note());
        let _ = std::fs::remove_dir_all(&exports);

        // ---- K196 in the window: the outputs, collecting, small ones with payments
        app.set_sheet(13);
        app.set_sheet_error("".into());
        app.invoke_collect_ask();
        run.pump(&app, QUICK, |a| !a.get_sheet_error().is_empty() || !a.get_collect_plan().is_empty());
        run.check("with nothing to collect the wallet says so and asks nothing", app.get_collect_plan().is_empty() && app.get_sheet_error() == "Собирать нечего: сейчас можно потратить меньше двух выходов", &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.invoke_set_gather(true);
        let told = run.pump(&app, Duration::from_secs(8), |_| live::gather_at_host() == Some(true));
        run.check("«small ones go along» is switched on, and the wallet process is told", told && app.get_gather(), "");
        app.invoke_set_gather(false);
        let untold = run.pump(&app, Duration::from_secs(8), |_| live::gather_at_host() == Some(false));
        run.check("and switched off again", untold && !app.get_gather(), "");
        app.set_sheet(0);
        app.invoke_sheet_closed(13);

        // ---- O64: asking for GRIN from the window
        app.set_sheet(4);
        app.set_sheet_error("".into());
        app.invoke_invoice_make("много".into());
        run.check("an amount that is not a number makes no invoice", app.get_sheet() == 4 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.invoke_invoice_make("1.5".into());
        run.pump(&app, QUICK, |a| a.get_sheet() == 2 || !a.get_sheet_error().is_empty());
        let made = app.get_sheet() == 2 && app.get_out_text().starts_with("BEGINSLATEPACK.") && app.get_out_wants_reply();
        let vague = "Кошелёк сейчас этого не делает: например, цепь ещё не проверена или платёж уже закрыт";
        run.check("an invoice is made and shown to pass on, or the wallet says in its own words why not", made || (app.get_sheet() == 4 && !app.get_sheet_error().is_empty() && app.get_sheet_error() != vague), &format!("sheet {} {}", app.get_sheet(), app.get_sheet_error()));
        if made {
            app.invoke_out_reply("это не ответ".into());
            run.pump(&app, QUICK, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
            run.check("a text that is not the payer's answer is refused in the invoice's window", app.get_sheet() == 2 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
            run.draw("live-invoice-made");
        }
        app.set_sheet(0);
        app.invoke_sheet_closed(2);
        app.set_page(5);
        run.check("all payments open", app.get_page() == 5, "");
        app.set_page(1);
        app.invoke_set_auto(true);
        run.pump(&app, QUICK, |a| a.get_auto_receive() != "выключен: каждый платёж принимаете вы");
        run.pump(&app, Duration::from_secs(4), |_| false);
        run.check("auto-receive stays honestly off without a verified chain", !app.get_auto_on(), &app.get_auto_receive());

        // ---- the password and the words
        const NEW_PASSWORD: &str = "scenario-second-password";
        app.set_sheet(7);
        app.invoke_change_password("wrong-old-password".into(), NEW_PASSWORD.into(), NEW_PASSWORD.into());
        run.pump(&app, SLOW, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
        run.check("a wrong current password changes nothing", app.get_sheet_error() == "Пароль не подошёл", &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.invoke_change_password(PASSWORD.into(), NEW_PASSWORD.into(), NEW_PASSWORD.into());
        run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (!a.get_security_note().is_empty() || !a.get_sheet_error().is_empty()));
        run.check("the password is changed", app.get_security_note() == "Пароль изменён.", &app.get_sheet_error());
        app.invoke_show_words(NEW_PASSWORD.into());
        run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (a.get_sheet() == 8 || !a.get_sheet_error().is_empty()));
        let shown = words_of(&app);
        run.check("the words shown are the wallet's words", app.get_sheet() == 8 && shown.as_str() == words.as_str(), &app.get_sheet_error());
        app.invoke_words_closed();
        app.set_sheet(0);
        run.check("closing drops the words from the window", app.get_words().row_count() == 0, "");
        // 0.5.0: the message key for the password; brought back into the same wallet it changes nothing
        app.set_sheet(26);
        app.invoke_show_key("wrong-scenario-password".into());
        run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (a.get_sheet() == 25 || !a.get_sheet_error().is_empty()));
        run.check("a wrong password shows no message key", app.get_sheet() == 26 && app.get_sheet_error() == "Пароль не подошёл", &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.invoke_show_key(NEW_PASSWORD.into());
        run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (a.get_sheet() == 25 || !a.get_sheet_error().is_empty()));
        let key = zeroize::Zeroizing::new(app.get_words_line().to_string());
        run.check("the message key is shown for the password", app.get_sheet() == 25 && key.starts_with("nsec1") && app.get_secret_on_screen(), &app.get_sheet_error());
        app.invoke_words_closed();
        app.set_sheet(26);
        run.check("closing drops the message key from the window", app.get_words_line().is_empty(), "");
        app.invoke_import_key(NEW_PASSWORD.into(), key.as_str().into());
        run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (!a.get_sheet_error().is_empty() || !a.get_security_note().is_empty()));
        run.check("the wallet's own key is not taken again", app.get_sheet_error() == "Этот кошелёк уже пользуется этим ключом", &app.get_sheet_error());
        app.set_sheet_error("".into());
        app.set_security_note("".into());
        app.set_sheet(0);

        // O70: a conversation open in a window of its own does not outlive the lock
        app.set_sheet(6);
        app.invoke_contact_add("Окно".into(), NPUB2.into(), "".into());
        let again = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 1 && a.get_sheet() == 0);
        app.invoke_chat_apart(0);
        let open_before = live::apart::keys().len();
        // Delayed IPC completions use exactly the same session fence as spawn().
        let delayed_failure = |kind| live::scoped_callback(move |app: App| {
            live::note_command(&app, kind, &Err::<(), _>(fly_host_link::CallError::Timeout));
        });
        let old_payment = delayed_failure(sync::Kind::PaymentCommand);
        let old_chat = delayed_failure(sync::Kind::MessageSend);
        // The failure writer uses no wallet arguments or RPC text.
        last_ui_failure::record(&own_dir.join("profile")).map_err(|err| err.to_string())?;
        let baseline = app.get_active_problems();
        delayed_failure(sync::Kind::MessageSend)(app.clone_strong());
        run.check("a diagnostic failure is visible in profile A with its separate chat open",
            open_before == 1 && app.get_active_problems() == baseline.saturating_add(1)
                && app.get_problem_report_text().contains(sync::words(sync::Kind::MessageSend).0), "");
        app.invoke_leave();
        let locked = run.pump(&app, SLOW, |a| !a.get_busy());
        run.check("leaving locks and shows the login", locked && app.get_page() == 0 && app.get_login_error().is_empty(), "");
        run.check("locking clears the report before another profile opens",
            app.get_problem_report_text().is_empty() && app.get_problem_report_rows().row_count() == 0, "");
        run.check("locking closes the conversations in windows of their own", again && open_before == 1 && live::apart::keys().is_empty(), &format!("{again} {open_before}"));
        app.invoke_enter(PASSWORD.into());
        run.pump(&app, SLOW, |a| !a.get_busy() && !a.get_login_error().is_empty());
        run.check("the old password no longer opens it", app.get_page() == 0 && app.get_login_error() == "Пароль не подошёл", &app.get_login_error());
        app.set_login_error("".into());
        app.invoke_save_own("".into());
        app.set_sheet(0);
        app.invoke_enter(NEW_PASSWORD.into());
        let opened = run.pump(&app, SLOW, |a| a.get_page() == 1);
        run.check("the new password opens the offline profile without asking about Tor again",
            opened && connection.get_setup_stage() == ui::SetupStage::Offline, &app.get_login_error());
        let crash_title = tr("Last wallet window failure", "Последний аварийный сбой окна кошелька");
        run.check("the reopened profile shows its one recorded window failure",
            app.get_problem_report_text().matches(crash_title).count() == 1, "");
        run.check("cleared options leave the chain folder too", !chain_dir.join("own-nodes.txt").exists() && !chain_dir.join("own-point.json").exists(), "");
        app.invoke_leave();
        drop(live);

        // ---- the same words restore the same wallet elsewhere
        let live = live::Live::start(&app, program, &args_b, network_settings)?;
        run.check("second folder: no wallet yet", !app.get_has_profile(), "");
        app.invoke_go_restore();
        app.invoke_restore("abandon ability able".into(), "1".into(), "1".into(), true);
        run.check("three words are refused", app.get_page() == 3 && !app.get_flow_error().is_empty(), &app.get_flow_error());
        app.set_flow_error("".into());
        app.invoke_restore(words.as_str().into(), "1".into(), "1".into(), false);
        run.check("a short restore password is refused by default", app.get_page() == 3 && !app.get_flow_error().is_empty(), &app.get_flow_error());
        app.set_flow_error("".into());
        app.invoke_restore(words.as_str().into(), "1".into(), "1".into(), true);
        let restored = run.pump(&app, SLOW, |a| a.get_page() == 0 || !a.get_flow_error().is_empty());
        run.check("the words restore a wallet with an explicitly approved short password", restored && app.get_page() == 0, &app.get_flow_error());
        words.zeroize();
        app.invoke_enter("1".into());
        let asked = run.pump(&app, SLOW, |a| a.get_opening_loading() && connection.get_setup_stage() == ui::SetupStage::Automatic);
        run.check("the restored profile gets its own connection question", asked && app.get_page() == 0
            && connection.get_pending() && !connection.get_direct_active(), &app.get_login_error());
        connection.invoke_automatic(false);
        run.pump(&app, SLOW, |a| a.get_page() == 1 || !a.get_login_error().is_empty());
        run.check("declining automatic setup shows the direct IP notice on the restored dashboard", app.get_page() == 1
            && connection.get_direct_active() && connection.get_setup_stage() == ui::SetupStage::DirectNotice
            && connection.get_offer().is_empty(), &connection.get_error());
        run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
        run.check("the restored wallet has the same address", app.get_address_full() == mine.as_str(), "");
        run.check("unlocking the restored wallet reports its short password", app.get_page() == 1 && app.get_short_password(), &app.get_login_error());
        let before = (app.get_active_problems(), app.get_problem_report_text());
        old_payment(app.clone_strong());
        old_chat(app.clone_strong());
        run.check("two late RPC failures from A leave B's problem count and copyable report untouched",
            app.get_active_problems() == before.0 && app.get_problem_report_text() == before.1
                && !before.1.contains(sync::words(sync::Kind::MessageSend).0)
                && !before.1.contains(crash_title) && live::apart::keys().is_empty(), "");
        run.draw("live-main-restored");
        app.invoke_leave();
        let locked = run.pump(&app, QUICK, |a| !a.get_busy());
        run.check("the restored direct profile locks", locked && live::profile_locked_at_host(), "");
        app.invoke_enter("1".into());
        let reopened = run.pump(&app, SLOW, |a| a.get_page() == 1 || connection.get_asking());
        run.check("a later unlock of the direct profile skips the questions and the one-time notice", reopened
            && app.get_page() == 1 && connection.get_setup_stage() == ui::SetupStage::Hidden && connection.get_direct_active(), "");
        app.invoke_leave();

        // ---- several wallets side by side: the second lives next to the first, under its own password
        let locked = run.pump(&app, QUICK, |a| !a.get_busy() && a.get_page() == 0);
        let mut side = args_b.clone();
        crate::wallets::apply(&mut side, true);
        let beside = app.global::<ui::Wallets>();
        beside.invoke_refresh();
        run.check("one wallet is listed, and another can be added", locked && beside.get_list().row_count() == 1 && beside.get_current() == 1 && beside.get_can_add(), "");
        beside.invoke_add();
        let moved = run.pump(&app, SLOW, |a| !a.get_busy());
        let chosen = || crate::wallets::first().map(|first| crate::wallets::chosen(&first));
        let second = crate::wallets::first().and_then(|first| crate::wallets::folder(&first, 2));
        run.check("a new wallet gets the next folder, empty so far", moved && !app.get_has_profile() && beside.get_current() == 2
            && !beside.get_failed() && chosen() == Some(2), &app.get_login_note());
        app.set_testnet(true);
        app.invoke_go_create();
        app.invoke_make(NEW_PASSWORD.into(), NEW_PASSWORD.into(), false);
        let made = run.pump(&app, SLOW, |a| a.get_create_step() == 1 || !a.get_flow_error().is_empty());
        let mut other = words_of(&app);
        let ask: Vec<usize> = app.get_ask().iter().filter_map(|n| usize::try_from(n).ok()).collect();
        app.invoke_check("".into(), "".into(), "".into());
        let word = |n: usize| other.split_whitespace().nth(ask.get(n).copied().unwrap_or(1).saturating_sub(1)).unwrap_or("").to_owned();
        let (w1, w2, w3) = (word(0), word(1), word(2));
        app.invoke_check(w1.into(), w2.into(), w3.into());
        let finished = run.pump(&app, SLOW, |a| a.get_page() == 0 || !a.get_flow_error().is_empty());
        other.zeroize();
        run.check("the second wallet is made in its own folder", made && finished && app.get_has_profile()
            && second.as_ref().is_some_and(|dir| dir.join("profile.json").is_file()), &app.get_flow_error());
        beside.invoke_refresh();
        run.check("both wallets are listed, the second is the open one", beside.get_list().row_count() == 2 && beside.get_current() == 2, "");
        app.invoke_enter("1".into());
        let refused = run.pump(&app, SLOW, |a| !a.get_busy());
        run.check("the first wallet's password does not open the second", refused && app.get_page() == 0 && !app.get_login_error().is_empty(), &app.get_login_error());
        beside.invoke_pick(1);
        let back = run.pump(&app, SLOW, |a| !a.get_busy());
        run.check("the first wallet is chosen again", back && app.get_has_profile() && beside.get_current() == 1 && chosen() == Some(1), "");
        app.invoke_enter(NEW_PASSWORD.into());
        let refused = run.pump(&app, SLOW, |a| !a.get_busy());
        run.check("the second wallet's password does not open the first", refused && app.get_page() == 0 && !app.get_login_error().is_empty(), &app.get_login_error());
        app.invoke_enter("1".into());
        let opened = run.pump(&app, SLOW, |a| a.get_page() == 1 || !a.get_login_error().is_empty());
        run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
        run.check("the first wallet opens with its own password and is the same wallet", opened && app.get_page() == 1 && app.get_address_full() == mine.as_str(), &app.get_login_error());
        app.invoke_leave();
        run.pump(&app, QUICK, |a| !a.get_busy());
        drop(live);

        let passed = run.lines.len().saturating_sub(run.failed);
        run.lines.push(format!("passed {passed}, failed {}", run.failed));
        let text = run.lines.join("\n");
        println!("{text}");
        std::fs::write(dir.join("scenario.log"), text).map_err(|e| e.to_string())?;
        Ok(run.failed == 0)
    }
}

#[cfg(test)]
mod screenshot_choice_tests {
    use super::{screenshots_choice, screenshots_word};

    /// A phone allows screenshots until the owner switches them off, and the
    /// choice is written down either way; a computer has no such switch.
    #[test]
    fn a_phone_allows_screenshots_until_the_owner_says_no() {
        assert!(screenshots_choice(None, true));
        assert!(screenshots_choice(Some("on"), true));
        assert!(!screenshots_choice(Some("off"), true));
        assert!(!screenshots_choice(None, false));
        assert!(!screenshots_choice(Some("on"), false));
        assert_eq!(screenshots_word(true, true), Some("on"));
        assert_eq!(screenshots_word(false, true), Some("off"));
        assert_eq!(screenshots_word(true, false), None);
        assert_eq!(screenshots_word(false, false), None);
    }
}

#[cfg(test)]
mod version_tests {
    use super::APP_VERSION;

    /// The version is three numbers with dots between them, and it stands
    /// in the source exactly once, on a line of its own, in the form the
    /// packing scripts look for.
    #[test]
    fn the_version_is_three_numbers_on_the_line_the_scripts_read() {
        let parts: Vec<&str> = APP_VERSION.trim_end_matches(|c: char| c.is_ascii_uppercase()).split('.').collect();
        assert_eq!(parts.len(), 3, "{APP_VERSION}");
        for part in parts {
            assert!(!part.is_empty() && part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit()), "{APP_VERSION}");
            assert!(part == "0" || !part.starts_with('0'), "{APP_VERSION}");
        }
        let line = format!("pub const APP_VERSION: &str = \"{APP_VERSION}\";");
        // 0.5.2B: the node gives the same version through Tor
        let chain = include_str!("../../../chain/fly-chain/src/lib.rs");
        assert!(chain.contains(&format!("pub const GRINSIGHT_VERSION: &str = \"{APP_VERSION}\";")), "fly-chain GRINSIGHT_VERSION");
        assert_eq!(include_str!("lib.rs").lines().filter(|l| *l == line).count(), 1);
    }

    /// The login screen names the same version.
    #[test]
    fn the_window_names_the_version() {
        let shown = super::fill(super::tr("GrinSight {} · a wallet for people", "GrinSight {} · кошелёк для людей"), &[APP_VERSION]);
        assert!(shown.contains(&format!("GrinSight {APP_VERSION} ")), "{shown}");
    }
}
