//! Android: whether the window may be captured.
//!
//! The activity keeps the window closed to screenshots, screen recording
//! and the list of recent apps unless one file exists in the app's private
//! folder. The window makes that file only while the owner has allowed
//! screenshots and nothing secret is shown, and removes it before a secret
//! appears. A file that cannot be removed is reported, and the window keeps
//! its own cover over the secret.
//!
//! Elsewhere there is no such folder and nothing is done.

use std::cell::OnceCell;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

/// The name the activity looks for (`ScreenGuard.java`).
const OPEN: &str = "screens-open";

thread_local! {
    static PRIVATE_FILES: OnceCell<PathBuf> = const { OnceCell::new() };
}

#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn init(path: PathBuf) {
    PRIVATE_FILES.with(|dir| { let _ = dir.set(path); });
}

/// Open the window to screenshots, or close it. `false`: the request could
/// not be written down, and the window is in the state it was in.
pub(crate) fn set(open: bool) -> bool {
    PRIVATE_FILES.with(|dir| {
        let Some(dir) = dir.get() else { return true };
        if open {
            // moved into place, so the activity sees one finished file
            let Ok(mut mark) = tempfile::NamedTempFile::new_in(dir) else { return false };
            mark.write_all(b"1").is_ok() && mark.persist(dir.join(OPEN)).is_ok()
        } else {
            match std::fs::remove_file(dir.join(OPEN)) {
                Ok(()) => true,
                Err(gone) => gone.kind() == ErrorKind::NotFound,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{init, set, OPEN};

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
}
