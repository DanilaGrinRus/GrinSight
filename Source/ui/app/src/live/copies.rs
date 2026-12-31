//! The copy the wallet renews by itself in a folder chosen once (ADR-080).
//! The host writes it; the window chooses the folder and says how it goes.
use super::*;
use crate::ui::CopyItself;
use std::path::Path;

const SHEET: i32 = 28;
/// How long the folder on a phone may be out of reach before the owner is told.
#[cfg(any(target_os = "android", test))]
const STOPPED_AFTER: u64 = 24 * 60 * 60;
/// How often the wallet is asked while no window shows the copy.
const EVERY: Duration = Duration::from_secs(5 * 60);

thread_local! {
    static ASKED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}
/// The copy has not reached its folder for a day: a trouble like the others.
static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn stopped() -> bool { STOPPED.load(std::sync::atomic::Ordering::Relaxed) }

/// Called at every look at an open wallet; asks seldom.
pub(super) fn tick(app: &App) {
    let now = Instant::now();
    if app.get_page() == 0 || ASKED.get().is_some_and(|at| now.saturating_duration_since(at) < EVERY) { return; }
    ASKED.set(Some(now));
    refresh(app);
}

fn problem(code: &str) -> &'static str {
    match code {
        "copy_folder" => tr("The folder cannot be reached now. The copy goes on when it is back, or choose another folder.",
            "Папка сейчас недоступна. Когда она появится, копия продолжится. Или выберите другую."),
        "copy_foreign" => tr("There is another file in the place of the copy. The wallet does not touch it: choose another folder.",
            "На месте копии лежит другой файл. Кошелёк его не трогает: выберите другую папку."),
        "copy_too_large" => tr("The copy would be larger than 64 MiB. It is not renewed.", "Копия больше 64 МиБ. Она не обновляется."),
        "copy_write" => tr("The copy could not be written. Check the free space in the folder; the wallet tries again by itself.",
            "Копию не удалось записать. Проверьте свободное место в папке, кошелёк попробует ещё раз сам."),
        _ => tr("The wallet could not prepare the copy. It tries again by itself.", "Кошелёк не смог подготовить копию. Он попробует ещё раз сам."),
    }
}

/// When the copy was renewed last, or that the first one is on its way.
fn last(status: &Value, now: u64) -> String {
    match status.get("at").and_then(Value::as_u64) {
        Some(at) => fill(tr("Last renewed: {}", "Обновлена: {}"), &[&when(at, now)]),
        None => tr("The first copy is being made.", "Первая копия готовится.").into(),
    }
}

/// A phone: the wallet writes into a private folder, and the app carries the
/// copy into the one the owner chose (`CopyFolder.java`). What is said is how
/// it went there: `<copy>.tree` names the folder, `<copy>.state` the outcome.
#[cfg(any(target_os = "android", test))]
fn carried(private: &Path, mut status: Value) -> Value {
    let read = |ending: &str| {
        let name = status.get("file").and_then(Value::as_str)?;
        let path = private.join(format!("{name}.{ending}"));
        path.symlink_metadata().ok().filter(|m| m.is_file() && m.len() <= 8192)?;
        std::fs::read_to_string(path).ok()
    };
    // the wallet's half was stopped: whatever is written here is of before
    let on = status.get("folder").is_some_and(|folder| !folder.is_null());
    let label = read("tree").filter(|_| on).and_then(|text| text.lines().nth(1).map(str::to_owned)).filter(|label| !label.is_empty());
    let state = read("state").unwrap_or_default();
    let (word, ms) = state.trim().split_once(' ').unwrap_or((state.trim(), ""));
    let when = ms.parse::<u64>().ok().map(|ms| ms / 1000);
    let at = when.filter(|_| word == "ok");
    let own = status.get("problem").cloned().filter(|why| !why.is_null());
    let late = word != "ok" && when.is_some_and(|since| unix_now().saturating_sub(since) >= STOPPED_AFTER);
    let problem = own.or_else(|| match word {
        "gone" => Some(json!("copy_folder")),
        "foreign" => Some(json!("copy_foreign")),
        "failed" => Some(json!("copy_write")),
        _ => None,
    });
    if let Some(fields) = status.as_object_mut() {
        fields.insert("folder".into(), json!(&label));
        fields.insert("at".into(), json!(at));
        fields.insert("problem".into(), json!(problem));
        if label.is_some() && late { fields.insert("stopped".into(), json!(true)); }
    }
    status
}

#[cfg(target_os = "android")]
fn private_folder() -> Option<std::path::PathBuf> {
    // the system's own path goes through a link, which the wallet refuses
    Some(crate::export_android::private_files()?.canonicalize().ok()?.join("copies"))
}

#[cfg(target_os = "android")]
fn as_shown(status: Value) -> Value {
    match private_folder() { Some(private) => carried(&private, status), None => status }
}
#[cfg(not(target_os = "android"))]
fn as_shown(status: Value) -> Value { status }

/// The wallet begins to write its private copy, then the system's window of
/// folders opens. The wallet locks meanwhile, as for every such window.
#[cfg(target_os = "android")]
fn ask_folder(app: &App) {
    let refused = || tr("The system's window of files did not open. Try again.", "Окно файлов не открылось. Попробуйте ещё раз.");
    let (Some(client), Some(private)) = (client(), private_folder()) else { return app.set_sheet_error(refused().into()) };
    app.set_sheet_busy(true);
    spawn(app, move || {
        std::fs::create_dir_all(&private).map_err(|_| None)?;
        let status = client.call("host.copies.choose", json!({"folder":private}), SLOW).map_err(Some)?;
        let name = status.get("file").and_then(Value::as_str).ok_or(None)?;
        let files = private.parent().ok_or(None)?;
        let ask = tempfile::NamedTempFile::new_in(files).map_err(|_| None)?;
        std::fs::write(ask.path(), name).map_err(|_| None)?;
        ask.persist(files.join("copy-folder-request")).map_err(|_| None)?;
        Ok::<Value, Option<CallError>>(status)
    }, move |app, reply| {
        app.set_sheet_busy(false);
        match reply {
            Ok(status) => show(app, &status),
            Err(Some(err)) => app.set_sheet_error(chosen_refusal(&err).into()),
            Err(None) => app.set_sheet_error(refused().into()),
        }
    });
}

/// The copy in the owner's folder stays; the private one and the grant go.
#[cfg(target_os = "android")]
fn let_go(status: &Value) {
    let (Some(private), Some(name)) = (private_folder(), status.get("file").and_then(Value::as_str)) else { return };
    for ending in [".tree", ".state", ""] { let _ = std::fs::remove_file(private.join(format!("{name}{ending}"))); }
}

fn chosen_refusal(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "transfer_path" => tr(
            "This folder does not suit: choose one on this computer, outside the wallet folders.",
            "Эта папка не подходит: выберите папку на этом компьютере, вне папок кошелька.").into(),
        CallError::Rpc { name, .. } if name == "words_first" => tr(
            "Write down the 24 words first: they open the copy.", "Сначала запишите 24 слова: ими открывается копия.").into(),
        err => say(err),
    }
}

fn show(app: &App, status: &Value) {
    let status = &as_shown(status.clone());
    let copy = app.global::<CopyItself>();
    let folder = status.get("folder").and_then(Value::as_str).unwrap_or_default();
    copy.set_folder(folder.into());
    copy.set_known(status.get("available").and_then(Value::as_bool) == Some(true));
    consider(app);
    copy.set_last(if folder.is_empty() { SharedString::new() } else { last(status, unix_now()).into() });
    let why = status.get("problem").and_then(Value::as_str).filter(|_| !folder.is_empty());
    copy.set_problem(why.map_or("", problem).into());
    STOPPED.store(status.get("stopped").and_then(Value::as_bool) == Some(true), std::sync::atomic::Ordering::Relaxed);
    copy.set_kept(status.get("kept").and_then(Value::as_str).filter(|_| !folder.is_empty()).map_or_else(SharedString::new, |name| fill(
        tr("The folder held a newer copy than this wallet knew of. It is kept there as {}.", "В папке лежала копия новее, чем известно этому кошельку. Она сохранена там под именем {}."),
        &[name]).into()));
    let note = if folder.is_empty() {
        crate::copy_note(crate::copy_checked(), unix_now())
    } else if let Some(why) = why {
        problem(why).into()
    } else {
        format!("{} {}", tr("The copy renews itself.", "Копия обновляется сама."), last(status, unix_now()))
    };
    app.set_transfer_last(note.into());
}

/// Asked once, by a wallet that has contacts and no folder for the copy.
pub(super) fn consider(app: &App) {
    let copy = app.global::<CopyItself>();
    copy.set_remind(copy.get_available() && copy.get_known() && copy.get_folder().is_empty()
        && app.get_contacts().row_count() > 0 && !crate::COPY_REMINDED.load(std::sync::atomic::Ordering::Relaxed));
}

/// Another wallet: nothing of the one before it is said.
pub(super) fn forget(app: &App) {
    let copy = app.global::<CopyItself>();
    copy.set_known(false);
    // the answer to a question asked before the lock is dropped with it
    copy.set_asking(false);
    copy.set_folder(SharedString::new());
    copy.set_problem(SharedString::new());
    copy.set_remind(false);
    copy.set_kept(SharedString::new());
    STOPPED.store(false, std::sync::atomic::Ordering::Relaxed);
    ASKED.set(None);
}

/// Nothing is said of a wallet that does not answer: the last words stay.
pub(super) fn refresh(app: &App) {
    let copy = app.global::<CopyItself>();
    if !copy.get_available() || copy.get_asking() { return; }
    let (Some(client), Some(profile)) = (client(), with(|f| f.profile.clone())) else { return };
    copy.set_asking(true);
    spawn(app, move || client.call("host.copies.status", json!({}), QUICK), move |app, reply| {
        app.global::<CopyItself>().set_asking(false);
        // another wallet was opened meanwhile
        if with(|f| f.profile.as_ref() != Some(&profile)) { return; }
        if let Ok(status) = reply { show(app, &status); }
    });
}

fn choose(app: &App, folder: Option<String>) {
    let Some(client) = client() else { return app.set_sheet_error(say(&CallError::Gone).into()) };
    #[cfg(target_os = "android")]
    let stopping = folder.is_none();
    app.set_sheet_busy(true);
    spawn(app, move || client.call("host.copies.choose", json!({"folder":folder}), SLOW), move |app, reply| {
        app.set_sheet_busy(false);
        match reply {
            Ok(status) => {
                #[cfg(target_os = "android")]
                if stopping { let_go(&status); }
                show(app, &status);
            }
            Err(err) => app.set_sheet_error(chosen_refusal(&err).into()),
        }
    });
}

#[cfg(not(target_os = "android"))]
fn chosen(app: &App, choice: crate::export::Choice) {
    use crate::export::Choice;
    app.set_sheet_busy(false);
    if app.get_sheet() != SHEET { return; }
    match choice {
        Choice::Cancelled => {}
        Choice::Path(path) if path.to_str().is_some() => choose(app, path.to_str().map(str::to_owned)),
        // no window of folders here: the path is typed or pasted
        _ => app.global::<CopyItself>().set_typed(true),
    }
}

/// Whether a file is such a copy: it needs the words and no password. Only the
/// first bytes of a local file are looked at; the host checks it all.
fn by_words(path: &str) -> bool {
    use std::io::Read;
    let path = Path::new(path.trim().trim_matches('"'));
    #[cfg(windows)]
    let local = matches!(path.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)));
    #[cfg(not(windows))]
    let local = true;
    let mut start = [0u8; 17];
    local && path.is_absolute() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gst"))
        && path.symlink_metadata().is_ok_and(|m| m.is_file())
        && std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok()
        && start.strip_prefix(b"GrinSight-Move-1") == Some(&[2])
}

pub(super) fn wire(app: &App) {
    let copy = app.global::<CopyItself>();
    copy.set_available(true);
    let weak = app.as_weak();
    copy.on_reminded(move || {
        let Some(app) = weak.upgrade() else { return };
        crate::profile_settings::copy_reminded(&app);
        consider(&app);
    });
    copy.on_by_words(|path| by_words(path.as_str()));
    let weak = app.as_weak();
    copy.on_refresh(move || { if let Some(app) = weak.upgrade() { refresh(&app); } });
    let weak = app.as_weak();
    copy.on_stop(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        app.set_sheet_error(SharedString::new());
        choose(&app, None);
    });
    let weak = app.as_weak();
    copy.on_take(move |path| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet_busy() { return; }
        app.set_sheet_error(SharedString::new());
        choose(&app, Some(path.trim().trim_matches('"').to_owned()));
    });
    #[cfg(target_os = "android")]
    {
        let weak = app.as_weak();
        copy.on_choose(move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_sheet() != SHEET || app.get_sheet_busy() { return; }
            app.set_sheet_error(SharedString::new());
            ask_folder(&app);
        });
    }
    #[cfg(not(target_os = "android"))]
    {
        let weak = app.as_weak();
        copy.on_choose(move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_sheet() != SHEET || app.get_sheet_busy() { return; }
            app.set_sheet_error(SharedString::new());
            if let Some(dir) = crate::export::fixed_folder() {
                return chosen(&app, crate::export::Choice::Path(dir));
            }
            if crate::export::ON_MAIN_THREAD {
                return chosen(&app, crate::export::Choice::Unavailable);
            }
            app.set_sheet_busy(true);
            spawn(&app, crate::export::choose_folder, chosen);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_copy_of_the_words_asks_for_no_password() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("a.gst");
        let path = file.to_str().ok_or("path")?;
        assert!(!by_words(path) && !by_words("") && !by_words("a.gst"));
        for (version, yes) in [(1u8, false), (2, true), (3, false)] {
            let mut bytes = b"GrinSight-Move-1".to_vec();
            bytes.push(version);
            std::fs::write(&file, &bytes)?;
            assert_eq!(by_words(path), yes, "{version}");
            assert_eq!(by_words(&format!("\"{path}\"")), yes);
        }
        std::fs::write(&file, b"GrinSight-Move-1")?;
        assert!(!by_words(path));
        Ok(())
    }

    /// On a phone the wallet's own folder is not the owner's: what counts is
    /// whether the copy reached the chosen one.
    #[test]
    fn a_phone_tells_of_the_folder_the_owner_chose() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let status = || json!({"file": "GrinSight-copy-0a1b2c3d.gst", "folder": "/data/app/copies", "at": 5, "problem": null});
        let none = carried(dir.path(), status());
        assert_eq!((&none["folder"], &none["at"], &none["problem"]), (&Value::Null, &Value::Null, &Value::Null), "cancelled: nothing was chosen");
        std::fs::write(dir.path().join("GrinSight-copy-0a1b2c3d.gst.tree"), "content://x\nDocuments/GrinSight\nsum\n")?;
        assert_eq!(carried(dir.path(), status())["folder"], "Documents/GrinSight");
        let now = unix_now().saturating_mul(1000);
        let long_ago = now.saturating_sub(STOPPED_AFTER.saturating_mul(1000).saturating_add(5000));
        let (gone, late) = (format!("gone {now}"), format!("failed {long_ago}"));
        for (word, at, problem) in [("ok 1798000000123", json!(1_798_000_000u64), Value::Null), (gone.as_str(), Value::Null, json!("copy_folder")),
            ("foreign 5", Value::Null, json!("copy_foreign")), (late.as_str(), Value::Null, json!("copy_write"))] {
            std::fs::write(dir.path().join("GrinSight-copy-0a1b2c3d.gst.state"), word)?;
            let told = carried(dir.path(), status());
            assert_eq!((&told["at"], &told["problem"]), (&at, &problem), "{word}");
            assert_eq!(told["stopped"] == true, word == late || word == "foreign 5", "{word}");
        }
        // stopped in the wallet: a late word of the carrier brings nothing back
        let mut off = status();
        off["folder"] = Value::Null;
        assert_eq!(carried(dir.path(), off)["folder"], Value::Null);
        // a wallet that could not write its own half says why
        let mut own = status();
        own["problem"] = json!("copy_too_large");
        assert_eq!(carried(dir.path(), own)["problem"], "copy_too_large");
        Ok(())
    }

    #[test]
    fn the_last_copy_is_told_and_a_problem_is_never_silent() {
        assert!(last(&json!({"at": null}), 100).contains("first copy"));
        assert!(last(&json!({"at": 90}), 100).starts_with("Last renewed: "));
        for code in ["copy_folder", "copy_foreign", "copy_too_large", "copy_write", "copy_contents", "new"] {
            assert!(problem(code).ends_with('.'));
        }
    }
}
