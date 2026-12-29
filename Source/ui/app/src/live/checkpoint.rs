//! The point of the chain, its state and its public file. The older preserved-chain
//! checkpoint still uses the Windows picker. Locking the wallet invalidates
//! session-specific callbacks regardless of the export mechanism.
use super::*;

mod coverage;
pub(super) mod imports;
pub(super) mod receipts;
mod summary;
pub(crate) use summary::{show_status, Summary};
#[cfg(any(windows, test))]
use summary::Kind;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action { Import = 1, Export = 2 }

#[cfg(windows)]
fn pick_json(action: Action, suggested_name: &str) -> Result<Vec<u8>, ()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    let system = std::env::var_os("SystemRoot").ok_or(())?;
    let shell = Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // The command is fixed. The filename is returned as JSON data, never
    // interpolated into a command. Hide the console, not the file dialogs.
    let output = Command::new(shell)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-STA", "-Command",
            include_str!("pick-checkpoint.ps1")])
        .env("GRINSIGHT_CHECKPOINT_ACTION", match action {
            Action::Export => "save",
            Action::Import => "point",
        })
        .env("GRINSIGHT_POINT_FILENAME", suggested_name)
        .env("GRINSIGHT_POINT_TITLE", match action {
            Action::Export => tr("Save checkpoint to a new .gshp file", "Сохранить точку в новый файл .gshp"),
            Action::Import => tr("Choose a point file .gszkr", "Выберите файл точки .gszkr"),
        })
        .creation_flags(0x08000000)
        .output().map_err(|_| ())?;
    if !output.status.success() { return Err(()); }
    Ok(output.stdout)
}

#[cfg(any(windows, test))]
fn suggested_name(testnet: Option<bool>, height: Option<u64>) -> String {
    let network = match testnet {
        Some(true) => "testnet",
        Some(false) => "mainnet",
        None => return "GrinSight.gshp".into(),
    };
    match height {
        Some(height) => format!("GrinSight-{network}-{height}.gshp"),
        None => format!("GrinSight-{network}.gshp"),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ExportOutcome {
    #[cfg(any(windows, test))]
    Saved(u64, Kind),
    Cancelled,
    #[cfg(any(windows, test))]
    DialogFailed,
    #[cfg(any(windows, test))]
    ExistingFile,
    FolderUnavailable,
    HostUnavailable,
    NoCheckpoint,
    Refused,
    Interrupted,
    Unknown,
}

impl ExportOutcome {
    fn words(&self) -> String {
        match self {
            #[cfg(any(windows, test))]
            Self::Saved(height,kind) => fill(tr("{} saved at block {}.", "«{}». Файл сохранён для блока {}."), &[kind.words(), &height.to_string()]),
            Self::Cancelled => tr("Save cancelled.", "Сохранение отменено.").into(),
            #[cfg(any(windows, test))]
            Self::DialogFailed => dialog_error().into(),
            #[cfg(any(windows, test))]
            Self::ExistingFile => tr("The file already exists. Choose a new name.", "Файл уже существует. Выберите новое имя.").into(),
            Self::FolderUnavailable => tr("Could not check the destination. Choose a writable folder.", "Не удалось проверить путь. Выберите папку, доступную для записи.").into(),
            Self::HostUnavailable => tr("Wallet service is unavailable.", "Служба кошелька недоступна.").into(),
            Self::NoCheckpoint => tr("The chain is not ready to export this checkpoint. Check Details.", "Цепь пока не готова к экспорту этой точки. Откройте «Подробнее».").into(),
            Self::Refused => tr("Could not create the file. Choose a new filename in a writable folder.",
                "Не удалось создать файл. Выберите новое имя в доступной для записи папке.").into(),
            Self::Interrupted => tr("The wallet was locked or switched. Check the chosen folder before trying again.",
                "Кошелёк заблокирован или сменился. Перед повтором проверьте выбранную папку.").into(),
            Self::Unknown => tr("Could not confirm the export. Check the chosen folder.", "Не удалось подтвердить экспорт. Проверьте выбранную папку.").into(),
        }
    }
}

#[cfg(any(windows, test))]
fn dialog_error() -> &'static str {
    tr("The Windows file dialog could not open. Try again.",
        "Не удалось открыть окно выбора файла Windows. Попробуйте ещё раз.")
}

#[cfg(any(windows, test))]
fn export_reply(out: Result<Value, CallError>) -> ExportOutcome {
    match out {
        Ok(v) if v.get("exported").and_then(Value::as_bool) == Some(true) =>
            v.get("height").and_then(Value::as_u64).zip(v.get("kind").and_then(Value::as_str).and_then(Kind::read))
                .map_or(ExportOutcome::Unknown, |(height,kind)| ExportOutcome::Saved(height,kind)),
        Err(CallError::Rpc { name, .. }) if name == "checkpoint_export_unavailable" => ExportOutcome::NoCheckpoint,
        Err(CallError::Rpc { name, .. }) if name == "checkpoint_export_refused" => ExportOutcome::Refused,
        _ => ExportOutcome::Unknown,
    }
}

#[cfg(any(windows, test))]
fn export_target(picked: Result<Option<String>, ()>) -> Result<String, ExportOutcome> {
    let path = picked.map_err(|()| ExportOutcome::DialogFailed)?.ok_or(ExportOutcome::Cancelled)?;
    // Keep this off the UI thread: the dialog can select a network path.
    // The host still writes atomically without clobbering a concurrent file.
    match std::fs::symlink_metadata(&path) {
        Ok(_) => Err(ExportOutcome::ExistingFile),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(path),
        Err(_) => Err(ExportOutcome::FolderUnavailable),
    }
}

pub(super) fn clear_export_result(app: &App) {
    app.set_checkpoint_export_result(SharedString::new());
    app.set_checkpoint_export_success(false);
}

fn finish_export(app: &App, result: ExportOutcome) {
    app.set_checkpoint_file_action(0);
    #[cfg(any(windows, test))]
    app.set_checkpoint_export_success(matches!(result, ExportOutcome::Saved(_, _)));
    #[cfg(not(any(windows, test)))]
    app.set_checkpoint_export_success(false);
    app.set_checkpoint_export_result(result.words().into());
}

pub(super) fn interrupt_export(app: &App) {
    imports::interrupt(app);
    if app.get_checkpoint_file_action() == Action::Export as i32 {
        finish_export(app, ExportOutcome::Interrupted);
    }
}

#[cfg(windows)]
fn export_picked(app: &App, picked: Result<String, ExportOutcome>, method: &'static str) {
    let path = match picked {
        Ok(path) => path,
        Err(outcome) => {
            finish_export(app, outcome);
            return;
        }
    };
    let Some(host) = client() else {
        finish_export(app, ExportOutcome::HostUnavailable);
        return;
    };
    spawn(app, move || host.call(method, json!({"file_path":path}), SLOW), |app, out| {
        finish_export(app, export_reply(out));
    });
}

#[cfg(not(target_os = "android"))]
fn open_retired_folder(profile: &Path, displayed: &str) -> bool {
    let Ok(profile) = profile.canonicalize() else { return false };
    let Ok(folder) = Path::new(displayed).canonicalize() else { return false };
    let Some(parent) = folder.parent() else { return false };
    let Some(chain) = parent.parent() else { return false };
    if chain.parent() != Some(profile.as_path())
        || parent.file_name().and_then(|name| name.to_str()) != Some("retired-points-v1")
        || !chain.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("chain-"))
        || !folder.is_dir()
    {
        return false;
    }
    open_folder(folder)
}

/// Shows an existing folder in the system's own file manager.
#[cfg(not(target_os = "android"))]
pub(super) fn open_folder(folder: std::path::PathBuf) -> bool {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    let (program, folder) = {
        let Some(system) = std::env::var_os("SystemRoot") else { return false };
        let folder = folder.to_string_lossy();
        let target = folder.strip_prefix(r"\\?\UNC\").map_or_else(
            || folder.strip_prefix(r"\\?\").unwrap_or(&folder).to_owned(),
            |unc| format!(r"\\{unc}"),
        );
        (Path::new(&system).join("explorer.exe"), std::path::PathBuf::from(target))
    };
    #[cfg(not(windows))]
    let program = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "/usr/bin/xdg-open" };
    let mut command = Command::new(program);
    // the Explorer reads a comma outside quotes as the end of the path, and Rust quotes only spaces
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut command, format!("\"{}\"", folder.display()));
    #[cfg(not(windows))]
    command.arg(folder);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().is_ok()
}

/// The file itself, chosen in its folder: another one beside it may have a
/// name that looks more like the right one.
#[cfg(not(target_os = "android"))]
pub(super) fn show_file(file: &Path) -> bool {
    use std::process::{Command, Stdio};
    let quiet = |command: &mut Command| { command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()); };
    #[cfg(windows)]
    {
        let Some(system) = std::env::var_os("SystemRoot") else { return false };
        let mut command = Command::new(Path::new(&system).join("explorer.exe"));
        let shown = file.to_string_lossy();
        std::os::windows::process::CommandExt::raw_arg(&mut command, format!("/select,\"{}\"", shown.strip_prefix(r"\\?\").unwrap_or(&shown)));
        quiet(&mut command);
        command.spawn().is_ok()
    }
    #[cfg(not(windows))]
    {
        let folder = || file.parent().is_some_and(|folder| open_folder(folder.to_owned()));
        let Ok(address) = url::Url::from_file_path(file) else { return folder() };
        let mut command = if cfg!(target_os = "macos") {
            let mut command = Command::new("/usr/bin/open");
            command.arg("-R").arg(file);
            command
        } else {
            let mut command = Command::new("dbus-send");
            command.args(["--session", "--print-reply", "--reply-timeout=5000", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems", &format!("array:string:{address}"), "string:"]);
            command
        };
        quiet(&mut command);
        command.status().is_ok_and(|status| status.success()) || folder()
    }
}

fn wire_retired_notice(app: &App) {
    #[cfg(not(target_os = "android"))]
    {
        let weak = app.as_weak();
        app.on_open_retired_point(move || {
            let Some(app) = weak.upgrade() else { return };
            let Some(profile) = with(|fields| fields.profile.clone()) else { return };
            let path = app.get_retired_point_path();
            if app.get_page() != 1 || path.is_empty() || app.get_retired_point_busy() { return; }
            let path = path.to_string();
            app.set_retired_point_busy(true);
            app.set_retired_point_error(SharedString::new());
            spawn(&app, move || open_retired_folder(&profile, &path), |app, opened| {
                app.set_retired_point_busy(false);
                if !opened {
                    app.set_retired_point_error(tr("Could not open the folder. Copy the path to open it yourself.",
                        "Не удалось открыть папку. Скопируйте путь, чтобы открыть её вручную.").into());
                }
            });
        });
    }
    let weak = app.as_weak();
    app.on_ack_retired_point(move || {
        let Some(app) = weak.upgrade() else { return };
        let path = app.get_retired_point_path();
        if app.get_page() != 1 || path.is_empty() || app.get_retired_point_busy() { return; }
        let Some(host) = client() else { return };
        let path = path.to_string();
        app.set_retired_point_busy(true);
        app.set_retired_point_error(SharedString::new());
        spawn(&app, move || host.call("paycore.chain.checkpoint_control",
            json!({"request":{"action":"ack_retired_points"}}), QUICK), move |app, out| {
            app.set_retired_point_busy(false);
            let acknowledged = out.as_ref().ok().and_then(|v| v.get("cleared")).and_then(Value::as_bool) == Some(true);
            if acknowledged {
                if app.get_retired_point_path().as_str() == path {
                    app.set_retired_point_path(SharedString::new());
                }
                with(|flow| flow.retired_point_ack = Some(path));
            } else {
                app.set_retired_point_error(tr("Could not dismiss the notice. Try again.",
                    "Не удалось закрыть сообщение. Повторите попытку.").into());
            }
        });
    });
}

pub(super) fn wire(app: &App) {
    wire_retired_notice(app);
    receipts::wire(app);
    imports::wire(app);
    let weak = app.as_weak();
    app.on_remove_waypoint(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet()!=16 || !app.get_checkpoint_has_waypoint() || app.get_bootstrap_submitting() {return;}
        let Some(host)=client() else {return;};
        app.set_bootstrap_submitting(true);
        spawn(&app,move || host.call("host.remove_waypoint",json!({}),SLOW),|app,r| {
            app.set_bootstrap_submitting(false);
            let done = r.as_ref().ok().and_then(|v| v.get("removed")).and_then(Value::as_bool)==Some(true);
            app.set_bootstrap_feedback(if done {tr("Comparison point archived.", "Точка сверки перенесена в архив.")} else {tr("Could not archive the comparison point. Check Details and try again.", "Не удалось убрать точку сверки в архив. Проверьте «Подробнее» и попробуйте снова.")}.into());
            read_wallet(app,true);
        });
    });
    let weak = app.as_weak();
    app.on_decline_transfer(move || {
        let Some(app)=weak.upgrade() else { return };
        if app.get_sheet()!=16 || !app.get_checkpoint_can_decline() || app.get_bootstrap_submitting() {return;}
        let Some(host)=client() else {return;};
        app.set_bootstrap_submitting(true);
        spawn(&app,move || host.call("host.decline_genesis_transfer",json!({}),SLOW),|app,r| {
            app.set_bootstrap_submitting(false);
            let done=r.as_ref().ok().and_then(|v| v.get("declined")).and_then(Value::as_bool)==Some(true);
            app.set_bootstrap_feedback(if done {tr("The owner chose to skip the transfer file.", "Вы отказались от создания файла для переноса.")} else {tr("Could not save this choice. Check Details and try again.", "Выбор не сохранён. Проверьте «Подробнее» и попробуйте снова.")}.into());
            read_wallet(app,true);
        });
    });
    let weak = app.as_weak();
    app.on_retry_transfer(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() != 16 || !app.get_checkpoint_can_retry() || app.get_bootstrap_submitting() {
            return;
        }
        let Some(host) = client() else { return };
        app.set_bootstrap_submitting(true);
        spawn(&app, move || host.call("paycore.chain.checkpoint_control",
            json!({"request":{"action":"retry_genesis_transfer"}}), SLOW), |app, reply| {
            app.set_bootstrap_submitting(false);
            let scheduled = reply.as_ref().ok()
                .and_then(|value| value.get("scheduled")).and_then(Value::as_bool) == Some(true);
            let feedback = if scheduled {
                tr("Retrying the transfer file.", "Повторяем подготовку файла для переноса.")
            } else {
                tr("Could not retry the transfer file. Check Details.", "Не удалось повторить подготовку файла для переноса. Откройте «Подробнее».")
            };
            app.set_bootstrap_feedback(feedback.into());
            read_wallet(app, true);
        });
    });
    app.set_checkpoint_files_available(cfg!(windows));
    #[cfg(windows)] {
        let weak = app.as_weak();
        app.on_export_previous_chain_checkpoint(move || {
            let Some(app) = weak.upgrade() else { return; };
            if app.get_sheet() != 15 || !app.get_previous_chain_can_export() ||
                app.get_previous_chain_busy() || app.get_checkpoint_file_action() != 0 { return; }
            app.set_checkpoint_file_action(Action::Export as i32);
            clear_export_result(&app);
            let name = with(|f| suggested_name(f.testnet, None));
            spawn(&app, move || export_target(pick_json(Action::Export, &name)
                .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|_| ()))),
                |app, path| export_picked(app, path, "host.export_preserved_checkpoint"));
        });
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_feedback_requires_a_saved_height_and_explains_refusals() {
        assert_eq!(export_reply(Ok(json!({"exported":true,"height":4122000,"kind":"extended"}))), ExportOutcome::Saved(4122000,Kind::Extended));
        assert_eq!(export_reply(Ok(json!({"exported":true}))), ExportOutcome::Unknown);
        assert_eq!(export_reply(Ok(json!({"exported":false,"height":4122000}))), ExportOutcome::Unknown);
        let error = |name:&str| Err(CallError::Rpc {code:-1, name:name.into(),message:String::new()});
        assert_eq!(export_reply(error("checkpoint_export_refused")), ExportOutcome::Refused);
        assert_eq!(export_reply(error("checkpoint_export_unavailable")), ExportOutcome::NoCheckpoint);
        assert_eq!(export_reply(Err(CallError::Timeout)), ExportOutcome::Unknown);
        assert_ne!(ExportOutcome::Refused.words(), ExportOutcome::NoCheckpoint.words());
    }

    #[test]
    fn checkpoint_filename_uses_the_current_verified_offer() {
        let ready = json!({"export_kind":"extended","height":4122000,"created":1234});
        let info = Summary::read(&ready);
        assert_eq!(suggested_name(Some(false),info.export_height()),"GrinSight-mainnet-4122000.gshp");
        for v in [json!({"export_kind":"extended","created":1234}),
            json!({"export_kind":"extended","height":4122000}),
            json!({"export_kind":"unverified","height":4122000,"created":1234}),
            json!({"export_kind":"extended","height":4122000,"created":1234,"export_reason":"unconfirmed"})] {
            let unavailable=Summary::read(&v);
            assert_eq!(suggested_name(Some(true),unavailable.export_height()),"GrinSight-testnet.gshp");
        }
        assert_eq!(suggested_name(None,Some(4122000)),"GrinSight.gshp");
    }

    #[test]
    fn export_picker_rejects_an_existing_file_and_reports_cancellation() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let dir = tempfile::tempdir().checked()?;
        let path = dir.path().join("checkpoint.gshp");
        let chosen = || Ok(Some(path.to_string_lossy().into_owned()));
        assert_eq!(export_target(Ok(None)), Err(ExportOutcome::Cancelled));
        assert_eq!(export_target(Err(())), Err(ExportOutcome::DialogFailed));
        assert_eq!(export_target(chosen()).checked()?.as_str(), path.to_string_lossy().as_ref());
        std::fs::write(&path, b"existing checkpoint").checked()?;
        assert_eq!(export_target(chosen()), Err(ExportOutcome::ExistingFile));
        assert_eq!(std::fs::read(&path).checked()?, b"existing checkpoint");
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn export_result_survives_closed_settings_and_discards_the_old_session_reply() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        app.set_page(1);
        app.set_sheet(0);
        for outcome in [ExportOutcome::Cancelled, ExportOutcome::DialogFailed, ExportOutcome::ExistingFile,
            ExportOutcome::FolderUnavailable] {
            let words = outcome.words();
            app.set_checkpoint_file_action(Action::Export as i32);
            export_picked(&app, Err(outcome), "host.export_checkpoint");
            assert!(!words.is_empty());
            assert_eq!(app.get_checkpoint_export_result().as_str(), words);
            assert!(!app.get_checkpoint_export_success());
            assert_eq!(app.get_checkpoint_file_action(), 0);
        }
        finish_export(&app, ExportOutcome::Saved(4122000,Kind::Sampled));
        assert!(app.get_checkpoint_export_success());
        assert!(app.get_checkpoint_export_result().contains("4122000"));
        let stale = scoped_callback(|app: &App| finish_export(app, ExportOutcome::Saved(4122001,Kind::Sampled)));
        app.set_checkpoint_file_action(Action::Export as i32);
        interrupt_export(&app);
        end_session(Some(&app));
        assert!(!app.get_checkpoint_export_success());
        assert_eq!(app.get_checkpoint_export_result().as_str(), ExportOutcome::Interrupted.words());
        finish_export(&app, ExportOutcome::Saved(4122002,Kind::Sampled));
        stale(&app);
        assert!(app.get_checkpoint_export_result().contains("4122002"));
        clear_export_result(&app);
        assert!(!app.get_checkpoint_export_success());
        assert!(app.get_checkpoint_export_result().is_empty());
        Ok(())
    }
}
