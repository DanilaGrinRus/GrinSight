//! GSZKR version 3: one connection, one request, one file.
//!
//! Request, 7 bytes: `GSZK 03 01 07`. Reply: `GSZK 03 01 87 | program 32 |
//! height 8 | hash 32 | work 8 | length 4 | SHA-256 32`, then the file and the
//! end of the stream. Numbers are big-endian.
//!
//! The description proves nothing. It only lets the wallet refuse or skip a
//! file before reading it, and must later agree with the verified receipt.
use crate::net::Route;
use base_point::IMAGE;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const REQUEST: [u8; 7] = *b"GSZK\x03\x01\x07";
const REPLY: [u8; 7] = *b"GSZK\x03\x01\x87";
const HEAD: usize = 123;
pub(super) const MAX_LENGTH: usize = 3 * 1024 * 1024;

/// One phase of an exchange as a whole, however slowly its bytes come.
#[derive(Clone, Copy)]
struct Limits {
    connect: Duration,
    head: Duration,
    file: Duration,
}
const LIMITS: Limits = Limits {
    connect: Duration::from_secs(10),
    head: Duration::from_secs(5),
    file: Duration::from_secs(25),
};
/// A Tor circuit takes longer to open and answers later.
const OVER_TOR: Limits = Limits {
    connect: Duration::from_secs(45),
    head: Duration::from_secs(20),
    file: Duration::from_secs(60),
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Offer {
    pub(super) height: u64,
    pub(super) hash: [u8; 32],
    pub(super) work: u64,
    pub(super) length: usize,
    pub(super) sha256: [u8; 32],
}

/// Why nothing came of a request.
#[derive(Debug)]
pub(super) enum Fault {
    /// Cut off, silent or unreachable: worth another try soon.
    Broken(io::Error),
    /// Answered with something that is not a point for this wallet.
    Refused(&'static str),
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        Self::Broken(error)
    }
}

impl Offer {
    fn read(head: &[u8; HEAD]) -> Result<Self, Fault> {
        let mut rest = head.as_slice();
        let mut take = |len: usize| {
            let (part, tail) = rest.split_at_checked(len).unwrap_or_default();
            rest = tail;
            part
        };
        if take(REPLY.len()) != REPLY {
            return Err(Fault::Refused("reply"));
        }
        if take(32) != IMAGE {
            return Err(Fault::Refused("program"));
        }
        let number = |bytes: &[u8]| bytes.iter().fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
        let array = |bytes: &[u8]| <[u8; 32]>::try_from(bytes).map_err(|_| Fault::Refused("reply"));
        let offer = Self {
            height: number(take(8)),
            hash: array(take(32))?,
            work: number(take(8)),
            length: usize::try_from(number(take(4))).map_err(|_| Fault::Refused("length"))?,
            sha256: array(take(32))?,
        };
        if offer.length == 0 || offer.length > MAX_LENGTH {
            return Err(Fault::Refused("length"));
        }
        Ok(offer)
    }

    fn write(&self) -> io::Result<Vec<u8>> {
        let length = u32::try_from(self.length).map_err(|_| io::ErrorKind::InvalidInput)?;
        Ok([REPLY.as_slice(), &IMAGE, &self.height.to_be_bytes(), &self.hash, &self.work.to_be_bytes(),
            &length.to_be_bytes(), &self.sha256].concat())
    }
}

/// The one source the owner named: an address of this device, of the home
/// network or of the internet, or a public name. Port 1024 or higher. Where a
/// point came from proves nothing, so any source is as good as another.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Source(String);

impl Source {
    pub(super) fn read(text: &str) -> Option<Self> {
        let text = text.to_ascii_lowercase();
        let fits = match text.parse::<SocketAddr>() {
            Ok(addr) => one_address(addr) && addr.to_string() == text,
            Err(_) => text.rsplit_once(':').is_some_and(|(name, port)| {
                public_name(name) && port.parse::<u16>().is_ok_and(|number| number >= 1024 && number.to_string() == port)
            }),
        };
        fits.then_some(Self(text))
    }

    pub(super) fn text(&self) -> &str {
        &self.0
    }

    /// An address of this device or of the home network, over Tor.
    fn out_of_reach(&self, route: &Route) -> bool {
        self.0.parse::<SocketAddr>().is_ok_and(|addr| !route.allowed(addr.ip()))
    }

    /// A name is looked up anew each time and leads to public addresses only.
    fn connect(&self, route: &Route, within: Duration, stop: &AtomicBool) -> io::Result<TcpStream> {
        let mut found = route.lookup(&self.0, None);
        if self.0.parse::<SocketAddr>().is_err() {
            found.retain(|addr| crate::bulk_peers::permitted(*addr, false));
        }
        let until = after(within)?;
        let mut failed = io::Error::from(io::ErrorKind::NotFound);
        for (addr, waiting) in found.iter().zip((1..=u32::try_from(found.len()).unwrap_or(u32::MAX)).rev()) {
            if stop.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            // a silent address leaves time for the ones after it
            let share = until.saturating_duration_since(Instant::now()).checked_div(waiting).unwrap_or_default();
            match route.connect_cancellable(addr, share, Some(&|| stop.load(Ordering::Relaxed))) {
                Ok(stream) => return Ok(stream),
                Err(error) => failed = error,
            }
        }
        Err(failed)
    }
}

fn one_address(addr: SocketAddr) -> bool {
    let ip = addr.ip();
    addr.port() >= 1024 && ip == ip.to_canonical() && !ip.is_unspecified() && !ip.is_multicast()
        && match addr {
            SocketAddr::V4(v4) => !v4.ip().is_broadcast(),
            SocketAddr::V6(v6) => v6.scope_id() == 0,
        }
}

fn public_name(name: &str) -> bool {
    let label = |part: &str| {
        (1..=63).contains(&part.len()) && !part.starts_with('-') && !part.ends_with('-')
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    name.len() <= 253 && name.contains('.') && name.split('.').all(label)
        && last != "onion" && last.bytes().any(|byte| byte.is_ascii_alphabetic())
}

fn left(until: Instant, stop: &AtomicBool) -> io::Result<Duration> {
    if stop.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    // short waits, so that a changed setting is noticed
    Ok(left.min(Duration::from_millis(200)))
}

fn waits(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

/// Reads until `into` is full or the stream ends; returns how much came.
fn read_some(from: &mut TcpStream, into: &mut [u8], until: Instant, stop: &AtomicBool) -> io::Result<usize> {
    let mut done = 0;
    while let Some(rest) = into.get_mut(done..).filter(|rest| !rest.is_empty()) {
        from.set_read_timeout(Some(left(until, stop)?))?;
        match from.read(rest) {
            Ok(0) => break,
            Ok(read) => done = done.saturating_add(read),
            Err(error) if waits(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(done)
}

const CHUNK: usize = 16 * 1024;

/// In small pieces on a socket that never blocks: after a send that timed out
/// Windows does not say how much of it is gone. `pace` shares the way out
/// between all guests.
fn write_all(to: &mut TcpStream, mut bytes: &[u8], until: Instant, stop: &AtomicBool, pace: Option<&Pace>) -> io::Result<usize> {
    let whole = bytes.len();
    to.set_nonblocking(true)?;
    while !bytes.is_empty() {
        let piece = bytes.get(..CHUNK).unwrap_or(bytes);
        if let Some(pace) = pace {
            let turn = pace.turn(piece.len());
            while Instant::now() < turn {
                thread::sleep(left(until, stop)?.min(turn.saturating_duration_since(Instant::now())));
            }
        }
        let mut rest = piece;
        while !rest.is_empty() {
            let left = left(until, stop)?;
            match to.write(rest) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(sent) => rest = rest.get(sent..).unwrap_or_default(),
                Err(error) if waits(&error) => thread::sleep(left.min(Duration::from_millis(5))),
                Err(error) => return Err(error),
            }
        }
        bytes = bytes.get(piece.len()..).unwrap_or_default();
    }
    to.set_nonblocking(false)?;
    Ok(whole)
}

/// All guests together get so many bytes a second.
struct Pace(Mutex<Instant>);

impl Pace {
    const RATE: u64 = 1024 * 1024;

    fn turn(&self, bytes: usize) -> Instant {
        let mut next = lock(&self.0);
        let turn = Instant::now().max(*next);
        let takes = Duration::from_micros((bytes as u64).saturating_mul(1_000_000) / Self::RATE);
        *next = turn.checked_add(takes).unwrap_or(turn);
        turn
    }
}

fn after(wait: Duration) -> io::Result<Instant> {
    Instant::now().checked_add(wait).ok_or_else(|| io::ErrorKind::TimedOut.into())
}

enum Received {
    /// The file is not wanted: then it is not read at all.
    Skipped(Offer),
    File(Offer, Vec<u8>),
}

fn fetch(
    from: &Source,
    route: &Route,
    wanted: impl Fn(&Offer) -> bool,
    limits: Limits,
    received: &AtomicU64,
    stop: &AtomicBool,
) -> Result<Received, Fault> {
    let mut stream = from.connect(route, limits.connect, stop)?;
    let until = after(limits.head)?;
    write_all(&mut stream, &REQUEST, until, stop, None)?;
    let mut head = [0; HEAD];
    let got = read_some(&mut stream, &mut head, until, stop)?;
    received.fetch_add(got as u64, Ordering::Relaxed);
    if got != HEAD {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    let offer = Offer::read(&head)?;
    if !wanted(&offer) {
        return Ok(Received::Skipped(offer));
    }
    // one byte of room more: it must stay empty
    let mut file = vec![0; offer.length.saturating_add(1)];
    let got = read_some(&mut stream, &mut file, after(limits.file)?, stop)?;
    received.fetch_add(got as u64, Ordering::Relaxed);
    if got > offer.length {
        return Err(Fault::Refused("trailing"));
    }
    if got < offer.length {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    file.truncate(offer.length);
    if Sha256::digest(&file).as_slice() != offer.sha256 {
        return Err(Fault::Refused("sha256"));
    }
    Ok(Received::File(offer, file))
}

/// What the node has to do after a look at the client.
pub(super) enum News {
    Nothing,
    /// A whole file, still to be verified. Answer with [`Client::judged`].
    File(Offer, Vec<u8>),
}

const HOUR_PART: Duration = Duration::from_secs(600);
const RETRY: [Duration; 3] = [Duration::from_secs(10), Duration::from_secs(60), HOUR_PART];
const REFUSED: usize = 32;
/// What the wallet's own chain says of a file changes with that chain: after a
/// short fork the same file can be the right one. It is looked at again.
const OF_THE_CHAIN: [&str; 2] = ["point_other_branch", "point_not_better"];
const CHAIN_VERDICT: Duration = Duration::from_secs(3600);
/// A source that only sends what is refused is asked ever more seldom.
const LONGEST: Duration = Duration::from_secs(24 * 3600);

/// Asks the named source from time to time. Without one it does nothing.
#[derive(Default)]
pub(super) struct Client {
    source: Option<Source>,
    job: Option<(Receiver<Result<Received, Fault>>, Arc<AtomicBool>)>,
    next: Option<Instant>,
    broken: usize,
    /// Refusals in a row.
    wrong: u32,
    /// With the time of the verdict.
    refused: Vec<([u8; 32], &'static str, Instant)>,
    /// The file last refused for the chain the wallet stood on.
    waiting: Option<[u8; 32]>,
    received: Arc<AtomicU64>,
    pub(super) phase: &'static str,
}

impl Client {
    /// Another source, or none, ends what is under way at once.
    pub(super) fn set(&mut self, source: Option<Source>) {
        if self.source == source {
            return;
        }
        self.cancel();
        self.phase = if source.is_some() { "asking" } else { "" };
        self.source = source;
        self.next = None;
        self.broken = 0;
        self.wrong = 0;
    }

    pub(super) fn source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    pub(super) fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    fn cancel(&mut self) {
        if let Some((_, stop)) = self.job.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    fn refusal(&mut self, now: Instant) {
        let wait = HOUR_PART.saturating_mul(1 << self.wrong.min(8)).min(LONGEST);
        self.wrong = self.wrong.saturating_add(1);
        self.pause(now, wait);
    }

    fn pause(&mut self, now: Instant, wait: Duration) {
        self.next = now.checked_add(wait);
    }

    /// `work` of the point in force, `held` the files that are here already.
    pub(super) fn tick(&mut self, route: &Route, now: Instant, work: Option<u64>, held: Vec<[u8; 32]>) -> News {
        let Some(source) = self.source.clone() else { return News::Nothing };
        if let Some((inbox, _)) = &self.job {
            let result = match inbox.try_recv() {
                Err(TryRecvError::Empty) => return News::Nothing,
                Err(TryRecvError::Disconnected) => Err(io::Error::from(io::ErrorKind::Interrupted).into()),
                Ok(result) => result,
            };
            self.job = None;
            match result {
                Ok(Received::File(offer, file)) => {
                    self.broken = 0;
                    self.phase = "checking";
                    self.pause(now, HOUR_PART);
                    return News::File(offer, file);
                }
                Ok(Received::Skipped(offer)) => {
                    self.broken = 0;
                    let before = self.refused.iter().find(|(digest, ..)| *digest == offer.sha256);
                    self.phase = match before {
                        Some((_, why, _)) => why,
                        None if work.is_none_or(|had| offer.work > had) => "held",
                        None => "nothing_new",
                    };
                    self.pause(now, HOUR_PART);
                }
                Err(Fault::Refused(why)) => {
                    fly_debug_log::dlog!(Chain, Info, "the source of points answered wrongly: {why}");
                    self.broken = 0;
                    self.phase = "refused";
                    self.refusal(now);
                }
                Err(Fault::Broken(why)) => {
                    fly_debug_log::dlog!(Chain, Info, "no answer from the source of points: {}", why.kind());
                    let wait = RETRY.get(self.broken).copied().unwrap_or(HOUR_PART);
                    self.broken = self.broken.saturating_add(1);
                    self.phase = "broken";
                    self.pause(now, wait);
                }
            }
            return News::Nothing;
        }
        if source.out_of_reach(route) {
            self.phase = "home_over_tor";
            return News::Nothing;
        }
        if self.next.is_some_and(|next| now < next) || route.peer_wait().is_some() {
            return News::Nothing;
        }
        self.refused.retain(|(_, why, at)| !OF_THE_CHAIN.contains(why) || now.saturating_duration_since(*at) < CHAIN_VERDICT);
        let refused = self.refused.clone();
        let wanted = move |offer: &Offer| {
            work.is_none_or(|had| offer.work > had) && !held.contains(&offer.sha256) && !refused.iter().any(|(digest, ..)| *digest == offer.sha256)
        };
        let (send, inbox) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let (halt, received, route) = (stop.clone(), self.received.clone(), route.clone());
        let started = thread::Builder::new().name("point-fetch".into()).spawn(move || {
            let _ = send.send(fetch(&source, &route, wanted, if route.is_tor() { OVER_TOR } else { LIMITS }, &received, &halt));
        });
        if started.is_ok() {
            self.phase = "asking";
            self.job = Some((inbox, stop));
        } else {
            self.pause(now, HOUR_PART);
        }
        News::Nothing
    }

    /// The verdict on a file, and whether it is final: such a file is not read
    /// a second time.
    pub(super) fn judged(&mut self, sha256: [u8; 32], verdict: &'static str, refused: bool, now: Instant) {
        self.phase = verdict;
        if !refused {
            self.wrong = 0;
            return;
        }
        // The same good file, looked at again after a while, is no new fault
        // of its source.
        if OF_THE_CHAIN.contains(&verdict) && self.waiting.replace(sha256) == Some(sha256) {
            self.pause(now, HOUR_PART);
        } else {
            self.refusal(now);
        }
        self.refused.push((sha256, verdict, now));
        if self.refused.len() > REFUSED {
            self.refused.remove(0);
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.cancel();
    }
}

const CONNECTIONS: usize = 4;
const PER_ADDRESS: usize = 2;
const ASK: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(20);

/// A point as it is given out.
pub(super) struct Served {
    offer: Vec<u8>,
    file: Vec<u8>,
}

impl Served {
    pub(super) fn new(height: u64, hash: [u8; 32], work: u64, file: Vec<u8>) -> io::Result<Self> {
        if file.is_empty() || file.len() > MAX_LENGTH {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let offer = Offer { height, hash, work, length: file.len(), sha256: Sha256::digest(&file).into() };
        Ok(Self { offer: offer.write()?, file })
    }
}

type Allowed = fn(SocketAddr, SocketAddr) -> bool;

struct Desk {
    point: Mutex<Option<Arc<Served>>>,
    guests: Mutex<HashMap<IpAddr, usize>>,
    pace: Pace,
    sent: AtomicU64,
    stop: AtomicBool,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Gives out the point in force and nothing else.
pub(super) struct Server {
    desk: Arc<Desk>,
    addr: SocketAddr,
    worker: Option<JoinHandle<()>>,
}

impl Server {
    pub(super) fn open(addr: SocketAddr, allowed: Allowed) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let desk = Arc::new(Desk {
            point: Mutex::new(None),
            guests: Mutex::new(HashMap::new()),
            pace: Pace(Mutex::new(Instant::now())),
            sent: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let shared = desk.clone();
        let worker = thread::Builder::new().name("point-share".into()).spawn(move || receive(&listener, addr, &shared, allowed))?;
        Ok(Self { desk, addr, worker: Some(worker) })
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.addr
    }

    /// `None` stops giving out: replies already begun end with the old file.
    pub(super) fn put(&self, point: Option<Served>) {
        *lock(&self.desk.point) = point.map(Arc::new);
    }

    pub(super) fn sent(&self) -> u64 {
        self.desk.sent.load(Ordering::Relaxed)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.desk.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn receive(listener: &TcpListener, own: SocketAddr, desk: &Arc<Desk>, allowed: Allowed) {
    while !desk.stop.load(Ordering::Relaxed) {
        let Ok((stream, from)) = listener.accept() else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        if !allowed(own, from) {
            continue;
        }
        let guest = home(from.ip());
        {
            let mut guests = lock(&desk.guests);
            let here = guests.get(&guest).copied().unwrap_or_default();
            if here >= PER_ADDRESS || guests.values().sum::<usize>() >= CONNECTIONS {
                continue;
            }
            guests.insert(guest, here.saturating_add(1));
        }
        let shared = desk.clone();
        let started = thread::Builder::new().name("point-reply".into()).spawn(move || {
            let _ = answer(stream, &shared);
            leave(&shared, guest);
        });
        if started.is_err() {
            leave(desk, guest);
        }
    }
}

/// One guest: an IPv4 address, or an IPv6 network, which one device can fill.
fn home(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6((u128::from(ip) & (u128::MAX << 64)).into()),
        ip => ip,
    }
}

fn leave(desk: &Desk, guest: IpAddr) {
    let mut guests = lock(&desk.guests);
    let here = guests.remove(&guest).unwrap_or_default().saturating_sub(1);
    if here > 0 {
        guests.insert(guest, here);
    }
}

fn answer(mut stream: TcpStream, desk: &Desk) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    let mut request = [0; REQUEST.len()];
    let got = read_some(&mut stream, &mut request, after(ASK)?, &desk.stop)?;
    // versions 1 and 2, another network, anything else: closed without a word
    if got != request.len() || request != REQUEST {
        return Ok(());
    }
    let Some(point) = lock(&desk.point).clone() else { return Ok(()) };
    let until = after(ANSWER)?;
    for part in [&point.offer, &point.file] {
        let sent = write_all(&mut stream, part, until, &desk.stop, Some(&desk.pace))?;
        desk.sent.fetch_add(sent as u64, Ordering::Relaxed);
    }
    stream.shutdown(std::net::Shutdown::Write)
}

#[cfg(test)]
mod tests;
