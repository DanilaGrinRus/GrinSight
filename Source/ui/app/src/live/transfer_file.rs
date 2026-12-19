//! Export one sealed profile. User data is collected and written only by the host.
use super::*;
use std::path::PathBuf;

const SHEET: i32 = 28;
const NAME: &str = "grinsight-profile.gst";
const OVERHEAD: u64 = 62 + 16;
const LIMIT: u64 = (64 << 20) + OVERHEAD;

fn open(app: &App) -> bool {
    app.get_sheet() == SHEET && matches!(app.get_page(), 1 | 4 | 5)
}

fn password_note() -> &'static str {
    tr("Use a different password for the file. At least 12 characters, up to 512 bytes in UTF-8.",
       "Пароль файла должен отличаться от пароля кошелька. Минимум 12 символов, максимум 512 байт в UTF-8.")
}

fn validate(wallet: &str, first: &str, second: &str) -> Result<(), &'static str> {
    if wallet.is_empty() {
        return Err(tr("Enter a password", "Введите пароль"));
    }
    if first.len() > 512 || first == wallet {
        return Err(password_note());
    }
    if let Some(note) = password_problem(first, second, false) {
        return Err(note);
    }
    Ok(())
}

fn path_note() -> &'static str {
    tr("Choose a new local .gst file outside the wallet folders. Existing files are not replaced.",
       "Выберите новый локальный файл .gst вне папок кошелька. Существующие файлы не заменяются.")
}

fn write_note() -> &'static str {
    tr("The file could not be written", "Файл не удалось записать")
}

fn unconfirmed() -> &'static str {
    tr("Could not confirm the transfer file was saved. Check the destination before trying again.",
       "Сохранение файла переноса не подтверждено. Проверьте выбранную папку перед новой попыткой.")
}

// Restrict diagnostics to the host's public operation ids and section names.
// Never render an arbitrary RPC error, a local path or text from a service.
fn detail<'a>(kind: &str, reason: &'a str) -> Option<&'a str> {
    match kind {
        "transfer_limit" if matches!(reason,
            "header" | "wallet" | "automatic" | "glaux" | "board" | "exchange" | "settings"
        ) => Some(reason),
        "transfer_pending" if reason.len() <= 2000 => {
            let (area, ids) = reason.split_once(':')?;
            if area == "order" {
                return (ids.bytes().all(|b| b.is_ascii_digit()) && ids.parse::<u64>().is_ok()).then_some(reason);
            }
            let status = matches!(reason, "mail:active" | "mail:queue" | "board:active" | "board:backup"
                | "exchange:order" | "exchange:active" | "exchange:movement");
            (status || ids.split(',').all(|id| {
                matches!((area, id.len()), ("payment", 32 | 64) | ("exchange", 32) | ("board" | "mail", 64))
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
            })).then_some(reason)
        }
        _ => None,
    }
}

fn refusal(err: &CallError) -> String {
    let CallError::Rpc { name, message, .. } = err else { return unconfirmed().into() };
    let note = match name.as_str() {
        "transfer_password" => password_note(),
        "transfer_path" => path_note(),
        "transfer_write" => write_note(),
        "transfer_invalid" => tr("The wallet could not verify all profile data. No file was saved.",
                                 "Проверить все данные профиля не удалось. Файл не сохранён."),
        "transfer_limit" => tr("The profile exceeds the 64 MiB limit. No file was saved.",
                               "Профиль превышает лимит в 64 МиБ. Файл не сохранён."),
        "transfer_pending" => tr("Resolve the pending operation before saving the profile.",
                                 "Завершите незаконченные операции перед сохранением профиля."),
        _ => return say(err),
    };
    match detail(name, message) {
        Some(why) => {
            let (kind, id) = why.split_once(':').unwrap_or((why, ""));
            let label = match (kind, id) {
                ("payment" | "automatic", _) => tr("Payment", "Платёж"),
                ("mail" | "glaux", _) => "GlauxMail",
                ("board", _) => tr("Board", "Доска объявлений"),
                ("order", _) | ("exchange", "order") => tr("Order in progress", "Идёт исполнение заявки"),
                ("exchange", _) => tr("Exchange", "Биржа"),
                ("wallet", _) => tr("Wallet", "Кошелёк"),
                _ => why,
            };
            if matches!(id, "" | "active" | "order" | "queue" | "movement" | "backup") {
                format!("{note}\n{label}")
            } else {
                format!("{note}\n{label} · {id}")
            }
        }
        None => note.into(),
    }
}

fn confirmed(reply: &Value) -> Option<u64> {
    reply.get("bytes")?.as_u64().filter(|&size| size > OVERHEAD && size <= LIMIT)
}

#[cfg(not(target_os = "android"))]
fn choose() -> crate::export::Choice {
    use crate::export::{self, Choice};
    if let Some(dir) = export::fixed_folder() {
        return Choice::Path(dir.join(NAME));
    }
    export::choose(&export::Export {
        bytes: Vec::new(), name: NAME, ending: "gst",
        #[cfg(test)]
        mime: "application/octet-stream",
        #[cfg(windows)]
        kind_words: "GrinSight",
    })
}

#[cfg(not(target_os = "android"))]
fn chosen(app: &App, choice: crate::export::Choice) {
    use crate::export::Choice;
    if !open(app) { return; }
    app.set_sheet_busy(false);
    match choice {
        Choice::Cancelled => return,
        Choice::Path(mut path) => {
            if path.extension().is_none() { path.set_extension("gst"); }
            if let Some(text) = path.to_str() {
                app.set_transfer_path(text.into());
                return;
            }
        }
        Choice::Unavailable => {}
    }
    app.set_sheet_error(path_note().into());
}

#[cfg(target_os = "android")]
type Saved = tempfile::TempDir;
#[cfg(not(target_os = "android"))]
type Saved = ();

// A fresh private directory owns the Android staging file until the system
// picker takes over. An expired wallet session drops it without opening a picker.
fn save(client: &Client, folder_or_file: PathBuf, wallet: &str, first: &str, second: &str) -> Result<Saved, String> {
    #[cfg(target_os = "android")]
    let staged = tempfile::Builder::new().prefix("transfer-").tempdir_in(folder_or_file)
        .map_err(|_| write_note().to_owned())?;
    #[cfg(target_os = "android")]
    let file = staged.path().join(NAME);
    #[cfg(not(target_os = "android"))]
    let file = folder_or_file;
    if !file.is_absolute() || !file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gst")) {
        return Err(path_note().into());
    }
    let path = file.to_str().ok_or_else(|| path_note().to_owned())?;
    let reply = client.call_secrets("host.profile.export_transfer", json!({"path":path}),
        &[("password", wallet), ("new_password", first), ("repeat_password", second)], SLOW)
        .map_err(|err| refusal(&err))?;
    let _size = confirmed(&reply).ok_or_else(|| unconfirmed().to_owned())?;
    #[cfg(target_os = "android")]
    {
        use std::io::Read;
        let mut magic = [0; 16];
        if !file.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == _size)
            || std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut magic)).is_err()
            || &magic != b"GrinSight-Move-1" {
            return Err(write_note().into());
        }
        Ok(staged)
    }
    #[cfg(not(target_os = "android"))]
    Ok(())
}

fn success(app: &App) {
    app.set_transfer_path(SharedString::new());
    app.set_security_note(tr("Transfer file saved. Keep its password separate.",
                             "Файл переноса сохранён. Храните пароль отдельно.").into());
}

#[cfg(target_os = "android")]
pub(super) fn picked(app: &App, word: &str) -> bool {
    if !with(|flow| std::mem::take(&mut flow.android_transfer)) { return false; }
    if open(app) {
        app.set_sheet_busy(false);
        match word {
            "saved" => success(app),
            "cancelled" => {}
            _ => app.set_sheet_error(write_note().into()),
        }
    }
    true
}

pub(super) fn wire(app: &App) {
    app.set_transfer_system_picker(cfg!(target_os = "android"));
    #[cfg(not(target_os = "android"))]
    {
        let weak = app.as_weak();
        app.on_choose_transfer_path(move || {
            let Some(app) = weak.upgrade() else { return };
            if !open(&app) || app.get_sheet_busy() { return; }
            app.set_sheet_error(SharedString::new());
            app.set_security_note(SharedString::new());
            app.set_sheet_busy(true);
            if crate::export::ON_MAIN_THREAD || crate::export::fixed_folder().is_some() {
                chosen(&app, choose());
            } else {
                spawn(&app, choose, chosen);
            }
        });
    }
    let weak = app.as_weak();
    app.on_save_transfer_file(move |old, first, second, path| {
        let Some(app) = weak.upgrade() else { return };
        if !open(&app) || app.get_sheet_busy() { return; }
        app.set_security_note(SharedString::new());
        app.set_sheet_error(SharedString::new());
        if let Err(note) = validate(&old, &first, &second) {
            return app.set_sheet_error(note.into());
        }
        let Some(client) = client() else { return app.set_sheet_error(say(&CallError::Gone).into()) };
        #[cfg(not(target_os = "android"))]
        let target = PathBuf::from(path.as_str());
        #[cfg(target_os = "android")]
        let Some(target) = crate::export_android::private_files().filter(|_| path.is_empty()) else {
            return app.set_sheet_error(write_note().into());
        };
        let wallet = Zeroizing::new(old.to_string());
        let first = Zeroizing::new(first.to_string());
        let second = Zeroizing::new(second.to_string());
        app.set_sheet_busy(true);
        spawn(&app, move || save(&client, target, &wallet, &first, &second), |app, result| {
            if !open(app) { return; }
            match result {
                Err(note) => app.set_sheet_error(note.into()),
                #[cfg(not(target_os = "android"))]
                Ok(()) => success(app),
                #[cfg(target_os = "android")]
                Ok(dir) => {
                    if crate::export_android::request_transfer(&dir.path().join(NAME)) {
                        with(|flow| flow.android_transfer = true);
                        return;
                    }
                    app.set_sheet_error(write_note().into());
                }
            }
            app.set_sheet_busy(false);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_os = "android"))]
    #[ignore = "requires a locally compiled isolated test host"]
    fn transfer_file_with_test_host_and_trace() -> Result<(), Box<dyn std::error::Error>> {
        // Give both processes fresh log sinks without changing the environment
        // of the parent test process or looking at any existing log directory.
        let program = std::env::var_os("GRINSIGHT_TEST_HOST").ok_or("missing isolated host")?;
        let temp = tempfile::tempdir()?;
        if std::env::var_os("GS_TRANSFER_TEST_TRACE").is_none() {
            let result = std::process::Command::new(std::env::current_exe()?)
                .args(["--ignored", "transfer_file_with_test_host_and_trace", "--test-threads=1"])
                .env("GS_TRANSFER_TEST_TRACE", "1")
                .env("GRINSIGHT_LOG", "ui=trace,host=trace")
                .env("GRINSIGHT_LOG_DIR", temp.path())
                .status()?;
            assert!(result.success());
            return Ok(());
        }
        let exe = temp.path().join(std::path::Path::new(&program).file_name().ok_or("host")?);
        std::fs::copy(&program, &exe)?;
        let args = ["--profile".to_owned(), temp.path().join("profile").display().to_string(),
            "--guard-dir".to_owned(), temp.path().join("guard").display().to_string()];
        let host = Host::spawn(&exe, &args, Box::new(|_| {}))?;
        let client = host.client();
        let owner = "isolated owner fixture";
        let password = "separate transfer fixture";
        let mut profile = client.call_secret("host.profile.create", json!({"network":"test"}),
            "password", owner, SLOW).map_err(|_| "create")?;
        let Some(Value::String(words)) = profile.get_mut("mnemonic").map(Value::take) else {
            return Err("missing test words".into());
        };
        let words = Zeroizing::new(words);
        client.call_secret("host.unlock", json!({}), "password", owner, SLOW).map_err(|_| "unlock")?;
        client.call("paycore.identity.create", json!({}), SLOW).map_err(|_| "identity")?;
        let name = "trace-canary.gst";
        let destination = temp.path().join(name);
        save(&client, destination.clone(), owner, password, password)?;
        let file = std::fs::read(&destination)?;
        assert!(file.starts_with(b"GrinSight-Move-1\x01\x02"));
        assert!(save(&client, destination.clone(), owner, password, password).is_err());
        assert!(std::fs::read(destination)? == file);
        let folder = std::env::var_os("GRINSIGHT_LOG_DIR").ok_or("no trace folder")?;
        let mut checked = 0;
        for entry in std::fs::read_dir(folder)? {
            let log = std::fs::read_to_string(entry?.path())?;
            assert!(log.contains("host.profile.export_transfer ok"));
            assert!(log.contains("host.profile.export_transfer refused"));
            for marker in [owner, password, words.as_str(), name] {
                assert!(!log.contains(marker));
            }
            checked += 1;
        }
        assert_eq!(checked, 2);
        Ok(())
    }

    #[test]
    fn transfer_file_passwords_keep_spaces_and_apply_both_limits() {
        let good = "a b c d e f ";
        assert!(validate("wallet", good, good).is_ok());
        assert!(validate("wallet", good, good.trim_end()).is_err());
        assert!(validate(good, good, good).is_err());
        assert!(validate("", good, good).is_err());
        let short = "я".repeat(11);
        assert!(validate("wallet", &short, &short).is_err());
        let exact = "я".repeat(256);
        assert!(validate("wallet", &exact, &exact).is_ok());
        let over = format!("{exact}!");
        assert!(validate("wallet", &over, &over).is_err());
    }

    #[test]
    fn transfer_file_only_accepts_a_bounded_size_and_public_diagnostics() {
        for bad in [json!({}), json!({"bytes":"123"}), json!({"bytes":OVERHEAD}),
                    json!({"bytes":LIMIT.saturating_add(1)})] {
            assert_eq!(confirmed(&bad), None);
        }
        assert_eq!(confirmed(&json!({"bytes":LIMIT})), Some(LIMIT));
        let payment = format!("payment:{},{}", "de".repeat(32), "ac".repeat(16));
        let board = format!("board:{}", "de".repeat(32));
        for reason in [payment.as_str(), board.as_str(), "exchange:order", "mail:queue"] {
            assert_eq!(detail("transfer_pending", reason), Some(reason));
        }
        assert_eq!(detail("transfer_limit", "wallet"), Some("wallet"));
        assert_eq!(detail("transfer_limit", "wallet:private"), None);
        assert_eq!(detail("transfer_pending", "password:abc"), None);
        assert_eq!(detail("transfer_pending", "payment:"), None);
        assert_eq!(detail("transfer_pending", "mail:private"), None);
        assert_eq!(detail("transfer_pending", "order:private"), None);
        assert_eq!(detail("transfer_pending", "order:42"), Some("order:42"));
        for name in ["transfer_pending", "transfer_limit", "transfer_invalid", "transfer_path", "transfer_write"] {
            let err = CallError::Rpc { name: name.into(), code: -32056, message: "mail:private\nlocal/path".into() };
            let text = refusal(&err);
            assert!(!text.is_empty() && !text.contains("private") && !text.contains("local/path"));
        }
        assert_eq!(refusal(&CallError::Timeout), unconfirmed());
    }

    #[test]
    #[cfg(windows)]
    fn transfer_file_screen_guards_secrets_and_ignores_a_late_picker() -> Result<(), Box<dyn std::error::Error>> {
        let surface = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(surface)))?;
        let app = App::new()?;
        wire(&app);
        app.set_page(1);
        app.set_sheet(SHEET);
        assert!(app.get_secret_on_screen());
        app.invoke_save_transfer_file("wallet".into(), "short".into(), "short".into(), "test.gst".into());
        assert!(!app.get_sheet_error().is_empty());
        assert!(!app.get_sheet_busy());
        chosen(&app, crate::export::Choice::Path(PathBuf::from("fixture")));
        assert_eq!(app.get_transfer_path().as_str(), "fixture.gst");
        app.set_sheet(0);
        app.set_transfer_path(SharedString::new());
        chosen(&app, crate::export::Choice::Path(PathBuf::from("late.gst")));
        assert!(app.get_transfer_path().is_empty());
        Ok(())
    }
}
