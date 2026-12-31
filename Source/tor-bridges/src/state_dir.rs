//! Where a Tor client keeps its files. Arti refuses a directory that other
//! users of the computer may read, so each one is made for its owner only,
//! and one left open by an earlier version is closed.

use std::io;
use std::path::{Path, PathBuf};

/// A directory that is there and is no link to somewhere else.
pub fn real_dir(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        // a reparse point: a junction or a link
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let link = meta.file_type().is_symlink();
    if link || !meta.is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a directory of its own"));
    }
    Ok(())
}

fn child(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&path)
    };
    #[cfg(not(unix))]
    let made = std::fs::create_dir(&path);
    match made {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => real_dir(&path)?,
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(&path)?.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(path)
}

/// Takes the bridges out of the file Tor keeps its entries in. A file that
/// cannot be read as one is of no use to Tor either.
pub(crate) fn forget_bridges(guards: &Path) -> io::Result<()> {
    let text = match std::fs::read(guards) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        text => text?,
    };
    let Ok(serde_json::Value::Object(mut kept)) = serde_json::from_slice(&text) else {
        return std::fs::remove_file(guards);
    };
    if kept.remove("bridges").is_none() { return Ok(()); }
    let fresh = guards.with_extension("json-new");
    std::fs::write(&fresh, serde_json::to_vec(&kept)?)?;
    std::fs::rename(&fresh, guards)
}

/// `tor/cache` and `tor/state` under `data_dir`, which has to exist. The
/// caller supplies a trusted path: links above it are not looked for.
pub fn storage(data_dir: &Path) -> io::Result<(PathBuf, PathBuf)> {
    real_dir(data_dir)?;
    let tor = child(&std::fs::canonicalize(data_dir)?, "tor")?;
    let (cache, state) = (child(&tor, "cache")?, child(&tor, "state")?);
    // a list of relays fetched a while ago saves the first start its longest
    // part; without one Tor fetches its own as always
    let _ = crate::shared_list::seed(&cache, data_dir);
    Ok((cache, state))
}

#[cfg(all(test, unix))]
#[test]
fn tor_directories_never_grant_access_to_other_users() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("grinsight-tor-mode-{}", std::process::id()));
    std::fs::create_dir_all(root.join("tor/state"))?;
    std::fs::set_permissions(root.join("tor/state"), std::fs::Permissions::from_mode(0o755))?;
    let (cache, state) = storage(&root)?;
    let open = [root.join("tor"), cache, state].iter()
        .map(|dir| Ok(std::fs::metadata(dir)?.permissions().mode() & 0o077))
        .collect::<io::Result<Vec<_>>>();
    std::fs::remove_dir_all(&root)?;
    assert_eq!(open?, [0, 0, 0]);
    Ok(())
}
