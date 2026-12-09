//! Own nodes, the network and its consent, restarting the host, Nostr relays and their route.

use super::*;

/// Where the window keeps the user's own nodes: next to the
/// profile folder, like `ui.txt`.
// Falling back is valid only before a profile has been selected. A panic
// during a profile change must never write into the previous wallet.
pub(crate) fn diagnostic_profile(initial: Option<&Path>) -> Option<std::path::PathBuf> {
    FLOW.try_with(|cell| {
        let flow = cell.try_borrow().ok()?;
        flow.profile.clone().or_else(|| initial.map(Path::to_path_buf))
    }).ok().flatten()
}

pub(super) fn own_dir() -> Option<std::path::PathBuf> {
    with(|f| f.profile.as_ref().and_then(|p| p.parent().map(std::path::Path::to_path_buf)))
}

pub(super) const OWN_NODES: &str = "own-nodes.txt";

pub(super) fn read_option(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => std::fs::read(path).map(Some),
        Ok(_) => Err(std::io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn sync_own_files() -> std::io::Result<()> {
    let profile = with(|f| f.profile.clone()).ok_or(std::io::ErrorKind::NotFound)?;
    sync_own_at(&profile)
}

pub(super) fn sync_own_at(profile: &Path) -> std::io::Result<()> {
    use std::{fs, io::ErrorKind};
    let dir = profile.parent().ok_or(ErrorKind::InvalidInput)?;
    let wanted = read_option(&dir.join(OWN_NODES))?;
    let entries = match fs::read_dir(profile) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()), // before creation
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix("wallet-")) else { continue };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || !entry.file_type()?.is_dir() { continue; }
        let chain = profile.join(format!("chain-{id}"));
        match fs::symlink_metadata(&chain) {
            Ok(m) if !m.file_type().is_dir() => return Err(ErrorKind::InvalidData.into()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if wanted.is_none() { continue; }
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                { use std::os::unix::fs::DirBuilderExt; builder.mode(0o700); }
                builder.recursive(false).create(&chain)?;
            }
            Err(e) => return Err(e),
        }
        {
            let path = chain.join(OWN_NODES);
            let existing = read_option(&path)?;
            if existing == wanted { continue; }
            match &wanted {
                Some(bytes) => fs::write(&path, bytes)?,
                None => fs::remove_file(&path)?,
            }
        }
    }
    Ok(())
}

/// 0.5.2: how many words the open wallet has (12, 18 or 24), as the host
/// said when it opened the wallet.
pub(super) static WORD_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(24);

pub(super) fn remember_word_count(answer: &Value) {
    if let Some(count) = answer.get("word_count").and_then(Value::as_u64).filter(|n| matches!(n, 12 | 18 | 24)) {
        WORD_COUNT.store(count, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Two different places among the wallet's words, new each time: which words a
/// person has to type to delete the wallet. Not a secret, only not always
/// the same two, so they are taken from the clock.
pub(super) fn delete_places(app: &App) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let (a, b) = two_places(nanos, u32::try_from(WORD_COUNT.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(24));
    app.set_delete_place_a(a);
    app.set_delete_place_b(b);
}

/// Two different numbers from 1 to `count` out of one number.
pub(super) fn two_places(from: u32, count: u32) -> (i32, i32) {
    let count = count.max(2);
    let first = from.checked_rem(count).unwrap_or(0);
    let turn = from.checked_div(count).unwrap_or(0).checked_rem(count.saturating_sub(1)).unwrap_or(0);
    let second = first.saturating_add(1).saturating_add(turn).checked_rem(count).unwrap_or(0);
    (i32::try_from(first.saturating_add(1)).unwrap_or(1), i32::try_from(second.saturating_add(1)).unwrap_or(2))
}

/// The notes under «Chain starting point» and «Own nodes».
pub(super) fn own_notes(app: &App) {
    let Some(dir) = own_dir() else { return };
    let nodes = std::fs::read_to_string(dir.join(OWN_NODES)).map(|t| t.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0);
    if nodes > 0 {
        app.set_own_nodes(fill(tr("{} set · they get transactions first; from the next unlock", "заданы: {} · получат транзакции первыми; со следующего входа"), &[&nodes.to_string()]).into());
    }

}

/// The user's nodes: one `https://` address a line, at most 4.
pub(super) fn check_nodes(text: &str) -> Result<String, &'static str> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if lines.len() > 4 {
        return Err(tr("At most 4 nodes", "Не больше 4 нод"));
    }
    for l in &lines {
        if !l.starts_with("https://") || l.len() > 200 || l.chars().any(char::is_whitespace) || l.len() <= "https://".len() {
            return Err(tr("Each line is one address starting with https://", "Каждая строка — один адрес, начинается с https://"));
        }
    }
    Ok(lines.iter().map(|l| format!("{l}\n")).collect())
}

/// Accept only the authenticated host's completed save receipt.
pub(super) fn saved_point_height(reply: &Value) -> Option<u64> {
    if reply.get("saved").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    reply.get("height").and_then(Value::as_u64)
}

#[derive(Clone, Copy)]
pub(super) enum NetworkChange {
    Tor(bool),
    Nostr(bool),
    Direct(bool),
}

impl NetworkChange {
    pub(super) fn field(self) -> (&'static str, &'static str) {
        let (name, on) = match self {
            Self::Tor(on) => ("tor", on),
            Self::Nostr(on) => ("nostr", on),
            Self::Direct(on) => ("direct", on),
        };
        (name, if on { "on" } else { "off" })
    }
}

#[derive(Clone, Copy)]
pub(super) enum NetworkRetry {
    /// No file commit occurred. Keep this explicit edit for the next attempt.
    Save(NetworkChange),
    /// A file commit occurred. Read the latest policy before applying it.
    Apply,
    /// Nostr settings can be retried without restarting the wallet.
    Nostr,
}

pub(super) fn network_ack(status: &Value, args: &[String], configuration: &crate::NetworkConfiguration) -> bool {
    let policy = configuration.policy;
    let flag = |name| args.iter().any(|arg| arg == name);
    let (direct, tor_off, nostr) = if cfg!(target_os = "android") {
        (policy.direct, policy.tor_off, !policy.nostr_off)
    } else {
        (flag("--chain-direct-post"), flag("--chain-no-tor"), flag("--transport") && !flag("--nostr-off"))
    };
    if status.get("connection").and_then(connection::HostStatus::read).is_some() {
        return status.pointer("/transport/configured").and_then(Value::as_bool) == Some(nostr)
            && (!nostr || status.get("transport").is_some_and(|transport| relay_preferences_ack(transport, configuration.relay.as_ref())));
    }
    status.get("direct_post").and_then(Value::as_bool) == Some(direct)
        && status.get("tor_off").and_then(Value::as_bool) == Some(tor_off)
        && status.pointer("/transport/configured").and_then(Value::as_bool) == Some(nostr)
        && (!nostr || relay_ack(status, configuration.relay.as_ref()))
}

pub(super) fn relay_ack(status: &Value, expected: Option<&crate::relay_preferences::RelayPreferences>) -> bool {
    status.get("transport").is_some_and(|transport| nostr_route_ack(transport, expected))
}

pub(super) fn nostr_route_ack(transport: &Value, expected: Option<&crate::relay_preferences::RelayPreferences>) -> bool {
    relay_preferences_ack(transport, expected)
        && transport.get("direct_chat").and_then(Value::as_bool) == Some(expected.is_some_and(|prefs| prefs.direct_chat))
        && transport.get("socks_chat").and_then(Value::as_bool) == Some(expected.is_some_and(|prefs| !prefs.socks_proxy.is_empty()))
        && transport.get("payments_without_tor").and_then(Value::as_bool) == Some(expected.is_some_and(|prefs| prefs.payments_without_tor))
}

pub(super) fn relay_preferences_ack(transport: &Value, expected: Option<&crate::relay_preferences::RelayPreferences>) -> bool {
    let saved = expected.map_or(Value::Null, |prefs| prefs.to_value());
    transport.get("route_settings") == Some(&saved)
}

#[cfg(not(target_os = "android"))]
#[test]
pub(super) fn readiness_is_not_confirmation_of_the_requested_network_policy() {
    let configuration = crate::NetworkConfiguration { policy: crate::NetworkPolicy::default(), relay: None };
    let args = vec!["--chain".into(), "chain".into()];
    let status = json!({"profile":"locked","direct_post":false,"tor_off":false,"transport":{"configured":false}});
    assert!(network_ack(&status, &args, &configuration));
    for wrong in [json!({"profile":"locked"}),
        json!({"profile":"locked","direct_post":true,"tor_off":false,"transport":{"configured":false}}),
        json!({"profile":"locked","direct_post":false,"tor_off":true,"transport":{"configured":false}}),
        json!({"profile":"locked","direct_post":false,"tor_off":false,"transport":{"configured":true}})] {
        assert!(!network_ack(&wrong, &args, &configuration));
    }
}

#[cfg(not(target_os = "android"))]
#[test]
pub(super) fn relay_confirmation_covers_the_actual_route_and_saved_destinations() -> std::io::Result<()> {
    use crate::relay_preferences::RelayPreferences;
    let expected = RelayPreferences::with_proxy(false, "wss://a.example", "127.0.0.1:9050")?;
    let args = vec!["--transport".into(), "mailbox".into()];
    let mut configuration = crate::NetworkConfiguration { policy: crate::NetworkPolicy::default(), relay: Some(expected.clone()) };
    let receipt = |relay: Value, socks| json!({
        "direct_post": false, "tor_off": false,
        "transport": {
            "configured": true,
            "route_settings": relay,
            "direct_chat": false,
            "socks_chat": socks,
            "payments_without_tor": false,
        },
    });
    assert!(network_ack(&receipt(expected.to_value(), true), &args, &configuration));
    assert!(!network_ack(&receipt(expected.to_value(), false), &args, &configuration));
    for wrong in [
        RelayPreferences::with_proxy(false, "wss://b.example", "127.0.0.1:9050")?,
        RelayPreferences::with_proxy(false, "wss://a.example", "127.0.0.1:9051")?,
    ] {
        assert!(!network_ack(&receipt(wrong.to_value(), true), &args, &configuration));
    }
    configuration.relay = None;
    assert!(network_ack(&receipt(Value::Null, false), &args, &configuration));
    assert!(!network_ack(&receipt(expected.to_value(), true), &args, &configuration));
    Ok(())
}

pub(super) fn publish_network(app: &App, configuration: crate::NetworkConfiguration) {
    let mut policy = configuration.policy;
    if let Some(direct) = connection::direct() {
        policy.direct = direct;
        policy.tor_off = direct;
    }
    policy.publish();
    show_active_relay(app, configuration.relay.as_ref().filter(|_| !policy.nostr_off));
    with(|f| {
        f.applied_network = Some(configuration);
        f.network_retry = None;
    });
    let settings = app.global::<crate::ui::Settings>();
    settings.set_network_save_failed(false);
    settings.set_apply_error(SharedString::new());
    app.set_tor_on(!policy.tor_off);
    app.set_nostr_on(!policy.nostr_off);
    app.set_direct_post(policy.direct);
}

pub(super) fn network_failed(app: &App, why: &str) {
    app.set_busy(false);
    let detail = format!("{} {why}", tr("The wallet did not start:", "Кошелёк не запустился:"));
    app.global::<crate::ui::Settings>().set_apply_error(detail.into());
}

pub(super) struct HostLaunch {
    pub(super) program: std::path::PathBuf,
    pub(super) args: Vec<String>,
    pub(super) notes: Notes,
    pub(super) old: Option<Host>,
}

impl HostLaunch {
    pub(super) fn prepare(app: &App, policy: crate::NetworkPolicy, notes: Notes) -> Self {
        checkpoint::interrupt_export(app);
        end_session(Some(app));
        connection::forget_host(app);
        let (program, base) = with(|f| {
            f.client = None;
            f.applied_network = None;
            (f.program.clone(), f.base_args.clone())
        });
        let old = HOST.with(|h| h.borrow_mut().take());
        let args = crate::chosen_args(&base, policy.direct, policy.tor_off, policy.nostr_off);
        Self { program, args, notes, old }
    }

    pub(super) fn start(self, configuration: &crate::NetworkConfiguration) -> Result<(Host, Option<connection::HostStatus>), String> {
        let Self { program, args, notes, old } = self;
        #[cfg(target_os = "android")]
        let host = restart_service_host(old, &program, &args, notes)?;
        #[cfg(not(target_os = "android"))]
        let host = {
            drop(old);
            open_host(&program, &args, notes)?
        };
        let status = host.client().call("host.status", json!({}), QUICK).map_err(|e| e.to_string())?;
        if !network_ack(&status, &args, configuration) || !matches!(status.get("profile").and_then(Value::as_str), Some("locked" | "none")) {
            return Err(tr("Chain options could not be applied", "Не удалось применить настройки цепи").into());
        }
        Ok((host, status.get("connection").and_then(connection::HostStatus::read)))
    }
}

#[cfg(target_os = "android")]
pub(super) fn restart_service_host(
    old: Option<Host>, program: &Path, args: &[String], notes: Notes,
) -> Result<Host, String> {
    if let Some(host) = old {
        match host.client().call("service.restart", json!({}), QUICK) {
            Ok(_) => return Ok(host),
            Err(CallError::Gone) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let host = open_host(program, args, notes)?;
    host.client().call("service.restart", json!({}), QUICK).map_err(|e| e.to_string())?;
    Ok(host)
}

pub(super) fn install_host(host: Host) {
    let client = host.client();
    HOST.with(|h| *h.borrow_mut() = Some(host));
    with(|f| {
        f.client = Some(client);
        f.lock_unconfirmed = false;
    });
}

pub(super) fn respawn_host(app: &App, latest: crate::LockedNetwork, notes: Notes) {
    let launch = HostLaunch::prepare(app, latest.configuration.policy, notes);
    app.set_busy(true);
    spawn(app, move || {
        let (host, status) = launch.start(&latest.configuration)?;
        Ok::<_, String>((host, status, latest.configuration))
    }, move |app, restarted| {
        app.set_busy(false);
        match restarted {
            Ok((host, status, configuration)) => {
                install_host(host);
                app.global::<crate::ui::ReleaseNews>().set_update_host_ready(true);
                if let Some(status) = status { connection::update(app, status); }
                publish_network(app, configuration);
            }
            Err(error) => network_failed(app, &error),
        }
    });
}

#[cfg(target_os = "android")]
pub(super) fn recover_android_host(app: &App, notes: &Notes) -> bool {
    if app.get_busy() || !client().is_some_and(|client| client.is_closed()) {
        return false;
    }
    with(|flow| {
        flow.client = None;
        flow.restart_after_lock = false;
    });
    app.global::<crate::ui::ReleaseNews>().set_update_host_ready(false);
    // Leave clears sensitive UI state and invalidates in-flight callbacks.
    // Restarting does not replay the RPC that lost its connection.
    app.invoke_leave();
    start_latest_network(app, notes);
    app.set_login_error(tr(
        "The wallet service stopped. Unlock again when it is ready.",
        "Служба кошелька остановилась. Войдите снова, когда она будет готова.",
    ).into());
    true
}

pub(super) fn start_latest_network(app: &App, notes: &Notes) {
    if matches!(with(|f| f.network_retry), Some(NetworkRetry::Save(_))) {
        return;
    }
    let settings = with(|f| {
        f.network_retry = Some(NetworkRetry::Apply);
        f.network_settings.clone()
    });
    match settings.read() {
        Ok(latest) => respawn_host(app, latest, notes.clone()),
        Err(_) => network_failed(app, tr("Chain options could not be applied", "Не удалось применить настройки цепи")),
    }
}

pub(super) fn switch_part(app: &App, notes: &Notes) {
    if app.get_page() == 0 {
        start_latest_network(app, notes);
    } else {
        with(|f| f.restart_after_lock = true);
        app.invoke_leave();
    }
}

pub(super) fn apply_nostr(app: &App, latest: crate::LockedNetwork) {
    with(|f| f.network_retry = Some(NetworkRetry::Nostr));
    let failure = |app: &App| {
        app.global::<crate::ui::Settings>().set_apply_error(tr(
            "Nostr settings could not be applied. Try again.",
            "Не удалось применить настройки Nostr. Повторите попытку.").into());
    };
    let Some(client) = client() else {
        failure(app);
        return;
    };
    app.set_busy(true);
    spawn(app, move || {
        let enabled = !latest.configuration.policy.nostr_off;
        let route = latest.configuration.relay.as_ref().map(|prefs| prefs.to_value());
        let receipt = client.call("host.nostr", json!({ "enabled": enabled, "route_settings": route }), SLOW);
        let configuration = latest.configuration.clone();
        drop(latest);
        (receipt, configuration)
    }, move |app, (receipt, requested)| {
        app.set_busy(false);
        let enabled = !requested.policy.nostr_off;
        let applied = receipt.ok().is_some_and(|transport| {
            let available = transport.get("available").and_then(Value::as_bool);
            available.is_some()
                && transport.get("configured").and_then(Value::as_bool) == Some(enabled && available == Some(true))
                && (!enabled || available == Some(false) || if connection::managed() {
                    relay_preferences_ack(&transport, requested.relay.as_ref())
                } else {
                    nostr_route_ack(&transport, requested.relay.as_ref())
                })
        });
        if !applied {
            failure(app);
            refresh(app);
            return;
        }
        let mut configuration = requested;
        if let Some(previous) = with(|f| f.applied_network.clone()) {
            // This RPC changes only Nostr, even if another window has
            // written newer Tor or chain preferences to disk.
            configuration.policy.tor_off = previous.policy.tor_off;
            configuration.policy.direct = previous.policy.direct;
        }
        publish_network(app, configuration);
        refresh(app);
    });
}

pub(super) fn retry_nostr(app: &App) {
    let network = with(|f| f.network_settings.clone());
    match network.read() {
        Ok(latest) => apply_nostr(app, latest),
        Err(_) => app.global::<crate::ui::Settings>().set_network_save_failed(true),
    }
}

pub(super) fn change_network(app: &App, notes: &Notes, change: NetworkChange) {
    if app.get_busy() || app.get_sheet_busy() { return; }
    let settings = app.global::<crate::ui::Settings>();
    let (key, value) = change.field();
    let network = with(|f| f.network_settings.clone());
    let latest = match network.write(key, value) {
        Ok(crate::NetworkWrite::Written(latest)) => latest,
        Ok(crate::NetworkWrite::NeedsSync) => {
            with(|f| f.network_retry = Some(if matches!(change, NetworkChange::Nostr(_)) {
                NetworkRetry::Nostr
            } else {
                NetworkRetry::Apply
            }));
            settings.set_apply_error(SharedString::new());
            settings.set_network_save_failed(true);
            return;
        }
        Err(_) => {
            with(|f| f.network_retry = Some(NetworkRetry::Save(change)));
            settings.set_apply_error(SharedString::new());
            settings.set_network_save_failed(true);
            return;
        }
    };
    settings.set_network_save_failed(false);
    if matches!(change, NetworkChange::Nostr(_)) {
        apply_nostr(app, latest);
        return;
    }
    with(|f| f.network_retry = Some(NetworkRetry::Apply));
    let configuration = &latest.configuration;
    let policy = configuration.policy;
    let tor_only = with(|f| f.applied_network.as_ref().is_some_and(|old| {
        old.policy.direct == policy.direct && old.policy.nostr_off == policy.nostr_off && old.relay == configuration.relay
    }));
    if let (NetworkChange::Tor(_), true, true, Some(client)) = (change, tor_only, matches!(app.get_page(), 1 | 4 | 5), client()) {
        app.set_busy(true);
        let notes = notes.clone();
        spawn(app, move || {
            let response = client.call("host.tor", json!({ "off": policy.tor_off }), QUICK);
            (response, latest.configuration)
        }, move |app, result| {
            app.set_busy(false);
            let (response, configuration) = result;
            match response {
                Ok(value) if value.get("off").and_then(Value::as_bool) == Some(policy.tor_off) => {
                    publish_network(app, configuration);
                    refresh(app);
                }
                // 0.4.9A: a host with a chosen route takes Tor changes only
                // through the connection window. Its refusal used to lock the
                // wallet and restart it; now the network window opens instead.
                Err(CallError::Rpc { code: -32602, .. }) => {
                    with(|f| f.network_retry = None);
                    app.global::<crate::ui::Settings>().set_apply_error(tr(
                        "Tor is switched in the Network window: choose a way there or work directly.",
                        "Tor переключается в окне «Сеть»: выберите там способ или работу напрямую.",
                    ).into());
                    app.invoke_open_tor();
                    refresh(app);
                }
                _ => switch_part(app, &notes),
            }
        });
    } else if app.get_page() == 0 {
        respawn_host(app, latest, notes.clone());
    } else {
        // A later save may occur while the old session locks. Read it again
        // after the lock, rather than launching an older saved snapshot.
        drop(latest);
        switch_part(app, notes);
    }
}



/// After a lock: the start that a switched part was waiting for, if any.
pub(super) fn restart_if_switched(app: &App) -> bool {
    let Some(notes) = with(|f| if std::mem::take(&mut f.restart_after_lock) { f.notes.clone() } else { None }) else {
        return false;
    };
    app.set_login_error(SharedString::new());
    start_latest_network(app, &notes);
    true
}

pub(super) fn finish_output_rescan(app: &App, answer: Option<&Value>) {
    app.set_search_submitting(false);
    if answer.and_then(|v| v.get("state")).and_then(Value::as_str) == Some("reading") {
        app.set_search_active(true);
        app.set_search_feedback(SharedString::new());
    } else {
        app.set_search_feedback(tr("The wallet service did not confirm the scan request.", "Служба кошелька не подтвердила запрос на поиск.").into());
    }
}

pub(super) fn save_relay_preferences(dir: &Path, pref: &crate::relay_preferences::RelayPreferences) -> std::io::Result<()> {
    let path = dir.join(crate::relay_preferences::FILE_NAME);
    crate::sync_settings_directory(&crate::replace_settings(&path, &pref.to_value().to_string())?)
}

pub(super) fn show_active_relay(app: &App, choice: Option<&crate::relay_preferences::RelayPreferences>) {
    let settings = app.global::<crate::ui::Settings>();
    if let Some(direct) = connection::direct() {
        settings.set_chat_proxy("".into());
        settings.set_direct_chat(direct && choice.is_some());
        settings.set_payments_without_tor(direct && choice.is_some());
        return;
    }
    settings.set_chat_proxy(choice.map_or("", |pref| pref.socks_proxy.as_str()).into());
    settings.set_direct_chat(choice.is_some_and(|pref| pref.direct_chat));
    settings.set_payments_without_tor(choice.is_some_and(|pref| pref.payments_without_tor));
}

pub(super) fn load_relay_editor(app: &App, choice: Option<&crate::relay_preferences::RelayPreferences>) {
    let settings = app.global::<crate::ui::Settings>();
    let defaults = crate::relay_preferences::RelayPreferences::default();
    let pref = choice.unwrap_or(&defaults);
    settings.set_draft_payment_relay(pref.relay.replace('\n', ", ").into());
    settings.set_draft_chat_relay(pref.chat_relay.replace('\n', ", ").into());
    settings.set_draft_chat_proxy(pref.socks_proxy.as_str().into());
    settings.set_draft_direct_chat(pref.direct_chat);
    settings.set_draft_payments_without_tor(pref.payments_without_tor);
    settings.set_relay_error(if choice.is_some() {
        SharedString::new()
    } else {
        tr("Relay settings could not be read. Check the address and save again.",
            "Не удалось прочитать настройки релея. Проверьте адрес и сохраните ещё раз.").into()
    });
}

pub(super) fn merge_relay_preferences(
    baseline: Option<&crate::relay_preferences::RelayPreferences>,
    current: Option<&crate::relay_preferences::RelayPreferences>,
    draft: crate::relay_preferences::RelayPreferences,
) -> Option<crate::relay_preferences::RelayPreferences> {
    if baseline == current || current == Some(&draft) {
        return Some(draft);
    }
    let (baseline, current) = (baseline?, current?);
    if &draft == baseline {
        return Some(current.clone());
    }
    let mut address_edit = baseline.clone();
    address_edit.relay.clone_from(&draft.relay);
    address_edit.chat_relay.clone_from(&draft.chat_relay);
    // A relay list edit may adopt a newer Tor-only route. An unseen direct
    // route or proxy must be reviewed together with the new destination.
    if draft != address_edit || current.direct_chat || !current.socks_proxy.is_empty()
    {
        return None;
    }
    let merge = |original: &str, saved: &str, edited: String| {
        if original == edited {
            Some(saved.to_owned())
        } else if original == saved || saved == edited {
            Some(edited)
        } else {
            None
        }
    };
    let mut merged = current.clone();
    merged.relay = merge(&baseline.relay, &current.relay, draft.relay)?;
    merged.chat_relay = merge(&baseline.chat_relay, &current.chat_relay, draft.chat_relay)?;
    Some(merged)
}

#[test]
pub(super) fn address_edits_keep_current_tor_and_never_adopt_an_unseen_non_tor_route() -> std::io::Result<()> {
    use crate::relay_preferences::RelayPreferences;
    let base = RelayPreferences::with_payments(true, "wss://a.example", "", true)?;
    let revoked = RelayPreferences::new(false, "wss://a.example")?;
    let draft = RelayPreferences::with_payments(true, "wss://b.example", "", true)?;
    let expected = RelayPreferences::new(false, "wss://b.example")?;
    assert_eq!(merge_relay_preferences(Some(&base), Some(&revoked), draft.clone()), Some(expected));
    let other_address = RelayPreferences::new(false, "wss://c.example")?;
    assert!(merge_relay_preferences(Some(&base), Some(&other_address), draft.clone()).is_none());
    let proxy = RelayPreferences::with_proxy(false, "wss://a.example", "127.0.0.1:9050")?;
    assert!(merge_relay_preferences(Some(&base), Some(&proxy), draft).is_none());
    assert_eq!(merge_relay_preferences(Some(&base), Some(&revoked), base.clone()), Some(revoked));
    Ok(())
}

#[test]
pub(super) fn two_windows_can_edit_separate_relay_lists_on_tor() -> std::io::Result<()> {
    use crate::relay_preferences::RelayPreferences;
    let original = RelayPreferences::with_lists(false, "wss://pay.example", "wss://chat.example", "", false)?;
    let first = RelayPreferences::with_lists(false, "wss://pay2.example", &original.chat_relay, "", false)?;
    let second = RelayPreferences::with_lists(false, &original.relay, "wss://chat2.example", "", false)?;
    let merged = RelayPreferences::with_lists(false, &first.relay, &second.chat_relay, "", false)?;
    assert_eq!(merge_relay_preferences(Some(&original), Some(&first), second), Some(merged));
    let conflicting = RelayPreferences::with_lists(false, "wss://pay3.example", &original.chat_relay, "", false)?;
    assert_eq!(merge_relay_preferences(Some(&original), Some(&first), conflicting), None);
    Ok(())
}

pub(super) fn wire_relay_route(app: &App) {
    use crate::relay_preferences::RelayPreferences;
    let settings = app.global::<crate::ui::Settings>();
    let Some(dir) = own_dir() else { return };
    let weak = app.as_weak();
    let editor_dir = dir.clone();
    settings.on_load_relay_route(move || {
        let Some(app) = weak.upgrade() else { return SharedString::new() };
        // Opening an editor takes a read-only baseline from the atomically
        // replaced file. Save compares that baseline while holding ui.lock.
        let relay = RelayPreferences::load(&editor_dir).ok();
        load_relay_editor(&app, relay.as_ref());
        relay.as_ref().map_or(Value::Null, RelayPreferences::to_value).to_string().into()
    });
    let weak = app.as_weak();
    settings.on_save_relay_route(move |base, chat_relay, payment_relay, direct_chat, use_proxy, proxy, payments| {
        let Some(app) = weak.upgrade() else { return false };
        let settings = app.global::<crate::ui::Settings>();
        if app.get_busy() || matches!(with(|f| f.network_retry), Some(NetworkRetry::Save(_))) {
            settings.set_relay_error(tr("Wait for the current operation to finish.", "Дождитесь завершения текущей операции.").into());
            return false;
        }
        let base = serde_json::from_str::<Value>(base.as_str()).ok();
        let baseline = match base {
            Some(Value::Null) => None,
            Some(value) => match RelayPreferences::from_value(&value) {
                Ok(pref) => Some(pref),
                Err(_) => return false,
            },
            None => return false,
        };
        let endpoint = proxy.trim();
        let preference = if use_proxy && endpoint.is_empty() {
            None
        } else {
            RelayPreferences::with_lists(direct_chat, payment_relay.trim(), chat_relay.trim(), if use_proxy { endpoint } else { "" }, payments).ok()
        };
        let Some(draft) = preference else {
            settings.set_relay_error(tr("Check the relay list and proxy address (IP:port).", "Проверьте список релеев и адрес прокси (IP:порт).").into());
            return false;
        };
        let network = with(|f| f.network_settings.clone());
        let Ok(mut latest) = network.read() else {
            settings.set_relay_error(tr("This choice could not be saved.", "Не удалось сохранить выбор.").into());
            return false;
        };
        let current = latest.configuration.relay.as_ref();
        let Some(pref) = merge_relay_preferences(baseline.as_ref(), current, draft) else {
            settings.set_relay_error(tr(
                "Nostr settings changed in another window. Reopen the editor and try again.",
                "Настройки Nostr изменились в другом окне. Откройте редактор заново.").into());
            return false;
        };
        if current != Some(&pref) && save_relay_preferences(&dir, &pref).is_err() {
            settings.set_relay_error(tr("This choice could not be saved.", "Не удалось сохранить выбор.").into());
            return false;
        }
        latest.configuration.relay = Some(pref);
        if with(|f| f.applied_network.as_ref() != Some(&latest.configuration) || matches!(f.network_retry, Some(NetworkRetry::Nostr))) {
            apply_nostr(&app, latest);
        }
        true
    });
}

#[test]
pub(super) fn a_contact_request_opts_into_automatic_finalization_only_for_this_send() {
    assert_eq!(contact_send_params(42, "contact", false), json!({"amount":"42","deliver_to":"contact"}));
    assert_eq!(contact_send_params(42, "contact", true), json!({"amount":"42","deliver_to":"contact","auto_finalize":true}));
    assert!(contact_send_params(43, "contact", false).get("auto_finalize").is_none());
}

#[test]
pub(super) fn relay_consent_and_revocation_survive_reopening() -> crate::checked::TestResult {
    use crate::checked::Checked;
    use crate::relay_preferences::{RelayPreferences, FILE_NAME};
    let folder = tempfile::tempdir().checked()?;
    let path = folder.path();
    assert_eq!(RelayPreferences::load(path).checked()?, RelayPreferences::default());
    for approved in [
        RelayPreferences::new(true, "wss://relay.example/chat").checked()?,
        RelayPreferences::with_payments(true, "wss://relay.example/chat", "", true).checked()?,
        RelayPreferences::with_payments(false, "", "127.0.0.1:1080", true).checked()?,
        RelayPreferences::with_proxy(false, "wss://one.example,wss://two.example", "127.0.0.1:1080").checked()?,
    ] {
        save_relay_preferences(path, &approved).checked()?;
        assert_eq!(RelayPreferences::load(path).checked()?, approved);
    }
    save_relay_preferences(path, &RelayPreferences::default()).checked()?;
    assert_eq!(RelayPreferences::load(path).checked()?, RelayPreferences::default());
    std::fs::write(path.join(FILE_NAME), br#"{"direct_chat":"true","relay":""}"#).checked()?;
    assert!(RelayPreferences::load(path).is_err());
    Ok(())
}
