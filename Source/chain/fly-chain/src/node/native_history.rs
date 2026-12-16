//! Opt-in full Mainnet replay. A live job belongs to one immutable pair and
//! archive. It never publishes chain selection or modifies a receipt.
//! A cache contains inputs for replay, never a persisted permission to spend.
mod headers;
mod kernels;
mod replay;
#[cfg(test)]
mod tests;

use super::{
    archive_height, historical_runs::TransferRun, kernel_history::Requests, zerorisk::VerifiedPair,
    Node,
};
use fly_chain_headers::{chain::sync_directory, hash_bytes, Net};
use grin_core::core::{hash::Hash, BlockHeader, Segment, TxKernel};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const ENROLL: &str = "native-policy-v1.txt";
const REQUIRED: &str = "native-required-v1";
const INDIVIDUAL: &str = "native-individual-v1.txt";

pub(super) fn cache(root: &Path) -> PathBuf {
    root.join("kernel-history-v1").join("native-main-v1")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Failure(&'static str);
type Result<T> = std::result::Result<T, Failure>;

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Failure {}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self("native_storage")
    }
}

fn atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing native cache directory"))?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    sync_directory(dir)
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Receipt,
    Native { individual: bool },
    Storage,
}

impl Policy {
    fn open(root: &Path) -> io::Result<Self> {
        let marker = root.join(REQUIRED);
        let already = exists(&marker)?;
        let request_individual = exists(&root.join(INDIVIDUAL))?;
        if !already && !request_individual && !exists(&root.join(ENROLL))? {
            return Ok(Self::Receipt);
        }
        if !already {
            fs::create_dir(&marker)?;
            sync_directory(root)?;
        }
        gpu_point::store::Store::check_directory(&marker)?;
        let strict = marker.join("individual");
        if request_individual && !exists(&strict)? {
            fs::create_dir(&strict)?;
            sync_directory(&marker)?;
        }
        let individual = exists(&strict)?;
        if individual {
            gpu_point::store::Store::check_directory(&strict)?;
        }
        Ok(Self::Native { individual })
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Status {
    pub(super) reason: &'static str,
    /// Admission by this gate alone. A receipt-only profile has no native
    /// requirement; the other admission gates still run.
    pub(super) ready: bool,
    required: bool,
    individual: bool,
    headers: Option<u64>,
    roots: Option<u64>,
    kernels: u64,
    failed_at: Option<u64>,
    m5: bool,
    height: Option<u64>,
    archive: Option<u64>,
    generation: Option<u64>,
    h_hash: Option<[u8; 32]>,
    a_hash: Option<[u8; 32]>,
    header_bytes: u64,
    segment_bytes: u64,
}

impl Status {
    fn waiting(policy: Policy) -> Self {
        let required = policy != Policy::Receipt;
        Self {
            required,
            individual: matches!(policy, Policy::Native { individual: true }),
            ready: !required,
            reason: match policy {
                Policy::Receipt => "native_not_requested",
                Policy::Native { .. } => "native_waiting_branch",
                Policy::Storage => "native_storage",
            },
            headers: None,
            roots: None,
            kernels: 0,
            failed_at: None,
            m5: false,
            height: None,
            archive: None,
            generation: None,
            h_hash: None,
            a_hash: None,
            header_bytes: 0,
            segment_bytes: 0,
        }
    }

    pub(super) fn report(self) -> Value {
        let hex = |v: [u8; 32]| v.iter().map(|b| format!("{b:02x}")).collect::<String>();
        json!({
            "required":self.required, "complete":self.required && self.ready, "reason":self.reason,
            "header_height":self.headers, "roots_height":self.roots, "kernels":self.kernels,
            "m5_compared":self.m5, "m5_height": self.height, "archive_height":self.archive,
            "m5_hash":self.h_hash.map(hex), "archive_hash":self.a_hash.map(hex),
            "generation":self.generation,
            "failed_at":self.failed_at, "individual_signatures":self.individual,
            "received_header_payload":self.header_bytes, "received_kernel_payload":self.segment_bytes
        })
    }
}

type Answer = Option<(SocketAddr, Vec<BlockHeader>)>;
type Blocks = Vec<(BlockHeader, Vec<TxKernel>)>;

enum Input {
    Retained(Vec<BlockHeader>),
    Transfer(Receiver<Answer>),
}

enum Need {
    Headers {
        first: u64,
        locator: Hash,
        avoid: Option<SocketAddr>,
        reply: SyncSender<Input>,
    },
    Sources {
        heights: Vec<u64>,
        reply: SyncSender<Vec<BlockHeader>>,
    },
    Segment {
        index: u64,
        last: u64,
        reply: SyncSender<Segment<TxKernel>>,
    },
    Blocks {
        first: u64,
        last: u64,
        reply: SyncSender<Result<Blocks>>,
    },
    Finished(Result<()>),
}

struct Work {
    root: PathBuf,
    target: kernels::Boundary,
    archive: BlockHeader,
    individual: bool,
    send: SyncSender<Need>,
    cancel: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
}

impl Work {
    fn poll(&self) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err(Failure("native_cancelled"))
        } else {
            Ok(())
        }
    }

    fn update(&self, update: impl FnOnce(&mut Status)) {
        update(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
    }

    fn reason(&self, reason: &'static str) {
        self.update(|s| s.reason = reason);
    }

    fn ask<T>(&self, build: impl FnOnce(SyncSender<T>) -> Need) -> Result<T> {
        self.poll()?;
        let (tx, rx) = mpsc::sync_channel(1);
        self.send
            .send(build(tx))
            .map_err(|_| Failure("native_cancelled"))?;
        self.wait(rx)
    }

    fn wait<T>(&self, rx: Receiver<T>) -> Result<T> {
        loop {
            self.poll()?;
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(Failure("native_cancelled")),
            }
        }
    }

    fn headers(
        &self,
        first: u64,
        locator: Hash,
        avoid: Option<SocketAddr>,
    ) -> Result<Option<(Option<SocketAddr>, Vec<BlockHeader>)>> {
        match self.ask(|reply| Need::Headers {
            first,
            locator,
            avoid,
            reply,
        })? {
            Input::Retained(rows) => Ok(Some((None, rows))),
            Input::Transfer(rx) => Ok(self.wait(rx)?.map(|(peer, rows)| {
                let bytes = rows
                    .iter()
                    .map(crate::schedule::payload_bytes)
                    .fold(0usize, usize::saturating_add);
                self.update(|s| {
                    s.header_bytes = s
                        .header_bytes
                        .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX))
                });
                (Some(peer), rows)
            })),
        }
    }
}

struct Job {
    pair: VerifiedPair,
    archive: BlockHeader,
    generation: u64,
    status: Arc<Mutex<Status>>,
    cancel: Arc<AtomicBool>,
    inbox: Receiver<Need>,
    pending: Option<Need>,
    ended: bool,
    retry: Option<Instant>,
    storage_pause: Option<Instant>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Job {
    fn start(
        root: &Path,
        pair: VerifiedPair,
        archive: BlockHeader,
        generation: u64,
        individual: bool,
    ) -> io::Result<Self> {
        let (send, inbox) = mpsc::sync_channel(1);
        let status = Arc::new(Mutex::new(Status {
            reason: "native_headers",
            height: Some(pair.header().height),
            archive: Some(archive.height),
            generation: Some(generation),
            h_hash: Some(hash_bytes(pair.header())),
            a_hash: Some(hash_bytes(&archive)),
            ..Status::waiting(Policy::Native { individual })
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let work = Work {
            root: cache(root),
            target: kernels::Boundary::from_pair(&pair).map_err(io::Error::other)?,
            archive: archive.clone(),
            individual,
            send,
            cancel: cancel.clone(),
            status: status.clone(),
        };
        thread::Builder::new()
            .name("native-history".into())
            .spawn(move || {
                let result = work.run();
                let _ = work.send.send(Need::Finished(result));
            })?;
        Ok(Self {
            pair,
            archive,
            generation,
            status,
            cancel,
            inbox,
            pending: None,
            ended: false,
            retry: None,
            storage_pause: None,
        })
    }

    fn matches(&self, pair: &VerifiedPair, archive: &BlockHeader, generation: u64) -> bool {
        // Receipt bytes are either immutable statics or shared Arc slices.
        // Retaining the original Arc excludes pointer reuse by another pair.
        let (m3, m5) = self.pair.export_bytes();
        let (active3, active5) = pair.export_bytes();
        self.generation == generation
            && self.archive == *archive
            && self.pair.header() == pair.header()
            && std::ptr::eq(m3, active3)
            && std::ptr::eq(m5, active5)
    }

    fn snapshot(&self) -> Status {
        *self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn finish(&mut self, result: Result<()>, now: Instant) {
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        let target = self.archive.height.max(self.pair.header().height);
        let end = if self.archive.height > self.pair.header().height {
            &self.archive
        } else {
            self.pair.header()
        };
        status.ready = false;
        self.ended = true;
        match result {
            Ok(())
                if status.headers == Some(target)
                    && status.roots == Some(target)
                    && status.m5
                    && kernels::leaves(end.kernel_mmr_size) == Ok(status.kernels) =>
            {
                status.ready = true;
                status.reason = "native_complete";
            }
            Ok(()) => status.reason = "native_incomplete",
            Err(Failure(why)) => {
                status.reason = why;
                if matches!(
                    why,
                    "native_storage"
                        | "native_cache_changed"
                        | "native_cancelled"
                        | "native_worker"
                ) {
                    self.retry = now.checked_add(Duration::from_secs(10));
                }
            }
        }
    }
}

pub(super) struct Native {
    policy: Policy,
    job: Option<Job>,
}

impl Native {
    pub(super) fn received(&mut self, bytes: usize, storage_error: bool) {
        let Some(job) = &mut self.job else {
            return;
        };
        let mut status = job.status.lock().unwrap_or_else(|e| e.into_inner());
        status.segment_bytes = status
            .segment_bytes
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        if storage_error {
            status.reason = "native_storage";
            job.storage_pause = Instant::now().checked_add(crate::state::STORAGE_RETRY);
        }
    }

    pub(super) fn new(root: &Path) -> Self {
        Self {
            policy: Policy::open(root).unwrap_or(Policy::Storage),
            job: None,
        }
    }
}

impl Node {
    fn native_inputs(&self) -> Option<(&VerifiedPair, &BlockHeader, u64)> {
        if self.chain.net() != Net::Main || self.chain.switch_pending() || !self.gpu_archive_bound()
        {
            return None;
        }
        let a = self.fetch.as_ref().filter(|f| f.complete())?.header();
        let pair = self.active_boundary()?;
        let h = pair.header();
        let follow = self.follow.as_ref()?;
        (follow.base() == a.height
            && follow.archive_tip().hash == hash_bytes(a)
            && follow.header().height >= h.height
            && follow.on_chain(&self.chain)
            && !follow.file_trouble()
            && self.m5_header(h.height).ok().flatten().as_ref() == Some(h)
            && self.m5_header(a.height).ok().flatten().as_ref() == Some(a))
        .then_some((pair, a, follow.generation()))
    }

    pub(super) fn native_status(&self) -> Status {
        let state = &self.history_kernels.native;
        if let Some(job) = &state.job {
            if self
                .native_inputs()
                .is_some_and(|(pair, archive, generation)| job.matches(pair, archive, generation))
            {
                return job.snapshot();
            }
        }
        Status::waiting(state.policy)
    }

    pub(super) fn tend_native_history(&mut self, now: Instant) {
        let Policy::Native { individual } = self.history_kernels.native.policy else {
            return;
        };
        let Some((pair, archive, generation)) = self
            .native_inputs()
            .map(|(pair, archive, generation)| (pair.clone(), archive.clone(), generation))
        else {
            self.history_kernels.native.job = None;
            self.history_kernels.native_requests.cancel();
            return;
        };
        let old = self.history_kernels.native.job.take();
        let mut job = match old {
            Some(job)
                if job.matches(&pair, &archive, generation)
                    && job.retry.is_none_or(|after| now < after) =>
            {
                job
            }
            _ => {
                self.history_kernels.native_requests.cancel();
                let Ok(job) = Job::start(&self.data_dir, pair, archive, generation, individual)
                else {
                    return;
                };
                job
            }
        };
        if !job.ended && job.storage_pause.is_none_or(|after| now >= after) {
            job.storage_pause = None;
            if job.pending.is_none() {
                match job.inbox.try_recv() {
                    Ok(need) => job.pending = Some(need),
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(_) => job.finish(Err(Failure("native_worker")), now),
                }
            }
            if let Some(need) = job.pending.take() {
                self.service_native(&mut job, need, now);
            }
        }
        self.history_kernels.native.job = Some(job);
    }

    fn service_native(&mut self, job: &mut Job, need: Need, now: Instant) {
        match need {
            Need::Finished(result) => {
                self.history_kernels.native_requests.cancel();
                job.finish(result, now);
            }
            Need::Headers {
                first,
                locator,
                avoid,
                reply,
            } => {
                // Prefer the retained selected chain where it is available.
                // The worker still applies every GenesisVerifier check.
                if first >= self.chain.start().height() {
                    let mut rows = Vec::new();
                    let end = job.archive.height.max(job.pair.header().height);
                    for height in (first..=end).take(128) {
                        let Ok(Some(h)) = self.chain.header_at(height) else {
                            break;
                        };
                        rows.push(h);
                    }
                    if rows.first().is_some_and(|row| row.prev_hash == locator) {
                        let _ = reply.try_send(Input::Retained(rows));
                        return;
                    }
                }
                if self.transfer_run.is_some() {
                    job.pending = Some(Need::Headers {
                        first,
                        locator,
                        avoid,
                        reply,
                    });
                    return;
                }
                let avoid = avoid
                    .filter(|peer| self.links.iter().any(|link| link.addr != *peer))
                    .into_iter()
                    .collect();
                let (tx, rx) = mpsc::sync_channel(1);
                if reply.try_send(Input::Transfer(rx)).is_ok() {
                    self.transfer_run = Some(TransferRun::native(locator, avoid, tx, now));
                }
            }
            Need::Sources { heights, reply } => {
                let headers = heights
                    .into_iter()
                    .filter_map(|height| self.m5_header(height).ok().flatten())
                    .collect();
                let _ = reply.try_send(headers);
            }
            Need::Segment { index, last, reply } => {
                let source = archive_height(self.chain.tip().height).max(job.archive.height);
                if let Ok(Some(header)) = self.m5_header(source) {
                    let requests = &mut self.history_kernels.native_requests;
                    if let Some(segment) = requests.read(&header, index) {
                        let _ = reply.try_send(segment);
                        return;
                    }
                    requests.ask(&header, index, last, now);
                }
                job.pending = Some(Need::Segment { index, last, reply });
            }
            Need::Blocks { first, last, reply } => {
                let result = (|| {
                    let follow = self.follow.as_mut().ok_or(Failure("native_branch"))?;
                    let mut blocks = Vec::new();
                    for height in (first..=last).take(32) {
                        let block = follow
                            .native_block(height)?
                            .ok_or(Failure("native_storage"))?;
                        blocks.push((block.header.clone(), block.kernels().to_vec()));
                    }
                    Ok(blocks)
                })();
                let _ = reply.try_send(result);
            }
        }
    }
}
