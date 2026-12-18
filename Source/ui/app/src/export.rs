//! 0.5.1: a contact card or a QR code saved where its owner chooses: the
//! system's "Save as" window on Windows, macOS and Linux (zenity or kdialog),
//! the system's choice of a place on Android (`export_android`). Where no such
//! window can be shown, the file goes to the user's Downloads folder and the
//! window says where.
//!
//! What is saved is public: the card's text, the contact book (cards one a
//! line), or the picture of a text the window already shows. Nothing secret goes through here.
use std::path::{Path, PathBuf};

/// What one export writes.
pub(crate) struct Export {
    pub bytes: Vec<u8>,
    /// The name offered in the window.
    pub name: &'static str,
    pub ending: &'static str,
    /// The type the Android window of places is given.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub mime: &'static str,
    /// What the file is, for the window's list of types.
    pub kind_words: &'static str,
}

/// Pixels a module in a saved QR code: large enough to print and to scan
/// from a screen.
const QR_ZOOM: usize = 8;
/// The longest text taken for a file.
const MAX_TEXT: usize = 16 * 1024;
/// The longest contact book: the cards, and with them the conversations.
const MAX_BOOK: usize = 40 * 1024 * 1024;

/// The bytes of an export: "card" is the card's text, "qr" the picture of
/// the QR code of a text.
pub(crate) fn prepare(kind: &str, text: &str) -> Option<Export> {
    match kind {
        "card" => {
            let text = text.trim();
            (!text.is_empty() && text.len() <= MAX_TEXT).then(|| Export {
                bytes: format!("{text}\n").into_bytes(),
                name: "grinsight-contact.txt",
                ending: "txt",
                mime: "text/plain",
                kind_words: "Text",
            })
        }
        // 0.5.2: the contact book: public cards, one a line
        "book" | "network" => {
            let text = text.trim();
            (!text.is_empty() && text.len() <= MAX_BOOK).then(|| Export {
                bytes: format!("{text}\n").into_bytes(),
                name: if kind == "network" { "grinsight-network.txt" } else { "grinsight-contacts.txt" },
                ending: "txt",
                mime: "text/plain",
                kind_words: "Text",
            })
        }
        "qr" => crate::qr::grid(text).and_then(|grid| grid.png(QR_ZOOM)).map(|png| Export {
            bytes: png,
            name: "grinsight-qr.png",
            ending: "png",
            mime: "image/png",
            kind_words: "PNG",
        }),
        _ => None,
    }
}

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

/// The user's Downloads folder, if there is one.
pub(crate) fn downloads() -> Option<PathBuf> {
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
    std::fs::write(path, bytes)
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
    use windows::Win32::UI::Shell::{FileSaveDialog, IFileSaveDialog, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, SIGDN_FILESYSPATH};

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

    /// zenity (GNOME and most others), then kdialog (KDE). Exit 1 is a
    /// cancel; a program that is not there is tried no further.
    pub(super) fn choose(export: &Export) -> Choice {
        let start = super::downloads().unwrap_or_default().join(export.name);
        let start = start.to_string_lossy().into_owned();
        let filter = format!("*.{}", export.ending);
        let tries: [(&str, Vec<String>); 2] = [
            ("/usr/bin/zenity", vec!["--file-selection".into(), "--save".into(), "--confirm-overwrite".into(), format!("--filename={start}"), format!("--file-filter={filter}")]),
            ("/usr/bin/kdialog", vec!["--getsavefilename".into(), start.clone(), filter.clone()]),
        ];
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn a_card_and_a_qr_code_are_prepared_and_written_without_writing_over() -> TestResult {
        let card = prepare("card", "  grinsight:contact?v=1&n=A&k=npub1x \n").checked()?;
        assert_eq!((card.bytes.as_slice(), card.name, card.mime), (&b"grinsight:contact?v=1&n=A&k=npub1x\n"[..], "grinsight-contact.txt", "text/plain"));
        assert!(prepare("card", " ").is_none());
        assert!(prepare("words", "anything").is_none());
        let qr = prepare("qr", "grinsight:contact?v=1&n=A").checked()?;
        assert!(qr.bytes.starts_with(&[0x89, b'P', b'N', b'G']) && qr.name.ends_with(".png"));
        assert!(prepare("qr", &"a".repeat(3000)).is_none());

        let dir = tempfile::tempdir().checked()?;
        let first = write_new(dir.path(), &card).checked()?;
        let second = write_new(dir.path(), &card).checked()?;
        assert_eq!(first.file_name().checked()?, "grinsight-contact.txt");
        assert_eq!(second.file_name().checked()?, "grinsight-contact (1).txt");
        assert_eq!(std::fs::read(&second).checked()?, card.bytes);
        write_chosen(&first, b"replaced").checked()?;
        assert_eq!(std::fs::read(&first).checked()?, b"replaced");
        Ok(())
    }
}
