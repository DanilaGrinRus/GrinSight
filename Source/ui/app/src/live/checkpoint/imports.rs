//! One point file chosen by the owner. The chain worker alone checks it; a file
//! that does not pass changes nothing, so choosing it is the only question.
use super::*;
use crate::live::gszkr::point_words;
use std::path::PathBuf;

/// What the `.gszkr` format allows.
pub(super) const MAX_POINT: u64 = 3 * (3 << 20) + (128 << 10);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Failure {
    Cancelled,
    Picker,
    Invalid,
    /// The worker's own reason, one of the known codes.
    NotTaken(String),
    /// The chain process did not look at the file.
    Busy,
    Unavailable,
    Unconfirmed,
}

impl Failure {
    fn words(&self) -> String {
        match self {
            Self::Cancelled => tr("Import cancelled.", "Импорт отменён.").into(),
            Self::Picker => tr("Could not open the file picker.", "Не удалось открыть выбор файлов.").into(),
            Self::Invalid => tr("Choose one readable .gszkr file.", "Выберите один доступный для чтения файл .gszkr.").into(),
            Self::NotTaken(code) => point_words(code, None).0,
            Self::Busy => tr(
                "The wallet is still checking the chain. Choose the file again in a moment.",
                "Кошелёк ещё проверяет цепь. Выберите файл снова чуть позже.",
            ).into(),
            Self::Unavailable => tr("Wallet service is unavailable.", "Служба кошелька недоступна.").into(),
            Self::Unconfirmed => tr(
                "Import not confirmed. Check the point in use before trying again.",
                "Импорт не подтверждён. Перед повтором проверьте действующую точку.",
            ).into(),
        }
    }
}

struct Candidate {
    file: PathBuf,
    // An Android selection is a private copy. Keep it until the worker answers.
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

impl Candidate {
    fn read(file: PathBuf) -> Result<Self, Failure> {
        let good = local(&file)
            && file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gszkr"))
            && file.symlink_metadata().is_ok_and(|m| m.is_file() && (1..=MAX_POINT).contains(&m.len()));
        if !good {
            return Err(Failure::Invalid);
        }
        Ok(Self {
            file,
            #[cfg(target_os = "android")]
            _folder: None,
        })
    }

    fn request(&self) -> Value {
        json!({"file_path": self.file})
    }
}

fn confirmed(reply: Result<Value, CallError>) -> Result<(String, Option<u64>), Failure> {
    let out = reply.map_err(|err| match err {
        CallError::Rpc { name, .. } => match name.as_str() {
            "invalid_params" => Failure::Invalid,
            "checkpoint_import_refused" => Failure::NotTaken("point_refused".into()),
            "chain_busy" => Failure::Busy,
            "checkpoint_unavailable" | "locked" => Failure::Unavailable,
            code if code.starts_with("point_") => Failure::NotTaken(name),
            _ => Failure::Unconfirmed,
        },
        _ => Failure::Unconfirmed,
    })?;
    let state = field(&out, "state").as_str().filter(|state|
        matches!(*state, "in_force" | "waiting_headers" | "ahead_of_clock" | "below_start"));
    match state {
        Some(state) if field(&out, "imported").as_bool() == Some(true) =>
            Ok((state.into(), field(&out, "height").as_u64())),
        _ => Err(Failure::Unconfirmed),
    }
}

#[cfg(windows)]
fn choose() -> Result<Candidate, Failure> {
    let bytes = pick_json(Action::Import, "").map_err(|_| Failure::Picker)?;
    let file: Option<PathBuf> = serde_json::from_slice(&bytes).map_err(|_| Failure::Picker)?;
    Candidate::read(file.ok_or(Failure::Cancelled)?)
}

#[cfg(target_os = "macos")]
fn choose() -> Result<Candidate, Failure> {
    let out = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e", "on run argv", "-e", "try",
            "-e", "return POSIX path of (choose file with prompt (item 1 of argv))",
            "-e", "on error number -128", "-e", "return \"\"", "-e", "end try", "-e", "end run",
        ])
        .arg("GrinSight · .gszkr")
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
    Candidate::read(PathBuf::from(path))
}

#[cfg(target_os = "linux")]
fn choose() -> Result<Candidate, Failure> {
    for (program, args) in [
        ("/usr/bin/zenity", ["--file-selection", "--title=GrinSight · .gszkr", "--file-filter=*.gszkr"].as_slice()),
        ("/usr/bin/kdialog", ["--title", "GrinSight · .gszkr", "--getopenfilename", "", "*.gszkr"].as_slice()),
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
        return Candidate::read(PathBuf::from(path.strip_suffix('\n').unwrap_or(path)));
    }
    Err(Failure::Picker)
}

fn finish(app: &App, result: Result<(String, Option<u64>), Failure>) {
    app.set_checkpoint_file_action(0);
    let (words, good) = match result {
        // a point that waits for the clock is saved, and is no success yet
        Ok((state, height)) => (point_words(&state, height).0, state != "ahead_of_clock"),
        Err(reason) => (reason.words(), false),
    };
    app.set_checkpoint_export_success(good);
    app.set_checkpoint_export_result(words.into());
}

fn selected(app: &App, candidate: Result<Candidate, Failure>) {
    app.set_checkpoint_file_action(0);
    let point = match candidate {
        Ok(point) => point,
        Err(reason) => return finish(app, Err(reason)),
    };
    let Some(host) = client() else {
        return finish(app, Err(Failure::Unavailable));
    };
    app.set_checkpoint_file_action(Action::Import as i32);
    spawn(
        app,
        move || confirmed(host.call("host.import_point", point.request(), SLOW)),
        |app, result| {
            finish(app, result);
            read_wallet(app, true);
        },
    );
}

pub(in crate::live) fn interrupt(app: &App) {
    if app.get_checkpoint_file_action() == Action::Import as i32 {
        app.set_checkpoint_file_action(0);
        clear_export_result(app);
    }
}

pub(super) fn wire(app: &App) {
    app.set_point_import(cfg!(any(
        windows,
        target_os = "linux",
        target_os = "macos",
        target_os = "android"
    )));
    let weak = app.as_weak();
    app.on_import_point(move || {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_point_import()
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
        app.set_checkpoint_file_action(Action::Import as i32);
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        spawn(&app, choose, selected);
        #[cfg(target_os = "android")]
        if !android::ask() {
            finish(&app, Err(Failure::Picker));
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
    fn a_share_a_device_and_another_stream_are_not_opened() {
        for path in [
            r"\\server\share\base.gszkr",
            r"\\.\device\base.gszkr",
            r"C:\folder\..\base.gszkr",
            r"C:\folder\other:base.gszkr",
        ] {
            assert!(!local(Path::new(path)));
        }
    }

    #[test]
    fn one_file_of_the_right_kind_and_size_is_a_candidate() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("base.GSZKR");
        assert!(Candidate::read(file.clone()).is_err());
        let made = std::fs::File::create(&file)?;
        assert!(Candidate::read(file.clone()).is_err(), "empty");
        made.set_len(MAX_POINT)?;
        assert_eq!(Candidate::read(file.clone()).map(|c| c.request()).ok(), Some(json!({"file_path":file})));
        made.set_len(MAX_POINT + 1)?;
        assert!(Candidate::read(file.clone()).is_err());
        let old = dir.path().join("point.gsz");
        std::fs::write(&old, b"GRINPT1")?;
        assert!(Candidate::read(old).is_err());
        Ok(())
    }

    #[test]
    fn only_a_known_answer_confirms_an_import_and_each_refusal_says_why() {
        let good = json!({"imported":true,"state":"in_force","height":4169700});
        assert_eq!(confirmed(Ok(good.clone())), Ok(("in_force".into(), Some(4169700))));
        for (field, value) in [("imported", json!(false)), ("state", json!("private diagnostic")), ("state", Value::Null)] {
            let mut changed = good.clone();
            changed[field] = value;
            assert_eq!(confirmed(Ok(changed)), Err(Failure::Unconfirmed));
        }
        let error = |name: &str| confirmed(Err(CallError::Rpc { code: -1, name: name.into(), message: String::new() }));
        let mut said = std::collections::HashSet::new();
        for name in ["point_retired", "point_unbalanced", "point_other_branch", "point_storage", "checkpoint_import_refused", "chain_busy",
            "invalid_params", "locked", "something else"] {
            let words = error(name).err().map(|why| why.words()).unwrap_or_default();
            assert!(!words.is_empty() && said.insert(words), "{name}");
        }
    }
}
