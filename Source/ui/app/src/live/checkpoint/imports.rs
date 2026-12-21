//! Choose a public pair or a complete set, then ask the current profile for explicit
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
    Incomplete,
    Rejected,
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
            Self::Incomplete => tr(
                "Use four readable files with the same name and different extensions. To import only two, choose headers and kernel history.",
                "Нужны четыре доступных файла с одним именем и разными расширениями. Для импорта пары выберите заголовки и историю ядер.",
            ),
            Self::Rejected => tr(
                "Checkpoint rejected. Use exact copies of the built-in files for Mainnet block 4 149 868.",
                "Точка отклонена. Нужны точные копии встроенных файлов Mainnet для блока 4 149 868.",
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
    extra: Option<(PathBuf, PathBuf)>,
    // An Android selection consists of private copies. Keep them alive
    // until the RPC returns or the user discards the selection.
    #[cfg(target_os = "android")]
    _folder: Option<tempfile::TempDir>,
}

fn local(file: &Path) -> bool {
    use std::path::Component;
    if !file.is_absolute()
        || file.to_str().is_none()
        || file.components().any(|part| part == Component::ParentDir)
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(file.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || file
                .components()
                .any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':')))
        {
            return false;
        }
    }
    true
}

fn valid(file: &Path, ext: &str) -> bool {
    local(file)
        && file
            .extension()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(ext))
        && max_bytes(ext).is_some_and(|max| {
            file.symlink_metadata()
                .is_ok_and(|m| m.is_file() && (1..=max).contains(&m.len()))
        })
}

impl Candidate {
    fn read(files: Vec<PathBuf>) -> Result<Self, Failure> {
        let [mut headers, mut history]: [PathBuf; 2] =
            files.try_into().map_err(|_| Failure::Invalid)?;
        if headers
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gsk51"))
        {
            std::mem::swap(&mut headers, &mut history);
        }
        if !valid(&headers, "gsz") || !valid(&history, "gsk51") {
            return Err(Failure::Invalid);
        }
        Ok(Self {
            headers,
            history,
            extra: None,
            #[cfg(target_os = "android")]
            _folder: None,
        })
    }

    fn bundle(files: Vec<PathBuf>) -> Result<Self, Failure> {
        const EXT: [&str; 4] = ["gsz", "gsk51", "gskpoint", "gsrpoint"];
        let first = files
            .first()
            .filter(|p| local(p))
            .ok_or(Failure::Incomplete)?;
        // Desktop may derive the other filenames from one explicit choice.
        // Android only supplies private copies of explicitly granted URIs.
        let mut paths: [Option<PathBuf>; 4] = Default::default();
        for file in &files {
            if file.parent() != first.parent() || file.file_stem() != first.file_stem() {
                return Err(Failure::Incomplete);
            }
            let index = EXT
                .iter()
                .position(|ext| {
                    file.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
                })
                .ok_or(Failure::Incomplete)?;
            let slot = paths.get_mut(index).ok_or(Failure::Incomplete)?;
            if slot.replace(file.clone()).is_some() {
                return Err(Failure::Incomplete);
            }
        }
        #[cfg(not(target_os = "android"))]
        if files.len() == 1 {
            for (path, ext) in paths.iter_mut().zip(EXT) {
                path.get_or_insert_with(|| first.with_extension(ext));
            }
        }
        let [Some(headers), Some(history), Some(kernels), Some(ranges)] = paths else {
            return Err(Failure::Incomplete);
        };
        if !valid(&kernels, "gskpoint") || !valid(&ranges, "gsrpoint") {
            return Err(Failure::Incomplete);
        }
        let mut result = Self::read(vec![headers, history]).map_err(|_| Failure::Incomplete)?;
        result.extra = Some((kernels, ranges));
        Ok(result)
    }

    fn request(&self) -> Value {
        let mut request = serde_json::Map::from_iter([
            ("file_path".into(), json!(self.headers)),
            ("kernel_path".into(), json!(self.history)),
            ("expected_kind".into(), json!("gspair51")),
        ]);
        if let Some((kernels, ranges)) = &self.extra {
            request.insert("m5_path".into(), json!(kernels));
            request.insert("range_path".into(), json!(ranges));
        }
        Value::Object(request)
    }
}

fn confirmed(reply: Result<Value, CallError>, bundle: bool) -> Result<u64, Failure> {
    let out = reply.map_err(|err| match err {
        CallError::Rpc { name, .. } if name == "invalid_params" => {
            if bundle {
                Failure::Incomplete
            } else {
                Failure::Invalid
            }
        }
        CallError::Rpc { name, .. } if name == "checkpoint_import_refused" => Failure::Rejected,
        CallError::Rpc { name, .. }
            if matches!(name.as_str(), "checkpoint_unavailable" | "locked") =>
        {
            Failure::Unavailable
        }
        _ => Failure::Unconfirmed,
    })?;
    if field(&out, "imported").as_bool() != Some(true)
        || field(&out, "kind").as_str() != Some("gspair51")
        || field(&out, "bundle_imported").as_bool().unwrap_or(false) != bundle
        || !field(&out, "hash")
            .as_str()
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(Failure::Unconfirmed);
    }
    field(&out, "height")
        .as_u64()
        .filter(|height| *height > 0)
        .ok_or(Failure::Unconfirmed)
}

#[cfg(windows)]
fn choose(bundle: bool) -> Result<Candidate, Failure> {
    let bytes = pick_json(Action::Import, "", bundle).map_err(|_| Failure::Picker)?;
    let files: Option<Vec<PathBuf>> =
        serde_json::from_slice(&bytes).map_err(|_| Failure::Picker)?;
    let files = files.ok_or(Failure::Cancelled)?;
    if bundle {
        Candidate::bundle(files)
    } else {
        Candidate::read(files)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn choose(bundle: bool) -> Result<Candidate, Failure> {
    // One path per invocation. A newline or separator in a filename can
    // never be misinterpreted as another selected document.
    #[cfg(target_os = "macos")]
    let pick = |ext: &str| {
        let out = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "try",
                "-e",
                "return POSIX path of (choose file with prompt (item 1 of argv))",
                "-e",
                "on error number -128",
                "-e",
                "return \"\"",
                "-e",
                "end try",
                "-e",
                "end run",
            ])
            .arg(format!("GrinSight · {ext}"))
            .output()
            .map_err(|_| Failure::Picker)?;
        if !out.status.success() {
            return Err(Failure::Picker);
        }
        let path = std::str::from_utf8(&out.stdout).map_err(|_| Failure::Invalid)?;
        let path = path.strip_suffix('\n').unwrap_or(path);
        if path.is_empty() {
            return Err(Failure::Cancelled);
        }
        Ok(PathBuf::from(path))
    };
    #[cfg(target_os = "linux")]
    let pick = |ext: &str| {
        let title = format!("GrinSight · {ext}");
        let filter = if bundle {
            "*.gsz *.gskpoint *.gsk51 *.gsrpoint".to_owned()
        } else {
            format!("*.{ext}")
        };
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
    if bundle {
        Candidate::bundle(vec![pick("GSZKR Mainnet 4 149 868")?])
    } else {
        Candidate::read(vec![pick("gsz")?, pick("gsk51")?])
    }
}

thread_local! {
    static SELECTED: RefCell<Option<Candidate>> = const { RefCell::new(None) };
}

fn finish(app: &App, result: Result<(u64, bool), Failure>) {
    app.set_checkpoint_file_action(0);
    app.set_checkpoint_export_success(result.is_ok());
    let text = match result {
        Ok((height, true)) => fill(
            tr(
                "Four proofs verified at block {}. Check local state and sync progress separately.",
                "Четыре доказательства проверены на блоке {}. Сверку с локальным состоянием и ход синхронизации смотрите отдельно.",
            ),
            &[&crate::sync::spaced(height)],
        ),
        Ok((height, false)) => fill(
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
            app.set_zerorisk_bundle(pair.extra.is_some());
            SELECTED.with_borrow_mut(|slot| *slot = Some(pair));
            app.set_zerorisk_selected(true);
        }
        Err(reason) => finish(app, Err(reason)),
    }
}

pub(in crate::live) fn interrupt(app: &App) {
    SELECTED.with_borrow_mut(|slot| *slot = None);
    app.set_zerorisk_selected(false);
    app.set_zerorisk_bundle(false);
    if app.get_checkpoint_file_action() == Action::Import as i32 {
        app.set_checkpoint_file_action(0);
        clear_export_result(app);
    }
}

pub(super) fn wire(app: &App) {
    app.set_zerorisk_import(cfg!(any(
        windows,
        target_os = "linux",
        target_os = "macos",
        target_os = "android"
    )));
    let weak = app.as_weak();
    app.on_import_zerorisk(move |accept, bundle| {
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
            app.set_zerorisk_bundle(false);
            if !accept || pair.extra.is_some() != bundle {
                return finish(&app, Err(Failure::Cancelled));
            }
            let Some(host) = client() else {
                return finish(&app, Err(Failure::Unavailable));
            };
            app.set_checkpoint_file_action(Action::Import as i32);
            spawn(
                &app,
                move || {
                    confirmed(
                        host.call("host.import_zerorisk", pair.request(), SLOW),
                        bundle,
                    )
                    .map(|height| (height, bundle))
                },
                |app, result| {
                    finish(app, result);
                    read_wallet(app, true);
                },
            );
        } else if !accept {
            app.set_checkpoint_file_action(Action::Import as i32);
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            spawn(&app, move || choose(bundle), selected);
            #[cfg(target_os = "android")]
            if !android::ask(bundle) {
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

    #[cfg(windows)]
    #[test]
    fn gszkr_046_windows_rejects_nonlocal_or_ambiguous_inputs_before_discovery() {
        for path in [
            r"\\server\share\point.gsz",
            r"\\.\device\point.gsz",
            r"C:\folder\..\point.gsz",
            r"C:\folder\other:point.gsz",
        ] {
            assert!(!local(Path::new(path)));
        }
    }

    #[test]
    fn gszkr_046_complete_selection_never_falls_back_to_a_pair() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let files = ["gsz", "gsk51", "gskpoint", "gsrpoint"]
            .map(|ext| dir.path().join(format!("public.{ext}")));
        for path in &files {
            std::fs::write(path, b"candidate")?;
        }
        let [m3, m51, m5, m6] = &files;
        let expected = json!({"file_path":m3, "kernel_path":m51, "expected_kind":"gspair51",
            "m5_path":m5, "range_path":m6});
        let mut reversed = files.to_vec();
        reversed.reverse();
        assert_eq!(Candidate::bundle(reversed).unwrap().request(), expected);
        #[cfg(not(target_os = "android"))]
        for path in &files {
            assert_eq!(
                Candidate::bundle(vec![path.clone()]).unwrap().request(),
                expected
            );
        }
        let other = dir.path().join("different.gsrpoint");
        std::fs::write(&other, b"candidate")?;
        for invalid in [
            files[..2].to_vec(),
            files[..3].to_vec(),
            vec![m3.clone(), m51.clone(), m5.clone(), m5.clone()],
            vec![m3.clone(), m51.clone(), m5.clone(), other],
        ] {
            assert!(matches!(
                Candidate::bundle(invalid),
                Err(Failure::Incomplete)
            ));
        }
        let range = std::fs::File::create(m6)?;
        for len in [0, max_bytes("gsrpoint").unwrap() + 1] {
            range.set_len(len)?;
            assert!(Candidate::bundle(files.to_vec()).is_err());
            assert!(Candidate::bundle(vec![m3.clone()]).is_err());
            assert!(Candidate::read(files[..2].to_vec()).is_ok());
        }
        Ok(())
    }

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
        assert_eq!(confirmed(Ok(reply.clone()), false), Ok(4149868));
        assert_eq!(
            confirmed(Ok(reply.clone()), true),
            Err(Failure::Unconfirmed)
        );
        let mut complete = reply.clone();
        complete["bundle_imported"] = json!(true);
        assert_eq!(confirmed(Ok(complete.clone()), true), Ok(4149868));
        assert_eq!(confirmed(Ok(complete), false), Err(Failure::Unconfirmed));
        for (field, value) in [
            ("kind", json!("gspair")),
            ("height", json!(0)),
            ("imported", json!(false)),
            ("hash", json!("private diagnostic")),
        ] {
            let mut changed = reply.clone();
            changed[field] = value;
            assert_eq!(confirmed(Ok(changed), false), Err(Failure::Unconfirmed));
        }
        reply["hash"] = Value::Null;
        assert_eq!(confirmed(Ok(reply), false), Err(Failure::Unconfirmed));
    }
}
