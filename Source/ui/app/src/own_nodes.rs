//! The owner's own nodes: a text file next to the profile, copied into the
//! chain folder of each wallet of that profile, where the chain process reads
//! it. Both windows use this very file.
use std::io::ErrorKind;
use std::path::Path;

pub(crate) const FILE: &str = "own-nodes.txt";

/// Why a list is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bad {
    /// More than four.
    Many,
    /// A line that is not an `https://` address.
    Address,
}

/// One `https://` address a line, at most 4; as it is written to the file.
pub(crate) fn check(text: &str) -> Result<String, Bad> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if lines.len() > 4 { return Err(Bad::Many); }
    if lines.iter().any(|l| !l.starts_with("https://") || l.len() > 200 || l.chars().any(char::is_whitespace) || l.len() <= "https://".len()) {
        return Err(Bad::Address);
    }
    Ok(lines.iter().map(|l| format!("{l}\n")).collect())
}

pub(crate) fn read_option(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => std::fs::read(path).map(Some),
        Ok(_) => Err(ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes a checked list, or takes the file away for an empty one.
pub(crate) fn write(dir: &Path, body: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let at = dir.join(FILE);
    if !body.is_empty() { return crate::replace_settings(&at, body).map(|_| ()); }
    if at.exists() { std::fs::remove_file(&at) } else { Ok(()) }
}

/// Brings the wallets of this profile in line with the file next to it.
pub(crate) fn sync(profile: &Path) -> std::io::Result<()> {
    use std::fs;
    let dir = profile.parent().ok_or(ErrorKind::InvalidInput)?;
    let wanted = read_option(&dir.join(FILE))?;
    let entries = match fs::read_dir(profile) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()), // before creation
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix("wallet-")) else { continue };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || !entry.file_type()?.is_dir() { continue; }
        let chain = profile.join(format!("chain-{id}"));
        match fs::symlink_metadata(&chain) {
            Ok(m) if !m.file_type().is_dir() => return Err(ErrorKind::InvalidData.into()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if wanted.is_none() { continue; }
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                { use std::os::unix::fs::DirBuilderExt; builder.mode(0o700); }
                builder.recursive(false).create(&chain)?;
            }
            Err(e) => return Err(e),
        }
        let path = chain.join(FILE);
        let existing = read_option(&path)?;
        if existing == wanted { continue; }
        match &wanted {
            Some(bytes) => fs::write(&path, bytes)?,
            None => fs::remove_file(&path)?,
        }
    }
    Ok(())
}
