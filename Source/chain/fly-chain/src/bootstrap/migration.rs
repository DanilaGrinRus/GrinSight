//! One-time conversion of a former full-header journal.
use super::{
    atomic, compact, index, invalid, pass::Pass, prefix, read_frame_reusing, snapshot, Replay, SharedView, LOG,
};
use fly_chain_headers::{checkpoint, proof, Net};
use std::{
    fs::File,
    io::{self, BufReader},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) const BATCH: usize = 8192;
const PRECHECK_BATCH: usize = 512;
pub(super) const MIGRATING: &str = "converting the saved genesis history";
pub(super) const ORIGIN: &str = "genesis-transfer-origin-v1.json";

#[cfg(test)]
pub(super) fn flush(
    index: &mut index::Index,
    replay: &Replay,
    rows: &mut Vec<index::Entry>,
) -> io::Result<()> {
    if !rows.is_empty() {
        index.append_and_checkpoint(rows, &snapshot::encode(replay)?)?;
        rows.clear();
    }
    Ok(())
}

pub(super) fn migrate_legacy(
    dir: &Path,
    net: Net,
    view: &SharedView,
    stop: &AtomicBool,
    committed: Option<&checkpoint::Start>,
) -> io::Result<()> {
    let path = dir.join(LOG);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let bytes = file.metadata()?.len();
    let target = bytes.div_ceil(400).saturating_sub(1);
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut frame = Vec::with_capacity(fly_chain_headers::MAX_HEADER_LEN);
    let mut replay = Replay::new(net)?;
    let mut pass = Pass::new(net, view, stop);
    if committed.is_some() {
        pass.optional_migration();
    }
    // A damaged or incomplete final frame can follow a verified prefix. Never
    // mistake a complete first header from another network for such a suffix.
    match read_frame_reusing(&mut reader, &mut frame) {
        Ok(Some((first, size))) => {
            replay.verifier.check_genesis(&first).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "wrong network genesis in the header journal; original retained",
                )
            })?;
            replay.end = size;
        }
        Ok(None) | Err(_) if committed.is_some() => {
            return Err(invalid("missing genesis of the committed legacy history"))
        }
        Ok(None) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ) => {}
        Err(e) => return Err(e),
    }
    pass.migrating(&replay, bytes, MIGRATING);
    // The source journal remains allocated until the new files are open.
    pass.preflight(dir, 0, Some(target), 0)?;
    let (stage, mut index) = prefix::stage_new(dir, &replay)?;
    let mut rows = Vec::with_capacity(BATCH);
    let mut original_record = None;
    let mut headers = Vec::with_capacity(PRECHECK_BATCH);
    let mut lengths = Vec::with_capacity(PRECHECK_BATCH);
    'journal: loop {
        headers.clear();
        lengths.clear();
        let end = loop {
            if stop.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if headers.len() == PRECHECK_BATCH {
                break None;
            }
            match read_frame_reusing(&mut reader, &mut frame) {
                Ok(Some((header, frame_bytes))) => {
                    headers.push(header);
                    lengths.push(frame_bytes);
                }
                Ok(None) => break Some(Ok(())),
                Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) => {
                    break Some(Ok(()));
                }
                Err(e) => break Some(Err(e)),
            }
        };
        for (checked, &frame_bytes) in replay.verifier.precheck(&headers).into_iter().zip(&lengths) {
            if stop.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            // Even if a later frame is damaged, keep the first error in
            // journal order, including a valid header ahead of our clock.
            match replay.push_checked(&checked, super::now(), frame_bytes) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::InvalidData => break 'journal,
                Err(e) => return Err(e),
            }
            let header = checked.header();
            if let Some(point) = committed.filter(|point| point.track.target() == header.height) {
                if header == &point.anchor {
                    original_record = replay.verifier.record(point.release_time);
                } else if proof::includes_tracked(point, header) {
                    let stamp = u64::try_from(header.timestamp.timestamp())
                        .map_err(|_| invalid("invalid archive time"))?;
                    original_record = replay.verifier.record(stamp);
                }
            }
            rows.push(snapshot::entry(header));
            if rows.len() == BATCH {
                pass.migrating(&replay, bytes, MIGRATING);
                pass.save(dir, &mut index, &replay, &mut rows, Some(target))?;
            }
        }
        if let Some(result) = end {
            result?;
            break;
        }
    }
    pass.migrating(&replay, bytes, MIGRATING);
    pass.save(dir, &mut index, &replay, &mut rows, Some(target))?;
    drop(reader);
    drop(index);
    let genesis = Replay::new(net)?;
    let (mut verified, payload) =
        index::Index::open(stage.path(), net, snapshot::entry(genesis.verifier.tip()))?
            .ok_or_else(|| invalid("staged genesis index or verifier missing"))?;
    let reopened = snapshot::restore(net, &mut verified, &payload)?;
    if reopened.verifier.tip() != replay.verifier.tip() {
        return Err(invalid(
            "migrated genesis snapshot terminates at another header",
        ));
    }
    if committed.is_some() {
        let record = original_record
            .ok_or_else(|| invalid("legacy journal lacks its committed original point"))?;
        atomic(dir, ORIGIN, &record)?;
    }
    // A crash can leave both a successfully published conversion and its
    // legacy input. Avoid creating another full copy in that case.
    let already_published = prefix::open_prefix(dir, net).is_ok_and(|previous| {
        previous
            .is_some_and(|(old, old_payload)| old.same_commit(&verified) && old_payload == payload)
    });
    drop(verified);
    if already_published {
        fly_chain_headers::chain::sync_directory(dir)?;
        return compact::unlink_file(&path);
    }
    prefix::archive(dir, &prefix::prefix_dir(dir)?)?;
    prefix::publish_initial(dir, stage)?;
    let (mut index, snapshot) = prefix::open_prefix(dir, net)?
        .ok_or_else(|| invalid("published genesis index or verifier missing"))?;
    snapshot::restore(net, &mut index, &snapshot)?;
    compact::unlink_file(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::{checked::{Checked, TestResult}, write_frame};
    use std::{fs, sync::Arc};

    #[test]
    fn migrated_batches_match_the_serial_index_at_the_first_rejection() -> TestResult {
        let net = Net::Main;
        let source = tempfile::tempdir().checked()?;
        let reference = tempfile::tempdir().checked()?;
        let mut replay = Replay::new(net).checked()?;
        let (stage, mut serial) = prefix::stage_new(reference.path(), &replay).checked()?;
        let mut input = include_bytes!("../../../headers/tests/mainnet/first-4100-headers.bin").as_slice();
        let mut scratch = Vec::new();
        let mut legacy = File::create(source.path().join(LOG)).checked()?;
        let mut rows = Vec::new();
        while let Some((mut header, bytes)) = read_frame_reusing(&mut input, &mut scratch).checked()? {
            if header.height == 600 {
                // Valid encoding, wrong proof. This is inside the second batch.
                header.pow.nonce ^= 1;
            }
            write_frame(&mut legacy, &header).checked()?;
            match header.height {
                0 => replay.end = bytes,
                1..600 => {
                    replay.push(&header, super::super::now(), bytes).checked()?;
                    rows.push(snapshot::entry(&header));
                }
                601..=620 => {}
                600 => assert!(replay.push(&header, super::super::now(), bytes).is_err()),
                _ => break,
            }
        }
        drop(legacy);
        flush(&mut serial, &replay, &mut rows).checked()?;
        let view = Arc::default();
        let stop = AtomicBool::new(false);
        migrate_legacy(source.path(), net, &view, &stop, None).checked()?;
        let migrated = prefix::prefix_dir(source.path()).checked()?;
        for file in [index::INDEX, index::SNAPSHOT] {
            assert_eq!(fs::read(migrated.join(file)).checked()?, fs::read(stage.path().join(file)).checked()?);
        }
        Ok(())
    }
}
