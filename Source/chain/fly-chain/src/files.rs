//! What several owners of small local files share: whether a name is taken,
//! a whole bounded read, and a durable replacement.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

/// Whether anything has this name. On purpose not `Path::exists`: a link
/// counts even when it leads nowhere, and only a missing name is an answer.
/// Any other error is returned, since these names guard mandatory policies.
pub(crate) fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The whole of a regular file of 1 to `limit` bytes, exactly as long as its
/// metadata says. `None` only if the name was missing at the first look: a
/// file that disappears after it is an error, never an absent policy.
pub(crate) fn read_whole(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let len = usize::try_from(metadata.len()).map_err(|_| invalid())?;
    if !metadata.is_file() || len == 0 || len > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| invalid())?;
    let mut file = File::open(path)?;
    bytes.resize(len, 0);
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(invalid());
    }
    Ok(Some(bytes))
}

/// Write `bytes` aside, sync them, and publish them as `name` in `root`.
/// Without `replace` a name that is already taken is an error.
pub(crate) fn store(root: &Path, name: impl AsRef<Path>, bytes: &[u8], replace: bool) -> io::Result<()> {
    // The last step renames through the plain interface of Windows, which ends at
    // 260 characters. The resolved form of the folder has no such limit.
    #[cfg(windows)]
    let root = &fs::canonicalize(root)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(root.join(name))?;
    } else {
        tmp.persist_noclobber(root.join(name))?;
    }
    fly_chain_headers::chain::sync_directory(root)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_is_published_in_a_folder_of_any_depth() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let mut deep = home.path().canonicalize()?;
        while deep.as_os_str().len() < 300 { deep.push("a-folder-with-a-rather-long-name"); }
        std::fs::create_dir_all(&deep)?;
        // as a program is given it, without the prefix of the resolved form
        let plain = std::path::PathBuf::from(deep.to_string_lossy().trim_start_matches(r"\\?\"));
        let name = format!("{}.gszkr", "a".repeat(64));
        super::store(&plain, &name, b"point", false)?;
        assert_eq!(std::fs::read(deep.join(&name))?, b"point");
        assert!(super::store(&plain, &name, b"other", false).is_err());
        super::store(&plain, &name, b"newer", true)?;
        assert_eq!(std::fs::read(deep.join(&name))?, b"newer");
        Ok(())
    }
}
