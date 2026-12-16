//! One locally selected file; the path is consumed here on the worker.
use super::{codec, Error, Prepared};
use std::path::PathBuf;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use std::process::Command;

pub(super) fn choose() -> Prepared {
    let Some(path) = dialog()? else {
        return Ok(None);
    };
    #[cfg(windows)]
    local_path(&path)?;
    codec::prepare(&path)
}

#[cfg(windows)]
fn local_path(path: &std::path::Path) -> Result<(), Error> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(Error::Read);
    };
    if !matches!(prefix.kind(), Prefix::Disk(_))
        || !matches!(parts.next(), Some(Component::RootDir))
        || !parts.all(
            |part| matches!(part, Component::Normal(name) if !name.to_string_lossy().contains(':')),
        )
    {
        return Err(Error::Read);
    }
    Ok(())
}

#[cfg(windows)]
fn dialog() -> Result<Option<PathBuf>, Error> {
    use std::os::windows::process::CommandExt;
    let system = std::env::var_os("SystemRoot").ok_or(Error::Read)?;
    let system_shell =
        PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // Command and filter are fixed. The file name is JSON output only.
    let output = Command::new(system_shell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            include_str!("choose-image.ps1"),
        ])
        .creation_flags(0x08000000)
        .output()
        .map_err(|_| Error::Read)?;
    if !output.status.success() {
        return Err(Error::Read);
    }
    serde_json::from_slice(&output.stdout).map_err(|_| Error::Read)
}

#[cfg(target_os = "linux")]
fn dialog() -> Result<Option<PathBuf>, Error> {
    for (binary, args) in [
        ("/usr/bin/zenity", ["--file-selection", "--title=GrinSight", "--file-filter=JPEG, PNG, WebP | *.jpg *.jpeg *.png *.webp *.JPG *.JPEG *.PNG *.WEBP"].as_slice()),
        ("/usr/bin/kdialog", ["--title", "GrinSight", "--getopenfilename", "", "*.jpg *.jpeg *.png *.webp *.JPG *.JPEG *.PNG *.WEBP"].as_slice()),
    ] {
        let Ok(out) = Command::new(binary).args(args).output() else { continue };
        if out.status.code() == Some(1) {
            return Ok(None);
        }
        if out.status.success() {
            return posix_path(&out.stdout).map(Some);
        }
    }
    Err(Error::Read)
}

#[cfg(target_os = "macos")]
fn dialog() -> Result<Option<PathBuf>, Error> {
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e", "try",
            "-e", r#"return POSIX path of (choose file with prompt "GrinSight" of type {"public.jpeg", "public.png", "org.webmproject.webp"})"#,
            "-e", "on error number -128",
            "-e", "return \"\"",
            "-e", "end try",
        ])
        .output()
        .map_err(|_| Error::Read)?;
    if !out.status.success() {
        return Err(Error::Read);
    }
    if out.stdout == b"\n" || out.stdout.is_empty() {
        return Ok(None);
    }
    posix_path(&out.stdout).map(Some)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn posix_path(stdout: &[u8]) -> Result<PathBuf, Error> {
    let path = std::str::from_utf8(stdout).map_err(|_| Error::Read)?;
    Ok(PathBuf::from(path.strip_suffix('\n').unwrap_or(path)))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn dialog() -> Result<Option<PathBuf>, Error> {
    Err(Error::Read)
}

#[cfg(all(windows, test))]
#[test]
fn require_local_disk_path_before_inspecting_file() {
    use std::path::Path;
    assert!(local_path(Path::new(r"C:\Фото\image.png")).is_ok());
    for path in [
        r"\\server\share\image.jpg",
        r"\\?\C:\image.jpg",
        r"C:relative",
        r"C:\file:stream",
        r"C:\..\image.jpg",
    ] {
        assert_eq!(local_path(Path::new(path)), Err(Error::Read));
    }
}
