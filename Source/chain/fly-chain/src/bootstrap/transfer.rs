//! Optional export of an independently verified genesis history. The generation
//! and compact tail are already committed when this worker starts.
mod runs;
use super::prefix::prefix_dir;
use super::{atomic, compact, export, generation, invalid, open_prefix, prefix, retire_prefix, small, LOG, SharedView};
use crate::adapter::Event;
use crate::node::View;
use fly_chain_headers::{chain::sync_directory, checkpoint, proof, Net};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
    sync::{mpsc::SyncSender, Arc, atomic::{AtomicBool, Ordering}},
    thread,
};

const STATUS: &str = "genesis-transfer-status-v1";
const DECLINE: &str = "genesis-transfer-declined-v1";
const MUTEX: &str = "genesis-transfer.lock";
const ORIGIN: &str = "genesis-transfer-origin-v1.json";
const PREVIOUS: &str = "previous-genesis-transfer-";

fn status(state: &str, point: Option<&checkpoint::Start>, reason: Option<&str>) -> Value {
    json!({"state":state, "height":point.map(checkpoint::Start::height),
           "created_at":point.map(|point| point.release_time), "reason":reason})
}

fn read_status(dir: &Path) -> io::Result<Option<Value>> {
    match export::read_limited(&dir.join(STATUS), 512) {
        Ok(raw) => serde_json::from_slice(&raw).map(Some).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_status(dir: &Path, value: &Value) -> io::Result<()> {
    atomic(dir, STATUS, value.to_string().as_bytes())
}

fn measured(mut value: Value, bytes: u64, rows: u64) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.insert("sample_bytes".into(), json!(bytes));
        fields.insert("sample_rows".into(), json!(rows));
    }
    value
}

fn named_lock(dir: &Path, name: &str) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(name))?;
    file.lock()?;
    Ok(file)
}

fn lock(dir: &Path) -> io::Result<File> { named_lock(dir, MUTEX) }

pub(super) fn routing_guard(root: &Path) -> io::Result<File> {
    named_lock(root, "genesis-transfer-route.lock")
}

fn declined(dir: &Path, net: Net) -> io::Result<bool> {
    match small(&dir.join(DECLINE))? {
        None => Ok(false),
        Some(bytes) if bytes == [net.tag()] => Ok(true),
        _ => Err(invalid("invalid genesis export decision")),
    }
}

fn retained(dir: &Path) -> io::Result<bool> {
    Ok(compact::exists(&prefix_dir(dir)?.join(super::index::INDEX))? ||
        compact::exists(&dir.join(LOG))?)
}

/// Persist the original handoff before a compact rotation can move its anchor.
pub(super) fn save_origin(dir: &Path, record: &[u8]) -> io::Result<()> {
    match export::read_limited(&dir.join(ORIGIN), checkpoint::MAX_RECORD_LEN) {
        Ok(saved) if saved == record => Ok(()),
        Ok(_) => Err(invalid("genesis transfer origin already names another point")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => atomic(dir, ORIGIN, record),
        Err(e) => Err(e),
    }
}

/// A staged handoff can be rebuilt at a later height after an interruption.
/// The prior staging record is disposable while there is no compact seal.
pub(super) fn stage_origin(dir: &Path, record: &[u8]) -> io::Result<()> {
    if compact::exists(&dir.join(compact::NAME))? || compact::exists(&dir.join(compact::SEAL))? {
        return save_origin(dir, record);
    }
    atomic(dir, ORIGIN, record)
}

/// Lightweight display receipt for the selected genesis generation. Neither
/// chain selection nor export uses this receipt as evidence of a valid pair.
pub fn genesis_transfer_status(net: Net, root: &Path) -> io::Result<Value> {
    let slot = super::active_slot(root, false)?;
    if super::pending_slot(root, slot, false)?.is_some() {
        return Ok(status("preparing", None, None));
    }
    let dir = generation(root, slot);
    let mut receipt = if declined(&dir, net)? {
        status("declined", None, None)
    } else if let Some(saved) = read_status(&dir)? {
        saved
    } else {
        status(if retained(&dir)? { "preparing" } else { "absent" }, None, None)
    };
    if let Some(fields) = receipt.as_object_mut() {
        fields.insert("restarted".into(), json!(prefix::was_restarted(&dir)?));
    }
    Ok(receipt)
}

// Keep the replay until the checked pair (or explicit decision) survives a
// restart. Even an already-renamed directory must pass the durability barrier.
fn retire_after(dir: &Path, durable: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    durable()?;
    compact::unlink_file(&dir.join(LOG))?;
    retire_prefix(dir)
}

/// Discard only the replay of a committed local point, after durably recording
/// the owner's decision. The transfer worker checks this decision before rename.
pub fn decline_genesis_transfer(net: Net, root: &Path) -> io::Result<Value> {
    let _routing = routing_guard(root)?;
    let slot = super::active_slot(root, false)?;
    let dir = generation(root, slot);
    let _guard = lock(&dir)?;
    if super::pending_slot(root, slot, false)?.is_some() || super::active_slot(root, false)? != slot
        || compact::State::read(&dir, net)?.is_none() {
        return Err(invalid("no committed genesis transfer in this generation"));
    }
    if !declined(&dir, net)? {
        if !retained(&dir)? { return Err(invalid("no retained genesis index")); }
        // If the worker already published the pair keep it and its ready receipt.
        if read_status(&dir)?.is_some_and(|value| value.get("state").and_then(Value::as_str) == Some("ready")) {
            return Err(invalid("genesis transfer is already ready"));
        }
        atomic(&dir, DECLINE, &[net.tag()])?;
    }
    match retire_after(&dir, || sync_directory(&dir)) {
        Ok(()) => compact::unlink_file(&dir.join(ORIGIN))?,
        // Windows may keep the index open until the worker observes the
        // durable decision. It retries retirement on that same exit path.
        Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock) => {}
        Err(e) => return Err(e),
    }
    Ok(status("declined", None, None))
}

/// Before reusing a previous generation, preserve any unpublished replay.
/// This may be a lost race with a previous process stopping during export.
pub(super) fn prepare_reuse(net: Net, dir: &Path) -> io::Result<()> {
    let _guard = lock(dir)?;
    if retained(dir)? && !declined(dir, net)? {
        if let Some(state) = compact::State::read(dir, net)? {
            let old = tempfile::Builder::new().prefix(PREVIOUS).tempdir_in(dir)?.keep();
            // Retain the old generation's evidence; it cannot serve as the new branch.
            atomic(&old, "checkpoint.json", &state.anchor.bytes)?;
            if let Ok(origin) = export::read_limited(&dir.join(ORIGIN), checkpoint::MAX_RECORD_LEN) {
                atomic(&old, ORIGIN, &origin)?;
            }
            let selected = prefix::prefix_dir(dir)?;
            if compact::exists(&selected.join(super::index::INDEX))? {
                fs::rename(selected, old.join(prefix::PREFIX))?;
            }
            if compact::exists(&dir.join(LOG))? {
                fs::rename(dir.join(LOG), old.join(LOG))?;
            }
            sync_directory(&old)?;
            sync_directory(dir)?;
        }
    }
    for name in [DECLINE, STATUS, ORIGIN] { compact::unlink_file(&dir.join(name))?; }
    sync_directory(dir)
}

fn original_point(net: Net, dir: &Path, current: &checkpoint::Start) -> io::Result<(Vec<u8>, checkpoint::Start)> {
    let saved = export::read_limited(&dir.join(ORIGIN), checkpoint::MAX_RECORD_LEN)?;
    let point = checkpoint::check(&saved, net).map_err(|_| invalid("invalid original genesis point"))?;
    if point.anchor == current.anchor || proof::includes_tracked(current, &point.anchor) {
        Ok((saved, point))
    } else {
        Err(invalid("retained genesis point does not belong to the verified history"))
    }
}

struct TransferState<'a> {
    view: &'a SharedView,
    stop: &'a AtomicBool,
}

// A competing chain can reuse either compact slot. If an earlier export was
// interrupted, finish its retained journal in the background on a later start.
// A resulting pair is subject to ordinary branch membership checks on export.
fn publish_retained(
    net: Net,
    root: &Path,
    dir: &Path,
    start: &checkpoint::Start,
    events: &SyncSender<Event>,
    traffic: &runs::Traffic,
    state: &TransferState<'_>,
) -> io::Result<(checkpoint::Start, File)> {
    let reading = lock(dir)?;
    if declined(dir, net)? {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if compact::exists(&dir.join(LOG))? {
        write_status(dir, &status("migrating", None, None))?;
        let result = super::migrate_legacy(dir, net, state.view, state.stop, Some(start));
        let mut view = state.view.lock().unwrap_or_else(|p| p.into_inner());
        if !result.as_ref().is_err_and(|err| err.kind() == io::ErrorKind::WouldBlock && view.bootstrap_space.is_some()) {
            *view = View::default();
        }
        drop(view);
        result?;
        write_status(dir, &status("preparing", None, None))?;
    }
    let Some((index, _)) = open_prefix(dir, net)? else {
        return Err(invalid("no_matching_pair"));
    };
    let (initial, point) = original_point(net, dir, start)?;
    drop(reading);
    let cancelled = || state.stop.load(Ordering::Relaxed) || declined(dir, net).unwrap_or(true);
    let mut history = runs::Runs::new(&index, net, events, traffic);
    let permit = || {
        let guard = lock(dir)?;
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(guard)
    };
    let guard = export::publish_indexed(net, &index, &initial, root,
        |first, last| history.read(first, last, &cancelled), cancelled, permit)?;
    Ok((point, guard))
}

fn retry_previous(net: Net, root: &Path, dir: &Path, events: &SyncSender<Event>, state: &TransferState<'_>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    for item in entries {
        if state.stop.load(Ordering::Relaxed) { break; }
        let entry = item?;
        if !entry.file_type()?.is_dir() || !entry.file_name().to_string_lossy().starts_with(PREVIOUS) { continue; }
        let old = entry.path();
        if !retained(&old)? { continue; }
        let record = export::read_limited(&old.join("checkpoint.json"), checkpoint::MAX_RECORD_LEN)?;
        let start = checkpoint::check(&record, net).map_err(|_| invalid("invalid previous genesis point"))?;
        let (_point, _guard) = publish_retained(net, root, &old, &start, events, &runs::Traffic::default(), state)?;
        retire_after(&old, || { sync_directory(root)?; sync_directory(&old) })?;
        compact::unlink_file(&old.join(ORIGIN))?;
    }
    Ok(())
}

fn perform(net: Net, root: &Path, dir: &Path, record: &[u8], events: &SyncSender<Event>, traffic: &runs::Traffic, state: &TransferState<'_>) -> io::Result<()> {
    let start = checkpoint::check(record, net).map_err(|_| invalid("invalid committed genesis point"))?;
    let previous = {
        let _guard = lock(dir)?;
        if declined(dir, net)? { return retire_after(dir, || sync_directory(dir)); }
        read_status(dir)?
    };
    // Includes installations with a published pair and no receipt, and a
    // process killed immediately after publication, before retiring the index.
    let (point, pair_dir, _guard) = if let Some(pair) = export::recorded_genesis_pair(net, root)? {
        let point = checkpoint::check(&pair.point, net).map_err(|_| invalid("invalid published genesis point"))?;
        let pair_dir = root.join("history-exports").join(export::export_name(net, point.height(), point.hash()));
        (point, pair_dir, lock(dir)?)
    } else {
        write_status(dir, &status("preparing", None, None))?;
        let (point, guard) = publish_retained(net, root, dir, &start, events, traffic, state)?;
        let pair_dir = root.join("history-exports").join(export::export_name(net, point.height(), point.hash()));
        (point, pair_dir, guard)
    };
    if declined(dir, net)? { return Ok(()); }
    let retained = |key| previous.as_ref().filter(|value| value.get("state").and_then(Value::as_str) == Some("ready"))
        .and_then(|value| value.get(key).and_then(Value::as_u64)).unwrap_or_default();
    let bytes = traffic.bytes.load(Ordering::Relaxed);
    let rows = traffic.rows.load(Ordering::Relaxed);
    let (bytes, rows) = if rows > 0 { (bytes, rows) } else { (retained("sample_bytes"), retained("sample_rows")) };
    retire_after(dir, || {
        sync_directory(&pair_dir)?;
        sync_directory(&root.join("history-exports"))?;
        sync_directory(root)?;
        sync_directory(dir)?;
        write_status(dir, &measured(status("ready", Some(&point), None), bytes, rows))
    })?;
    compact::unlink_file(&dir.join(ORIGIN))
}

#[derive(Default)]
pub(super) struct Worker {
    handle: Option<thread::JoinHandle<()>>,
    stop: Option<Arc<AtomicBool>>,
}

impl Worker {
    pub(super) fn running(&self) -> bool {
        self.handle.as_ref().is_some_and(|thread| !thread.is_finished())
    }

    pub(super) fn start(net: Net, root: &Path, dir: &Path, record: Vec<u8>, events: SyncSender<Event>, view: &SharedView) -> Self {
        let root = root.to_owned();
        let dir_path = dir.to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let view = Arc::clone(view);
        *view.lock().unwrap_or_else(|p| p.into_inner()) = View::default();
        let join = thread::Builder::new().name("genesis-transfer".into()).spawn(move || {
            net.enter();
            let traffic = runs::Traffic::default();
            let state = TransferState { view: &view, stop: &cancel };
            if let Err(e) = perform(net, &root, &dir_path, &record, &events, &traffic, &state) {
                let reason = match (e.kind(), e.to_string().as_str()) {
                    (_, runs::NO_PROVIDERS) => runs::NO_PROVIDERS,
                    (_, "no_matching_pair") => "no_matching_pair",
                    (io::ErrorKind::InvalidData, _) => "proof",
                    _ => "storage",
                };
                if let Ok(_guard) = lock(&dir_path) {
                    match declined(&dir_path, net) {
                        Ok(true) => {
                            let _retired = retire_after(&dir_path, || sync_directory(&dir_path))
                                .and_then(|()| compact::unlink_file(&dir_path.join(ORIGIN)));
                        }
                        Ok(false) => {
                            let receipt = measured(status("retry", None, Some(reason)),
                                traffic.bytes.load(Ordering::Relaxed), traffic.rows.load(Ordering::Relaxed));
                            let _reported = write_status(&dir_path, &receipt);
                        }
                        Err(_) => {}
                    }
                }
                return;
            }
            for slot in [false, true] {
                let _retained_for_retry = retry_previous(net, &root, &generation(&root, slot), &events, &state);
            }
        });
        match join {
            Ok(handle) => Self { handle: Some(handle), stop: Some(stop) },
            Err(_) => {
                let _reported = write_status(dir, &status("retry", None, Some("storage")));
                Self::default()
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // A graceful stop must release the generation lock after its producer.
        // A hard process stop leaves the index for the next startup.
        if let Some(stop) = &self.stop { stop.store(true, Ordering::Relaxed); }
        if let Some(handle) = self.handle.take() { let _joined = handle.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::checked::{Checked, TestResult};
    use fly_chain_headers::genesis::GenesisVerifier;
    use grin_core::core::{hash::Hashed, BlockHeader};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::sync_channel;

    fn source(
        headers: Vec<BlockHeader>,
        poison_first: bool,
    ) -> (SyncSender<Event>, thread::JoinHandle<()>, Arc<AtomicUsize>) {
        let (events, requests) = sync_channel(1);
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let worker = thread::spawn(move || {
            Net::Automated.enter();
            while let Ok(evt) = requests.recv() {
                let Event::HistoricalRun { locator, avoid, reply, .. } = evt else { continue };
                let attempt = seen.fetch_add(1, Ordering::Relaxed);
                let from = std::net::SocketAddr::from(([127, 0, 0, 1], if attempt == 0 { 1 } else { 2 }));
                let answer = headers.iter().position(|h| h.hash() == locator)
                    .map(|at| headers.iter().skip(at.saturating_add(1)).cloned().collect::<Vec<_>>());
                let mut answer = answer.unwrap_or_default();
                if poison_first && attempt == 0 {
                    if let Some(first) = answer.first_mut() {
                        first.pow.proof.nonces.reverse();
                        let changed_hash = first.hash();
                        if let Some(second) = answer.get_mut(1) {
                            second.prev_hash = changed_hash;
                        }
                    }
                }
                if poison_first && attempt == 1 && avoid.is_empty() {
                    let _ = reply.try_send(None);
                    continue;
                }
                let _ = reply.try_send(Some((from, answer)));
            }
        });
        (events, worker, count)
    }

    #[test]
    fn directory_barrier_precedes_retirement_even_when_it_fails() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let folder = prefix_dir(dir.path()).checked()?;
        fs::create_dir_all(&folder).checked()?;
        let index = folder.join(super::super::index::INDEX);
        let snapshot = folder.join(super::super::index::SNAPSHOT);
        fs::write(&index, b"retained test entries").checked()?;
        fs::write(&snapshot, b"retained test snapshot").checked()?;
        let fail = retire_after(dir.path(), || {
            assert!(index.is_file(), "index was retired before the directory barrier");
            assert!(snapshot.is_file());
            Err(io::Error::other("injected directory sync error"))
        });
        assert!(fail.is_err());
        assert!(index.is_file());
        assert!(snapshot.is_file());
        retire_after(dir.path(), || {
            assert!(index.is_file());
            assert!(snapshot.is_file());
            sync_directory(dir.path())
        }).checked()?;
        assert!(!index.exists());
        assert!(!snapshot.exists());
        Ok(())
    }

    fn committed(dir: &Path) -> TestResult<Vec<u8>> {
        committed_from(dir, &fly_chain_state::testkit::Source::thin(40).headers())
    }

    /// The same, from headers the test keeps: the test kit makes another
    /// chain at every call, and a source that is to serve this history has
    /// to be given these headers and no others.
    fn committed_from(dir: &Path, h: &[BlockHeader]) -> TestResult<Vec<u8>> {
        let net = Net::Automated;
        let mut log = File::create(dir.join(LOG)).checked()?;
        let mut verifier = GenesisVerifier::new(net).checked()?;
        for header in h.get(..=20).checked()? {
            super::super::write_frame(&mut log, header).checked()?;
            if header.height > 0 { verifier.push(header, super::super::now()).checked()?; }
        }
        drop(log);
        let record = verifier.record(1).checked()?;
        let tip = verifier.tip();
        compact::State { slot: false, anchor: super::super::Anchor {height:tip.height,bytes:record.clone()},
            work:tip.total_difficulty().to_num(), hash:fly_chain_headers::hash_bytes(tip) }.publish(dir, net).checked()?;
        Ok(record)
    }

    #[test]
    fn preparing_export_and_owner_decline_publish_one_decision() -> TestResult {
        let root = tempfile::tempdir().checked()?;
        let dir = root.path();
        let net = Net::Automated;
        // one history for the journal and for the source: with two the worker
        // could never publish and only the decline was ever seen
        let history = fly_chain_state::testkit::Source::thin(40).headers();
        let record = committed_from(dir, &history)?;
        let (events, peer, _) = source(history, false);
        let view = Arc::default();
        let worker = Worker::start(net, dir, dir, record.clone(), events, &view);
        let decision = decline_genesis_transfer(net, dir);
        drop(worker);
        peer.join().checked()?;
        let expected = checkpoint::check(&record, net).checked()?;
        let target = dir.join("history-exports").join(export::export_name(net, expected.height(), expected.hash()));
        let receipt = genesis_transfer_status(net, dir).checked()?;
        if decision.is_ok() {
            assert_eq!(receipt.get("state").and_then(Value::as_str), Some("declined"));
            assert!(!target.exists());
        } else {
            assert_eq!(receipt.get("state").and_then(Value::as_str), Some("ready"));
            assert_eq!(export::check(net, &target).checked()?.hash, expected.hash());
        }
        assert!(!dir.join(LOG).exists());
        Ok(())
    }

    #[test]
    fn reusing_a_generation_keeps_its_failed_replay_until_background_retry() -> TestResult {
        let net = Net::Automated;
        let root = tempfile::tempdir().checked()?;
        let dir = generation(root.path(), true);
        fs::create_dir(&dir).checked()?;
        let history = fly_chain_state::testkit::Source::thin(40).headers();
        let record = committed_from(&dir, &history)?;
        let tip = checkpoint::check(&record, net).checked()?;
        prepare_reuse(net, &dir).checked()?;
        let old = fs::read_dir(&dir).checked()?.filter_map(Result::ok)
            .find(|e| e.file_name().to_string_lossy().starts_with(PREVIOUS)).checked()?.path();
        assert!(old.join(LOG).is_file());
        assert!(!dir.join(LOG).exists());
        let (events, peer, _) = source(history, false);
        let state = TransferState { view: &Arc::default(), stop: &AtomicBool::new(false) };
        retry_previous(net, root.path(), &dir, &events, &state).checked()?;
        drop(events);
        peer.join().checked()?;
        let pair = root.path().join("history-exports").join(export::export_name(net, tip.height(), tip.hash()));
        assert_eq!(export::check(net, &pair).checked()?.height, tip.height());
        assert!(!old.join(LOG).exists());
        Ok(())
    }

    #[test]
    fn transfer_without_a_source_keeps_the_index_and_retries_another_after_a_bad_header() -> TestResult {
        let net = Net::Automated;
        let root = tempfile::tempdir().checked()?;
        let dir = root.path();
        let history = fly_chain_state::testkit::Source::thin(40).headers();
        let record = committed_from(dir, &history)?;
        let starting = checkpoint::check(&record, net).checked()?;
        let published = dir.join("history-exports").join(export::export_name(net, starting.height(), starting.hash()));
        let (offline, unavailable) = sync_channel(1);
        drop(unavailable);
        let view = Arc::default();
        let worker = Worker::start(net, dir, dir, record.clone(), offline, &view);
        let started = std::time::Instant::now();
        while worker.running() && started.elapsed() < std::time::Duration::from_secs(5) {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!worker.running());
        drop(worker);
        let notice = genesis_transfer_status(net, dir).checked()?;
        assert_eq!(notice.get("state").and_then(Value::as_str), Some("retry"));
        assert_eq!(notice.get("reason").and_then(Value::as_str), Some(runs::NO_PROVIDERS));
        assert_eq!(checkpoint::check(&compact::State::read(dir, net).checked()?.checked()?.anchor.bytes, net).checked()?.hash(), starting.hash());
        assert!(prefix_dir(dir).checked()?.join(super::super::index::INDEX).exists());
        assert!(!published.exists());
        let (events, peer, count) = source(history, true);
        let state = TransferState { view: &view, stop: &AtomicBool::new(false) };
        perform(net, dir, dir, &record, &events, &runs::Traffic::default(), &state).checked()?;
        drop(events);
        peer.join().checked()?;
        assert!(count.load(Ordering::Relaxed) >= 2);
        assert_eq!(export::check(net, &published).checked()?.hash, starting.hash());
        assert!(!prefix_dir(dir).checked()?.join(super::super::index::INDEX).exists());
        Ok(())
    }
}
