//! One empty file per existing wallet. Its timestamp records a confirmed UI
//! failure. A normal Android process eviction must not manufacture a crash.
use std::{fs, path::{Path, PathBuf}, time::UNIX_EPOCH};

const FILE: &str = "last-ui-failure";

fn path(profile: &Path) -> Option<PathBuf> {
    let dir = fs::symlink_metadata(profile).ok()?;
    if !dir.is_dir() || !fs::symlink_metadata(profile.join("profile.json")).ok()?.is_file() {
        return None;
    }
    Some(profile.join(FILE))
}

pub(crate) fn record(profile: &Path) -> std::io::Result<()> {
    let Some(dest) = path(profile) else { return Ok(()) };
    let marker = tempfile::NamedTempFile::new_in(profile)?;
    marker.as_file().sync_all()?;
    marker.persist(dest).map_err(|err| err.error)?;
    super::sync_settings_directory(profile)
}

pub(crate) fn time(profile: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(path(profile)?).ok()?;
    if !meta.is_file() || meta.len() != 0 { return None; }
    Some(meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

pub(super) struct WindowRun<'a>(pub Option<&'a Path>);

impl WindowRun<'_> {
    pub fn failed(&self) {
        if let Some(profile) = super::live::diagnostic_profile(self.0) {
            let _ = record(&profile);
        }
    }
}

impl Drop for WindowRun<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() { self.failed(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_start_failure_is_recorded_across_process_exit() -> Result<(), Box<dyn std::error::Error>> {
        const CHILD: &str = "GRINSIGHT_TEST_FAILED_WINDOW";
        if std::env::var_os(CHILD).as_deref() == Some(std::ffi::OsStr::new("1")) {
            struct BrokenWindow;
            impl slint::platform::Platform for BrokenWindow {
                fn create_window_adapter(&self) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
                    Err("synthetic display unavailable".into())
                }
            }
            assert_eq!(fs::read("profile.json")?, b"window failure fixture");
            slint::platform::set_platform(Box::new(BrokenWindow))?;
            super::super::run_window(&crate::Args {
                host_args: vec!["--profile".into(), ".".into()], ..Default::default()
            });
            return Err("the unavailable display should terminate the window process".into());
        }
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("profile.json"), b"window failure fixture")?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "last_ui_failure::tests::window_start_failure_is_recorded_across_process_exit"])
            .current_dir(dir.path()).env(CHILD, "1").output()?;
        assert_eq!(child.status.code(), Some(1));
        assert!(time(dir.path()).is_some());
        assert_eq!(fs::read(dir.path().join(FILE))?, b"");
        Ok(())
    }

    #[test]
    fn only_a_confirmed_window_failure_leaves_one_empty_record_in_its_profile() -> std::io::Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        record(a.path())?;
        assert!(!a.path().join(FILE).exists());
        for dir in [a.path(), b.path()] { fs::write(dir.join("profile.json"), b"test")?; }
        drop(WindowRun(Some(a.path())));
        assert!(time(a.path()).is_none());
        let panic = std::panic::catch_unwind(|| {
            let _run = WindowRun(Some(a.path()));
            std::panic::resume_unwind(Box::new("synthetic window failure"));
        });
        assert!(panic.is_err());
        assert!(time(a.path()).is_some());
        record(a.path())?;
        assert_eq!(fs::read(a.path().join(FILE))?, b"");
        assert_eq!(fs::read_dir(a.path())?.count(), 2);
        assert!(time(b.path()).is_none());
        fs::write(b.path().join(FILE), b"unrecognized contents")?;
        assert!(time(b.path()).is_none());
        Ok(())
    }
}
