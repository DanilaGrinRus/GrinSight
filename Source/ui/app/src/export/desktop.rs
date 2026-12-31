//! Desktop file selection and writing. Android uses the system document picker.
use super::Export;
use std::path::{Path, PathBuf};

/// How the place was chosen.
pub(crate) enum Choice {
    Path(PathBuf),
    Cancelled,
    /// No window could be shown: the caller uses [`downloads`].
    Unavailable,
}

thread_local! {
    /// The scenario's own folder: no window is shown, the file goes there.
    static FIXED: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// For the scenario run of the window: save into `dir` without asking.
#[cfg(any(test, feature = "qa-tools"))]
pub(crate) fn use_folder(dir: PathBuf) {
    FIXED.with(|fixed| *fixed.borrow_mut() = Some(dir));
}

pub(crate) fn fixed_folder() -> Option<PathBuf> {
    FIXED.with(|fixed| fixed.borrow().clone())
}

/// Whether the window must be shown on the thread of the event loop
/// (macOS); elsewhere it is shown on a thread of its own.
pub(crate) const ON_MAIN_THREAD: bool = cfg!(target_os = "macos");

/// Ask where to save. Blocks until the user answers.
pub(crate) fn choose(export: &Export) -> Choice {
    #[cfg(windows)]
    return windows_dialog::choose(export);
    #[cfg(target_os = "macos")]
    return mac_dialog::choose(export);
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    return linux_dialog::choose(export);
    #[allow(unreachable_code)]
    {
        let _ = export;
        Choice::Unavailable
    }
}

/// Ask for a file that is already there, by its ending. Blocks until the
/// user answers. Where there is no such window (macOS for now) the caller
/// lets the path be typed.
pub(crate) fn choose_existing(endings: &[&str], kind_words: &str) -> Choice {
    #[cfg(windows)]
    return windows_dialog::open(endings, kind_words);
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    return linux_dialog::open(endings);
    #[allow(unreachable_code)]
    {
        let _ = (endings, kind_words);
        Choice::Unavailable
    }
}

/// Ask for a folder to save into. Blocks until the user answers.
pub(crate) fn choose_folder() -> Choice {
    #[cfg(windows)]
    return windows_dialog::folder();
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    return linux_dialog::folder();
    #[allow(unreachable_code)]
    Choice::Unavailable
}

/// The user's Downloads folder, if there is one. On Windows the system names
/// it: the owner may keep it on another disk.
pub(crate) fn downloads() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(dir) = windows_dialog::downloads().filter(|dir| dir.is_dir()) {
        return Some(dir);
    }
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    if let Ok(out) = std::process::Command::new("/usr/bin/xdg-user-dir").arg("DOWNLOAD").output() {
        let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if out.status.success() && dir.is_absolute() && dir.is_dir() {
            return Some(dir);
        }
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let dir = PathBuf::from(home).join("Downloads");
    dir.is_dir().then_some(dir)
}

/// Write to a place the user chose: an existing file there is replaced (the
/// window asked about that).
pub(crate) fn write_chosen(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::whole_file(path, bytes)
}

/// Write into a folder nobody chose: a new name, nothing written over.
pub(crate) fn write_new(dir: &Path, export: &Export) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let stem = export.name.strip_suffix(&format!(".{}", export.ending)).unwrap_or(export.name);
    for n in 0..100u32 {
        let name = if n == 0 { export.name.to_string() } else { format!("{stem} ({n}).{}", export.ending) };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => return file.write_all(&export.bytes).map(|()| path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// The whole of one export on desktop: ask, then write. The answer is the
/// line for the window, empty when the user cancelled.
pub(crate) fn run(export: &Export) -> String {
    use crate::{fill, tr};
    let saved = |path: &Path| fill(tr("Saved: {}", "Сохранено: {}"), &[&path.to_string_lossy()]);
    let failed = || tr("The file could not be written", "Файл не удалось записать").to_string();
    if let Some(dir) = fixed_folder() {
        return write_new(&dir, export).map_or_else(|_| failed(), |path| saved(&path));
    }
    match choose(export) {
        Choice::Path(path) => write_chosen(&path, &export.bytes).map_or_else(|_| failed(), |()| saved(&path)),
        Choice::Cancelled => String::new(),
        Choice::Unavailable => match downloads() {
            Some(dir) => write_new(&dir, export).map_or_else(|_| failed(), |path| saved(&path)),
            None => tr("No window to choose a place, and no Downloads folder", "Нет окна выбора места и нет папки «Загрузки»").to_string(),
        },
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // the system's COM interface of the file window
mod windows_dialog {
    use super::{Choice, Export};
    use std::path::PathBuf;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOLDERID_Downloads, FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, SHGetKnownFolderPath, FOS_FILEMUSTEXIST,
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
    };

    /// HRESULT_FROM_WIN32(ERROR_CANCELLED)
    const CANCELLED: u32 = 0x8007_04C7;

    pub(super) fn choose(export: &Export) -> Choice {
        // SAFETY: COM is started on this thread for this window only and
        // ended after it; every pointer handed over lives until the call ends.
        let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let choice = show(export);
        if started {
            // SAFETY: matches the successful start above, on the same thread
            unsafe { CoUninitialize() };
        }
        choice
    }

    pub(super) fn open(endings: &[&str], kind_words: &str) -> Choice {
        // SAFETY: as in `choose`: COM for this window only, on this thread.
        let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let choice = show_open(endings, kind_words);
        if started {
            // SAFETY: matches the successful start above, on the same thread
            unsafe { CoUninitialize() };
        }
        choice
    }

    pub(super) fn folder() -> Choice {
        // SAFETY: as in `choose`: COM for this window only, on this thread.
        let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let choice = show_folder();
        if started {
            // SAFETY: matches the successful start above, on the same thread
            unsafe { CoUninitialize() };
        }
        choice
    }

    /// Where the system keeps this user's downloads.
    pub(super) fn downloads() -> Option<PathBuf> {
        // SAFETY: the folder's id is a constant of the system; the path it
        // returns is freed once, after reading.
        unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
            let text = path.to_string();
            CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
            text.ok().map(PathBuf::from)
        }
    }

    fn show_folder() -> Choice {
        // SAFETY: the path the window returns is freed once, after reading.
        unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return Choice::Unavailable;
        };
        let Ok(options) = dialog.GetOptions() else { return Choice::Unavailable };
        if dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).is_err() {
            return Choice::Unavailable;
        }
        match dialog.Show(None) {
            Ok(()) => {}
            Err(e) if u32::from_ne_bytes(e.code().0.to_ne_bytes()) == CANCELLED => return Choice::Cancelled,
            Err(_) => return Choice::Unavailable,
        }
        let Ok(item) = dialog.GetResult() else { return Choice::Unavailable };
        let Ok(path) = item.GetDisplayName(SIGDN_FILESYSPATH) else { return Choice::Unavailable };
        let text = path.to_string();
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        text.map_or(Choice::Unavailable, |text| Choice::Path(PathBuf::from(text)))
        }
    }

    fn show_open(endings: &[&str], kind_words: &str) -> Choice {
        // SAFETY: the strings handed to the window outlive the calls that
        // read them; the path the window returns is freed once, after reading.
        unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return Choice::Unavailable;
        };
        let words = HSTRING::from(kind_words);
        let pattern = HSTRING::from(endings.iter().map(|ending| format!("*.{ending}")).collect::<Vec<_>>().join(";"));
        let types = [COMDLG_FILTERSPEC { pszName: PCWSTR(words.as_ptr()), pszSpec: PCWSTR(pattern.as_ptr()) }];
        let Ok(options) = dialog.GetOptions() else { return Choice::Unavailable };
        let set = dialog.SetFileTypes(&types).is_ok()
            && dialog.SetOptions(options | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM).is_ok();
        if !set {
            return Choice::Unavailable;
        }
        match dialog.Show(None) {
            Ok(()) => {}
            Err(e) if u32::from_ne_bytes(e.code().0.to_ne_bytes()) == CANCELLED => return Choice::Cancelled,
            Err(_) => return Choice::Unavailable,
        }
        let Ok(item) = dialog.GetResult() else { return Choice::Unavailable };
        let Ok(path) = item.GetDisplayName(SIGDN_FILESYSPATH) else { return Choice::Unavailable };
        let text = path.to_string();
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        text.map_or(Choice::Unavailable, |text| Choice::Path(PathBuf::from(text)))
        }
    }

    fn show(export: &Export) -> Choice {
        // SAFETY: the strings handed to the window outlive the calls that
        // read them; the path the window returns is freed once, after reading.
        unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) else {
            return Choice::Unavailable;
        };
        let name = HSTRING::from(export.name);
        let words = HSTRING::from(export.kind_words);
        let pattern = HSTRING::from(format!("*.{}", export.ending));
        let ending = HSTRING::from(export.ending);
        let types = [COMDLG_FILTERSPEC { pszName: PCWSTR(words.as_ptr()), pszSpec: PCWSTR(pattern.as_ptr()) }];
        let Ok(options) = dialog.GetOptions() else { return Choice::Unavailable };
        let set = dialog.SetFileName(&name).is_ok()
            && dialog.SetFileTypes(&types).is_ok()
            && dialog.SetDefaultExtension(&ending).is_ok()
            && dialog.SetOptions(options | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM).is_ok();
        if !set {
            return Choice::Unavailable;
        }
        match dialog.Show(None) {
            Ok(()) => {}
            Err(e) if u32::from_ne_bytes(e.code().0.to_ne_bytes()) == CANCELLED => return Choice::Cancelled,
            Err(_) => return Choice::Unavailable,
        }
        let Ok(item) = dialog.GetResult() else { return Choice::Unavailable };
        let Ok(path) = item.GetDisplayName(SIGDN_FILESYSPATH) else { return Choice::Unavailable };
        let text = path.to_string();
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        text.map_or(Choice::Unavailable, |text| Choice::Path(PathBuf::from(text)))
        }
    }
}

#[cfg(target_os = "macos")]
mod mac_dialog {
    use super::{Choice, Export};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSSavePanel};
    use objc2_foundation::NSString;
    use std::path::PathBuf;

    pub(super) fn choose(export: &Export) -> Choice {
        let Some(mtm) = MainThreadMarker::new() else { return Choice::Unavailable };
        let panel = NSSavePanel::savePanel(mtm);
        panel.setNameFieldStringValue(&NSString::from_str(export.name));
        panel.setCanCreateDirectories(true);
        if panel.runModal() != NSModalResponseOK {
            return Choice::Cancelled;
        }
        match panel.URL().and_then(|url| url.path()) {
            Some(path) => Choice::Path(PathBuf::from(path.to_string())),
            None => Choice::Unavailable,
        }
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
mod linux_dialog {
    use super::{Choice, Export};
    use std::path::PathBuf;
    use std::process::Command;

    /// The first of the programs that is there answers. Exit 1 is a cancel; a
    /// program that is not there is tried no further.
    fn ask(tries: [(&str, Vec<String>); 2]) -> Choice {
        for (program, args) in tries {
            let Ok(out) = Command::new(program).args(&args).output() else { continue };
            if out.status.success() {
                let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
                return if path.is_absolute() { Choice::Path(path) } else { Choice::Unavailable };
            }
            return if out.status.code() == Some(1) { Choice::Cancelled } else { Choice::Unavailable };
        }
        Choice::Unavailable
    }

    /// The same two programs, asked for a file that is there.
    pub(super) fn open(endings: &[&str]) -> Choice {
        let start = super::downloads().unwrap_or_default();
        let start = format!("{}/", start.to_string_lossy());
        let filter = endings.iter().map(|ending| format!("*.{ending}")).collect::<Vec<_>>().join(" ");
        let tries: [(&str, Vec<String>); 2] = [
            ("/usr/bin/zenity", vec!["--file-selection".into(), format!("--filename={start}"), format!("--file-filter={filter}")]),
            ("/usr/bin/kdialog", vec!["--getopenfilename".into(), start.clone(), filter.clone()]),
        ];
        ask(tries)
    }

    /// The same two programs, asked for a folder.
    pub(super) fn folder() -> Choice {
        let start = format!("{}/", super::downloads().unwrap_or_default().to_string_lossy());
        let tries: [(&str, Vec<String>); 2] = [
            ("/usr/bin/zenity", vec!["--file-selection".into(), "--directory".into(), format!("--filename={start}")]),
            ("/usr/bin/kdialog", vec!["--getexistingdirectory".into(), start]),
        ];
        ask(tries)
    }

    /// zenity (GNOME and most others), then kdialog (KDE).
    pub(super) fn choose(export: &Export) -> Choice {
        let start = super::downloads().unwrap_or_default().join(export.name);
        let start = start.to_string_lossy().into_owned();
        let filter = format!("*.{}", export.ending);
        let tries: [(&str, Vec<String>); 2] = [
            ("/usr/bin/zenity", vec!["--file-selection".into(), "--save".into(), "--confirm-overwrite".into(), format!("--filename={start}"), format!("--file-filter={filter}")]),
            ("/usr/bin/kdialog", vec!["--getsavefilename".into(), start.clone(), filter.clone()]),
        ];
        ask(tries)
    }
}
