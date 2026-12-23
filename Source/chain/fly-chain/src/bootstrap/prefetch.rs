//! Hints split a download into independent, bounded files. They never enter
//! the verifier, which reads finished ranges in height order like any peer batch.
use super::{peers::Pool, read_frame, write_frame};
use crate::greeting;
use crate::probe::{Session, Traffic, CONNECT_TIMEOUT};
use fly_chain_headers::{baked_point, checkpoint, hash_bytes, hints, Net, MAX_HEADER_LEN};
use grin_core::core::BlockHeader;
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const MAX_AHEAD: u64 = 200 << 20;
const DEFAULT_PEERS: usize = 4;
const MAX_PEERS: usize = 8;
const READY_WAIT: Duration = Duration::from_secs(27);
const POLL: Duration = Duration::from_millis(25);
// Allow reuse after the storage budget or an ordered check pauses dispatch.
// Release the address before a worker waiting for a free peer gives up.
const IDLE_LEASE: Duration = Duration::from_secs(5);
const BUSY_WAIT: Duration = Duration::from_secs(8);
const MAX_CANDIDATES_PER_RANGE: usize = 16;
const DIRECTORY: &str = "autonomous-prefetch";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Cursor {
    pub(super) height: u64,
    pub(super) hash: [u8; 32],
    pub(super) work: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Hint {
    height: u64,
    hash: [u8; 32],
}

impl From<Cursor> for Hint {
    fn from(cursor: Cursor) -> Self {
        Self {
            height: cursor.height,
            hash: cursor.hash,
        }
    }
}

impl From<&BlockHeader> for Hint {
    fn from(header: &BlockHeader) -> Self {
        Self {
            height: header.height,
            hash: hash_bytes(header),
        }
    }
}

#[derive(Clone, Copy)]
struct Span {
    from: Hint,
    to: Hint,
}

impl Span {
    fn reserve(self) -> u64 {
        let frame = u64::try_from(MAX_HEADER_LEN.saturating_add(2)).unwrap_or(u64::MAX);
        self.to
            .height
            .saturating_sub(self.from.height)
            .saturating_mul(frame)
    }
}

/// Heights and hashes from the hint file guide prefetch only.
/// Every downloaded header still requires verification.
fn baked_hints(net: Net) -> Option<Vec<Hint>> {
    let start = checkpoint::check(baked_point(net)?.record, net).ok()?;
    let end = Hint {
        height: start.height(),
        hash: start.hash(),
    };
    let mut hints: Vec<Hint> = hints::read(hints::baked(net)?)?
        .into_iter()
        .filter(|(height, _)| *height > 0 && *height < end.height)
        .map(|(height, hash)| Hint { height, hash })
        .collect();
    hints.push(end);
    Some(hints)
}

fn spans(start: Hint, mut hints: Vec<Hint>) -> VecDeque<Span> {
    hints.retain(|hint| hint.height > start.height);
    hints.sort_unstable_by_key(|hint| (hint.height, hint.hash));
    hints.dedup();
    let mut from = start;
    let mut spans = VecDeque::new();
    // Ambiguous height is not a useful hint. Skip it regardless of hash order.
    let mut hints = hints.into_iter().peekable();
    while let Some(to) = hints.next() {
        if hints.peek().is_some_and(|next| next.height == to.height) {
            while hints.peek().is_some_and(|next| next.height == to.height) {
                hints.next();
            }
            continue;
        }
        spans.push_back(Span { from, to });
        from = to;
    }
    spans
}

struct Quota {
    used: AtomicU64,
    limit: u64,
}

struct Permit {
    quota: Arc<Quota>,
    bytes: u64,
}

impl Quota {
    fn reserve(self: &Arc<Self>, bytes: u64) -> Option<Permit> {
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|&next| next <= self.limit)
            })
            .ok()?;
        Some(Permit {
            quota: Arc::clone(self),
            bytes,
        })
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.quota.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

enum Reply {
    Pending,
    Closed(Reader),
    Failed,
}

/// File lengths are not necessarily visible to Windows directory enumeration
/// until these delete-on-close, exclusively held handles are flushed or closed.
/// Count actual file writes, excluding data still resident in BufWriter.
struct SpoolFile {
    file: File,
    total: Arc<AtomicU64>,
    bytes: u64,
}

impl Read for SpoolFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for SpoolFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.file.write(buf)?;
        let bytes = u64::try_from(count).map_err(io::Error::other)?;
        self.total.fetch_add(bytes, Ordering::Relaxed);
        self.bytes = self.bytes.saturating_add(bytes);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for SpoolFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Drop for SpoolFile {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Reader {
    file: BufReader<SpoolFile>,
    at: Hint,
}

impl Reader {
    fn take(&mut self, cursor: Hint, end: Hint) -> Option<Vec<BlockHeader>> {
        while self.at.height < cursor.height {
            let (head, _) = read_frame(&mut self.file).ok()??;
            self.at = Hint::from(&head);
        }
        if self.at != cursor {
            return None;
        }
        let mut headers = Vec::with_capacity(super::MAX_BATCH);
        while self.at.height < end.height && headers.len() < super::MAX_BATCH {
            let (head, _) = read_frame(&mut self.file).ok()??;
            self.at = Hint::from(&head);
            headers.push(head);
        }
        (!headers.is_empty()).then_some(headers)
    }
}

struct Job {
    span: Span,
    progress: AtomicU64,
    canceled: AtomicBool,
    reply: Mutex<Reply>,
    // Hold the byte reservation through file disposal, including after the
    // caller times the job out: the worker may still be leaving its read.
    _permit: Permit,
}

struct Slot {
    span: Span,
    job: Option<Arc<Job>>,
    rejected: bool,
}

impl Slot {
    fn reject(&mut self) {
        self.rejected = true;
        if let Some(job) = self.job.take() {
            job.canceled.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Live {
    socket: Option<TcpStream>,
    /// The handshake is over: the peer can be asked.
    greeted: bool,
    height: Option<u64>,
}

struct Shared {
    dir: PathBuf,
    net: Net,
    cursor: Cursor,
    peers: Arc<Mutex<Pool>>,
    route: crate::net::Route,
    sockets: Mutex<HashMap<SocketAddr, Live>>,
    stop: AtomicBool,
    traffic: Arc<Traffic>,
    spool_bytes: Arc<AtomicU64>,
}

impl Shared {
    fn canceled(&self, job: &Job) -> bool {
        self.stop.load(Ordering::Relaxed) || job.canceled.load(Ordering::Relaxed)
    }

    fn connect(self: &Arc<Self>, tried: &mut Vec<SocketAddr>, job: &Job) -> Option<Connection> {
        let mut last_choice = Instant::now();
        while tried.len() < MAX_CANDIDATES_PER_RANGE && !self.canceled(job) {
            let candidates = lock(&self.peers)
                .candidates()
                .into_iter()
                .filter(|addr| !tried.contains(addr))
                .collect::<Vec<_>>();
            if candidates.is_empty() {
                return None;
            }
            let addr = {
                let mut live = lock(&self.sockets);
                let addr = candidates.into_iter().find(|a| !live.contains_key(a));
                if let Some(addr) = addr {
                    live.insert(addr, Live::default());
                }
                addr
            };
            let Some(addr) = addr else {
                if last_choice.elapsed() >= BUSY_WAIT {
                    return None;
                }
                thread::sleep(POLL);
                continue;
            };
            last_choice = Instant::now();
            tried.push(addr);
            let lease = Lease {
                shared: Arc::clone(self),
                addr,
            };
            let began = Instant::now();
            let canceled = || self.canceled(job);
            let Ok(socket) = self.route.connect_cancellable(&addr, CONNECT_TIMEOUT, Some(&canceled)) else {
                continue;
            };
            let Ok(cancel) = socket.try_clone() else {
                continue;
            };
            {
                // Before the handshake, so that pause() can end that as well.
                let mut live = lock(&self.sockets);
                if self.canceled(job) {
                    return None;
                }
                live.get_mut(&addr)?.socket = Some(cancel);
            }
            let Ok(mut session) = Session::handshake_on(
                socket,
                addr,
                self.net.genesis_hash(),
                self.cursor.work,
                self.cursor.height,
                began,
                greeting::WITHIN,
            ) else {
                continue;
            };
            session.set_traffic(Arc::clone(&self.traffic));
            let usable = {
                let mut live = lock(&self.sockets);
                if self.canceled(job) {
                    return None;
                }
                live.get_mut(&addr)?.greeted = true;
                live.values().filter(|entry| entry.greeted).count()
            };
            let discover = lock(&self.peers).begin_discovery(addr, usable);
            if discover {
                let Ok(Some(found)) = session.discover_candidates() else {
                    continue;
                };
                lock(&self.peers).add_referrals(found);
            }
            if session.request_height().is_err() {
                continue;
            }
            return Some(Connection {
                session,
                _lease: lease,
            });
        }
        None
    }
}

struct Lease {
    shared: Arc<Shared>,
    addr: SocketAddr,
}

impl Drop for Lease {
    fn drop(&mut self) {
        lock(&self.shared.sockets).remove(&self.addr);
    }
}

struct Connection {
    session: Session,
    _lease: Lease,
}

enum Attempt {
    Complete,
    Bad,
    Retry,
}

fn fetch_batches(
    shared: &Shared,
    job: &Job,
    connection: &mut Connection,
    file: &mut BufWriter<SpoolFile>,
    so_far: &mut Hint,
) -> std::io::Result<Attempt> {
    while !shared.canceled(job) {
        let Ok(Some(answer)) = connection.session.request_headers(&[so_far.hash]) else {
            return Ok(Attempt::Retry);
        };
        if let Some(height) = connection.session.advertised_height() {
            if let Some(entry) = lock(&shared.sockets).get_mut(&connection._lease.addr) {
                entry.height = Some(height);
            }
        }
        if answer.headers.is_empty() {
            return Ok(Attempt::Retry);
        }
        let count = answer.headers.len();
        for header in answer.headers {
            if shared.canceled(job) {
                return Ok(Attempt::Bad);
            }
            let token = Hint::from(&header);
            if Some(token.height) != so_far.height.checked_add(1)
                || header.prev_hash.as_bytes() != so_far.hash
            {
                return Ok(Attempt::Bad);
            }
            write_frame(file, &header)?;
            *so_far = token;
            if token.height == job.span.to.height {
                // Deliberately keep the endpoint gate separate from continuity.
                return Ok(if token.hash == job.span.to.hash {
                    Attempt::Complete
                } else {
                    Attempt::Bad
                });
            }
        }
        job.progress.store(so_far.height, Ordering::Relaxed);
        let leave = {
            let mut pool = lock(&shared.peers);
            // A sole source is slow, but there is no other to go to.
            pool.observe(connection._lease.addr, count, answer.took) && pool.candidates().len() > 1
        };
        if leave {
            return Ok(Attempt::Retry);
        }
    }
    Ok(Attempt::Bad)
}

fn spool(shared: &Shared) -> Option<BufWriter<SpoolFile>> {
    Some(BufWriter::new(SpoolFile {
        file: tempfile::tempfile_in(&shared.dir).ok()?,
        total: Arc::clone(&shared.spool_bytes),
        bytes: 0,
    }))
}

fn fetch(shared: &Arc<Shared>, job: &Job, connection: &mut Option<Connection>) -> Option<Reader> {
    let mut file = spool(shared)?;
    let mut at = job.span.from;
    let mut tried = Vec::new();
    while !shared.canceled(job) {
        if connection.is_none() {
            *connection = shared.connect(&mut tried, job);
        }
        let peer = connection.as_mut()?;
        if !tried.contains(&peer._lease.addr) {
            tried.push(peer._lease.addr);
        }
        match fetch_batches(shared, job, peer, &mut file, &mut at) {
            Ok(Attempt::Complete) => {
                file.flush().ok()?;
                let mut file = file.into_inner().ok()?;
                file.rewind().ok()?;
                return Some(Reader {
                    file: BufReader::new(file),
                    at: job.span.from,
                });
            }
            Ok(Attempt::Retry) => {
                *connection = None;
            }
            Ok(Attempt::Bad) => {
                // What was read does not lead to the hinted end. None of it
                // is kept: the range is asked again from its start, of a
                // node not yet tried for it. With no such node it fails.
                *connection = None;
                file = spool(shared)?;
                at = job.span.from;
            }
            Err(_) => {
                *connection = None;
                return None;
            }
        }
    }
    None
}

fn worker(shared: Arc<Shared>, jobs: Arc<Mutex<Receiver<Arc<Job>>>>) {
    shared.net.enter();
    let mut connection = None;
    let mut last = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        // Serialize only taking a job from the queue, never a connection or read.
        let job = lock(&jobs).recv_timeout(POLL);
        let job = match job {
            Ok(job) => job,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last.elapsed() >= IDLE_LEASE {
                    connection = None;
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let reply = fetch(&shared, &job, &mut connection).map_or(Reply::Failed, Reply::Closed);
        *lock(&job.reply) = reply;
        last = Instant::now();
    }
}

/// Owns only speculative files and connections. The caller owns the verified
/// snapshot and decides when to fall back or stop.
pub(super) struct Prefetch {
    shared: Arc<Shared>,
    slots: VecDeque<Slot>,
    jobs: Option<SyncSender<Arc<Job>>>,
    quota: Arc<Quota>,
    threads: Vec<thread::JoinHandle<()>>,
    max_peers: usize,
}

fn configured_peers() -> usize {
    std::env::var("GRINSIGHT_GENESIS_PREFETCH_PEERS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(DEFAULT_PEERS)
        .min(MAX_PEERS)
}

impl Prefetch {
    pub(super) fn mainnet(
        dir: &Path,
        net: Net,
        peers: Arc<Mutex<Pool>>,
        route: crate::net::Route,
        cursor: Cursor,
        traffic: Arc<Traffic>,
        spool_bytes: Arc<AtomicU64>,
    ) -> Option<Self> {
        let pending = spans(cursor.into(), baked_hints(net)?);
        let count = configured_peers();
        if pending.is_empty() || count == 0 {
            return None;
        }
        let dir = dir.join(DIRECTORY);
        std::fs::create_dir_all(&dir).ok()?;
        let shared = Shared {
            dir,
            net,
            cursor,
            peers,
            route,
            sockets: Mutex::default(),
            stop: AtomicBool::new(false),
            traffic,
            spool_bytes,
        };
        Self::new(shared, pending, count, MAX_AHEAD)
    }

    fn new(shared: Shared, pending: VecDeque<Span>, count: usize, limit: u64) -> Option<Self> {
        if count == 0 || pending.is_empty() {
            return None;
        }
        Some(Self {
            shared: Arc::new(shared),
            slots: pending
                .into_iter()
                .map(|span| Slot {
                    span,
                    job: None,
                    rejected: span.reserve() > limit,
                })
                .collect(),
            jobs: None,
            quota: Arc::new(Quota {
                used: AtomicU64::new(0),
                limit,
            }),
            threads: Vec::new(),
            max_peers: count.min(MAX_PEERS),
        })
    }

    fn launch(&mut self) {
        let (jobs, queue) = mpsc::sync_channel(self.max_peers);
        let workers = Arc::new(Mutex::new(queue));
        self.shared.stop.store(false, Ordering::Relaxed);
        for _ in 0..self.max_peers {
            let peers = Arc::clone(&self.shared);
            let queue = Arc::clone(&workers);
            if let Ok(thread) = thread::Builder::new()
                .name("genesis-prefetch".into())
                .spawn(move || worker(peers, queue))
            {
                self.threads.push(thread);
            }
        }
        self.jobs = (!self.threads.is_empty()).then_some(jobs);
    }

    fn fill(&mut self) {
        let Some(jobs) = self.jobs.as_ref() else {
            return;
        };
        // Completed ranges retain their place and byte reservation until
        // consumption. They do not occupy the worker queue.
        for slot in &mut self.slots {
            if slot
                .job
                .as_ref()
                .is_some_and(|job| matches!(*lock(&job.reply), Reply::Failed))
            {
                slot.reject();
            }
        }
        for slot in self
            .slots
            .iter_mut()
            .filter(|slot| !slot.rejected && slot.job.is_none())
        {
            // Reserve in height order so later ranges cannot starve the head.
            let Some(permit) = self.quota.reserve(slot.span.reserve()) else {
                return;
            };
            let job = Arc::new(Job {
                span: slot.span,
                progress: AtomicU64::new(slot.span.from.height),
                canceled: AtomicBool::new(false),
                reply: Mutex::new(Reply::Pending),
                _permit: permit,
            });
            if jobs.try_send(Arc::clone(&job)).is_err() {
                return;
            }
            slot.job = Some(job);
        }
    }

    pub(super) fn target_height(&self) -> Option<u64> {
        lock(&self.shared.sockets)
            .values()
            .filter_map(|peer| peer.height)
            .max()
    }

    /// The end of a rejected or unavailable head range, for sequential fallback.
    pub(super) fn fallback_until(&self) -> Option<u64> {
        self.slots.front().map(|slot| slot.span.to.height)
    }

    /// Notify the scheduler that normal validation rejected a staged batch.
    pub(super) fn reject(&mut self) {
        if let Some(slot) = self.slots.front_mut() {
            slot.reject();
        }
    }

    pub(super) fn next_batch(
        &mut self,
        cursor: Cursor,
        stop: &AtomicBool,
    ) -> Option<Vec<BlockHeader>> {
        self.slots.retain(|slot| {
            if cursor.height < slot.span.to.height {
                return true;
            }
            if let Some(job) = &slot.job {
                job.canceled.store(true, Ordering::Relaxed);
            }
            false
        });
        if self.slots.is_empty() {
            return None;
        }
        if self.jobs.is_none() {
            self.launch();
        }
        self.fill();
        let (job, end) = self
            .slots
            .front()
            .and_then(|slot| slot.job.as_ref().map(|job| (Arc::clone(job), slot.span.to)))?;
        let mut progress = job.progress.load(Ordering::Relaxed);
        let mut activity = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                self.reject();
                return None;
            }
            let ready = {
                let mut reply = lock(&job.reply);
                match &mut *reply {
                    Reply::Pending => None,
                    Reply::Closed(file) => Some(file.take(cursor.into(), end)),
                    Reply::Failed => Some(None),
                }
            };
            if let Some(result) = ready {
                if result.is_none() {
                    self.reject();
                }
                return result;
            }
            let latest = job.progress.load(Ordering::Relaxed);
            if latest > progress {
                progress = latest;
                activity = Instant::now();
            }
            if activity.elapsed() >= READY_WAIT {
                self.reject();
                return None;
            }
            self.fill();
            thread::sleep(POLL);
        }
    }

    /// Release every worker connection before the ordinary client connects.
    /// Completed future ranges survive and can be consumed after the gap.
    pub(super) fn pause(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for socket in lock(&self.shared.sockets)
            .values()
            .filter_map(|peer| peer.socket.as_ref())
        {
            greeting::hang_up(socket);
        }
        self.jobs.take();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        for slot in &mut self.slots {
            let keep = slot
                .job
                .as_ref()
                .is_some_and(|job| matches!(*lock(&job.reply), Reply::Closed(_)));
            if !keep {
                slot.job.take();
            }
        }
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.pause();
    }
}

#[cfg(test)]
pub(super) mod tests;
