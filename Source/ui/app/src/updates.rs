//! Remove checked packages that were left behind: of this version or an older one.
use crate::{update_install, Args, APP_VERSION};
use fly_update::{Asset, MANIFEST_FILENAME, SIGNATURE_FILENAME};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) fn shared_tor(root: &Path) -> PathBuf {
    for old in [
        root.join("release-check").join("tor"),
        root.join("updates").join("tor"),
    ] {
        if old.is_dir() {
            let _ = std::fs::remove_dir_all(&old);
        }
    }
    root.join("release-tor")
}

fn open_lock(dir: &Path) -> io::Result<File> {
    check_dir(dir)?;
    let path = dir.join("download.lock");
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let lock = match options.create_new(true).open(&path) {
        Ok(first) => first,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            check_file(&path)?;
            options.create_new(false).open(&path)?
        }
        Err(e) => return Err(e),
    };
    let metadata = lock.metadata()?;
    if !metadata.is_file() || is_redirected(&metadata) {
        return Err(io::Error::other("unexpected update lock"));
    }
    lock.try_lock().map_err(io::Error::other)?;
    Ok(lock)
}

fn is_redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn check_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_redirected(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected update directory",
        ));
    }
    Ok(())
}

fn check_file(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || is_redirected(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected update file",
        ));
    }
    Ok(())
}

fn remove_package(dir: &Path, filename: &str) {
    if check_dir(dir).is_ok() {
        for name in [filename, MANIFEST_FILENAME, SIGNATURE_FILENAME] {
            let path = dir.join(name);
            if check_file(&path).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir(dir);
    }
}

/// A macOS package may stand under either of two names.
fn remove_ready(dir: &Path, asset: Asset, version: &str) {
    for name in asset.filenames(version).unwrap_or_default() {
        remove_package(dir, &name);
    }
}

fn clean_finished(dir: &Path) -> bool {
    let Ok(_lock) = open_lock(dir) else {
        return false;
    };
    let (Ok(entries), Some(current)) = (fs::read_dir(dir), fly_update::version(APP_VERSION)) else {
        return false;
    };
    let mut complete = true;
    for entry in entries.take(128).flatten() {
        let name = entry.file_name();
        let Some((version, kind)) = name
            .to_str()
            .and_then(|name| name.strip_prefix("verified-"))
            .and_then(|name| name.split_once('-'))
        else {
            continue;
        };
        let (Some(v), Some(asset)) = (fly_update::version(version), Asset::parse_kind(kind)) else {
            continue;
        };
        if v <= current && asset.filename(version).is_ok() {
            let path = entry.path();
            remove_ready(&path, asset, version);
            complete &= !path.exists();
        }
    }
    complete
}

pub(crate) fn clean_legacy(args: &Args) {
    if args.host.is_none()
        || !args.host_args.windows(2).any(|pair| matches!(pair, [flag, _] if flag == "--chain"))
        || update_install::target(args).is_none()
    {
        return;
    }
    let Some(settings) = crate::settings_path(args) else {
        return;
    };
    let Some(root) = settings.parent() else {
        return;
    };
    let dir = root.join("updates");
    // Cleanup is useful for a successful update even if the next build removes its key.
    if dir.is_dir() && !clean_finished(&dir) {
        // Setup may still be closing its executable when it starts the new
        // window. Try removing the now-obsolete payload after it has exited.
        let cleanup = dir.clone();
        let _ = std::thread::Builder::new()
            .name("clean-updates".into())
            .spawn(move || {
                for _ in 0..30 {
                    crate::clock::sleep(Duration::from_millis(500));
                    if clean_finished(&cleanup) {
                        break;
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn update_cleanup_does_not_create_a_dangling_lock_target() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let absent = dir.path().join("absent");
        std::os::unix::fs::symlink(&absent, dir.path().join("download.lock"))?;
        assert!(open_lock(dir.path()).is_err());
        assert!(!absent.exists());
        Ok(())
    }

    #[test]
    fn cleanup_keeps_unknown_and_future_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let other = dir.path().join("unrelated");
        let future = dir.path().join("verified-999.0.0-windows-setup");
        let old = dir.path().join("verified-0.4.9-windows-setup");
        fs::create_dir(&old)?;
        let asset = Asset::WindowsSetup
            .filename("0.4.9")
            .map_err(|_| io::Error::other("fixture"))?;
        fs::write(old.join(asset), b"obsolete")?;
        fs::write(&other, b"untouched")?;
        fs::create_dir(&future)?;
        assert!(clean_finished(dir.path()));
        assert!(!old.exists());
        assert!(future.exists());
        assert_eq!(fs::read(other)?, b"untouched");
        Ok(())
    }
}
