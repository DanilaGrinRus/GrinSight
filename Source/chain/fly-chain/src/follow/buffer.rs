//! Bounded, process-local staging of bodies for already verified headers.
use super::{asks, verified, Got};
use crate::{adapter::Event, schedule::Schedule};
use fly_chain_headers::{chain::HeaderChain, Net};
use fly_chain_state::{advance::{Maturity, Rejected}, blocks::BodyReceipt};
use grin_core::{
    core::{Block, BlockHeader},
    ser::{self, ProtocolVersion},
};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Instant;

/// All accepted work, including bodies still being verified, reserves bytes
/// against this limit. Leave room for the missing head of a full window.
const BUDGET: usize = 64 << 20;
const MAX_BODY: usize = 8 << 20;

fn fits(used: usize, added: usize, next: bool) -> bool {
    let limit = if next { BUDGET } else { BUDGET.saturating_sub(MAX_BODY) };
    added <= MAX_BODY && used.checked_add(added).is_some_and(|total| total <= limit)
}

struct Job {
    bytes: Vec<u8>,
    header: BlockHeader,
    previous: BlockHeader,
}
enum BodyFile {
    Stored(File),
    AwaitingStorage(Vec<u8>),
}

struct Staged {
    receipt: BodyReceipt,
    body: BodyFile,
}
type Completed = (u64, Result<Staged, Rejected>);

fn spool(dir: &Path, bytes: &[u8]) -> std::io::Result<File> {
    let mut file = tempfile::tempfile_in(dir)?;
    file.write_all(bytes)?;
    Ok(file)
}

/// Workers know nothing about wallet selections or mutable archive state.
/// Local storage failures are retryable and never penalize the sender.
fn check(job: Job, dir: &Path) -> Completed {
    let height = job.header.height;
    let result = (|| {
        let receipt = BodyReceipt::verify(&job.bytes, &job.header, job.previous)?;
        let body = match spool(dir, &job.bytes) {
            Ok(file) => BodyFile::Stored(file),
            Err(_) => BodyFile::AwaitingStorage(job.bytes),
        };
        Ok(Staged { receipt, body })
    })();
    (height, result)
}

#[derive(Clone)]
struct Wake {
    events: mpsc::SyncSender<Event>,
    queued: Arc<AtomicBool>,
}

impl Wake {
    fn new(events: mpsc::SyncSender<Event>) -> Self {
        Self {
            events,
            queued: Arc::new(AtomicBool::new(false)),
        }
    }

    fn notify(&self) {
        if self.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.events.try_send(Event::CheckedBodies(self.queued.clone())).is_err() {
            // A full inbox already wakes the owner, which drains completed bodies
            // during every housekeeping round. Future completions may notify again.
            self.queued.store(false, Ordering::Release);
        }
    }
}

struct Workers {
    input: Option<mpsc::Sender<Job>>,
    supervisor: Option<thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    done: mpsc::Receiver<Completed>,
}
impl Workers {
    fn start(dir: PathBuf, net: Net, wake: Option<Wake>) -> Option<Self> {
        let (input, jobs) = mpsc::channel::<Job>();
        let (output, done) = mpsc::channel();
        let jobs = Arc::new(Mutex::new(jobs));
        let maximum = if cfg!(target_os = "android") { 4 } else { 8 };
        let lanes = thread::available_parallelism().map_or(1, |n| n.get()).min(maximum);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stop);
        let supervisor = thread::Builder::new()
            .name("body-checks".into())
            .spawn(move || {
                thread::scope(|scope| {
                    let run = |jobs: &Mutex<mpsc::Receiver<Job>>, output: &mpsc::Sender<Completed>, dir: &Path| {
                        net.enter();
                        loop {
                            let job = jobs.lock().unwrap_or_else(|p| p.into_inner()).recv();
                            let Ok(job) = job else { break };
                            if cancel.load(Ordering::Acquire) {
                                break;
                            }
                            if output.send(check(job, dir)).is_err() {
                                break;
                            }
                            if let Some(wake) = &wake {
                                wake.notify();
                            }
                        }
                    };
                    for _ in 1..lanes {
                        let (jobs, output, dir) = (jobs.clone(), output.clone(), &dir);
                        // If a worker cannot be started, the coordinator still checks jobs.
                        let _ = thread::Builder::new().spawn_scoped(scope, move || run(&jobs, &output, dir));
                    }
                    run(&jobs, &output, &dir);
                })
            })
            .ok()?;
        Some(Self {
            input: Some(input),
            done,
            supervisor: Some(supervisor),
            stop,
        })
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        // Release old-archive files and reservations before opening the new pool.
        self.stop.store(true, Ordering::Release);
        self.input.take();
        if let Some(supervisor) = self.supervisor.take() {
            let _ = supervisor.join();
        }
    }
}

struct Slot {
    from: SocketAddr,
    header: BlockHeader,
    size: usize,
    staged: Option<Staged>,
}

pub(super) struct ReadyBody {
    pub(super) from: SocketAddr,
    pub(super) header: BlockHeader,
    pub(super) bytes: Vec<u8>,
    pub(super) receipt: BodyReceipt,
    pub(super) maturity: Maturity,
}

pub(crate) struct BodyQueue {
    dir: PathBuf,
    net: Net,
    schedule: Schedule<u64>,
    requested_hashes: BTreeMap<u64, [u8; 32]>,
    workers: Option<Workers>,
    wake: Option<Wake>,
    slots: BTreeMap<u64, Slot>,
    bytes: usize,
    pub(crate) storage_trouble: bool,
    last_storage_attempt: Option<Instant>,
}

impl BodyQueue {
    pub(crate) fn new(dir: &Path, net: Net) -> Self {
        Self {
            dir: dir.into(),
            net,
            schedule: Schedule::new(),
            requested_hashes: BTreeMap::new(),
            workers: None,
            wake: None,
            slots: BTreeMap::new(),
            bytes: 0,
            storage_trouble: false,
            last_storage_attempt: None,
        }
    }

    pub(crate) fn with_events(dir: &Path, net: Net, events: mpsc::SyncSender<Event>) -> Self {
        Self {
            wake: Some(Wake::new(events)),
            ..Self::new(dir, net)
        }
    }

    fn discard_stale_requests(&mut self, chain: &HeaderChain) {
        self.requested_hashes.retain(|height, hash| {
            if chain.hash_at(*height) != Some(*hash) {
                self.schedule.withdraw(|pending| pending == height);
                return false;
            }
            self.schedule.pending(*height)
        });
    }

    pub(crate) fn expire_on(&mut self, now: Instant, chain: &HeaderChain) -> Vec<SocketAddr> {
        self.discard_stale_requests(chain);
        self.expire(now)
    }

    pub(crate) fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        self.schedule.expire(now)
    }
    pub(crate) fn forget(&mut self, who: SocketAddr) {
        self.schedule.forget(who)
    }
    pub(crate) fn outstanding(&self, who: SocketAddr) -> usize {
        self.schedule.out_to(who)
    }

    fn remove(&mut self, height: u64) -> Option<Slot> {
        let slot = self.slots.remove(&height)?;
        self.bytes = self.bytes.saturating_sub(slot.size);
        Some(slot)
    }

    pub(crate) fn discard_except(&mut self, chain: &HeaderChain, at: u64) {
        // Outstanding jobs retain their reservation until their worker finishes.
        // Compare the entire header again before a body is ever applied.
        let stale: Vec<_> = self
            .slots
            .iter()
            .filter(|(h, s)| s.staged.is_some() && (**h <= at || chain.hash_at(**h) != Some(fly_chain_headers::hash_bytes(&s.header))))
            .map(|(h, _)| *h)
            .collect();
        for height in stale {
            self.remove(height);
        }
    }

    /// The verified bytes still occupy their original reservation. Retry the
    /// disk, even when all peers have disconnected, before requesting more.
    fn storage_ready(&mut self, now: Instant) -> bool {
        if !self.storage_trouble {
            return true;
        }
        if self
            .last_storage_attempt
            .is_some_and(|last| now.saturating_duration_since(last) < crate::state::STORAGE_RETRY)
        {
            return false;
        }
        self.last_storage_attempt = Some(now);
        for staged in self.slots.values_mut().filter_map(|slot| slot.staged.as_mut()) {
            if let BodyFile::AwaitingStorage(bytes) = &staged.body {
                let Ok(file) = spool(&self.dir, bytes) else {
                    return false;
                };
                staged.body = BodyFile::Stored(file);
            }
        }
        self.storage_trouble = false;
        true
    }

    pub(crate) fn plan(
        &mut self,
        now: Instant,
        chain: &HeaderChain,
        peers: &[SocketAddr],
        at: u64,
        capacity: u64,
    ) -> Vec<(SocketAddr, u64, [u8; 32])> {
        self.discard_except(chain, at);
        self.discard_stale_requests(chain);
        if !self.storage_ready(now) {
            return Vec::new();
        }
        let slots = &self.slots;
        let next = at.saturating_add(1);
        asks(
            &mut self.schedule,
            now,
            at,
            chain.tip().height,
            |h| slots.contains_key(&h) || (h != next && self.bytes >= BUDGET.saturating_sub(MAX_BODY)),
            peers,
            capacity,
        )
        .into_iter()
        .filter_map(|(addr, h)| {
            let hash = chain.hash_at(h)?;
            self.requested_hashes.insert(h, hash);
            Some((addr, h, hash))
        })
        .collect()
    }

    pub(crate) fn receive(&mut self, from: SocketAddr, block: Block, chain: &HeaderChain, at: u64) -> Got {
        let height = block.header.height;
        // A delayed answer from the old branch must neither close a new
        // request at the same height nor disqualify its honest source.
        if let Some(expected) = self.requested_hashes.get(&height) {
            if chain.hash_at(height) != Some(*expected) {
                self.schedule.withdraw(|pending| *pending == height);
                self.requested_hashes.remove(&height);
                return Got::Unasked;
            }
            if fly_chain_headers::hash_bytes(&block.header) != *expected {
                return if self.schedule.stray(from) { Got::Pushy } else { Got::Unasked };
            }
        }
        if !self.schedule.answered(from, height) {
            return if self.schedule.stray(from) { Got::Pushy } else { Got::Unasked };
        }
        if height <= at || self.slots.contains_key(&height) {
            return Got::Unasked;
        }
        let Some(header) = verified(chain, height) else {
            return Got::Unasked;
        };
        if block.header != header {
            return Got::Invalid(from);
        }
        let Some(previous) = height.checked_sub(1).and_then(|h| verified(chain, h)) else {
            return Got::Unasked;
        };
        let Ok(bytes) = ser::ser_vec(&block, ProtocolVersion::local()) else {
            return Got::Invalid(from);
        };
        let size = bytes.len();
        if u64::try_from(self.slots.len()).unwrap_or(u64::MAX) >= super::MAX_WINDOW
            || !fits(self.bytes, size, height == at.saturating_add(1))
        {
            return Got::Unasked;
        }
        if self.workers.is_none() {
            self.workers = Workers::start(self.dir.clone(), self.net, self.wake.clone());
        }
        let job = Job {
            header: header.clone(),
            previous,
            bytes,
        };
        if !self
            .workers
            .as_ref()
            .is_some_and(|pool| pool.input.as_ref().is_some_and(|input| input.send(job).is_ok()))
        {
            self.storage_trouble = true;
            return Got::Unasked;
        }
        self.bytes = self.bytes.saturating_add(size);
        self.slots.insert(
            height,
            Slot {
                from,
                header,
                size,
                staged: None,
            },
        );
        Got::Taken
    }

    fn completed(&mut self, item: Completed, chain: &HeaderChain) -> Option<(SocketAddr, u64, Rejected)> {
        let (height, result) = item;
        let slot = self.slots.get_mut(&height)?;
        if chain.hash_at(height) != Some(fly_chain_headers::hash_bytes(&slot.header)) {
            self.remove(height);
            return None;
        }
        match result {
            Ok(staged) => {
                if matches!(staged.body, BodyFile::AwaitingStorage(_)) {
                    self.storage_trouble = true;
                    self.last_storage_attempt.get_or_insert_with(Instant::now);
                }
                slot.staged = Some(staged);
                None
            }
            Err(why) => {
                let slot = self.remove(height)?;
                Some((slot.from, height, why))
            }
        }
    }

    pub(crate) fn poll(&mut self, chain: &HeaderChain) -> Vec<(SocketAddr, u64, Rejected)> {
        let mut refused = Vec::new();
        while let Some(item) = self.workers.as_ref().and_then(|pool| pool.done.try_recv().ok()) {
            refused.extend(self.completed(item, chain));
        }
        refused
    }

    pub(super) fn wait_for(&mut self, height: u64, chain: &HeaderChain) -> Option<(SocketAddr, u64, Rejected)> {
        while self.slots.get(&height).is_some_and(|s| s.staged.is_none()) {
            let item = self.workers.as_ref()?.done.recv().ok()?;
            if let Some(bad) = self.completed(item, chain) {
                return Some(bad);
            }
        }
        None
    }

    pub(super) fn next(&mut self, at: u64, read: impl Fn(u64) -> io::Result<Option<BlockHeader>>) -> io::Result<Option<ReadyBody>> {
        let Some(height) = at.checked_add(1) else { return Ok(None) };
        let Some(slot) = self.slots.get_mut(&height) else { return Ok(None) };
        let Some(Staged { body: BodyFile::Stored(file), .. }) = slot.staged.as_mut() else { return Ok(None) };
        let Some(header) = read(height)?.filter(|header| *header == slot.header) else {
            self.remove(height);
            return Ok(None);
        };
        // An unavailable file is not missing maturity context. Keep the
        // staged body and its reservation until both header reads succeed.
        let maturity = Maturity::try_at(height, read)?;
        let mut bytes = vec![0; slot.size];
        if let Err(error) = file.rewind().and_then(|()| file.read_exact(&mut bytes)) {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                self.remove(height);
            }
            return Err(error);
        }
        Ok(self.remove(height).and_then(|slot| slot.staged.map(|staged| ReadyBody {
            from: slot.from,
            header,
            bytes,
            receipt: staged.receipt,
            maturity,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completions_share_one_wakeup_and_a_full_inbox_does_not_block_workers() {
        let (events, inbox) = mpsc::sync_channel(2);
        let wake = Wake::new(events.clone());
        wake.notify();
        wake.notify();
        assert!(matches!(inbox.try_recv(), Ok(Event::CheckedBodies(_))));
        assert!(inbox.try_recv().is_err());
        wake.queued.store(false, Ordering::Release);
        for _ in 0..2 {
            assert!(events.try_send(Event::Heard { kernels: Vec::new() }).is_ok());
        }
        wake.notify();
        assert!(!wake.queued.load(Ordering::Acquire));
        assert!(inbox.try_recv().is_ok());
        assert!(inbox.try_recv().is_ok());
        wake.notify();
        assert!(matches!(inbox.try_recv(), Ok(Event::CheckedBodies(_))));
    }

    #[cfg(feature = "test-net")]
    #[test]
    fn body_workers_follow_nrd_rules_independently_per_network() -> Result<(), String> {
        use fly_chain_state::testkit::Source;
        use std::time::Duration;

        Net::Automated.enter();
        let mut source = Source::thin(18);
        source.grow_paying(4);
        let tx = Source::spend_paid_nrd(19, 10_000_000).ok_or("signed test transaction")?;
        let mut previous = source.blocks.last().ok_or("previous header")?.header.clone();
        source.mine_with(&[tx]);
        let mut body = source.blocks.last().ok_or("NRD block")?.clone();

        // The pool checks bodies under already verified headers. Frame this
        // fixture with the public networks' proof size for their decoders.
        use grin_core::core::hash::Hashed;
        use grin_core::{global, pow::Proof};
        Net::Test.enter();
        previous.pow.proof = Proof::zero(global::proofsize());
        body.header.pow.proof = Proof::zero(global::proofsize());
        *body.header.pow.proof.nonces.first_mut().ok_or("fixture proof nonce")? = 1;
        body.header.prev_hash = previous.hash();
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let bytes = ser::ser_vec(&body, ProtocolVersion::local()).map_err(|e| e.to_string())?;
        let mut workers = Vec::new();
        for net in [Net::Main, Net::Test] {
            workers.push((net, Workers::start(dir.path().to_owned(), net, None).ok_or("worker pool")?));
        }
        for (_, pool) in &workers {
            let job = Job { bytes: bytes.clone(), header: body.header.clone(), previous: previous.clone() };
            assert!(pool.input.as_ref().ok_or("worker input")?.send(job).is_ok());
        }
        for (net, pool) in workers {
            let (height, result) = pool.done.recv_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
            assert_eq!(height, body.header.height);
            match net {
                Net::Main => assert!(matches!(result, Err(Rejected::Body))),
                Net::Test => assert!(result.is_ok()),
                Net::Automated => return Err("unexpected fixture network".into()),
            }
        }
        Ok(())
    }

    #[cfg(feature = "test-net")]
    #[test]
    fn unavailable_spool_is_retried_locally_without_a_second_download() -> Result<(), String> {
        use fly_chain_headers::testkit::TestChain;
        use fly_chain_state::testkit::{Source, Temp};
        use std::time::Duration;

        let source = Source::thin(40);
        let dir = Temp::new("spool-io-failure");
        let headers = source.headers();
        let base = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &base).map_err(|e| format!("{e:?}"))?;
        chain
            .offer(headers.get(15..).ok_or("headers")?, 2_000_000_000)
            .map_err(|e| format!("{e:?}"))?;
        let spool = dir.0.join("temporarily-unavailable");
        let mut queue = BodyQueue::new(&spool, Net::Automated);
        let peer = SocketAddr::from(([127, 0, 0, 1], 1000));
        let now = Instant::now();
        let asks = queue.plan(now, &chain, &[peer], 20, 4);
        assert_eq!(asks.first().map(|(_, h, _)| *h), Some(21));
        let block = source.blocks.get(21).ok_or("body")?.clone();
        assert_eq!(queue.receive(peer, block, &chain, 20), Got::Taken);
        assert!(queue.wait_for(21, &chain).is_none());
        assert!(queue.storage_trouble);
        let read = |height| chain.header_at(height);
        assert!(queue.next(20, read).map_err(|e| e.to_string())?.is_none());
        assert!(
            queue.plan(now + Duration::from_secs(3), &chain, &[peer], 20, 4).is_empty(),
            "a local write failure must not trigger another network request"
        );
        std::fs::create_dir(&spool).map_err(|e| e.to_string())?;
        queue.plan(now + Duration::from_secs(6), &chain, &[], 20, 4);
        let reserved = queue.bytes;
        for unavailable in [18, 21] {
            let temporarily_unavailable = |height| {
                if height == unavailable {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                read(height)
            };
            assert!(matches!(queue.next(20, temporarily_unavailable), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
            assert_eq!(queue.bytes, reserved);
            assert!(queue.plan(now + Duration::from_secs(7), &chain, &[peer], 20, 4).iter().all(|(_, height, _)| *height != 21));
        }
        let restored = queue.next(20, read).map_err(|e| e.to_string())?.ok_or("retained body")?;
        assert_eq!(restored.header.height, 21);
        assert!(matches!(restored.maturity, Maturity::KnownBelow(_)));
        assert!(!queue.storage_trouble);
        assert_eq!(queue.bytes, 0);
        Ok(())
    }

    #[test]
    fn buffer_reserves_space_for_the_gap_and_never_exceeds_64_mib() {
        assert!(fits(BUDGET.saturating_sub(MAX_BODY), MAX_BODY, true));
        assert!(!fits(BUDGET, 1, true));
        assert!(!fits(BUDGET.saturating_sub(MAX_BODY), 1, false));
        assert!(!fits(usize::MAX, 2, true));
    }
}
