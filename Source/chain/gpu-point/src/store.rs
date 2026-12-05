//! The two verified GPU point generations owned by a local profile.
use crate::anchor::{self, Anchor, PreparedHeaders};
use crate::resume::{bad_point, VerifiedPoint, MAX_POINT_BYTES};
use fly_chain_headers::{
    chain::{sync_directory, TipInfo},
    hash_bytes,
};
use grin_core::core::BlockHeader;
use std::{
    cmp::Ordering,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SLOTS: [&str; 2] = ["point-a.gspoint", "point-b.gspoint"];
const ANCHORS: [&str; 2] = ["anchor-a.log", "anchor-b.log"];
const NEXT_ANCHORS: [&str; 2] = ["anchor-a-next.log", "anchor-b-next.log"];

/// A profile has one writer, including when several threads share its lease.
///
/// ```compile_fail,E0596
/// use gpu_point::store::Store;
/// fn install_through_shared_lease(store: &Store, bytes: &[u8]) -> std::io::Result<()> {
///     store.install_at(bytes, 0)
/// }
/// ```
pub struct Store {
    root: PathBuf,
    lock: std::sync::Arc<File>,
}

type Observer<'a> = &'a mut dyn FnMut(&VerifiedPoint) -> io::Result<()>;

struct Slot {
    point: VerifiedPoint,
    index: usize,
}

struct UnpairedJournals {
    matching: Option<PathBuf>,
    has_other: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenPurpose {
    Read,
    RepeatImport,
    Install,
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

fn conflicting_tips(a: &BlockHeader, b: &BlockHeader) -> bool {
    a.total_difficulty() == b.total_difficulty() && hash_bytes(a) != hash_bytes(b)
}

fn checked_slot(index: usize, bytes: io::Result<Vec<u8>>) -> io::Result<Option<Slot>> {
    match bytes.and_then(|bytes| VerifiedPoint::open(&bytes).map_err(bad_point)) {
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

fn missing_point() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "no verified GPU point; load a point file",
    )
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
            lock: std::sync::Arc::new(lock),
        })
    }

    fn ordered_slots(&self, updating: bool) -> io::Result<[Option<Slot>; 2]> {
        let raw = SLOTS.map(|name| read_slot(&self.root.join(name)));
        let [left, right] = raw;
        let identical = matches!((&left, &right), (Ok(a), Ok(b)) if a == b);
        let first = checked_slot(0, left);
        let second = if identical {
            Ok(first
                .as_ref()
                .ok()
                .and_then(|slot| slot.as_ref())
                .map(|slot| Slot {
                    point: slot.point.clone(),
                    index: 1,
                }))
        } else {
            checked_slot(1, right)
        };
        match (first, second) {
            (Err(error), _) | (_, Err(error)) if updating => Err(error),
            (Ok(Some(a)), Ok(Some(b))) => {
                match a
                    .point
                    .endpoint()
                    .total_work()
                    .cmp(&b.point.endpoint().total_work())
                {
                    Ordering::Greater => Ok([Some(a), Some(b)]),
                    Ordering::Less => Ok([Some(b), Some(a)]),
                    Ordering::Equal if equal_point(&a.point, &b.point) => Ok([Some(a), Some(b)]),
                    Ordering::Equal => Err(bad(
                        "GPU point slots contain different chains with equal work",
                    )),
                }
            }
            (Ok(Some(slot)), _) | (_, Ok(Some(slot))) => Ok([Some(slot), None]),
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok([None, None]),
        }
    }

    pub fn active(&self) -> io::Result<VerifiedPoint> {
        let [first, _] = self.ordered_slots(false)?;
        Ok(first.ok_or_else(missing_point)?.point)
    }

    fn journal_path(
        &self,
        index: usize,
        point: &VerifiedPoint,
        updating: bool,
    ) -> io::Result<PathBuf> {
        let normal = self.root.join(ANCHORS[index]);
        let next = self.root.join(NEXT_ANCHORS[index]);
        match anchor::journal_matches(&next, point) {
            Ok(Some(true)) => Ok(next),
            Ok(_) => Ok(normal),
            Err(error) => {
                // The alternate may belong to a publication that never finished.
                // Only use the ordinary journal if its prefix positively identifies it.
                if !updating && anchor::journal_matches(&normal, point)? == Some(true) {
                    Ok(normal)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Replay each readable pair. The strongest verified suffix wins, with
    /// the stronger receipt (then A) first on a tie.
    fn open_anchors(
        &self,
        slots: &[Option<Slot>; 2],
        now: u64,
        purpose: OpenPurpose,
        observe: Observer<'_>,
    ) -> io::Result<Vec<(usize, Anchor<'static>)>> {
        let mut opened = Vec::with_capacity(2);
        let mut unavailable = None;
        for slot in slots.iter().flatten() {
            let result = self
                .journal_path(slot.index, &slot.point, purpose == OpenPurpose::Install)
                .and_then(|path| Anchor::open_replaying(path, slot.point.clone(), self.lock.clone(), now, &mut *observe));
            match result {
                Ok(anchor) => opened.push((slot.index, anchor)),
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
                Err(error) if purpose != OpenPurpose::Read || error.kind() == io::ErrorKind::ConnectionAborted => return Err(error),
                Err(error) => {
                    unavailable.get_or_insert(error);
                }
            }
        }
        if opened.is_empty() {
            if let Some(error) = unavailable {
                return Err(error);
            }
        }
        opened
            .sort_by_key(|(_, anchor)| std::cmp::Reverse(anchor.point().tip().total_difficulty()));
        Ok(opened)
    }

    fn selected_anchor(&self, now: u64, observe: Observer<'_>) -> io::Result<Anchor<'static>> {
        let slots = self.ordered_slots(false)?;
        if slots[0].is_none() {
            return Err(missing_point());
        }
        self.open_anchors(&slots, now, OpenPurpose::Read, observe)?
            .into_iter()
            .next()
            .map(|(_, a)| a)
            .ok_or_else(|| bad("no usable GPU anchor journal; load the installed point file"))
    }

    /// Resume the verified suffix with this store's profile lock held.
    pub fn anchor(&mut self, now: u64) -> io::Result<Anchor<'_>> {
        self.selected_anchor(now, &mut |_| Ok(()))
    }

    /// Hand the exclusive profile lease to a long-lived chain process.
    pub fn into_anchor(self, now: u64) -> io::Result<Anchor<'static>> {
        self.selected_anchor(now, &mut |_| Ok(()))
    }

    pub fn import_file(&mut self, source: &Path, now: u64) -> io::Result<()> {
        self.install_at(&read_slot(source)?, now)
    }

    /// Import and hand the already verified anchor to the node without a
    /// second replay of a potentially long suffix.
    pub fn into_imported_anchor(self, source: &Path, now: u64) -> io::Result<Anchor<'static>> {
        self.install_and_open(&read_slot(source)?, now, &mut |_| Ok(()))
    }

    /// Check each saved journal while the node serves startup requests.
    /// Returning false stops replay before another record or a fallback generation.
    pub fn resume_observed(
        self, input: Option<&Path>, now: u64, mut progress: impl FnMut(u64) -> bool,
    ) -> io::Result<Anchor<'static>> {
        let mut observe = |point: &VerifiedPoint| {
            if progress(point.tip().height) { Ok(()) } else {
                Err(io::Error::new(io::ErrorKind::ConnectionAborted, "GPU anchor replay stopped"))
            }
        };
        match input {
            Some(file) => self.install_and_open(&read_slot(file)?, now, &mut observe),
            None => self.selected_anchor(now, &mut observe),
        }
    }

    /// Try both generations. A staged archive must match the selected tip.
    pub fn stage_for_archive(
        &mut self,
        directory: &Path,
        archive: &BlockHeader,
        selected_tip: TipInfo,
        now: u64,
    ) -> io::Result<Option<PreparedHeaders>> {
        let mut first_error = None;
        for slot in self.ordered_slots(false)?.into_iter().flatten() {
            let result = self
                .journal_path(slot.index, &slot.point, false)
                .and_then(|path| {
                    Anchor::stage_replaying(
                        path,
                        slot.point,
                        self.lock.clone(),
                        directory,
                        archive,
                        now,
                    )
                });
            match result {
                Ok(Some(generation)) if generation.chain().tip() == selected_tip => {
                    return Ok(Some(generation));
                }
                Ok(_) => {}
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(None), Err)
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

    /// Honor the current clock and retain the current proof and checked suffix
    /// until the new point is at least as far along the chosen history.
    pub fn install(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.install_at(
            bytes,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_secs(),
        )
    }

    pub fn install_at(&mut self, bytes: &[u8], now: u64) -> io::Result<()> {
        self.install_and_open(bytes, now, &mut |_| Ok(())).map(drop)
    }

    fn unpaired_journals(
        &self,
        index: usize,
        point: &VerifiedPoint,
    ) -> io::Result<UnpairedJournals> {
        let normal = self.root.join(ANCHORS[index]);
        let next = self.root.join(NEXT_ANCHORS[index]);
        let normal_matches = anchor::journal_matches(&normal, point)?;
        let next_matches = anchor::journal_matches(&next, point)?;
        Ok(UnpairedJournals {
            matching: if next_matches == Some(true) {
                Some(next)
            } else if normal_matches == Some(true) {
                Some(normal)
            } else {
                None
            },
            has_other: normal_matches == Some(false) || next_matches == Some(false),
        })
    }

    fn install_without_receipts(
        &self,
        bytes: &[u8],
        point: &VerifiedPoint,
        now: u64,
        observe: Observer<'_>,
    ) -> io::Result<Anchor<'static>> {
        let mut available = Vec::new();
        for index in 0..SLOTS.len() {
            let banks = self.unpaired_journals(index, point)?;
            let path = match banks.matching {
                Some(path) => path,
                None if banks.has_other => continue,
                None => self.root.join(ANCHORS[index]),
            };
            let anchor = Anchor::open_replaying(path, point.clone(), self.lock.clone(), now, &mut *observe)?;
            available.push((index, anchor));
        }
        for (index, _) in &available {
            self.replace(*index, bytes)?;
        }
        available
            .into_iter()
            .max_by_key(|(index, a)| {
                (
                    a.point().tip().total_difficulty(),
                    std::cmp::Reverse(*index),
                )
            })
            .map(|(_, anchor)| anchor)
            .ok_or_else(|| bad("restore a GPU point matching a surviving journal"))
    }

    fn replay_for_install(
        &self,
        path: PathBuf,
        candidate: &VerifiedPoint,
        checkpoints: [&BlockHeader; 2],
        now: u64,
        observe: Observer<'_>,
    ) -> io::Result<Anchor<'static>> {
        // When the suffix supplies work missing from the receipt, it must pass
        // through the installed history that justified the previous work floor.
        let mut pending = checkpoints
            .map(|h| (candidate.tip().total_difficulty() < h.total_difficulty()).then_some(h));
        let recovered =
            Anchor::open_replaying(path, candidate.clone(), self.lock.clone(), now, |point| {
                observe(point)?;
                let tip = point.tip();
                for checkpoint in &mut pending {
                    if let Some(expected) = *checkpoint {
                        if tip.height == expected.height {
                            if hash_bytes(tip) != hash_bytes(expected) {
                                return Err(bad("GPU point conflicts with the verified anchor"));
                            }
                            *checkpoint = None;
                        }
                    }
                }
                Ok(())
            })?;
        if pending
            .into_iter()
            .flatten()
            .any(|h| recovered.point().tip().total_difficulty() >= h.total_difficulty())
        {
            return Err(bad("GPU point conflicts with the verified anchor"));
        }
        Ok(recovered)
    }

    fn install_and_open(&self, bytes: &[u8], now: u64, observe: Observer<'_>) -> io::Result<Anchor<'static>> {
        let candidate = VerifiedPoint::open(bytes).map_err(bad_point)?;
        anchor::check_time(&candidate, now)?;
        let slots = self.ordered_slots(true)?;
        let Some(highest) = &slots[0] else {
            return self.install_without_receipts(bytes, &candidate, now, observe);
        };

        let known = slots
            .iter()
            .flatten()
            .any(|slot| equal_point(&slot.point, &candidate));
        let purpose = if known && slots[1].is_some() {
            OpenPurpose::RepeatImport
        } else {
            OpenPurpose::Install
        };
        let opened = self.open_anchors(&slots, now, purpose, observe)?;
        if known {
            if opened.is_empty() && !equal_point(&highest.point, &candidate) {
                return Err(bad("restore the strongest installed GPU point"));
            }
            let mut repaired = false;
            for slot in slots
                .iter()
                .flatten()
                .filter(|slot| equal_point(&slot.point, &candidate))
            {
                if !opened.iter().any(|(index, _)| *index == slot.index) {
                    self.recover_journal(slot)?;
                    repaired = true;
                }
            }
            if slots[1].is_none() {
                let missing = 1 - highest.index;
                // A different bank may be the only surviving part of the other
                // generation. Leave the slot vacant for its original receipt.
                let banks = self.unpaired_journals(missing, &candidate)?;
                if let Some(path) = banks.matching {
                    Anchor::open_replaying(path, candidate.clone(), self.lock.clone(), now, &mut *observe)?;
                    self.replace(missing, bytes)?;
                    repaired = true;
                } else if !banks.has_other {
                    self.write_generation(missing, bytes, &candidate, None)?;
                    repaired = true;
                }
            }
            // A repeat must keep both distinct receipts, even if the older
            // receipt has the strongest suffix. Only the tip we return is selected.
            sync_directory(&self.root)?;
            if repaired {
                return self.selected_anchor(now, observe);
            }
            return opened
                .into_iter()
                .next()
                .map(|(_, anchor)| anchor)
                .ok_or_else(|| bad("no usable GPU anchor journal after import"));
        }

        let (index, current) = opened
            .into_iter()
            .next()
            .ok_or_else(|| bad("restore the installed GPU point first"))?;
        let reserve = 1 - index;
        let live = current.point().tip();
        let recovered = if slots[1].is_none() {
            let banks = self.unpaired_journals(reserve, &candidate)?;
            if let Some(path) = banks.matching {
                Some(self.replay_for_install(path, &candidate, [highest.point.tip(), live], now, observe)?)
            } else if banks.has_other {
                return Err(bad("restore a GPU point matching the surviving journal"));
            } else {
                None
            }
        } else {
            None
        };
        let tip = recovered
            .as_ref()
            .map_or(candidate.tip(), |anchor| anchor.point().tip());
        if tip.total_difficulty() < highest.point.tip().total_difficulty()
            || tip.total_difficulty() < live.total_difficulty()
        {
            return Err(bad("GPU point has less work than the verified anchor"));
        }
        if conflicting_tips(tip, live)
            || conflicting_tips(tip, highest.point.tip())
            || conflicting_tips(candidate.tip(), live)
            || (candidate.endpoint().total_work() == highest.point.endpoint().total_work()
                && !equal_point(&candidate, &highest.point))
        {
            return Err(bad("GPU point conflicts with the verified anchor"));
        }
        if let Some(anchor) = recovered {
            self.replace(reserve, bytes)?;
            if anchor.point().tip().total_difficulty() == live.total_difficulty()
                && candidate.endpoint().total_work() < highest.point.endpoint().total_work()
            {
                return Ok(current);
            }
            return Ok(anchor);
        }
        let previous = slots
            .iter()
            .flatten()
            .find(|slot| slot.index == reserve)
            .map(|slot| self.journal_path(reserve, &slot.point, true))
            .transpose()?;
        self.write_generation(reserve, bytes, &candidate, previous.as_deref())?;
        self.selected_anchor(now, observe)
    }

    /// Only called for an installed, independently verified receipt after a
    /// definite invalid journal. A busy file or a future header aborts earlier.
    fn recover_journal(&self, slot: &Slot) -> io::Result<()> {
        let alternate = self.root.join(NEXT_ANCHORS[slot.index]);
        let existing = match fs::symlink_metadata(&alternate) {
            Ok(meta) => Some(meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(meta) = existing {
            if !meta.is_file() || redirected(&meta) {
                return Err(bad("GPU recovery journal is not a regular file"));
            }
            // Both banks are occupied. Preserve the displaced bank before
            // publishing a fresh journal. The ordinary bank remains in place.
            let backup = tempfile::Builder::new()
                .prefix("retired-anchor-")
                .tempdir_in(&self.root)?;
            fs::rename(&alternate, backup.path().join(NEXT_ANCHORS[slot.index]))?;
            let backup = backup.keep();
            sync_directory(&backup)?;
            sync_directory(&self.root)?;
        }
        drop(anchor::reset(&alternate, &slot.point)?);
        Ok(())
    }

    fn write_generation(
        &self,
        index: usize,
        bytes: &[u8],
        point: &VerifiedPoint,
        previous: Option<&Path>,
    ) -> io::Result<()> {
        let normal = self.root.join(ANCHORS[index]);
        let alternate = self.root.join(NEXT_ANCHORS[index]);
        let normal_matches = anchor::journal_matches(&normal, point)?;
        let alternate_matches = anchor::journal_matches(&alternate, point)?;
        if normal_matches == Some(true) || alternate_matches == Some(true) {
            // Repair of a missing proof must keep the suffix that belongs to it.
            return self.replace(index, bytes);
        }
        let (fresh, obsolete) = if previous == Some(normal.as_path())
            || (previous.is_none() && normal_matches.is_some())
        {
            (&alternate, &normal)
        } else {
            (&normal, &alternate)
        };
        // Prepare an inactive journal. The proof's atomic rename is the only
        // switch: its authenticated prefix selects the journal after restart.
        drop(anchor::reset(fresh, point)?);
        self.replace(index, bytes)?;
        // Either journal is safe to leave on disk after a crash or cleanup error.
        let _ = fs::remove_file(obsolete);
        Ok(())
    }
}
