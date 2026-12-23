//! Several wallets, opening one, the options window, passwords, words and creating a wallet.

use super::*;

/// 0.4.9C: the wallets on this device, for the list at the page of the password.
pub(super) fn show_wallets(app: &App) {
    let Some(first) = crate::wallets::first() else { return };
    let current = with(|f| f.profile.clone());
    let here = |number: u32| crate::wallets::folder(&first, number) == current;
    let (rows, unavailable): (Vec<_>, Vec<_>) = crate::wallets::list(&first).iter().map(|slot| crate::ui::WalletSlot {
        number: i32::try_from(slot.number).unwrap_or(0),
        testnet: slot.network.as_deref() == Some("test"),
        unavailable: slot.network.is_none(),
        current: here(slot.number),
    }).partition(|slot| !slot.unavailable);
    let wallets = app.global::<crate::ui::Wallets>();
    let number = (1..=crate::wallets::MOST).find(|number| here(*number)).unwrap_or(1);
    wallets.set_current(i32::try_from(number).unwrap_or(1));
    discard_other_setup(app, wallets.get_current());
    // Never choose another wallet or free a slot just because its profile cannot be read.
    wallets.set_current_unavailable(unavailable.iter().any(|slot| slot.current));
    wallets.set_unavailable_others(model(unavailable.into_iter()
        .filter(|slot| !slot.current).map(|slot| slot.number).collect()));
    // the network of a wallet that exists was chosen when it was made
    if app.get_page() == 0 {
        if let Some(slot) = rows.iter().find(|slot| slot.current) {
            app.set_testnet(slot.testnet);
        }
    }
    if app.get_page() == 0 && number == 1 && rows.len() > 1 && app.get_login_note().is_empty()
        && crate::wallets::saved_choice(&first).is_none() {
        app.set_login_note(tr("The last wallet selection is unavailable. Check which wallet is selected before entering your password.", "Не удалось определить последний кошелёк. Перед вводом пароля проверьте, какой кошелёк выбран.").into());
    }
    wallets.set_list(model(rows));
    // 0.5.3: the names by number, for Wallets.title
    let names = crate::wallets::names(&first);
    wallets.set_names(model((0..=crate::wallets::MOST).map(|number| SharedString::from(names.get(&number).map_or("", String::as_str))).collect()));
    wallets.set_can_add(crate::wallets::free(&first).is_some_and(|free| !here(free)));
    show_archived(app, &first);
    wallets.set_available(true);
}

thread_local! {
    /// 0.5.3: the wallets found in archives, and whether each is ticked.
    static ARCHIVED: RefCell<Vec<(crate::wallets::Archived, bool)>> = const { RefCell::new(Vec::new()) };
}

fn show_archived(app: &App, first: &std::path::Path) {
    let found = crate::wallets::archived(first);
    let rows = ARCHIVED.with(|list| {
        let mut list = list.borrow_mut();
        let before = std::mem::take(&mut *list);
        // a tick the owner took away stays away while the list is read again
        *list = found.into_iter().map(|wallet| {
            let chosen = before.iter().find(|(old, _)| old.path == wallet.path).is_none_or(|(_, chosen)| *chosen);
            (wallet, chosen)
        }).collect();
        list.iter().map(|(wallet, chosen)| crate::ui::ArchivedWallet {
            date: if wallet.changed > 0 { super::chat::civil_date(wallet.changed).into() } else { SharedString::new() },
            detail: format!("{} · {}", if wallet.network == "test" { "Testnet" } else { "Mainnet" }, wallet.archive).into(),
            chosen: *chosen,
        }).collect::<Vec<_>>()
    });
    app.global::<crate::ui::Wallets>().set_archived(model(rows));
}

/// Open another wallet: the wallet process is started again on its folder,
/// as it is for another network choice. Only from the page of the password,
/// where no wallet is open. If the other cannot be started, the choice goes
/// back to the wallet that was there.
pub(super) fn open_wallet(app: &App, number: u32, notes: &Notes) {
    open_wallet_with(app, number, notes, OpenMode::Login);
}

/// One intent travels with one lock request, even if locking or host startup fails.
pub(super) enum OpenMode {
    Login,
    Restore,
    Unlock(Zeroizing<String>),
}

/// What the wallet that was open before left in the queue names its payments
/// and contacts: the next wallet must not show them as its own.
pub(super) fn forget_notes(notes: &Notes) {
    if let Ok(mut queued) = notes.lock() { queued.clear(); }
}

/// The same for a wallet deleted, made or restored in the process that runs:
/// its queue goes on, and the next wallet of this folder reads it.
pub(super) fn forget_queued() {
    if let Some(notes) = with(|f| f.notes.clone()) { forget_notes(&notes); }
}

pub(super) fn open_wallet_with(app: &App, number: u32, notes: &Notes, mode: OpenMode) {
    if app.get_page() != 0 || app.get_busy() {
        return;
    }
    let Some(first) = crate::wallets::first() else { return };
    let Some(profile) = crate::wallets::folder(&first, number) else { return };
    if with(|f| f.profile.as_deref() == Some(profile.as_path())) {
        return;
    }
    let wallets = app.global::<crate::ui::Wallets>();
    let before = u32::try_from(wallets.get_current()).unwrap_or(1);
    let settings = with(|f| f.network_settings.clone());
    let Ok(latest) = settings.read() else { return wallets.set_failed(true) };
    if crate::wallets::choose(&first, number).is_err() {
        return wallets.set_failed(true);
    }
    wallets.set_failed(false);
    let previous = with(|f| {
        let previous = (f.base_args.clone(), f.profile.clone());
        crate::wallets::point(&mut f.base_args, &profile);
        f.profile = Some(profile.clone());
        previous
    });
    let launch = HostLaunch::prepare(app, latest.configuration.policy, notes.clone());
    let queued = notes.clone();
    app.set_busy(true);
    spawn(app, move || {
        let (host, connection) = launch.start(&latest.configuration)?;
        let status = host.client().call("host.status", json!({}), QUICK).map_err(|e| e.to_string())?;
        Ok::<_, String>((host, connection, status, latest.configuration))
    }, move |app, restarted| {
        app.set_busy(false);
        let wallets = app.global::<crate::ui::Wallets>();
        match restarted {
            Ok((host, connection, status, configuration)) => {
                install_host(host);
                // the old wallet's process is gone and this one is still locked
                forget_notes(&queued);
                if let Some(connection) = connection { connection::update(app, connection); }
                publish_network(app, configuration);
                let none = status.get("profile").and_then(Value::as_str) == Some("none");
                app.set_has_profile(!none);
                app.set_storage_shared(status.get("profile_storage_shared").and_then(Value::as_bool).unwrap_or(false));
                app.set_short_password(status.get("short_password").and_then(Value::as_bool).unwrap_or(false));
                app.set_login_error(SharedString::new());
                if !none {
                    app.set_login_note(SharedString::new());
                    password_change::remind(app);
                } else if cfg!(target_os = "android") {
                    note(app, "There is no wallet on this phone yet.", "На этом телефоне кошелька ещё нет.");
                } else {
                    note(app, "There is no wallet on this computer yet.", "На этом компьютере кошелька ещё нет.");
                }
                wallets.set_open(false);
                show_wallets(app);
                match mode {
                    OpenMode::Restore if none => {
                        app.set_switching(SharedString::new());
                        app.invoke_go_restore();
                    }
                    OpenMode::Unlock(password) if !none => app.invoke_enter(password.as_str().into()),
                    _ => app.set_switching(SharedString::new()),
                }
            }
            Err(_) => {
                with(|f| {
                    f.base_args = previous.0;
                    f.profile = previous.1;
                });
                let _ = crate::wallets::choose(&first, before);
                wallets.set_failed(true);
                app.set_switching(SharedString::new());
                show_wallets(app);
            }
        }
    });
}

// A shared UI preferences file must never apply one wallet's pending
// route or publishing prompt to another wallet.
fn discard_other_setup(app: &App, number: i32) {
    let wizard = app.global::<crate::ui::Onboarding>();
    if wizard.get_for_wallet() == number || !(wizard.get_pending() || wizard.get_interface_due() || wizard.get_key_due() || wizard.get_ways_due()) {
        return;
    }
    wizard.set_pending(false);
    wizard.set_redo(false);
    wizard.set_key_due(false);
    wizard.set_ways_due(false);
    wizard.set_interface_due(false);
    wizard.set_publish(false);
    wizard.set_mode(wizard.get_default_mode());
    wizard.set_chain_tor(false);
    wizard.set_nostr_tor(true);
    wizard.set_sync_now(!wizard.get_chain() && !wizard.get_direct());
    wizard.set_answered(false);
    app.global::<crate::ui::ConnectionCheck>().set_allow_bridge_download(false);
}

pub(super) fn wire_wallets(app: &App, notes: Notes) {
    wire_guard(app, notes.clone());
    let wallets = app.global::<crate::ui::Wallets>();
    let weak = app.as_weak();
    wallets.on_refresh(move || { if let Some(app) = weak.upgrade() { show_wallets(&app); } });
    let weak = app.as_weak();
    let pick_notes = notes.clone();
    wallets.on_pick(move |number| {
        let (Some(app), Ok(number)) = (weak.upgrade(), u32::try_from(number)) else { return };
        if !crate::wallets::can_open(number) { return show_wallets(&app); }
        open_wallet(&app, number, &pick_notes);
    });
    let weak = app.as_weak();
    wallets.on_add(move || {
        let Some(app) = weak.upgrade() else { return };
        if let Some(free) = crate::wallets::first().and_then(|first| crate::wallets::free(&first)) { open_wallet(&app, free, &notes); }
    });
    // 0.5.3: wallets from the archive of a clean installation
    let weak = app.as_weak();
    wallets.on_toggle_archived(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        ARCHIVED.with(|list| {
            if let Some((_, chosen)) = list.borrow_mut().get_mut(index) { *chosen = !*chosen; }
        });
        if let Some(first) = crate::wallets::first() { show_archived(&app, &first); }
    });
    let weak = app.as_weak();
    wallets.on_bring_back(move |all| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 0 || app.get_busy() { return; }
        let Some(first) = crate::wallets::first() else { return };
        let chosen: Vec<std::path::PathBuf> = ARCHIVED.with(|list| list.borrow().iter()
            .filter(|(_, chosen)| all || *chosen).map(|(wallet, _)| wallet.path.clone()).collect());
        let (mut brought, mut failed) = (0usize, 0usize);
        for path in &chosen {
            match crate::wallets::bring_back(&first, path) {
                Ok(_) => brought = brought.saturating_add(1),
                Err(_) => failed = failed.saturating_add(1),
            }
        }
        let note = if failed == 0 {
            fill(tr("Wallets brought back: {}.", "Возвращено кошельков: {}."), &[&brought.to_string()])
        } else {
            fill(tr("Wallets brought back: {}. Not brought back: {} (no free place, or the folder is in use).", "Возвращено кошельков: {}. Не удалось вернуть: {} (нет свободного места или папка занята)."), &[&brought.to_string(), &failed.to_string()])
        };
        app.global::<crate::ui::Wallets>().set_archive_note(note.into());
        show_wallets(&app);
    });
    // 0.5.3: the open wallet is given a name, or loses it; only the window keeps it
    let weak = app.as_weak();
    app.on_rename_wallet(move |name| {
        let Some(app) = weak.upgrade() else { return };
        let Some(first) = crate::wallets::first() else { return };
        let number = u32::try_from(app.global::<crate::ui::Wallets>().get_current()).unwrap_or(1);
        match crate::wallets::rename(&first, number, &name) {
            Ok(()) => {
                app.set_sheet_error(SharedString::new());
                app.set_security_note(tr("The name is saved.", "Имя сохранено.").into());
            }
            Err(_) => app.set_sheet_error(tr("The name could not be saved.", "Имя не удалось сохранить.").into()),
        }
        show_wallets(&app);
    });
    show_wallets(app);
}

pub(super) fn wire_options(app: &App, notes: Notes) {
    checkpoint::wire(app);
    super::peers::wire(app);
    super::tx_observation::wire(app);
    super::gszkr::wire(app);
    previous_chain::wire(app);
    wire_relay_route(app);
    let weak = app.as_weak();
    let retry_notes = notes.clone();
    app.global::<crate::ui::Settings>().on_retry_save(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() || app.get_sheet_busy() { return; }
        match with(|f| f.network_retry) {
            Some(NetworkRetry::Save(change)) => change_network(&app, &retry_notes, change),
            Some(NetworkRetry::Apply) => switch_part(&app, &retry_notes),
            Some(NetworkRetry::Nostr) => retry_nostr(&app),
            None => { app.global::<crate::ui::Settings>().invoke_save(); }
        }
    });
    let weak = app.as_weak();
    app.on_rescan_outputs(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 1 || app.get_busy() || app.get_search_active() ||
            app.get_search_submitting() || app.get_bootstrap_submitting() || app.get_checkpoint_file_action() != 0 { return; }
        let Some(client) = client() else {
            finish_output_rescan(&app, None);
            return;
        };
        app.set_search_submitting(true);
        app.set_search_feedback(SharedString::new());
        spawn(&app, move || client.call("paycore.search.start", json!({}), QUICK), |app, out| {
            finish_output_rescan(app, out.ok().as_ref());
        });
    });
    // O66: the wallet's processes anew: the same road a switched part takes
    let weak = app.as_weak();
    app.on_restart_wallet(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() {
            return;
        }
        with(|f| f.restart_after_lock = true);
        app.invoke_leave();
    });
    let weak = app.as_weak();
    let for_tor = notes.clone();
    app.on_switch_tor(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if connection::managed() {
            if on { connection::back_to_tor(&app); } else { connection::request_direct(&app); }
        } else {
            change_network(&app, &for_tor, NetworkChange::Tor(on));
        }
    });
    let weak = app.as_weak();
    app.on_switch_nostr(move |on| {
        let Some(app) = weak.upgrade() else { return };
        change_network(&app, &notes, NetworkChange::Nostr(on));
    });
    let weak = app.as_weak();
    app.on_make_point(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_point_busy() || !app.get_own_point_source() {
            return;
        }
        let Some(client) = client() else { return };
        app.set_point_busy(true);
        spawn(&app, move || client.call("host.make_own_point", json!({}), QUICK), |app, out| {
            app.set_point_busy(false);
            if out.as_ref().ok().and_then(saved_point_height).is_some() {
                own_notes(app);
                with(|f| f.point_made = true);
                refresh(app);
            }
        });
    });
    let weak = app.as_weak();
    app.on_open_own(move || {
        let Some(app) = weak.upgrade() else { return };
        let dir = own_dir();
        let read = |name: &str| dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(name)).ok()).unwrap_or_default();
        app.set_own_nodes_text(read(OWN_NODES).into());
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        app.set_sheet(9);
    });
    let weak = app.as_weak();
    app.on_save_own(move |nodes| {
        let Some(app) = weak.upgrade() else { return };
        let Some(dir) = own_dir() else {
            return app.set_sheet_error(tr("No profile folder", "Нет папки профиля").into());
        };
        let nodes = match check_nodes(&nodes) {
            Ok(n) => n,
            Err(e) => return app.set_sheet_error(e.into()),
        };
        let _ = std::fs::create_dir_all(&dir);
        {
            let at = dir.join(OWN_NODES);
            let body = &nodes;
            let done = if body.is_empty() {
                if at.exists() { std::fs::remove_file(&at) } else { Ok(()) }
            } else {
                std::fs::write(&at, body)
            };
            if done.is_err() {
                return app.set_sheet_error(tr("The file could not be written", "Файл не записался").into());
            }
        }
        if sync_own_files().is_err() {
            return app.set_sheet_error(tr("Chain options could not be applied", "Не удалось применить настройки цепи").into());
        }
        crate::fill_common(&app);
        own_notes(&app);
        app.set_sheet_error(SharedString::new());
        app.set_security_note(tr("Saved. It takes effect at the next unlock.", "Сохранено. Начнёт действовать при следующем входе.").into());
    });
}

// ----- creating and restoring

/// Three different word numbers (1–24) to ask back. Not a secret: it only
/// makes the user look at the paper.
pub(super) fn three_of(count: usize) -> [usize; 3] {
    use std::hash::{BuildHasher, Hasher};
    let mut picked: Vec<usize> = Vec::with_capacity(3);
    let state = std::collections::hash_map::RandomState::new();
    let mut salt = 0u64;
    while picked.len() < 3 && count >= 3 {
        let mut h = state.build_hasher();
        h.write_u64(salt);
        salt = salt.wrapping_add(1);
        let n = usize::try_from(h.finish().checked_rem(u64::try_from(count).unwrap_or(24)).unwrap_or(0)).unwrap_or(0).saturating_add(1);
        if !picked.contains(&n) {
            picked.push(n);
        }
    }
    picked.sort_unstable();
    [picked.first().copied().unwrap_or(1), picked.get(1).copied().unwrap_or(2), picked.get(2).copied().unwrap_or(3)]
}

pub(super) fn password_problem(first: &str, second: &str, allow_short: bool) -> Option<&'static str> {
    if first != second {
        return Some(tr("The passwords differ", "Пароли не совпали"));
    }
    if first.is_empty() {
        return Some(tr("Enter a password", "Введите пароль"));
    }
    if first.len() > 1024 {
        return Some(tr("The password is too long", "Пароль слишком длинный"));
    }
    if !allow_short && first.chars().count() < 12 {
        return Some(new_password_minimum());
    }
    None
}

pub(super) fn new_password_minimum() -> &'static str {
    tr("Use at least twelve characters for the new password.", "Для нового пароля нужно не меньше двенадцати символов.")
}

pub(super) fn wipe_words(app: &App) {
    // O74: words copied from the page leave the clipboard with them
    app.invoke_clear_copied_words();
    app.set_words(model(Vec::new()));
    app.set_words_line(SharedString::new());
    with(|f| {
        f.phrase.zeroize();
        f.backup_password.zeroize();
        f.ask = [0; 3];
    });
}

pub(super) fn take_mnemonic(mut answer: Value) -> Zeroizing<String> {
    match answer.get_mut("mnemonic").map(Value::take) {
        Some(Value::String(words)) => Zeroizing::new(words),
        _ => Zeroizing::new(String::new()),
    }
}

pub(super) fn show_backup(app: &App, words: Zeroizing<String>, password: Zeroizing<String>) {
    let shown: Vec<SharedString> = words.split_whitespace().map(SharedString::from).collect();
    if !crate::words::whole(shown.len()) {
        let error = tr("The wallet sent no words", "Кошелёк не прислал слова").into();
        if app.get_page() == 0 {
            app.set_login_error(error);
        } else {
            app.set_flow_error(error);
        }
        return;
    }
    let ask = three_of(shown.len());
    // 0.5.2B-ref: "Copy the words" on the page of a new wallet too
    app.set_words_line(shown.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(" ").into());
    app.set_words(model(shown));
    app.set_ask(model(ask.iter().map(|n| i32::try_from(*n).unwrap_or(1)).collect()));
    with(|f| {
        f.phrase = words;
        f.backup_password = password;
        f.ask = ask;
    });
    app.set_flow_error(SharedString::new());
    app.set_has_profile(true);
    // 0.5.2: a wallet whose words were just shown opens with its first steps
    app.global::<crate::ui::Settings>().set_first_steps_due(true);
    app.set_create_step(1);
    app.set_page(2);
}

pub(super) enum LoginOutcome {
    Unlocked(Option<Value>),
    ChainOptionsBlocked,
    ShowBackup(Zeroizing<String>, Zeroizing<String>),
}

pub(super) fn login_on_client(client: &Client, retry_lock: bool, backup_only: bool, redo: bool, password: Zeroizing<String>, notes: &Notes) -> Result<LoginOutcome, CallError> {
    let resume = || client.call_secret("host.profile.resume_backup", json!({}), "password", &password, SLOW);
    if backup_only {
        let result = enter_after_lock(retry_lock,
            || client.call("host.lock", json!({}), SLOW).map(|_| ()), resume);
        return match result {
            Ok(answer) => Ok(LoginOutcome::ShowBackup(take_mnemonic(answer), password)),
            Err(CallError::Rpc { name, .. }) if name == "backup_not_pending" => Ok(LoginOutcome::ChainOptionsBlocked),
            Err(e) => Err(e),
        };
    }
    unlock_on_client(client, retry_lock, redo, false, password, notes)
}

/// `new_guard`: the owner confirmed on the page of the password that the
/// rollback guard is to be replaced. Nothing else may ask the host for it.
fn unlock_on_client(client: &Client, retry_lock: bool, redo: bool, new_guard: bool, password: Zeroizing<String>, notes: &Notes) -> Result<LoginOutcome, CallError> {
    let resume = || client.call_secret("host.profile.resume_backup", json!({}), "password", &password, SLOW);
    let params = if new_guard { json!({"setup_pending":redo, "reset_guard":true}) } else { json!({"setup_pending":redo}) };
    // A suspended host may still own the previous session. Redo cannot resume it.
    let opened = enter_after_lock(retry_lock || redo,
        || client.call("host.lock", json!({}), SLOW).map(|_| ()),
        || {
            // Notes left in the reader by the previous opening cannot start a new check.
            if let Ok(mut queued) = notes.lock() {
                for note in queued.iter_mut() {
                    note.in_opening = false;
                }
            }
            client.call_secret("host.unlock", params, "password", &password, SLOW)
        });
    match opened {
        Ok(_) => Ok(LoginOutcome::Unlocked(client.call("host.status", json!({}), QUICK).ok())),
        Err(CallError::Rpc { name, .. }) if name == "backup_pending" => resume()
            .map(|answer| LoginOutcome::ShowBackup(take_mnemonic(answer), password)),
        Err(e) => Err(e),
    }
}

fn wire_guard(app: &App, notes: Notes) {
    let wallets = app.global::<crate::ui::Wallets>();
    let weak = app.as_weak();
    wallets.on_guard_refused(move || weak.upgrade().is_some_and(|app| app.get_login_error() == guard_refused()));
    let weak = app.as_weak();
    wallets.on_reset_guard(move |password| {
        let Some(app) = weak.upgrade() else { return };
        let wallets = app.global::<crate::ui::Wallets>();
        // one confirmation serves one attempt, whatever comes of it
        let confirmed = wallets.get_guard_question() && wallets.get_guard_confirmed();
        wallets.set_guard_question(false);
        wallets.set_guard_confirmed(false);
        if !confirmed || app.get_page() != 0 || app.get_busy() || password.is_empty() { return; }
        // The refusal came from the wallet process that runs now. Options
        // changed since then need the ordinary way in, which applies them; it
        // never replaces the guard, so the question is put again.
        let (settings, retry, applied, retry_lock) = with(|f|
            (f.network_settings.clone(), f.network_retry, f.applied_network.clone(), f.lock_unconfirmed));
        let same = settings.read().is_ok_and(|latest| applied.as_ref() == Some(&latest.configuration))
            && !matches!(retry, Some(NetworkRetry::Save(_))) && sync_own_files().is_ok();
        let Some(client) = client().filter(|_| same) else { return app.invoke_enter(password) };
        app.set_busy(true);
        with(|f| f.opening_started = Some(Instant::now()));
        app.set_login_error(SharedString::new());
        show_opening_elapsed(&app);
        let password = Zeroizing::new(password.to_string());
        let notes = notes.clone();
        let wizard = app.global::<crate::ui::Onboarding>();
        let redo = wizard.get_pending() && wizard.get_redo();
        spawn(&app, move || unlock_on_client(&client, retry_lock, redo, true, password, &notes), |app, opened| {
            if with(|f| std::mem::take(&mut f.opening_cancelled)) {
                finish_opening(app);
                app.invoke_leave();
                return;
            }
            if !matches!(&opened, Ok(LoginOutcome::Unlocked(_))) {
                finish_opening(app);
                app.set_busy(false);
            }
            match opened {
                Ok(LoginOutcome::Unlocked(status)) => {
                    password_change::unlocked();
                    with(|f| f.lock_unconfirmed = false);
                    app.set_login_note(SharedString::new());
                    open_after_refresh(app, status);
                }
                Ok(LoginOutcome::ShowBackup(words, password)) => {
                    with(|f| f.lock_unconfirmed = false);
                    show_backup(app, words, password);
                }
                // only an unlock held back by unread options ends so, and this is not one
                Ok(LoginOutcome::ChainOptionsBlocked) => {}
                Err(err) => app.set_login_error(say(&err).into()),
            }
        });
    });
}

pub(super) fn wire_create(app: &App) {
    let weak = app.as_weak();
    app.on_go_create(move || {
        if let Some(app) = weak.upgrade() {
            app.set_flow_error(SharedString::new());
            app.set_create_step(0);
            app.set_page(2);
        }
    });
    let weak = app.as_weak();
    app.on_go_restore(move || {
        if let Some(app) = weak.upgrade() {
            app.set_flow_error(SharedString::new());
            transfer_file::forget_copy(&app);
            app.set_page(3);
        }
    });
    let weak = app.as_weak();
    app.on_back_to_login(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() { return; }
        if app.get_page() == 2 && app.get_create_step() == 2 {
            // «Показать слова ещё раз»
            app.set_create_step(1);
            return;
        }
        wipe_words(&app);
        transfer_file::forget_copy(&app);
        app.set_page(0);
    });

    let weak = app.as_weak();
    app.on_make(move |first, second, allow_short| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 2 || app.get_create_step() != 0 || app.get_busy() {
            return;
        }
        let first = Zeroizing::new(first.to_string());
        let mut second = second.to_string();
        let problem = password_problem(&first, &second, allow_short);
        second.zeroize();
        if let Some(problem) = problem {
            app.set_flow_error(problem.into());
            return;
        }
        let Some(client) = client() else { return };
        let network = if app.get_testnet() { "test" } else { "main" };
        // 0.5.2: 12, 18 or 24 words
        let words = match app.get_new_word_count() { count @ (12 | 18 | 24) => count, _ => 24 };
        app.set_busy(true);
        spawn(
            &app,
            move || {
                client.call_secret(
                    "host.profile.create",
                    json!({ "network": network, "allow_short_password": allow_short, "require_backup_confirmation": true, "word_count": words }),
                    "password",
                    &first,
                    SLOW,
                ).map(|answer| (take_mnemonic(answer), first))
            },
            move |app, out| {
                app.set_busy(false);
                if out.is_ok() { forget_queued(); }
                match out {
                    Ok((words, password)) if app.get_page() == 2 && app.get_create_step() == 0 => show_backup(app, words, password),
                    // The page was closed meanwhile (Android took the screen
                    // away): the words do not come to a page nobody asked for.
                    // The wallet is made; its password shows them again.
                    Ok(_) => app.set_has_profile(true),
                    Err(e) => app.set_flow_error(say(&e).into()),
                }
            },
        );
    });

    let weak = app.as_weak();
    app.on_check(move |a, b, c| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 2 || app.get_busy() { return; }
        if app.get_create_step() == 1 {
            app.set_flow_error(SharedString::new());
            // the words leave the window with their page, and the clipboard too (O74)
            app.invoke_clear_copied_words();
            app.set_words_line(SharedString::new());
            app.set_create_step(2);
            return;
        }
        if app.get_create_step() != 2 { return; }
        let typed = [a.trim(), b.trim(), c.trim()];
        let wrong = with(|f| {
            let words: Vec<&str> = f.phrase.split_whitespace().collect();
            f.ask.iter().zip(typed).find(|(n, typed)| {
                !words.get(n.saturating_sub(1)).is_some_and(|word| word.eq_ignore_ascii_case(typed))
            }).map(|(n, _)| *n)
        });
        match wrong {
            Some(n) => app.set_flow_error(fill(tr("Word No. {} does not match. Check your copy or look at the words again.", "Слово № {} не совпало. Сверьтесь с записью или посмотрите слова ещё раз."), &[&n.to_string()]).into()),
            None => {
                let Some(client) = client() else { return };
                let (password, numbered) = with(|f| {
                    let [first, second, third] = f.ask;
                    let [a, b, c] = typed;
                    (f.backup_password.clone(), Zeroizing::new(format!("{first} {a} {second} {b} {third} {c}")))
                });
                app.set_busy(true);
                spawn(&app, move || client.call_secrets(
                    "host.profile.complete_backup", json!({}),
                    &[("password", &password), ("words", &numbered)], SLOW,
                ), |app, result| {
                    app.set_busy(false);
                    match result {
                        Ok(_) => {
                            wipe_words(app);
                            app.set_flow_error(SharedString::new());
                            app.set_login_error(SharedString::new());
                            note(app, "Wallet created. Unlock it with the password.", "Кошелёк создан. Войдите паролем.");
                            // 0.5.2B-ref: the new wallet shows the first window when it is opened
                            app.global::<crate::ui::Welcome>().set_armed(true);
                            app.set_page(0);
                        }
                        Err(e) => app.set_flow_error(say(&e).into()),
                    }
                });
            }
        }
    });

    let weak = app.as_weak();
    app.on_restore(move |words, first, second, allow_short| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 3 || app.get_busy() {
            return;
        }
        let mut words = Zeroizing::new(words.split_whitespace().collect::<Vec<_>>().join(" "));
        let mut first = first.to_string();
        let mut second = second.to_string();
        let problem = password_problem(&first, &second, allow_short);
        second.zeroize();
        let count = words.split_whitespace().count();
        let problem = problem.or(if crate::words::whole(count) { None } else { Some(tr("12, 18 or 24 words separated by spaces are needed", "Нужно 12, 18 или 24 слова через пробел")) });
        if let Some(problem) = problem {
            first.zeroize();
            words.zeroize();
            app.set_flow_error(problem.into());
            return;
        }
        // 0.5.9: a transfer file goes in together with the words
        let with_settings = app.global::<crate::ui::CopyIn>().get_settings();
        let copy = {
            let copy = app.global::<crate::ui::CopyIn>();
            let given = (copy.get_available() && copy.get_open()).then(|| (
                copy.get_path().trim().trim_matches('"').to_string(),
                Zeroizing::new(copy.get_password().to_string()),
            ));
            copy.set_password(SharedString::new());
            given
        };
        let Some(client) = client() else { return };
        let network = if app.get_testnet() { "test" } else { "main" };
        app.set_busy(true);
        spawn(
            &app,
            move || {
                let mut params = json!({ "network": network, "allow_short_password": allow_short });
                let done = match &copy {
                    None => client.call_secrets("host.profile.restore", params,
                        &[("password", &first), ("mnemonic", &words)], SLOW),
                    Some((path, password)) => {
                        if let Some(fields) = params.as_object_mut() {
                            fields.insert("transfer_path".into(), json!(path));
                        }
                        client.call_secrets("host.profile.restore_transfer", params,
                            &[("password", &first), ("mnemonic", &words), ("transfer_password", password)], SLOW)
                    }
                };
                first.zeroize();
                words.zeroize();
                done
            },
            move |app, out| {
                app.set_busy(false);
                match out {
                    Ok(reply) => {
                        forget_queued();
                        app.set_has_profile(true);
                        app.set_login_error(SharedString::new());
                        transfer_file::forget_copy(app);
                        note(app, "Wallet restored. Unlock it with the password — it then finds its money in the chain.", "Кошелёк восстановлен. Войдите паролем — после входа он найдёт свои деньги в цепи.");
                        if let Some(mut line) = transfer_file::restored_line(&reply) {
                            if with_settings && transfer_file::keep_settings(&reply, with(|f| f.profile.clone())) {
                                line.push(' ');
                                line.push_str(tr("The settings are put in place when it opens.", "Настройки встанут на место при входе."));
                            }
                            app.set_login_note(line.into());
                        }
                        // 0.5.2B-ref: the restored wallet shows the first window when it is opened
                        app.global::<crate::ui::Welcome>().set_armed(true);
                        app.set_page(0);
                    }
                    Err(e) => {
                        // put away meanwhile: nobody comes back to this file
                        if app.get_page() != 3 { transfer_file::forget_copy(app); }
                        app.set_flow_error(transfer_file::restore_refusal(&e).into());
                    }
                }
            },
        );
    });
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::sync::mpsc;

    type Res = Result<(), Box<dyn std::error::Error>>;
    const PASSWORD: &str = "fixture-password";

    /// A wallet process that refuses its guard until it is asked for a new
    /// one. What it was asked comes back without the password.
    fn refusing_host() -> Result<(Arc<Client>, mpsc::Receiver<(String, Value)>), Box<dyn std::error::Error>> {
        let (to_host_r, to_host_w) = std::io::pipe()?;
        let (from_host_r, mut from_host_w) = std::io::pipe()?;
        let (told, asked) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(to_host_r).lines().map_while(Result::ok) {
                let Ok(mut request) = serde_json::from_str::<Value>(&line) else { continue };
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                let method = request.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
                let mut params = request.get_mut("params").map(Value::take).unwrap_or(Value::Null);
                if let Some(fields) = params.as_object_mut() { fields.remove("password"); }
                let reply = if method == "host.unlock" && params.get("reset_guard") != Some(&json!(true)) {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32044, "message": "guard", "data": {"reason": "foreign"}}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                };
                let _ = told.send((method, params));
                if writeln!(from_host_w, "{reply}").and_then(|()| from_host_w.flush()).is_err() { return; }
            }
        });
        Ok((Client::start(Box::new(from_host_r), Box::new(to_host_w), Box::new(|_| {})), asked))
    }

    #[test]
    fn a_new_guard_is_asked_for_only_when_confirmed() -> Res {
        let (client, asked) = refusing_host()?;
        let notes = Notes::default();
        let password = || Zeroizing::new(PASSWORD.to_owned());
        let refused = login_on_client(&client, false, false, false, password(), &notes);
        assert!(matches!(&refused, Err(CallError::Rpc { name, .. }) if name == "guard"));
        assert_eq!(asked.recv_timeout(QUICK)?, ("host.unlock".to_owned(), json!({"setup_pending": false})));
        let opened = unlock_on_client(&client, false, false, true, password(), &notes);
        assert!(matches!(opened, Ok(LoginOutcome::Unlocked(_))));
        assert_eq!(asked.recv_timeout(QUICK)?, ("host.unlock".to_owned(), json!({"setup_pending": false, "reset_guard": true})));
        Ok(())
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn a_refused_guard_can_be_replaced_from_the_page_of_the_password() -> Res {
        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
        use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
        if !crate::package01_tests::in_layout_test_process("live::wallet_open::guard_tests::a_refused_guard_can_be_replaced_from_the_page_of_the_password")? {
            return Ok(());
        }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_live(true);
        app.set_has_profile(true);
        let folder = tempfile::tempdir()?;
        let (client, asked) = refusing_host()?;
        with(|f| {
            f.client = Some(client);
            f.profile = Some(folder.path().join("profile"));
        });
        let configuration = with(|f| f.network_settings.clone()).read()?.configuration;
        with(|f| f.applied_network = Some(configuration));
        wire_guard(&app, Notes::default());
        let ordinary = std::rc::Rc::new(std::cell::Cell::new(0_u32));
        let seen = ordinary.clone();
        app.on_enter(move |_| seen.set(seen.get().saturating_add(1)));
        app.show()?;
        window.set_size(slint::PhysicalSize::new(800, 1400));
        let paint = || {
            slint::platform::update_timers_and_animations();
            let mut frame = vec![PremultipliedRgbaColor::default(); 800 * 1400];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, 800); });
        };
        let find = |label: &str, role: AccessibleRole| ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(role));
        let wallets = app.global::<crate::ui::Wallets>();
        let agree = || find("I understand and want to open this copy", AccessibleRole::Checkbox);
        let open = || find("Open with a new guard", AccessibleRole::Button);
        let type_password = |text: &str| -> Res {
            find("Password", AccessibleRole::TextInput).ok_or("no password field")?.set_accessible_value(text);
            paint();
            Ok(())
        };
        let refuse = || {
            app.set_login_error(SharedString::new());
            paint();
            app.set_login_error(guard_refused().into());
            paint();
        };
        let confirm = || -> Res {
            type_password(PASSWORD)?;
            agree().ok_or("no confirmation")?.invoke_accessible_default_action();
            paint();
            assert!(wallets.get_guard_confirmed());
            Ok(())
        };
        paint();

        // another failure offers nothing
        app.set_login_error("Another failure".into());
        paint();
        assert!(agree().is_none() && open().is_none());
        // the refusal does, and neither the tick nor the button works without the password
        refuse();
        assert_eq!(agree().ok_or("no confirmation")?.accessible_enabled(), Some(false));
        assert_eq!(open().ok_or("no button")?.accessible_enabled(), Some(false));

        // the confirmation goes with the password, the wallet and the page
        confirm()?;
        type_password("another-password")?;
        assert!(wallets.get_guard_question() && !wallets.get_guard_confirmed());
        confirm()?;
        wallets.set_current(wallets.get_current().saturating_add(1));
        paint();
        assert!(!wallets.get_guard_question() && !wallets.get_guard_confirmed());
        refuse();
        confirm()?;
        app.set_page(2);
        paint();
        app.set_page(0);
        paint();
        assert!(!wallets.get_guard_question() && !wallets.get_guard_confirmed());

        // Unlock stays the ordinary way in, even with the tick set
        refuse();
        confirm()?;
        find("Unlock", AccessibleRole::Button).ok_or("no Unlock")?.invoke_accessible_default_action();
        paint();
        assert_eq!(ordinary.get(), 1);
        assert!(!wallets.get_guard_question());
        wallets.invoke_reset_guard(PASSWORD.into());
        assert!(!app.get_busy(), "nothing is confirmed any more");
        assert!(asked.try_recv().is_err());

        // its own button asks the wallet for a new guard, once
        refuse();
        confirm()?;
        open().ok_or("no button")?.invoke_accessible_default_action();
        assert!(app.get_busy());
        assert_eq!(asked.recv_timeout(QUICK)?, ("host.unlock".to_owned(), json!({"setup_pending": false, "reset_guard": true})));
        assert_eq!(ordinary.get(), 1);
        assert!(!wallets.get_guard_question() && !wallets.get_guard_confirmed());

        // options changed since the refusal: the ordinary way in, no reset
        app.set_busy(false);
        with(|f| f.applied_network = None);
        paint();
        refuse();
        confirm()?;
        open().ok_or("no button")?.invoke_accessible_default_action();
        assert_eq!(ordinary.get(), 2);
        assert!(!asked.try_iter().any(|(method, _)| method == "host.unlock"));
        app.hide()?;
        Ok(())
    }
}
