//! Slatepack files and export callbacks for the unlocked wallet.
use super::{with, App};
#[cfg(not(target_os = "android"))]
use super::spawn;
use crate::{fill, model, tr};
use fly_safe_display::foreign_line;
use slint::{ComponentHandle, SharedString};

fn file_words(e: crate::files::FileError) -> &'static str {
    use crate::files::FileError;
    match e {
        FileError::Empty => tr("There is no text to save", "Нет текста для сохранения"),
        FileError::Folder => tr("The folder for Slatepack files cannot be used", "Папку для файлов Slatepack не удалось использовать"),
        FileError::Write => tr("The file could not be written", "Файл не удалось записать"),
        FileError::Read => tr("The file could not be read", "Файл не удалось прочитать"),
        FileError::Large => tr("The file is too large to be a Slatepack text", "Файл слишком велик для текста Slatepack"),
        FileError::NotText => tr("The file is not text", "Файл не является текстом"),
    }
}

/// The wallet's own folder for Slatepack files, if the profile is known.
fn slatepack_dir() -> Option<std::path::PathBuf> {
    with(|f| f.profile.as_deref().and_then(crate::files::folder))
}

pub(super) fn begin_export(app: &App, kind: SharedString) -> i32 {
    let files = app.global::<crate::ui::Files>();
    let request = files.get_export_id().wrapping_add(1);
    files.set_export_id(request);
    files.set_export_kind(kind);
    files.set_export_note(SharedString::new());
    request
}

/// A late completion must not overwrite a later request or a closed dialog.
pub(super) fn finish_export(app: &App, request: i32, note: String) {
    let files = app.global::<crate::ui::Files>();
    if files.get_export_id() == request && !files.get_export_kind().is_empty() {
        files.set_export_note(note.into());
    }
}

pub(super) fn wire_files(app: &App) {
    let files = app.global::<crate::ui::Files>();
    files.set_reachable(!cfg!(target_os = "android"));
    files.on_save(|text| {
        let Some(dir) = slatepack_dir() else {
            return tr("The wallet's folder is not known", "Папка кошелька неизвестна").into();
        };
        match crate::files::save(&dir, &text, std::time::SystemTime::now()) {
            Ok(path) => fill(tr("Saved: {}", "Сохранено: {}"), &[&path.to_string_lossy()]).into(),
            Err(e) => file_words(e).into(),
        }
    });
    let weak = app.as_weak();
    files.on_export(move |kind, text| {
        let Some(app) = weak.upgrade() else { return };
        let f = app.global::<crate::ui::Files>();
        let request = begin_export(&app, kind.clone());
        let Some(export) = crate::export::prepare(kind.as_str(), text.as_str()) else {
            f.set_export_note(tr("There is nothing to save", "Сохранять нечего").into());
            return;
        };
        #[cfg(target_os = "android")]
        if crate::export_android::request(&export) {
            super::FILE_GIVEN.set(Some(super::FileGiven::Export(request)));
        } else {
            f.set_export_note(tr("The file could not be written", "Файл не удалось записать").into());
        }
        #[cfg(not(target_os = "android"))]
        if crate::export::ON_MAIN_THREAD || crate::export::fixed_folder().is_some() {
            finish_export(&app, request, crate::export::run(&export));
        } else {
            // spawn also binds completion to this unlocked wallet session.
            spawn(&app, move || crate::export::run(&export), move |app, note| finish_export(app, request, note));
        }
    });
    let weak = app.as_weak();
    files.on_list(move || {
        let Some(dir) = slatepack_dir() else { return model(Vec::new()) };
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::Files>().set_folder(dir.to_string_lossy().as_ref().into());
        }
        let found = crate::files::list(&dir);
        // a name is a file's own and may hold anything: shown as plain text
        let names: Vec<SharedString> = found.iter().map(|(name, _)| foreign_line(name, 80).text.into()).collect();
        with(|f| f.file_list = found.into_iter().map(|(_, path)| path).collect());
        model(names)
    });
    files.on_load(|index| {
        let path = usize::try_from(index).ok().and_then(|i| with(|f| f.file_list.get(i).cloned()));
        // A loaded file goes through the same validation as pasted text.
        path.and_then(|p| crate::files::load(&p).ok()).unwrap_or_default().into()
    });
}
