//! Platform handoff for a newer, signed release. Call after the wallet has locked.
use crate::Args;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_package;
use fly_update::Asset;
#[cfg(not(target_os = "android"))]
use fly_update::{version, VerifiedAsset};
#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
use std::ffi::OsString;
#[cfg(any(windows, target_os = "linux"))]
use std::io::{Read, Write};
#[cfg(not(target_os = "android"))]
use std::{
    fs::{self, File, Metadata},
    io::{self, Seek},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone)]
pub(crate) enum Target {
    #[cfg(windows)]
    WindowsSetup,
    #[cfg(windows)]
    WindowsPortable {
        launcher: PathBuf,
        predecessor: u32,
        restart: Vec<String>,
    },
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

#[cfg(not(target_os = "android"))]
pub(crate) enum InstallOutcome {
    /// The program can quit and let the new copy start.
    #[cfg(windows)]
    Exit,
    /// Release the new Linux window's stdin after our wallet host shuts down.
    #[cfg(target_os = "linux")]
    Restart(std::process::ChildStdin),
    /// The system still needs the verified file.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AwaitSystem,
}

#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstallError {
    UnverifiedFile,
    FileAccess,
    #[cfg(target_os = "linux")]
    BadArchive,
    #[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
    AnotherUpdate,
    StartFailed,
    #[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
    RollbackFailed,
}

#[cfg(target_os = "linux")]
const LINUX_PACKAGE_MARKER: &str = "update-package-format";
#[cfg(windows)]
const PORTABLE_EXE: &str = "GRINSIGHT_PORTABLE_EXE";
#[cfg(windows)]
const PORTABLE_PID: &str = "GRINSIGHT_PORTABLE_PID";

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
        let restart = args.host_args.windows(2).filter(|pair| {
            matches!(pair, [name, _] if matches!(name.as_str(), "--profile" | "--guard-dir" | "--previous-guard-dir"))
        }).flatten().cloned().collect();
        Some(Target::WindowsPortable {
            launcher,
            predecessor,
            restart,
        })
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

impl Target {
    pub(crate) fn asset(&self) -> Asset {
        match self {
            #[cfg(windows)]
            Self::WindowsSetup => Asset::WindowsSetup,
            #[cfg(windows)]
            Self::WindowsPortable { .. } => Asset::WindowsPortable,
            #[cfg(target_os = "linux")]
            Self::LinuxTar { .. } => Asset::LinuxTarGz,
            #[cfg(target_os = "linux")]
            Self::LinuxDeb => Asset::LinuxDeb,
            #[cfg(target_os = "linux")]
            Self::LinuxRpm => Asset::LinuxRpm,
            #[cfg(target_os = "macos")]
            Self::MacOs => Asset::MacOsDmg,
            #[cfg(target_os = "android")]
            Self::Android => Asset::AndroidArm64,
        }
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) fn install(
        &self,
        verified: &VerifiedAsset,
        downloaded: &Path,
    ) -> Result<InstallOutcome, InstallError> {
        if !matches!((version(verified.version()), version(crate::APP_VERSION)), (Some(next), Some(current)) if next > current)
            || verified.asset() != self.asset()
            || downloaded.file_name() != Some(verified.filename().as_ref())
        {
            return Err(InstallError::UnverifiedFile);
        }
        #[cfg(windows)]
        let _download_path = pin_directories(downloaded).map_err(|_| InstallError::FileAccess)?;
        let mut file = open_readonly(downloaded).map_err(|_| InstallError::FileAccess)?;
        verified
            .verify_reader(&mut file)
            .map_err(|_| InstallError::UnverifiedFile)?;
        file.rewind().map_err(|_| InstallError::FileAccess)?;
        match self {
            #[cfg(windows)]
            Self::WindowsSetup => {
                setup_command(downloaded)
                    .spawn()
                    .map_err(|_| InstallError::StartFailed)?;
                Ok(InstallOutcome::Exit)
            }
            #[cfg(windows)]
            Self::WindowsPortable {
                launcher,
                predecessor,
                restart,
            } => {
                let base = launcher.parent().ok_or(InstallError::FileAccess)?;
                let staged = tempfile::tempdir_in(base).map_err(|_| InstallError::FileAccess)?;
                let staged_file = staged.path().join("launcher.exe");
                copy_staged(&mut file, &staged_file)?;
                {
                    let _image = verified_program(&staged_file, verified)
                        .map_err(|_| InstallError::UnverifiedFile)?;
                    prepare_portable(&staged_file)?;
                }
                let replacement = Replacement::new(launcher.clone(), staged_file);
                install_portable(launcher, verified.version(), &[replacement], || {
                    let _image = verified_program(launcher, verified)?;
                    command(launcher)
                        .arg("--resume-update-after")
                        .arg(predecessor.to_string())
                        .args(restart)
                        .spawn()
                        .map(|_| ())
                })?;
                Ok(InstallOutcome::Exit)
            }
            #[cfg(target_os = "linux")]
            Self::LinuxTar { program } => {
                linux::install(program, file, verified.version()).map(InstallOutcome::Restart)
            }
            #[cfg(target_os = "linux")]
            Self::LinuxDeb | Self::LinuxRpm => open_package("/usr/bin/xdg-open", downloaded, &file),
            #[cfg(target_os = "macos")]
            Self::MacOs => open_package("/usr/bin/open", downloaded, &file),
        }
    }
}

#[cfg(not(target_os = "android"))]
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

#[cfg(not(target_os = "android"))]
pub(crate) fn plain_file(path: &Path) -> io::Result<Metadata> {
    let metadata = plain(path)?;
    if !metadata.is_file() {
        return Err(io::Error::other("installation path is not a regular file"));
    }
    Ok(metadata)
}

#[cfg(not(target_os = "android"))]
fn open_readonly(path: &Path) -> io::Result<File> {
    plain_file(path)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let file = {
        use rustix::fs::{open, Mode, OFlags};
        let fd = open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map_err(io::Error::from)?;
        let file = File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a plain update file"));
        }
        file
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let file = {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1).custom_flags(0x0020_0000); // FILE_SHARE_READ | OPEN_REPARSE_POINT (flags)
        }
        let file = options.open(path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("expected a plain update file"));
            }
        }
        file
    };
    Ok(file)
}

#[cfg(any(windows, target_os = "linux"))]
fn read_small(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    open_readonly(path)?.take(96).read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(not(target_os = "android"))]
fn command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

#[cfg(windows)]
fn setup_command(program: &Path) -> Command {
    let mut cmd = command(program);
    cmd.args([
        "/SILENT",
        "/SUPPRESSMSGBOXES",
        "/CLOSEAPPLICATIONS",
        "/UPDATE",
    ]);
    cmd
}

#[cfg(windows)]
fn prepare_portable(program: &Path) -> Result<(), InstallError> {
    use std::time::{Duration, Instant};

    let mut child = command(program)
        .arg("--prepare-only")
        .spawn()
        .map_err(|_| InstallError::StartFailed)?;
    let deadline = Duration::from_secs(120);
    let start = Instant::now();
    while start.elapsed() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(InstallError::StartFailed),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(InstallError::StartFailed)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_package(program: &str, package: &Path, verified_file: &File) -> Result<InstallOutcome, InstallError> {
    unix_package::check(package, verified_file, rustix::process::geteuid().as_raw())
        .map_err(|_| InstallError::UnverifiedFile)?;
    let status = command(Path::new(program))
        .arg(package)
        .status()
        .map_err(|_| InstallError::StartFailed)?;
    if status.success() {
        Ok(InstallOutcome::AwaitSystem)
    } else {
        Err(InstallError::StartFailed)
    }
}

#[cfg(windows)]
fn pin_directories(program: &Path) -> io::Result<Vec<File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    plain_file(program)?;
    let mut dirs = Vec::new();
    for path in program.ancestors().skip(1).collect::<Vec<_>>().into_iter().rev() {
        if path.parent().is_none() { continue; } // The volume root has no parent entry.
        let handle = fs::OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .share_mode(3) // READ | WRITE; keep this directory name stable.
            .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            .open(path)?;
        let meta = handle.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("update directory is not a plain directory"));
        }
        dirs.push(handle);
    }
    Ok(dirs)
}

#[cfg(windows)]
fn verified_program(path: &Path, verified: &VerifiedAsset) -> io::Result<(Vec<File>, File)> {
    let dirs = pin_directories(path)?;
    let mut file = open_readonly(path)?;
    verified.verify_reader(&mut file).map_err(io::Error::other)?;
    Ok((dirs, file))
}

#[cfg(windows)]
fn copy_staged(
    source: &mut File,
    staged: &Path,
) -> Result<(), InstallError> {
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(staged)
        .map_err(|_| InstallError::FileAccess)?;
    io::copy(source, &mut file).map_err(|_| InstallError::FileAccess)?;
    file.sync_all().map_err(|_| InstallError::FileAccess)
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().into();
    name.push(suffix);
    name.into()
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
struct Replacement {
    target: PathBuf,
    staged: PathBuf,
    backup: PathBuf,
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
impl Replacement {
    fn new(target: PathBuf, staged: PathBuf) -> Self {
        let backup = with_suffix(&target, ".old");
        Self {
            target,
            staged,
            backup,
        }
    }

    fn restore(&self) -> io::Result<()> {
        restore_backup(&self.backup, &self.target)
    }
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
fn backup_file(source: &Path, backup: &Path) -> io::Result<()> {
    match fs::hard_link(source, backup) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
        Err(_) => {} // FAT and other portable filesystems may not support hard links.
    }
    let parent = backup
        .parent()
        .ok_or_else(|| io::Error::other("missing directory"))?;
    let mut copy = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(source)?, copy.as_file_mut())?;
    copy.as_file()
        .set_permissions(fs::metadata(source)?.permissions())?;
    copy.as_file().sync_all()?;
    copy.persist_noclobber(backup)
        .map_err(|error| error.error)?;
    Ok(())
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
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

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
fn remove_optional(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
fn restore_backup(backup: &Path, target: &Path) -> io::Result<()> {
    fs::rename(backup, target)?;
    sync_parent(target)?;
    // On Unix, renaming onto a hard link of the same inode is a no-op.
    remove_optional(backup)
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
fn undo(done: &[&Replacement], failure: InstallError) -> InstallError {
    let mut failed = false;
    for replacement in done.iter().rev() {
        failed |= replacement.restore().is_err();
    }
    if failed {
        InstallError::RollbackFailed
    } else {
        failure
    }
}

#[cfg(any(windows, target_os = "linux", all(test, not(target_os = "android"))))]
fn swap<T>(
    replacements: &[Replacement],
    start: impl FnOnce() -> io::Result<T>,
) -> Result<T, InstallError> {
    for replacement in replacements {
        plain_file(&replacement.target).map_err(|_| InstallError::FileAccess)?;
        plain_file(&replacement.staged).map_err(|_| InstallError::FileAccess)?;
        if !matches!(replacement.backup.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            return Err(InstallError::AnotherUpdate);
        }
    }
    let mut done = Vec::new();
    for replacement in replacements {
        if backup_file(&replacement.target, &replacement.backup).is_err() {
            return Err(undo(&done, InstallError::FileAccess));
        }
        // Keep the old path runnable until the verified replacement takes its place.
        if sync_parent(&replacement.backup)
            .and_then(|()| fs::rename(&replacement.staged, &replacement.target))
            .is_err()
        {
            let failure = if remove_optional(&replacement.backup).is_ok() {
                InstallError::FileAccess
            } else {
                InstallError::RollbackFailed
            };
            return Err(undo(&done, failure));
        }
        done.push(replacement);
        if sync_parent(&replacement.target).is_err() {
            return Err(undo(&done, InstallError::FileAccess));
        }
    }
    start().map_err(|_| undo(&done, InstallError::StartFailed))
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
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    lock.try_lock().map_err(io::Error::other)?;
    Ok(lock)
}

#[cfg(any(windows, target_os = "linux"))]
fn same_contents(left: &Path, right: &Path) -> io::Result<bool> {
    use io::{BufRead, BufReader};

    let mut left = BufReader::new(open_readonly(left)?);
    let mut right = BufReader::new(open_readonly(right)?);
    loop {
        let chunk = left.fill_buf()?;
        if chunk != right.fill_buf()? {
            return Ok(false);
        }
        let count = chunk.len();
        if count == 0 {
            return Ok(true);
        }
        left.consume(count);
        right.consume(count);
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn clear_unapplied_update(
    receipt: &Path,
    replacements: &[Replacement],
) -> Result<(), InstallError> {
    if !read_small(receipt).is_ok_and(|record| record.is_empty() || version(&record).is_some()) {
        return Err(InstallError::AnotherUpdate);
    }
    let mut backups = Vec::new();
    for file in replacements {
        plain_file(&file.target).map_err(|_| InstallError::AnotherUpdate)?;
        match plain_file(&file.backup) {
            Ok(_) if same_contents(&file.backup, &file.target).is_ok_and(|same| same) => {
                backups.push(&file.backup);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(InstallError::AnotherUpdate),
        }
    }
    // No replacement took place, or all of them have already been restored.
    for backup in backups {
        remove_optional(backup).map_err(|_| InstallError::FileAccess)?;
    }
    remove_optional(receipt).map_err(|_| InstallError::FileAccess)
}

#[cfg(any(windows, target_os = "linux"))]
fn install_portable<T>(
    program: &Path,
    version: &str,
    replacements: &[Replacement],
    start: impl FnOnce() -> io::Result<T>,
) -> Result<T, InstallError> {
    let _lock = portable_lock(program).map_err(|_| InstallError::AnotherUpdate)?;
    let receipt = with_suffix(program, ".update-receipt");
    match receipt.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => clear_unapplied_update(&receipt, replacements)?,
        _ => return Err(InstallError::AnotherUpdate),
    }
    publish_update_marker(&receipt, version.as_bytes()).map_err(|_| InstallError::FileAccess)?;
    let result = swap(replacements, start);
    if !matches!(result, Ok(_) | Err(InstallError::RollbackFailed)) {
        let _ = remove_optional(&receipt);
    }
    result
}

#[cfg(any(windows, target_os = "linux"))]
fn publish_update_marker(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing directory"))?;
    let mut marker = tempfile::NamedTempFile::new_in(parent)?;
    marker.write_all(contents)?;
    marker.as_file().sync_all()?;
    marker
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    sync_parent(path)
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
                linux::FILES.into_iter().chain([linux::EXCHANGE]).map(|name| base.join(name)),
            );
        }
        _ => {}
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{collections::BTreeSet, os::unix::fs::PermissionsExt};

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
    const MAX_ARCHIVE_EXPANDED: u64 = 700 * 1024 * 1024;

    fn replacement_order(with_exchange: bool) -> impl Iterator<Item = &'static str> {
        // The entrypoint is replaced last. Startup of the predecessor fails
        // closed if the update was interrupted before reaching that step.
        FILES.into_iter().skip(1).chain(with_exchange.then_some(EXCHANGE)).chain(FILES.into_iter().take(1))
    }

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

    fn unpack(file: File, stage: &Path) -> Result<(), InstallError> {
        let mut archive =
            tar::Archive::new(flate2::read::GzDecoder::new(file).take(MAX_ARCHIVE_EXPANDED));
        let entries = archive.entries().map_err(|_| InstallError::BadArchive)?;
        let mut seen = BTreeSet::new();
        for entry in entries {
            let mut entry = entry.map_err(|_| InstallError::BadArchive)?;
            let raw_path = entry.path().map_err(|_| InstallError::BadArchive)?;
            if raw_path
                .components()
                .any(|item| !matches!(item, Component::Normal(_)))
            {
                return Err(InstallError::BadArchive);
            }
            let kind = entry.header().entry_type();
            if !kind.is_file() && !kind.is_dir() {
                return Err(InstallError::BadArchive);
            }
            let Ok(relative) = raw_path.strip_prefix(ROOT) else {
                continue;
            };
            let Some(name) = FILES.into_iter().chain([EXCHANGE]).find(|name| relative == Path::new(name)) else {
                if kind.is_file() && relative.starts_with("lib/grinsight-wallet/bin") {
                    return Err(InstallError::BadArchive);
                }
                continue;
            };
            if !kind.is_file()
                || !seen.insert(name)
                || entry.size() == 0
                || entry.size() > MAX_ARCHIVE_EXPANDED
            {
                return Err(InstallError::BadArchive);
            }
            let path = stage.join(name);
            let parent = path.parent().ok_or(InstallError::BadArchive)?;
            fs::create_dir_all(parent).map_err(|_| InstallError::FileAccess)?;
            let mut out = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)
                .map_err(|_| InstallError::FileAccess)?;
            let copied = io::copy(&mut entry, &mut out).map_err(|_| InstallError::BadArchive)?;
            if copied != entry.size() {
                return Err(InstallError::BadArchive);
            }
            let executable =
                name.starts_with("lib/grinsight-wallet/") || name == "bin/grinsight-wallet";
            let mode = if executable { 0o755 } else { 0o644 };
            out.set_permissions(fs::Permissions::from_mode(mode))
                .and_then(|()| out.sync_all())
                .map_err(|_| InstallError::FileAccess)?;
        }
        if !FILES.iter().all(|name| seen.contains(name)) {
            return Err(InstallError::BadArchive);
        }
        Ok(())
    }

    pub(super) fn install(
        program: &Path,
        file: File,
        version: &str,
    ) -> Result<std::process::ChildStdin, InstallError> {
        let base = archive_root(program).ok_or(InstallError::FileAccess)?;
        bundle(program).map_err(|_| InstallError::FileAccess)?;
        let staged = tempfile::tempdir_in(base).map_err(|_| InstallError::FileAccess)?;
        unpack(file, staged.path())?;
        let with_exchange = staged.path().join(EXCHANGE).is_file();
        let old_exchange = match base.join(EXCHANGE).symlink_metadata() {
            Ok(_) => { plain_file(&base.join(EXCHANGE)).map_err(|_| InstallError::FileAccess)?; true }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(_) => return Err(InstallError::FileAccess),
        };
        // Transactional replacement needs a predecessor for every file. A change
        // of the installed module set requires a fresh archive installation.
        if with_exchange != old_exchange { return Err(InstallError::BadArchive); }
        let replacements: Vec<_> = replacement_order(with_exchange)
            .map(|name| Replacement::new(base.join(name), staged.path().join(name)))
            .collect();
        install_portable(program, version, &replacements, || {
            let mut args = std::env::args_os().skip(1).peekable();
            if args
                .peek()
                .is_some_and(|mode| mode == "--await-update-parent")
            {
                let _ = args.next();
            }
            let mut child = command(program)
                .arg("--await-update-parent")
                .args(args)
                .stdin(Stdio::piped())
                .spawn()?;
            if let Some(pipe) = child.stdin.take() {
                Ok(pipe)
            } else {
                let _ = child.kill();
                let _ = child.wait();
                Err(io::Error::other(
                    "the restarted wallet's copy of the pipe is missing",
                ))
            }
        })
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
        publish_update_marker(&receipt, crate::APP_VERSION.as_bytes())?;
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

    #[cfg(test)]
    #[test]
    fn tar_requires_each_runtime_file_exactly_once() -> io::Result<()> {
        fn fixture(names: &[&str]) -> io::Result<File> {
            let mut output = tempfile::tempfile()?;
            let gzip = flate2::write::GzEncoder::new(&mut output, flate2::Compression::fast());
            let mut archive = tar::Builder::new(gzip);
            for name in names {
                let mut header = tar::Header::new_gnu();
                header.set_size(u64::try_from(name.len()).map_err(io::Error::other)?);
                header.set_mode(0o755);
                archive.append_data(&mut header, Path::new(ROOT).join(name), name.as_bytes())?;
            }
            archive.into_inner()?.finish()?;
            output.rewind()?;
            Ok(output)
        }

        let good = tempfile::tempdir()?;
        assert_eq!(unpack(fixture(&FILES)?, good.path()), Ok(()));
        for name in FILES {
            assert_eq!(fs::read(good.path().join(name))?, name.as_bytes());
        }
        let absent = tempfile::tempdir()?;
        let with_exchange = tempfile::tempdir()?;
        let modules: Vec<_> = FILES.into_iter().chain([EXCHANGE]).collect();
        assert_eq!(unpack(fixture(&modules)?, with_exchange.path()), Ok(()));
        assert_eq!(fs::read(with_exchange.path().join(EXCHANGE))?, EXCHANGE.as_bytes());
        let unknown = tempfile::tempdir()?;
        let unknown_names: Vec<_> = FILES.into_iter().chain(["lib/grinsight-wallet/bin/unmanaged"]).collect();
        assert_eq!(unpack(fixture(&unknown_names)?, unknown.path()), Err(InstallError::BadArchive));
        assert_eq!(
            unpack(fixture(&["lib/grinsight-wallet/grinsight"])?, absent.path()),
            Err(InstallError::BadArchive),
        );
        let duplicate = tempfile::tempdir()?;
        assert_eq!(
            unpack(
                fixture(&[
                    "lib/grinsight-wallet/grinsight",
                    "lib/grinsight-wallet/grinsight"
                ])?,
                duplicate.path()
            ),
            Err(InstallError::BadArchive),
        );
        Ok(())
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    const TEST_PORTABLE_READY: &str = "GRINSIGHT_TEST_PORTABLE_READY";

    #[test]
    fn portable_replaces_and_starts_the_new_copy() -> io::Result<()> {
        use std::{
            thread,
            time::{Duration, Instant},
        };

        if let Some(signal) = std::env::var_os(TEST_PORTABLE_READY) {
            let ready = PathBuf::from(signal);
            fs::write(&ready, b"running")?;
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                if ready.with_extension("stop").exists() {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(20));
            }
            return Err(io::Error::other("previous launcher was not released"));
        }
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("running.exe");
        let staged = dir.path().join("staged.exe");
        let ready = dir.path().join("predecessor.ready");
        let runner = std::env::current_exe()?;
        let old_size = fs::copy(&runner, &target)?;
        fs::copy(&runner, &staged)?;
        fs::OpenOptions::new()
            .append(true)
            .open(&staged)?
            .write_all(b"new fixture")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staged, fs::Permissions::from_mode(0o700))?;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o700))?;
        }
        let mut prior = command(&target)
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::portable_replaces_and_starts_the_new_copy"
                )
                .split_once("::")
                .map_or("", |(_, test)| test),
            ])
            .env(TEST_PORTABLE_READY, &ready)
            .spawn()?;
        let start = Instant::now();
        while !ready.exists() {
            if prior.try_wait()?.is_some() || start.elapsed() >= Duration::from_secs(5) {
                let _ = prior.kill();
                let _ = prior.wait();
                return Err(io::Error::other("test predecessor did not open"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        let replacement = Replacement::new(target.clone(), staged);
        let backup = replacement.backup.clone();
        let result = swap(&[replacement], || {
            command(&target).arg("--list").status().and_then(|status| {
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other("replacement did not run"))
                }
            })
        });
        fs::write(ready.with_extension("stop"), b"stop")?;
        assert!(prior.wait()?.success());
        assert_eq!(result, Ok(()));
        assert_eq!(fs::metadata(backup)?.len(), old_size);
        assert!(fs::metadata(target)?.len() > old_size);
        Ok(())
    }

    #[test]
    fn portable_restores_previous_copy_when_restart_fails() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("running.exe");
        let staged = dir.path().join("staged.exe");
        fs::write(&target, b"previous")?;
        fs::write(&staged, b"replacement")?;
        let replacement = Replacement::new(target.clone(), staged.clone());
        let backup = replacement.backup.clone();
        assert_eq!(
            swap(&[replacement], || Err::<(), _>(io::Error::other(
                "launch failed"
            ))),
            Err(InstallError::StartFailed)
        );
        assert_eq!(fs::read(target)?, b"previous");
        assert!(!staged.exists());
        assert!(!backup.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn portable_rolls_back_when_the_new_file_cannot_be_renamed() -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir()?;
        let target = dir.path().join("running.exe");
        let staged = dir.path().join("staged.exe");
        fs::write(&target, b"previous")?;
        fs::write(&staged, b"replacement")?;
        let _keep_staged_name = fs::OpenOptions::new().read(true).share_mode(1).open(&staged)?;
        let replacement = Replacement::new(target.clone(), staged);
        let backup = replacement.backup.clone();
        assert_eq!(
            swap(&[replacement], || Ok(())),
            Err(InstallError::FileAccess)
        );
        assert_eq!(fs::read(&target)?, b"previous");
        assert!(!backup.exists());
        Ok(())
    }

    #[test]
    fn portable_keeps_preexisting_backup() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("running.exe");
        let staged = dir.path().join("staged.exe");
        let replacement = Replacement::new(target.clone(), staged.clone());
        let backup = replacement.backup.clone();
        fs::write(&target, b"previous")?;
        fs::write(&staged, b"replacement")?;
        fs::write(&backup, b"unrelated")?;
        assert_eq!(
            swap(&[replacement], || Ok(())),
            Err(InstallError::AnotherUpdate)
        );
        assert_eq!(fs::read(target)?, b"previous");
        assert_eq!(fs::read(staged)?, b"replacement");
        assert_eq!(fs::read(backup)?, b"unrelated");
        Ok(())
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn portable_cleans_backup_only_for_the_started_version() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("running.exe");
        let staged = dir.path().join("staged.exe");
        fs::write(&target, b"previous")?;
        fs::write(&staged, b"replacement")?;
        let replacement = Replacement::new(target.clone(), staged);
        let backup = replacement.backup.clone();
        let receipt = with_suffix(&target, ".update-receipt");
        assert_eq!(
            install_portable(&target, "0.0.0", &[replacement], || Ok(())),
            Ok(()),
        );
        clear_portable_backups(&target, [target.clone()]);
        assert!(backup.exists());
        fs::write(&receipt, crate::APP_VERSION)?;
        clear_portable_backups(&target, [target.clone()]);
        assert!(!backup.exists());
        assert!(!receipt.exists());
        Ok(())
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn portable_retries_after_interruption_before_replacement() -> io::Result<()> {
        for has_backup in [false, true] {
            let dir = tempfile::tempdir()?;
            let target = dir.path().join("running.exe");
            let receipt = with_suffix(&target, ".update-receipt");
            let staged = dir.path().join("freshly-verified.exe");
            fs::write(&target, b"previous")?;
            publish_update_marker(&receipt, b"999.0.0")?;
            let replacement = Replacement::new(target.clone(), staged.clone());
            if has_backup {
                backup_file(&target, &replacement.backup)?;
            }

            fs::write(&staged, b"freshly verified")?;
            let backup = replacement.backup.clone();
            assert_eq!(
                install_portable(&target, "999.0.0", &[replacement], || Ok(())),
                Ok(()),
            );
            assert_eq!(fs::read(&target)?, b"freshly verified");
            assert_eq!(fs::read(&backup)?, b"previous");
        }
        Ok(())
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn portable_retry_keeps_pending_successful_handoff() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("running.exe");
        let staged = dir.path().join("freshly-verified.exe");
        let retry = Replacement::new(target.clone(), staged.clone());
        let backup = retry.backup.clone();
        let receipt = with_suffix(&target, ".update-receipt");
        fs::write(&target, b"installed but has not launched")?;
        fs::write(&backup, b"previous")?;
        fs::write(&staged, b"freshly verified")?;
        publish_update_marker(&receipt, b"999.0.0")?;

        assert_eq!(
            install_portable(&target, "999.0.0", &[retry], || Ok(())),
            Err(InstallError::AnotherUpdate),
        );
        assert_eq!(fs::read(target)?, b"installed but has not launched");
        assert_eq!(fs::read(backup)?, b"previous");
        assert_eq!(fs::read(receipt)?, b"999.0.0");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn verified_image_remains_read_only_until_handoff() -> Result<(), Box<dyn std::error::Error>> {
        use fly_update::testkit::{sign_manifest, verify_test_release};
        let root = tempfile::tempdir()?;
        let stage = root.path().join("stage");
        fs::create_dir(&stage)?;
        let path = stage.join("launcher.exe");
        fs::write(&path, b"abc")?;
        let asset = Asset::WindowsPortable;
        let name = asset.filename("99.1.0")?;
        let manifest = format!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  {name}\n");
        let signature = sign_manifest(manifest.as_bytes())?;
        let verified = verify_test_release("0.5.1", "99.1.0", asset, manifest.as_bytes(), signature.as_ref())?;
        let guard = verified_program(&path, &verified)?;
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(fs::rename(&stage, root.path().join("moved")).is_err());
        drop(guard);
        fs::write(&path, b"incomplete")?;
        assert!(verified_program(&path, &verified).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn signed_portable_fixture_reaches_the_real_handoff() -> Result<(), Box<dyn std::error::Error>>
    {
        use fly_update::testkit::{sign_manifest, verify_test_release};
        use ring::digest;
        use std::time::{Duration, Instant};

        let Some(stub) = std::env::var_os("GRINSIGHT_TEST_SETUP_STUB") else {
            return Ok(());
        };
        let dir = tempfile::tempdir()?;
        let launcher = dir.path().join("running.exe");
        let version = "99.1.0";
        let asset = Asset::WindowsPortable;
        let filename = asset.filename(version)?;
        let package = dir.path().join(&filename);
        // The local console fixture recognizes --prepare-only and writes a
        // marker beside itself on --resume-update-after. It opens no wallet.
        let payload = fs::read(stub)?;
        let hash: String = digest::digest(&digest::SHA256, &payload)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let manifest = format!("{hash}  {filename}\r\n");
        let signed = sign_manifest(manifest.as_bytes())?;
        let verified = verify_test_release(
            crate::APP_VERSION,
            version,
            asset,
            manifest.as_bytes(),
            signed.as_ref(),
        )?;
        let target = Target::WindowsPortable {
            launcher: launcher.clone(),
            predecessor: std::process::id(),
            restart: Vec::new(),
        };
        fs::write(&launcher, b"previous release")?;
        fs::write(&package, b"changed after verification")?;
        assert!(matches!(
            target.install(&verified, &package),
            Err(InstallError::UnverifiedFile)
        ));
        assert_eq!(fs::read(&launcher)?, b"previous release");

        fs::write(&package, &payload)?;
        assert!(matches!(
            target.install(&verified, &package),
            Ok(InstallOutcome::Exit)
        ));
        let started = Instant::now();
        let marker = dir.path().join("restart.fixture");
        while fs::read(&marker).as_deref().ok() != Some(b"replacement")
            && started.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(fs::read(marker)?, b"replacement");
        assert_eq!(fs::read(&launcher)?, payload);
        assert_eq!(
            fs::read(with_suffix(&launcher, ".old"))?,
            b"previous release"
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn setup_command_uses_fixed_switches() -> io::Result<()> {
        let switches = [
            "/SILENT",
            "/SUPPRESSMSGBOXES",
            "/CLOSEAPPLICATIONS",
            "/UPDATE",
        ];
        let path = Path::new(r"C:\test fixture\setup.exe");
        let cmd = setup_command(path);
        assert_eq!(cmd.get_program(), path.as_os_str());
        assert!(cmd.get_args().eq(switches));
        if let Some(stub) = std::env::var_os("GRINSIGHT_TEST_SETUP_STUB") {
            let output = setup_command(Path::new(&stub))
                .stdout(Stdio::piped())
                .output()?;
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .collect::<Vec<_>>(),
                switches
            );
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn open_readonly_rejects_symlinks_on_unix() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let real = base.join("real.bin");
        let link = base.join("link.bin");
        fs::write(&real, b"verified-bytes")?;
        std::os::unix::fs::symlink(&real, &link)?;
        assert!(open_readonly(&real).is_ok());
        assert!(open_readonly(&link).is_err());
        Ok(())
    }
}
