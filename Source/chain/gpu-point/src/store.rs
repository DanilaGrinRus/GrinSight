//! The two verified GPU point generations owned by a local profile.
use crate::resume::{bad_point, VerifiedPoint, MAX_POINT_BYTES};
use fly_chain_headers::chain::sync_directory;
use std::{
    cmp::Ordering,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SLOTS: [&str; 2] = ["point-a.gspoint", "point-b.gspoint"];
const ANCHORS: [&str; 2] = ["anchor-a.log", "anchor-b.log"];

pub struct Store {
    root: PathBuf,
    _lock: File,
}

struct Slot {
    point: VerifiedPoint,
    index: usize,
}

fn bad(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn read_slot(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || redirected(&metadata) {
        return Err(bad("GPU point path is not a regular file"));
    }
    let mut result = Vec::new();
    File::open(path)?
        .take(MAX_POINT_BYTES as u64 + 1)
        .read_to_end(&mut result)?;
    if result.len() > MAX_POINT_BYTES {
        return Err(bad("GPU point file is oversized"));
    }
    Ok(result)
}

fn equal_point(a: &VerifiedPoint, b: &VerifiedPoint) -> bool {
    let a = a.endpoint();
    let b = b.endpoint();
    a.height() == b.height()
        && a.total_work() == b.total_work()
        && a.header_hash() == b.header_hash()
        && a.header_root() == b.header_root()
        && a.context_commitment() == b.context_commitment()
}

fn best(slots: [Option<Slot>; 2]) -> io::Result<Option<Slot>> {
    match slots {
        [Some(a), Some(b)] => {
            match a
                .point
                .endpoint()
                .total_work()
                .cmp(&b.point.endpoint().total_work())
            {
                Ordering::Greater => Ok(Some(a)),
                Ordering::Less => Ok(Some(b)),
                Ordering::Equal if equal_point(&a.point, &b.point) => Ok(Some(a)),
                Ordering::Equal => Err(bad(
                    "GPU point slots contain different chains with equal work",
                )),
            }
        }
        [one, two] => Ok(one.or(two)),
    }
}

impl Store {
    pub fn open(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let metadata = fs::symlink_metadata(root)?;
        if !metadata.is_dir() || redirected(&metadata) {
            return Err(bad("GPU point directory is redirected"));
        }
        let lock_path = root.join("gpu-point.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(metadata) if !metadata.is_file() || redirected(&metadata) => {
                return Err(bad("GPU point lock is not a regular file"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            root: root.to_owned(),
            _lock: lock,
        })
    }

    fn slot(&self, index: usize) -> io::Result<Option<Slot>> {
        let result = read_slot(&self.root.join(SLOTS[index]))
            .and_then(|bytes| VerifiedPoint::open(&bytes).map_err(bad_point));
        match result {
            Ok(point) => Ok(Some(Slot { point, index })),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn active(&self) -> io::Result<VerifiedPoint> {
        Ok(self.active_slot()?.point)
    }

    fn active_slot(&self) -> io::Result<Slot> {
        best([self.slot(0)?, self.slot(1)?])?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no verified GPU point; load a point file",
            )
        })
    }

    /// Resume the verified suffix with this store's profile lock held.
    pub fn anchor(&mut self, now: u64) -> io::Result<crate::anchor::Anchor<'_>> {
        let slot = self.active_slot()?;
        crate::anchor::Anchor::open(self.root.join(ANCHORS[slot.index]), slot.point, self, now)
    }

    fn replace(&self, index: usize, bytes: &[u8]) -> io::Result<()> {
        let mut stage = tempfile::NamedTempFile::new_in(&self.root)?;
        stage.write_all(bytes)?;
        stage.as_file().sync_all()?;
        stage
            .persist(self.root.join(SLOTS[index]))
            .map_err(|error| error.error)?;
        sync_directory(&self.root)
    }

    /// Load a verified file from any source. Proof and resume data are checked
    /// before touching both slots. The current generation survives an update.
    pub fn install(&self, bytes: &[u8]) -> io::Result<()> {
        let candidate = VerifiedPoint::open(bytes).map_err(bad_point)?;
        let slots = [self.slot(0)?, self.slot(1)?];
        let available = [slots[0].is_some(), slots[1].is_some()];
        let Some(current) = best(slots)? else {
            self.replace(0, bytes)?;
            return self.replace(1, bytes);
        };
        let reserve = 1 - current.index;
        match candidate
            .endpoint()
            .total_work()
            .cmp(&current.point.endpoint().total_work())
        {
            Ordering::Less => Err(bad("GPU point has less work than the active point")),
            Ordering::Equal if !equal_point(&current.point, &candidate) => {
                Err(bad("GPU point conflicts with the active point"))
            }
            Ordering::Equal if available[reserve] => Ok(()),
            Ordering::Equal | Ordering::Greater => self.replace(reserve, bytes),
        }
    }
}
