//! 0.5.1: the Android side of saving a card or a QR picture where the owner
//! chooses. The bytes and a request go to the app's private files; the
//! activity opens the system's window of places (FileExports.java) and leaves
//! one word: saved, cancelled or failed.

use std::cell::OnceCell;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

thread_local! {
    static PRIVATE_FILES: OnceCell<PathBuf> = const { OnceCell::new() };
}

pub(crate) fn init(path: PathBuf) {
    PRIVATE_FILES.with(|dir| { let _ = dir.set(path); });
}

/// Leave the bytes, then the request: the activity reacts to the request.
pub(crate) fn request(export: &crate::export::Export) -> bool {
    PRIVATE_FILES.with(|dir| {
        let Some(dir) = dir.get() else { return false };
        let _ = fs::remove_file(dir.join("export-result"));
        let staged = |name: &str, bytes: &[u8]| -> bool {
            let Ok(mut file) = tempfile::NamedTempFile::new_in(dir) else { return false };
            file.write_all(bytes).is_ok() && file.persist(dir.join(name)).is_ok()
        };
        staged("export-content", &export.bytes)
            && staged("export-request", format!("{}\n{}\n", export.name, export.mime).as_bytes())
    })
}

/// The activity's word, once: "saved", "cancelled" or "failed".
pub(crate) fn take() -> Option<String> {
    PRIVATE_FILES.with(|dir| {
        let dir = dir.get()?;
        let taken = dir.join("export-taking");
        fs::rename(dir.join("export-result"), &taken).ok()?;
        let file = fs::File::open(&taken);
        let _ = fs::remove_file(&taken);
        let mut word = String::new();
        file.ok()?.take(16).read_to_string(&mut word).ok()?;
        matches!(word.as_str(), "saved" | "cancelled" | "failed").then_some(word)
    })
}
