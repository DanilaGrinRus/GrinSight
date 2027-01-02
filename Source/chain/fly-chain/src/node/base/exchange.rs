//! GSZKR version 3: one connection, one request, one file.
//!
//! Request, 7 bytes: `GSZK 03 01 07`. Reply: `GSZK 03 01 87 | program 32 |
//! height 8 | hash 32 | work 8 | length 4 | SHA-256 32`, then the file and the
//! end of the stream. Numbers are big-endian.
//!
//! The description proves nothing. It only lets the wallet refuse or skip a
//! file before reading it, and must later agree with the verified receipt.
use super::{source_text, NotTaken};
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

/// Who is asked for points: an address or a public name, see `source_text`.
/// Where a point came from proves nothing, so any source is as good as another.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Source(String);

impl Source {
    pub(super) fn read(text: &str) -> Option<Self> {
        source_text::source(text).map(Self)
    }

    /// Those named in the program. `build.rs` has refused a wrong list already.
    pub(super) fn listed() -> Vec<Self> {
        // the live trial names its own; no built program reads this
        #[cfg(test)]
        if let Ok(trial) = std::env::var("GRINSIGHT_TRIAL_SOURCES") {
            return source_text::listed(&trial).expect("the sources of the trial").into_iter().map(Self).collect();
        }
        source_text::listed(include_str!("../../../point/sources.txt")).unwrap_or_default().into_iter().map(Self).collect()
    }

    pub(super) fn text(&self) -> &str {
        &self.0
    }

    /// An address of this device or of the home network, over Tor.
    fn out_of_reach(&self, route: &Route) -> bool {
        self.0.parse::<SocketAddr>().is_ok_and(|addr| !route.allowed(addr.ip()))
    }

    /// Where the source may be reached of what was found for it: a name leads to
    /// public addresses only, whatever the one who answers for it says.
    fn kept(&self, mut found: Vec<SocketAddr>) -> Vec<SocketAddr> {
        if self.0.parse::<SocketAddr>().is_err() {
            found.retain(|addr| crate::bulk_peers::permitted(*addr, false));
        }
        found
    }

    /// A name is looked up anew each time.
    fn connect(&self, route: &Route, within: Duration, stop: &AtomicBool) -> io::Result<TcpStream> {
        let found = self.kept(route.lookup(&self.0, None));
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

/// A round of the list: so many requests, one after another.
const AT_ONCE: usize = 3;
const ROUND: Duration = Duration::from_secs(6 * 3600);
const SPREAD: u64 = 3600;
/// A point younger than a day of blocks needs no newer one.
const DAY: u64 = 1440;

/// One source and what is known of it. The faults of one are not those of another.
struct Asked {
    source: Source,
    /// Named in the program and not by the owner.
    listed: bool,
    next: Option<Instant>,
    broken: usize,
    /// Refusals in a row.
    wrong: u32,
    /// The file last refused for the chain the wallet stood on.
    waiting: Option<[u8; 32]>,
}

impl Asked {
    fn new(source: Source, listed: bool) -> Self {
        Self { source, listed, next: None, broken: 0, wrong: 0, waiting: None }
    }

    fn pause(&mut self, now: Instant, wait: Duration) {
        self.next = now.checked_add(wait);
    }

    fn refusal(&mut self, now: Instant) {
        let first = if self.listed { ROUND } else { HOUR_PART };
        let wait = first.saturating_mul(1 << self.wrong.min(8)).min(LONGEST);
        self.wrong = self.wrong.saturating_add(1);
        self.pause(now, wait);
    }

    fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }
}

struct Job {
    from: Source,
    listed: bool,
    inbox: Receiver<Result<Received, Fault>>,
    stop: Arc<AtomicBool>,
}

/// Asks for points from time to time: the source the owner named, and then
/// those named in the program. Without either it does nothing.
#[derive(Default)]
pub(super) struct Client {
    own: Option<Asked>,
    list: Vec<Asked>,
    job: Option<Job>,
    /// Whose file is being verified.
    judging: Option<(Source, bool)>,
    /// Those still to be asked in this round of the list.
    left: Vec<Source>,
    /// Those that did not answer in it. A circuit of Tor fails often enough, so
    /// they are asked again while the round has requests to spare.
    silent: Vec<Source>,
    /// Requests of this round.
    requests: usize,
    /// When the next round may begin.
    round: Option<Instant>,
    /// With the time of the verdict. Only what is wrong with the file itself.
    refused: Vec<([u8; 32], &'static str, Instant)>,
    received: Arc<AtomicU64>,
    /// What came of asking the owner's source; nothing is told of the list.
    pub(super) phase: &'static str,
}

fn random(below: u64) -> u64 {
    let mut bytes = [0; 8];
    let _ = getrandom::getrandom(&mut bytes);
    u64::from_le_bytes(bytes).checked_rem(below).unwrap_or_default()
}

impl Client {
    /// Another source, or none, ends what was asked of the former at once.
    pub(super) fn set(&mut self, source: Option<Source>) {
        if self.source() == source.as_ref() {
            return;
        }
        self.cancel(false);
        self.phase = if source.is_some() { "asking" } else { "" };
        self.own = source.map(|source| Asked::new(source, false));
    }

    pub(super) fn source(&self) -> Option<&Source> {
        self.own.as_ref().map(|own| &own.source)
    }

    /// The list of the program, or nobody of it: then a request ends at once.
    pub(super) fn set_list(&mut self, list: Vec<Source>) {
        if self.list.iter().map(|one| &one.source).eq(&list) {
            return;
        }
        self.cancel(true);
        self.left.clear();
        self.silent.clear();
        self.round = None;
        self.list = list.into_iter().map(|source| Asked::new(source, true)).collect();
    }

    pub(super) fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    fn cancel(&mut self, listed: bool) {
        if let Some(job) = self.job.take_if(|job| job.listed == listed) {
            job.stop.store(true, Ordering::Relaxed);
        }
    }

    fn asked(&mut self, source: &Source, listed: bool) -> Option<&mut Asked> {
        if listed {
            self.list.iter_mut().find(|one| one.source == *source)
        } else {
            self.own.as_mut().filter(|own| own.source == *source)
        }
    }

    /// `point` is the height of the one in force, `tip` that of a wallet that
    /// stands at the tip of the network.
    fn next_listed(&mut self, now: Instant, tip: Option<u64>, point: Option<u64>) -> Option<Source> {
        let tip = tip?;
        if point.is_some_and(|point| tip.saturating_sub(point) < DAY) {
            self.left.clear();
            self.silent.clear();
            return None;
        }
        if self.left.is_empty() && self.requests < AT_ONCE {
            let ready = |source: &Source| self.list.iter().any(|one| one.source == *source && one.due(now));
            if let Some(at) = self.silent.iter().position(ready) {
                self.left.push(self.silent.remove(at));
            }
        }
        if self.left.is_empty() {
            if self.list.is_empty() || self.round.is_some_and(|round| now < round) {
                return None;
            }
            self.round = now.checked_add(ROUND).and_then(|at| at.checked_add(Duration::from_secs(random(SPREAD))));
            self.requests = 0;
            self.silent.clear();
            let own = self.source().cloned();
            let mut able: Vec<Source> = self.list.iter().filter(|one| one.due(now) && Some(&one.source) != own.as_ref())
                .map(|one| one.source.clone()).collect();
            while self.left.len() < AT_ONCE && !able.is_empty() {
                let at = usize::try_from(random(able.len() as u64)).unwrap_or_default();
                self.left.push(able.swap_remove(at));
            }
        }
        self.requests = self.requests.saturating_add(1);
        self.left.pop()
    }

    /// What came of a request.
    fn heard(&mut self, from: &Source, listed: bool, result: Result<Received, Fault>, now: Instant, work: Option<u64>) -> News {
        let refused = |digest: [u8; 32], list: &[([u8; 32], &'static str, Instant)]| list.iter().find(|(had, ..)| *had == digest).map(|(_, why, _)| *why);
        let before = match &result {
            Ok(Received::Skipped(offer)) => refused(offer.sha256, &self.refused),
            _ => None,
        };
        let Some(asked) = self.asked(from, listed) else { return News::Nothing };
        let mut news = News::Nothing;
        let phase = match result {
            Ok(Received::File(offer, file)) => {
                asked.broken = 0;
                asked.pause(now, HOUR_PART);
                news = News::File(offer, file);
                "checking"
            }
            Ok(Received::Skipped(offer)) => {
                asked.broken = 0;
                asked.pause(now, HOUR_PART);
                match before {
                    Some(why) => why,
                    None if work.is_none_or(|had| offer.work > had) => "held",
                    None => "nothing_new",
                }
            }
            Err(Fault::Refused(why)) => {
                fly_debug_log::dlog!(Chain, Info, "a source of points answered wrongly: {why}");
                asked.broken = 0;
                asked.refusal(now);
                "refused"
            }
            Err(Fault::Broken(why)) => {
                fly_debug_log::dlog!(Chain, Info, "no answer from a source of points: {}", why.kind());
                let wait = RETRY.get(asked.broken).copied().unwrap_or(HOUR_PART);
                asked.broken = asked.broken.saturating_add(1);
                asked.pause(now, wait);
                "broken"
            }
        };
        if !listed {
            self.phase = phase;
        } else if phase == "broken" {
            self.silent.push(from.clone());
        }
        if matches!(news, News::File(..)) {
            self.judging = Some((from.clone(), listed));
        }
        news
    }

    /// `work` and `point` are of the point in force, `held` the files that are
    /// here already, `tip` as in [`Self::next_listed`].
    pub(super) fn tick(&mut self, route: &Route, now: Instant, work: Option<u64>, held: Vec<[u8; 32]>, tip: Option<u64>, point: Option<u64>) -> News {
        if let Some(job) = &self.job {
            let result = match job.inbox.try_recv() {
                Err(TryRecvError::Empty) => return News::Nothing,
                Err(TryRecvError::Disconnected) => Err(io::Error::from(io::ErrorKind::Interrupted).into()),
                Ok(result) => result,
            };
            let (from, listed) = (job.from.clone(), job.listed);
            self.job = None;
            return self.heard(&from, listed, result, now, work);
        }
        let home = self.own.as_ref().is_some_and(|own| own.source.out_of_reach(route));
        if home {
            self.phase = "home_over_tor";
        }
        if route.peer_wait().is_some() {
            return News::Nothing;
        }
        let own = self.own.as_ref().filter(|own| !home && own.due(now)).map(|own| own.source.clone());
        let (source, listed) = match own {
            Some(own) => (own, false),
            None => match self.next_listed(now, tip, point) {
                Some(source) => (source, true),
                None => return News::Nothing,
            },
        };
        self.refused.retain(|(_, why, at)| !OF_THE_CHAIN.contains(why) || now.saturating_duration_since(*at) < CHAIN_VERDICT);
        let refused = self.refused.clone();
        let wanted = move |offer: &Offer| {
            work.is_none_or(|had| offer.work > had) && !held.contains(&offer.sha256) && !refused.iter().any(|(digest, ..)| *digest == offer.sha256)
        };
        let (send, inbox) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let (halt, received, route, from) = (stop.clone(), self.received.clone(), route.clone(), source.clone());
        let started = thread::Builder::new().name("point-fetch".into()).spawn(move || {
            let _ = send.send(fetch(&from, &route, wanted, if route.is_tor() { OVER_TOR } else { LIMITS }, &received, &halt));
        });
        if started.is_ok() {
            if !listed {
                self.phase = "asking";
            }
            self.job = Some(Job { from: source, listed, inbox, stop });
        } else if let Some(asked) = self.asked(&source, listed) {
            asked.pause(now, HOUR_PART);
        }
        News::Nothing
    }

    /// The verdict on a file, and whether it is final: such a file is not read
    /// a second time. A description that differs from the receipt is a fault of
    /// its source alone: the file is good, and another one may bring it.
    pub(super) fn judged(&mut self, sha256: [u8; 32], verdict: &'static str, refused: bool, now: Instant) {
        let Some((from, listed)) = self.judging.take() else { return };
        if !listed {
            self.phase = verdict;
        }
        if let Some(asked) = self.asked(&from, listed) {
            if !refused {
                asked.wrong = 0;
            } else if OF_THE_CHAIN.contains(&verdict) && asked.waiting.replace(sha256) == Some(sha256) {
                // The same good file, looked at again after a while, is no new
                // fault of its source.
                asked.pause(now, HOUR_PART);
            } else {
                asked.refusal(now);
            }
        }
        if refused && verdict != NotTaken::Described.name() {
            self.refused.push((sha256, verdict, now));
            if self.refused.len() > REFUSED {
                self.refused.remove(0);
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.cancel(false);
        self.cancel(true);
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
