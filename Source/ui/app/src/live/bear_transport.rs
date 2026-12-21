//! Centre editors use the same validation, profile locks and connection checks as login.
use super::*;
use crate::relay_preferences::RelayPreferences;
use crate::ui::{BearRelay, BearTransport};
use slint::{Model, SharedString, VecModel};

fn lines(mode: i32, own: &str) -> Vec<String> {
    match Mode::of(mode) {
        Some(Mode::Obfs4) => tor::built_in("obfs4"),
        Some(Mode::Snowflake) => tor::built_in("snowflake"),
        Some(Mode::WebTunnel | Mode::Own) => tor::bridge_lines(own).take(tor::MAX_LINES.saturating_add(1)).map(str::to_owned).collect(),
        _ => vec![],
    }
}

// Never put a fingerprint, certificate or WebTunnel URL in a summary.
fn label(line: &str) -> String {
    let mut tokens = line.split_ascii_whitespace().filter(|word| *word != "Bridge");
    let first = tokens.next().unwrap_or_default();
    let addr = first.parse::<std::net::SocketAddr>().ok()
        .or_else(|| tokens.next()?.parse().ok());
    let kind = match first {
        "webtunnel" => "WebTunnel",
        "snowflake" => "Snowflake",
        "obfs4" => "obfs4",
        _ => "Tor",
    };
    addr.map_or_else(|| kind.into(), |addr| format!("{kind} · {addr}"))
}

fn relay_rows(payment: &str, chat: &str) -> Vec<BearRelay> {
    let mut rows: Vec<BearRelay> = vec![];
    for (payments, list) in [(true, payment), (false, chat)] {
        let urls = list.split([',', '\n']).map(str::trim).filter(|url| !url.is_empty())
            .chain(DEFAULT_RELAYS.iter().copied().filter(|_| list.trim().is_empty()));
        for (rank, url) in (1..=5).zip(urls) {
            let index = rows.iter().position(|r| r.url.as_str() == url).unwrap_or(rows.len());
            if index == rows.len() {
                rows.push(BearRelay { url: url.into(), enabled: true, ..Default::default() });
            }
            if let Some(row) = rows.get_mut(index) {
                if payments { row.pay = rank; } else { row.chat = rank; }
            }
        }
    }
    rows
}

fn normalize(rows: &mut [BearRelay]) -> Result<(), &'static str> {
    for pay in [true, false] {
        let mut role: Vec<_> = rows.iter_mut().filter(|r| r.enabled && (if pay { r.pay } else { r.chat }) != 0).collect();
        if role.len() > 5 {
            return Err(tr("Up to five relays per role.", "Не более пяти релеев на каждую роль."));
        }
        role.sort_by_key(|r| if pay { r.pay } else { r.chat });
        for (rank, row) in (1..).zip(role) {
            if pay { row.pay = rank; } else { row.chat = rank; }
        }
    }
    Ok(())
}

fn edit(rows: &mut Vec<BearRelay>, index: i32, action: i32, value: &str) -> Result<(), &'static str> {
    let invalid = tr("Enter a unique wss:// address.", "Введите уникальный адрес wss://.");
    let payments = rows.iter().filter(|r| r.enabled && r.pay > 0).count();
    let chats = rows.iter().filter(|r| r.enabled && r.chat > 0).count();
    if action == 0 {
        let value = value.trim();
        if rows.len() >= MAX_PROBE_RELAYS {
            return Err(tr("Remove a relay before adding another.", "Для добавления удалите один из релеев."));
        }
        if value.is_empty() || value.contains([',', '\n']) || RelayPreferences::with_lists(false, value, "", "", false).is_err()
            || rows.iter().any(|r| r.url.trim_end_matches('/') == value.trim_end_matches('/')) {
            return Err(invalid);
        }
        rows.push(BearRelay { url: value.into(), enabled: true, pay: if payments < 5 { 6 } else { 0 },
            chat: if chats < 5 { 6 } else { 0 }, ..Default::default() });
    } else {
        let i = usize::try_from(index).map_err(|_| invalid)?;
        let row = rows.get_mut(i).ok_or(invalid)?;
        match action {
            1 => row.pay = if row.pay > 0 { 0 } else { 6 },
            2 => row.chat = if row.chat > 0 { 0 } else { 6 },
            3 => row.enabled = !row.enabled,
            4 => {
                if row.pay > 0 { row.pay = -1; }
                if row.chat > 0 { row.chat = -1; }
            }
            5 => { rows.remove(i); }
            _ => return Err(invalid),
        }
    }
    normalize(rows)
}

fn addresses(rows: &[BearRelay], payment: bool) -> String {
    let mut list: Vec<_> = rows.iter().filter(|r| r.enabled)
        .map(|r| (if payment { r.pay } else { r.chat }, r.url.as_str()))
        .filter(|(rank, _)| *rank > 0).collect();
    list.sort_by_key(|(rank, _)| *rank);
    list.into_iter().map(|(_, url)| url).collect::<Vec<_>>().join("\n")
}

fn load_disabled(rows: &mut Vec<BearRelay>) {
    let Some(saved) = preference_path().and_then(|p| crate::read_ui_preferences(&p).ok()) else { return };
    let Some(raw) = saved.get("inactive_relays").filter(|v| v.len() <= 8192) else { return };
    let Ok(inactive) = serde_json::from_str::<Vec<(String, bool, bool)>>(raw) else { return };
    for (url, pay, chat) in inactive {
        if rows.len() >= MAX_PROBE_RELAYS { break; }
        if !url.is_empty() && !url.contains([',', '\n']) && RelayPreferences::with_lists(false, &url, "", "", false).is_ok()
            && !rows.iter().any(|r| r.url.as_str() == url) {
            rows.push(BearRelay { url: url.into(), pay: pay.into(), chat: chat.into(), ..Default::default() });
        }
    }
}

fn save_disabled(rows: &[BearRelay]) -> io::Result<()> {
    let inactive: Vec<_> = rows.iter().filter(|r| !r.enabled)
        .map(|r| (r.url.as_str(), r.pay > 0, r.chat > 0)).collect();
    let path = preference_path().ok_or(io::ErrorKind::NotFound)?;
    let list = serde_json::to_string(&inactive)?;
    write_preferences(&path, |prefs| {
        if inactive.is_empty() { prefs.remove("inactive_relays"); }
        else { prefs.insert("inactive_relays", list); }
    })
}

pub(super) fn clear_wss(app: &App) {
    let view = app.global::<BearTransport>();
    // Keep unsaved relay roles and bridge edits while the active route changes.
    let mut rows: Vec<_> = view.get_relays().iter().collect();
    if rows.iter().any(|row| row.state != 0 || row.ms != 0) {
        for row in &mut rows {
            row.state = 0;
            row.ms = 0;
        }
        view.set_relays(VecModel::from_slice(&rows));
    }
    view.set_result(Default::default());
}

pub(super) fn invalidate_measurements(app: &App) {
    clear_wss(app);
    let view = app.global::<BearTransport>();
    view.set_measuring(false);
    view.set_measured(-1);
    view.set_testing(-1);
    view.set_timing(Default::default());
}

pub(super) fn clear(app: &App) {
    let view = app.global::<BearTransport>();
    view.set_own(Default::default());
    view.set_active(Default::default());
    view.set_relays(Default::default());
    view.set_priority(-1);
    view.set_only(-1);
    view.set_selected_input(Default::default());
    view.set_notice(Default::default());
}

// Selecting a line does not discard the other bridges in the editor.
fn selected_recipe(mode: i32, own: &str, only: i32) -> Option<(Mode, String)> {
    let kind = Mode::of(mode)?;
    if only < 0 { return Some((kind, own.to_owned())); }
    let list = lines(mode, own);
    let selected = list.get(usize::try_from(only).ok()?)?;
    Some((if kind == Mode::WebTunnel { kind } else { Mode::Own }, selected.clone()))
}

fn remember_draft(app: &App) -> bool {
    let view = app.global::<BearTransport>();
    let Some(mode) = Mode::of(view.get_mode()) else { return false };
    let own = view.get_own();
    if matches!(mode, Mode::Own | Mode::WebTunnel) && !own.trim().is_empty() {
        if let Err(e) = tor::file_text(mode, &own) {
            view.set_notice(super::super::own_error_words(e).into());
            return false;
        }
    }
    STATE.with(|s| s.borrow_mut().center_draft = Some((mode, own.to_string(), view.get_only())));
    view.set_notice(tr("Draft only. Check Tor to apply.", "Это черновик. Чтобы применить его, нажмите «Проверить Tor».").into());
    true
}

pub(super) fn wire(app: &App) {
    let view = app.global::<BearTransport>();
    let weak = app.as_weak();
    view.on_load_bridges(move || {
        let Some(app) = weak.upgrade() else { return };
        let view = app.global::<BearTransport>();
        let draft = STATE.with(|s| s.borrow().center_draft.clone());
        let (mode, mut own, only) = draft.unwrap_or_else(|| {
            let (mode, own) = bridge_editor_choice();
            (mode, own, -1)
        });
        prepare_bridges(&app, mode, &mut own);
        view.set_selected_input(own.clone().into());
        view.set_only(only);
        view.set_priority(-1);
        view.set_timing(Default::default());
        view.set_mode(mode.index());
        view.set_own(own.into());
        view.set_notice(Default::default());
        view.set_helper(with(|f| f.tor_program));
        let mut active = app.global::<ConnectionCheck>().get_status().to_string();
        if let Some((mode, recipe)) = selected_tor() {
            STATE.with(|state| {
                if let Some((tested, lines, elapsed)) = &state.borrow().last_bridge_check {
                    if *tested == mode && lines.as_str() == recipe.as_ref() {
                        active.push_str(&fill(tr(" · stability check {} s", " · проверка устойчивости {} с"), &[&elapsed.as_secs().to_string()]));
                    }
                }
            });
            let bridges: Vec<_> = tor::bridge_lines(&recipe).collect();
            active.push_str(&format!(" · {}", mode_name(mode)));
            if let [only] = bridges.as_slice() { active.push_str(&format!(" · {}", label(only))); }
            else if !bridges.is_empty() { active.push_str(tr(" · Tor selects the bridge", " · мост выбирает Tor")); }
        }
        view.set_active(active.into());
    });
    let weak = app.as_weak();
    view.on_choose_bridge(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let view = app.global::<BearTransport>();
        if view.get_testing() >= 0 || app.global::<ConnectionCheck>().get_busy() { return; }
        let mode = view.get_mode();
        let own = view.get_own();
        let list = lines(mode, &own);
        if !usize::try_from(index).is_ok_and(|i| i < list.len()) { return; }
        let only = if view.get_only() == index || list.len() == 1 { -1 } else { index };
        view.set_priority(-1);
        view.set_selected_input(own);
        view.set_only(only);
        remember_draft(&app);
    });
    let weak = app.as_weak();
    view.on_finish_edit(move || weak.upgrade().is_some_and(|app| remember_draft(&app)));
    let weak = app.as_weak();
    view.on_cancel_bridge(move || {
        if let Some(app) = weak.upgrade() { stop_measurement(&app); }
    });
    let weak = app.as_weak();
    view.on_measure_bridge(move |mode, own, i| {
        if let Some(app) = weak.upgrade() { measure_bridge(&app, mode, &own, i); }
    });
    view.on_bridge_list(|mode, own| VecModel::from_slice(&lines(mode, &own).iter().map(|l| SharedString::from(label(l))).collect::<Vec<_>>()));
    view.on_edit_bridge(|mode, own, index, remove| {
        let mut list = lines(mode, &own);
        if list.len() > tor::MAX_LINES { return own; }
        let Ok(index) = usize::try_from(index) else { return own };
        let Some(line) = list.get(index) else { return own };
        if !remove { return line.as_str().into(); }
        list.remove(index);
        list.join("\n").into()
    });
    let weak = app.as_weak();
    view.on_apply_bridges(move |mode, own| {
        let Some(app) = weak.upgrade() else { return };
        app.set_sheet_error(Default::default());
        let view = app.global::<BearTransport>();
        if view.get_testing() >= 0 || app.global::<ConnectionCheck>().get_busy() { return; }
        if view.get_only() >= 0 && (view.get_selected_input() != own || view.get_mode() != mode) {
            view.set_notice(tr("Check the bridge line.", "Проверьте строку моста.").into());
            return;
        }
        let Some((method, text)) = selected_recipe(mode, &own, view.get_only()) else {
            view.set_notice(tr("Check the bridge line.", "Проверьте строку моста.").into());
            return;
        };
        app.invoke_save_tor(method.index(), text.into());
        let error = app.get_sheet_error();
        app.global::<BearTransport>().set_notice(if error.is_empty() { app.get_security_note() } else { error });
    });
    let weak = app.as_weak();
    view.on_load_relays(move |pay, chat| {
        let Some(app) = weak.upgrade() else { return };
        let view = app.global::<BearTransport>();
        let mut rows = relay_rows(&pay, &chat);
        load_disabled(&mut rows);
        STATE.with(|state| {
            let state = state.borrow();
            let Some(status) = &state.status else { return };
            if !status.nostr || status.nostr_direct || !matches!(status.route, Route::Tor(_)) { return; }
            if let Some(verified) = &status.verified_relays {
                for r in rows.iter_mut().filter(|r| r.enabled) {
                    // A setup receipt is historical, not a measurement on this screen.
                    if verified.iter().any(|url| url == r.url.as_str()) { r.state = 2; }
                }
            }
        });
        view.set_result(Default::default());
        view.set_relays(VecModel::from_slice(&rows));
    });
    let weak = app.as_weak();
    view.on_edit_relay(move |index, action, url| {
        let Some(app) = weak.upgrade() else { return false };
        let view = app.global::<BearTransport>();
        let mut rows: Vec<_> = view.get_relays().iter().collect();
        let settings = app.global::<Settings>();
        if let Err(why) = edit(&mut rows, index, action, &url) {
            settings.set_relay_error(why.into());
            return false;
        }
        settings.set_relay_error(Default::default());
        view.set_result(Default::default());
        view.set_relays(VecModel::from_slice(&rows));
        true
    });
    let weak = app.as_weak();
    view.on_save_relays(move |base, channel, proxy, payments| {
        let Some(app) = weak.upgrade() else { return false };
        let rows: Vec<_> = app.global::<BearTransport>().get_relays().iter().collect();
        let settings = app.global::<Settings>();
        let pay = addresses(&rows, true);
        let chat = addresses(&rows, false);
        if pay.is_empty() || chat.is_empty() || rows.iter().any(|r| r.enabled && r.pay == 0 && r.chat == 0) {
            settings.set_relay_error(tr("Assign each enabled relay a role. Keep at least one relay per role.",
                "Укажите роль каждого включённого релея. Для каждой роли нужен хотя бы один релей.").into());
            return false;
        }
        if !settings.invoke_save_relay_route(base, chat.into(), pay.into(), channel == 1, channel == 2, proxy, payments) { return false; }
        if save_disabled(&rows).is_err() {
            settings.set_relay_error(tr("Active relays saved. Could not save the disabled list.", "Активные релеи сохранены. Не удалось записать отключённые.").into());
            return false;
        }
        true
    });
    let weak = app.as_weak();
    view.on_measure(move || { if let Some(app) = weak.upgrade() { measure(&app); } });
}


pub(super) fn preferred(app: &App, mode: Mode, own: &str) -> Option<(Mode, Arc<str>)> {
    let view = app.global::<BearTransport>();
    if view.get_only() >= 0 || !app.global::<ConnectionCheck>().get_center_open() || view.get_mode() != mode.index() || own != view.get_own().as_str() { return None; }
    let index = usize::try_from(view.get_priority()).ok()?;
    let list = lines(mode.index(), own);
    if list.len() < 2 { return None; }
    let one = if mode == Mode::WebTunnel { Mode::WebTunnel } else { Mode::Own };
    let recipe = tor::file_text(one, list.get(index)?).ok()?;
    Some((one, recipe.into()))
}

pub(super) fn stop_measurement(app: &App) {
    STATE.with(|s| s.borrow_mut().bridge_timer = None);
    let view = app.global::<BearTransport>();
    view.set_testing(-1);
    view.set_timing(Default::default());
}

fn measure_bridge(app: &App, mode: i32, own: &str, index: i32) {
    let view = app.global::<BearTransport>();
    if view.get_testing() >= 0 || app.global::<ConnectionCheck>().get_busy() { return; }
    let Some(line) = usize::try_from(index).ok().and_then(|i| lines(mode, own).get(i).cloned()) else { return };
    let one = if mode == Mode::WebTunnel.index() { Mode::WebTunnel } else { Mode::Own };
    view.set_measured(index);
    let failed = tr("The connection check could not start.", "Не удалось запустить проверку подключения.");
    let Ok(recipe) = tor::file_text(one, &line) else {
        view.set_timing(tr("Check the bridge line.", "Проверьте строку моста.").into());
        return;
    };
    let Some(mut targets) = STATE.with(|state| {
        let state = state.borrow();
        if !state.unlocked || state.check.is_some() { return None; }
        Targets::from_status(app, state.status.as_ref()?)
    }) else { view.set_timing(failed.into()); return };
    // Time a real Grin handshake through this bridge only, without changing the wallet route.
    targets.nostr = false;
    let seconds = budget(if tor::uses_snowflake(&recipe) { Mode::Snowflake } else { one });
    let timer = BridgeTimer::new(Duration::from_secs(seconds).saturating_add(RECEIPT_GRACE));
    let Some(deadline) = timer.began.checked_add(timer.limit) else {
        view.set_timing(failed.into());
        return;
    };
    let cancelled = timer.cancelled.clone();
    STATE.with(|s| s.borrow_mut().bridge_timer = Some(timer));
    let weak = app.as_weak();
    view.set_testing(index);
    tick_bridges(app, Instant::now());
    if std::thread::Builder::new().name("one-bridge".into()).spawn(move || {
        let start = Instant::now();
        let ready = (|| {
            let state = tempfile::Builder::new().prefix("bridge-check-").tempdir_in(&targets.scratch).map_err(|_| ProbeStart)?;
            let file = state.path().join(tor::FILE);
            std::fs::write(&file, recipe.as_bytes()).map_err(|_| ProbeStart)?;
            if cancelled.load(Ordering::Acquire) { return Err(ProbeStart); }
            targets.probe(state.path(), state.path(), &file, ProbeBudget { seconds, deadline },
                &cancelled, &AtomicBool::new(false))
                .map(|result| result.node)
        })();
        let elapsed = start.elapsed().as_millis();
        let _ = weak.upgrade_in_event_loop(move |app| {
            if cancelled.load(Ordering::Acquire) { return; }
            stop_measurement(&app);
            let view = app.global::<BearTransport>();
            if view.get_mode() != mode || lines(mode, &view.get_own()).get(usize::try_from(index).unwrap_or(usize::MAX)) != Some(&line) { return; }
            let message = match ready {
                Ok(true) => fill(tr("Grin via Tor · {} ms", "Grin через Tor · {} мс"), &[&elapsed.to_string()]),
                Ok(false) => tr("No Grin node replied.", "Ни один узел Grin не ответил.").to_owned(),
                Err(BridgeProgramFailed) => tr("The Tor bridge program could not start on this device.",
                    "Не удалось запустить программу мостов Tor на этом устройстве.").to_owned(),
                Err(_) => tr("The connection check could not start.", "Не удалось запустить проверку подключения.").to_owned(),
            };
            view.set_timing(message.into());
        });
    }).is_err() {
        stop_measurement(app);
        view.set_timing(failed.into());
    }
}

fn sample(program: &Path, scratch: &Path, status: &HostStatus, cancelled: &AtomicBool) -> Option<String> {
    use std::ffi::OsStr;
    let (mode, seconds, bridge) = match status.route {
        _ if status.direct_nostr() => ("measure-direct-relays", 30, ""),
        Route::Tor(mode) => ("measure-tor-relays", budget(mode), status.bridges.as_ref()),
        _ => return None,
    };
    let state = tempfile::Builder::new().prefix("relay-check-").tempdir_in(scratch).ok()?;
    let file = state.path().join(tor::FILE);
    let list = state.path().join("relays");
    std::fs::write(&file, bridge).ok()?;
    std::fs::write(&list, status.relays.join("\n")).ok()?;
    let input = Stdio::from(std::fs::File::open(list).ok()?);
    if cancelled.load(Ordering::Acquire) { return None; }
    let mut child = ProbeChild::start(program, &[OsStr::new(mode), state.path().as_os_str(), file.as_os_str(),
        OsStr::new(&seconds.to_string())], input, state.path().join("results"), false).ok()?;
    let start = Instant::now();
    while !cancelled.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(seconds.saturating_add(30)) {
        if let Some(exit) = child.child.try_wait().ok()? {
            if !exit.success() { return None; }
            let mut result = String::new();
            std::fs::File::open(&child.receipt).ok()?.take(256).read_to_string(&mut result).ok()?;
            return Some(result);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

// Probe bits refer to positions in this exact list, on this exact route.
fn same_probe_target(before: &HostStatus, now: &HostStatus) -> bool {
    before.nostr && now.nostr && before.network == now.network && before.revision == now.revision
        && before.route_profile == now.route_profile && before.sync_over_tor == now.sync_over_tor
        && before.route == now.route && before.nostr_direct == now.nostr_direct
        && before.bridges == now.bridges && before.relays == now.relays
}

fn measure(app: &App) {
    let view = app.global::<BearTransport>();
    if view.get_measuring() { return; }
    clear_wss(app);
    if !app.get_nostr_on() { return; }
    let current = STATE.with(|state| {
        let state = state.borrow();
        state.status.clone().filter(|s| state.unlocked && state.check.is_none()
            && s.nostr && s.route != Route::Pending && !s.relays.is_empty())
    });
    let (Some(status), Some(program), Some(path)) = (current, helper("--transport"), preference_path()) else {
        view.set_result(tr("Wait for Nostr to connect.", "Дождитесь подключения Nostr.").into());
        return;
    };
    let rows = view.get_relays();
    if status.relays.iter().any(|url| !rows.iter().any(|r| r.enabled && r.url.trim_end_matches('/') == url.trim_end_matches('/'))) {
        view.set_result(tr("Wait for Nostr to connect.", "Дождитесь подключения Nostr.").into());
        return;
    }
    view.set_measuring(true);
    view.set_result(if status.direct_nostr() { tr("Checking WSS directly…", "Проверяю WSS напрямую…") }
        else { tr("Checking WSS over Tor…", "Проверяю WSS через Tor…") }.into());
    let token = lookup_token();
    let weak = app.as_weak();
    if std::thread::Builder::new().name("relay-check".into()).spawn(move || {
        let result = sample(&program, crate::settings_directory(&path), &status, &token);
        let _ = weak.upgrade_in_event_loop(move |app| {
            if token.load(Ordering::Acquire) { return; }
            let view = app.global::<BearTransport>();
            view.set_measuring(false);
            let applicable = preference_path().as_ref() == Some(&path) && STATE.with(|state| {
                let state = state.borrow();
                state.unlocked && state.check.is_none()
                    && state.status.as_ref().is_some_and(|now| same_probe_target(&status, now))
            });
            let mut rows: Vec<_> = view.get_relays().iter().collect();
            for row in &mut rows {
                row.state = 0;
                row.ms = 0;
            }
            if !applicable {
                view.set_result(Default::default());
            } else {
                for line in result.as_deref().unwrap_or_default().lines() {
                    let Some((bit, ms)) = line.split_once(' ') else { continue };
                    let (Ok(bit), Ok(ms)) = (bit.parse::<u16>(), ms.parse::<i32>()) else { continue };
                    if !bit.is_power_of_two() || !(0..=300_000).contains(&ms) { continue; }
                    let Some(url) = status.relays.get(bit.trailing_zeros() as usize) else { continue };
                    for row in rows.iter_mut().filter(|r| r.enabled && r.url.trim_end_matches('/') == url.trim_end_matches('/')) {
                        row.ms = ms;
                        row.state = if ms > 0 { 1 } else { -1 };
                    }
                }
                let tested = rows.iter().filter(|row| row.state != 0).count();
                let passed = rows.iter().filter(|row| row.state == 1).count();
                crate::event_log::wss(&app, passed, tested);
                view.set_result(if tested > 0 { tr("WSS handshake time", "Время подключения по WSS") }
                    else { tr("Relay check failed.", "Не удалось проверить релеи.") }.into());
            }
            view.set_relays(VecModel::from_slice(&rows));
        });
    }).is_err() {
        crate::event_log::wss(app, 0, 0);
        view.set_measuring(false);
        view.set_result(tr("Relay check failed.", "Не удалось проверить релеи.").into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_probe_receipt_requires_the_same_target() -> Result<(), &'static str> {
        let status = HostStatus::read(&serde_json::json!({
            "way":"tor", "network":"test", "revision":7, "nostr_enabled":true,
            "probe_relays":["wss://a.example", "wss://b.example"]
        })).ok_or("invalid fixture")?;
        let mut now = status.clone();
        assert!(same_probe_target(&status, &now));
        now.nostr_direct = true;
        assert!(!same_probe_target(&status, &now));
        now.nostr_direct = false;
        now.relays.reverse();
        assert!(!same_probe_target(&status, &now));
        now.relays.reverse();
        now.nostr = false;
        assert!(!same_probe_target(&status, &now));
        now.nostr = true;
        now.route_profile = 1;
        assert!(!same_probe_target(&status, &now));
        now.route_profile = 0;
        now.revision = Some(8);
        assert!(!same_probe_target(&status, &now));
        Ok(())
    }

    #[test]
    fn route_change_clears_wss_and_bridge_measurements_but_keeps_drafts() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let view = app.global::<BearTransport>();
        let mut rows = relay_rows("wss://a.example", "wss://b.example");
        for row in &mut rows {
            row.state = 1;
            row.ms = 23;
        }
        view.set_relays(VecModel::from_slice(&rows));
        view.set_result("Checking WSS…".into());
        view.set_measuring(true);
        view.set_testing(1);
        view.set_timing("23 ms".into());
        view.set_own("draft".into());
        let token = lookup_token();
        cancel_lookups(Some(&app));
        assert!(token.load(Ordering::Acquire));
        assert!(!view.get_measuring() && view.get_result().is_empty());
        assert!(view.get_testing() < 0 && view.get_timing().is_empty());
        assert_eq!(view.get_own().as_str(), "draft");
        let rows: Vec<_> = view.get_relays().iter().collect();
        assert!(rows.iter().all(|row| row.state == 0 && row.ms == 0));
        assert_eq!(addresses(&rows, true), "wss://a.example");
        assert_eq!(addresses(&rows, false), "wss://b.example");
        Ok(())
    }

    #[test]
    fn bear_relays_keep_independent_priorities_and_caps() {
        let mut rows = relay_rows("wss://a.org,wss://b.org", "wss://b.org,wss://a.org");
        assert_eq!(addresses(&rows, false), "wss://b.org\nwss://a.org");
        assert!(edit(&mut rows, 0, 4, "").is_ok());
        assert_eq!(addresses(&rows, false), "wss://a.org\nwss://b.org");
        assert!(edit(&mut rows, 0, 3, "").is_ok());
        assert_eq!(addresses(&rows, true), "wss://b.org");
        assert!(edit(&mut rows, 0, 3, "").is_ok());
        assert!(edit(&mut rows, -1, 0, "ws://example.org").is_err());
        assert!(edit(&mut rows, -1, 0, "wss://a.org/").is_err());
        assert!(edit(&mut rows, -1, 0, "wss://a.org,wss://example.org").is_err());
        let mut rows = relay_rows("wss://a.org,wss://b.org,wss://c.org,wss://d.org,wss://e.org", "wss://f.org");
        assert!(edit(&mut rows, 5, 1, "").is_err());
    }

    #[test]
    fn bear_bridges_hide_private_parameters() {
        assert_eq!(label("Bridge webtunnel 192.0.2.10:443 abc url=https://example.org/private"), "WebTunnel · 192.0.2.10:443");
        assert_eq!(label("obfs4 192.0.2.11:9000 abc cert=hidden"), "obfs4 · 192.0.2.11:9000");
        assert!(lines(Mode::Direct.index(), "stale").is_empty());
    }
}
