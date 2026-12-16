//! Choose public M3 + M5.1 files, then ask the current profile for explicit
//! consent. Only the host verifies a candidate and changes checkpoint policy.
use super::*;
use std::path::PathBuf;

pub(super) fn max_bytes(ext: &str) -> Option<u64> {
    match ext {
        "gsz" => Some(2_163_106),      // gpu_point::resume::MAX_POINT_BYTES
        "gskpoint" => Some(2_099_471), // kernel_verify::MAX_POINT_BYTES
        "gsk51" => Some(20 + 488 + 2 * 2_097_152),
        "gsrpoint" => Some(16 + 8 + 328 + (2 << 20) + 160 + 3 * 64 * 32 + (16 << 20)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    Cancelled,
    Picker,
    Invalid,
    Unavailable,
    Unconfirmed,
}

impl Failure {
    fn words(self) -> &'static str {
        match self {
            Self::Cancelled => tr("Import cancelled.", "Импорт отменён."),
            Self::Picker => tr("Could not open the file picker.", "Не удалось открыть выбор файлов."),
            Self::Invalid => tr(
                "Select one readable .gsz and one .gsk51 file from the same checkpoint.",
                "Выберите два доступных для чтения файла одной точки — .gsz и .gsk51.",
            ),
            Self::Unavailable => tr("Wallet service is unavailable.", "Служба кошелька недоступна."),
            Self::Unconfirmed => tr(
                "Kernel history import not confirmed. Check the active checkpoint and free space before trying again.",
                "Импорт истории ядер не подтверждён. Перед повтором проверьте активную точку и свободное место.",
            ),
        }
    }
}

struct Candidate {
    headers: PathBuf,
    history: PathBuf,
    // An Android selection consists of two private copies. Keep them alive
    // until the RPC returns or the user discards the selection.
    #[cfg(target_os = "android")]
    _folder: Option<tempfile::TempDir>,
}

impl Candidate {
    fn read(files: Vec<PathBuf>) -> Result<Self, Failure> {
        let [mut headers, mut history]: [PathBuf; 2] =
            files.try_into().map_err(|_| Failure::Invalid)?;
        if headers.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gsk51")) {
            std::mem::swap(&mut headers, &mut history);
        }
        for (file, ext) in [(&headers, "gsz"), (&history, "gsk51")] {
            let max = max_bytes(ext).ok_or(Failure::Invalid)?;
            if !file.is_absolute()
                || file.to_str().is_none()
                || !file.extension().is_some_and(|actual| actual.eq_ignore_ascii_case(ext))
                || !file
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && (1..=max).contains(&m.len()))
            {
                return Err(Failure::Invalid);
            }
        }
        Ok(Self {
            headers,
            history,
            #[cfg(target_os = "android")]
            _folder: None,
        })
    }

    fn request(&self) -> Value {
        json!({"file_path":self.headers,"kernel_path":self.history,"expected_kind":"gspair51"})
    }
}

fn confirmed(reply: Result<Value, CallError>) -> Result<u64, Failure> {
    let out = reply.map_err(|err| match err {
        CallError::Rpc { name, .. } if name == "invalid_params" => Failure::Invalid,
        CallError::Rpc { name, .. }
            if matches!(name.as_str(), "checkpoint_unavailable" | "locked") =>
        {
            Failure::Unavailable
        }
        _ => Failure::Unconfirmed,
    })?;
    if out["imported"].as_bool() != Some(true)
        || out["kind"].as_str() != Some("gspair51")
        || !out["hash"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(Failure::Unconfirmed);
    }
    out["height"]
        .as_u64()
        .filter(|height| *height > 0)
        .ok_or(Failure::Unconfirmed)
}

#[cfg(windows)]
fn choose() -> Result<Candidate, Failure> {
    let bytes = pick_json(Action::Import, "").map_err(|_| Failure::Picker)?;
    let files: Option<Vec<PathBuf>> =
        serde_json::from_slice(&bytes).map_err(|_| Failure::Picker)?;
    Candidate::read(files.ok_or(Failure::Cancelled)?)
}

#[cfg(target_os = "linux")]
fn choose() -> Result<Candidate, Failure> {
    // One path per invocation. A newline or separator in a filename can
    // never be misinterpreted as another selected document.
    let pick = |ext: &str| {
        let title = format!("GrinSight · .{ext}");
        let filter = format!("*.{ext}");
        for (program, args) in [
            (
                "/usr/bin/zenity",
                vec![
                    "--file-selection".into(),
                    format!("--title={title}"),
                    format!("--file-filter={filter}"),
                ],
            ),
            (
                "/usr/bin/kdialog",
                vec![
                    "--title".into(),
                    title,
                    "--getopenfilename".into(),
                    String::new(),
                    filter,
                ],
            ),
        ] {
            let Ok(out) = std::process::Command::new(program).args(args).output() else {
                continue;
            };
            if out.status.code() == Some(1) {
                return Err(Failure::Cancelled);
            }
            if !out.status.success() {
                continue;
            }
            let path = std::str::from_utf8(&out.stdout).map_err(|_| Failure::Invalid)?;
            return Ok(PathBuf::from(path.strip_suffix('\n').unwrap_or(path)));
        }
        Err(Failure::Picker)
    };
    Candidate::read(vec![pick("gsz")?, pick("gsk51")?])
}

thread_local! {
    static SELECTED: RefCell<Option<Candidate>> = const { RefCell::new(None) };
}

fn finish(app: &App, result: Result<u64, Failure>) {
    app.set_checkpoint_file_action(0);
    app.set_checkpoint_export_success(result.is_ok());
    let text = match result {
        Ok(height) => fill(
            tr(
                "Kernel history imported at block {}. Check synchronisation separately.",
                "История ядер загружена на блоке {}. Проверьте ход синхронизации отдельно.",
            ),
            &[&crate::sync::spaced(height)],
        ),
        Err(reason) => reason.words().into(),
    };
    app.set_checkpoint_export_result(text.into());
}

fn selected(app: &App, candidate: Result<Candidate, Failure>) {
    app.set_checkpoint_file_action(0);
    clear_export_result(app);
    match candidate {
        Ok(pair) => {
            SELECTED.with_borrow_mut(|slot| *slot = Some(pair));
            app.set_zerorisk_selected(true);
        }
        Err(reason) => finish(app, Err(reason)),
    }
}

pub(in crate::live) fn interrupt(app: &App) {
    SELECTED.with_borrow_mut(|slot| *slot = None);
    app.set_zerorisk_selected(false);
    if app.get_checkpoint_file_action() == Action::Import as i32 {
        app.set_checkpoint_file_action(0);
        clear_export_result(app);
    }
}

pub(super) fn wire(app: &App) {
    app.set_zerorisk_import(cfg!(any(
        windows,
        target_os = "linux",
        target_os = "android"
    )));
    let weak = app.as_weak();
    app.on_import_zerorisk(move |accept| {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_zerorisk_import()
            || app.get_page() != 1
            || app.get_sheet() != 15
            || app.get_previous_chain_busy()
            || app.get_checkpoint_file_action() != 0
            || app.get_testnet()
            || with(|f| f.testnet) != Some(false)
        {
            return;
        }
        clear_export_result(&app);
        if let Some(pair) = SELECTED.with_borrow_mut(Option::take) {
            app.set_zerorisk_selected(false);
            if !accept {
                return finish(&app, Err(Failure::Cancelled));
            }
            let Some(host) = client() else {
                return finish(&app, Err(Failure::Unavailable));
            };
            app.set_checkpoint_file_action(Action::Import as i32);
            spawn(
                &app,
                move || confirmed(host.call("host.import_zerorisk", pair.request(), SLOW)),
                |app, result| {
                    finish(app, result);
                    read_wallet(app, true);
                },
            );
        } else if !accept {
            app.set_checkpoint_file_action(Action::Import as i32);
            #[cfg(any(windows, target_os = "linux"))]
            spawn(&app, choose, selected);
            #[cfg(target_os = "android")]
            if !android::ask() {
                finish(&app, Err(Failure::Picker));
            }
        }
    });
}

#[cfg(target_os = "android")]
pub(in crate::live) mod android;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m51_picker_accepts_exactly_two_different_bounded_files_in_either_order(
    ) -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let m3 = dir.path().join("one.gsz");
        let m51 = dir.path().join("two.gsk51");
        let legacy = dir.path().join("legacy.gskpoint");
        for path in [&m3, &m51, &legacy] {
            std::fs::write(path, b"candidate")?;
        }
        for files in [vec![m3.clone(), m51.clone()], vec![m51.clone(), m3.clone()]] {
            let request = Candidate::read(files)
                .map_err(|_| std::io::Error::other("picker"))?
                .request();
            assert_eq!(
                request,
                json!({"file_path":m3,"kernel_path":m51,"expected_kind":"gspair51"})
            );
        }
        for files in [
            vec![],
            vec![m3.clone()],
            vec![m3.clone(), m3.clone()],
            vec![m3.clone(), legacy.clone()],
            vec![m3.clone(), m51.clone(), legacy],
        ] {
            assert!(matches!(Candidate::read(files), Err(Failure::Invalid)));
        }
        let file = std::fs::File::create(&m51)?;
        for len in [0, 4_194_813] {
            file.set_len(len)?;
            assert!(matches!(
                Candidate::read(vec![m3.clone(), m51.clone()]),
                Err(Failure::Invalid)
            ));
        }
        file.set_len(4_194_812)?;
        assert!(Candidate::read(vec![m3, m51]).is_ok());
        Ok(())
    }

    #[test]
    fn m51_candidate_cannot_claim_success_from_another_kind_or_a_partial_reply() {
        let mut reply =
            json!({"imported":true,"height":4149868,"kind":"gspair51","hash":"a".repeat(64)});
        assert_eq!(confirmed(Ok(reply.clone())), Ok(4149868));
        for (field, value) in [
            ("kind", json!("gspair")),
            ("height", json!(0)),
            ("imported", json!(false)),
            ("hash", json!("private diagnostic")),
        ] {
            let mut changed = reply.clone();
            changed[field] = value;
            assert_eq!(confirmed(Ok(changed)), Err(Failure::Unconfirmed));
        }
        reply["hash"] = Value::Null;
        assert_eq!(confirmed(Ok(reply)), Err(Failure::Unconfirmed));
    }
}
