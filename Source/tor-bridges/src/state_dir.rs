use std::{io, path::Path};

/// Create one Tor state directory with owner-only permissions on Unix.
/// Arti independently checks existing directories before using them.
pub fn create_state_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

#[cfg(all(test, unix))]
#[test]
fn new_tor_directories_never_grant_access_to_other_users() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("grinsight-tor-mode-{}", std::process::id()));
    create_state_dir(&dir)?;
    let permissions = std::fs::metadata(&dir)?.permissions();
    std::fs::remove_dir(&dir)?;
    assert_eq!(permissions.mode() & 0o077, 0);
    Ok(())
}
