//! The system installer will reopen a pathname, sometimes after the wallet exits.
use std::{fs::{self, File}, io, os::unix::fs::MetadataExt, path::{Component, Path}};

pub(super) fn check(path: &Path, verified: &File, uid: u32) -> io::Result<()> {
    let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "shared or changed update path");
    if !path.is_absolute() || path.components().any(|part| matches!(part, Component::ParentDir)) {
        return Err(denied());
    }
    // Check from the filesystem root down so that each child name is protected.
    // A root-owned sticky directory (such as /tmp) protects its trusted owner's entry.
    let mut current = std::path::PathBuf::new();
    for part in path.components() {
        current.push(part);
        let entry = fs::symlink_metadata(&current)?;
        if entry.uid() != 0 && entry.uid() != uid {
            return Err(denied());
        }
        if current == path {
            let open = verified.metadata()?;
            if !entry.is_file() || entry.mode() & 0o022 != 0
                || (entry.dev(), entry.ino()) != (open.dev(), open.ino())
            {
                return Err(denied());
            }
        } else if !entry.is_dir()
            || (entry.mode() & 0o022 != 0 && !(entry.uid() == 0 && entry.mode() & 0o1000 != 0))
        {
            return Err(denied());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn the_os_gets_the_verified_file_in_a_trusted_path() -> io::Result<()> {
        let base = std::env::temp_dir().canonicalize()?.join(format!("grinsight-package-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&base)?;
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
        }
        let _fixture = Fixture(base.clone());
        let uid = base.metadata()?.uid();
        let path = base.join("update.deb");
        let verified = File::create_new(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        check(&path, &verified, uid)?;
        fs::set_permissions(&base, fs::Permissions::from_mode(0o777))?;
        assert!(check(&path, &verified, uid).is_err());
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666))?;
        assert!(check(&path, &verified, uid).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        fs::rename(&path, base.join("original"))?;
        File::create_new(&path)?;
        assert!(check(&path, &verified, uid).is_err());
        Ok(())
    }
}
