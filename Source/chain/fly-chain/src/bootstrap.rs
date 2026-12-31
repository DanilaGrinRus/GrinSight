//! Initial replay starts at the exact network genesis. Once the local anchor and
//! its verified tail have been durably installed, this device can resume there.
mod compact;
mod export;
mod index;
mod migration;
pub(crate) mod overlap;
pub(crate) mod metrics;
pub(crate) mod owned;
mod package;
mod pass;
pub(crate) mod peers;
mod prefetch;
mod power;
mod progress;
mod space;
mod prefix;
mod snapshot;
mod transfer;
mod waypoint;

use migration::{migrate_legacy, BATCH};
use pass::Pass;
#[cfg(test)]
use migration::flush;
pub(crate) use progress::{Progress, Rate};
use prefix::{open_prefix, retire_prefix};
#[cfg(test)]
use prefix::PREFIX;
pub use transfer::{decline_genesis_transfer, genesis_transfer_status};
pub use export::check as check_exported_pair;
pub use export::{CheckpointInfo, CheckpointKind};
pub(crate) use package::pack_genesis_on;
pub(crate) use waypoint::{archive_waypoint, mark_waypoint_matched, startup_waypoint};
pub use package::{pack_checkpoint, pack_profile_checkpoint};
use crate::node::network_unix as now;
use crate::node::{archive_height, SharedView, View};
use crate::probe::Session;
use fly_chain_headers::chain::{HeaderChain, Outcome, MAX_BATCH};
use fly_chain_headers::genesis::GenesisVerifier;
use fly_chain_headers::peaks::Peaks;
use fly_chain_headers::{hash_bytes, read_header, write_header, Net};
use grin_core::core::{hash::Hashed, BlockHeader};
use grin_core::global;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(test)]
use std::io::{BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use std::time::Duration;

const LOG: &str = "autonomous-headers-v1.bin";
const LOCK: &str = "autonomous-headers.lock";
const RESTARTED: &str = "saved genesis state was damaged; starting again from genesis";

use crate::invalid_because as invalid;

fn exact_record(raw: &[u8], header: &BlockHeader) -> bool {
    struct Expected<'a>(&'a [u8]);
    impl Write for Expected<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self.0.strip_prefix(bytes).ok_or_else(|| invalid("noncanonical header frame"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut expected = Expected(raw);
    grin_core::ser::serialize(&mut expected, grin_core::ser::ProtocolVersion::local_db(), header)
        .is_ok()
        && expected.0.is_empty()
}

fn write_frame(writer: &mut impl Write, header: &BlockHeader) -> io::Result<()> {
    let bytes = write_header(header).ok_or_else(|| invalid("header serialization failed"))?;
    let size = u16::try_from(bytes.len()).map_err(|_| invalid("oversized header"))?;
    writer.write_all(&size.to_be_bytes())?;
    writer.write_all(&bytes)
}

fn read_frame(reader: &mut impl Read) -> io::Result<Option<(BlockHeader, u64)>> {
    read_frame_reusing(reader, &mut Vec::new())
}

fn read_frame_reusing(
    reader: &mut impl Read,
    raw: &mut Vec<u8>,
) -> io::Result<Option<(BlockHeader, u64)>> {
    let mut size = [0u8; 2];
    if reader.read(size.get_mut(..1).ok_or_else(|| invalid("length"))?)? == 0 {
        return Ok(None);
    }
    reader.read_exact(size.get_mut(1..).ok_or_else(|| invalid("length"))?)?;
    let size = u16::from_be_bytes(size);
    let length = usize::from(size);
    if length == 0 || length > fly_chain_headers::MAX_HEADER_LEN {
        return Err(invalid("invalid header frame"));
    }
    raw.resize(length, 0);
    reader.read_exact(raw)?;
    let header = read_header(raw)
        .filter(|h| exact_record(raw, h))
        .ok_or_else(|| invalid("invalid header frame"))?;
    Ok(Some((header, u64::from(size).saturating_add(2))))
}

#[derive(Clone)]
struct Anchor {
    height: u64,
    bytes: Vec<u8>,
}

struct Replay {
    verifier: GenesisVerifier,
    net: Net,
    anchors: VecDeque<Anchor>,
    tail: VecDeque<BlockHeader>,
    before_tail: Peaks,
    end: u64,
}

/// A height from which the next archive's coinbase maturity can be checked.
fn maturity_anchor_height(height: u64, interval: u64) -> bool {
    height.saturating_add(global::coinbase_maturity()).is_multiple_of(interval)
}

impl Replay {
    fn new(net: Net) -> io::Result<Self> {
        let verifier = GenesisVerifier::new(net).map_err(|e| invalid(&format!("genesis: {e:?}")))?;
        let tail = VecDeque::from([verifier.tip().clone()]);
        Ok(Self {
            verifier,
            net,
            anchors: VecDeque::new(),
            tail,
            before_tail: Peaks::empty(),
            end: 0,
        })
    }

    // Only mutate the replay after verification. On a peer's invalid suffix the
    // journal is kept at the end of the last fully accepted batch.
    #[cfg(test)]
    fn push(&mut self, h: &BlockHeader, now: u64, frame_size: u64) -> io::Result<()> {
        self.verifier.push(h, now).map_err(|err| history_error(h, err))?;
        self.advance(h, frame_size)
    }

    fn push_checked(
        &mut self,
        checked: &fly_chain_headers::genesis::PrecheckedHeader<'_>,
        now: u64,
        frame_size: u64,
    ) -> io::Result<()> {
        let header = checked.header();
        self.verifier.push_checked(checked, now).map_err(|err| history_error(header, err))?;
        self.advance(header, frame_size)
    }

    fn advance(&mut self, h: &BlockHeader, frame_size: u64) -> io::Result<()> {
        self.end = self
            .end
            .checked_add(frame_size)
            .ok_or_else(|| invalid("file size overflow"))?;
        self.tail.push_back(h.clone());
        let interval = global::txhashset_archive_interval().max(1);
        let horizon = snapshot::horizon();
        while self
            .tail
            .front()
            .is_some_and(|old| h.height.saturating_sub(old.height) > horizon)
        {
            let old = self.tail.pop_front().ok_or_else(|| invalid("missing oldest header"))?;
            self.before_tail.append(&old).map_err(|_| invalid("could not advance the tail frontier"))?;
        }
        // Keep points at the exact start of the maturity context needed
        // by each archive, even when the network's maturity is not a
        // multiple of the archive interval.
        if maturity_anchor_height(h.height, interval) {
            // A stable timestamp makes a reconstructed record byte-identical.
            let stamp = u64::try_from(h.timestamp.timestamp()).unwrap_or(0);
            if let Some(bytes) = self
                .verifier
                .record(stamp)
                .filter(|b| fly_chain_headers::checkpoint::check(b, self.net).is_ok())
            {
                self.anchors.push_back(Anchor {
                    height: h.height,
                    bytes,
                });
            }
        }
        while self
            .anchors
            .front()
            .is_some_and(|old| h.height.saturating_sub(old.height) > horizon)
        {
            self.anchors.pop_front();
        }
        Ok(())
    }

    fn anchor(&self) -> Option<&Anchor> {
        let height = crate::node::checkpoint_height(self.verifier.tip().height);
        self.anchors.iter().rev().find(|a| a.height <= height)
    }
}

fn history_error(header: &BlockHeader, error: fly_chain_headers::genesis::GenesisError) -> io::Error {
    match error {
        fly_chain_headers::genesis::GenesisError::Future => io::Error::new(
            io::ErrorKind::WouldBlock,
            "a verified journal header is ahead of this clock; retaining the journal",
        ),
        _ => invalid(&format!("invalid history at {}: {error:?}", header.height)),
    }
}

fn status(view: &SharedView, replay: &Replay, note: &str) {
    let tip = replay.verifier.tip();
    let mut current = view.lock().unwrap_or_else(|p| p.into_inner());
    let restarted = current.problem.as_ref().is_some_and(|p| p.starts_with(RESTARTED));
    let problem = if restarted && note != RESTARTED {
        format!("{RESTARTED}; {note}")
    } else {
        note.to_string()
    };
    *current = View {
        height: tip.height,
        hash: hash_bytes(tip),
        work: tip.total_difficulty().to_num(),
        point: crate::PointKind::Genesis,
        problem: Some(problem),
        bootstrap_progress: current.bootstrap_progress,
        bootstrap_space: current.bootstrap_space,
        bootstrap_power_active: current.bootstrap_power_active,
        genesis_metrics: current.genesis_metrics.clone(),
        ..View::default()
    };
}

#[cfg(test)]
fn replay(file: &mut File, net: Net, view: &SharedView, stop: &AtomicBool) -> io::Result<Replay> {
    replay_at(file, net, view, stop, now())
}

#[cfg(test)]
fn replay_at(file: &mut File, net: Net, view: &SharedView, stop: &AtomicBool, clock: u64) -> io::Result<Replay> {
    let mut data = Replay::new(net)?;
    let mut reader = BufReader::with_capacity(1 << 20, &mut *file);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let read = read_frame(&mut reader).and_then(|frame| match frame {
            Some((ref header, size)) if data.end == 0 => {
                data.verifier.check_genesis(header).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "wrong network genesis in the header journal; original retained",
                    )
                })?;
                data.end = size;
                Ok(true)
            }
            Some((ref header, size)) => data.push(header, clock, size).map(|_| true),
            None => Ok(false),
        });
        match read {
            Ok(true) => {
                if data.verifier.tip().height % 512 == 0 {
                    status(view, &data, "rechecking the saved header history");
                }
            }
            Ok(false) => break,
            Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData) => break,
            Err(e) => return Err(e),
        }
    }
    drop(reader);
    if file.metadata()?.len() != data.end {
        file.set_len(data.end)?;
        file.sync_data()?;
    }
    file.seek(SeekFrom::End(0))?;
    if data.end == 0 {
        write_frame(file, data.verifier.tip())?;
        file.sync_data()?;
        data.end = file.stream_position()?;
    }
    Ok(data)
}

// The active pointer is only local routing metadata. Each chosen generation
// is independently re-verified; the pointer cannot invent chainwork.
const ACTIVE: &str = "autonomous-active-v1";
const PENDING: &str = "autonomous-recheck-v1";

fn small(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match File::open(path) {
        Ok(f) => {
            let mut b = Vec::new();
            f.take(129).read_to_end(&mut b)?;
            if b.len() > 128 {
                return Err(invalid("bootstrap metadata oversized"));
            }
            Ok(Some(b))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn replace_file(root: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    let next = root.join(format!("{name}.next"));
    let mut f = File::create(&next)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    #[cfg(test)]
    index::pause_snapshot_test(root, name, "before_snapshot_rename")?;
    fs::rename(next, root.join(name))
}

fn confirm_replace(root: &Path, _name: &str) -> io::Result<()> {
    #[cfg(test)]
    index::pause_snapshot_test(root, _name, "after_snapshot_rename")?;
    fly_chain_headers::chain::sync_directory(root)
}

fn atomic(root: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    replace_file(root, name, data)?;
    confirm_replace(root, name)
}

// Both copies are atomically replaced only after the underlying generation
// is usable. During a crash the primary is authoritative; an unreadable or
// absent primary can be reconstructed from the secondary. Ambiguous damage
// to both copies never picks a generation based on a remote assertion.
fn routing<T: Copy>(root: &Path, name: &str, repair: bool, parse: impl Fn(&[u8]) -> io::Result<T>) -> io::Result<Option<T>> {
    let primary = small(&root.join(name)).and_then(|v| v.map(|b| parse(&b)).transpose());
    if let Ok(Some(v)) = primary {
        return Ok(Some(v));
    }
    let mirror = format!("{name}.copy");
    match small(&root.join(mirror))?
        .map(|raw| parse(&raw).map(|value| (value, raw)))
        .transpose()?
    {
        Some((value, raw)) => {
            if repair { atomic(root, name, &raw)?; }
            Ok(Some(value))
        }
        None => primary,
    }
}
fn write_routing(root: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    atomic(root, &format!("{name}.copy"), data)?;
    atomic(root, name, data)
}
fn active(root: &Path) -> io::Result<bool> {
    active_slot(root, true)
}
fn active_slot(root: &Path, repair: bool) -> io::Result<bool> {
    let selected = routing(root, ACTIVE, repair, |b| match b {
        b"0" => Ok(false),
        b"1" => Ok(true),
        _ => Err(invalid("invalid bootstrap generation")),
    })?;
    if selected.is_none()
        && compact::exists(&generation(root, true).join(compact::NAME))?
        && pending_slot(root, false, repair)?.is_none()
    {
        return Err(invalid("active generation is missing for the published alternative"));
    }
    Ok(selected.unwrap_or(false))
}
fn generation(root: &Path, second: bool) -> PathBuf {
    if second {
        root.join("autonomous-alternative")
    } else {
        root.to_path_buf()
    }
}

fn pending(root: &Path, active: bool) -> io::Result<Option<u64>> {
    pending_slot(root, active, true)
}
fn pending_slot(root: &Path, active: bool, repair: bool) -> io::Result<Option<u64>> {
    let recorded = routing(root, PENDING, repair, |raw| {
        let data = std::str::from_utf8(raw).map_err(|_| invalid("invalid recheck record"))?;
        let (slot, floor) = data.split_once(' ').ok_or_else(|| invalid("invalid recheck record"))?;
        let source = match slot {
            "0" => false,
            "1" => true,
            _ => return Err(invalid("invalid recheck generation")),
        };
        let floor = floor
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("invalid recheck work"))?;
        Ok((source, floor))
    })?;
    // If a crash followed the active pointer write, activation is complete.
    Ok(recorded.filter(|(source, _)| *source == active).map(|(_, work)| work))
}

pub(crate) fn has_autonomous_state(root: &Path) -> io::Result<bool> {
    for name in [
        LOCK,
        ACTIVE,
        PENDING,
        "autonomous-active-v1.copy",
        "autonomous-recheck-v1.copy",
    ] {
        if compact::exists(&root.join(name))? {
            return Ok(true);
        }
    }
    for second in [false, true] {
        let dir = generation(root, second);
        if prefix::present(&dir)? {
            return Ok(true);
        }
        for name in [LOG, compact::NAME, compact::SEAL] {
            if compact::exists(&dir.join(name))? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) struct History {
    transfer: transfer::Worker,
    _lock: File,
    dir: PathBuf,
    root: PathBuf,
    second: bool,
    slot: bool,
    committed_hash: [u8; 32],
    committed: u64,
    net: Net,
    rotation_cleanup: Option<compact::State>,
}

pub(crate) struct Handoff {
    pub(crate) record: Vec<u8>,
    history: History,
    saved: Option<compact::State>,
    tail: VecDeque<BlockHeader>,
    candidate_floor: Option<u64>,
}

fn open_error(e: fly_chain_headers::chain::OpenError) -> io::Error {
    use fly_chain_headers::chain::OpenError;
    let kind = match e {
        OpenError::Io(kind) => kind,
        OpenError::Busy => io::ErrorKind::WouldBlock,
        OpenError::Start(_) | OpenError::OtherStart => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, format!("open verified local tail: {e:?}"))
}

fn offer_tail(chain: &mut HeaderChain, batch: &[BlockHeader]) -> io::Result<()> {
    // Verified before: this device's clock has no say in them any more.
    let result = chain.offer(batch, u64::MAX)?;
    if result.bad.is_some()
        || result.held
        || !matches!(result.outcome, Outcome::Nothing | Outcome::Extended { .. })
        || batch
            .last()
            .is_some_and(|h| chain.hash_at(h.height) != Some(hash_bytes(h)))
    {
        return Err(invalid("verified history and local tail differ"));
    }
    Ok(())
}

impl Handoff {
    pub(crate) fn reopened_compact(&self) -> bool {
        self.saved.is_some()
    }

    pub(crate) fn open_chain(
        &self,
        net: Net,
    ) -> Result<(HeaderChain, fly_chain_headers::chain::Opened), fly_chain_headers::chain::OpenError>
    {
        if let Some(saved) = &self.saved {
            return saved.open(&self.history.dir, net);
        }
        use fly_chain_headers::chain::{OpenError, FILE_NAME};
        let dir = compact::tail(&self.history.dir, self.history.slot);
        let (mut chain, opened) = match HeaderChain::open(&dir, net, &self.record) {
            Err(
                OpenError::OtherStart
                | OpenError::Io(io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof),
            ) => {
                // This is a legacy migration or an unpublished staging directory.
                // The complete history has just been independently replayed.
                fs::rename(dir.join(FILE_NAME), dir.join("headers.invalid"))
                    .map_err(|e| OpenError::Io(e.kind()))?;
                HeaderChain::open(&dir, net, &self.record)
            }
            result => result,
        }?;
        let tail: Vec<_> = self
            .tail
            .iter()
            .filter(|h| h.height > self.history.committed)
            .cloned()
            .collect();
        for batch in tail.chunks(MAX_BATCH) {
            offer_tail(&mut chain, batch).map_err(|e| OpenError::Io(e.kind()))?;
        }
        let tip = chain.tip();
        drop(chain);
        let (chain, _) =
            HeaderChain::open_published(&dir, net, &self.record, tip.total_work, tip.hash)?;
        Ok((chain, opened))
    }

    pub(crate) fn install(
        mut self,
        chain: &mut HeaderChain,
        events: std::sync::mpsc::SyncSender<crate::adapter::Event>,
        view: &SharedView,
    ) -> io::Result<History> {
        if chain.net() != self.history.net || chain.start().hash() != self.history.committed_hash {
            return Err(invalid("local tail does not start at verified anchor"));
        }
        let tip = chain.tip();
        if self
            .candidate_floor
            .is_some_and(|work| tip.total_work <= work)
        {
            return Err(invalid(
                "verified alternative does not exceed the active chainwork",
            ));
        }
        if self.saved.is_none() {
            transfer::stage_origin(&self.history.dir, &self.record)?;
            compact::State {
                slot: self.history.slot,
                work: tip.total_work,
                hash: tip.hash,
                anchor: Anchor {
                    height: self.history.committed,
                    bytes: self.record.clone(),
                },
            }
            .publish(&self.history.dir, self.history.net)?;
        } else {
            compact::State::ensure_seal(&self.history.dir)?;
        }
        if self.candidate_floor.is_some() {
            let _routing = transfer::routing_guard(&self.history.root)?;
            write_routing(
                &self.history.root,
                ACTIVE,
                if self.history.second { b"1" } else { b"0" },
            )?;
        }
        self.history.transfer = transfer::Worker::start(
            self.history.net, &self.history.root, &self.history.dir, self.record, events, view,
        );
        self.history.retire()?;
        Ok(self.history)
    }
}

impl History {
    pub(crate) fn retry_transfer(
        &mut self,
        events: std::sync::mpsc::SyncSender<crate::adapter::Event>,
        view: &SharedView,
    ) -> io::Result<()> {
        if self.transfer.running() {
            return Ok(());
        }
        let state = compact::State::read(&self.dir, self.net)?
            .ok_or_else(|| invalid("no committed genesis point"))?;
        self.transfer = transfer::Worker::start(
            self.net, &self.root, &self.dir, state.anchor.bytes, events, view,
        );
        Ok(())
    }

    fn retire(&self) -> io::Result<()> {
        // Only generated replay artifacts are eligible. A restart retries any
        // retirement interrupted after durable publication.
        compact::unlink_file(&self.dir.join("autonomous-prefix.next"))?;
        let inactive = compact::tail(&self.dir, !self.slot);
        compact::unlink_file(&inactive.join(fly_chain_headers::chain::FILE_NAME))?;
        Ok(())
    }

    pub(crate) fn challenge(&self, floor: u64) -> io::Result<()> {
        let _routing = transfer::routing_guard(&self.root)?;
        let target = generation(&self.root, !self.second);
        fs::create_dir_all(&target)?;
        transfer::prepare_reuse(self.net, &target)?;
        retire_prefix(&target)?;
        // Prior inactive material can never stand in for this independent challenge.
        for name in [compact::NAME, compact::SEAL, LOG, "autonomous-prefix.next"] {
            compact::unlink_file(&target.join(name))?;
        }
        for slot in [false, true] {
            compact::unlink_file(
                &compact::tail(&target, slot).join(fly_chain_headers::chain::FILE_NAME),
            )?;
        }
        write_routing(
            &self.root,
            PENDING,
            format!("{} {floor}", u8::from(self.second)).as_bytes(),
        )
    }

    pub(crate) fn still_on(&self, chain: &HeaderChain) -> bool {
        chain.hash_at(self.committed) == Some(self.committed_hash)
    }

    pub(crate) fn advance(&mut self, chain: &mut HeaderChain, applied: Option<u64>) -> io::Result<()> {
        self.finish_rotation()?;
        let archive = archive_height(chain.tip().height);
        // A follower on the verified branch still needs the next header and
        // the earlier headers used to check coinbase spends. Rotate only at
        // archive boundaries as it advances.
        let floor = applied.map_or(archive, crate::node::archive_floor);
        let target = crate::node::maturity_floor(archive.min(floor));
        if target < self.committed.saturating_add(3) {
            return Ok(());
        }
        // Never rewrite the other slot based only on the in-memory selector
        // after a failed replacement. The durable record must still name us.
        let current = compact::State::read(&self.dir, self.net)?.ok_or_else(|| invalid("local checkpoint is missing"))?;
        let start = fly_chain_headers::checkpoint::check(&current.anchor.bytes, self.net)
            .map_err(|_| invalid("invalid active checkpoint before rotation"))?;
        if current.slot != self.slot || start.hash() != self.committed_hash || start.height() != self.committed {
            return Err(invalid("local checkpoint selector changed before rotation"));
        }
        let stamp = chain
            .header_at(target)?
            .and_then(|h| u64::try_from(h.timestamp.timestamp()).ok())
            .ok_or_else(|| invalid("archive header missing during local rotation"))?;
        let bytes = chain
            .record_at(target, stamp)?
            .ok_or_else(|| invalid("cannot form next local archive checkpoint"))?;
        let old_tip = chain.tip();
        let slot = !self.slot;
        let dir = compact::tail(&self.dir, slot);
        compact::unlink_file(&dir.join(fly_chain_headers::chain::FILE_NAME))?;
        let (mut next, _) = HeaderChain::open(&dir, self.net, &bytes).map_err(open_error)?;
        if chain.hash_at(target) != Some(next.start().hash()) {
            return Err(invalid("local archive moved during rotation"));
        }
        let mut batch = Vec::with_capacity(MAX_BATCH);
        let after_target = target.checked_add(1).ok_or_else(|| invalid("archive height overflow during rotation"))?;
        for height in after_target..=old_tip.height {
            batch.push(
                chain
                    .header_at(height)?
                    .ok_or_else(|| invalid("missing tail during rotation"))?,
            );
            if batch.len() == MAX_BATCH {
                offer_tail(&mut next, &batch)?;
                batch.clear();
            }
        }
        offer_tail(&mut next, &batch)?;
        if next.tip().hash != old_tip.hash || next.tip().total_work != old_tip.total_work {
            return Err(invalid("rotated tail does not reproduce the previous tip"));
        }
        let saved = compact::State {
            slot,
            work: old_tip.total_work,
            hash: old_tip.hash,
            anchor: Anchor {
                height: target,
                bytes,
            },
        };
        drop(next);
        let (next, _) = saved.open(&self.dir, self.net).map_err(open_error)?;
        // Rename is the commit point for in-process routing. Take up the
        // verified slot before any fallible readback, flush or cleanup.
        saved.replace(&self.dir, self.net)?;
        self.committed = target;
        self.committed_hash = next.start().hash();
        self.slot = slot;
        *chain = next;
        self.rotation_cleanup = Some(saved);
        self.finish_rotation()
    }

    fn finish_rotation(&mut self) -> io::Result<()> {
        if let Some(saved) = &self.rotation_cleanup {
            saved.confirm(&self.dir, self.net)?;
            self.retire().map_err(|error| io::Error::other(format!("clean up old header slot: {error}")))?;
            self.rotation_cleanup = None;
        }
        Ok(())
    }
}

// An orphaned prefix below the first usable WTEMA point cannot be handed to
// the branch follower. Retain its selected index while checking a separate,
// resumable prefix. Only verified work can replace the selected route.
fn compete(
    session: &mut Session,
    net: Net,
    dir: &Path,
    current: &Replay,
    pass: &mut Pass<'_>,
    mut first: Option<Vec<BlockHeader>>,
    source: (&Mutex<peers::Pool>, std::net::SocketAddr),
) -> io::Result<Option<Replay>> {
    let floor = current.verifier.tip().total_difficulty().to_num();
    if session.remote_work <= floor || current.verifier.tip().height == 0 {
        return Ok(None);
    }
    let (pool, peer) = source;
    let mut rotate = false;
    check_competing(
        net, dir, floor, current.verifier.tip().height, pass, session.advertised_height(),
        |tail| {
            if rotate {
                return None;
            }
            let batch = match first.take() {
                Some(batch) => batch,
                None => {
                    let reply = session.request_headers(&peers::locator(tail)).ok()??;
                    let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
                    rotate = pool.observe(peer, reply.headers.len(), reply.took) && pool.candidates().len() > 1;
                    reply.headers
                }
            };
            Some((batch, session.advertised_height()))
        },
    )
}

#[derive(Debug, PartialEq, Eq)]
enum ForkStart {
    AtParent,
    AlreadyStarted,
    UnknownParent,
}

fn seed_competing(
    dir: &Path,
    index: &index::Index,
    current: &Replay,
    first: &BlockHeader,
    pass: &mut Pass<'_>,
    target: Option<u64>,
) -> io::Result<ForkStart> {
    let Some(parent) = first.height.checked_sub(1) else {
        return Ok(ForkStart::UnknownParent);
    };
    let headers: Vec<_> = current.tail.iter().take_while(|h| h.height <= parent).cloned().collect();
    if headers.last().is_none_or(|header| {
        header.height != parent || header.hash() != first.prev_hash
    }) {
        return Ok(ForkStart::UnknownParent);
    }
    let prior = current.before_tail.leaves().checked_sub(1)
        .map(|height| index.at(height).map(|row| row.total_work)).transpose()?;
    let genesis = Replay::new(current.net)?;
    let candidate = prefix::competing_dir(dir);
    if let Ok(Some((saved, _))) = index::Index::open(&candidate, current.net, snapshot::entry(genesis.verifier.tip())) {
        if saved.at(first.height).is_ok_and(|entry| entry == snapshot::entry(first)) {
            return Ok(ForkStart::AlreadyStarted);
        }
    }
    let before_tail = current.before_tail.clone();
    let Ok(verifier) = GenesisVerifier::resume_local(current.net, &headers, before_tail.clone(), prior) else {
        return Ok(ForkStart::UnknownParent);
    };
    // Reject obviously bad forks before allocating their second index.
    if verifier.clone().push(first, now()).is_err() {
        return Ok(ForkStart::UnknownParent);
    }
    let rewind = Replay {
        verifier,
        net: current.net,
        anchors: current.anchors.iter().filter(|anchor| anchor.height <= parent).cloned().collect(),
        tail: headers.into(),
        before_tail,
        end: 0,
    };
    pass.preflight(dir, current.verifier.tip().height, target, 0)?;
    let stage = tempfile::Builder::new().prefix("preparing-genesis-fork-").tempdir_in(dir)?;
    let fork = index.fork_through(stage.path(), parent, &snapshot::encode(&rewind)?)?;
    drop(fork);
    prefix::stage_competing(dir, stage)?;
    Ok(ForkStart::AtParent)
}

fn check_competing(
    net: Net,
    dir: &Path,
    floor: u64,
    original_height: u64,
    pass: &mut Pass<'_>,
    mut target: Option<u64>,
    mut next: impl FnMut(&VecDeque<BlockHeader>) -> Option<(Vec<BlockHeader>, Option<u64>)>,
) -> io::Result<Option<Replay>> {
    let path = prefix::competing_dir(dir);
    let initial = Replay::new(net)?;
    let genesis = snapshot::entry(initial.verifier.tip());
    let opened = index::Index::open(&path, net, genesis).and_then(|opened| {
        opened.map(|(mut index, payload)| {
            let replay = snapshot::restore(net, &mut index, &payload)?;
            index.truncate_to_snapshot()?;
            Ok((index, replay))
        }).transpose()
    });
    let (mut index, mut alt) = match opened {
        Ok(Some(saved)) => saved,
        other => {
            if let Err(err) = other {
                if !matches!(err.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) {
                    return Err(err);
                }
                prefix::reset_competing(dir)?;
            }
            pass.preflight(dir, original_height, target, 0)?;
            pass.setup(&path, || fs::create_dir_all(&path))?;
            let index = index::Index::create(&path, net, genesis, &snapshot::encode(&initial)?)?;
            (index, initial)
        }
    };
    let mut rows = Vec::with_capacity(BATCH);
    while alt.verifier.tip().total_difficulty().to_num() <= floor {
        pass.checking(&alt, target, "checking a competing historical prefix from genesis; original retained");
        pass.preflight_batch(dir, &mut index, &alt, &mut rows, target)?;
        let Some((batch, height)) = next(&alt.tail) else {
            // A long pause can outlast the socket. Retain the checked prefix
            // for another connection, including after a process restart.
            pass.save(dir, &mut index, &alt, &mut rows, target)?;
            return Ok(None);
        };
        target = height;
        if batch.is_empty() {
            // An explicit empty reply also means that the peer has no branch
            // with our locator. Permit a fresh attempt from exact genesis.
            drop(index);
            prefix::reset_competing(dir)?;
            return Ok(None);
        }
        if !pass.apply_batch(dir, &mut index, &mut alt, &mut rows, &batch, target)? {
            pass.save(dir, &mut index, &alt, &mut rows, target)?;
            return Ok(None);
        }
    }
    pass.save(dir, &mut index, &alt, &mut rows, target)?;
    Ok(Some(alt))
}

fn reopen_prefix(dir: &Path, net: Net, view: &SharedView) -> io::Result<(index::Index, Replay)> {
    let found = open_prefix(dir, net).and_then(|old| {
        old.map(|(mut index, payload)| {
            let data = snapshot::restore(net, &mut index, &payload)?;
            index.truncate_to_snapshot()?;
            Ok((index, data))
        }).transpose()
    });
    let data = Replay::new(net)?;
    match found {
        Ok(Some(saved)) => return Ok(saved),
        Ok(None) => {}
        Err(error) if matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) => {
            prefix::restart(dir)?;
            status(view, &data, RESTARTED);
        }
        Err(error) => return Err(error),
    }
    let (stage, index) = prefix::stage_new(dir, &data)?;
    drop(index);
    prefix::publish_initial(dir, stage)?;
    let (mut index, _) = open_prefix(dir, net)?.ok_or_else(|| invalid("missing genesis index after creation"))?;
    index.truncate_to_snapshot()?;
    Ok((index, data))
}

fn cursor(data: &Replay) -> prefetch::Cursor {
    let tip = data.verifier.tip();
    prefetch::Cursor {
        height: tip.height,
        hash: hash_bytes(tip),
        work: tip.total_difficulty().to_num(),
    }
}

pub(crate) fn prepare(
    net: Net,
    root: &Path,
    peers: &[String],
    route: &crate::net::Route,
    view: &SharedView,
    stop: &AtomicBool,
    excluded: std::collections::BTreeSet<std::net::SocketAddr>,
) -> io::Result<Handoff> {
    let mut pass = Pass::new(net, view, stop);
    pass.setup(root, || fs::create_dir_all(root))?;
    let lock = pass.setup(root, || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(LOCK))
    })?;
    lock.try_lock()
        .map_err(|e| io::Error::other(format!("autonomous history is busy: {e}")))?;
    let original = pass.setup(root, || active(root))?;
    let floor = pass.setup(root, || pending(root, original))?;
    let second = if floor.is_some() { !original } else { original };
    let dir = generation(root, second);
    pass.setup(&dir, || fs::create_dir_all(&dir))?;
    if let Some(saved) = compact::State::read(&dir, net)? {
        let checked = fly_chain_headers::checkpoint::check(&saved.anchor.bytes, net)
            .map_err(|_| invalid("invalid local anchor"))?;
        let history = History {
            transfer: transfer::Worker::default(),
            _lock: lock,
            root: root.to_owned(),
            dir,
            second,
            net,
            committed: checked.height(),
            committed_hash: checked.hash(),
            slot: saved.slot,
            rotation_cleanup: None,
        };
        return Ok(Handoff {
            record: saved.anchor.bytes.clone(),
            history,
            saved: Some(saved),
            tail: VecDeque::new(),
            candidate_floor: floor,
        });
    }
    migrate_legacy(&dir, net, view, stop, None)?;
    if !prefix::present(&dir)? {
        pass.preflight(&dir, 0, None, 0)?;
    }
    let (mut index, mut data) = reopen_prefix(&dir, net, view)?;
    pass.preflight(&dir, data.verifier.tip().height, None, index.len())?;
    if prefix::was_restarted(&dir)? {
        status(view, &data, RESTARTED);
    }
    let metrics = Arc::new(metrics::Metrics::default());
    view.lock().unwrap_or_else(|e| e.into_inner()).genesis_metrics = Some(metrics.clone());
    pass.collect_metrics(metrics.clone());
    let pool = Arc::new(Mutex::new(peers::Pool::new(net, peers, route.clone(), excluded)));
    let mut prefetch = prefetch::Prefetch::mainnet(&dir, net, pool.clone(), route.clone(), cursor(&data), metrics.wire.clone(), metrics.staged_bytes.clone());
    let mut fallback_until = None;
    let mut rows = Vec::with_capacity(BATCH);
    let mut ready = None;
    let mut retry = Duration::from_secs(2);
    // the correction of this device's clock that was tried last
    let mut corrected = 0i64;
    while ready.is_none() {
        if stop.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if prefetch.is_some() && !pass.can_stage(&dir, &index, &data, None) {
            // Release disposable staging files before a disk-space pause.
            prefetch = None;
            fallback_until = None;
        }
        if fallback_until.is_none_or(|limit| data.verifier.tip().height >= limit) {
            fallback_until = None;
            if let Some(buffer) = prefetch.as_mut() {
                let target = buffer.target_height();
                pass.checking(&data, target, "checking historical headers from Grin peers");
                pass.preflight_batch(&dir, &mut index, &data, &mut rows, target)?;
                if let Some(batch) = buffer.next_batch(cursor(&data), stop) {
                    if pass.apply_batch(&dir, &mut index, &mut data, &mut rows, &batch, target)? {
                        retry = Duration::from_secs(2);
                        continue;
                    }
                    buffer.reject();
                }
                fallback_until = buffer.fallback_until();
                buffer.pause();
                if fallback_until.is_none() {
                    prefetch = None;
                }
            }
        }
        pass.active(false);
        pass.checking(&data, None, "finding a Grin peer for GetHeaders");
        let addrs = pool.lock().unwrap_or_else(|e| e.into_inner()).candidates();
        let mut usable = 0usize;
        let mut retry_immediately = false;
        // The tip at which a node had nothing more to give. One node that is
        // behind, or says so, does not end the check: the other candidates
        // of this round are asked first, and any of them may move the tip.
        let mut ended_at = None;
        for peer in addrs {
            if stop.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let tip = data.verifier.tip();
            let Ok(mut session) = Session::connect_on(route, peer, net.genesis_hash(), tip.total_difficulty().to_num(), tip.height)
            else {
                continue;
            };
            session.set_traffic(metrics.wire.clone());
            if session.request_height().is_err() {
                continue;
            }
            usable = usable.saturating_add(1);
            pass.active(true);
            loop {
                if stop.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let target = session.advertised_height();
                pass.checking(&data, target, "checking historical headers from a Grin peer");
                let Ok(Some(reply)) = session.request_headers(&peers::locator(&data.tail)) else {
                    break;
                };
                let target = session.advertised_height();
                pass.checking(&data, target, "checking historical headers from a Grin peer");
                if prefetch.is_some() && !pass.can_stage(&dir, &index, &data, target) {
                    prefetch = None;
                    fallback_until = None;
                }
                pass.preflight_batch(&dir, &mut index, &data, &mut rows, target)?;
                let mut batch = reply.headers;
                let short = batch.len() < MAX_BATCH;
                let demoted = pool.lock().unwrap_or_else(|e| e.into_inner()).observe(peer, batch.len(), reply.took);
                let overlap = batch.iter().take_while(|header| {
                    data.tail.iter().rev().take_while(|old| old.height >= header.height).any(|old| old == *header)
                }).count();
                if overlap > 0 {
                    batch.drain(..overlap);
                }
                let fork = batch.first().is_some_and(|first| first.height <= data.verifier.tip().height);
                if batch.is_empty() || fork {
                    let ended = batch.is_empty()
                        && floor.is_none_or(|w| data.verifier.tip().total_difficulty().to_num() > w)
                        && data.anchor().is_some();
                    if ended {
                        ended_at = Some(hash_bytes(data.verifier.tip()));
                    }
                    pass.save(&dir, &mut index, &data, &mut rows, target)?;
                    let fork_start = match batch.first() {
                        Some(first) if session.remote_work > data.verifier.tip().total_difficulty().to_num() => {
                            seed_competing(&dir, &index, &data, first, &mut pass, target)?
                        }
                        _ => ForkStart::UnknownParent,
                    };
                    if !ended && (!fork || fork_start != ForkStart::UnknownParent) {
                        let offer = (fork_start == ForkStart::AtParent).then_some(batch);
                        if let Some(history) = compete(&mut session, net, &dir, &data, &mut pass, offer, (&pool, peer))? {
                            drop(index);
                            prefix::publish_competing(&dir)?;
                            index = open_prefix(&dir, net)?.ok_or_else(|| invalid("missing verified genesis prefix"))?.0;
                            index.truncate_to_snapshot()?;
                            data = history;
                            continue;
                        }
                    }
                    break;
                }
                if !pass.apply_batch(&dir, &mut index, &mut data, &mut rows, &batch, target)? {
                    break;
                }
                if short
                    && floor.is_none_or(|w| data.verifier.tip().total_difficulty().to_num() > w)
                    && data.anchor().is_some()
                {
                    ended_at = Some(hash_bytes(data.verifier.tip()));
                    break;
                }
                if fallback_until.is_some_and(|height| data.verifier.tip().height >= height) {
                    // Close the ordinary session before restarting hinted downloads.
                    retry_immediately = true;
                    break;
                }
                let discover = {
                    let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
                    (demoted || pool.candidates().len() < 2) && pool.begin_discovery(peer, usable)
                };
                if discover {
                    let Ok(Some(addrs)) = session.discover_candidates() else { break; };
                    pool.lock().unwrap_or_else(|e| e.into_inner()).add_referrals(addrs);
                }
                if demoted && pool.lock().unwrap_or_else(|e| e.into_inner()).candidates().len() > 1 {
                    retry_immediately = true;
                    break;
                }
            }
            pass.save(&dir, &mut index, &data, &mut rows, session.advertised_height())?;
            pass.active(false);
            if retry_immediately {
                break;
            }
        }
        if !retry_immediately && ended_at == Some(hash_bytes(data.verifier.tip())) {
            ready = data.anchor().cloned();
        }
        if ready.is_none() && !retry_immediately {
            pass.active(false);
            let mut note = "waiting for a Grin peer with the next headers";
            // Headers from the future are more often a clock that is wrong.
            if std::mem::take(&mut pass.future) && net != Net::Automated {
                pass.checking(&data, None, "comparing this computer's clock with time servers");
                match crate::independent::ask_once(route, stop) {
                    Some(Ok(time)) => {
                        crate::node::set_network_time(Some(time));
                        // Tried at once with a new correction, and only then: a peer
                        // that goes on naming the future waits like any other.
                        let new = time.skew_ms.abs_diff(corrected) > fly_chain_tips::time::CLOCK_MAX_MS;
                        corrected = time.skew_ms;
                        if new {
                            continue;
                        }
                    }
                    Some(Err(fly_chain_tips::time::Unconfirmed::Clock)) => {
                        note = "this computer's clock is far from the time of public nodes: check the clock";
                    }
                    _ => {}
                }
            }
            pass.checking(&data, None, note);
            for _ in 0..retry.as_secs() {
                if stop.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            pool.lock().unwrap_or_else(|e| e.into_inner()).refresh();
            retry = retry.saturating_mul(2).min(Duration::from_secs(60));
        }
    }
    let anchor = ready.ok_or_else(|| invalid("no verified archive checkpoint"))?;
    let checked = fly_chain_headers::checkpoint::check(&anchor.bytes, net).map_err(|_| invalid("invalid handoff"))?;
    let history = History {
        transfer: transfer::Worker::default(),
        _lock: lock,
        dir,
        root: root.to_path_buf(),
        second,
        slot: false,
        net,
        committed_hash: checked.hash(),
        committed: anchor.height,
        rotation_cleanup: None,
    };
    Ok(Handoff {
        record: anchor.bytes,
        history,
        saved: None,
        tail: data.tail,
        candidate_floor: floor,
    })
}

#[cfg(test)]
#[path = "../../../test-support/checked.rs"]
mod checked;

#[cfg(test)]
mod tests {
    use super::checked::{Checked, TestResult};
    use super::*;
    use fly_chain_state::testkit::Temp;
    use std::sync::{Arc, Mutex};

    pub(super) fn installed(root: &Path, headers: &[BlockHeader], anchor_at: usize) -> TestResult<(History, HeaderChain)> {
        let net = Net::Automated;
        let mut replay = Replay::new(net).checked()?;
        for h in headers.get(1..=anchor_at).checked()? {
            replay.push(h, now(), 1).checked()?;
        }
        let anchor = Anchor {
            height: anchor_at as u64,
            bytes: replay.verifier.record(1).checked()?,
        };
        let target = compact::tail(root, false);
        let (mut chain, _) = HeaderChain::open(&target, net, &anchor.bytes).checked()?;
        let after_anchor = anchor_at.checked_add(1).checked()?;
        offer_tail(&mut chain, headers.get(after_anchor..).checked()?).checked()?;
        let tip = chain.tip();
        let saved = compact::State {
            anchor,
            hash: tip.hash,
            work: tip.total_work,
            slot: false,
        };
        saved.publish(root, net).checked()?;
        let history = History {
            transfer: transfer::Worker::default(),
            _lock: File::create(root.join(LOCK)).checked()?,
            dir: root.to_owned(),
            root: root.to_owned(),
            second: false,
            slot: false,
            committed: chain.start().height(),
            committed_hash: chain.start().hash(),
            net,
            rotation_cleanup: None,
        };
        Ok((history, chain))
    }

    #[test]
    fn rotate_then_reopen_uses_selected_bounded_tail_and_retires_only_after_publication() -> TestResult {
        let headers = fly_chain_state::testkit::Source::thin(60).headers();
        let dir = Temp::new("compact-tail-rotation");
        let (mut history, mut chain) = installed(&dir.0, headers.get(..=40).checked()?, 20)?;
        // A killed rotation may leave an incomplete file in the inactive slot.
        let stage = compact::tail(&dir.0, true);
        fs::create_dir_all(&stage).checked()?;
        fs::write(
            stage.join(fly_chain_headers::chain::FILE_NAME),
            b"incomplete",
        )
        .checked()?;
        fs::write(dir.0.join(LOG), b"previously published").checked()?;
        offer_tail(&mut chain, headers.get(41..).checked()?).checked()?;
        history.advance(&mut chain, None).checked()?;
        let expected = archive_height(60).saturating_sub(global::coinbase_maturity());
        assert_eq!(chain.start().height(), expected);
        assert!(history.slot);
        assert!(dir.0.join(LOG).exists(), "rotation must retain the unpublished journal");
        assert!(!compact::tail(&dir.0, false)
            .join(fly_chain_headers::chain::FILE_NAME)
            .exists());
        let selected = compact::State::read(&dir.0, Net::Automated)
            .checked()?
            .checked()?;
        drop(chain);
        drop(history);
        let (reopened, _) = selected.open(&dir.0, Net::Automated).checked()?;
        assert_eq!(reopened.tip().hash, hash_bytes(headers.get(60).checked()?));
        assert_eq!(reopened.start().height(), expected);
        assert!(compact::State::read(&dir.0, Net::Test).is_err());
        let path = dir.0.join(compact::NAME);
        let mut bad = fs::read(&path).checked()?;
        *bad.get_mut(42).checked()? ^= 1;
        fs::write(&path, bad).checked()?;
        assert!(compact::State::read(&dir.0, Net::Automated).is_err());
        fs::remove_file(path).checked()?;
        assert!(compact::State::read(&dir.0, Net::Automated).is_err());
        Ok(())
    }

    #[test]
    fn pending_cleanup_does_not_rewrite_a_published_slot() -> TestResult {
        let headers = fly_chain_state::testkit::Source::thin(60).headers();
        let dir = Temp::new("compact-cleanup-retry");
        let (mut history, mut chain) = installed(&dir.0, headers.get(..=40).checked()?, 20)?;
        let retained = compact::tail(&dir.0, false).join(fly_chain_headers::chain::FILE_NAME);
        // This path occupies the name of an obsolete scratch file. The
        // already verified rotation must remain active while it is present.
        let occupied = dir.0.join("autonomous-prefix.next");
        fs::create_dir(&occupied).checked()?;
        offer_tail(&mut chain, headers.get(41..).checked()?).checked()?;
        assert!(history.advance(&mut chain, None).is_err());
        assert!(history.slot && retained.exists() && history.rotation_cleanup.is_some());
        assert_eq!(chain.start().height(), 37);
        let expected = fs::read(dir.0.join(compact::NAME)).checked()?;
        fs::remove_dir(&occupied).checked()?;
        history.advance(&mut chain, None).checked()?;
        assert!(history.rotation_cleanup.is_none());
        assert!(!retained.exists());
        assert_eq!(fs::read(dir.0.join(compact::NAME)).checked()?, expected);
        assert_eq!(chain.tip().hash, hash_bytes(headers.last().checked()?));
        Ok(())
    }

    #[test]
    fn genesis_rotation_keeps_headers_for_immature_coinbase_rejection() -> TestResult {
        use fly_chain_state::advance::{Maturity, Rejected};
        use fly_chain_state::blocks::{AddError, Blocks};
        use fly_chain_state::testkit::Source;
        use grin_core::core::Block;
        use grin_core::libtx::{reward, ProofBuilder};
        use grin_core::pow::Difficulty;
        use grin_keychain::{ExtKeychain, Keychain};

        Net::Automated.enter();
        let mut source = Source::thin(16);
        source.grow_paying(4);
        source.grow(20);
        let headers = source.headers();
        let dir = Temp::new("genesis-maturity-rotation");
        let (mut history, mut chain) = installed(&dir.0, headers.get(..=30).checked()?, 14)?;
        offer_tail(&mut chain, headers.get(31..).checked()?).checked()?;
        history.advance(&mut chain, None).checked()?;
        assert_eq!(source.archive().height, 20);
        assert_eq!(chain.start().height(), 17);

        let fees = 10_000_000;
        let tx = Source::spend_paid(20, fees);
        let previous = headers.get(20).checked()?;
        let keys = ExtKeychain::from_random_seed(false).checked()?;
        let proof = ProofBuilder::new(&keys);
        let key = ExtKeychain::derive_key_id(2, 7, 20, 0, 0);
        let reward = reward::output(&keys, &proof, &key, u64::from(fees), false).checked()?;
        // Build just enough of a hypothetical body to exercise consensus validation
        // on synthetic state. The node never accepts or broadcasts this candidate.
        let candidate = Block::new(previous, &[tx], Difficulty::from_num(1), reward).checked()?;
        candidate.validate(&previous.total_kernel_offset).checked()?;
        let block_dir = Temp::new("genesis-maturity-blocks");
        let verified = |height| chain.header_at(height).ok().flatten();
        let (mut blocks, _) = Blocks::open(&block_dir.0, source.collect(), false, verified).checked()?;
        let maturity = Maturity::at(candidate.header.height, verified);
        assert_eq!(maturity, Maturity::KnownBelow(headers.get(18).checked()?.output_mmr_size));
        assert!(matches!(blocks.add(&candidate, &candidate.header, maturity), Err(AddError::Rejected(Rejected::Immature))));
        assert_eq!(blocks.live().header().height, 20);
        Ok(())
    }

    #[test]
    fn published_tail_recovers_torn_append_and_reopens_a_strictly_heavier_switch() -> TestResult {
        let headers = fly_chain_state::testkit::Source::thin(40).headers();
        let dir = Temp::new("compact-tail-reorg");
        let (history, mut chain) = installed(&dir.0, &headers, 20)?;
        let mut fork = fly_chain_headers::testkit::TestChain::from_headers(headers).fork_at(35);
        fork.mine_salted(12, 60, 401);
        let offered = chain.offer(fork.headers.get(36..).checked()?, now()).checked()?;
        assert!(matches!(offered.outcome, Outcome::Switched { .. }));
        let end = chain.tip();
        drop(chain);
        drop(history);
        let path = compact::tail(&dir.0, false).join(fly_chain_headers::chain::FILE_NAME);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .checked()?
            .write_all(&[42])
            .checked()?;
        let saved = compact::State::read(&dir.0, Net::Automated)
            .checked()?
            .checked()?;
        let (restored, opened) = saved.open(&dir.0, Net::Automated).checked()?;
        assert_eq!(opened.cut_bytes, 1);
        assert_eq!(restored.tip(), end);
        drop(restored);
        let original = fs::read(&path).checked()?;
        let mut bad = original.clone();
        *bad.get_mut(100).checked()? ^= 1;
        fs::write(&path, &bad).checked()?;
        assert!(saved.open(&dir.0, Net::Automated).is_err());
        assert_eq!(fs::read(&path).checked()?, bad);
        Ok(())
    }

    #[test]
    fn transfer_remains_sampled_after_one_and_two_archive_rotations() -> TestResult {
        let net = Net::Automated;
        let headers = fly_chain_state::testkit::Source::thin(80).headers();
        let dir = Temp::new("rotated-genesis-export");
        let (mut history, mut chain) = installed(&dir.0, headers.get(..=40).checked()?, 20)?;
        let journal = dir.0.join(LOG);
        let mut file = File::create(&journal).checked()?;
        for header in headers.get(..=40).checked()? { write_frame(&mut file, header).checked()?; }
        drop(file);
        let original = compact::State::read(&dir.0, net).checked()?.checked()?.anchor.bytes;
        export::publish(net, &journal, &original, &dir.0, || false, || File::open(&journal)).checked()?;
        compact::unlink_file(&journal).checked()?;
        for (from, to) in [(41, 60), (61, 80)] {
            offer_tail(&mut chain, headers.get(from..=to).checked()?).checked()?;
            history.advance(&mut chain, None).checked()?;
            assert_eq!(chain.start().height(), archive_height(u64::try_from(to).checked()?).saturating_sub(global::coinbase_maturity()));
            let other = Temp::new("rotated-genesis-recipient");
            let file = other.0.join("transfer.gshp");
            let pass = pack_profile_checkpoint(net, &dir.0, &file).checked()?.checked()?;
            assert_eq!(pass.height, 20);
            assert_eq!(pass.hash, hash_bytes(headers.get(20).checked()?));
            let exported = package::read_file(net, &file).checked()?;
            assert_eq!(exported.info, pass);
            assert_eq!(exported.point, original);
        }
        Ok(())
    }

    #[test]
    fn newest_published_sample_must_be_on_the_live_branch() -> TestResult {
        let net = Net::Automated;
        let headers = fly_chain_state::testkit::Source::thin(40).headers();
        let root = Temp::new("several-export-branches");
        let (_history, chain) = installed(&root.0, &headers, 20)?;
        let mut fork = fly_chain_headers::testkit::TestChain::from_headers(headers.clone()).fork_at(21);
        fork.mine_salted(10, 60, 181);
        for (branch, height) in [(&headers, 20usize), (&headers, 25usize), (&fork.headers, 30usize)] {
            let mut data = Replay::new(net).checked()?;
            let path = root.0.join("fixture-replay");
            let mut log = File::create(&path).checked()?;
            for h in branch.get(..=height).checked()? {
                write_frame(&mut log, h).checked()?;
                if h.height > 0 { data.push(h, now(), 1).checked()?; }
            }
            drop(log);
            let point = data.verifier.record(1).checked()?;
            export::publish(net, &path, &point, &root.0, || false, || File::open(&path)).checked()?;
        }
        let best = export::published_genesis_pair_on(net, &root.0, Some(&chain)).checked()?.checked()?;
        assert_eq!(best.passed.height, 25);
        assert_eq!(best.passed.hash, hash_bytes(headers.get(25).checked()?));
        drop(chain);
        let offline = export::published_genesis_pair(net, &root.0).checked()?.checked()?;
        assert_eq!(offline.passed, best.passed);
        Ok(())
    }

    #[test]
    fn each_generation_metadata_record_survives_a_damaged_primary_and_fails_closed_if_both_are_bad() -> TestResult {
        let dir = Temp::new("autonomous-routing");
        write_routing(&dir.0, ACTIVE, b"1").checked()?;
        write_routing(&dir.0, PENDING, b"1 12345").checked()?;
        for name in [ACTIVE, PENDING] {
            fs::write(dir.0.join(name), b"damaged").checked()?;
        }
        assert!(active(&dir.0).checked()?);
        assert_eq!(pending(&dir.0, true).checked()?, Some(12345));
        assert_eq!(pending(&dir.0, false).checked()?, None);
        assert_eq!(fs::read(dir.0.join(ACTIVE)).checked()?, b"1");
        fs::write(dir.0.join(ACTIVE), b"broken").checked()?;
        fs::write(dir.0.join("autonomous-active-v1.copy"), b"bad").checked()?;
        assert!(active(&dir.0).is_err());
        for name in [ACTIVE, "autonomous-active-v1.copy"] {
            fs::remove_file(dir.0.join(name)).checked()?;
        }
        let alt = generation(&dir.0, true);
        fs::create_dir(&alt).checked()?;
        fs::write(alt.join(compact::NAME), b"existing publication").checked()?;
        assert!(active(&dir.0).is_err(), "an ambiguous active generation must be refused");
        Ok(())
    }

    // This runs the test-only `replay_at`; the program reads an old journal
    // through `migration::migrate_legacy`, which this test does not enter.
    #[test]
    fn test_replay_under_an_earlier_clock_leaves_the_journal_bytes_unchanged() -> TestResult {
        use fly_chain_state::testkit::Source;
        let dir = Temp::new("autonomous-earlier-clock");
        let path = dir.0.join(LOG);
        let source = Source::thin(3);
        let mut file = File::create(&path).checked()?;
        for header in source.headers() {
            write_frame(&mut file, &header).checked()?;
        }
        drop(file);
        let before = fs::read(&path).checked()?;
        let mut file = OpenOptions::new().read(true).write(true).open(&path).checked()?;
        let view = Arc::new(Mutex::new(View::default()));
        let err = replay_at(&mut file, Net::Automated, &view, &AtomicBool::new(false), 0)
            .err()
            .checked()?;
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(&path).checked()?, before);
        Ok(())
    }

    // This runs the test-only `replay`; the program reads an old journal
    // through `migration::migrate_legacy`, which this test does not enter.
    #[test]
    fn test_replay_of_a_wrong_genesis_journal_leaves_the_file_unchanged() -> TestResult {
        let dir = Temp::new("autonomous-other-net");
        let path = dir.0.join(LOG);
        let mut f = File::create(&path).checked()?;
        Net::Main.enter();
        write_frame(&mut f, &grin_core::genesis::genesis_main().header).checked()?;
        drop(f);
        let before = fs::read(&path).checked()?;
        let mut f = OpenOptions::new().read(true).write(true).open(&path).checked()?;
        let view = Arc::new(Mutex::new(View::default()));
        assert!(replay(&mut f, Net::Test, &view, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(&path).checked()?, before);
        Ok(())
    }

    #[test]
    fn index_resume_keeps_the_same_frontier_and_can_check_the_next_header() -> TestResult {
        use fly_chain_state::testkit::Source;
        let dir = Temp::new("bootstrap-index-resume");
        let net = Net::Automated;
        let view = Arc::new(Mutex::new(View::default()));
        let headers = Source::thin(95).headers();
        let (mut index, mut checkpoint) = reopen_prefix(&dir.0, net, &view).checked()?;
        let mut rows = Vec::new();
        // Model a saved archive-aligned anchor from an older build followed
        // by maturity-aligned anchors from continued verification.
        for header in headers.get(1..=93).checked()? {
            checkpoint.push(header, now(), 0).checked()?;
            if header.height == 40 {
                checkpoint.anchors.clear();
                checkpoint.anchors.push_back(Anchor {
                    height: header.height,
                    bytes: checkpoint.verifier.record(0).checked()?,
                });
            }
            rows.push(snapshot::entry(header));
        }
        assert_eq!(checkpoint.anchors.front().checked()?.height, 40);
        assert_eq!(checkpoint.anchors.back().checked()?.height, 87);
        flush(&mut index, &checkpoint, &mut rows).checked()?;
        drop(index);
        fly_chain_headers::testkit::take_pow_checks();
        let (reopened, mut resumed) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(reopened.len(), 94);
        assert_eq!(fly_chain_headers::testkit::take_pow_checks(), 0);
        for header in headers.get(94..).checked()? {
            checkpoint.push(header, now(), 0).checked()?;
            resumed.push(header, now(), 0).checked()?;
        }
        assert!(fly_chain_headers::testkit::take_pow_checks() > 0);
        assert_eq!(resumed.verifier.record(15), checkpoint.verifier.record(15));
        assert_eq!(snapshot::encode(&resumed).checked()?, snapshot::encode(&checkpoint).checked()?);
        Ok(())
    }

    #[test]
    fn a_height_a_peer_only_claims_does_not_stop_the_check_for_space() -> TestResult {
        let net = Net::Automated;
        let dir = Temp::new("bootstrap-claimed-height");
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let (index, replay) = reopen_prefix(&dir.0, net, &view).checked()?;
        let mut pass = Pass::new(net, &view, &stop);
        // one megabyte more than the verified history needs
        pass.disk = space::Space::measured_by(|_| Some(space::required(0, 1).saturating_add(1 << 20)));
        assert_eq!(index.len(), 1);
        assert!(pass.can_stage(&dir.0, &index, &replay, None));
        assert!(pass.can_stage(&dir.0, &index, &replay, Some(u64::MAX)));
        // a disk that is really too small still stops it
        pass.disk = space::Space::measured_by(|_| Some(space::required(0, 1).saturating_sub(1)));
        assert!(!pass.can_stage(&dir.0, &index, &replay, None));
        Ok(())
    }

    #[test]
    fn low_space_saves_a_verified_batch_and_resumes_from_its_snapshot() -> TestResult {
        use std::sync::atomic::AtomicU64;
        static FREE: AtomicU64 = AtomicU64::new(u64::MAX);
        FREE.store(u64::MAX, Ordering::Relaxed);
        let net = Net::Automated;
        let dir = Temp::new("bootstrap-disk-pause");
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let mut pass = Pass::new(net, &view, &stop);
        pass.disk = space::Space::measured_by(|_| Some(FREE.load(Ordering::Relaxed)));
        pass.preflight(&dir.0, 0, None, 0).checked()?;
        let (mut index, mut replay) = reopen_prefix(&dir.0, net, &view).checked()?;
        let headers = fly_chain_state::testkit::Source::thin(8).headers();
        let mut rows = Vec::new();
        for header in headers.get(1..=4).checked()? {
            replay.push(header, now(), 0).checked()?;
            rows.push(snapshot::entry(header));
        }
        let available = space::checkpoint_bytes(rows.len()).checked()?;
        FREE.store(available, Ordering::Relaxed);
        pass.disk.refresh();
        std::thread::scope(|scope| -> TestResult {
            let observer = scope.spawn(|| -> TestResult {
                let check = || -> TestResult {
                    for _ in 0..500 {
                        if view.lock().checked()?.bootstrap_space.is_some_and(|(_, free)| free == available) {
                            let (saved, payload) = open_prefix(&dir.0, net).checked()?.checked()?;
                            assert_eq!(saved.len(), 5);
                            assert_eq!(saved.last(), snapshot::entry(headers.get(4).checked()?));
                            assert_eq!(payload, snapshot::encode(&replay).checked()?);
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err("pause was not visible after committing the batch".into())
                };
                let result = check();
                FREE.store(u64::MAX, Ordering::Relaxed);
                result
            });
            pass.preflight_batch(&dir.0, &mut index, &replay, &mut rows, None).checked()?;
            observer.join().checked()??;
            Ok(())
        })?;
        assert!(rows.is_empty());
        let (reopened, mut resumed) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(reopened.len(), 5);
        for header in headers.get(5..).checked()? {
            resumed.push(header, now(), 0).checked()?;
        }
        assert_eq!(resumed.verifier.tip(), headers.get(8).checked()?);
        Ok(())
    }

    #[test]
    fn competing_prefix_survives_low_disk_and_a_disconnected_source() -> TestResult {
        use std::sync::atomic::AtomicU64;
        static FREE: AtomicU64 = AtomicU64::new(u64::MAX);
        FREE.store(u64::MAX, Ordering::Relaxed);
        let net = Net::Automated;
        let dir = Temp::new("bootstrap-competing-resume");
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let mut pass = Pass::new(net, &view, &stop);
        let headers = fly_chain_state::testkit::Source::thin(8).headers();
        let (mut index, mut original) = reopen_prefix(&dir.0, net, &view).checked()?;
        let mut rows = Vec::new();
        for header in headers.get(1..=6).checked()? {
            original.push(header, now(), 0).checked()?;
            rows.push(snapshot::entry(header));
        }
        pass.save(&dir.0, &mut index, &original, &mut rows, Some(8)).checked()?;
        drop(index);

        let floor = original.verifier.tip().total_difficulty().to_num();
        let mut first = Some(headers.get(1..=4).checked()?.to_vec());
        let call = std::cell::Cell::new(0_u8);
        pass.disk = space::Space::measured_by(|_| Some(FREE.load(Ordering::Relaxed)));
        let free = space::checkpoint_bytes(4).checked()?;
        std::thread::scope(|scope| -> TestResult {
            let observer = scope.spawn(|| -> TestResult {
                for _ in 0..500 {
                    if view.lock().checked()?.bootstrap_space.is_some_and(|(_, measured)| measured == free) {
                        FREE.store(u64::MAX, Ordering::Relaxed);
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                FREE.store(u64::MAX, Ordering::Relaxed);
                Err("competing verification did not pause".into())
            });
            let first_pass = check_competing(net, &dir.0, floor, 6, &mut pass, Some(8), |tail| {
                let tip = tail.back()?;
                call.set(call.get().saturating_add(1));
                if let Some(batch) = first.take() {
                    assert_eq!(tip.height, 0);
                    FREE.store(free, Ordering::Relaxed);
                    // The next disk sample must see the new free byte count.
                    std::thread::sleep(Duration::from_millis(2100));
                    Some((batch, Some(8)))
                } else {
                    assert_eq!(tip.height, 4);
                    None // The stalled connection is no longer usable.
                }
            }).checked()?;
            observer.join().checked()??;
            assert!(first_pass.is_none());
            Ok(())
        })?;
        drop(pass);
        assert_eq!(call.get(), 2);
        let (_, old) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(old.verifier.tip().height, 6);
        let mut pass = Pass::new(net, &view, &stop);
        let rest = headers.get(5..).checked()?.to_vec();
        let mut rest = Some(rest);
        let verified = check_competing(net, &dir.0, floor, 6, &mut pass, Some(8), |tail| {
            assert_eq!(tail.back()?.height, 4);
            rest.take().map(|batch| (batch, Some(8)))
        }).checked()?.checked()?;
        assert_eq!(verified.verifier.tip(), headers.get(8).checked()?);
        prefix::publish_competing(&dir.0).checked()?;
        let (_, saved) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(saved.verifier.tip(), verified.verifier.tip());
        Ok(())
    }

    #[test]
    fn an_orphaned_locator_resumes_at_a_checked_ancestor_without_genesis_download() -> TestResult {
        let net = Net::Automated;
        let dir = Temp::new("bootstrap-checked-fork");
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let mut pass = Pass::new(net, &view, &stop);
        let mut source = fly_chain_state::testkit::Source::thin(8);
        let old = source.headers();
        let (mut index, mut replay) = reopen_prefix(&dir.0, net, &view).checked()?;
        let mut rows = Vec::new();
        for batch in [old.get(1..=4).checked()?, old.get(5..).checked()?] {
            assert!(pass.apply_batch(&dir.0, &mut index, &mut replay, &mut rows, batch, None).checked()?);
            pass.save(&dir.0, &mut index, &replay, &mut rows, None).checked()?;
        }

        source.branch(6, 3);
        let new = source.headers();
        assert_ne!(old.get(7).checked()?.hash(), new.get(7).checked()?.hash());
        let hashes = peers::locator(&replay.tail);
        assert!(hashes.contains(&hash_bytes(new.get(6).checked()?)));
        assert_eq!(seed_competing(&dir.0, &index, &replay, new.get(7).checked()?, &mut pass, None).checked()?, ForkStart::AtParent);
        assert_eq!(index.len(), 9);

        let mut offer = Some(new.get(7..).checked()?.to_vec());
        let floor = replay.verifier.tip().total_difficulty().to_num();
        let saved = check_competing(net, &dir.0, floor, 8, &mut pass, Some(9), |tail| {
            assert_eq!(tail.back()?.height, 6);
            offer.take().map(|batch| (batch, Some(9)))
        }).checked()?.checked()?;
        assert_eq!(saved.verifier.tip(), new.last().checked()?);
        assert_eq!(seed_competing(&dir.0, &index, &replay, new.get(7).checked()?, &mut pass, None).checked()?, ForkStart::AlreadyStarted);
        drop(index);
        prefix::publish_competing(&dir.0).checked()?;
        let (index, reopened) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(index.len(), 10);
        assert_eq!(reopened.verifier.tip(), new.last().checked()?);
        Ok(())
    }

    #[test]
    fn mismatched_verifier_is_archived_and_restarts_from_genesis() -> TestResult {
        let net = Net::Automated;
        let dir = Temp::new("bootstrap-index-restart");
        let view = Arc::new(Mutex::new(View::default()));
        let (mut index, initial) = reopen_prefix(&dir.0, net, &view).checked()?;
        let source = fly_chain_state::testkit::Source::thin(4);
        let headers = source.headers();
        // The index and the outer snapshot hash are both well-formed. The
        // inner verifier still names genesis instead of this index's tip.
        let child = headers.get(1).checked()?;
        index.append_and_checkpoint(&[snapshot::entry(child)], &snapshot::encode(&initial).checked()?).checked()?;
        drop(index);
        let (next, verified) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(next.len(), 1);
        assert_eq!(verified.verifier.tip().height, 0);
        assert!(dir.0.join("autonomous-index-restarted-v1").exists());
        status(&view, &verified, "finding a Grin peer for GetHeaders");
        assert!(view.lock().checked()?.problem.as_ref().is_some_and(|text| {
            text.starts_with(RESTARTED) && text.ends_with("finding a Grin peer for GetHeaders")
        }));
        assert!(fs::read_dir(&dir.0).checked()?.filter_map(Result::ok).any(|entry| {
            entry.file_name().to_string_lossy().starts_with("previous-genesis-")
                && entry.path().join(PREFIX).join(index::INDEX).is_file()
        }));
        Ok(())
    }

    #[test]
    fn legacy_journal_is_removed_only_after_the_reopened_index_matches() -> TestResult {
        let net = Net::Automated;
        let dir = Temp::new("bootstrap-index-migration");
        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let headers = fly_chain_state::testkit::Source::thin(40).headers();
        let path = dir.0.join(LOG);
        let tip = headers.last().checked()?;
        assert!(!dir.0.join("autonomous-point-0.json").exists());
        assert!(!dir.0.join("autonomous-point-1.json").exists());
        let mut file = File::create(&path).checked()?;
        for header in &headers {
            write_frame(&mut file, header).checked()?;
        }
        file.write_all(b"\0").checked()?;
        drop(file);
        stop.store(true, Ordering::Relaxed);
        assert!(migrate_legacy(&dir.0, net, &view, &stop, None).is_err());
        assert!(path.is_file());
        assert!(open_prefix(&dir.0, net).checked()?.is_none());
        stop.store(false, Ordering::Relaxed);
        migrate_legacy(&dir.0, net, &view, &stop, None).checked()?;
        let (index, before) = reopen_prefix(&dir.0, net, &view).checked()?;
        assert_eq!(before.verifier.tip(), tip);
        assert_eq!(index.at(tip.height).checked()?, snapshot::entry(tip));
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn a_committed_point_reopens_offline_with_an_unusable_legacy_transfer_journal() -> TestResult {
        let net = Net::Automated;
        let dir = Temp::new("compact-with-damaged-transfer-journal");
        let headers = fly_chain_state::testkit::Source::thin(40).headers();
        let (history, chain) = installed(&dir.0, &headers, 20)?;
        let tip = chain.tip();
        drop(chain);
        drop(history);
        let log = dir.0.join(LOG);
        // Use the local network encoder but a different header in the first frame.
        let mut raw = Vec::new();
        write_frame(&mut raw, headers.get(1).checked()?).checked()?;
        fs::write(&log, &raw).checked()?;

        let view = Arc::new(Mutex::new(View::default()));
        let stop = AtomicBool::new(false);
        let handoff = prepare(net, &dir.0, &[], &crate::net::Route::Native, &view, &stop, Default::default()).checked()?;
        assert!(handoff.reopened_compact());
        let (chain, _) = handoff.open_chain(net).checked()?;
        assert_eq!(chain.start().height(), 20);
        assert_eq!(chain.tip(), tip);
        assert_eq!(fs::read(&log).checked()?, raw);
        Ok(())
    }

    /// Two nodes are named for the check from genesis. The first holds only
    /// the beginning of the chain: its reply is short (it has 100 headers)
    /// or, after one whole batch, empty (it has 512). Neither reply of one
    /// node ends the check while another node is there to be asked.
    #[test]
    fn a_node_that_is_behind_does_not_end_the_check_from_genesis() -> TestResult {
        use super::prefetch::tests::Node;
        let net = Net::Automated;
        let headers = fly_chain_state::testkit::Source::thin(530).headers();
        let whole = Node::whole_batches(&headers)?;
        let mut ended_early = Vec::new();
        for (reply, held, asked_from) in [("a short reply", 100usize, vec![0u64]), ("an empty reply", 512, vec![0, 512])] {
            let behind = Node::whole_batches(headers.get(..=held).checked()?)?;
            let dir = Temp::new("genesis-behind");
            let view = Arc::new(Mutex::new(View::default()));
            let stop = AtomicBool::new(false);
            let peers = [behind.addr.to_string(), whole.addr.to_string()];
            let handoff = prepare(net, &dir.0, &peers, &crate::net::Route::Native, &view, &stop, Default::default()).checked()?;
            let end = handoff.tail.back().checked()?.height;
            let point = fly_chain_headers::checkpoint::check(&handoff.record, net).checked()?.height();
            drop(handoff);
            let asked = behind.requested.lock().checked()?.clone();
            assert!(asked.starts_with(&asked_from), "{reply}: the node that is behind was asked from {asked:?}");
            if end != 530 {
                ended_early.push(format!("{reply} of the node with {held} headers of 530: checked to {end}, point {point}"));
            }
        }
        assert!(ended_early.is_empty(), "the check from genesis ended at {ended_early:?}");
        Ok(())
    }
}
