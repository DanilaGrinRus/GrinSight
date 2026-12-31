//! Which package of a release belongs to this copy of the program.
use crate::Args;
#[cfg(any(windows, target_os = "linux"))]
use std::{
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

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    const FILES: [&str; 16] = [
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

    fn archive_root(program: &Path) -> Option<&Path> {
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
}
