//! Select or save one public checkpoint with a native Windows dialog. Keep the picker
//! separate from the host request: a lock ends the UI session while a picker
//! is open, just as it does while waiting for any other callback.
use super::*;

mod summary;
pub(crate) use summary::{show_status, Summary};
use summary::Kind;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action { Compare = 1, Export = 2 }

#[cfg(windows)]
fn pick(action: Action, suggested_name: &str) -> Result<Option<String>, ()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    let system = std::env::var_os("SystemRoot").ok_or(())?;
    let shell = Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // The command is fixed. The filename is returned as JSON data, never
    // interpolated into a command. Hide the console, not the file dialogs.
    let output = Command::new(shell)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-STA", "-Command",
            include_str!("pick-checkpoint.ps1")])
        .env("GRINSIGHT_CHECKPOINT_ACTION", if action == Action::Export { "save" } else { "open" })
        .env("GRINSIGHT_POINT_FILENAME", suggested_name)
        .env("GRINSIGHT_POINT_TITLE", match action {
            Action::Compare => tr("Select a .gshp file or checkpoint.json", "Выберите файл .gshp или checkpoint.json"),
            Action::Export => tr("Save checkpoint to a new .gshp file", "Сохранить точку в новый файл .gshp"),
        })
        .creation_flags(0x08000000)
        .output().map_err(|_| ())?;
    if !output.status.success() { return Err(()); }
    serde_json::from_slice(&output.stdout).map_err(|_| ())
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    path: String,
    id: String,
    height: u64,
    hash: String,
    samples: u64,
}

impl Selection {
    fn read(path: String, value: &Value) -> Option<Self> {
        let digest = |name| value.get(name)?.as_str().filter(|v| v.len()==64 &&
            v.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())).map(str::to_owned);
        if value.get("kind")?.as_str()? != "extended" {
            return None;
        }
        Some(Self {path,id:digest("id")?,
            height:value.get("height")?.as_u64()?,hash:digest("hash")?,
            samples:value.get("samples")?.as_u64().filter(|s| *s > 0)?})
    }

    fn confirmation(&self) -> String {
        let prompt = tr("Comparison point at block {}. Your starting point and signing sessions stay as they are. The wallet will check that the chain passes through this block.", "Точка сверки на блоке {}. Старт и сеансы подписи сохранятся. Кошелёк проверит, что цепь проходит через этот блок.");
        fill(prompt, &[&self.height.to_string()])
    }

    fn matches_receipt(&self, value: &Value) -> bool {
        value.get("installed").and_then(Value::as_bool) == Some(true) &&
        value.get("locked").and_then(Value::as_bool) == Some(false) &&
        Self::read(self.path.clone(), value).as_ref() == Some(self)
    }
}

fn refused_comparison(out: &Result<Value, CallError>) -> &'static str {
    match out {
        Err(CallError::Rpc {name,..}) if name == "checkpoint_different_start" =>
            tr("This file uses another starting point. Update the application or use a file made by checking from the first block.", "Точка сделана от другой стартовой точки. Обновите программу или используйте файл, сделанный проверкой от первого блока."),
        Err(CallError::Rpc {name,..}) if name == "checkpoint_preview_changed" => tr(
            "The file changed after review. Choose it again.", "После проверки файл изменился. Выберите его ещё раз."),
        Err(CallError::Rpc { name, .. }) if name == "checkpoint_start_import_disabled" =>
            tr("This file provides a starting point. Choose an extension for comparison.", "Этот файл содержит стартовую точку. Для сверки выберите продолжение точки."),
        Err(CallError::Timeout | CallError::Gone) =>
            tr("Comparison result is unknown. Check Details.", "Результат сверки неизвестен. Проверьте «Подробнее»."),
        _ => tr("Comparison refused. Check the file and the open profile.", "Сверка отклонена. Проверьте файл и открытый профиль."),
    }
}

#[cfg(windows)]
fn finish(app: &App, selected: &Selection, out: Result<Value, CallError>) {
    app.set_checkpoint_file_action(0);
    let installed = out.as_ref().is_ok_and(|v| selected.matches_receipt(v));
    let notice = if installed {
        fill(tr("Comparison point saved at block {}.", "Точка сверки сохранена на блоке {}."), &[&selected.height.to_string()])
    } else {
        refused_comparison(&out).to_string()
    };
    app.set_bootstrap_feedback(notice.into());
    if client().is_some() {
        read_wallet(app, true);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ExportOutcome {
    Saved(u64, Kind),
    Cancelled,
    DialogFailed,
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
            Self::Saved(height,kind) => fill(tr("{} saved at block {}.", "«{}». Файл сохранён для блока {}."), &[kind.words(), &height.to_string()]),
            Self::Cancelled => tr("Save cancelled.", "Сохранение отменено.").into(),
            Self::DialogFailed => dialog_error().into(),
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
    app.set_checkpoint_export_success(matches!(result, ExportOutcome::Saved(_, _)));
    app.set_checkpoint_export_result(result.words().into());
}

pub(super) fn interrupt_export(app: &App) {
    if app.get_checkpoint_file_action() == Action::Export as i32 {
        finish_export(app, ExportOutcome::Interrupted);
    }
}

#[cfg(windows)]
fn comparison_picked(app: &App, picked: Result<Option<String>, ()>) {
    if app.get_sheet() != 16 { app.set_checkpoint_file_action(0); return; }
    let path = match picked {
        Ok(Some(path)) => path,
        Ok(None) => { app.set_checkpoint_file_action(0); return; }
        Err(()) => {
            app.set_checkpoint_file_action(0);
            app.set_bootstrap_feedback(dialog_error().into());
            return;
        }
    };
    let Some(host) = client() else {
        app.set_checkpoint_file_action(0);
        app.set_bootstrap_feedback(tr("Wallet service is unavailable.", "Служба кошелька недоступна.").into());
        return;
    };
    spawn(app, move || {
        let reply = host.call("host.preview_checkpoint", json!({"file_path":path}), SLOW);
        (path, reply)
    }, |app, (path, reply)| {
        if app.get_sheet() != 16 { app.set_checkpoint_file_action(0); return; }
        if let Some(selected) = reply.as_ref().ok().and_then(|v| Selection::read(path,v)) {
            app.set_checkpoint_file_action(3);
            app.set_checkpoint_preview(selected.confirmation().into());
            with(|f| f.checkpoint_preview = Some(selected));
        } else {
            app.set_checkpoint_file_action(0);
            app.set_bootstrap_feedback(refused_comparison(&reply).into());
        }
    });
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

#[cfg(windows)]
fn select(app: &App, action: Action) {
    if app.get_page() == 0 || app.get_sheet() != 16 || app.get_busy() ||
        app.get_checkpoint_file_action() != 0 || app.get_bootstrap_submitting() || app.get_search_submitting() { return; }
    if action == Action::Export && !app.get_checkpoint_can_save() { return; }
    app.set_checkpoint_file_action(action as i32);
    app.set_bootstrap_feedback(SharedString::new());
    clear_export_result(app);
    match action {
        Action::Compare => spawn(app, move || pick(Action::Compare, ""), comparison_picked),
        Action::Export => {
            let name = with(|f| suggested_name(f.testnet, f.checkpoint_export_height));
            // Closing Settings can hide the notice until reopening. Only a
            // session change prevents the selected file from reaching the host.
            spawn(app, move || export_target(pick(Action::Export, &name)),
                |app, path| export_picked(app, path, "host.export_checkpoint"));
        }
    }
}

#[cfg(not(target_os = "android"))]
fn open_retired_folder(profile: &Path, displayed: &str) -> bool {
    use std::process::{Command, Stdio};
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
    Command::new(program).arg(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().is_ok()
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
    let weak = app.as_weak();
    app.on_restore_release(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() == 0 || app.get_sheet() != 16 || app.get_busy() ||
            app.get_bootstrap_submitting() || app.get_checkpoint_file_action() != 0 { return; }
        let Some(host) = client() else { return };
        clear_export_result(&app);
        app.set_bootstrap_submitting(true);
        spawn(&app, move || host.call("host.restore_release_checkpoint", json!({}), SLOW), |app, reply| {
            app.set_bootstrap_submitting(false);
            let saved = reply.as_ref().ok().is_some_and(|v| v["release_selected"] == true && v["locked"] == true);
            app.invoke_leave();
            if saved {
                app.set_login_note(tr("Release checkpoint selected. Unlock to sync.", "Выбрана точка выпуска. Войдите для синхронизации.").into());
            } else {
                app.set_login_error(tr("Could not confirm the checkpoint change. Unlock and check Details.", "Смена точки не подтверждена. Войдите и проверьте подробности.").into());
            }
        });
    });
    let weak = app.as_weak();
    app.on_cancel_checkpoint(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_checkpoint_file_action() == 3 { app.set_checkpoint_file_action(0); }
        app.set_checkpoint_preview(SharedString::new());
        with(|f| f.checkpoint_preview = None);
    });
    #[cfg(windows)] {
        let weak = app.as_weak();
        app.on_confirm_checkpoint(move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_sheet() != 16 || app.get_checkpoint_file_action() != 3 {return;}
            let Some(selected) = with(|f| f.checkpoint_preview.take()) else { return };
            app.set_checkpoint_preview(SharedString::new());
            let Some(host) = client() else { app.set_checkpoint_file_action(0); return };
            app.set_checkpoint_file_action(1);
            let request = json!({"file_path":selected.path,"pair_id":selected.id,"expected_kind":"extended"});
            spawn(&app, move || host.call("host.install_waypoint",request,SLOW),
                move |app,reply| finish(app,&selected,reply));
        });
    }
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
        app.on_choose_comparison(move || { if let Some(app) = weak.upgrade() { select(&app, Action::Compare); } });
        let weak = app.as_weak();
        app.on_save_checkpoint(move || { if let Some(app) = weak.upgrade() { select(&app, Action::Export); } });
        let weak = app.as_weak();
        app.on_export_previous_chain_checkpoint(move || {
            let Some(app) = weak.upgrade() else { return; };
            if app.get_sheet() != 15 || !app.get_previous_chain_can_export() ||
                app.get_previous_chain_busy() || app.get_checkpoint_file_action() != 0 { return; }
            app.set_checkpoint_file_action(Action::Export as i32);
            clear_export_result(&app);
            let name = with(|f| suggested_name(f.testnet, None));
            spawn(&app, move || export_target(pick(Action::Export, &name)),
                |app, path| export_picked(app, path, "host.export_preserved_checkpoint"));
        });
    }
}

#[cfg(all(windows, test, feature = "layout-audit"))]
mod windows_acceptance;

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
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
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
        end_session();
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
    #[test]
    fn a_starting_point_cannot_be_selected_or_confirmed_as_a_waypoint() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let good = json!({"installed":true,"kind":"extended","locked":false,"height":4122000,
            "hash":"7".repeat(64),"id":"a".repeat(64),"samples":420});
        let selected = Selection::read(String::new(), &good).checked()?;
        assert!(selected.matches_receipt(&good));
        assert!(selected.confirmation().contains("4122000"));
        for (field, invalid) in [("installed", json!(false)), ("locked", json!(true)),
            ("height", json!("4122000")), ("hash", json!("123")), ("samples", json!(0)),
            ("id",json!("5".repeat(64))), ("kind",json!("sampled"))] {
            let mut bad = good.clone();
            *bad.get_mut(field).checked()? = invalid;
            assert!(!selected.matches_receipt(&bad));
            if field == "kind" {
                assert!(Selection::read(String::new(), &bad).is_none());
            }
        }
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn applying_a_comparison_point_keeps_the_session_open() -> Result<(), Box<dyn std::error::Error>> {
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let locks = std::rc::Rc::new(std::cell::Cell::new(0_u8));
        let observed = locks.clone();
        app.on_leave(move || observed.set(observed.get().saturating_add(1)));
        use crate::checked::Checked;
        let extended = json!({"installed":true,"kind":"extended","locked":false,"height":4122010,
            "hash":"8".repeat(64),"id":"b".repeat(64),"samples":420});
        let waypoint = Selection::read(String::new(), &extended).checked()?;
        finish(&app,&waypoint,Ok(extended));
        assert_eq!(locks.get(),0);
        assert!(app.get_bootstrap_feedback().contains("4122010"));
        finish(&app,&waypoint,Err(CallError::Timeout));
        assert_eq!(locks.get(),0);
        assert!(app.get_bootstrap_feedback().contains("unknown"));
        Ok(())
    }
}
