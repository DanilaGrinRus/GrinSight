//! Inactive data owned by the current wallet instance. Take paths from the
//! profile and the on-disk archive layout, never from a cleanup request.
use super::{chain_backups, chain_dir, hex, make_private_dir};
use std::{
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
};

const HISTORY: &str = "history-exports";
const PREFIX: &str = "autonomous-prefix-v1";
const RETIRED: &str = "retired-points-v1";

fn reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn plain_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if reparse(&metadata) {
        return Err(io::Error::other("unexpected link in wallet archive"));
    }
    Ok(metadata)
}

pub(super) fn directory(path: &Path) -> io::Result<bool> {
    match plain_metadata(path) {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other("expected a wallet directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn lower_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn exports(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("checkpoint-exports-{}", hex(instance)))
}

fn slots(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut slots = Vec::new();
    if directory(root)? {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|n| lower_hex(n, 32))
                && directory(&entry.path())?
            {
                slots.push(entry.path());
            }
        }
    }
    Ok(slots)
}

enum Archive {
    Reset(PathBuf),
    RestartedPrefix(PathBuf),
}

impl Archive {
    fn payload(&self) -> PathBuf {
        match self {
            Self::Reset(slot) => slot.join("chain"),
            Self::RestartedPrefix(slot) => slot.join(PREFIX),
        }
    }
}

fn archives(profile: &Path, instance: &[u8; 16]) -> io::Result<Vec<Archive>> {
    if !directory(profile)? {
        return Err(io::Error::other("wallet profile is missing"));
    }
    let mut found = Vec::new();
    for slot in slots(&chain_backups(profile, instance))? {
        if directory(&slot.join("chain"))? {
            found.push(Archive::Reset(slot));
        }
    }
    let chain = chain_dir(profile, instance);
    if directory(&chain)? {
        for parent in [chain.clone(), chain.join("autonomous-alternative")] {
            if !directory(&parent)? {
                continue;
            }
            for entry in fs::read_dir(&parent)? {
                let entry = entry?;
                // tempfile's six random characters identify a retired prefix.
                // The deferred-transfer backup has a different layout.
                let ours = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.strip_prefix("previous-genesis-"))
                    .is_some_and(|n| n.len() == 6 && n.bytes().all(|b| b.is_ascii_alphanumeric()));
                if ours && directory(&entry.path())? && directory(&entry.path().join(PREFIX))? {
                    found.push(Archive::RestartedPrefix(entry.path()));
                }
            }
        }
    }
    Ok(found)
}

fn bytes(path: &Path) -> io::Result<u64> {
    let mut pending = vec![path.to_path_buf()];
    let mut size = 0_u64;
    while let Some(path) = pending.pop() {
        let metadata = plain_metadata(&path)?;
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        } else if metadata.is_file() {
            size = size
                .checked_add(metadata.len())
                .ok_or_else(|| io::Error::other("archive size overflow"))?;
        } else {
            return Err(io::Error::other("unexpected entry in wallet archive"));
        }
    }
    Ok(size)
}

pub(crate) fn inventory(profile: &Path, instance: &[u8; 16]) -> io::Result<(usize, u64)> {
    let found = archives(profile, instance)?;
    let size = found.iter().try_fold(0_u64, |size, archive| {
        size.checked_add(bytes(&archive.payload())?)
            .ok_or_else(|| io::Error::other("archive size overflow"))
    })?;
    Ok((found.len(), size))
}

/// Move preserved records outside the chain payload before it can be freed.
/// If interrupted before a rename, the records are still in the archived chain.
pub(super) fn preserve(profile: &Path, instance: &[u8; 16], slot: &Path) -> io::Result<()> {
    let chain = slot.join("chain");
    let history = chain.join(HISTORY);
    if directory(&history)? {
        let root = exports(profile, instance);
        if !directory(&root)? {
            make_private_dir(&root)?;
        }
        let name = slot
            .file_name()
            .ok_or_else(|| io::Error::other("invalid archive slot"))?;
        relocate(history, root.join(name))?;
    }
    let retired = chain.join(RETIRED);
    if directory(&retired)? {
        relocate(retired, slot.join(RETIRED))?;
    }
    Ok(())
}

fn relocate(source: PathBuf, target: PathBuf) -> io::Result<()> {
    if directory(&target)? {
        return Err(io::Error::other("checkpoint preservation slot already exists"));
    }
    fs::rename(source, target)
}

pub(crate) fn delete(profile: &Path, instance: &[u8; 16]) -> io::Result<()> {
    let found = archives(profile, instance)?;
    // Check every payload before deleting any of them, including nested entries.
    for archive in &found {
        bytes(&archive.payload())?;
    }
    for archive in found {
        if let Archive::Reset(slot) = &archive {
            preserve(profile, instance, slot)?;
        }
        fs::remove_dir_all(archive.payload())?;
        let slot = match archive {
            Archive::Reset(slot) | Archive::RestartedPrefix(slot) => slot,
        };
        if fs::read_dir(&slot)?.next().is_none() {
            fs::remove_dir(slot)?;
        }
    }
    Ok(())
}

pub(crate) fn published_pairs(
    profile: &Path,
    instance: &[u8; 16],
    network: &str,
) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    if !directory(profile)? {
        return Err(io::Error::other("wallet profile is missing"));
    }
    let mut roots = slots(&exports(profile, instance))?;
    // Archives made by old builds, or interrupted just before moving exports.
    for slot in slots(&chain_backups(profile, instance))? {
        let chain = slot.join("chain");
        if directory(&chain)? {
            let history = chain.join(HISTORY);
            if directory(&history)? {
                roots.push(history);
            }
        }
    }
    let mut pairs = Vec::new();
    for root in roots {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((height, hash)) = name
                .to_str()
                .and_then(|n| n.split_once('-'))
                .filter(|(net, _)| *net == network)
                .and_then(|(_, rest)| rest.split_once('-'))
            else {
                continue;
            };
            let Ok(height) = height.parse::<u64>() else {
                continue;
            };
            if !lower_hex(hash, 64) || !directory(&entry.path())? {
                continue;
            }
            let point = entry.path().join("checkpoint.json");
            let proof = entry.path().join("history.proof");
            if plain_metadata(&point).is_ok_and(|m| m.is_file())
                && plain_metadata(&proof).is_ok_and(|m| m.is_file())
            {
                pairs.push((height, point, proof));
            }
        }
    }
    pairs.sort_unstable_by(|a, b| b.cmp(a));
    Ok(pairs
        .into_iter()
        .map(|(_, point, proof)| (point, proof))
        .collect())
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn link(target: &Path, path: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, path)
    }

    #[cfg(windows)]
    fn link(target: &Path, path: &Path) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        let system =
            std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("SystemRoot missing"))?;
        let powershell = Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let output = std::process::Command::new(powershell)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                "New-Item -ItemType Junction -Path $env:GS_TEST_ARCHIVE_LINK -Target $env:GS_TEST_ARCHIVE_TARGET -ErrorAction Stop | Out-Null"])
            .env("GS_TEST_ARCHIVE_LINK", path)
            .env("GS_TEST_ARCHIVE_TARGET", target)
            .creation_flags(0x08000000)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other("could not create test junction"));
        }
        Ok(())
    }

    #[test]
    fn archive_with_nested_link_refuses_cleanup_without_touching_other_copies() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path().join("profile");
        let instance = [1; 16];
        let backups = chain_backups(&profile, &instance);
        let suspect = backups.join("11111111111111111111111111111111/chain");
        let safe = backups.join("22222222222222222222222222222222/chain");
        let other = temp.path().join("outside");
        for dir in [&suspect, &safe, &other] {
            fs::create_dir_all(dir)?;
            fs::write(dir.join("marker"), b"keep")?;
        }
        link(&other, &suspect.join("link"))?;
        assert!(inventory(&profile, &instance).is_err());
        assert!(delete(&profile, &instance).is_err());
        for dir in [&suspect, &safe, &other] {
            assert_eq!(fs::read(dir.join("marker"))?, b"keep");
        }
        Ok(())
    }
}
