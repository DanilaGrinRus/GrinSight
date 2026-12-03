//! Locally checked blocks of headers after the active proof. On restart each
//! header is checked again against the same proof and normal Grin rules.
use crate::{
    resume::{bad_point, VerifiedPoint},
    store::{redirected, Store},
};
use fly_chain_headers::{chain::sync_directory, MAX_HEADER_LEN};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"GRINAN1\0";
const PREFIX_LEN: usize = MAGIC.len() + 64;

pub struct Anchor<'a> {
    _store: &'a mut Store,
    path: PathBuf,
    base: VerifiedPoint,
    live: VerifiedPoint,
    verified_end: u64,
}

fn prefix(point: &VerifiedPoint) -> Vec<u8> {
    let endpoint = point.endpoint();
    [
        MAGIC.as_slice(),
        &endpoint.header_hash(),
        &endpoint.context_commitment(),
    ]
    .concat()
}

fn open_file(path: &Path) -> io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || redirected(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "GPU anchor log is redirected",
        ));
    }
    OpenOptions::new().read(true).write(true).open(path)
}

fn stage(path: &Path, point: &VerifiedPoint) -> io::Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("GPU anchor has no parent directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(&prefix(point))?;
    Ok(staged)
}

fn publish(stage: tempfile::NamedTempFile, path: &Path) -> io::Result<File> {
    stage.as_file().sync_all()?;
    stage.persist(path).map_err(|error| error.error)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    sync_directory(
        path.parent()
            .ok_or_else(|| io::Error::other("GPU anchor has no parent directory"))?,
    )
}

fn reset(path: &Path, point: &VerifiedPoint) -> io::Result<File> {
    let file = publish(stage(path, point)?, path)?;
    sync_parent(path)?;
    Ok(file)
}

fn matches_base(file: &mut File, base: &VerifiedPoint) -> io::Result<bool> {
    let mut stored = [0; PREFIX_LEN];
    match file.read_exact(&mut stored) {
        Ok(()) => Ok(stored.as_slice() == prefix(base)),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn next_header(file: &mut File, buffer: &mut [u8; MAX_HEADER_LEN]) -> io::Result<Option<usize>> {
    let mut width = [0; 2];
    if let Err(error) = file.read_exact(&mut width) {
        return if error.kind() == io::ErrorKind::UnexpectedEof {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let width = usize::from(u16::from_be_bytes(width));
    let Some(header) = buffer.get_mut(..width).filter(|header| !header.is_empty()) else {
        return Ok(None);
    };
    match file.read_exact(header) {
        Ok(()) => Ok(Some(width)),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_header(file: &mut impl Write, header: &[u8]) -> io::Result<()> {
    let width =
        u16::try_from(header.len()).map_err(|_| io::Error::other("oversized Grin header"))?;
    file.write_all(&width.to_be_bytes())?;
    file.write_all(header)
}

impl<'a> Anchor<'a> {
    pub(crate) fn open(
        path: PathBuf,
        base: VerifiedPoint,
        store: &'a mut Store,
        now: u64,
    ) -> io::Result<Self> {
        let mut file = match open_file(&path) {
            Ok(mut known) => {
                if matches_base(&mut known, &base)? {
                    known
                } else {
                    drop(known);
                    reset(&path, &base)?
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => reset(&path, &base)?,
            Err(error) => return Err(error),
        };
        let mut live = base.clone();
        let mut verified_end = file.stream_position()?;
        let mut buffer = [0; MAX_HEADER_LEN];
        while let Some(width) = next_header(&mut file, &mut buffer)? {
            match live.append(&buffer[..width], now) {
                Ok(()) => verified_end = file.stream_position()?,
                Err(crate::resume::PointError::Consensus(
                    fly_chain_headers::genesis::GenesisError::Future,
                )) => {
                    return Err(io::Error::other(
                        "a saved GPU anchor header is ahead of the clock",
                    ));
                }
                Err(_) => break,
            }
        }
        if file.metadata()?.len() > verified_end {
            file.set_len(verified_end)?;
            file.sync_data()?;
        }
        Ok(Self {
            _store: store,
            path,
            base,
            live,
            verified_end,
        })
    }

    pub fn point(&self) -> &VerifiedPoint {
        &self.live
    }

    pub fn append(&mut self, header: &[u8], now: u64) -> io::Result<()> {
        let mut next = self.live.clone();
        next.append(header, now).map_err(bad_point)?;
        let mut file = open_file(&self.path)?;
        let offset = file.seek(SeekFrom::End(0))?;
        if offset != self.verified_end {
            return Err(io::Error::other("GPU anchor log changed while open"));
        }
        if let Err(error) = write_header(&mut file, header).and_then(|()| file.sync_data()) {
            file.set_len(offset)?;
            file.sync_data()?;
            return Err(error);
        }
        self.verified_end = offset + 2 + header.len() as u64;
        self.live = next;
        Ok(())
    }

    /// Check a replacement suffix from the proof boundary before replacing
    /// the live log. Equal work and shorter work preserve the current branch.
    pub fn consider_branch<'b>(
        &mut self,
        headers: impl IntoIterator<Item = &'b [u8]>,
        now: u64,
    ) -> io::Result<bool> {
        let mut candidate = self.base.clone();
        let mut staged = stage(&self.path, &self.base)?;
        for header in headers {
            candidate.append(header, now).map_err(bad_point)?;
            write_header(&mut staged, header)?;
        }
        if candidate.tip().total_difficulty() <= self.live.tip().total_difficulty() {
            return Ok(false);
        }
        let length = staged.as_file().metadata()?.len();
        drop(publish(staged, &self.path)?);
        self.verified_end = length;
        self.live = candidate;
        sync_parent(&self.path)?;
        Ok(true)
    }
}
