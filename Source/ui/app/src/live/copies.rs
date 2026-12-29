//! The copy the wallet renews by itself in a folder chosen once (ADR-080).
//! The host writes it; the window chooses the folder and says how it goes.
use super::*;
use crate::ui::CopyItself;
use std::path::Path;

const SHEET: i32 = 28;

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

fn show(app: &App, status: &Value) {
    let copy = app.global::<CopyItself>();
    let folder = status.get("folder").and_then(Value::as_str).unwrap_or_default();
    copy.set_folder(folder.into());
    copy.set_last(if folder.is_empty() { SharedString::new() } else { last(status, unix_now()).into() });
    let why = status.get("problem").and_then(Value::as_str).filter(|_| !folder.is_empty());
    copy.set_problem(why.map_or("", problem).into());
    let note = if folder.is_empty() {
        crate::copy_note(crate::copy_checked(), unix_now())
    } else if let Some(why) = why {
        problem(why).into()
    } else {
        format!("{} {}", tr("The copy renews itself.", "Копия обновляется сама."), last(status, unix_now()))
    };
    app.set_transfer_last(note.into());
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
    app.set_sheet_busy(true);
    spawn(app, move || client.call("host.copies.choose", json!({"folder":folder}), SLOW), |app, reply| {
        app.set_sheet_busy(false);
        match reply {
            Ok(status) => show(app, &status),
            Err(CallError::Rpc { name, .. }) if name == "transfer_path" => app.set_sheet_error(tr(
                "This folder does not suit: choose one on this computer, outside the wallet folders.",
                "Эта папка не подходит: выберите папку на этом компьютере, вне папок кошелька.").into()),
            Err(CallError::Rpc { name, .. }) if name == "words_first" => app.set_sheet_error(tr(
                "Write down the 24 words first: they open the copy.", "Сначала запишите 24 слова: ими открывается копия.").into()),
            Err(err) => app.set_sheet_error(say(&err).into()),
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
    copy.set_available(cfg!(not(target_os = "android")));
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

    #[test]
    fn the_last_copy_is_told_and_a_problem_is_never_silent() {
        assert!(last(&json!({"at": null}), 100).contains("first copy"));
        assert!(last(&json!({"at": 90}), 100).starts_with("Last renewed: "));
        for code in ["copy_folder", "copy_foreign", "copy_too_large", "copy_write", "copy_contents", "new"] {
            assert!(problem(code).ends_with('.'));
        }
    }
}
