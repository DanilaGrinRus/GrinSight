//! Recognize older release layouts and validate portable startup.
use crate::Args;
#[cfg(target_os = "linux")]
use fly_update::version;
#[cfg(any(windows, target_os = "linux"))]
use std::{
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub(crate) enum Target {
    #[cfg(windows)]
    WindowsSetup,
    #[cfg(windows)]
    WindowsPortable { launcher: PathBuf },
    #[cfg(target_os = "linux")]
    LinuxTar { program: PathBuf },
    #[cfg(target_os = "linux")]
    LinuxDeb,
    #[cfg(target_os = "linux")]
    LinuxRpm,
    #[cfg(target_os = "macos")]
    MacOs,
    #[cfg(target_os = "android")]
    Android,
}
#[cfg(target_os = "linux")]
const LINUX_PACKAGE_MARKER: &str = "update-package-format";
#[cfg(windows)]
const PORTABLE_EXE: &str = "GRINSIGHT_PORTABLE_EXE";
#[cfg(windows)]
const PORTABLE_PID: &str = "GRINSIGHT_PORTABLE_PID";

#[cfg(not(target_os = "android"))]
impl Target {
    /// The package of a release for this copy of the program.
    pub(crate) fn asset(&self) -> Option<fly_update::Asset> {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        use fly_update::Asset;
        #[allow(unreachable_patterns)]
        match self {
            #[cfg(windows)]
            Self::WindowsSetup => Some(Asset::WindowsSetup),
            #[cfg(windows)]
            Self::WindowsPortable { .. } => Some(Asset::WindowsPortable),
            // the edition for older systems is built without Skia
            #[cfg(target_os = "linux")]
            Self::LinuxTar { .. } => Some(if cfg!(feature = "linux-skia") { Asset::LinuxTarGz } else { Asset::LinuxCompatTarGz }),
            #[cfg(target_os = "linux")]
            Self::LinuxDeb => Some(if cfg!(feature = "linux-skia") { Asset::LinuxDeb } else { Asset::LinuxCompatDeb }),
            #[cfg(target_os = "linux")]
            Self::LinuxRpm => Some(if cfg!(feature = "linux-skia") { Asset::LinuxRpm } else { Asset::LinuxCompatRpm }),
            #[cfg(target_os = "macos")]
            Self::MacOs => Some(Asset::MacOsDmg),
            _ => None,
        }
    }
}

pub(crate) fn target(args: &Args) -> Option<Target> {
    #[cfg(windows)]
    {
        let executable = std::env::current_exe().ok()?;
        let base = executable.parent()?;
        if plain_file(&base.join(crate::INSTALLED_MARK)).is_ok() {
            return Some(Target::WindowsSetup);
        }
        let launcher = PathBuf::from(std::env::var_os(PORTABLE_EXE)?);
        let predecessor = std::env::var(PORTABLE_PID).ok()?.parse::<u32>().ok()?;
        let profile = args.host_args.windows(2).find_map(|option| match option {
            [key, value] if key == "--profile" => Some(Path::new(value)),
            _ => None,
        })?;
        let data = launcher.parent()?.join("data");
        let owned_profile = profile.starts_with(&data)
            || matches!((profile.canonicalize(), data.canonicalize()),
                (Ok(profile), Ok(data)) if profile.starts_with(&data));
        if predecessor == 0
            || launcher == executable
            || !owned_profile
            || profile
                .components()
                .any(|part| matches!(part, Component::ParentDir))
            || !launcher.extension()?.eq_ignore_ascii_case("exe")
            || plain_file(&launcher).is_err()
        {
            return None;
        }
        Some(Target::WindowsPortable { launcher })
    }
    #[cfg(target_os = "linux")]
    {
        if !cfg!(target_arch = "x86_64") {
            return None;
        }
        let program = std::env::current_exe().ok()?;
        let base = program.parent()?;
        if args.installed_layout {
            return match read_small(&base.join(LINUX_PACKAGE_MARKER)).ok()?.as_str() {
                "deb\n" => Some(Target::LinuxDeb),
                "rpm\n" => Some(Target::LinuxRpm),
                _ => None,
            };
        }
        // An extracted tarball runs its actual binary outside a system
        // installation. Recognize the bundle before touching any files.
        if !linux::unpacked_program(&program) || linux::bundle(&program).is_err() {
            return None;
        }
        Some(Target::LinuxTar { program })
    }
    #[cfg(target_os = "macos")]
    {
        let _ = args;
        Some(Target::MacOs)
    }
    #[cfg(target_os = "android")]
    {
        let _ = args;
        cfg!(target_arch = "aarch64").then_some(Target::Android)
    }
    #[cfg(not(any(
        windows,
        target_os = "linux",
        target_os = "macos",
        target_os = "android"
    )))]
    {
        let _ = args;
        None
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn plain(path: &Path) -> io::Result<Metadata> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(io::Error::other(
            "installation path is not absolute and normalized",
        ));
    }
    let file = fs::symlink_metadata(path)?;
    for part in path.ancestors().filter(|part| !part.as_os_str().is_empty()) {
        // A Windows drive prefix is not a directory entry.
        if matches!(
            (part.components().next(), part.components().nth(1)),
            (Some(Component::Prefix(_)), None)
        ) {
            continue;
        }
        let metadata = fs::symlink_metadata(part)?;
        let linked = metadata.is_symlink();
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            linked || metadata.file_attributes() & 0x400 != 0
        };
        if linked {
            return Err(io::Error::other("installation path contains a link"));
        }
    }
    Ok(file)
}

#[cfg(any(windows, target_os = "linux"))]
fn plain_file(path: &Path) -> io::Result<Metadata> {
    let metadata = plain(path)?;
    if !metadata.is_file() {
        return Err(io::Error::other("installation path is not a regular file"));
    }
    Ok(metadata)
}

#[cfg(any(windows, target_os = "linux"))]
fn open_readonly(path: &Path) -> io::Result<File> {
    plain_file(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1).custom_flags(0x0020_0000); // FILE_SHARE_READ | OPEN_REPARSE_POINT (flags)
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        options.custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    }
    let file = options.open(path)?;
    // the path was checked above; what was opened must still be a file
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a plain update file"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let meta = file.metadata()?;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("expected a plain update file"));
        }
    }
    Ok(file)
}

#[cfg(any(windows, target_os = "linux"))]
fn read_small(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    open_readonly(path)?.take(96).read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(any(windows, target_os = "linux"))]
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().into();
    name.push(suffix);
    name.into()
}

#[cfg(any(windows, target_os = "linux"))]
fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(
        path.parent()
            .ok_or_else(|| io::Error::other("missing directory"))?,
    )?
    .sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
fn remove_optional(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn portable_lock(program: &Path) -> io::Result<File> {
    let path = with_suffix(program, ".update-lock");
    match path.symlink_metadata() {
        Ok(_) => {
            plain_file(&path)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    lock.try_lock().map_err(io::Error::other)?;
    Ok(lock)
}

#[cfg(target_os = "linux")]
pub(crate) fn await_update_parent(mut input: impl io::Read) -> bool {
    matches!(input.read(&mut [0]), Ok(0))
}

#[cfg(any(windows, target_os = "linux"))]
fn clear_portable_backups(program: &Path, paths: impl IntoIterator<Item = PathBuf>) {
    let receipt = with_suffix(program, ".update-receipt");
    if !receipt.is_file() {
        return;
    }
    let Ok(_lock) = portable_lock(program) else {
        return;
    };
    if !read_small(&receipt).is_ok_and(|version| version == crate::APP_VERSION) {
        return;
    }
    for path in paths {
        let backup = with_suffix(&path, ".old");
        match plain_file(&backup) {
            Ok(_) if remove_optional(&backup).is_ok() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return, // next startup can retry, retaining the receipt
        }
    }
    let _ = remove_optional(&receipt);
}

/// Refuse startup of a tar bundle that could contain a partial update.
#[cfg(target_os = "linux")]
pub(crate) fn check_portable_startup() -> io::Result<()> {
    let program = std::env::current_exe()?;
    if !linux::unpacked_program(&program) {
        return Ok(());
    }
    linux::check_startup(&program)
}

pub(crate) fn finish_startup(args: &Args) {
    match target(args) {
        #[cfg(windows)]
        Some(Target::WindowsPortable { launcher, .. }) => {
            clear_portable_backups(&launcher, [launcher.clone()])
        }
        #[cfg(target_os = "linux")]
        Some(Target::LinuxTar { program }) => {
            let Some(base) = linux::archive_root(&program) else {
                return;
            };
            clear_portable_backups(
                &program,
                linux::FILES
                    .into_iter()
                    .chain([linux::EXCHANGE])
                    .map(|name| base.join(name)),
            );
        }
        _ => {}
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    pub(super) const EXCHANGE: &str = "lib/grinsight-wallet/bin/grinsight-exchange";
    pub(super) const FILES: [&str; 16] = [
        "lib/grinsight-wallet/grinsight",
        "lib/grinsight-wallet/bin/grinsight-host",
        "lib/grinsight-wallet/bin/grinsight-chain",
        "lib/grinsight-wallet/bin/grinsight-mailbox",
        "lib/grinsight-wallet/bin/grinsight-board",
        "lib/grinsight-wallet/bin/grinsight-onion",
        "lib/grinsight-wallet/bin/lyrebird",
        "bin/grinsight-wallet",
        "share/applications/grinsight-wallet.desktop",
        "share/doc/grinsight-wallet/LICENSE-lyrebird.txt",
        "share/doc/grinsight-wallet/copyright",
        "share/licenses/grinsight-wallet/LICENSE-GPL-3.0.txt",
        "share/licenses/grinsight-wallet/LICENSE-Inter.txt",
        "share/licenses/grinsight-wallet/LICENSE-DejaVu.txt",
        "share/licenses/grinsight-wallet/LICENSE-WalletCJK.txt",
        "share/pixmaps/grinsight-wallet.png",
    ];
    const ROOT: &str = "usr";

    pub(super) fn archive_root(program: &Path) -> Option<&Path> {
        program
            .ancestors()
            .nth(3)
            .filter(|path| path.ends_with(ROOT))
    }

    pub(super) fn unpacked_program(program: &Path) -> bool {
        program.ends_with("usr/lib/grinsight-wallet/grinsight")
            && program != Path::new("/usr/lib/grinsight-wallet/grinsight")
            && program.parent().is_some_and(|base| {
                matches!(base.join(LINUX_PACKAGE_MARKER).symlink_metadata(),
                    Err(error) if error.kind() == io::ErrorKind::NotFound)
            })
            && plain_file(program).is_ok()
    }

    pub(super) fn bundle(program: &Path) -> io::Result<()> {
        let base =
            archive_root(program).ok_or_else(|| io::Error::other("unexpected archive layout"))?;
        FILES
            .into_iter()
            .try_for_each(|name| plain_file(&base.join(name)).map(|_| ()))
    }

    pub(super) fn check_startup(program: &Path) -> io::Result<()> {
        let receipt = with_suffix(program, ".update-receipt");
        let rollback = with_suffix(program, ".update-rollback");
        if matches!(receipt.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
            && matches!(rollback.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            return Ok(());
        }
        let _lock = portable_lock(program)?;
        match rollback.symlink_metadata() {
            Ok(_) => return Err(io::Error::other("portable rollback marker found")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let receipt_version = match read_small(&receipt) {
            Ok(record) => record,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        // These markers describe progress. They do not authenticate .old
        // files and cannot authorize their promotion or execution.
        match (version(&receipt_version), version(crate::APP_VERSION)) {
            (Some(receipt), Some(current)) if receipt <= current => bundle(program),
            _ => Err(io::Error::other("portable update may be incomplete")),
        }
    }

    #[cfg(test)]
    fn startup_fixture(base: &Path) -> io::Result<(PathBuf, PathBuf)> {
        let program = base.join("lib/grinsight-wallet/grinsight");
        let profile = base.join("lib/grinsight-wallet/data/profile");
        let profile_parent = profile
            .parent()
            .ok_or_else(|| io::Error::other("no profile parent"))?;
        fs::create_dir_all(profile_parent)?;
        fs::write(&profile, b"untouched")?;
        for name in FILES {
            let target = base.join(name);
            let parent = target
                .parent()
                .ok_or_else(|| io::Error::other("no package parent"))?;
            fs::create_dir_all(parent)?;
            fs::write(&target, b"failed release")?;
            fs::write(with_suffix(&target, ".old"), name.as_bytes())?;
        }
        Ok((program, profile))
    }

    #[cfg(test)]
    #[test]
    fn portable_startup_does_not_promote_unverified_backups() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join(ROOT);
        let (program, profile) = startup_fixture(&base)?;
        let receipt = with_suffix(&program, ".update-receipt");
        let rollback = with_suffix(&program, ".update-rollback");

        assert!(check_startup(&program).is_ok());
        fs::write(&receipt, "999.0.0")?;
        assert!(check_startup(&program).is_err());
        fs::write(&receipt, crate::APP_VERSION)?;
        assert!(check_startup(&program).is_ok());
        fs::write(&rollback, crate::APP_VERSION)?;
        assert!(check_startup(&program).is_err());

        for name in FILES {
            let target = base.join(name);
            assert_eq!(fs::read(&target)?, b"failed release");
            assert_eq!(fs::read(with_suffix(&target, ".old"))?, name.as_bytes());
        }
        assert_eq!(fs::read(&profile)?, b"untouched");
        assert!(receipt.exists());
        assert!(rollback.exists());
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn incomplete_portable_bundle_requires_a_verified_reinstall() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join(ROOT);
        let (program, _) = startup_fixture(&base)?;
        let receipt = with_suffix(&program, ".update-receipt");
        fs::write(&receipt, crate::APP_VERSION.as_bytes())?;
        let helper = base.join("lib/grinsight-wallet/bin/grinsight-host");
        fs::remove_file(&helper)?;

        assert!(check_startup(&program).is_err());
        assert!(!helper.exists());
        assert!(with_suffix(&helper, ".old").is_file());
        assert_eq!(fs::read(&program)?, b"failed release");
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn successful_linux_startup_cleans_only_the_backup() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join(ROOT);
        let (program, profile) = startup_fixture(&base)?;
        let receipt = with_suffix(&program, ".update-receipt");
        fs::write(&receipt, crate::APP_VERSION)?;
        clear_portable_backups(&program, FILES.into_iter().map(|name| base.join(name)));
        assert!(!receipt.exists());
        for name in FILES {
            let target = base.join(name);
            assert_eq!(fs::read(&target)?, b"failed release");
            assert!(!with_suffix(&target, ".old").exists());
        }
        assert_eq!(fs::read(&profile)?, b"untouched");
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn new_linux_window_waits_for_the_old_hosts_pipe() -> io::Result<()> {
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        let (parent, child) = UnixStream::pair()?;
        child.set_read_timeout(Some(Duration::from_secs(2)))?;
        let (reader, started) = std::sync::mpsc::channel();
        let (result, released) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = reader.send(());
            let _ = result.send(await_update_parent(child));
        });
        started
            .recv_timeout(Duration::from_secs(1))
            .map_err(io::Error::other)?;
        assert!(released.try_recv().is_err());
        drop(parent);
        assert!(released
            .recv_timeout(Duration::from_secs(2))
            .map_err(io::Error::other)?);
        Ok(())
    }
}
