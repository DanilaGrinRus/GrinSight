//! Open local chain files once and check the handle used for I/O, and read
//! what the chain files have in common: their start and their records.
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::BlockHeader;
use grin_core::ser::{self, DeserializationMode, ProtocolVersion, Readable};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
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

/// The start of a chain file: its magic, then the height and the hash of
/// the archive header. Each file format keeps its own magic and passes it.
pub(crate) fn start_bytes(magic: &[u8; 8], header: &BlockHeader) -> Vec<u8> {
    let mut start = Vec::with_capacity(48);
    start.extend_from_slice(magic);
    start.extend_from_slice(&header.height.to_be_bytes());
    start.extend_from_slice(header.hash().as_bytes());
    start
}

/// The header a start names, if it is a start under `ours`.
pub(crate) fn read_start(ours: &[u8; 8], start: &[u8]) -> Option<(u64, Hash)> {
    let (magic, rest) = start.split_first_chunk::<8>()?;
    let (height, hash) = rest.split_first_chunk::<8>()?;
    if magic != ours || hash.len() != 32 {
        return None;
    }
    Some((u64::from_be_bytes(*height), Hash::from_vec(hash)))
}

/// Read up to `buf.len()` bytes; fewer only at the end of the file.
pub(crate) fn read_up_to(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while let Some(rest) = buf.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        match file.read(rest)? {
            0 => break,
            n => filled = filled.saturating_add(n),
        }
    }
    Ok(filled)
}

/// The value a whole record holds.
pub(crate) fn decode<T: Readable>(mut bytes: &[u8]) -> Option<T> {
    let value = ser::deserialize(&mut bytes, ProtocolVersion::local(), DeserializationMode::default()).ok()?;
    // nothing may follow
    bytes.is_empty().then_some(value)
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
