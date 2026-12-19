//! Reissue a retired point without ever making it a VerifiedPoint. The
//! original directory remains available for recovery. A directory rename
//! publishes both journals, both receipts and any private companion together.
use super::{
    enroll, exists, history, Companion, GpuPoint, Store, HEIGHT, INPUT, PAIRED, RELEASE_RECEIPT,
    REQUIRED, STORE, USER_M3,
};
use fly_chain_headers::chain::sync_directory;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub(super) const CURRENT: &str = "paired-4149868-046";
const PINNED: &str = "paired-4149868-pinned";
const PENDING: &str = "recover-m3-046";
const OLD_M3: &str = "e64fd45c86da3bf25ab91ac3fc85d8ce04f5f67cced5c778cd6b29d703188430";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "ZeroRisk generation missing or incompatible; restore the matching profile",
    )
}

pub(super) fn recovery_message(height: u64) -> String {
    format!("Import a GSZKR 0.4.6 .gsz + .gsk51 pair for the saved boundary at block {height}")
}

// The unverified journal is only a restriction on a replacement. Neither a
// height nor a matching digest ever authorizes a receipt or a saved header.
pub(super) fn endpoint(raw: &[u8]) -> Option<&[u8; 112]> {
    if !raw.starts_with(b"GRINPT1\0") || raw.get(12..28)? != b"GRINGP1\0GRINR01\0" {
        return None;
    }
    raw.get(172..284)?.try_into().ok()
}

pub(super) fn height(end: &[u8; 112]) -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = *end;
    u64::from_be_bytes([a, b, c, d, e, f, g, h])
}

fn context(raw: &[u8]) -> Option<&[u8]> {
    let n = u32::from_be_bytes(raw.get(8..12)?.try_into().ok()?) as usize;
    raw.get(12usize.checked_add(n)?..)
        .filter(|s| s.starts_with(b"GRINCTX1"))
}

// Recognize an existing profile without feeding unapproved bytes into the
// verifier. This permits only a fresh start on the embedded, pinned pair.
pub(super) fn superseded(raw: &[u8]) -> bool {
    raw != RELEASE_RECEIPT
        && endpoint(raw).is_some()
        && context(raw).is_some()
        && !previous_release(raw)
}

// Prefer either intact release bank over a broken spare. A committed pair
// cannot be recovered from a single unrelated, older unpaired receipt.
fn replace_pair(banks: &[Vec<u8>], saved: Option<&[u8; 112]>) -> bool {
    !banks.iter().any(|b| b == RELEASE_RECEIPT || previous_release(b))
        && banks.iter().any(|b| {
            superseded(b)
                && endpoint(b).is_some_and(|end| match saved {
                    Some(expected) => end == expected,
                    None => height(end) >= HEIGHT,
                })
        })
}

// receipt_banks deduplicates matching copies and skips unreadable slots.
// Require both physical banks to match before replacing an older paired
// generation with no saved boundary. Only the embedded pair is installed.
fn matching_older_pair(storage: &Path, banks: &[Vec<u8>]) -> bool {
    let [raw] = banks else { return false };
    raw.as_slice() != super::pair::OLD_M3
        && endpoint(raw).is_some_and(|end| height(end) < HEIGHT)
        && superseded(raw)
        && ["point-a.gspoint", "point-b.gspoint"].iter().all(|name| {
            history::read(&storage.join(name), raw.len())
                .is_ok_and(|copy| copy.as_slice() == raw.as_slice())
        })
}

pub(super) fn previous_release(raw: &[u8]) -> bool {
    format!("{:x}", Sha256::digest(raw)) == OLD_M3
        && endpoint(raw).is_some_and(|e| Some(e) == endpoint(RELEASE_RECEIPT))
        && context(raw).is_some_and(|c| Some(c) == context(RELEASE_RECEIPT))
}

pub(super) fn public_generation(dir: &Path) -> io::Result<bool> {
    Ok(!exists(&dir.join(REQUIRED).join(PENDING))?)
}

pub(super) fn pending(dir: &Path) -> io::Result<Option<[u8; 112]>> {
    let required = dir.join(REQUIRED);
    let path = required.join(PENDING);
    if !exists(&path)? || exists(&required.join(CURRENT))? || exists(&required.join(PINNED))? {
        return Ok(None);
    }
    Store::check_directory(&required)?;
    let end = history::read(&path, 112)?
        .try_into()
        .map_err(|_| invalid())?;
    Ok(Some(end))
}

fn require_import(dir: &Path, end: &[u8; 112]) -> io::Result<()> {
    let required = dir.join(REQUIRED);
    enroll(&required)?;
    enroll(&required.join(USER_M3))?;
    if let Some(saved) = pending(dir)? {
        return if saved == *end {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    let mut marker = tempfile::NamedTempFile::new_in(&required)?;
    marker.write_all(end)?;
    marker.as_file().sync_all()?;
    marker
        .persist_noclobber(required.join(PENDING))
        .map_err(|e| e.error)?;
    sync_directory(&required)
}

fn open_generation(
    storage: &Path,
    input: Option<&Path>,
    now: u64,
    progress: impl FnMut(u64) -> bool,
) -> io::Result<GpuPoint> {
    Store::check_directory(storage)?;
    let pair = history::restore(storage, now)?;
    let receipt = pair.export_bytes().0;
    let anchor = Store::open(storage)?.resume_pair(input, receipt, now, progress)?;
    if anchor.base_point().tip() != pair.header() {
        return Err(invalid());
    }
    Ok(GpuPoint::Active {
        anchor: Box::new(anchor),
        companion: Companion::Bound(Box::new(pair)),
        phase: "checking",
        error: None,
    })
}

// The old reissue protocol could have restored a private boundary above
// the release. A fresh generation must not copy its journals or relax its
// privacy policy. Commit the marker only after reopening both proofs.
pub(super) fn pinned(
    dir: &Path,
    now: u64,
    mut progress: impl FnMut(u64) -> bool,
) -> io::Result<GpuPoint> {
    let root = dir.join(STORE);
    let required = dir.join(REQUIRED);
    let storage = root.join(PINNED);
    let committed = required.join(PINNED);
    if !exists(&required)? {
        enroll(&required)?;
    }
    let private = required.join(USER_M3);
    if !exists(&private)? {
        enroll(&private)?;
    }
    Store::check_directory(&private)?;
    if !exists(&storage)? {
        if exists(&committed)? {
            return Err(invalid());
        }
        super::install_release_store(&root, &storage, None, now, &mut progress)?;
    }
    Store::check_directory(&storage)?;
    let anchor = Store::open(&storage)?.resume_pair(None, RELEASE_RECEIPT, now, progress)?;
    let pair = history::release_pair(anchor.base_point(), now)?;
    if !exists(&committed)? {
        enroll(&committed)?;
    }
    Store::check_directory(&committed)?;
    Ok(GpuPoint::Active {
        anchor: Box::new(anchor),
        companion: Companion::Bound(Box::new(pair)),
        phase: "checking",
        error: None,
    })
}

pub(super) fn open(
    dir: &Path,
    now: u64,
    mut progress: impl FnMut(u64) -> bool,
) -> io::Result<Option<GpuPoint>> {
    let root = dir.join(STORE);
    let required = dir.join(REQUIRED);
    let active = root.join(CURRENT);
    let switched = required.join(CURRENT);
    if exists(&root.join(PINNED))? || exists(&required.join(PINNED))? {
        Store::check_directory(&required.join(USER_M3))?;
        return pinned(dir, now, progress).map(Some);
    }
    if exists(&active)? {
        if !exists(&required)? {
            return Err(invalid());
        }
        let input = dir.join(INPUT);
        let source = exists(&input)?.then_some(input.as_path());
        if source.is_some() && !exists(&required.join(USER_M3))? {
            enroll(&required.join(USER_M3))?;
        }
        let saved = if public_generation(dir)? {
            None
        } else {
            Store::check_directory(&required.join(USER_M3))?;
            let bytes = history::read(&required.join(PENDING), 112)?;
            Some(<[u8; 112]>::try_from(bytes).map_err(|_| invalid())?)
        };
        if replace_pair(&Store::open(&active)?.receipt_banks()?, saved.as_ref()) {
            return pinned(dir, now, progress).map(Some);
        }
        if saved.as_ref().is_some_and(|end| height(end) != HEIGHT) {
            return Err(invalid());
        }
        let point = open_generation(&active, source, now, &mut progress)?;
        let pair = point.pair().ok_or_else(invalid)?;
        if public_generation(dir)? {
            if pair.export_history() != Some((RELEASE_RECEIPT, super::RELEASE_HISTORY)) {
                return Err(invalid());
            }
        } else {
            let receipt = pair.export_bytes().0;
            let saved = history::read(&required.join(PENDING), 112)?;
            if !exists(&required.join(USER_M3))?
                || endpoint(receipt).map(|e| e.as_slice()) != Some(saved.as_slice())
            {
                return Err(invalid());
            }
        }
        if !exists(&switched)? {
            enroll(&switched)?;
        }
        Store::check_directory(&switched)?;
        return Ok(Some(point));
    }
    if exists(&switched)? {
        // A missing committed generation is never a license to rerun an
        // upgrade against the old (and potentially shorter) journal.
        return Err(invalid());
    }
    if !exists(&root)? {
        return Ok(None);
    }
    let nested = root.join(PAIRED);
    let paired = exists(&nested)?;
    let storage = if paired { &nested } else { &root };
    let previous = Store::open(storage)?;
    let banks = previous.receipt_banks()?;
    let saved = pending(dir)?;
    if saved.is_none() && banks.iter().any(|b| b == RELEASE_RECEIPT) {
        return Ok(None);
    }
    let Some(old) = banks.iter().find(|b| previous_release(b)) else {
        if replace_pair(&banks, saved.as_ref())
            || (saved.is_none()
                && (paired || exists(&required.join(PAIRED))?)
                && matching_older_pair(storage, &banks))
        {
            return pinned(dir, now, progress).map(Some);
        }
        return if saved.is_some() {
            Err(invalid())
        } else {
            Ok(None)
        };
    };
    let private = exists(&required.join(USER_M3))?
        || exists(&dir.join(INPUT))?
        || !exists(&required)?
        || !(paired || exists(&required.join(PAIRED))?)
        || saved.is_some();
    let end = endpoint(old).ok_or_else(invalid)?;
    let pair = if private {
        require_import(dir, end)?;
        match history::restored_import(dir, now)? {
            Some(p) if endpoint(p.export_bytes().0) == Some(end) => p,
            // A user-selected release may also require a later history.
            // An explicit repair of that later boundary authenticates H.
            Some(p) if p.header().height > HEIGHT => {
                history::embedded(now)?
            }
            _ => {
                return Ok(Some(GpuPoint::Recovering {
                    basis: Box::new(history::embedded(now)?),
                    height: history::recovery_height(dir).unwrap_or_else(|| height(end)),
                }));
            }
        }
    } else {
        history::embedded(now)?
    };
    let receipt = pair.export_bytes().0;
    if endpoint(receipt) != Some(end) || context(old).is_none() || context(old) != context(receipt)
    {
        return Err(invalid());
    }

    let stage = tempfile::Builder::new()
        .prefix(".zerorisk-046-")
        .tempdir_in(&root)?;
    let tip = Store::open(stage.path())?.stage_reissue(&previous, receipt, now, &mut progress)?;
    history::save_base(stage.path(), pair)?;
    sync_directory(stage.path())?;
    let reopened = open_generation(stage.path(), None, now, &mut progress)?;
    if reopened.anchor().is_none_or(|a| a.point().tip() != &tip) {
        return Err(invalid());
    }
    drop(reopened);
    fs::rename(stage.path(), &active)?;
    sync_directory(&root)?;
    enroll(&switched)?;
    open_generation(&active, None, now, progress).map(Some)
}
