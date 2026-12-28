//! GlauxMail over UDP through a hole punched in both NATs.
//!
//! Both wallets learn their outside UDP address from a STUN server and tell
//! each other over the encrypted signal channel (Nostr), with a random
//! session number. Each then sends small probes to the other's outside
//! address, which opens the way in its own NAT; once a probe from the other
//! side comes in, the frame goes over the same path in numbered pieces. A
//! packet counts only when it carries a session this wallet agreed to and
//! comes from the very address the contact gave. What goes through is the
//! same signed and encrypted GlauxMail frame as over TCP.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"GXU1";
const HEADER: usize = 26;
const CHUNK: usize = 1100;
const PROBE: u8 = 0;
const DATA: u8 = 1;
const GOT: u8 = 2;
const NEED: u8 = 3;
/// How often probes and repeats go out while nothing comes back.
const BEAT: Duration = Duration::from_millis(250);
const REPEAT_AFTER: Duration = Duration::from_millis(125);
/// Packets of one session waiting to be read: several whole frames. What a
/// contact sends beyond that is lost, as on any crowded path, and asked again.
const WAITING: usize = 512;
/// Most sessions open at once; more signals are ignored until some end.
pub(crate) const MAX_SESSIONS: usize = 4;
const STUN_COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const STUN_WAIT: Duration = Duration::from_millis(1500);
const STUN_BUDGET: Duration = Duration::from_secs(12);
const DNS_BUDGET: Duration = Duration::from_secs(2);
const DNS_POLL: Duration = Duration::from_millis(50);
/// Public STUN servers used when the owner names none.
pub(crate) const DEFAULT_STUN: [&str; 3] =
    ["stun.cloudflare.com:3478", "stun.l.google.com:19302", "stun1.l.google.com:19302"];

pub(crate) type SessionId = [u8; 16];

struct Route {
    peer: Option<SocketAddr>,
    heard: bool,
    inbox: SyncSender<Vec<u8>>,
}

#[derive(Default)]
struct Table {
    sessions: BTreeMap<SessionId, Route>,
    // the server asked and who waits for its answer
    stun: BTreeMap<[u8; 12], (SocketAddr, Sender<SocketAddr>)>,
}

/// The UDP socket of the listener and who may speak on it.
pub(crate) struct Hub {
    socket: Arc<UdpSocket>,
    table: Arc<Mutex<Table>>,
    closing: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unexpected GlauxMail packet")
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "GlauxMail punched path timed out")
}

// The OS lookup itself cannot be cancelled. A late result owns neither
// the hub nor a socket, and at most two lookups may survive a mode change.
static RESOLVING: AtomicUsize = AtomicUsize::new(0);
struct LookupPermit;

impl LookupPermit {
    fn acquire() -> Option<Self> {
        let mut n = RESOLVING.load(Ordering::Acquire);
        while n < 2 {
            match RESOLVING.compare_exchange_weak(n, n.checked_add(1)?, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(Self),
                Err(current) => n = current,
            }
        }
        None
    }
}

impl Drop for LookupPermit {
    fn drop(&mut self) {
        RESOLVING.fetch_sub(1, Ordering::AcqRel);
    }
}

fn resolve_stun(
    name: &str, closing: &Arc<AtomicBool>, deadline: Instant,
    resolve: impl FnOnce(String) -> Option<SocketAddr> + Send + 'static,
) -> Option<SocketAddr> {
    if closing.load(Ordering::Acquire) || Instant::now() >= deadline {
        return None;
    }
    if let Ok(address) = name.parse::<SocketAddr>() {
        return address.is_ipv4().then_some(address);
    }
    let permit = LookupPermit::acquire()?;
    let deadline = deadline.min(Instant::now().checked_add(DNS_BUDGET)?);
    let name = name.to_owned();
    let stop = closing.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new().name("glauxmail-stun-dns".into()).spawn(move || {
        let _permit = permit;
        if !stop.load(Ordering::Acquire) && Instant::now() < deadline {
            let _ = tx.send(resolve(name));
        }
    }).ok()?;
    while !closing.load(Ordering::Acquire) {
        let left = deadline.checked_duration_since(Instant::now())?;
        match rx.recv_timeout(left.min(DNS_POLL)) {
            Ok(address) if !closing.load(Ordering::Acquire) => return address,
            Err(RecvTimeoutError::Timeout) => {}
            _ => return None,
        }
    }
    None
}

impl Hub {
    pub(crate) fn open(port: u16) -> io::Result<Self> {
        let socket = Arc::new(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?);
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        socket.set_write_timeout(Some(Duration::from_millis(200)))?;
        let table = Arc::new(Mutex::new(Table::default()));
        let closing = Arc::new(AtomicBool::new(false));
        let (reader, routes, stop) = (Arc::clone(&socket), Arc::clone(&table), Arc::clone(&closing));
        let worker = thread::Builder::new()
            .name("glauxmail-udp".into())
            .spawn(move || {
                let mut buffer = vec![0u8; 2048];
                while !stop.load(Ordering::Acquire) {
                    let Ok((size, from)) = reader.recv_from(&mut buffer) else { continue };
                    if let Some(packet) = buffer.get(..size) {
                        deliver(&routes, packet, from);
                    }
                }
            })?;
        Ok(Self { socket, table, closing, worker: Some(worker) })
    }

    /// The local UDP port.
    #[cfg(test)]
    pub(crate) fn port(&self) -> Option<u16> {
        self.socket.local_addr().ok().map(|a| a.port())
    }

    /// End every session: their waits return at once.
    pub(crate) fn close_sessions(&self) {
        self.closing.store(true, Ordering::Release);
        if let Ok(mut table) = self.table.lock() {
            table.sessions.clear();
            table.stun.clear();
        }
    }

    #[cfg(test)]
    pub(crate) fn sessions(&self) -> usize {
        self.table.lock().map_or(MAX_SESSIONS, |t| t.sessions.len())
    }

    /// Agree to a session; packets for it count only from `peer` once known.
    pub(crate) fn admit(&self, id: SessionId, peer: Option<SocketAddr>) -> io::Result<Session> {
        let (inbox, packets) = mpsc::sync_channel(WAITING);
        let mut table = self.table.lock().map_err(|_| bad())?;
        if self.closing.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "GlauxMail UDP is closed"));
        }
        if table.sessions.len() >= MAX_SESSIONS || table.sessions.contains_key(&id) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "too many GlauxMail sessions"));
        }
        table.sessions.insert(id, Route { peer, heard: false, inbox });
        Ok(Session {
            id,
            peer,
            socket: Arc::clone(&self.socket),
            table: Arc::clone(&self.table),
            packets,
            out: None,
            out_number: 0,
            inn: None, resent: None, stop: None,
        })
    }

    /// This wallet's outside UDP address, as the first answering server sees it.
    pub(crate) fn outside(&self, servers: &[String]) -> Option<SocketAddr> {
        let deadline = Instant::now().checked_add(STUN_BUDGET)?;
        servers.iter().take(3).find_map(|server| {
            let address = resolve_stun(server, &self.closing, deadline, |name| {
                name.to_socket_addrs().ok()?.find(SocketAddr::is_ipv4)
            })?;
            self.ask_stun(address, deadline)
        })
    }

    fn ask_stun(&self, server: SocketAddr, deadline: Instant) -> Option<SocketAddr> {
        let mut transaction = [0u8; 12];
        getrandom::getrandom(&mut transaction).ok()?;
        let (answer, answers) = mpsc::channel();
        {
            let mut table = self.table.lock().ok()?;
            if self.closing.load(Ordering::Acquire) {
                return None;
            }
            table.stun.insert(transaction, (server, answer));
        }
        let mut request = vec![0x00, 0x01, 0x00, 0x00];
        request.extend_from_slice(&STUN_COOKIE);
        request.extend_from_slice(&transaction);
        let mut found = None;
        for _ in 0..2 {
            let sent = self.table.lock().is_ok_and(|table| {
                table.stun.contains_key(&transaction)
                    && !self.closing.load(Ordering::Acquire)
                    && Instant::now() < deadline
                    && self.socket.send_to(&request, server).is_ok()
            });
            if !sent {
                break;
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            if let Ok(address) = answers.recv_timeout(left.min(STUN_WAIT)) {
                found = Some(address);
                break;
            }
        }
        if let Ok(mut table) = self.table.lock() {
            table.stun.remove(&transaction);
        }
        found
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn deliver(table: &Mutex<Table>, packet: &[u8], from: SocketAddr) {
    let Ok(mut table) = table.lock() else { return };
    if packet.get(4..8) == Some(&STUN_COOKIE[..]) {
        let transaction: Option<[u8; 12]> = packet.get(8..20).and_then(|t| t.try_into().ok());
        if let (Some(transaction), Some(address)) = (transaction, stun_address(packet)) {
            if table.stun.get(&transaction).is_none_or(|(server, _)| *server != from) {
                return;
            }
            if let Some((_, answer)) = table.stun.remove(&transaction) {
                let _ = answer.send(address);
            }
        }
        return;
    }
    let Some(id) = packet_session(packet) else { return };
    let Some(route) = table.sessions.get_mut(&id) else { return };
    if route.peer != Some(from) {
        return;
    }
    route.heard = true;
    let _ = route.inbox.try_send(packet.to_vec());
}

fn packet_session(packet: &[u8]) -> Option<SessionId> {
    (packet.get(..4)? == MAGIC).then_some(())?;
    packet.get(4..20)?.try_into().ok()
}

/// The XOR-MAPPED-ADDRESS (or MAPPED-ADDRESS) of a STUN success answer.
fn stun_address(packet: &[u8]) -> Option<SocketAddr> {
    if packet.get(..2)? != [0x01, 0x01] {
        return None;
    }
    let length = usize::from(u16::from_be_bytes(packet.get(2..4)?.try_into().ok()?));
    let body = packet.get(20..20usize.checked_add(length)?)?;
    let mut at = 0usize;
    let mut plain = None;
    while let Some(head) = body.get(at..at.checked_add(4)?) {
        let kind = u16::from_be_bytes([*head.first()?, *head.get(1)?]);
        let size = usize::from(u16::from_be_bytes([*head.get(2)?, *head.get(3)?]));
        let value = body.get(at.checked_add(4)?..at.checked_add(4)?.checked_add(size)?)?;
        // IPv4 only: family 1, port, four bytes.
        if value.len() == 8 && value.get(1) == Some(&1) {
            let port = u16::from_be_bytes([*value.get(2)?, *value.get(3)?]);
            let ip = [*value.get(4)?, *value.get(5)?, *value.get(6)?, *value.get(7)?];
            match kind {
                0x0020 => {
                    let [c0, c1, c2, c3] = STUN_COOKIE;
                    let [i0, i1, i2, i3] = ip;
                    let port = port ^ u16::from_be_bytes([c0, c1]);
                    let ip = [i0 ^ c0, i1 ^ c1, i2 ^ c2, i3 ^ c3];
                    return Some(SocketAddr::from((ip, port)));
                }
                0x0001 => plain = Some(SocketAddr::from((ip, port))),
                _ => {}
            }
        }
        // Attributes are padded to four bytes.
        at = at.checked_add(4)?.checked_add(size.checked_add(3)? & !3)?;
    }
    plain
}

/// A whole message on its way out, kept until the other side has it.
struct Out {
    number: u8,
    pieces: Vec<Vec<u8>>,
    done: bool,
}

/// A message coming in, piece by piece.
struct In {
    number: u8,
    pieces: Vec<Option<Vec<u8>>>,
}

/// One punched path to one contact.
pub(crate) struct Session {
    id: SessionId,
    peer: Option<SocketAddr>,
    socket: Arc<UdpSocket>,
    table: Arc<Mutex<Table>>,
    packets: Receiver<Vec<u8>>,
    out: Option<Out>,
    out_number: u8,
    inn: Option<In>,
    /// When pieces were last sent again at the other side's request.
    resent: Option<Instant>,
    /// The owner's word to repeat nothing more.
    stop: Option<Arc<AtomicBool>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut table) = self.table.lock() {
            table.sessions.remove(&self.id);
        }
    }
}

/// Which byte and which bit of a piece map stand for piece `index`.
fn bit(index: usize) -> (usize, u8) {
    let shift = u32::try_from(index & 7).unwrap_or(0);
    (index.checked_div(8).unwrap_or(0), 1u8.checked_shl(shift).unwrap_or(0))
}

fn packet(id: &SessionId, kind: u8, number: u8, index: u16, total: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER.saturating_add(payload.len()));
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(id);
    bytes.push(kind);
    bytes.push(number);
    bytes.extend_from_slice(&index.to_be_bytes());
    bytes.extend_from_slice(&total.to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

struct Parsed<'a> {
    kind: u8,
    number: u8,
    index: u16,
    total: u16,
    payload: &'a [u8],
}

fn parse(bytes: &[u8]) -> Option<Parsed<'_>> {
    let head = bytes.get(20..HEADER)?;
    Some(Parsed {
        kind: *head.first()?,
        number: *head.get(1)?,
        index: u16::from_be_bytes([*head.get(2)?, *head.get(3)?]),
        total: u16::from_be_bytes([*head.get(4)?, *head.get(5)?]),
        payload: bytes.get(HEADER..)?,
    })
}

impl Session {
    /// The contact's outside address, if known.
    pub(crate) fn peer(&self) -> Option<SocketAddr> {
        self.peer
    }

    /// The contact's outside address, once its answer has come.
    pub(crate) fn set_peer(&mut self, peer: SocketAddr) {
        self.peer = Some(peer);
        if let Ok(mut table) = self.table.lock() {
            if let Some(route) = table.sessions.get_mut(&self.id) {
                route.peer = Some(peer);
            }
        }
    }

    fn heard(&self) -> bool {
        self.table.lock().is_ok_and(|t| t.sessions.get(&self.id).is_some_and(|r| r.heard))
    }

    fn put(&self, bytes: &[u8]) {
        if let (Some(peer), Ok(table)) = (self.peer, self.table.lock()) {
            if table.sessions.contains_key(&self.id) {
                let _ = self.socket.send_to(bytes, peer);
            }
        }
    }

    /// Probe until the other side's probe comes in, which opens both NATs.
    pub(crate) fn punch(&mut self, deadline: Instant) -> io::Result<()> {
        self.punch_current(deadline, &AtomicBool::new(false))
    }

    pub(crate) fn punch_current(&mut self, deadline: Instant, revoked: &AtomicBool) -> io::Result<()> {
        let send_probe = |path: &Self| -> io::Result<()> {
            let peer = path.peer.ok_or_else(bad)?;
            let table = path.table.lock().map_err(|_| bad())?;
            if !table.sessions.contains_key(&path.id) || revoked.load(Ordering::Acquire) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            path.socket.send_to(&packet(&path.id, PROBE, 0, 0, 0, &[]), peer)?;
            Ok(())
        };
        while !self.heard() {
            if Instant::now() >= deadline {
                return Err(timed_out());
            }
            send_probe(self)?;
            match self.packets.recv_timeout(BEAT) {
                Ok(bytes) => self.take(&bytes),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(bad()),
            }
        }
        // One more probe so the other side hears this one too.
        send_probe(self)
    }

    /// Send a whole message; repeats of lost pieces go out while waiting.
    pub(crate) fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        let pieces: Vec<Vec<u8>> = bytes.chunks(CHUNK).map(<[u8]>::to_vec).collect();
        let total = u16::try_from(pieces.len()).map_err(|_| bad())?;
        if total == 0 {
            return Err(bad());
        }
        let number = self.out_number;
        self.out_number = self.out_number.wrapping_add(1);
        for (index, piece) in pieces.iter().enumerate() {
            let index = u16::try_from(index).map_err(|_| bad())?;
            self.put(&packet(&self.id, DATA, number, index, total, piece));
        }
        self.out = Some(Out { number, pieces, done: false });
        Ok(())
    }

    fn resend(&self, missing: Option<&[u8]>) {
        let Some(out) = self.out.as_ref().filter(|out| !out.done) else { return };
        let Ok(total) = u16::try_from(out.pieces.len()) else { return };
        for (index, piece) in out.pieces.iter().enumerate() {
            let (at, mask) = bit(index);
            let wanted = missing.is_none_or(|bits| bits.get(at).is_some_and(|byte| byte & mask != 0));
            if let (true, Ok(index)) = (wanted, u16::try_from(index)) {
                self.put(&packet(&self.id, DATA, out.number, index, total, piece));
            }
        }
    }

    fn take(&mut self, bytes: &[u8]) {
        let Some(p) = parse(bytes) else { return };
        match p.kind {
            DATA => {
                let total = usize::from(p.total);
                if total == 0 || total.saturating_mul(CHUNK) > super::MAX_FRAME.saturating_add(CHUNK) {
                    return;
                }
                match self.inn.as_ref() {
                    // The message already taken: say so again.
                    Some(i) if i.pieces.is_empty() && i.number == p.number => {
                        self.put(&packet(&self.id, GOT, p.number, 0, 0, &[]));
                        return;
                    }
                    Some(i) if !i.pieces.is_empty() && (i.number != p.number || i.pieces.len() != total) => return,
                    _ => {}
                }
                if self.inn.as_ref().is_none_or(|i| i.pieces.is_empty()) {
                    self.inn = Some(In { number: p.number, pieces: vec![None; total] });
                }
                let Some(inn) = self.inn.as_mut() else { return };
                if let Some(slot) = inn.pieces.get_mut(usize::from(p.index)) {
                    if slot.is_none() && p.payload.len() <= CHUNK {
                        *slot = Some(p.payload.to_vec());
                    }
                }
            }
            GOT => {
                if let Some(out) = self.out.as_mut().filter(|out| out.number == p.number) {
                    out.done = true;
                }
            }
            // the other side asks once in a beat; asking faster gets no more
            NEED if !self.stopped() && self.out.as_ref().is_some_and(|out| out.number == p.number)
                && self.resent.is_none_or(|at| at.elapsed() >= REPEAT_AFTER) => {
                self.resent = Some(Instant::now());
                self.resend(Some(p.payload));
            }
            _ => {}
        }
    }

    fn complete(&mut self) -> Option<Vec<u8>> {
        let inn = self.inn.as_ref()?;
        if inn.pieces.is_empty() || inn.pieces.iter().any(Option::is_none) {
            return None;
        }
        let number = inn.number;
        let whole = inn.pieces.iter().flatten().flatten().copied().collect();
        self.put(&packet(&self.id, GOT, number, 0, 0, &[]));
        // Keep the number, so repeats of this message are answered as taken.
        self.inn = Some(In { number, pieces: Vec::new() });
        Some(whole)
    }

    fn ask_missing(&self) {
        let Some(inn) = self.inn.as_ref().filter(|i| !i.pieces.is_empty()) else { return };
        let mut bits = vec![0u8; inn.pieces.len().div_ceil(8)];
        for (index, piece) in inn.pieces.iter().enumerate() {
            if piece.is_none() {
                let (at, mask) = bit(index);
                if let Some(byte) = bits.get_mut(at) {
                    *byte |= mask;
                }
            }
        }
        self.put(&packet(&self.id, NEED, inn.number, 0, 0, &bits));
    }

    /// From now on this word ends the waiting and the repeats.
    pub(crate) fn stop_with(&mut self, stop: &Arc<AtomicBool>) {
        self.stop = Some(Arc::clone(stop));
    }

    fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|stop| stop.load(Ordering::Acquire))
    }

    /// The next whole message from the other side.
    pub(crate) fn receive(&mut self, deadline: Instant) -> io::Result<Vec<u8>> {
        loop {
            if let Some(whole) = self.complete() {
                return Ok(whole);
            }
            if self.stopped() { return Err(io::ErrorKind::ConnectionAborted.into()); }
            let left = deadline.checked_duration_since(Instant::now()).filter(|t| !t.is_zero()).ok_or_else(timed_out)?;
            match self.packets.recv_timeout(left.min(BEAT)) {
                Ok(bytes) => self.take(&bytes),
                Err(RecvTimeoutError::Timeout) if self.stopped() => {}
                Err(RecvTimeoutError::Timeout) => {
                    self.resend(None);
                    self.ask_missing();
                }
                Err(RecvTimeoutError::Disconnected) => return Err(bad()),
            }
        }
    }

    /// Keep repeating the last message until the other side has it.
    pub(crate) fn finish(&mut self, deadline: Instant) {
        while self.out.as_ref().is_some_and(|out| !out.done) && !self.stopped() {
            let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|t| !t.is_zero()) else { return };
            match self.packets.recv_timeout(left.min(BEAT)) {
                Ok(bytes) => self.take(&bytes),
                Err(RecvTimeoutError::Timeout) if self.stopped() => return,
                Err(RecvTimeoutError::Timeout) => self.resend(None),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// A fresh random session number.
pub(crate) fn new_session() -> Option<SessionId> {
    let mut id = [0u8; 16];
    getrandom::getrandom(&mut id).ok()?;
    Some(id)
}

/// An outside address worth telling a contact.
pub(crate) fn usable_outside(address: SocketAddr) -> bool {
    match address.ip() {
        // Tests run both sides on one computer.
        IpAddr::V4(ip) if cfg!(test) && ip.is_loopback() => address.port() != 0,
        IpAddr::V4(ip) => crate::glaux::reach::public_v4(ip) && address.port() != 0,
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::checked::{Checked, TestResult};
    use super::*;

    fn loopback_pair() -> TestResult<(Hub, Hub, SocketAddr, SocketAddr)> {
        let a = Hub::open(0).checked()?;
        let b = Hub::open(0).checked()?;
        let at = |hub: &Hub| -> TestResult<SocketAddr> {
            Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, hub.socket.local_addr().checked()?.port())))
        };
        let (pa, pb) = (at(&a)?, at(&b)?);
        Ok((a, b, pa, pb))
    }

    #[test]
    fn a_blocked_resolver_cannot_hold_the_hub_or_start_another_request() -> TestResult {
        let hub = Hub::open(0).checked()?;
        let stop = hub.closing.clone();
        let (entered, started) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let (done, finished) = mpsc::sync_channel(1);
        let end = Instant::now().checked_add(Duration::from_secs(5)).checked()?;
        let worker = thread::spawn(move || {
            let value = resolve_stun("lookup.invalid:3478", &stop, end, move |_| {
                let _ = entered.send(());
                let _ = wait.recv_timeout(Duration::from_secs(4));
                Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 3478)))
            });
            let _ = done.send(value);
        });
        started.recv_timeout(Duration::from_secs(1)).checked()?;
        hub.close_sessions();
        assert!(finished.recv_timeout(Duration::from_secs(1)).checked()?.is_none());
        release.send(()).checked()?;
        worker.join().map_err(|_| "resolver waiter")?;
        let (tx, rx) = mpsc::channel();
        assert!(resolve_stun("next.invalid:3478", &hub.closing, end, move |_| {
            let _ = tx.send(());
            None
        }).is_none());
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn a_revoked_path_stops_probing() -> TestResult {
        let hub = Hub::open(0).checked()?;
        let remote = UdpSocket::bind("127.0.0.1:0").checked()?;
        remote.set_read_timeout(Some(Duration::from_secs(2))).checked()?;
        let mut session = hub.admit([5; 16], Some(remote.local_addr().checked()?)).checked()?;
        let revoked = Arc::new(AtomicBool::new(false));
        let signal = revoked.clone();
        let end = Instant::now().checked_add(Duration::from_secs(3)).checked()?;
        let worker = thread::spawn(move || session.punch_current(end, &signal));
        remote.recv_from(&mut [0; 64]).checked()?;
        revoked.store(true, Ordering::Release);
        assert!(matches!(worker.join().map_err(|_| "probe worker")?, Err(e) if e.kind() == io::ErrorKind::ConnectionAborted));
        remote.set_nonblocking(true).checked()?;
        assert!(remote.recv_from(&mut [0; 64]).is_err());
        Ok(())
    }

    #[test]
    fn retired_udp_hub_rejects_new_sessions_and_stops_old_sessions_and_stun() -> TestResult {
        let hub = Hub::open(0).checked()?;
        let remote = UdpSocket::bind("127.0.0.1:0").checked()?;
        remote.set_read_timeout(Some(Duration::from_millis(200))).checked()?;
        let peer = remote.local_addr().checked()?;
        let session = hub.admit([1; 16], Some(peer)).checked()?;
        hub.close_sessions();
        assert!(hub.admit([2; 16], Some(peer)).is_err());
        session.put(b"old route");
        assert_eq!(hub.outside(&[peer.to_string()]), None);
        let mut received = [0u8; 64];
        let error = remote.recv(&mut received).err().checked()?;
        assert!(matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock));
        Ok(())
    }

    #[test]
    fn a_large_message_and_its_answer_cross_a_punched_path() -> TestResult {
        let (a, b, pa, pb) = loopback_pair()?;
        let id = new_session().checked()?;
        let mut left = a.admit(id, Some(pb)).checked()?;
        let mut right = b.admit(id, Some(pa)).checked()?;
        let message: Vec<u8> = (0..50_000u32).map(|n| n.to_le_bytes()[0]).collect();
        let deadline = Instant::now().checked_add(Duration::from_secs(10)).checked()?;
        let sent = message.clone();
        let answerer = thread::spawn(move || -> io::Result<Vec<u8>> {
            right.punch(deadline)?;
            let got = right.receive(deadline)?;
            right.send(b"receipt")?;
            right.finish(deadline);
            Ok(got)
        });
        left.punch(deadline).checked()?;
        left.send(&sent).checked()?;
        assert_eq!(left.receive(deadline).checked()?, b"receipt");
        let got = answerer.join().map_err(|_| "answerer")?.checked()?;
        assert_eq!(got, message);
        Ok(())
    }

    /// Nobody answers: the frame is repeated until the owner stops it.
    #[test]
    fn a_stopped_frame_is_not_repeated_to_the_deadline() -> TestResult {
        let (a, b, pa, pb) = loopback_pair()?;
        let id = new_session().checked()?;
        let mut left = a.admit(id, Some(pb)).checked()?;
        let mut right = b.admit(id, Some(pa)).checked()?;
        let deadline = Instant::now().checked_add(Duration::from_secs(10)).checked()?;
        let other = thread::spawn(move || right.punch(deadline).map(|()| right));
        left.punch(deadline).checked()?;
        let _silent = other.join().map_err(|_| "other")?.checked()?;
        let stop = Arc::new(AtomicBool::new(false));
        left.stop_with(&stop);
        left.send(b"reply").checked()?;
        let word = Arc::clone(&stop);
        let owner = thread::spawn(move || {
            thread::sleep(BEAT * 2);
            word.store(true, Ordering::Release);
        });
        let start = Instant::now();
        assert_eq!(left.receive(deadline).err().checked()?.kind(), io::ErrorKind::ConnectionAborted);
        assert!(start.elapsed() >= BEAT && start.elapsed() < Duration::from_secs(3));
        owner.join().map_err(|_| "owner")?;
        Ok(())
    }

    #[test]
    fn packets_from_another_address_or_session_are_dropped() -> TestResult {
        let (a, b, _, pb) = loopback_pair()?;
        let stranger = UdpSocket::bind("127.0.0.1:0").checked()?;
        let id = new_session().checked()?;
        let mut left = a.admit(id, Some(pb)).checked()?;
        let left_port = a.socket.local_addr().checked()?.port();
        let to_left = SocketAddr::from((Ipv4Addr::LOCALHOST, left_port));
        stranger.send_to(&packet(&id, PROBE, 0, 0, 0, &[]), to_left).checked()?;
        let other = new_session().checked()?;
        b.socket.send_to(&packet(&other, PROBE, 0, 0, 0, &[]), to_left).checked()?;
        assert!(left.punch(Instant::now().checked_add(Duration::from_millis(600)).checked()?).is_err());
        drop(left);
        assert_eq!(a.sessions(), 0);
        Ok(())
    }

    /// One small request must not bring the whole frame every time.
    #[test]
    fn a_contact_cannot_multiply_what_is_sent_again() -> TestResult {
        let hub = Hub::open(0).checked()?;
        let there = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).checked()?;
        there.set_read_timeout(Some(Duration::from_millis(100))).checked()?;
        let mut session = hub.admit(new_session().checked()?, Some(there.local_addr().checked()?)).checked()?;
        session.out = Some(Out { number: 1, pieces: vec![vec![7; CHUNK]; 8], done: false });
        let ask = packet(&session.id, NEED, 1, 0, 0, &[0xff]);
        for _ in 0..20 {
            session.take(&ask);
        }
        let mut buffer = [0u8; 2048];
        let mut got = 0;
        while there.recv_from(&mut buffer).is_ok() {
            got += 1;
        }
        assert_eq!(got, 8);
        for address in ["224.0.0.1:9", "240.0.0.1:9", "100.64.0.1:9", "192.168.1.1:9"] {
            assert!(!usable_outside(address.parse().checked()?), "{address}");
        }
        assert!(usable_outside("8.8.8.8:9".parse().checked()?));
        Ok(())
    }

    #[test]
    fn sessions_are_limited() -> TestResult {
        let hub = Hub::open(0).checked()?;
        let kept: Vec<Session> = (0..MAX_SESSIONS).filter_map(|_| hub.admit(new_session()?, None).ok()).collect();
        assert_eq!(kept.len(), MAX_SESSIONS);
        assert!(hub.admit(new_session().checked()?, None).is_err());
        Ok(())
    }

    #[test]
    fn a_stun_answer_counts_only_from_the_server_that_was_asked() -> TestResult {
        let server = SocketAddr::from(([192, 0, 2, 1], 3478));
        let stranger = SocketAddr::from(([192, 0, 2, 2], 3478));
        let table = Mutex::new(Table::default());
        let (answer, answers) = mpsc::channel();
        table.lock().map_err(|_| "table")?.stun.insert([9; 12], (server, answer));
        let mut packet = vec![0x01, 0x01, 0x00, 0x0c];
        packet.extend_from_slice(&STUN_COOKIE);
        packet.extend_from_slice(&[9; 12]);
        // XOR-MAPPED-ADDRESS
        packet.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0x81, 0x3a, 0xea, 0x12, 0xd5, 0x45]);
        assert!(stun_address(&packet).is_some());
        deliver(&table, &packet, stranger);
        assert!(answers.try_recv().is_err());
        deliver(&table, &packet, server);
        assert!(answers.try_recv().is_ok());
        Ok(())
    }

    #[test]
    fn stun_answers_are_read() {
        // Binding success, XOR-MAPPED-ADDRESS 203.0.113.7:41000.
        let mut answer = vec![0x01, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xa4, 0x42];
        answer.extend_from_slice(&[7; 12]);
        let port = 41000u16 ^ 0x2112;
        let [p0, p1] = port.to_be_bytes();
        answer.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01, p0, p1, 203 ^ 0x21, 0x12, 113 ^ 0xa4, 7 ^ 0x42]);
        assert_eq!(stun_address(&answer), Some(SocketAddr::from(([203, 0, 113, 7], 41000))));
        assert_eq!(stun_address(answer.get(..22).unwrap_or_default()), None);
        assert!(!usable_outside(SocketAddr::from(([203, 0, 113, 7], 41000))), "an address of examples");
        assert!(!usable_outside(SocketAddr::from(([192, 168, 1, 2], 41000))));
        assert!(!usable_outside(SocketAddr::from(([100, 64, 0, 1], 0))));
    }
}
