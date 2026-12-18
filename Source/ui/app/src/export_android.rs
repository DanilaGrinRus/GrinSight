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
    request_bytes(export.name, export.mime, &export.bytes)
}

pub(crate) fn private_files() -> Option<PathBuf> {
    PRIVATE_FILES.with(|dir| dir.get().cloned())
}

/// The host has already sealed the file in a private subdirectory on the
/// same filesystem. Publish a link, not another in-memory copy of up to 64 MiB.
pub(crate) fn request_transfer(file: &std::path::Path) -> bool {
    let Some(dir) = private_files() else { return false };
    let content = dir.join("export-content");
    let ask = dir.join("export-request");
    if content.try_exists().unwrap_or(true) || ask.try_exists().unwrap_or(true)
        || dir.join("export-result").try_exists().unwrap_or(true) {
        return false;
    }
    let Ok(mut request) = tempfile::NamedTempFile::new_in(&dir) else { return false };
    if request.write_all(b"grinsight-profile.gst\napplication/octet-stream\n").is_err()
        || fs::hard_link(file, &content).is_err() {
        return false;
    }
    if request.persist_noclobber(ask).is_err() {
        let _ = fs::remove_file(content);
        return false;
    }
    true
}

pub(crate) fn request_bytes(name: &str, mime: &str, bytes: &[u8]) -> bool {
    PRIVATE_FILES.with(|dir| {
        let Some(dir) = dir.get() else { return false };
        // A pending picker or Downloads write owns the only payload slot.
        // Java atomically renames content to result. Check in that order
        // so a handoff in the middle of the checks cannot look idle.
        if ["export-content", "export-request", "export-result"]
            .iter().any(|name| dir.join(name).try_exists().unwrap_or(true)) {
            return false;
        }
        let staged = |name: &str, bytes: &[u8]| -> bool {
            let Ok(mut file) = tempfile::NamedTempFile::new_in(dir) else { return false };
            file.write_all(bytes).is_ok() && file.persist(dir.join(name)).is_ok()
        };
        if !staged("export-content", bytes) { return false; }
        if !staged("export-request", format!("{name}\n{mime}\n").as_bytes()) {
            let _ = fs::remove_file(dir.join("export-content"));
            return false;
        }
        true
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
        file.ok()?.take(64).read_to_string(&mut word).ok()?;
        if word.strip_prefix("grinsight-network-").and_then(|s| s.strip_suffix(".txt"))
            .is_some_and(|digits| (1..=19).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())) {
            return Some(word);
        }
        matches!(word.as_str(), "saved" | "downloaded" | "cancelled" | "failed" | "selected" | "photo" | "too-large").then_some(word)
    })
}
