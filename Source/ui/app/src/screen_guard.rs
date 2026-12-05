//! Android: whether the window may be captured.
//!
//! The activity keeps the window closed to screenshots, screen recording
//! and the list of recent apps unless one file exists in the app's private
//! folder. The window makes that file only while the owner has allowed
//! screenshots and nothing secret is shown, and removes it before a secret
//! appears.
//!
//! Removing the file is a request, not the closing itself: the activity
//! sets the system's flag a moment later. It says so with a second file,
//! written after the flag is set and taken away before the flag is cleared.
//! The window keeps its own cover over a secret until it reads that word;
//! no length of time stands in for it.
//!
//! Elsewhere there is no such folder and nothing is done.

use std::cell::OnceCell;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

/// The name the activity looks for (`ScreenGuard.java`).
const OPEN: &str = "screens-open";
/// The activity's word that the window is closed (`ScreenGuard.java`).
const CLOSED: &str = "screens-closed";

thread_local! {
    static PRIVATE_FILES: OnceCell<PathBuf> = const { OnceCell::new() };
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn init(path: PathBuf) {
    PRIVATE_FILES.with(|dir| { let _ = dir.set(path); });
}

fn gone(path: &std::path::Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

/// Open the window to screenshots, or close it. `false`: the request could
/// not be written down, and the window is in the state it was in.
pub(crate) fn set(open: bool) -> bool {
    PRIVATE_FILES.with(|dir| {
        let Some(dir) = dir.get() else { return true };
        if open {
            // The word that the window is closed belongs to the closing
            // before this opening: it goes first, so that the next closing
            // is confirmed by a word written after it.
            if !gone(&dir.join(CLOSED)) { return false; }
            // moved into place, so the activity sees one finished file
            let Ok(mut mark) = tempfile::NamedTempFile::new_in(dir) else { return false };
            mark.write_all(b"1").is_ok() && mark.persist(dir.join(OPEN)).is_ok()
        } else {
            gone(&dir.join(OPEN))
        }
    })
}

/// The system has the window closed to screenshots: the activity said so,
/// and the window is not asked to be open. Anything that cannot be read is
/// "not closed". Where no activity is asked there is nothing to wait for;
/// on a phone a missing folder is a failure and never a confirmation.
pub(crate) fn closed() -> bool {
    PRIVATE_FILES.with(|dir| {
        let Some(dir) = dir.get() else { return !cfg!(target_os = "android") };
        matches!(dir.join(OPEN).try_exists(), Ok(false)) && dir.join(CLOSED).is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::{closed, init, set, CLOSED, OPEN};

    /// The mark is there only while screenshots are open; closing twice,
    /// or closing what was never opened, is not a failure.
    #[test]
    fn the_mark_exists_only_while_the_window_is_open_to_screenshots() -> Result<(), Box<dyn std::error::Error>> {
        // without a private folder there is nothing to do, and that is not a failure
        assert!(std::thread::spawn(|| set(true) && set(false)).join().map_err(|_| "thread")?);
        let dir = tempfile::tempdir()?;
        init(dir.path().to_path_buf());
        let mark = dir.path().join(OPEN);
        assert!(set(false) && !mark.exists());
        assert!(set(true) && mark.is_file());
        assert!(set(true) && mark.is_file());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1, "no temporary file is left behind");
        assert!(set(false) && !mark.exists());
        assert!(set(false));
        Ok(())
    }

    /// Closed is the activity's word, and only a word given after the last
    /// opening: asking to close is not being closed, an open window is not
    /// closed whatever is written, and opening takes the old word away.
    #[test]
    fn the_window_is_closed_only_when_the_activity_said_so_after_the_last_opening() -> Result<(), Box<dyn std::error::Error>> {
        // A missing Android Activity receipt must keep secret content covered.
        assert_eq!(std::thread::spawn(closed).join().map_err(|_| "thread")?, !cfg!(target_os = "android"));
        let dir = tempfile::tempdir()?;
        init(dir.path().to_path_buf());
        let word = dir.path().join(CLOSED);
        // a start: asked to be closed, not yet said to be
        assert!(set(false));
        assert!(!closed(), "a request is not a confirmation");
        std::fs::write(&word, b"1")?;
        assert!(closed());
        // opened: the word of the closing before is gone with it
        assert!(set(true));
        assert!(!word.exists());
        assert!(!closed());
        // a word that arrives late, while the window is open, confirms nothing
        std::fs::write(&word, b"1")?;
        assert!(!closed());
        std::fs::remove_file(&word)?;
        // closed again: only the new word counts
        assert!(set(false));
        assert!(!closed());
        std::fs::write(&word, b"1")?;
        assert!(closed());
        // something else in the place of the word is not the word
        std::fs::remove_file(&word)?;
        std::fs::create_dir(&word)?;
        assert!(!closed());
        Ok(())
    }
}
