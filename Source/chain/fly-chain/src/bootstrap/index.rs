//! Commit a prefix of checked headers in bounded batches. The index retains
//! the Grin header hash, its position-dependent header PMMR leaf, and work.
//! The verifier snapshot is the publication point for an index prefix.

use super::{atomic, compact, invalid};
use fly_chain_headers::Net;
use grin_core::{core::hash::HashWriter, ser::Writer};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(super) const INDEX: &str = "autonomous-index-v1.bin";
pub(super) const SNAPSHOT: &str = "autonomous-verifier-v1.bin";
const INDEX_MAGIC: &[u8; 8] = b"GSINDEX1";
const SNAPSHOT_MAGIC: &[u8; 8] = b"GSVERIF1";
const DIGEST_SIZE: usize = 32;
const WORK_SIZE: usize = 8;
const NETWORK_HEADER: usize = 8 + 1 + DIGEST_SIZE;
const SNAPSHOT_HEADER: usize = NETWORK_HEADER + 2 * WORK_SIZE + DIGEST_SIZE;
const RECORD_SIZE: usize = 2 * DIGEST_SIZE + WORK_SIZE;
const RECORD_BYTES: u64 = RECORD_SIZE as u64;
const COUNT_SIZE: usize = 4;
const BATCH_OVERHEAD: usize = COUNT_SIZE + DIGEST_SIZE;
const MAX_BATCH: usize = 50_000;
const MAX_BATCHES: usize = 512 * 1024;
const MAX_PAYLOAD: usize = 3 * 1024 * 1024;
const MAX_SNAPSHOT: usize = SNAPSHOT_HEADER + MAX_PAYLOAD + DIGEST_SIZE;
const BUFFER_SIZE: usize = 1 << 20;

#[cfg(test)]
const STOP_PHASE: &str = "GRINSIGHT_TEST_INDEX_KILL_PHASE";
#[cfg(test)]
const STOP_DIR: &str = "GRINSIGHT_TEST_INDEX_KILL_DIR";
#[cfg(test)]
const STOP_MARKER: &str = "index-at-interruption-boundary";

/// Tests run a child of the test binary against a private fixture. The child
/// pauses at a real publication boundary until the parent terminates it.
#[cfg(test)]
pub(super) fn pause_snapshot_test(dir: &Path, name: &str, phase: &str) -> io::Result<()> {
    if name == SNAPSHOT
        && std::env::var_os(STOP_PHASE).as_deref() == Some(std::ffi::OsStr::new(phase))
        && std::env::var_os(STOP_DIR).is_some_and(|expected| dir == Path::new(&expected))
    {
        fs::write(dir.join(STOP_MARKER), phase.as_bytes())?;
        std::thread::sleep(std::time::Duration::from_secs(30));
        return Err(io::Error::other(
            "test child was not terminated at the requested boundary",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) hash: [u8; 32],
    pub(super) pmmr_leaf: [u8; 32],
    pub(super) total_work: u64,
}

impl Entry {
    fn encode(self) -> [u8; RECORD_SIZE] {
        let mut raw = [0; RECORD_SIZE];
        let (regular, rest) = raw.split_at_mut(DIGEST_SIZE);
        let (indexed, work) = rest.split_at_mut(DIGEST_SIZE);
        regular.copy_from_slice(&self.hash);
        indexed.copy_from_slice(&self.pmmr_leaf);
        work.copy_from_slice(&self.total_work.to_be_bytes());
        raw
    }

    fn decode(raw: &[u8; RECORD_SIZE]) -> Self {
        let (regular, rest) = raw.split_at(DIGEST_SIZE);
        let (indexed, raw_work) = rest.split_at(DIGEST_SIZE);
        let mut hash = [0; 32];
        hash.copy_from_slice(regular);
        let mut pmmr_leaf = [0; 32];
        pmmr_leaf.copy_from_slice(indexed);
        let mut work = [0; WORK_SIZE];
        work.copy_from_slice(raw_work);
        Self {
            hash,
            pmmr_leaf,
            total_work: u64::from_be_bytes(work),
        }
    }
}

fn hash(parts: &[&[u8]]) -> io::Result<[u8; DIGEST_SIZE]> {
    let mut writer = HashWriter::default();
    for part in parts {
        writer.write_fixed_bytes(part).map_err(io::Error::other)?;
    }
    let mut digest = [0; DIGEST_SIZE];
    writer.finalize(&mut digest);
    Ok(digest)
}

fn network_header(magic: &[u8; 8], net: Net) -> [u8; NETWORK_HEADER] {
    let mut raw = [0; NETWORK_HEADER];
    let (prefix, genesis) = raw.split_at_mut(9);
    let (signature, tag) = prefix.split_at_mut(8);
    signature.copy_from_slice(magic);
    tag.copy_from_slice(&[net.tag()]);
    genesis.copy_from_slice(&net.genesis_hash());
    raw
}

fn read_exact(reader: &mut impl Read, raw: &mut [u8]) -> io::Result<()> {
    reader.read_exact(raw).map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            invalid("truncated committed genesis data")
        } else {
            err
        }
    })
}

fn read_array<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut raw = [0; N];
    read_exact(reader, &mut raw)?;
    Ok(raw)
}

fn regular(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(invalid("genesis index or snapshot is not a regular file"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid("genesis index or snapshot is a reparse point"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Commit {
    count: u64,
    end: u64,
    digest: [u8; DIGEST_SIZE],
}

impl Commit {
    fn initial(header: &[u8; NETWORK_HEADER]) -> io::Result<Self> {
        Ok(Self {
            count: 0,
            end: u64::try_from(NETWORK_HEADER).map_err(io::Error::other)?,
            digest: hash(&[header])?,
        })
    }

    fn snapshot(self, net: Net, payload: &[u8]) -> io::Result<Vec<u8>> {
        if payload.len() > MAX_PAYLOAD {
            return Err(invalid("genesis verifier snapshot is oversized"));
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&network_header(SNAPSHOT_MAGIC, net));
        raw.extend_from_slice(&self.count.to_be_bytes());
        raw.extend_from_slice(&self.end.to_be_bytes());
        raw.extend_from_slice(&self.digest);
        raw.extend_from_slice(payload);
        raw.extend_from_slice(&hash(&[&raw])?);
        Ok(raw)
    }

    fn open_snapshot(raw: &[u8], net: Net) -> io::Result<(Self, Vec<u8>)> {
        let (contents, digest) = raw
            .split_last_chunk::<DIGEST_SIZE>()
            .ok_or_else(|| invalid("truncated genesis verifier snapshot"))?;
        let (header, payload) = contents
            .split_first_chunk::<NETWORK_HEADER>()
            .ok_or_else(|| invalid("truncated genesis verifier snapshot"))?;
        if raw.len() > MAX_SNAPSHOT || *header != network_header(SNAPSHOT_MAGIC, net) {
            return Err(invalid(
                "genesis verifier snapshot schema or network mismatch",
            ));
        }
        if *digest != hash(&[contents])? {
            return Err(invalid("genesis verifier snapshot checksum mismatch"));
        }
        let (count, payload) = payload
            .split_first_chunk::<8>()
            .ok_or_else(|| invalid("truncated genesis verifier snapshot count"))?;
        let (end, payload) = payload
            .split_first_chunk::<8>()
            .ok_or_else(|| invalid("truncated genesis verifier snapshot boundary"))?;
        let (prefix, payload) = payload
            .split_first_chunk::<DIGEST_SIZE>()
            .ok_or_else(|| invalid("truncated genesis verifier snapshot prefix hash"))?;
        let count = u64::from_be_bytes(*count);
        if count == 0 {
            return Err(invalid("genesis verifier snapshot has no checked genesis"));
        }
        Ok((
            Self {
                count,
                end: u64::from_be_bytes(*end),
                digest: *prefix,
            },
            payload.to_vec(),
        ))
    }

    fn extend(self, count: u64, bytes: usize, digest: [u8; DIGEST_SIZE]) -> io::Result<Self> {
        let bytes = u64::try_from(bytes).map_err(io::Error::other)?;
        Ok(Self {
            count: self
                .count
                .checked_add(count)
                .ok_or_else(|| invalid("genesis index row count overflow"))?,
            end: self
                .end
                .checked_add(bytes)
                .ok_or_else(|| invalid("genesis index size overflow"))?,
            digest,
        })
    }
}

#[derive(Clone)]
struct Batch {
    first: u64,
    data: u64,
}

struct Prefix {
    commit: Commit,
    batches: Vec<Batch>,
    last: Entry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteState {
    NeedsTruncation,
    Writable,
    NeedsReopen,
}

struct Cursor {
    reader: BufReader<File>,
    position: Option<u64>,
}

impl Cursor {
    fn new(file: File) -> Self {
        Self {
            reader: BufReader::with_capacity(BUFFER_SIZE, file),
            position: None,
        }
    }

    fn entry(&mut self, offset: u64) -> io::Result<Entry> {
        let previous = self.position.take();
        if previous != Some(offset) {
            let skip = previous
                .and_then(|earlier| offset.checked_sub(earlier))
                .and_then(|n| i64::try_from(n).ok());
            if let Some(skip) =
                skip.filter(|n| usize::try_from(*n).is_ok_and(|n| n <= self.reader.buffer().len()))
            {
                self.reader.seek_relative(skip)?;
            } else {
                self.reader.seek(SeekFrom::Start(offset))?;
            }
        }
        let entry = Entry::decode(&read_array(&mut self.reader)?);
        self.position = offset.checked_add(RECORD_BYTES);
        Ok(entry)
    }

    fn writer(&mut self, end: u64) -> io::Result<&mut File> {
        self.position = None;
        self.reader.seek(SeekFrom::Start(end))?;
        Ok(self.reader.get_mut())
    }
}

impl Prefix {
    fn read(
        file: &mut File,
        net: Net,
        expected: Commit,
        genesis: Entry,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        let header = network_header(INDEX_MAGIC, net);
        let mut reader = BufReader::with_capacity(BUFFER_SIZE, file.take(expected.end));
        if read_array::<NETWORK_HEADER>(&mut reader)? != header {
            return Err(invalid("genesis index schema or network mismatch"));
        }
        let mut commit = Commit::initial(&header)?;
        let mut batches = Vec::new();
        let mut last = genesis;
        let mut data = Vec::new();
        while commit.count < expected.count {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if batches.len() >= MAX_BATCHES {
                return Err(invalid("too many genesis index batches"));
            }
            let count = read_array::<COUNT_SIZE>(&mut reader)?;
            let rows = usize::try_from(u32::from_be_bytes(count)).map_err(io::Error::other)?;
            let rows_u64 = u64::from(u32::from_be_bytes(count));
            if rows == 0
                || rows > MAX_BATCH
                || rows_u64 > expected.count.saturating_sub(commit.count)
            {
                return Err(invalid("genesis index batch count mismatch"));
            }
            let size = rows
                .checked_mul(RECORD_SIZE)
                .ok_or_else(|| invalid("genesis index batch size overflow"))?;
            data.resize(size, 0);
            read_exact(&mut reader, &mut data)?;
            let digest = read_array::<DIGEST_SIZE>(&mut reader)?;
            if digest != hash(&[&commit.digest, &count, &data])? {
                return Err(invalid("genesis index batch checksum mismatch"));
            }
            batches.push(Batch {
                first: commit.count,
                data: commit
                    .end
                    .checked_add(COUNT_SIZE as u64)
                    .ok_or_else(|| invalid("genesis index offset overflow"))?,
            });
            for (i, raw) in data.as_chunks::<RECORD_SIZE>().0.iter().enumerate() {
                let entry = Entry::decode(raw);
                if commit.count == 0 && i == 0 {
                    if entry != genesis {
                        return Err(invalid("genesis index root mismatch"));
                    }
                } else if entry.total_work <= last.total_work {
                    return Err(invalid("genesis index work must increase"));
                }
                last = entry;
            }
            commit = commit.extend(rows_u64, size.saturating_add(BATCH_OVERHEAD), digest)?;
        }
        if commit.end != expected.end || commit.digest != expected.digest {
            return Err(invalid(
                "genesis verifier snapshot does not match the index prefix",
            ));
        }
        Ok(Self {
            commit,
            batches,
            last,
        })
    }
}

/// Checked, committed index prefix. Disk writes are serialized by the caller's
/// history lock. Reading adjacent records uses the same buffer as random lookups.
pub(super) struct Index {
    path: PathBuf,
    net: Net,
    file: Mutex<Cursor>,
    prefix: Prefix,
    write: WriteState,
}

impl Index {
    pub(super) fn create(dir: &Path, net: Net, genesis: Entry, payload: &[u8]) -> io::Result<Self> {
        let path = dir.join(INDEX);
        if compact::exists(&dir.join(SNAPSHOT))? {
            return Err(invalid("genesis verifier snapshot already exists"));
        }
        let header = network_header(INDEX_MAGIC, net);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(&header)?;
        let mut index = Self {
            path,
            net,
            file: Mutex::new(Cursor::new(file)),
            prefix: Prefix {
                commit: Commit::initial(&header)?,
                batches: Vec::new(),
                last: genesis,
            },
            write: WriteState::Writable,
        };
        index.append_and_checkpoint(&[genesis], payload)?;
        Ok(index)
    }

    /// Validate without writing. The caller is responsible for matching the
    /// opaque verifier payload against rows before accepting or truncating it.
    pub(super) fn open(
        dir: &Path,
        net: Net,
        genesis: Entry,
    ) -> io::Result<Option<(Self, Vec<u8>)>> {
        Self::open_until(dir, net, genesis, || false)
    }

    /// Same prefix validation with a stop check at each bounded batch.
    pub(super) fn open_until(
        dir: &Path,
        net: Net,
        genesis: Entry,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Option<(Self, Vec<u8>)>> {
        let path = dir.join(INDEX);
        let snapshot = dir.join(SNAPSHOT);
        match (compact::exists(&path)?, compact::exists(&snapshot)?) {
            (false, false) => return Ok(None),
            (true, true) => {}
            _ => return Err(invalid("incomplete genesis index and snapshot pair")),
        }
        regular(&path)?;
        regular(&snapshot)?;
        let file = File::open(snapshot)?;
        let mut raw = Vec::new();
        let cap = u64::try_from(MAX_SNAPSHOT)
            .map_err(io::Error::other)?
            .saturating_add(1);
        file.take(cap).read_to_end(&mut raw)?;
        let (expected, payload) = Commit::open_snapshot(&raw, net)?;
        let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
        if expected.end > file.metadata()?.len() {
            return Err(invalid("committed genesis index truncated"));
        }
        let prefix = Prefix::read(&mut file, net, expected, genesis, cancelled)?;
        Ok(Some((
            Self {
                path,
                net,
                file: Mutex::new(Cursor::new(file)),
                prefix,
                write: WriteState::NeedsTruncation,
            },
            payload,
        )))
    }

    pub(super) fn truncate_to_snapshot(&mut self) -> io::Result<()> {
        if self.write != WriteState::NeedsTruncation {
            return Err(invalid("truncation needs a freshly opened genesis index"));
        }
        let end = self.prefix.commit.end;
        let file = self
            .file
            .get_mut()
            .map_err(|_| io::Error::other("genesis index lock"))?
            .writer(end)?;
        match file.metadata()?.len().cmp(&end) {
            std::cmp::Ordering::Greater => {
                file.set_len(end)?;
                file.sync_all()?;
            }
            std::cmp::Ordering::Less => return Err(invalid("committed genesis index truncated")),
            std::cmp::Ordering::Equal => {}
        }
        self.write = WriteState::Writable;
        Ok(())
    }

    pub(super) fn len(&self) -> u64 {
        self.prefix.commit.count
    }

    /// Compare complete validated prefixes before retiring a migrated journal.
    pub(super) fn same_commit(&self, other: &Self) -> bool {
        self.net == other.net && self.prefix.commit == other.prefix.commit
    }

    pub(super) fn last(&self) -> Entry {
        self.prefix.last
    }

    /// Reopen after a rejected write. The snapshot may have been renamed
    /// before the OS reported the failure. Keep that append only if it is
    /// the exact transaction the caller attempted.
    pub(super) fn recover_append(
        &mut self,
        genesis: Entry,
        rows: &[Entry],
        payload: &[u8],
    ) -> io::Result<bool> {
        let dir = self.path.parent().ok_or_else(|| invalid("missing genesis index directory"))?;
        let (mut saved, recovery) = Self::open(dir, self.net, genesis)?
            .ok_or_else(|| invalid("lost genesis index snapshot after write failure"))?;
        let published = !self.same_commit(&saved);
        if published {
            let count = u32::try_from(rows.len()).map_err(io::Error::other)?;
            let mut encoded = Vec::new();
            for row in rows {
                encoded.extend_from_slice(&row.encode());
            }
            let previous = self.prefix.commit;
            let digest = hash(&[&previous.digest, &count.to_be_bytes(), &encoded])?;
            let expected = previous.extend(
                u64::from(count),
                encoded.len().saturating_add(BATCH_OVERHEAD),
                digest,
            )?;
            if expected != saved.prefix.commit || recovery != payload {
                return Err(invalid("unexpected genesis commit after write failure"));
            }
        }
        saved.truncate_to_snapshot()?;
        *self = saved;
        Ok(published)
    }

    pub(super) fn at(&self, height: u64) -> io::Result<Entry> {
        if height >= self.len() {
            return Err(invalid("height is outside the committed genesis index"));
        }
        let next = self
            .prefix
            .batches
            .partition_point(|page| page.first <= height);
        let page = next
            .checked_sub(1)
            .and_then(|i| self.prefix.batches.get(i))
            .ok_or_else(|| invalid("height has no genesis index batch"))?;
        let offset = height
            .checked_sub(page.first)
            .and_then(|row| row.checked_mul(RECORD_BYTES))
            .and_then(|offset| page.data.checked_add(offset))
            .ok_or_else(|| invalid("genesis index offset overflow"))?;
        self.file
            .lock()
            .map_err(|_| io::Error::other("genesis index lock"))?
            .entry(offset)
    }

    /// Copy the committed batches preceding the cut, and seal only the
    /// part of the last batch that belongs to the retained common ancestor.
    /// The caller publishes this separate directory only after greater work.
    pub(super) fn fork_through(&self, dir: &Path, height: u64, payload: &[u8]) -> io::Result<Self> {
        let count = height.checked_add(1).filter(|n| *n <= self.len())
            .ok_or_else(|| invalid("genesis fork lies outside the verified index"))?;
        let batches = self.prefix.batches.partition_point(|batch| batch.first <= height);
        let split = batches.checked_sub(1).ok_or_else(|| invalid("missing genesis fork batch"))?;
        let page = self.prefix.batches.get(split).ok_or_else(|| invalid("missing genesis fork page"))?;
        let end = page.data.checked_sub(COUNT_SIZE as u64)
            .ok_or_else(|| invalid("invalid genesis fork offset"))?;
        let mut source = File::open(&self.path)?;
        let last = self.at(page.first.saturating_sub(1))?;
        let previous = if page.first == 0 {
            Commit::initial(&network_header(INDEX_MAGIC, self.net))?
        } else {
            let offset = end.checked_sub(DIGEST_SIZE as u64)
                .ok_or_else(|| invalid("invalid genesis fork digest offset"))?;
            source.seek(SeekFrom::Start(offset))?;
            Commit { count: page.first, end, digest: read_array(&mut source)? }
        };
        let path = dir.join(INDEX);
        let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
        source.seek(SeekFrom::Start(0))?;
        if io::copy(&mut source.take(end), &mut file)? != end {
            return Err(invalid("genesis fork source was truncated"));
        }
        let mut fork = Self {
            path,
            net: self.net,
            file: Mutex::new(Cursor::new(file)),
            prefix: Prefix {
                commit: previous,
                batches: self.prefix.batches.get(..split)
                    .ok_or_else(|| invalid("genesis fork is missing prior batches"))?.to_vec(),
                last,
            },
            write: WriteState::Writable,
        };
        let rows = (page.first..count).map(|at| self.at(at)).collect::<io::Result<Vec<_>>>()?;
        fork.append_and_checkpoint(&rows, payload)?;
        Ok(fork)
    }

    #[cfg(test)]
    fn records(&self) -> io::Result<Records<'_>> {
        let file = File::open(&self.path)?;
        Ok(Records {
            reader: BufReader::with_capacity(BUFFER_SIZE, file),
            batches: self.prefix.batches.iter().peekable(),
            end: self.len(),
            height: 0,
            failed: false,
        })
    }

    pub(super) fn append_and_checkpoint(
        &mut self,
        rows: &[Entry],
        payload: &[u8],
    ) -> io::Result<()> {
        if self.write != WriteState::Writable {
            return Err(invalid(
                "genesis index needs a fresh open before another write",
            ));
        }
        if rows.is_empty() || rows.len() > MAX_BATCH || self.prefix.batches.len() >= MAX_BATCHES {
            return Err(invalid(
                "invalid number of rows or batches in genesis index",
            ));
        }
        let count = u32::try_from(rows.len()).map_err(io::Error::other)?;
        let count_bytes = count.to_be_bytes();
        let previous = self.prefix.commit;
        let mut last = self.last();
        let mut encoded = Vec::new();
        for (i, entry) in rows.iter().enumerate() {
            if !(previous.count == 0 && i == 0) && entry.total_work <= last.total_work {
                return Err(invalid("genesis index work must increase"));
            }
            encoded.extend_from_slice(&entry.encode());
            last = *entry;
        }
        let digest = hash(&[&previous.digest, &count_bytes, &encoded])?;
        let next = previous.extend(
            u64::from(count),
            encoded.len().saturating_add(BATCH_OVERHEAD),
            digest,
        )?;
        let snapshot = next.snapshot(self.net, payload)?;
        let dir = self
            .path
            .parent()
            .ok_or_else(|| invalid("genesis index directory missing"))?;
        let batch = Batch {
            first: previous.count,
            data: previous
                .end
                .checked_add(COUNT_SIZE as u64)
                .ok_or_else(|| invalid("genesis index offset overflow"))?,
        };
        // If either write fails, reopen to discover which snapshot survived.
        // This includes failure of the directory sync after the atomic rename.
        self.write = WriteState::NeedsReopen;
        let file = self
            .file
            .get_mut()
            .map_err(|_| io::Error::other("genesis index lock"))?
            .writer(previous.end)?;
        if file.metadata()?.len() != previous.end {
            return Err(invalid("genesis index size changed before append"));
        }
        file.write_all(&count_bytes)?;
        file.write_all(&encoded)?;
        file.write_all(&digest)?;
        file.sync_all()?;
        #[cfg(test)]
        pause_snapshot_test(dir, SNAPSHOT, "after_index_sync")?;
        atomic(dir, SNAPSHOT, &snapshot)?;
        self.prefix.commit = next;
        self.prefix.last = last;
        self.prefix.batches.push(batch);
        self.write = WriteState::Writable;
        Ok(())
    }
}

#[cfg(test)]
struct Records<'a> {
    reader: BufReader<File>,
    batches: std::iter::Peekable<std::slice::Iter<'a, Batch>>,
    end: u64,
    height: u64,
    failed: bool,
}

#[cfg(test)]
impl Iterator for Records<'_> {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.height >= self.end {
            return None;
        }
        let row = (|| {
            if self
                .batches
                .peek()
                .is_some_and(|batch| batch.first == self.height)
            {
                let batch = self
                    .batches
                    .next()
                    .ok_or_else(|| invalid("missing genesis index batch"))?;
                if batch.first == 0 {
                    self.reader.seek(SeekFrom::Start(batch.data))?;
                } else {
                    self.reader.seek_relative(BATCH_OVERHEAD as i64)?;
                }
            }
            Ok(Entry::decode(&read_array(&mut self.reader)?))
        })();
        self.failed = row.is_err();
        self.height = self.height.saturating_add(1);
        Some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    fn row(tag: u8) -> Entry {
        Entry {
            hash: [tag; 32],
            pmmr_leaf: [tag ^ 0x80; 32],
            total_work: u64::from(tag),
        }
    }

    #[test]
    fn index_reopens_and_truncates_only_after_accepting_the_snapshot() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut index = Index::create(dir, Net::Automated, row(1), b"first")?;
        index.append_and_checkpoint(&[row(2), row(3)], b"second")?;
        let full = fs::metadata(dir.join(INDEX))?.len();
        drop(index);
        let mut tail = OpenOptions::new().append(true).open(dir.join(INDEX))?;
        tail.write_all(b"interrupted next batch")?;
        drop(tail);
        let (mut index, payload) =
            Index::open(dir, Net::Automated, row(1))?.ok_or_else(|| invalid("snapshot missing"))?;
        assert_eq!(payload, b"second");
        assert_eq!(index.len(), 3);
        assert_eq!(index.last(), row(3));
        assert_eq!(index.at(1)?, row(2));
        assert_eq!(
            index.records()?.collect::<io::Result<Vec<_>>>()?,
            [row(1), row(2), row(3)]
        );
        assert!(fs::metadata(dir.join(INDEX))?.len() > full);
        assert!(index.append_and_checkpoint(&[row(4)], b"third").is_err());
        index.truncate_to_snapshot()?;
        assert_eq!(fs::metadata(dir.join(INDEX))?.len(), full);
        index.append_and_checkpoint(&[row(4)], b"third")?;
        assert_eq!(index.at(3)?, row(4));
        Ok(())
    }

    #[test]
    fn write_recovery_accepts_only_the_old_or_exact_new_commit() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut index = Index::create(dir, Net::Automated, row(1), b"genesis")?;

        let state = dir.join(format!("{SNAPSHOT}.next"));
        fs::create_dir(&state)?;
        let next = [row(2), row(4)];
        assert!(index.append_and_checkpoint(&next, b"next").is_err());
        fs::remove_dir(state)?;
        assert!(!index.recover_append(row(1), &next, b"next")?);
        assert_eq!(index.last(), row(1));

        let (mut writer, _) =
            Index::open(dir, Net::Automated, row(1))?.ok_or_else(|| invalid("snapshot missing"))?;
        writer.truncate_to_snapshot()?;
        writer.append_and_checkpoint(&next, b"next")?;
        drop(writer);
        assert!(index.recover_append(row(1), &[row(3), row(4)], b"next").is_err());
        assert!(index.recover_append(row(1), &next, b"other payload").is_err());
        assert!(index.recover_append(row(1), &next, b"next")?);
        assert_eq!(index.records()?.collect::<io::Result<Vec<_>>>()?, [row(1), row(2), row(4)]);
        Ok(())
    }

    #[test]
    fn index_detects_wrong_network_corruption_and_valid_snapshot_with_wrong_prefix(
    ) -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut index = Index::create(dir, Net::Automated, row(1), b"genesis")?;
        index.append_and_checkpoint(&[row(2)], b"second")?;
        let mut wrong = index.prefix.commit;
        wrong.digest = [0; 32];
        atomic(
            dir,
            SNAPSHOT,
            &wrong.snapshot(Net::Automated, b"still well formed")?,
        )?;
        let error = Index::open(dir, Net::Automated, row(1))
            .err()
            .ok_or_else(|| invalid("accepted an incorrect prefix hash"))?;
        assert_eq!(
            error.to_string(),
            "genesis verifier snapshot does not match the index prefix"
        );
        atomic(
            dir,
            SNAPSHOT,
            &index.prefix.commit.snapshot(Net::Automated, b"second")?,
        )?;
        assert_eq!(
            Index::open_until(dir, Net::Automated, row(1), || true)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::Interrupted),
        );
        assert!(Index::open(dir, Net::Test, row(1)).is_err());
        assert!(Index::open(dir, Net::Automated, row(2)).is_err());
        assert!(Index::open(dir, Net::Automated, row(1))?.is_some());
        drop(index);
        let mut file = OpenOptions::new().write(true).open(dir.join(INDEX))?;
        file.seek(SeekFrom::Start(46))?;
        file.write_all(&[99])?;
        drop(file);
        assert!(Index::open(dir, Net::Automated, row(1)).is_err());
        Ok(())
    }

    #[test]
    fn failed_snapshot_publication_leaves_the_previous_commit_readable() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut index = Index::create(dir, Net::Automated, row(1), b"durable genesis")?;
        let stage = dir.join(format!("{SNAPSHOT}.next"));
        // Refuse the snapshot write after the second batch has reached disk.
        fs::create_dir(&stage)?;
        assert!(index
            .append_and_checkpoint(&[row(2)], b"unpublished next block")
            .is_err());
        assert_eq!(index.len(), 1);
        assert!(index
            .append_and_checkpoint(&[row(3)], b"wrong retry")
            .is_err());
        assert!(index.truncate_to_snapshot().is_err());
        drop(index);
        fs::remove_dir(stage)?;

        let (mut reopened, payload) =
            Index::open(dir, Net::Automated, row(1))?.ok_or_else(|| invalid("snapshot missing"))?;
        assert_eq!(payload, b"durable genesis");
        assert_eq!(reopened.last(), row(1));
        assert!(reopened.at(1).is_err());
        reopened.truncate_to_snapshot()?;
        reopened.append_and_checkpoint(&[row(2)], b"published next block")?;
        drop(reopened);

        let (reopened, payload) =
            Index::open(dir, Net::Automated, row(1))?.ok_or_else(|| invalid("snapshot missing"))?;
        assert_eq!(payload, b"published next block");
        assert_eq!(
            reopened.records()?.collect::<io::Result<Vec<_>>>()?,
            [row(1), row(2)]
        );
        Ok(())
    }

    fn wait_for_child(child: &mut Child, dir: &Path, phase: &str) -> io::Result<()> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(12) {
            if fs::read(dir.join(STOP_MARKER)).is_ok_and(|data| data == phase.as_bytes()) {
                return Ok(());
            }
            if child.try_wait()?.is_some() {
                return Err(io::Error::other(format!(
                    "child stopped before reaching {phase}"
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(io::Error::other(format!("child did not reach {phase}")))
    }

    #[test]
    fn killed_at_snapshot_boundary_reopens_exactly_one_commit() -> io::Result<()> {
        if let Some(path) = std::env::var_os(STOP_DIR) {
            let (mut index, _) = Index::open(Path::new(&path), Net::Automated, row(1))?
                .ok_or_else(|| invalid("missing existing commit in child"))?;
            index.truncate_to_snapshot()?;
            index.append_and_checkpoint(&[row(2)], b"second")?;
            return Err(io::Error::other(
                "child did not pause at requested checkpoint boundary",
            ));
        }
        let binary = std::env::current_exe()?;
        for phase in [
            "after_index_sync",
            "before_snapshot_rename",
            "after_snapshot_rename",
        ] {
            let temp = tempfile::tempdir()?;
            let dir = temp.path();
            drop(Index::create(dir, Net::Automated, row(1), b"first")?);
            let mut child = Command::new(&binary)
                .args(["--exact", "bootstrap::index::tests::killed_at_snapshot_boundary_reopens_exactly_one_commit"])
                .env(STOP_DIR, dir)
                .env(STOP_PHASE, phase)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let published = wait_for_child(&mut child, dir, phase);
            let kill = child.kill();
            let status = child.wait();
            published?;
            kill?;
            assert!(!status?.success(), "child exited normally at {phase}");

            let (mut index, payload) = Index::open(dir, Net::Automated, row(1))?
                .ok_or_else(|| invalid("snapshot missing after forced termination"))?;
            let second_committed = phase == "after_snapshot_rename";
            assert_eq!(index.len(), if second_committed { 2 } else { 1 }, "{phase}");
            let expected = if second_committed {
                b"second".as_slice()
            } else {
                b"first".as_slice()
            };
            assert_eq!(payload, expected, "{phase}");
            index.truncate_to_snapshot()?;
            if !second_committed {
                index.append_and_checkpoint(&[row(2)], b"second")?;
            }
            index.append_and_checkpoint(&[row(3)], b"third")?;
            assert_eq!(
                index.records()?.collect::<io::Result<Vec<_>>>()?,
                [row(1), row(2), row(3)],
                "{phase}"
            );
        }
        Ok(())
    }
}
