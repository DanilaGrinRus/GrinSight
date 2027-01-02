//! Per-wallet display settings. Never use a slot number or a locked profile as an identity.
use super::*;
use std::cell::RefCell;
use std::io::{self, ErrorKind};

const PERSONAL: &[&str] = &["card-name", "card-name-ask", "history-hidden", "ip-notice", "copy-checked", "copy-remind", "tor-looking"];
struct Active {
    path: PathBuf,
    previous: UiPreferences,
}

thread_local! {
    // One live wallet per UI event loop. Detached windows never own this state.
    static UNAVAILABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
    // Settings from a transfer file, for the wallet restored with it
    static WAITING: RefCell<Option<(PathBuf, Vec<String>)>> = const { RefCell::new(None) };
}

pub(super) fn keep_for(profile: PathBuf, lines: Vec<String>) {
    WAITING.with_borrow_mut(|waiting| *waiting = Some((profile, lines)));
}

fn take_waiting(app: &App, profile: Option<&Path>) {
    let lines = WAITING.with_borrow_mut(|waiting| waiting
        .take_if(|(whose, _)| Some(whose.as_path()) == profile).map(|(_, lines)| lines));
    if let Some(lines) = lines {
        // a failed save is told by the settings themselves
        restore_settings(app, &lines);
    }
}

pub(super) fn shared(mut values: UiPreferences) -> UiPreferences {
    values.retain(|key, _| !PERSONAL.contains(key));
    values
}

pub(super) fn clear(app: Option<&App>) {
    ACTIVE.with_borrow_mut(|active| *active = None);
    UNAVAILABLE.set(false);
    crate::COPY_REMINDED.store(false, std::sync::atomic::Ordering::Relaxed);
    crate::TOR_LOOKING.store(false, std::sync::atomic::Ordering::Relaxed);
    set_history_hidden(0);
    set_copy_checked(0);
    if let Some(app) = app {
        app.set_transfer_last(SharedString::new());
        app.global::<ui::ConnectionCheck>().set_ip_acknowledged(false);
        let settings = app.global::<Settings>();
        settings.set_card_name(SharedString::new());
        settings.set_card_name_no_ask(false);
        settings.set_previous_card_name(SharedString::new());
    }
}

fn path(profile: &Path, receipt: &serde_json::Value) -> Option<PathBuf> {
    if receipt["profile"] != "unlocked" || !std::fs::symlink_metadata(profile).ok()?.is_dir() {
        return None;
    }
    let scope = receipt["ui_scope"].as_str()?;
    let id = scope.strip_prefix("ui-")?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let file = match receipt["network"].as_str()? {
        "main" => "main.txt",
        "test" => "test.txt",
        _ => return None,
    };
    Some(profile.join(scope).join(file))
}

fn regular_or_absent(path: &Path, directory: bool) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if (directory && m.is_dir()) || (!directory && m.is_file()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        _ => Err(io::Error::from(ErrorKind::InvalidData)),
    }
}

fn check(path: &Path) -> io::Result<()> {
    let dir = settings_directory(path);
    regular_or_absent(dir, true)?;
    regular_or_absent(&dir.join("ui.lock"), false)?;
    regular_or_absent(path, false)
}

pub(super) fn open(app: &App, profile: Option<&Path>, receipt: &serde_json::Value) {
    clear(Some(app));
    UNAVAILABLE.set(true);
    let settings = app.global::<Settings>();
    settings.set_card_name(random_card_name().into());
    let Some(file) = profile.and_then(|p| path(p, receipt)) else {
        settings.set_save_failed(true);
        return;
    };
    let Ok(previous) = check(&file).and_then(|_| read_ui_preferences(&file)) else {
        settings.set_save_failed(true);
        return;
    };
    if let Some(name) = previous.get("card-name").and_then(|v| card_name_kept(v)) {
        settings.set_card_name(name.into());
    }
    settings.set_card_name_no_ask(previous.get("card-name-ask").is_some_and(|v| v == "off"));
    app.global::<ui::ConnectionCheck>().set_ip_acknowledged(
        previous.get("ip-notice").is_some_and(|v| v == "accepted-v1"));
    set_history_hidden(previous.get("history-hidden").and_then(|v| v.parse().ok()).unwrap_or(0));
    set_copy_checked(previous.get("copy-checked").and_then(|v| v.parse().ok()).unwrap_or(0));
    crate::COPY_REMINDED.store(previous.get("copy-remind").is_some_and(|v| v == "off"), std::sync::atomic::Ordering::Relaxed);
    crate::TOR_LOOKING.store(previous.get("tor-looking").is_some_and(|v| v == "on"), std::sync::atomic::Ordering::Relaxed);
    app.set_transfer_last(copy_note(copy_checked(), live::unix_now()).into());
    UNAVAILABLE.set(false);
    ACTIVE.with_borrow_mut(|active| *active = Some(Active { path: file, previous }));
    if let Some(shared) = profile.and_then(Path::parent).map(|p| p.join("ui.txt")) {
        if let Ok(old) = read_ui_preferences(&shared) {
            if let Some(name) = old.get("card-name").and_then(|v| card_name_kept(v)) {
                settings.set_previous_card_name(name.into());
            }
        }
    }
    // Persist the generated alias before the first card can be sent.
    if save(&ui_preferences(app)).is_err() {
        settings.set_save_failed(true);
        return;
    }
    take_waiting(app, profile);
}

pub(super) fn save(values: &UiPreferences) -> io::Result<()> {
    ACTIVE.with_borrow_mut(|active| {
        let Some(active) = active else {
            return if UNAVAILABLE.get() || importing_personal() {
                Err(io::Error::from(ErrorKind::NotConnected))
            } else { Ok(()) };
        };
        let mut desired = values.clone();
        desired.retain(|key, _| PERSONAL.contains(key));
        if active.previous != desired || importing_personal() {
            check(&active.path)?;
            merge_ui_preferences(&active.path, &active.previous, &desired)?;
            active.previous = desired;
        }
        Ok(())
    })
}

/// The first search for Tor has not ended: it goes on after a restart.
pub(super) fn tor_looking() -> bool { crate::TOR_LOOKING.load(std::sync::atomic::Ordering::Relaxed) }

pub(super) fn set_tor_looking(app: &App, on: bool) {
    if crate::TOR_LOOKING.swap(on, std::sync::atomic::Ordering::Relaxed) == on { return; }
    if bound() && save(&ui_preferences(app)).is_err() { app.global::<Settings>().set_save_failed(true); }
}

/// The question about a copy that renews itself was answered: once is enough.
pub(super) fn copy_reminded(app: &App) {
    crate::COPY_REMINDED.store(true, std::sync::atomic::Ordering::Relaxed);
    if bound() && save(&ui_preferences(app)).is_err() { app.global::<Settings>().set_save_failed(true); }
}

/// A copy of this wallet was checked: remember when it was made. An
/// older copy checked later does not move the date back.
pub(super) fn copy_checked_now(app: &App, made: u64) {
    if !bound() || made <= copy_checked() { return; }
    let before = copy_checked();
    set_copy_checked(made);
    if save(&ui_preferences(app)).is_err() {
        set_copy_checked(before);
        app.global::<Settings>().set_save_failed(true);
    }
    app.set_transfer_last(copy_note(copy_checked(), live::unix_now()).into());
}

pub(super) fn bound() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

// This acknowledges the IP disclosure only. No network settings are changed.
// Never save to the shared file, or include this in a portable settings backup.
pub(super) fn remember_ip(app: &App, remember: bool) {
    if !bound() { return; }
    let check = app.global::<ui::ConnectionCheck>();
    if check.get_ip_acknowledged() == remember { return; }
    check.set_ip_acknowledged(remember);
    if save(&ui_preferences(app)).is_err() {
        check.set_ip_acknowledged(false);
        app.global::<Settings>().set_save_failed(true);
    }
}

pub(super) fn adopt(app: &App, shared_path: &Path) -> io::Result<()> {
    let settings = app.global::<Settings>();
    let name = settings.get_previous_card_name();
    if !bound() || card_name_kept(&name).is_none() { return Err(io::Error::from(ErrorKind::InvalidInput)); }
    let _lock = lock_ui_preferences(shared_path)?;
    let mut old = read_ui_preferences(shared_path)?;
    if old.get("card-name").and_then(|v| card_name_kept(v)) != Some(name.as_str()) {
        return Err(io::Error::from(ErrorKind::InvalidData));
    }
    let mut desired = ui_preferences(app);
    desired.insert("card-name", name.to_string());
    // The old opt-out belongs to the wallet explicitly adopting this alias.
    // Keep a local opt-out even if the shared file had no such preference.
    let no_ask = settings.get_card_name_no_ask()
        || old.get("card-name-ask").is_some_and(|word| word == "off");
    if no_ask {
        desired.insert("card-name-ask", "off".into());
    }
    save(&desired)?;
    settings.set_card_name(name);
    settings.set_card_name_no_ask(no_ask);
    old.remove("card-name");
    old.remove("card-name-ask");
    sync_settings_directory(&replace_ui_preferences(shared_path, old)?)?;
    settings.set_previous_card_name(SharedString::new());
    Ok(())
}

#[test]
fn alias_history_and_backup_are_bound_to_the_open_wallet() -> Result<(), Box<dyn std::error::Error>> {
    const CHILD: &str = "GRINSIGHT_UI_PROFILE_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        let run = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "profile_settings::alias_history_and_backup_are_bound_to_the_open_wallet", "--nocapture"])
            .env(CHILD, "1").output()?;
        assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{}", String::from_utf8_lossy(&run.stderr));
        return Ok(());
    }
    let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
        slint::platform::software_renderer::RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let dir = tempfile::tempdir()?;
    let ui = dir.path().join("ui.txt");
    let first = dir.path().join("profile");
    let second = dir.path().join("profile-2");
    std::fs::create_dir(&first)?;
    std::fs::create_dir(&second)?;
    std::fs::write(&ui, "card-name=Earlier\ncard-name-ask=off\nhistory-hidden=550\nip-notice=accepted-v1\n")?;
    let app = App::new()?;
    wire_settings(&app, Some(ui.clone()));
    let settings = app.global::<Settings>();
    let receipt = |network: &str, byte: &str| serde_json::json!({
        "profile":"unlocked", "network":network, "ui_scope":format!("ui-{}",byte.repeat(32))
    });
    let a = receipt("test", "a");
    let b = receipt("test", "b");
    assert!(path(&first, &receipt("test", "/")).is_none());
    assert!(path(&second, &receipt("unknown", "b")).is_none());
    open(&app, Some(&first), &a);
    let check = app.global::<ui::ConnectionCheck>();
    assert!(!check.get_ip_acknowledged(), "a shared setting must not grant consent");
    check.invoke_remember_ip(true);
    assert!(check.get_ip_acknowledged());
    assert!(!shared(ui_preferences(&app)).contains_key("ip-notice"));
    assert!(!BACKUP_SETTINGS.contains(&"ip-notice"));
    clear(Some(&app));
    assert!(!check.get_ip_acknowledged());
    open(&app, Some(&second), &b);
    assert!(!check.get_ip_acknowledged());
    open(&app, Some(&first), &receipt("main", "a"));
    assert!(!check.get_ip_acknowledged());
    open(&app, Some(&first), &a);
    assert!(check.get_ip_acknowledged());
    check.invoke_remember_ip(false);
    open(&app, Some(&first), &a);
    assert!(!check.get_ip_acknowledged());
    assert_eq!(history_hidden(), 0);
    assert_ne!(settings.get_card_name(), "Earlier");
    assert!(!settings.get_card_name_no_ask());
    assert_eq!(settings.get_previous_card_name(), "Earlier");
    settings.invoke_adopt_previous_name();
    assert_eq!(settings.get_card_name(), "Earlier");
    assert!(!std::fs::read_to_string(&ui)?.contains("Earlier"));
    assert!(settings.get_card_name_no_ask());
    clear(Some(&app));
    open(&app, Some(&first), &a);
    assert_eq!(settings.get_card_name(), "Earlier");
    assert!(settings.get_card_name_no_ask());
    set_history_hidden(500);
    assert!(settings.invoke_save());
    let personal = path(&first, &a).ok_or("missing wallet settings path")?;
    assert_eq!(read_ui_preferences(&personal)?.get("card-name-ask").map(String::as_str), Some("off"));
    assert!(!read_ui_preferences(&ui)?.contains_key("card-name-ask"));
    clear(Some(&app));
    assert_eq!(history_hidden(), 0);
    assert!(!settings.get_card_name_no_ask());
    assert!(settings.get_card_name().is_empty());
    open(&app, Some(&second), &b);
    assert_eq!(history_hidden(), 0);
    assert!(!settings.get_card_name_no_ask());
    assert!(settings.get_previous_card_name().is_empty());
    let second_name = settings.get_card_name();
    assert_ne!(second_name, "Earlier");
    // What a transfer file brought waits for its own wallet, once
    keep_for(first.clone(), vec!["card-name=Moved".into(), "problems=collapsed".into(), "tor=off".into()]);
    settings.set_problems_collapsed(false);
    open(&app, Some(&second), &b);
    assert_eq!(settings.get_card_name(), second_name);
    assert!(!settings.get_problems_collapsed());
    open(&app, Some(&first), &receipt("test", "d"));
    assert_eq!(settings.get_card_name(), "Moved");
    assert!(settings.get_problems_collapsed());
    let kept = path(&first, &receipt("test", "d")).ok_or("restored settings path")?;
    assert_eq!(read_ui_preferences(&kept)?.get("card-name").map(String::as_str), Some("Moved"));
    settings.set_card_name("Changed".into());
    assert!(settings.invoke_save());
    open(&app, Some(&first), &receipt("test", "d"));
    assert_eq!(settings.get_card_name(), "Changed", "taken once");
    open(&app, Some(&second), &b);
    let toggles = |on: bool| {
        set_gather(on);
        settings.set_other_coins_enabled(on);
        settings.set_problems_collapsed(on);
        settings.set_card_name_no_ask(on);
    };
    for on in [false, true] {
        toggles(on);
        let backup = backup_settings(&app);
        assert!(backup.iter().all(|line| !line.starts_with("history-hidden=")));
        toggles(!on);
        assert!(settings.invoke_save());
        assert_eq!(restore_settings(&app, &backup), backup.len());
        assert_eq!(gather(), on);
        assert_eq!(settings.get_other_coins_enabled(), on);
        assert_eq!(settings.get_problems_collapsed(), on);
        assert_eq!(settings.get_card_name_no_ask(), on);
    }
    assert_eq!(restore_settings(&app, &["lang=ru".into()]), 1);
    assert!(gather() && settings.get_other_coins_enabled() && settings.get_card_name_no_ask());
    assert!(!std::fs::read_to_string(&ui)?.contains("card-name"));
    // what goes through GlauxMail is kept for the next start
    for (payments, messages) in [(false, true), (true, false), (true, true)] {
        settings.set_mail_payments(payments);
        settings.set_mail_messages(messages);
        assert!(settings.invoke_save());
        let kept = read_ui_preferences(&ui)?;
        let is = |name: &str| kept.get(name).is_none_or(|word| word == "on");
        assert_eq!((is("mail-payments"), is("mail-messages")), (payments, messages));
    }
    open(&app, Some(&first), &receipt("main","a"));
    assert!(!settings.get_card_name_no_ask());
    assert_eq!(history_hidden(), 0);
    assert_ne!(settings.get_card_name(), "Earlier");
    open(&app, Some(&first), &a);
    assert_eq!(history_hidden(), 500);
    assert_eq!(settings.get_card_name(), "Earlier");
    assert!(settings.get_card_name_no_ask());
    open(&app, Some(&first), &receipt("test","c"));
    assert_eq!(history_hidden(), 0);
    assert_ne!(settings.get_card_name(), "Earlier");
    clear(Some(&app));
    let reopened = App::new()?;
    wire_settings(&reopened, Some(ui.clone()));
    open(&reopened, Some(&second), &b);
    assert_eq!(reopened.global::<Settings>().get_card_name(), second_name);
    assert!(reopened.global::<Settings>().get_card_name_no_ask());
    assert_eq!(history_hidden(), 0);
    std::fs::remove_file(&ui)?;
    std::fs::create_dir(&ui)?;
    assert_eq!(restore_settings(&reopened, &["gather=off".into()]), 0);
    assert!(reopened.global::<Settings>().get_save_failed());
    assert!(!gather());
    Ok(())
}
