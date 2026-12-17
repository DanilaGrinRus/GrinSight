//! Locally checked blocks of headers after the active proof. On restart each
//! header is checked again against the same proof and normal Grin rules.
use crate::{
    resume::{bad_point, VerifiedPoint},
    store::{equal_point, read_slot, redirected, Store, SLOTS},
};
use fly_chain_headers::{
    chain::{sync_directory, HeaderChain, TipInfo},
    hash_bytes,
    rules::ahead_of,
    read_header, write_header, Net, MAX_HEADER_LEN,
};
use grin_core::{core::BlockHeader, global};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"GRINAN1\0";
const PREFIX_LEN: usize = MAGIC.len() + 64;
pub const MAX_BATCH_HEADERS: usize = 64;

#[derive(Debug, Eq, PartialEq)]
pub enum Progress {
    Current,
    Advanced(u64),
    /// A replacement is being checked in bounded passes.
    Rebasing,
    /// The selected history has yet to reach the saved anchor's height or work.
    WaitingForHeaders,
    /// The saved anchor is outside this selected branch's retained headers.
    NeedsRebase,
}

/// A disposable header generation. Its archive still needs the normal PIBD,
/// body, wallet cursor and public tip checks before it can replace live state.
pub struct PreparedHeaders {
    chain: HeaderChain,
    record: Vec<u8>,
    _directory: tempfile::TempDir,
}

impl PreparedHeaders {
    pub fn chain(&self) -> &HeaderChain {
        &self.chain
    }

    pub fn record(&self) -> &[u8] {
        &self.record
    }
}

fn same_tip(left: &BlockHeader, right: &BlockHeader) -> bool {
    left == right
}

fn selected_header(chain: &HeaderChain, height: u64) -> io::Result<Vec<u8>> {
    let header = chain
        .header_at(height)?
        .ok_or_else(|| io::Error::other("selected header missing"))?;
    write_header(&header).ok_or_else(|| io::Error::other("cannot encode selected header"))
}

pub struct Anchor<'a> {
    lease: std::sync::Arc<File>,
    borrow: std::marker::PhantomData<&'a mut Store>,
    path: PathBuf,
    base: VerifiedPoint,
    live: VerifiedPoint,
    verified_end: u64,
    frames: Vec<Frame>,
    publication_pending: bool,
    rebase: Option<Rebase>,
    // A full scan found no overlap for these exact retained histories.
    missed_overlap: Option<([u8; 32], u64, [u8; 32])>,
}

// The Grin block hash alone does not authenticate the serialized fields.
// Keep a full-frame digest with each offset, built only from verified records.
struct Frame {
    offset: u64,
    digest: [u8; 32],
}

impl Frame {
    fn new(offset: u64, raw: &[u8]) -> Self {
        let mut digest = [0; 32];
        digest.copy_from_slice(blake2::blake2b::blake2b(32, &[], raw).as_bytes());
        Self { offset, digest }
    }
}

struct Rebase {
    frames: Vec<Frame>,
    target: TipInfo,
    retained_from: u64,
    staged: tempfile::NamedTempFile,
    source: BufReader<File>,
    position: u64,
    state: VerifiedPoint,
    common: Option<(VerifiedPoint, u64)>,
    scanning: bool,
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

pub(crate) fn reset(path: &Path, point: &VerifiedPoint) -> io::Result<File> {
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

/// Only the verified proof chooses its journal. A missing file is distinct
/// from a transient I/O failure when publishing a replacement.
pub(crate) fn journal_matches(path: &Path, base: &VerifiedPoint) -> io::Result<Option<bool>> {
    match open_file(path) {
        Ok(mut file) => matches_base(&mut file, base).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(Some(false)),
        Err(e) => Err(e),
    }
}

fn next_header(
    file: &mut impl Read,
    buffer: &mut [u8; MAX_HEADER_LEN],
) -> io::Result<Option<usize>> {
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

fn write_frame(file: &mut impl Write, header: &[u8]) -> io::Result<()> {
    let width =
        u16::try_from(header.len()).map_err(|_| io::Error::other("oversized Grin header"))?;
    file.write_all(&width.to_be_bytes())?;
    file.write_all(header)
}

pub(crate) fn check_time(point: &VerifiedPoint, now: u64) -> io::Result<()> {
    Net::Main.enter();
    if ahead_of(point.tip(), now) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "saved GPU point or anchor is ahead of the clock",
        ));
    }
    Ok(())
}

impl<'a> Anchor<'a> {
    pub(crate) fn open_replaying(
        path: PathBuf,
        base: VerifiedPoint,
        lease: std::sync::Arc<File>,
        now: u64,
        mut observe: impl FnMut(&VerifiedPoint) -> io::Result<()>,
    ) -> io::Result<Self> {
        check_time(&base, now)?;
        let file = match open_file(&path) {
            Ok(mut known) => {
                if matches_base(&mut known, &base)? {
                    known
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "GPU anchor journal does not match its point",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => reset(&path, &base)?,
            Err(error) => return Err(error),
        };
        let mut live = base.clone();
        let mut file = BufReader::new(file);
        let mut verified_end = PREFIX_LEN as u64;
        let mut frames = Vec::new();
        let mut buffer = [0; MAX_HEADER_LEN];
        observe(&live)?;
        while let Some(width) = next_header(&mut file, &mut buffer)? {
            match live.append(&buffer[..width], now) {
                Ok(()) => {
                    frames.push(Frame::new(verified_end, &buffer[..width]));
                    verified_end += 2 + width as u64;
                    observe(&live)?;
                }
                Err(crate::resume::PointError::Consensus(
                    fly_chain_headers::genesis::GenesisError::Future,
                )) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "a saved GPU anchor header is ahead of the clock",
                    ));
                }
                Err(_) => break,
            }
        }
        let file = file.into_inner();
        if file.metadata()?.len() > verified_end {
            file.set_len(verified_end)?;
            file.sync_data()?;
        }
        Ok(Self {
            lease,
            borrow: std::marker::PhantomData,
            path,
            base,
            live,
            verified_end,
            frames,
            publication_pending: false,
            rebase: None,
            missed_overlap: None,
        })
    }

    pub fn point(&self) -> &VerifiedPoint {
        &self.live
    }

    /// The unchanged M3 boundary, even after replay.
    pub fn base_point(&self) -> &VerifiedPoint {
        &self.base
    }

    /// Return a previously validated header without trusting later changes on disk.
    /// Context headers before the proof boundary are never exposed.
    pub fn verified_header_at(&self, height: u64) -> io::Result<Option<BlockHeader>> {
        let base = self.base.tip();
        if height == base.height {
            return Ok(Some(base.clone()));
        }
        if height < base.height || height > self.live.tip().height {
            return Ok(None);
        }
        let changed = || io::Error::new(io::ErrorKind::InvalidData, "GPU anchor frame changed");
        let index = usize::try_from(height - base.height - 1).map_err(|_| changed())?;
        let frame = self.frames.get(index).ok_or_else(changed)?;
        let mut file = open_file(&self.path)?;
        file.seek(SeekFrom::Start(frame.offset))?;
        let mut buffer = [0; MAX_HEADER_LEN];
        let width = next_header(&mut file, &mut buffer)?.ok_or_else(changed)?;
        let raw = &buffer[..width];
        if Frame::new(frame.offset, raw).digest != frame.digest {
            return Err(changed());
        }
        Net::Main.enter();
        let header = read_header(raw)
            .filter(|h| h.height == height)
            .ok_or_else(changed)?;
        Ok(Some(header))
    }

    /// Standard header-chain start reconstructed from the immutable receipt
    /// boundary, independent of how far the local anchor advanced since.
    pub fn verified_start_record(&self) -> Option<Vec<u8>> {
        self.base.checkpoint_record()
    }

    /// Start a temporary verifier from the locally replayed journal tip.
    pub fn verified_tip_record(&self) -> Option<Vec<u8>> {
        self.live.checkpoint_record()
    }

    /// The receipt this anchor rests on, byte for byte as the store keeps it.
    /// The file verifies itself wherever it is opened; the headers after it
    /// its reader checks alone.
    pub fn stored_point(&self) -> io::Result<Vec<u8>> {
        let root = self.path.parent().ok_or_else(|| io::Error::other("the anchor has no directory"))?;
        for name in SLOTS {
            let Ok(bytes) = read_slot(&root.join(name)) else { continue };
            if VerifiedPoint::open(&bytes).is_ok_and(|point| equal_point(&point, &self.base)) {
                return Ok(bytes);
            }
        }
        Err(io::Error::new(io::ErrorKind::NotFound, "the stored point of this anchor cannot be read"))
    }

    /// One maintenance pass, after the caller has selected its branch.
    /// A fork below the proof remains pending for the caller to resolve.
    pub fn maintain_selected(&mut self, selected: &HeaderChain, now: u64) -> io::Result<Progress> {
        let progress = self.follow_selected(selected, now)?;
        if progress == Progress::NeedsRebase {
            return self.rebase_selected(selected, now);
        }
        self.rebase = None;
        Ok(progress)
    }

    pub fn append(&mut self, header: &[u8], now: u64) -> io::Result<()> {
        self.append_batch(std::iter::once(header), now)
    }

    /// Check the receipt and the last verified frame on the handle we will
    /// write. Both reads are bounded regardless of the journal's length.
    fn open_for_append(&self) -> io::Result<File> {
        let mut file = open_file(&self.path)?;
        let changed = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "GPU anchor log changed while open",
            )
        };
        if file.metadata()?.len() != self.verified_end || !matches_base(&mut file, &self.base)? {
            return Err(changed());
        }
        if self.verified_end > PREFIX_LEN as u64 {
            let tip = write_header(self.live.tip())
                .ok_or_else(|| io::Error::other("cannot encode verified GPU anchor tip"))?;
            file.seek(SeekFrom::End(-((2 + tip.len()) as i64)))?;
            let mut buffer = [0; MAX_HEADER_LEN];
            let width = next_header(&mut file, &mut buffer)?;
            if width.map(|n| &buffer[..n]) != Some(tip.as_slice()) {
                return Err(changed());
            }
        }
        Ok(file)
    }

    /// Verify up to 64 successive headers before writing any of the batch.
    pub fn append_batch<'b>(
        &mut self,
        headers: impl IntoIterator<Item = &'b [u8]>,
        now: u64,
    ) -> io::Result<()> {
        self.flush_publication()?;
        check_time(&self.live, now)?;
        let mut next = self.live.clone();
        let mut frames = Vec::new();
        let mut entries = Vec::new();
        for (index, header) in headers.into_iter().enumerate() {
            if index == MAX_BATCH_HEADERS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "GPU anchor batch exceeds 64 headers",
                ));
            }
            next.append(header, now).map_err(bad_point)?;
            entries.push(Frame::new(self.verified_end + frames.len() as u64, header));
            write_frame(&mut frames, header)?;
        }
        if frames.is_empty() {
            return Ok(());
        }
        let mut file = self.open_for_append()?;
        if let Err(error) = file.write_all(&frames).and_then(|()| file.sync_data()) {
            file.set_len(self.verified_end)?;
            file.sync_data()?;
            return Err(error);
        }
        self.frames.extend(entries);
        self.verified_end += frames.len() as u64;
        self.live = next;
        self.rebase = None;
        Ok(())
    }

    /// Advance a bounded batch along the caller's selected header chain.
    /// A missing or different overlap requires the normal reorg procedure.
    pub fn follow_selected(&mut self, selected: &HeaderChain, now: u64) -> io::Result<Progress> {
        self.flush_publication()?;
        check_time(&self.live, now)?;
        if selected.switch_pending() {
            return Ok(Progress::Rebasing);
        }
        let current = self.live.tip();
        if selected.net() != Net::Main
            || !selected
                .header_at(current.height)?
                .is_some_and(|header| same_tip(current, &header))
        {
            return Ok(Progress::NeedsRebase);
        }
        let tip = selected.tip().height;
        if current.height == tip {
            return Ok(Progress::Current);
        }
        let next = tip.min(current.height.saturating_add(MAX_BATCH_HEADERS as u64));
        let frames = (current.height + 1..=next)
            .map(|height| selected_header(selected, height))
            .collect::<io::Result<Vec<_>>>()?;
        self.append_batch(frames.iter().map(Vec::as_slice), now)?;
        Ok(Progress::Advanced(next))
    }

    /// Find the latest authenticated overlap and check the replacement tail.
    /// The old journal remains current until the entire replacement is ready.
    fn rebase_selected(&mut self, selected: &HeaderChain, now: u64) -> io::Result<Progress> {
        let target = selected.tip();
        // No retained height can overlap the verified journal. Replaying a
        // long suffix each housekeeping tick cannot change this result.
        if selected.net() != Net::Main || selected.start().height() > self.live.tip().height {
            self.rebase = None;
            return Ok(Progress::NeedsRebase);
        }
        if target.total_work <= self.live.tip().total_difficulty().to_num() {
            self.rebase = None;
            return Ok(Progress::WaitingForHeaders);
        }
        if target.height < self.base.tip().height {
            self.rebase = None;
            return Ok(Progress::NeedsRebase);
        }
        self.advance_rebase(
            target,
            selected.start().height(),
            |height| selected.hash_at(height),
            |height| selected_header(selected, height),
            now,
        )
    }

    fn advance_rebase(
        &mut self,
        target: TipInfo,
        retained_from: u64,
        selected_hash: impl Fn(u64) -> Option<[u8; 32]>,
        selected_bytes: impl Fn(u64) -> io::Result<Vec<u8>>,
        now: u64,
    ) -> io::Result<Progress> {
        let history = (hash_bytes(self.live.tip()), retained_from, target.hash);
        if self.missed_overlap == Some(history) {
            return Ok(Progress::NeedsRebase);
        }
        // Every entry in this journal descends from the immutable receipt.
        // If the selected branch retains a different header there, scanning
        // the journal again as its tip advances cannot find a common ancestor.
        let proof = self.base.endpoint();
        if retained_from <= proof.height() && selected_hash(proof.height())
            .is_some_and(|hash| hash != proof.header_hash())
        {
            self.rebase = None;
            return Ok(Progress::NeedsRebase);
        }
        self.missed_overlap = None;
        let mut job = match self
            .rebase
            .take()
            .filter(|job| job.retained_from == retained_from && selected_hash(job.target.height) == Some(job.target.hash))
        {
            Some(job) => job,
            None => {
                let mut source = open_file(&self.path)?;
                if !matches_base(&mut source, &self.base)?
                    || source.metadata()?.len() != self.verified_end
                {
                    return Err(io::Error::other("GPU anchor log changed while open"));
                }
                Rebase {
                    frames: Vec::new(),
                    target,
                    retained_from,
                    staged: stage(&self.path, &self.base)?,
                    source: BufReader::new(source),
                    position: PREFIX_LEN as u64,
                    state: self.base.clone(),
                    common: None,
                    scanning: true,
                }
            }
        };
        let mut buffer = [0; MAX_HEADER_LEN];
        for _ in 0..MAX_BATCH_HEADERS {
            if job.scanning {
                let tip = job.state.tip();
                if selected_hash(tip.height) == Some(hash_bytes(tip)) {
                    job.common = Some((job.state.clone(), job.position));
                }
                if job.position == self.verified_end {
                    let Some((common, end)) = job.common.take() else {
                        self.missed_overlap = Some(history);
                        return Ok(Progress::NeedsRebase);
                    };
                    job.frames.truncate((common.tip().height - self.base.tip().height) as usize);
                    job.state = common;
                    job.staged.as_file().set_len(end)?;
                    job.staged.seek(SeekFrom::Start(end))?;
                    job.scanning = false;
                } else {
                    let width = next_header(&mut job.source, &mut buffer)?
                        .ok_or_else(|| io::Error::other("GPU anchor log changed while rebasing"))?;
                    job.frames.push(Frame::new(job.position, &buffer[..width]));
                    job.position += 2 + width as u64;
                    if job.position > self.verified_end {
                        return Err(io::Error::other("GPU anchor log grew while rebasing"));
                    }
                    job.state.append(&buffer[..width], now).map_err(bad_point)?;
                    write_frame(&mut job.staged, &buffer[..width])?;
                    continue;
                }
            }
            let tip = job.state.tip();
            if tip.height == job.target.height {
                if hash_bytes(tip) != job.target.hash
                    || tip.total_difficulty().to_num() != job.target.total_work
                {
                    return Err(io::Error::other(
                        "replacement no longer matches the selected tip",
                    ));
                }
                check_time(&job.state, now)?;
                drop(job.source);
                self.replace_log(job.staged, job.state, job.frames)?;
                return Ok(Progress::Advanced(job.target.height));
            }
            let header = selected_bytes(job.state.tip().height + 1)?;
            job.state.append(&header, now).map_err(bad_point)?;
            job.frames.push(Frame::new(job.staged.stream_position()?, &header));
            write_frame(&mut job.staged, &header)?;
        }
        self.rebase = Some(job);
        Ok(Progress::Rebasing)
    }

    /// Stage a modern header chain whose start leaves the full coinbase
    /// maturity window before an independently selected archive.
    pub fn stage_chain(
        &self,
        parent: &Path,
        archive: &BlockHeader,
        now: u64,
    ) -> io::Result<Option<PreparedHeaders>> {
        let staged = Self::stage_replaying(
            self.path.clone(),
            self.base.clone(),
            self.lease.clone(),
            parent,
            archive,
            now,
        )?;
        if staged
            .as_ref()
            .is_some_and(|prepared| !same_tip(prepared.chain.tip_header(), self.live.tip()))
        {
            return Err(io::Error::other("GPU anchor changed while staging"));
        }
        Ok(staged)
    }

    pub(crate) fn stage_replaying(
        path: PathBuf,
        base: VerifiedPoint,
        lease: std::sync::Arc<File>,
        parent: &Path,
        archive: &BlockHeader,
        now: u64,
    ) -> io::Result<Option<PreparedHeaders>> {
        Net::Main.enter();
        let floor = archive.height.saturating_sub(global::coinbase_maturity());
        if base.tip().height > floor {
            return Ok(None);
        }
        let mut staged = None;
        let mut tail = Vec::new();
        let mut matched_archive = false;
        let anchor = Self::open_replaying(path, base, lease, now, |candidate| {
            let tip = candidate.tip();
            if tip.height == floor {
                if let Some(record) = candidate.checkpoint_record() {
                    let directory = tempfile::Builder::new()
                        .prefix("gpu-headers-")
                        .tempdir_in(parent)?;
                    let (chain, _) = HeaderChain::open(directory.path(), Net::Main, &record)
                        .map_err(|error| {
                            io::Error::other(format!("cannot open staged GPU headers: {error:?}"))
                        })?;
                    staged = Some(PreparedHeaders {
                        chain,
                        record,
                        _directory: directory,
                    });
                }
            } else if let Some(prepared) = staged.as_mut() {
                tail.push(tip.clone());
                if tail.len() == MAX_BATCH_HEADERS {
                    prepared.chain.offer(&tail, now)?;
                    tail.clear();
                }
            }
            if tip.height == archive.height {
                matched_archive = same_tip(tip, archive);
            }
            Ok(())
        })?;
        if !matched_archive {
            return Ok(None);
        }
        if let Some(prepared) = staged.as_mut() {
            if !tail.is_empty() {
                prepared.chain.offer(&tail, now)?;
            }
            if prepared.chain.switch_pending()
                || !same_tip(prepared.chain.tip_header(), anchor.point().tip())
            {
                return Err(io::Error::other(
                    "staged GPU headers did not reach the verified tip",
                ));
            }
        }
        Ok(staged)
    }

    /// Check a replacement suffix from the proof boundary before replacing
    /// the live log. Equal work and shorter work preserve the current branch.
    pub fn consider_branch<'b>(
        &mut self,
        headers: impl IntoIterator<Item = &'b [u8]>,
        now: u64,
    ) -> io::Result<bool> {
        self.flush_publication()?;
        let mut candidate = self.base.clone();
        check_time(&candidate, now)?;
        let mut staged = stage(&self.path, &self.base)?;
        let mut frames = Vec::new();
        for header in headers {
            candidate.append(header, now).map_err(bad_point)?;
            frames.push(Frame::new(staged.stream_position()?, header));
            write_frame(&mut staged, header)?;
        }
        if candidate.tip().total_difficulty() <= self.live.tip().total_difficulty() {
            return Ok(false);
        }
        self.replace_log(staged, candidate, frames)?;
        Ok(true)
    }

    fn replace_log(
        &mut self,
        staged: tempfile::NamedTempFile,
        candidate: VerifiedPoint,
        frames: Vec<Frame>,
    ) -> io::Result<()> {
        let length = staged.as_file().metadata()?.len();
        drop(publish(staged, &self.path)?);
        self.frames = frames;
        self.verified_end = length;
        self.live = candidate;
        self.rebase = None;
        self.publication_pending = true;
        self.flush_publication()
    }

    fn flush_publication(&mut self) -> io::Result<()> {
        if self.publication_pending {
            sync_parent(&self.path)?;
            self.publication_pending = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, error::Error};

    #[test]
    #[ignore = "uses the reproduced 20480-block point and two public successors"]
    fn append_requires_the_saved_receipt_and_verified_boundary() -> Result<(), Box<dyn Error>> {
        let fixture = PathBuf::from(env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?);
        let first = fs::read(fixture.with_file_name("header-20481.bin"))?;
        let second = fs::read(fixture.with_file_name("header-20482.bin"))?;
        let root = tempfile::tempdir()?;
        let mut store = Store::open(root.path())?;
        let now = 2_000_000_000;
        store.install_at(&fs::read(fixture)?, now)?;
        let mut anchor = store.anchor(now)?;
        let path = anchor.path.clone();
        let original = fs::read(&path)?;
        let mut damaged = original.clone();
        // Keep the magic and length intact but change the receipt commitment.
        damaged[PREFIX_LEN - 1] ^= 1;
        fs::write(&path, &damaged)?;
        assert_eq!(
            anchor.append(&first, now).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(anchor.point().tip().height, 20_480);
        assert_eq!(fs::read(&path)?, damaged);
        drop(anchor);
        drop(store);
        assert_eq!(
            Store::open(root.path())?
                .into_anchor(now)?
                .point()
                .tip()
                .height,
            20_480
        );

        fs::write(&path, original)?;
        let mut store = Store::open(root.path())?;
        let mut anchor = store.anchor(now)?;
        assert_eq!(anchor.path, path);
        anchor.append(&first, now)?;
        let original = fs::read(&path)?;
        let mut bad_tail = original.clone();
        *bad_tail.last_mut().ok_or("empty fixture journal")? ^= 1;
        let mut extra_byte = original.clone();
        extra_byte.push(0);
        for damaged in [bad_tail, extra_byte] {
            fs::write(&path, &damaged)?;
            assert_eq!(
                anchor.append(&second, now).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(anchor.point().tip().height, 20_481);
            assert_eq!(fs::read(&path)?, damaged);
        }
        fs::write(&path, original)?;
        anchor.append(&second, now)?;
        drop(anchor);
        drop(store);
        assert_eq!(
            Store::open(root.path())?
                .into_anchor(now)?
                .point()
                .tip()
                .height,
            20_482
        );
        Ok(())
    }

    #[test]
    #[ignore = "uses the reproduced 20480-block point and two public successors"]
    fn finds_verified_overlap_above_a_pruned_point() -> Result<(), Box<dyn Error>> {
        let bytes = fs::read(env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?)?;
        let root = tempfile::tempdir()?;
        let mut store = Store::open(root.path())?;
        let now = 2_000_000_000;
        store.install_at(&bytes, now)?;
        let mut anchor = store.anchor(now)?;
        let fixture = PathBuf::from(env::var_os("GPU_POINT_NEWER").ok_or("GPU_POINT_NEWER")?);
        let fixture = fixture.parent().ok_or("missing point directory")?;
        let first = fs::read(fixture.join("header-20481.bin"))?;
        let second = fs::read(fixture.join("header-20482.bin"))?;
        anchor.append(&first, now)?;
        let overlap = hash_bytes(anchor.point().tip());
        let mut expected = anchor.point().clone();
        expected.append(&second, now)?;
        let tip = expected.tip();
        let selected = TipInfo {
            height: tip.height,
            hash: hash_bytes(tip),
            total_work: tip.total_difficulty().to_num(),
            time: tip.timestamp.timestamp().try_into()?,
        };
        let target_only = |height| (height == selected.height).then_some(selected.hash);
        let read_target = |height| {
            assert_eq!(height, selected.height);
            Ok(second.clone())
        };
        let conflicting = |height| {
            assert_eq!(height, 20_480, "no journal replay after an immutable-point conflict");
            Some([0xab; 32])
        };
        assert_eq!(anchor.advance_rebase(selected, 20_480, conflicting, read_target, now)?, Progress::NeedsRebase);
        assert_eq!(hash_bytes(anchor.point().tip()), overlap);
        assert_eq!(
            anchor.advance_rebase(selected, 20_482, target_only, read_target, now)?,
            Progress::NeedsRebase
        );
        let probes = std::cell::Cell::new(0);
        let unchanged = |height| {
            probes.set(probes.get() + 1);
            target_only(height)
        };
        assert_eq!(anchor.advance_rebase(selected, 20_482, unchanged, read_target, now)?, Progress::NeedsRebase);
        assert_eq!(probes.get(), 0, "the same retained branch must not replay the rejected journal");
        let retained = |height| match height {
            20_481 => Some(overlap),
            _ => target_only(height),
        };
        assert_eq!(
            anchor.advance_rebase(selected, 20_481, retained, read_target, now)?,
            Progress::Advanced(20_482)
        );
        drop(anchor);
        assert_eq!(hash_bytes(store.anchor(now)?.point().tip()), selected.hash);
        Ok(())
    }

    #[test]
    #[ignore = "uses the offline early GPU_POINT_FIXTURE and its public successors"]
    fn clock_rollback_between_rebase_rounds_keeps_the_old_journal() -> Result<(), Box<dyn Error>> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(root.path())?;
        let now = 2_000_000_000;
        let source = env::var_os("GPU_POINT_FIXTURE").ok_or("GPU_POINT_FIXTURE")?;
        store.import_file(Path::new(&source), now)?;
        let mut anchor = store.anchor(now)?;
        let mut reader = File::open(env::var_os("GPU_POINT_PUBLIC_TAIL").ok_or("GPU_POINT_PUBLIC_TAIL")?)?;
        let base = anchor.point().tip().height;
        let mut hashes = vec![hash_bytes(anchor.point().tip())];
        let mut headers = Vec::new();
        let mut buffer = [0; MAX_HEADER_LEN];
        let mut expected = anchor.point().clone();
        for _ in 0..MAX_BATCH_HEADERS {
            let n = next_header(&mut reader, &mut buffer)?.ok_or("short fixture")?;
            expected.append(&buffer[..n], now)?;
            hashes.push(hash_bytes(expected.tip()));
            headers.push(buffer[..n].to_vec());
        }
        let tip = expected.tip();
        let target = TipInfo { height: tip.height, hash: hash_bytes(tip), time: tip.timestamp.timestamp().try_into()?,
            total_work: tip.total_difficulty().to_num() };
        let digest = |h: u64| hashes.get((h - base) as usize).copied();
        let frame = |h: u64| Ok(headers[(h - base - 1) as usize].clone());
        assert_eq!(anchor.advance_rebase(target, base, digest, frame, now)?, Progress::Rebasing);
        let before = fs::read(&anchor.path)?;
        let pruned = |h| (h == target.height).then_some(target.hash);
        assert_eq!(anchor.advance_rebase(target, target.height, pruned, frame, now)?, Progress::NeedsRebase);
        assert_eq!(fs::read(&anchor.path)?, before);
        assert_eq!(anchor.advance_rebase(target, base, digest, frame, now)?, Progress::Rebasing);
        let earlier = target.time - grin_core::global::get_future_time_limit() - 1;
        assert!(check_time(anchor.point(), earlier).is_ok());
        assert!(matches!(anchor.advance_rebase(target, base, digest, frame, earlier),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(fs::read(&anchor.path)?, before);
        assert_eq!(anchor.point().tip().height, base);

        // A longer saved journal needs more than one pass just to search it.
        // Widen the retained window after the search has passed the common
        // ancestor. The new window must be searched from the start.
        anchor.append_batch(headers.iter().map(Vec::as_slice), now)?;
        let n = next_header(&mut reader, &mut buffer)?.ok_or("missing successor")?;
        expected.append(&buffer[..n], now)?;
        let next = expected.tip();
        let longer = TipInfo { height: next.height, hash: hash_bytes(next),
            time: next.timestamp.timestamp().try_into()?, total_work: next.total_difficulty().to_num() };
        let ancestor = hashes.first().copied().ok_or("missing base hash")?;
        let fork_hash = |height: u64| if height == base { ancestor }
            else if height == longer.height { longer.hash } else { [0x41; 32] };
        let early_floor = base.checked_add(1).ok_or("height overflow")?;
        let narrowed = |h| (h >= early_floor).then(|| fork_hash(h));
        let restored = |h| (h >= base).then(|| fork_hash(h));
        let no_frame = |_| Err(io::Error::other("only the overlap search should run"));
        assert_eq!(anchor.advance_rebase(longer, early_floor, narrowed, no_frame, now)?, Progress::Rebasing);
        assert_eq!(anchor.advance_rebase(longer, base, restored, no_frame, now)?, Progress::Rebasing);
        assert_eq!(anchor.rebase.as_ref().and_then(|job| job.common.as_ref())
            .map(|(state, _)| state.tip().height), Some(base));
        assert_eq!(anchor.point().tip().height, target.height);
        Ok(())
    }
}
