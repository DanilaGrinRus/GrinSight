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
// All of them together are charged to BUDGET.
const INLINE_LIMIT: usize = 8 * 1024;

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
    Inline(Box<[u8]>),
    Stored(File),
    AwaitingStorage(Vec<u8>),
}

struct Staged {
    receipt: BodyReceipt,
    body: BodyFile,
    checked: Instant,
}
type Completed = (u64, Result<Staged, Rejected>);

fn spool(dir: &Path, bytes: &[u8]) -> std::io::Result<File> {
    let mut file = tempfile::tempfile_in(dir)?;
    file.write_all(bytes)?;
    Ok(file)
}

/// Workers know nothing about wallet selections or mutable archive state.
/// Local storage failures are retryable and never penalize the sender.
fn check(job: Job, dir: &Path, inline_limit: usize) -> Completed {
    let height = job.header.height;
    let result = (|| {
        // A panic here would end the only thread that knows the block is being
        // checked, and it would never be asked for again.
        let receipt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            BodyReceipt::verify(&job.bytes, &job.header, job.previous)
        })).unwrap_or(Err(Rejected::Body))?;
        let body = if job.bytes.len() <= inline_limit {
            BodyFile::Inline(job.bytes.into_boxed_slice())
        } else {
            match spool(dir, &job.bytes) {
                Ok(file) => BodyFile::Stored(file),
                Err(_) => BodyFile::AwaitingStorage(job.bytes),
            }
        };
        Ok(Staged { receipt, body, checked: Instant::now() })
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
    fn start(dir: PathBuf, net: Net, wake: Option<Wake>, inline_limit: usize) -> Option<Self> {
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
                        grin_util::secp_static::init_verification_thread();
                        loop {
                            let job = jobs.lock().unwrap_or_else(|p| p.into_inner()).recv();
                            let Ok(job) = job else { break };
                            if cancel.load(Ordering::Acquire) {
                                break;
                            }
                            if output.send(check(job, dir, inline_limit)).is_err() {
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
    sent: Instant,
    header: BlockHeader,
    size: usize,
    staged: Option<Staged>,
    // A requested second answer may arrive while the first one is still
    // being checked. Keep it inside the same byte and request budgets.
    backup: Option<Reply>,
}

struct Reply {
    from: SocketAddr,
    sent: Instant,
    job: Job,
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
    inline_limit: usize,
    net: Net,
    schedule: Schedule<u64>,
    requested_hashes: BTreeMap<u64, [u8; 32]>,
    workers: Option<Workers>,
    wake: Option<Wake>,
    slots: BTreeMap<u64, Slot>,
    /// The tip for which everything that waits was last found on the chain.
    settled_on: Option<[u8; 32]>,
    bytes: usize,
    pub(crate) storage_trouble: bool,
    write_stalled: bool,
    last_storage_attempt: Option<Instant>,
}

impl BodyQueue {
    pub(crate) fn new(dir: &Path, net: Net) -> Self {
        Self {
            dir: dir.into(),
            inline_limit: INLINE_LIMIT,
            net,
            schedule: Schedule::counted(&crate::schedule::BLOCKS).with_gap(crate::node::BODY_GAP),
            requested_hashes: BTreeMap::new(),
            workers: None,
            wake: None,
            slots: BTreeMap::new(),
            settled_on: None,
            bytes: 0,
            storage_trouble: false,
            write_stalled: false,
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
            // A timeout still names a particular branch until retried or
            // evicted. A reorg must not carry the old failure to a new hash.
            self.schedule.pending(*height) || self.schedule.retrying(*height)
        });
    }

    pub(crate) fn expire_on(&mut self, now: Instant, chain: &HeaderChain) -> Vec<SocketAddr> {
        self.discard_stale_requests(chain);
        self.expire(now)
    }

    pub(crate) fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        if self.storage_trouble || self.write_stalled {
            return Vec::new();
        }
        // The earlier answer might still be waiting for CPU, disk or
        // a previous height. Release a late loser's quota without blame.
        self.schedule.expire_except(now, crate::schedule::SEGMENT_TIMEOUT, |height| self.slots.contains_key(height))
    }
    pub(crate) fn forget(&mut self, who: SocketAddr) {
        self.schedule.forget(who)
    }
    pub(crate) fn outstanding(&self, who: SocketAddr) -> usize {
        self.schedule.out_to(who)
    }
    pub(crate) fn in_flight(&self) -> usize {
        self.schedule.out()
    }
    pub(crate) fn renew_deadlines(&mut self, now: Instant) {
        self.schedule.restart_waits(now);
    }

    pub(crate) fn take_recovery(&mut self) -> Option<&'static str> {
        self.schedule.take_recovery()
    }

    fn remove(&mut self, height: u64) -> Option<Slot> {
        let slot = self.slots.remove(&height)?;
        self.bytes = self.bytes.saturating_sub(slot.size);
        if let Some(backup) = &slot.backup {
            self.bytes = self.bytes.saturating_sub(backup.job.bytes.len());
        }
        Some(slot)
    }

    // Only credit a body once the state under its verified header agrees.
    // The worker's timestamp excludes waiting behind an earlier height.
    pub(super) fn applied(&mut self, height: u64) {
        if let Some(slot) = self.remove(height) {
            if let Some(staged) = slot.staged {
                self.schedule.verified(slot.from, height, slot.sent, slot.size, staged.checked);
            }
        }
    }

    pub(super) fn rejected(&mut self, height: u64) -> Option<SocketAddr> {
        let slot = self.remove(height)?;
        self.schedule.invalid(slot.from, height, Instant::now());
        if let Some(backup) = slot.backup {
            // The previous reservation was released above. Reuse the same
            // verification path without sending another network request.
            self.submit(backup);
        }
        Some(slot.from)
    }

    pub(super) fn finish(&mut self, height: u64) {
        self.remove(height);
    }

    pub(super) fn set_write_stalled(&mut self, stalled: bool, now: Instant) {
        if self.write_stalled && !stalled {
            self.schedule.restart_waits(now);
        }
        self.write_stalled = stalled;
    }

    pub(super) fn write_stalled(&self) -> bool {
        self.write_stalled
    }

    pub(crate) fn discard_except(&mut self, chain: &HeaderChain, at: u64) {
        // Outstanding jobs retain their reservation until their worker finishes.
        // Compare the entire header again before a body is ever applied.
        // Thousands may wait: they are compared once for a tip, not at every look.
        let tip = chain.hash_at(chain.tip().height);
        let moved = tip.is_none() || self.settled_on != tip;
        let stale: Vec<_> = if moved {
            self.slots.iter()
                .filter(|(h, s)| s.staged.is_some() && (**h <= at || chain.hash_at(**h) != Some(fly_chain_headers::hash_bytes(&s.header))))
                .map(|(h, _)| *h).collect()
        } else {
            self.slots.range(..=at).filter(|(_, s)| s.staged.is_some()).map(|(h, _)| *h).collect()
        };
        self.settled_on = tip;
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
        self.schedule.restart_waits(now);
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
        if !self.storage_ready(now) || self.write_stalled {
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
                return Got::Unasked;
            }
        }
        if self.schedule.consume_duplicate(from, height) {
            return Got::Unasked;
        }
        let Some(sent) = self.schedule.take_reply(from, height) else {
            return if self.schedule.stray(from) { Got::Pushy } else { Got::Unasked };
        };
        if height <= at {
            return Got::Unasked;
        }
        let Some(header) = verified(chain, height) else {
            return Got::Unasked;
        };
        if block.header != header {
            self.schedule.invalid(from, height, Instant::now());
            return Got::Invalid(from);
        }
        let Some(previous) = height.checked_sub(1).and_then(|h| verified(chain, h)) else {
            return Got::Unasked;
        };
        let Ok(bytes) = ser::ser_vec(&block, ProtocolVersion::local()) else {
            self.schedule.invalid(from, height, Instant::now());
            return Got::Invalid(from);
        };
        let size = bytes.len();
        if (!self.slots.contains_key(&height) && u64::try_from(self.slots.len()).unwrap_or(u64::MAX) >= super::AHEAD)
            || !fits(self.bytes, size, height == at.saturating_add(1))
        {
            return Got::Unasked;
        }
        let reply = Reply { from, sent, job: Job { header, previous, bytes } };
        if let Some(slot) = self.slots.get_mut(&height) {
            if slot.header != reply.job.header || slot.backup.is_some() || slot.from == from {
                return Got::Unasked;
            }
            self.bytes = self.bytes.saturating_add(size);
            slot.backup = Some(reply);
            return Got::Taken;
        }
        self.submit(reply)
    }

    fn submit(&mut self, reply: Reply) -> Got {
        let Reply { from, sent, job } = reply;
        let size = job.bytes.len();
        let header = job.header.clone();
        let height = header.height;
        if self.workers.is_none() {
            self.workers = Workers::start(self.dir.clone(), self.net, self.wake.clone(), self.inline_limit);
        }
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
                sent,
                header,
                size,
                staged: None,
                backup: None,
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
                let from = self.rejected(height)?;
                Some((from, height, why))
            }
        }
    }

    /// More is ready than was taken: the owner is woken at once.
    pub(super) fn again(&self) {
        if let Some(wake) = &self.wake { wake.notify(); }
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
        let Some(Staged { body, receipt, .. }) = slot.staged.as_mut() else { return Ok(None) };
        if matches!(body, BodyFile::AwaitingStorage(_)) {
            return Ok(None);
        }
        let Some(header) = read(height)?.filter(|header| *header == slot.header) else {
            self.remove(height);
            return Ok(None);
        };
        // An unavailable file is not missing maturity context. Keep the
        // staged body and its reservation until both header reads succeed.
        let maturity = Maturity::try_at(height, read)?;
        let bytes = match body {
            BodyFile::Inline(bytes) => bytes.to_vec(),
            BodyFile::Stored(file) => {
                let mut bytes = vec![0; slot.size];
                if let Err(error) = file.rewind().and_then(|()| file.read_exact(&mut bytes)) {
                    if error.kind() == io::ErrorKind::UnexpectedEof {
                        self.remove(height);
                    }
                    return Err(error);
                }
                bytes
            }
            BodyFile::AwaitingStorage(_) => return Ok(None),
        };
        // Only the consumer knows when blocks.dat has accepted the body.
        Ok(Some(ReadyBody {
            from: slot.from,
            header,
            bytes,
            receipt: receipt.clone(),
            maturity,
        }))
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
            assert!(events.try_send(Event::CheckedBodies(Arc::default())).is_ok());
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
            workers.push((net, Workers::start(dir.path().to_owned(), net, None, INLINE_LIMIT).ok_or("worker pool")?));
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

    #[test]
    fn a_second_body_survives_an_invalid_first_answer_within_the_original_budget() -> Result<(), String> {
        use crate::follow::Follow;
        use fly_chain_headers::testkit::TestChain;
        use fly_chain_state::testkit::{Source, Temp};
        use std::time::Duration;

        let source = Source::thin(40);
        let dir = Temp::new("body-race");
        let headers = source.headers();
        let record = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        chain.offer(headers.get(15..).ok_or("headers")?, 2_000_000_000).map_err(|e| format!("{e:?}"))?;
        let mut follow = Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"))?;
        let (a, b) = (SocketAddr::from(([127, 0, 0, 1], 1)), SocketAddr::from(([127, 0, 0, 1], 2)));
        for (height, corrupt) in [(21u64, true), (22, false)] {
            let block = source.blocks.get(usize::try_from(height).map_err(|e| e.to_string())?).ok_or("block")?;
            let mut first = block.clone();
            if corrupt {
                let output = first.body.outputs.first_mut().ok_or("output")?;
                *output.proof.proof.get_mut(30).ok_or("proof")? ^= 1;
            }
            let now = Instant::now().checked_add(Duration::from_secs(height.saturating_mul(2))).ok_or("clock")?;
            let after = now.checked_add(Duration::from_secs(1)).ok_or("clock")?;
            let at = follow.header().height;
            let q = &mut follow.queue;
            assert_eq!(q.plan(now, &chain, &[a], at, 1).len(), 1);
            assert_eq!(q.plan(after, &chain, &[b], at, 1).len(), 1);
            assert_eq!(q.receive(a, first, &chain, at), Got::Taken);
            let one = q.bytes;
            assert_eq!(q.receive(b, block.clone(), &chain, at), Got::Taken);
            assert_eq!(q.bytes, one.saturating_mul(2));
            assert!(q.bytes <= BUDGET);
            if corrupt {
                assert!(matches!(q.wait_for(height, &chain), Some((peer, _, Rejected::Body)) if peer == a));
                assert_eq!(q.bytes, one);
            }
            assert!(q.wait_for(height, &chain).is_none());
            assert_eq!(q.in_flight(), 0);
            assert_eq!(follow.apply_ready(&chain), Got::Taken);
            assert_eq!(follow.header().height, height);
            assert_eq!(follow.queue.bytes, 0);
            assert_eq!(follow.queue.take_recovery(), corrupt.then_some("invalid"));
            assert_eq!(follow.apply_ready(&chain), Got::Taken);
            assert_eq!(follow.header().height, height);
        }
        Ok(())
    }

    #[test]
    fn unavailable_spool_is_retried_locally_without_a_second_download() -> Result<(), String> {
        use crate::schedule::SEGMENT_TIMEOUT;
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
        queue.inline_limit = 0; // Exercise the disk path with a tiny fixture.
        let peer = SocketAddr::from(([127, 0, 0, 1], 1000));
        let now = Instant::now();
        let asks = queue.plan(now, &chain, &[peer], 20, 4);
        assert_eq!(asks.first().map(|(_, h, _)| *h), Some(21));
        // Another three replies are in flight when the first write fails.
        for step in 1..=3 {
            let requests = queue.plan(now + crate::schedule::ASK_GAP * step, &chain, &[peer], 20, 4);
            assert_eq!(requests.first().map(|(_, h, _)| *h), Some(21 + u64::from(step)));
        }
        assert!(queue.expire_on(now + Duration::from_secs(1), &chain).is_empty());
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
        let past_timeout = now + SEGMENT_TIMEOUT + Duration::from_secs(2);
        assert!(queue.expire_on(past_timeout, &chain).is_empty());
        assert_eq!(queue.outstanding(peer), 3, "keep the outstanding requests during the local fault");
        std::fs::create_dir(&spool).map_err(|e| e.to_string())?;
        let recovered = past_timeout + Duration::from_secs(1);
        queue.plan(recovered, &chain, &[], 20, 4);
        assert!(queue.expire_on(recovered, &chain).is_empty());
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
            assert!(queue.plan(recovered + Duration::from_secs(1), &chain, &[peer], 20, 4).iter().all(|(_, height, _)| *height != 21));
        }
        let restored = queue.next(20, read).map_err(|e| e.to_string())?.ok_or("retained body")?;
        assert_eq!(restored.header.height, 21);
        assert!(matches!(restored.maturity, Maturity::KnownBelow(_)));
        assert_eq!(queue.bytes, reserved);
        queue.finish(restored.header.height);
        assert!(!queue.storage_trouble);
        assert_eq!(queue.bytes, 0);
        let deadline = recovered + SEGMENT_TIMEOUT;
        assert!(queue.expire_on(deadline, &chain).is_empty());
        // the three from before, and the next one: the block that waits took no place from it
        assert_eq!(queue.outstanding(peer), 4);
        assert_eq!(queue.expire_on(deadline + Duration::from_millis(1), &chain), vec![peer]);
        Ok(())
    }

    #[test]
    fn altered_inline_body_does_not_advance_the_journal() -> Result<(), String> {
        use crate::follow::Follow;
        use fly_chain_headers::testkit::TestChain;
        use fly_chain_state::testkit::{Source, Temp};

        let source = Source::thin(40);
        let dir = Temp::new("damaged-body-inline");
        let headers = source.headers();
        let record = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        chain.offer(headers.get(15..).ok_or("headers")?, 2_000_000_000).map_err(|e| format!("{e:?}"))?;
        let mut follow = Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"))?;
        let peer = SocketAddr::from(([127, 0, 0, 1], 1000));
        let mut now = Instant::now();
        let block = source.blocks.get(21).ok_or("block")?;
        for damage in [true, false] {
            assert_eq!(follow.plan(now, &chain, &[peer]).first().map(|a| a.1), Some(21));
            assert_eq!(follow.queue.receive(peer, block.clone(), &chain, 20), Got::Taken);
            assert!(follow.queue.wait_for(21, &chain).is_none());
            let staged = follow.queue.slots.get_mut(&21).and_then(|s| s.staged.as_mut()).ok_or("missing")?;
            let BodyFile::Inline(bytes) = &mut staged.body else { return Err("expected inline".into()) };
            assert_eq!(follow.queue.bytes, bytes.len());
            if damage {
                *bytes.last_mut().ok_or("empty body")? ^= 1;
            }
            assert_eq!(follow.apply_ready_at(now, &chain), Got::Taken);
            assert_eq!(follow.header().height, if damage { 20 } else { 21 });
            assert_eq!((follow.refused(), follow.queue.bytes), (None, 0));
            now += crate::state::STORAGE_RETRY + crate::schedule::ASK_GAP;
        }
        Ok(())
    }

    #[test]
    fn damaged_spool_is_downloaded_again_without_penalizing_its_sender() -> Result<(), String> {
        use crate::follow::Follow;
        use fly_chain_headers::testkit::TestChain;
        use fly_chain_state::testkit::{Source, Temp};

        let source = Source::thin(40);
        let dir = Temp::new("damaged-body-spool");
        let headers = source.headers();
        let record = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        chain.offer(headers.get(15..).ok_or("headers")?, 2_000_000_000).map_err(|e| format!("{e:?}"))?;
        let mut follow = Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"))?;
        let peer = SocketAddr::from(([127, 0, 0, 1], 1000));
        let mut now = Instant::now();
        let block = source.blocks.get(21).ok_or("body")?;
        follow.queue.inline_limit = 0;
        for truncate in [false, true] {
            assert_eq!(follow.plan(now, &chain, &[peer]).first().map(|a| a.1), Some(21));
            assert_eq!(follow.queue.receive(peer, block.clone(), &chain, 20), Got::Taken);
            assert!(follow.queue.wait_for(21, &chain).is_none());
            let staged = follow.queue.slots.get_mut(&21).and_then(|s| s.staged.as_mut()).ok_or("staged block")?;
            let BodyFile::Stored(file) = &mut staged.body else { return Err("missing spool".into()) };
            if truncate {
                file.set_len(0).map_err(|e| e.to_string())?;
            } else {
                file.rewind().map_err(|e| e.to_string())?;
                let mut byte = [0];
                file.read_exact(&mut byte).map_err(|e| e.to_string())?;
                byte[0] ^= 1;
                file.rewind().and_then(|()| file.write_all(&byte)).map_err(|e| e.to_string())?;
            }
            assert_eq!(follow.apply_ready_at(now, &chain), Got::Taken);
            assert_eq!((follow.header().height, follow.refused(), follow.queue.bytes), (20, None, 0));
            assert!(!follow.file_trouble());
            now += crate::state::STORAGE_RETRY + crate::schedule::ASK_GAP;
        }
        assert_eq!(follow.plan(now, &chain, &[peer]).first().map(|a| a.1), Some(21));
        assert_eq!(follow.queue.receive(peer, block.clone(), &chain, 20), Got::Taken);
        assert!(follow.queue.wait_for(21, &chain).is_none());
        assert_eq!(follow.apply_ready_at(now, &chain), Got::Taken);
        assert_eq!(follow.header().height, 21);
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
