//! Open local chain files once and check the handle used for I/O.
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

fn open(path: &Path, writable: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(writable).create(writable).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("reparse point in chain file"));
        }
    }
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular chain file"));
    }
    Ok(file)
}

/// Read a regular file without following a link in its final component.
pub fn read_regular(path: &Path) -> io::Result<File> {
    open(path, false)
}

pub(crate) fn journal(dir: &Path, name: &str) -> io::Result<File> {
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::Error::other("expected a chain directory"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("reparse point in chain directory"));
        }
    }
    open(&dir.join(name), true)
}

pub(crate) fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    let _ = dir;
    Ok(())
}

#[cfg(all(unix, test, feature = "testkit"))]
#[test]
fn journal_refuses_a_link_to_another_file() -> io::Result<()> {
    let dir = crate::testkit::Temp::new("linked-record");
    std::fs::create_dir_all(&dir.0)?;
    let original = dir.0.join("original");
    std::fs::write(&original, b"kept")?;
    std::os::unix::fs::symlink(&original, dir.0.join("record"))?;
    assert!(journal(&dir.0, "record").is_err());
    assert!(read_regular(&dir.0.join("record")).is_err());
    assert_eq!(std::fs::read(original)?, b"kept");
    Ok(())
}
