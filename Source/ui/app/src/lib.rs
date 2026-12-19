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
#[path = "../../../test-support/checked.rs"]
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
mod wallets;
mod profile_settings;
mod words;
mod commands;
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
mod pointer_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod card_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod send_contact_tests;
#[cfg(all(test, feature = "layout-audit"))]
mod marketplace_layout_tests;
mod language;
#[cfg(windows)]
mod alt_codes;
mod last_ui_failure;
mod live;
mod people_filter;
mod qr;
mod release_news;
#[path = "../../../paycore/host/src/relay_preferences.rs"]
mod relay_preferences;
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
#[cfg(any(test, feature = "qa-tools"))]
use fly_safe_display::{address, amount, NANO};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use ui::{App, Device, Problem, Settings, SyncRow, Theme, ThemeName};
#[cfg(any(test, feature = "qa-tools"))]
use ui::{ChatLine, Contact, Op, OpLine, Waiting};

/// Sample words for drawing the creation screen. Not a wallet: made-up
/// words in the shape of a phrase.
#[cfg(any(test, feature = "qa-tools"))]
const SAMPLE_WORDS: [&str; 24] = [
    "sample", "not", "a", "wallet", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty",
    "twenty1", "twenty2", "twenty3", "twenty4",
];

/// Fills the windows over the main screen with sample values, for snapshots.
#[cfg(any(test, feature = "qa-tools"))]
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
        ThemeName::Emerald => "emerald",
        ThemeName::Ice => "ice",
        ThemeName::Honey => "honey",
        ThemeName::Mono => "mono",
        ThemeName::Instrument => "instrument",
    }
}

// Keep old preference and backup spellings readable. Save the three
// canonical values, all of which are understood by earlier clients.
fn saved_tint(word: &str) -> Option<ui::Tint> {
    match word {
        "cyan" | "ice" | "emerald" => Some(ui::Tint::Emerald),
        "honey" | "vivid" | "mono" => Some(ui::Tint::Honey),
        "aurora" => Some(ui::Tint::Aurora),
        _ => None,
    }
}

fn tint_word(tint: ui::Tint) -> &'static str {
    match tint {
        ui::Tint::Cyan | ui::Tint::Emerald => "emerald",
        ui::Tint::Honey | ui::Tint::Vivid | ui::Tint::Mono => "honey",
        ui::Tint::Aurora => "aurora",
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

const DEFAULT_TILES: [i32; 6] = [1, 2, 3, 4, -5, -6];

fn tile_order(s: &str) -> Option<[i32; 6]> {
    let mut values = [0; 6];
    let mut keys = s.split(',');
    for i in 0..values.len() {
        let value = keys.next()?.parse::<i32>().ok()?;
        let id = value.checked_abs()?;
        if !(1..=6).contains(&id) || values[..i].iter().any(|v: &i32| v.abs() == id) {
            return None;
        }
        values[i] = value;
    }
    keys.next().is_none().then_some(values)
}

#[test]
fn tile_order_rejects_missing_duplicate_or_unrecognized_ids() {
    assert_eq!(tile_order("-6,3,2,-1,4,5"), Some([-6,3,2,-1,4,5]));
    for invalid in ["1,2", "1,2,3,4,5,6,7", "1,2,3,-2,5,6", "-2147483648,2,3,4,5,6", "0,2,3,4,5,6"] {
        assert!(tile_order(invalid).is_none());
    }
}

const UI_FIELDS: &[&str] = &[
    "lang", "theme", "direct", "delivery", "tor", "nostr", "received", "history-hidden", "ip-notice",
    "gather", "requisites", "problems", "tor_blocked", "inactive_relays", "auto-finalize-contacts",
    "connection_way", "connection_checked", "direct_consent", "direct_no_ask", "direct_launches",
    "other-coins", "look", "tint", "screenshots", "first-steps", "welcome", "interface",
    "home-tiles", "first-start", "card-name", "card-name-ask", "board-default", "exchange-default", "compare-new", "notices",
];

/// 0.5.3: the answers of the first-start window that still wait for the new
/// wallet, as one word: the way to go online (0 Tor, 1 directly, 2 by
/// service), then a 1 or 0 each for Nostr over Tor, the chain over Tor,
/// bridges first, the Nostr key, the contact, blocks during the check, the
/// questions of the first unlock still to answer, the key still to make and
/// the three ways still to show; 0.5.3B adds the interface still to ask and
/// the choices made again for a wallet that exists. Four Tor method bits
/// and the target slot follow. Nothing while nothing waits.
fn first_start_word(app: &App) -> Option<String> {
    let onboarding = app.global::<ui::Onboarding>();
    let check = app.global::<ui::ConnectionCheck>();
    if !(onboarding.get_pending() || onboarding.get_key_due() || onboarding.get_ways_due() || onboarding.get_interface_due()) {
        return None;
    }
    let bit = |on: bool| if on { '1' } else { '0' };
    let mut word = onboarding.get_mode().clamp(0, 3).to_string();
    for on in [onboarding.get_nostr_tor(), onboarding.get_chain_tor(), onboarding.get_bridges(),
        onboarding.get_nostr(), onboarding.get_publish(), onboarding.get_sync_now(),
        onboarding.get_pending(), onboarding.get_key_due(), onboarding.get_ways_due(),
        onboarding.get_interface_due(), onboarding.get_redo(), check.get_try_direct(), check.get_try_obfs4(),
        check.get_try_snowflake(), check.get_try_webtunnel()] {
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
    let chars: Vec<char> = word.chars().collect();
    // ten signs before 0.5.3B, twelve since
    if !matches!(chars.len(), 10 | 12 | 16) || !matches!(chars[0], '0'..='2') && !(chars.len() == 16 && chars[0] == '3') || chars[1..].iter().any(|c| !matches!(c, '0' | '1')) {
        return;
    }
    let on = |i: usize| chars[i] == '1';
    onboarding.set_for_wallet(slot);
    onboarding.set_mode(i32::from(chars[0] as u8 - b'0'));
    // A legacy direct payment choice meant the whole wallet was direct.
    if chars.len() < 16 && chars[0] == '2' && !on(1) { onboarding.set_mode(1); }
    onboarding.set_nostr_tor(chars.len() < 16 || on(1));
    if chars.len() == 16 {
        let check = app.global::<ui::ConnectionCheck>();
        check.set_try_direct(on(12));
        check.set_try_obfs4(on(13));
        check.set_try_snowflake(on(14));
        check.set_try_webtunnel(on(15));
    }
    onboarding.set_chain_tor(on(2));
    onboarding.set_bridges(on(3));
    onboarding.set_nostr(on(4));
    onboarding.set_publish(on(5));
    onboarding.set_sync_now(chars.len() == 16 && !onboarding.get_chain() && on(6));
    onboarding.set_pending(on(7));
    onboarding.set_key_due(on(8));
    onboarding.set_ways_due(on(9));
    onboarding.set_interface_due(chars.len() >= 12 && on(10));
    onboarding.set_redo(chars.len() >= 12 && on(11));
    onboarding.set_key_quiet(on(8) && !on(5));
    onboarding.set_answered(true);
}

fn parse_ui_preferences(text: &str) -> UiPreferences {
    text.lines().take(UI_FIELDS.len()).filter_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        let key = UI_FIELDS.iter().copied().find(|known| *known == key)?;
        Some((key, value.to_owned()))
    }).collect()
}

fn lock_ui_preferences(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    let directory = settings_directory(path);
    std::fs::create_dir_all(directory)?;
    {
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(directory.join("ui.lock"))?;
        lock.try_lock().map_err(std::io::Error::other)?;
        Ok(Some(lock))
    }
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

/// 0.5.3B: the settings a backup carries: how the wallet looks and behaves,
/// nothing of a first start or of what was hidden on this device.
const BACKUP_SETTINGS: &[&str] = &[
    "lang", "tint", "interface", "delivery", "auto-finalize-contacts", "requisites",
    "received", "gather", "problems", "other-coins", "card-name", "card-name-ask",
];

/// 0.5.3B: one `name=value` of a backup: a name of [`BACKUP_SETTINGS`], a
/// short value on one line.
pub(crate) fn backup_setting_ok(line: &str) -> bool {
    line.split_once('=').is_some_and(|(name, value)| BACKUP_SETTINGS.contains(&name)
        && value.chars().count() <= 64 && !value.chars().any(char::is_control)
        && match name {
            "auto-finalize-contacts" | "gather" | "other-coins" | "card-name-ask" => matches!(value, "on" | "off"),
            "delivery" => matches!(value, "hand" | "tor"),
            "received" => value.parse::<u64>().is_ok_and(|n| (1..=1000).contains(&n)),
            "interface" => matches!(value, "instrument" | "flow"),
            "requisites" | "problems" => matches!(value, "collapsed" | "expanded"),
            _ => true,
        })
}

/// 0.5.3B: the settings of this window as lines of a backup.
pub(crate) fn backup_settings(app: &App) -> Vec<String> {
    ui_preferences(app).into_iter().filter(|(name, _)| BACKUP_SETTINGS.contains(name))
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
            ("interface", word) => {
                app.global::<Theme>().set_flow(word == "flow");
                true
            }
            ("delivery", word) => { settings.set_by_hand(word == "hand"); true }
            ("auto-finalize-contacts", word) => { settings.set_auto_finalize_contacts(word != "off"); true }
            ("requisites", word) => { settings.set_requisites_collapsed(word == "collapsed"); true }
            ("received", count) => count.parse::<u64>().ok().filter(|n| (1..=1000).contains(n)).map(set_confirmations).is_some(),
            ("gather", word) => { set_gather(word == "on"); true }
            ("problems", word) => { settings.set_problems_collapsed(word == "collapsed"); true }
            ("other-coins", word) => { settings.set_other_coins_enabled(word == "on"); true }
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
    assert!(!backup_setting_ok("card-name=a\nb"));
}

fn ui_preferences(app: &App) -> UiPreferences {
    let settings = app.global::<Settings>();
    let mut values = UiPreferences::from([
        ("lang", settings.get_language().to_string()),
        // 0.4.9A: the theme is kept under `look`; the `theme` of earlier
        // versions is left as it was and no longer read, so that everyone
        // starts once on Прибор and may pick an old theme again
        ("look", theme_word(app.global::<Theme>().get_name()).into()),
        ("home-tiles", settings.get_home_tiles().iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",")),
        ("tint", tint_word(app.global::<Theme>().get_tint()).into()),
        // The two wallet layouts: Прибор and Лента.
        ("interface", if app.global::<Theme>().get_flow() { "flow" } else { "instrument" }.into()),
        ("delivery", if settings.get_by_hand() { "hand" } else { "tor" }.into()),
        ("auto-finalize-contacts", if settings.get_auto_finalize_contacts() { "on" } else { "off" }.into()),
        ("requisites", if settings.get_requisites_collapsed() { "collapsed" } else { "expanded" }.into()),
    ]);
    if confirmations() != 0 { values.insert("received", confirmations().to_string()); }
    if history_hidden() != 0 { values.insert("history-hidden", history_hidden().to_string()); }
    if app.global::<ui::ConnectionCheck>().get_ip_acknowledged() {
        values.insert("ip-notice", "accepted-v1".into());
    }
    values.insert("gather", if gather() { "on" } else { "off" }.into());
    values.insert("problems", if settings.get_problems_collapsed() { "collapsed" } else { "expanded" }.into());
    values.insert("other-coins", if settings.get_other_coins_enabled() { "on" } else { "off" }.into());
    if settings.get_first_steps_hidden() { values.insert("first-steps", "hidden".into()); }
    if settings.get_welcome_done() { values.insert("welcome", "done".into()); }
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

/// 0.5.3 (D1): only a name a card can carry is kept in the settings file.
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
    assert_eq!(app.global::<Theme>().get_flow(), cfg!(any(target_os = "windows", target_os = "linux", target_os = "android")));
    app.global::<Theme>().set_flow(false);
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
    onboarding.set_ways_due(true);
    assert!(app.global::<Settings>().invoke_save());
    assert!(std::fs::read_to_string(&path)?.lines().any(|line| line == "first-start=2111110111000111:2"));
    let again = App::new()?;
    wire_settings(&again, Some(path.clone()));
    assert!(!again.global::<Theme>().get_flow(), "keep the saved Classic interface");
    let restored = again.global::<ui::Onboarding>();
    assert!(restored.get_pending() && restored.get_key_due() && restored.get_ways_due() && restored.get_answered());
    assert!(restored.get_chain() && !restored.get_direct() && restored.get_bridges() && !restored.get_sync_now());
    assert!(!restored.get_key_quiet());
    assert_eq!(restored.get_for_wallet(), 2);
    assert!(!again.global::<ui::ConnectionCheck>().get_try_direct());
    // used up: the word goes from the file
    restored.set_pending(false);
    restored.set_key_due(false);
    restored.set_ways_due(false);
    assert!(again.global::<Settings>().invoke_save());
    assert!(!std::fs::read_to_string(&path)?.contains("first-start"));
    // a word that is not one of ours is left alone
    let odd = App::new()?;
    std::fs::write(&path, "lang=en\nfirst-start=9x\n")?;
    wire_settings(&odd, Some(path));
    assert!(!odd.global::<ui::Onboarding>().get_pending());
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
    // 0.4.9A: Прибор is the only theme; an older theme comes back as its colour
    let mut tiles = DEFAULT_TILES;
    let mut look_tint: Option<ui::Tint> = None;
    let mut tint: Option<ui::Tint> = None;
    let mut network_policy = NetworkPolicy::default();
    let mut screenshots: Option<&'static str> = None;
    let mut flow = cfg!(any(target_os = "windows", target_os = "linux", target_os = "android"));
    if let Some(text) = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
        network_policy = NetworkPolicy::from_saved(&parse_ui_preferences(&text));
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
                "compare-new=off" => app.global::<Settings>().set_compare_new(false),
                "notices=off" => app.global::<Settings>().set_notices_muted(true),
                "other-coins=on" => app.global::<Settings>().set_other_coins_enabled(true),
                "first-steps=hidden" => app.global::<Settings>().set_first_steps_hidden(true),
                "welcome=done" => app.global::<Settings>().set_welcome_done(true),
                word if word.starts_with("home-tiles=") => {
                    tiles = tile_order(&word["home-tiles=".len()..]).unwrap_or(DEFAULT_TILES);
                }
                "interface=flow" => flow = true,
                "interface=instrument" => flow = false,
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
    // Older Android profiles recorded instrument unconditionally. Select by width.
    app.global::<Theme>().set_flow(flow || cfg!(target_os = "android"));
    // The initial palette is independent of the selected layout and platform.
    app.global::<Theme>().set_tint(tint.or(look_tint).unwrap_or(ui::Tint::Aurora));
    // 0.4.9C: screenshots are allowed on a phone unless the owner switched
    // them off; a mark left by an earlier run does not decide it. The pages
    // of the password and of the words stay closed either way.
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
            list[from] = -list[from];
        } else {
            let Some(to) = index.checked_add(delta).and_then(|x| usize::try_from(x).ok()) else { return };
            if to >= list.len() { return; }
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
    // 0.5.3B: a contact card is never nameless: «#0000123» until the owner
    // names it (on the first-start window or on the card); kept with the
    // next save of the settings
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
pub const APP_VERSION: &str = "0.5.6";

/// 0.5.3: a number like "4 143 734" is not broken at the end of a line:
/// the spaces between its groups of digits do not break.
pub(crate) fn whole_numbers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().map(|(i, &c)| {
        let between_digits = c == ' ' && i > 0 && chars[i - 1].is_ascii_digit()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if between_digits { '\u{a0}' } else { c }
    }).collect()
}

#[cfg(test)]
#[test]
fn numbers_stay_whole_and_words_still_break() {
    assert_eq!(whole_numbers("до 4 143 734 · 2 пира"), "до 4\u{a0}143\u{a0}734 · 2 пира");
}

/// Shows the synchronisation block and the troubles of this session.
pub(crate) fn show_sync(app: &App, facts: &sync::Facts, journal: &sync::Journal) {
    let rows: Vec<SyncRow> = sync::rows(facts).into_iter().map(|r| SyncRow { label: r.label.into(), value: whole_numbers(&r.value).into(), tone: r.tone }).collect();
    use slint::Model;
    let previous = app.get_sync_rows();
    if previous.row_count() != rows.len() {
        app.set_sync_rows(model(rows));
    } else {
        for (i, row) in rows.into_iter().enumerate() {
            if previous.row_data(i).as_ref() != Some(&row) {
                previous.set_row_data(i, row);
            }
        }
    }
    app.set_search_active(facts.search.as_ref().is_some_and(|s| s.state == "reading"));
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
    app.set_tx_line(transactions.0.into());
    app.set_tx_good(transactions.1);
    // 0.4.9A: the two lamps of the main screen
    let lamps = app.global::<ui::Lamps>();
    let (tone, words, hint) = sync::tor_lamp(facts);
    // 0.5.3: while Tor is still coming up, the board says it waits for Tor
    // rather than that no relay answered
    app.global::<ui::Marketplace>().set_tor_waiting(tone == 3);
    lamps.set_tor_tone(tone);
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
    lamps.set_chain_verified(facts.verified_sync());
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
#[cfg(any(test, feature = "qa-tools"))]
fn sample_facts() -> sync::Facts {
    let part = |phase: &str| sync::Part { configured: true, phase: phase.into(), starts: 1, ..sync::Part::default() };
    sync::Facts {
        peer_discovery: None,
        sync_phases: None,
        sync_steps: None,
        genesis: Default::default(),
        maturity: Default::default(),
        answered: true,
        history_read: Some(true),
        contacts_read: Some(true),
        wallet_info_answered: true,
        branch_budget_exceeded: false,
        keys_used_elsewhere: false,
        chain: sync::Part { problem: "headers verified to 4118626 from a release starting point: public nodes of two operators named it when it was made (4115520); blocks applied to the tip, 4118626; the tip is confirmed by public nodes".into(), ..part("ready") },
        checkpoint: Default::default(),
        transport: part("ready"),
        problem_channel: String::new(),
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

#[cfg(any(test, feature = "qa-tools"))]
fn sample_journal() -> sync::Journal {
    let mut journal = sync::Journal::default();
    let trouble = sync::Trouble { kind: sync::Kind::DeliveryProblem, detail: "relay wss://relay.floonet.dev: no answer".into() };
    let now = live::unix_now();
    journal.note(now.saturating_sub(1500), std::slice::from_ref(&trouble));
    journal.note(now.saturating_sub(900), &[]);
    journal
}

/// A made-up address of the right form, for the sample screens only.
#[cfg(any(test, feature = "qa-tools"))]
pub(crate) const SAMPLE_ADDRESS: &str = "grin16ftxnj66xzq76xgk2958h5jy0qjgmwafcchw2ujts6thug24msxj6pathw";

/// 0.5.3 (D1): a name for the contact card as it may be kept in the
/// settings file: 1 to 40 characters, no line breaks or other control
/// characters, nothing around it; anything else is not kept.
fn card_name_kept(name: &str) -> Option<&str> {
    let name = name.trim();
    let count = name.chars().count();
    ((1..=40).contains(&count) && !name.chars().any(char::is_control)).then_some(name)
}

/// 0.5.3B: a name for a contact card nobody named yet: `#` and seven
/// digits, from the process's own random hash keys.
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

pub(crate) fn fill_common(app: &App) {
    let xt = cfg!(target_os = "android") && option_env!("GRINSIGHT_XT_SOCKET").is_some();
    let display_version = if xt { "XT" } else { APP_VERSION };
    app.set_app_version(if xt { "XT".into() } else { format!("v{APP_VERSION}").into() });
    // a QR code is drawn the same way on every screen, the sample ones too
    live::wire_qr(app);
    app.set_version(fill(tr("GrinSight {} · a wallet for people", "GrinSight {} · кошелёк для людей"), &[display_version]).into());
    app.set_start_point(tr("Default: the release starting point. Choose verification from the first block in Details after unlocking.", "По умолчанию используется точка из выпуска. После входа в разделе «Подробнее» можно выбрать проверку от первого блока.").into());
    app.set_own_nodes(tr("None · up to 4, they get transactions first", "Не заданы · до 4, получат транзакции первыми").into());
}

#[cfg(any(test, feature = "qa-tools"))]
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
    #[cfg(any(test, feature = "qa-tools"))]
    snapshot: Option<PathBuf>,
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
                args.host_args.drain(at..at + 2);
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
    let Ok(app) = App::new() else {
        run.failed();
        eprintln!("GrinSight: the window cannot be made");
        std::process::exit(1);
    };
    app.global::<Device>().set_phone(cfg!(target_os = "android"));
    // 0.5.2A: on the desktop too, so the keys of the line always reach it
    let _back_focus = Some(keep_back_focus(&app));
    #[cfg(not(target_os = "android"))]
    crate::sync::set_layout_notice(args.layout_notice);
    let network_settings = wire_settings(&app, settings_path(args));
    // 0.5.2B-ref: the first window is armed by the creation or the restoring of
    // a wallet (live.rs), not by the start of the program
    let _release_watch = release_news::install(&app, args);
    updates::clean_legacy(args);
    if args.update_failed {
        let news = app.global::<crate::ui::ReleaseNews>();
        news.set_previous_install_failed(true);
        news.set_menu_open(true);
    }
    app.set_direct_post(direct());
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
    // O56: a closed window means an ended program. Whatever is still at
    // work then - a thread, a child that will not go - gets a few seconds,
    // and the process ends all the same: a program left behind unseen
    // would keep the wallet's files to itself. Ending like this is, for
    // the wallet's file, a power cut, which its journal is made to survive.
    let weak = app.as_weak();
    app.window().on_close_requested(move || {
        if let Some(app) = weak.upgrade() {
            main_window_closing(&app);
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
        // 0.5.3 (D7): signs typed with Alt and the number pad
        #[cfg(windows)]
        alt_codes::start();
        let result = slint::run_event_loop();
        // O74: however the program ends, what it copied does not stay behind
        app.invoke_clear_copied_words();
        app.hide()?;
        result
    });
    end_within(CLOSE_GRACE);
    if ran.is_err() {
        run.failed();
        std::process::exit(1);
    }
}

/// What the main window lets go of when it is closed.
pub(crate) fn main_window_closing(app: &ui::App) {
    // O74: words or a message key copied and still on the clipboard do not outlive the window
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
