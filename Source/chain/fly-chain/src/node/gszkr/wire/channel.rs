//! Session-wide admission, replay suppression and bounded, cancellable I/O.
use super::{invalid, Fingerprint, Offer, FILE, POLL};
use crate::schedule::quality::{Outcome, Quality};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::TcpStream,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

const UPLOAD_LIMIT: u64 = 64 * 1024 * 1024;
const RATE: u64 = 1024 * 1024;
const BURST: usize = 16 * 1024;
const REMEMBER: Duration = Duration::from_secs(300);
const MAX_RECENT: usize = 64;
/// A reply that cannot write a single byte for this long is given up.
const STALL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Session {
    received: AtomicU64,
    sent: AtomicU64,
    upload_budget_used: AtomicU64,
    open_replies: Mutex<OpenReplies>,
    downloads: AtomicUsize,
    connections: AtomicUsize,
    uploads: AtomicUsize,
    recent: Mutex<VecDeque<(Instant, Fingerprint)>>,
    // A separate, route-local and non-persistent history. Never feeds tip selection.
    delivery: Mutex<VecDeque<(String, Quality)>>,
}

/// Replies being written now and the part of the quota they have not used yet.
#[derive(Default)]
struct OpenReplies {
    bytes: u64,
    count: u64,
}

impl Session {
    fn open_replies(&self) -> MutexGuard<'_, OpenReplies> {
        self.open_replies.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The quota one reply holds. What was not sent is given back at the end.
struct Reservation<'a> {
    session: &'a Session,
    left: u64,
}

impl Reservation<'_> {
    /// Charges written bytes and tells how many replies share the rate.
    fn spend(&mut self, bytes: u64) -> u64 {
        let mut open = self.session.open_replies();
        self.session
            .upload_budget_used
            .fetch_add(bytes, Ordering::Relaxed);
        open.bytes = open.bytes.saturating_sub(bytes);
        self.left = self.left.saturating_sub(bytes);
        open.count
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut open = self.session.open_replies();
        open.bytes = open.bytes.saturating_sub(self.left);
        open.count = open.count.saturating_sub(1);
    }
}

/// One shared instance for the chain process, including across route changes.
#[derive(Default, Clone)]
pub(in crate::node::gszkr) struct Traffic(Arc<Session>);

pub(super) struct Slot<'a>(&'a AtomicUsize);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

fn acquire(count: &AtomicUsize, limit: usize) -> io::Result<Slot<'_>> {
    let mut observed = count.load(Ordering::Acquire);
    while observed < limit {
        match count.compare_exchange_weak(
            observed,
            observed.saturating_add(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(Slot(count)),
            Err(value) => observed = value,
        }
    }
    Err(io::Error::new(io::ErrorKind::WouldBlock, "GSZKR busy"))
}

impl Traffic {
    pub(in crate::node::gszkr) fn received(&self) -> u64 {
        self.0.received.load(Ordering::Relaxed)
    }

    pub(in crate::node::gszkr) fn sent(&self) -> u64 {
        self.0.sent.load(Ordering::Relaxed)
    }

    // Only counts bytes already sent: they never come back, so a refusal is
    // final and the listener may end on it.
    pub(super) fn allow_reply(&self, bytes: usize) -> io::Result<()> {
        let required = u64::try_from(bytes).map_err(|_| invalid("GSZKR reply size"))?;
        let used = self.0.upload_budget_used.load(Ordering::Relaxed);
        if required > UPLOAD_LIMIT.saturating_sub(used) {
            return Err(io::Error::other("GSZKR upload quota reached"));
        }
        Ok(())
    }

    // Several replies are written at once. Each takes its whole size from the
    // quota before its header is sent, so none of them is cut short by another.
    fn reserve(&self, bytes: usize) -> io::Result<Reservation<'_>> {
        let left = u64::try_from(bytes).map_err(|_| invalid("GSZKR reply size"))?;
        let mut open = self.0.open_replies();
        let used = self.0.upload_budget_used.load(Ordering::Relaxed);
        if left > UPLOAD_LIMIT.saturating_sub(used).saturating_sub(open.bytes) {
            return Err(io::Error::other("GSZKR upload quota reached"));
        }
        open.bytes = open.bytes.saturating_add(left);
        open.count = open.count.saturating_add(1);
        Ok(Reservation {
            session: &self.0,
            left,
        })
    }

    pub(super) fn acquire_download(&self) -> io::Result<Slot<'_>> {
        acquire(&self.0.downloads, 2)
    }

    // Dialling and the open socket count as one slot, even if a previous
    // round was cancelled while a native connect was still in the kernel.
    pub(super) fn connection(&self, stop: &AtomicBool, end: Instant) -> io::Result<Slot<'_>> {
        loop {
            check(stop, end)?;
            if let Ok(slot) = acquire(&self.0.connections, super::MAX_CONNECTIONS) {
                return Ok(slot);
            }
            thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
    }

    pub(super) fn acquire_upload(&self) -> io::Result<Slot<'_>> {
        acquire(&self.0.uploads, 1)
    }

    // Digest identity prevents an attacker changing height/work to force
    // repeated expensive proof verification of the same four byte strings.
    fn seen(&self, files: &Fingerprint, insert: bool) -> bool {
        let mut recent = self.0.recent.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|(time, _)| time.elapsed() < REMEMBER);
        if recent.iter().any(|(_, old)| old == files) {
            return true;
        }
        if insert {
            if recent.len() >= MAX_RECENT {
                recent.pop_front();
            }
            recent.push_back((Instant::now(), *files));
        }
        false
    }

    pub(in crate::node::gszkr) fn record(&self, endpoint: &str, result: Outcome) {
        let mut history = self.0.delivery.lock().unwrap_or_else(|e| e.into_inner());
        let index = history.iter().position(|(name, _)| name == endpoint);
        let mut row = index
            .and_then(|i| history.remove(i))
            .unwrap_or_else(|| (endpoint.to_owned(), Quality::default()));
        row.1.record(Instant::now(), result);
        if history.len() >= super::MAX_SOURCES {
            history.pop_front();
        }
        history.push_back(row);
    }

    pub(super) fn prioritize(&self, sources: &mut [&String]) {
        let history = self.0.delivery.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        sources.sort_by_key(|s| {
            history
                .iter()
                .find(|(name, _)| name == *s)
                .map(|(_, quality)| quality.rank(now))
                .unwrap_or_default()
        });
    }

    pub(in crate::node::gszkr) fn recent(&self, files: &Fingerprint) -> bool {
        self.seen(files, false)
    }

    pub(in crate::node::gszkr) fn remember(&self, files: &Fingerprint) {
        self.seen(files, true);
    }

    // Only for a verified pair the owner's own switch gave up before it was
    // applied: asking for it again is not a repeat forced from outside.
    pub(in crate::node::gszkr) fn forget(&self, offer: &Offer) {
        let mut recent = self.0.recent.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|(_, old)| !old.matches(offer));
    }
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "GSZKR deadline")
}

pub(super) fn deadline(span: Duration) -> io::Result<Instant> {
    Instant::now().checked_add(span).ok_or_else(timeout)
}

pub(super) fn check(stop: &AtomicBool, end: Instant) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        // read_exact retries Interrupted unconditionally.
        return Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "GSZKR stopped",
        ));
    }
    if Instant::now() >= end {
        return Err(timeout());
    }
    Ok(())
}

pub(super) struct Channel<'a> {
    pub(super) lan: Option<&'a crate::node::gszkr::server::Lan>,
    socket: TcpStream,
    pub(super) connection: Option<Slot<'a>>,
    stop: &'a AtomicBool,
    traffic: &'a Traffic,
    end: Instant,
}

impl<'a> Channel<'a> {
    pub(super) fn new(
        socket: TcpStream,
        stop: &'a AtomicBool,
        traffic: &'a Traffic,
        end: Instant,
    ) -> io::Result<Self> {
        check(stop, end)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            lan: None,
            socket,
            connection: None,
            stop,
            traffic,
            end,
        })
    }

    pub(super) fn eof(&mut self) -> io::Result<()> {
        if self.read(&mut [0])? != 0 {
            return Err(invalid("GSZKR trailing data"));
        }
        Ok(())
    }

    pub(super) fn send(&mut self, request: &[u8]) -> io::Result<()> {
        self.transmit(request, None)
    }

    pub(super) fn allow_complete(&self, bytes: usize) -> io::Result<()> {
        self.traffic.reserve(bytes).map(drop)
    }

    pub(super) fn reply(&mut self, header: &[u8], body: &[u8]) -> io::Result<()> {
        let traffic = self.traffic;
        let mut quota = traffic.reserve(header.len().saturating_add(body.len()))?;
        self.end = deadline(FILE)?;
        for chunk in header.chunks(BURST).chain(body.chunks(BURST)) {
            self.transmit(chunk, Some(&mut quota))?;
        }
        Ok(())
    }

    fn transmit(
        &mut self,
        mut bytes: &[u8],
        mut quota: Option<&mut Reservation<'_>>,
    ) -> io::Result<()> {
        let mut moved = Instant::now();
        while !bytes.is_empty() {
            if self.lan.is_some_and(|lan| !lan.alive()) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            check(self.stop, self.end)?;
            match self.socket.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    bytes = bytes.get(n..).ok_or_else(|| invalid("GSZKR write size"))?;
                    let count = u64::try_from(n).map_err(|_| invalid("GSZKR write count"))?;
                    self.traffic.0.sent.fetch_add(count, Ordering::Relaxed);
                    if let Some(quota) = quota.as_deref_mut() {
                        let sharing = quota.spend(count);
                        // Pace every successful write, including partial replies
                        // followed by a disconnect. At most one burst per sleep.
                        // The open replies divide the rate between them.
                        let nanos = count
                            .saturating_mul(1_000_000_000)
                            .saturating_mul(sharing)
                            .saturating_div(RATE);
                        thread::sleep(Duration::from_nanos(nanos));
                    }
                    moved = Instant::now();
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if quota.is_some() && moved.elapsed() >= STALL {
                        return Err(timeout());
                    }
                    thread::sleep(POLL);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn session_quota_never_starts_a_truncated_reply() -> io::Result<()> {
    let traffic = Traffic::default();
    let _slot = traffic.acquire_upload()?;
    traffic
        .0
        .upload_budget_used
        .store(UPLOAD_LIMIT.saturating_sub(1024), Ordering::Relaxed);
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let mut peer = TcpStream::connect(listener.local_addr()?)?;
    peer.set_read_timeout(Some(Duration::from_secs(2)))?;
    let stop = AtomicBool::new(false);
    let mut channel = Channel::new(listener.accept()?.0, &stop, &traffic, deadline(FILE)?)?;
    assert!(channel.reply(&[1], &[2; 1024]).is_err());
    assert_eq!(traffic.sent(), 0);
    assert!(traffic.clone().allow_reply(1024).is_ok());
    channel.reply(&[3], &[4; 1023])?;
    drop(channel);
    let mut data = Vec::new();
    peer.read_to_end(&mut data)?;
    assert_eq!(data.len(), 1024);
    assert_eq!(data.first(), Some(&3));
    assert_eq!(traffic.sent(), 1024);
    assert!(traffic.allow_reply(1).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn replies_written_at_once_never_promise_more_than_the_quota() -> io::Result<()> {
    let traffic = Traffic::default();
    traffic
        .0
        .upload_budget_used
        .store(UPLOAD_LIMIT.saturating_sub(1024), Ordering::Relaxed);
    let mut first = traffic.reserve(600)?;
    assert!(traffic.reserve(600).is_err());
    assert_eq!(first.spend(100), 1);
    let second = traffic.reserve(424)?;
    assert!(traffic.reserve(1).is_err());
    drop((first, second));
    // Only the 100 bytes that were sent are gone.
    assert!(traffic.reserve(925).is_err());
    assert!(traffic.reserve(924).is_ok());
    Ok(())
}

#[cfg(test)]
#[test]
fn a_reply_nobody_reads_ends_long_before_its_deadline() -> io::Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let _silent = TcpStream::connect(listener.local_addr()?)?;
    let mut socket = listener.accept()?.0;
    socket.set_nonblocking(true)?;
    // Fill both socket buffers, so the reply has nowhere to go.
    let mut full = Instant::now();
    while full.elapsed() < Duration::from_millis(300) {
        match socket.write(&[0; BURST]) {
            Ok(_) => full = Instant::now(),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(e) => return Err(e),
        }
    }
    let stop = AtomicBool::new(false);
    let traffic = Traffic::default();
    let mut channel = Channel::new(socket, &stop, &traffic, deadline(FILE)?)?;
    let began = Instant::now();
    let error = channel.reply(&[1], &[2; 4 * BURST]).err().map(|e| e.kind());
    assert_eq!(error, Some(io::ErrorKind::TimedOut));
    assert!(began.elapsed() < FILE / 2);
    Ok(())
}

// A4.12: once the session quota cannot carry the pair any more, the
// listener ends and the panel stops showing the pair as given out.
#[cfg(test)]
#[test]
fn a_listener_that_cannot_give_the_pair_out_any_more_ends() -> io::Result<()> {
    use crate::node::zerorisk::{VerifiedPair, RELEASE_HISTORY, RELEASE_RECEIPT};
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, 2_000_000_000)?;
    let range = include_bytes!("../../GrinSight-Mainnet-4149868.gsrpoint");
    let traffic = Traffic::default();
    // Enough for the catalog and each single file, insufficient for the set.
    let (m3, m5) = pair.export_bytes();
    let room = u64::try_from(m3.len().max(m5.len()).max(range.len()))
        .map_err(io::Error::other)?
        .saturating_add(1024);
    traffic
        .0
        .upload_budget_used
        .store(UPLOAD_LIMIT.saturating_sub(room), Ordering::Relaxed);
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let worker =
            scope.spawn(|| super::serve_scoped(listener, &pair, range, &stop, &traffic, None));
        let began = Instant::now();
        while !worker.is_finished() && began.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(20));
        }
        let ended = worker.is_finished();
        stop.store(true, Ordering::Release);
        let result = worker
            .join()
            .map_err(|_| io::Error::other("listener panicked"))?;
        assert!(
            ended,
            "the listener went on with a quota that cannot carry the pair"
        );
        assert!(result.is_err());
        Ok(())
    })
}

impl Read for Channel<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.lan.is_some_and(|lan| !lan.alive()) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            check(self.stop, self.end)?;
            match self.socket.read(bytes) {
                Ok(n) => {
                    let count = u64::try_from(n).map_err(|_| invalid("GSZKR read count"))?;
                    self.traffic.0.received.fetch_add(count, Ordering::Relaxed);
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
    }
}

#[test]
fn lan_expiry_interrupts_an_open_reply() -> io::Result<()> {
    use crate::node::gszkr::server::Lan;
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut receiver = TcpStream::connect(listener.local_addr()?)?;
    receiver.set_read_timeout(Some(Duration::from_secs(2)))?;
    let socket = listener.accept()?.0;
    let lease = Lan::new("192.168.1.8:50000".parse().unwrap());
    let halt = AtomicBool::new(false);
    let traffic = Traffic::default();
    thread::scope(|scope| -> io::Result<()> {
        let worker = scope.spawn(|| {
            let mut channel = Channel::new(socket, &halt, &traffic, deadline(FILE)?)?;
            channel.lan = Some(&lease);
            channel.reply(&[], &vec![1; 1024 * 1024])
        });
        receiver.read_exact(&mut [0; 1])?;
        lease.expire();
        let result = worker.join().unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
        assert!((1..1024 * 1024).contains(&traffic.sent()));
        Ok(())
    })
}
