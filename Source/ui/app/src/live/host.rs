//! Starting `fly-paycore-host` and the Tor it needs.

use super::*;

fn chain_notice(note: &HostNote) -> bool {
    note.data.get("method").and_then(Value::as_str) == Some("paycore.event")
        && note.data.pointer("/params/source").and_then(Value::as_str) == Some("chain")
}

// Only the newest chain wakeup matters. Keep the bounded queue available
// for approvals and messages even during a sustained catch-up.
fn enqueue(notes: &Notes, value: Value) {
    crate::system_notice::heard(&value);
    let Ok(mut q) = notes.lock() else { return };
    let note = HostNote::from(value);
    if chain_notice(&note) || q.len() >= MAX_NOTES {
        if let Some(i) = q.iter().position(chain_notice) {
            q.remove(i);
        }
    }
    if q.len() < MAX_NOTES {
        q.push_back(note);
    }
}

pub(super) fn chain_settled(notes: &Notes, now: Instant) -> bool {
    notes.try_lock().is_ok_and(|q| q.iter().rev().any(|note| {
        note.in_opening && chain_notice(note)
            && now.saturating_duration_since(note.received) >= Duration::from_millis(250)
    }))
}

/// The name of the local socket the Android service listens on.
#[cfg(target_os = "android")]
pub const SERVICE_SOCKET: &str = match option_env!("GRINSIGHT_XT_SOCKET") {
    Some(package_socket) => package_socket,
    None => "org.grinsight.fly.core",
};

/// The wallet process: on Android the one the app's service keeps (the
/// window only connects; the service may still be starting it), elsewhere
/// a child of this window.
pub(super) fn open_host(program: &Path, args: &[String], notes: Notes) -> Result<Host, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (program, args);
        let mut last = String::new();
        for _ in 0..75 {
            let queue = notes.clone();
            let on_note: Box<dyn Fn(Value) + Send> = Box::new(move |note| enqueue(&queue, note));
            match Host::connect_service(SERVICE_SOCKET, on_note) {
                Ok(host) => return Ok(host),
                Err(e) => last = e.to_string(),
            }
            crate::clock::sleep(Duration::from_millis(200));
        }
        Err(last)
    }
    #[cfg(not(target_os = "android"))]
    spawn_host(program, args, notes)
}

/// The arguments of the wallet process with the file of Tor bridges
/// named: next to the profile folder, whether it is there yet or not.
#[cfg(any(not(target_os = "android"), test, feature = "qa-tools"))]
pub(crate) fn with_tor_bridges(args: &[String]) -> Vec<String> {
    let mut all = args.to_vec();
    if all.iter().any(|a| a == "--tor-bridges") {
        return all;
    }
    let profile = all.iter().position(|a| a == "--profile").and_then(|i| all.get(i.saturating_add(1))).map(std::path::PathBuf::from);
    if let Some(file) = profile.as_deref().and_then(crate::tor::file) {
        all.push("--tor-bridges".into());
        all.push(file.to_string_lossy().into_owned());
    }
    all
}

/// Whether the program for Tor bridges stands where the processes that use
/// Tor look for it: next to their own programs.
pub(super) fn tor_program_present(args: &[String]) -> bool {
    let name = if cfg!(target_os = "android") {
        "liblyrebird.so".to_string()
    } else {
        format!("lyrebird{}", std::env::consts::EXE_SUFFIX)
    };
    ["--onion", "--transport", "--chain"].iter().any(|flag| {
        let program = args.iter().position(|a| a == flag).and_then(|i| args.get(i.saturating_add(1)));
        program.and_then(|p| Path::new(p).parent().map(|dir| dir.join(&name))).is_some_and(|p| p.is_file())
    })
}

/// Whether the wallet process takes small outputs along with payments
/// now, as it says itself (K196). For the scenario.
#[cfg(any(test, feature = "qa-tools"))]
pub(crate) fn gather_at_host() -> Option<bool> {
    client()?.call("paycore.history", json!({"paged":true}), QUICK).ok()?.get("gather")?.as_bool()
}

pub(super) fn tor_file() -> Option<std::path::PathBuf> {
    with(|f| f.profile.as_deref().and_then(crate::tor::file))
}

/// The words for how Tor is reached, on the login screen.
pub(crate) fn tor_way(app: &App) {
    use crate::tor::Mode;
    let (mode, own) = connection::bridge_editor_choice();
    let words = match mode {
        Mode::Direct if connection::managed() => tr("Tor without bridges", "Tor без мостов").to_string(),
        Mode::Direct => tr("Directly · bridges are for where Tor is blocked", "Напрямую · мосты нужны там, где Tor блокируют").to_string(),
        Mode::Obfs4 => {
            let count = connection::selected_tor().map_or_else(|| crate::tor::built_in("obfs4").len(),
                |(_, recipe)| crate::tor::bridge_lines(&recipe).count());
            fill(tr("Through {} built-in obfs4 bridges", "Через встроенные мосты obfs4: {}"), &[&count.to_string()])
        }
        // Snowflake is slow, and the owner is told before waiting for it
        Mode::Snowflake => tr("Through Snowflake · slower: Nostr can take up to 5 min", "Через Snowflake · медленнее: Nostr до 5 мин").to_string(),
        Mode::Own => fill(tr("Through your own bridges: {}", "Через свои мосты: {}"), &[&own.lines().count().to_string()]),
        Mode::WebTunnel => "WebTunnel".to_string(),
        Mode::Meek => tr("Through meek · very slow", "Через meek · очень медленно").to_string(),
    };
    app.global::<crate::ui::Lamps>().set_tor_way(words.into());
}

pub(super) fn own_error_words(e: crate::tor::OwnError) -> String {
    use crate::tor::OwnError;
    match e {
        OwnError::Empty => tr("No bridge lines: paste at least one", "Нет строк мостов: вставьте хотя бы одну").to_string(),
        OwnError::TooMany => fill(tr("Too many bridges: {} at most", "Слишком много мостов: не больше {}"), &[&crate::tor::MAX_LINES.to_string()]),
        OwnError::ListTooLong => tr("The bridge list is too long. Use fewer bridges.", "Список слишком длинный. Оставьте меньше мостов.").to_string(),
        OwnError::TooLong(n) => fill(tr("Line {} is too long for a bridge line", "Строка {} слишком длинная для строки моста"), &[&n.to_string()]),
        OwnError::NotABridge(n) => fill(
            tr("Line {} is not a bridge line: it should read like obfs4 203.0.113.7:443 <40 hex digits> cert=…", "Строка {} — не строка моста: она выглядит как obfs4 203.0.113.7:443 <40 шестнадцатеричных знаков> cert=…"),
            &[&n.to_string()],
        ),
        OwnError::NotWebTunnel(n) => fill(
            tr("Line {}: paste a complete WebTunnel bridge with its HTTPS URL.", "Строка {}: вставьте мост WebTunnel целиком, включая HTTPS-адрес."),
            &[&n.to_string()],
        ),
    }
}

pub(super) fn wire_tor(app: &App) {
    tor_way(app);
    let weak = app.as_weak();
    app.on_open_tor(move || {
        let Some(app) = weak.upgrade() else { return };
        let (mode, mut own) = connection::bridge_editor_choice();
        connection::prepare_bridges(&app, mode, &mut own);
        app.set_tor_mode(mode.index());
        app.set_tor_own_text(own.into());
        app.set_tor_program(with(|f| f.tor_program));
        app.set_sheet_error(SharedString::new());
        app.set_security_note(SharedString::new());
        app.set_sheet(12);
    });
    let weak = app.as_weak();
    app.on_save_tor(move |mode, own| {
        let Some(app) = weak.upgrade() else { return };
        app.set_security_note(SharedString::new());
        let (Some(path), Some(mode)) = (tor_file(), crate::tor::Mode::of(mode)) else {
            return app.set_sheet_error(tr("No profile folder", "Нет папки профиля").into());
        };
        if connection::managed() {
            // An explicit check with no WebTunnel lines uses start_next's
            // cache/fetch path. A nonempty draft must always pass validation.
            if mode != crate::tor::Mode::WebTunnel || !own.trim().is_empty() {
                if let Err(error) = crate::tor::file_text(mode, &own) {
                    return app.set_sheet_error(own_error_words(error).into());
                }
            } else if app.global::<crate::ui::ConnectionCheck>().get_webtunnel_busy() {
                return;
            }
            if connection::manual_tor(&app, mode, &own) {
                app.set_sheet(0);
                return;
            }
        }
        match crate::tor::save(&path, mode, &own) {
            Err(_) => app.set_sheet_error(tr("The file could not be written", "Файл не записался").into()),
            Ok(Err(e)) => app.set_sheet_error(own_error_words(e).into()),
            Ok(Ok(())) => {
                connection::stop(&app);
                tor_way(&app);
                app.set_sheet_error(SharedString::new());
                app.set_security_note(tr("Saved. It is used from the next unlock.", "Сохранено. Действует со следующего входа.").into());
            }
        }
    });
}

#[cfg(any(not(target_os = "android"), test, feature = "qa-tools"))]
pub(super) fn spawn_host(program: &Path, args: &[String], notes: Notes) -> Result<Host, String> {
    let args = &with_tor_bridges(args);
    Host::spawn(
        program,
        args,
        Box::new(move |note| enqueue(&notes, note)),
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
#[test]
fn catch_up_keeps_one_wakeup_and_never_displaces_payment_notes() -> Result<(), &'static str> {
    let q = Notes::default();
    let note = |source, n| json!({"method":"paycore.event","params":{"source":source,"event":{"n":n}}});
    let start = crate::clock::now();
    for i in 0..200 {
        enqueue(&q, note("chain", i));
    }
    assert!(!chain_settled(&q, start));
    let later = crate::clock::now() + Duration::from_secs(1);
    assert!(chain_settled(&q, later));
    {
        let mut queue = q.lock().map_err(|_| "queue")?;
        assert_eq!(queue.len(), 1);
        let last = queue.back_mut().ok_or("missing chain notice")?;
        assert_eq!(last.data.pointer("/params/event/n"), Some(&json!(199)));
        last.in_opening = false;
    }
    assert!(!chain_settled(&q, later));
    for i in 0..MAX_NOTES {
        enqueue(&q, note("events", i));
    }
    enqueue(&q, note("chain", 0));
    let queue = q.lock().map_err(|_| "queue")?;
    assert_eq!(queue.len(), MAX_NOTES);
    assert!(queue.iter().all(|n| !chain_notice(n)));
    Ok(())
}
