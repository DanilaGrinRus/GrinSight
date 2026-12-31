//! Opt-in GlauxMail transport over I2P streams, direct TCP, or punched UDP.
//! The wallet journals the outgoing sealed envelope. A receiver acknowledges only
//! after storing the authenticated ciphertext; processing and confirmation are separate.
#![allow(clippy::disallowed_methods, reason = "sockets of its own: their deadlines are those of the real network")]
mod admission;
mod crypto;
mod i2p;
mod lan;
mod punch;
mod sam;
mod store;
mod transfer;
pub(crate) use transfer::{snapshot_keys, valid_destination};
mod udp;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod tests;

pub(crate) use crypto::GlauxIdentity;
pub(crate) use punch::{Punch, Signal};
pub(crate) use udp::DEFAULT_STUN;
use crate::connection::local_seconds as now;
use crate::profile::hex;
use crypto::{destination, hash, Contact, Contacts, MAX_FRAME};
use fly_paycore_bridge::ports::{Envelope, Incoming, Mailbox, Published};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, MutexGuard, RwLock,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use store::Store;

const IO_BUDGET: Duration = Duration::from_secs(3);
const FIRST_FRAME_BUDGET: Duration = Duration::from_millis(500);
const PAYMENT_WRITE_BUDGET: Duration = Duration::from_millis(25);
const MAX_OUTBOUND_ACTIVE: usize = 2;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct GlauxPeer {
    pub(crate) key: [u8; 32],
    pub(crate) recipient: String,
    pub(crate) endpoint: Option<SocketAddr>,
    pub(crate) i2p: Option<String>,
    /// More addresses from a signed invitation, tried in this order.
    pub(crate) also: Vec<SocketAddr>,
    /// The contact's signal key for punched paths, from its invitation.
    pub(crate) signal: Option<[u8; 32]>,
}
/// The group port where wallets call out in the local network.
pub(crate) const NEARBY_GROUP_PORT: u16 = lan::PORT;
/// At most this many addresses besides the first.
pub(crate) const MAX_ALSO: usize = 3;
fn usable(endpoint: &SocketAddr) -> bool {
    !endpoint.ip().is_unspecified() && !endpoint.ip().is_multicast() && endpoint.port() != 0
}
fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid GlauxMail envelope")
}

/// Whether a contact may be signalled at this key: a point of the curve
/// (x only, as Nostr keys are) and not this wallet's own.
pub(crate) fn usable_signal(identity: &GlauxIdentity, key: &[u8; 32]) -> bool {
    let mut compressed = vec![2];
    compressed.extend_from_slice(key);
    identity.signal.as_ref() != Some(key)
        && bip32::secp256k1::PublicKey::from_sec1_bytes(&compressed).is_ok()
}

fn checked_contact(identity: &GlauxIdentity, peer: &GlauxPeer) -> Result<Contact, String> {
    let verify = ed25519_dalek::VerifyingKey::from_bytes(&peer.key)
        .map_err(|_| "invalid GlauxMail contact identity")?;
    let encrypt = peer
        .recipient
        .parse::<age::x25519::Recipient>()
        .map_err(|_| "invalid GlauxMail age recipient")?;
    let (_, words, _) =
        bech32::decode(&peer.recipient).map_err(|_| "invalid GlauxMail age recipient")?;
    let point: [u8; 32] = <Vec<u8> as bech32::FromBase32>::from_base32(&words)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("invalid GlauxMail age recipient")?;
    // Reject non-contributory recipients before wrapping a message.
    if x25519_dalek::x25519([0x42; 32], point) == [0; 32] {
        return Err("invalid GlauxMail age recipient".into());
    }
    if verify.is_weak()
        || peer.key == identity.key()
        || encrypt.to_string() != peer.recipient
        || peer.recipient == identity.recipient()
        || peer.endpoint.as_ref().is_some_and(|address| !usable(address))
        || peer.i2p.as_deref().is_some_and(|address| !sam::valid_address(address))
        || (peer.endpoint.is_none() && (peer.i2p.is_none() || !peer.also.is_empty() || peer.signal.is_some()))
        || peer.signal.as_ref().is_some_and(|key| !usable_signal(identity, key))
        || peer.also.len() > MAX_ALSO
        || !peer.also.iter().all(usable)
        || peer.endpoint.as_ref().is_some_and(|address| peer.also.contains(address))
    {
        return Err("invalid GlauxMail contact".into());
    }
    Ok(Contact {
        revoked: Arc::new(AtomicBool::new(false)),
        signal: peer.signal,
        verify,
        encrypt,
        endpoint: peer.endpoint,
        i2p: peer.i2p.clone(),
        also: peer.also.clone(),
    })
}

pub(crate) fn validate_peer(identity: &GlauxIdentity, peer: &GlauxPeer) -> Result<(), String> {
    checked_contact(identity, peer).map(drop)
}

/// Whether mail of a sender chosen by `from` waits in the inbox of this profile.
pub(crate) fn mail_waiting(
    dir: &Path,
    me: &GlauxIdentity,
    from: impl Fn(&[u8; 32]) -> bool,
) -> io::Result<bool> {
    store::waiting_from(&dir.join("glaux-mail-v1").join("inbox"), me, from)
}

/// Store a message the way the listener does after it authenticated the frame.
#[cfg(test)]
pub(crate) fn plant_mail(
    dir: &Path,
    from: &GlauxIdentity,
    to: &GlauxIdentity,
    text: &[u8],
) -> io::Result<[u8; 32]> {
    let peer = GlauxPeer {
        key: to.key(),
        recipient: to.recipient(),
        endpoint: Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
        i2p: None,
        also: Vec::new(),
        signal: None,
    };
    let peer = checked_contact(from, &peer).map_err(io::Error::other)?;
    let deadline = now().saturating_add(600);
    let frame = from.data_at(&peer, deadline, text)?;
    let id = hash(&frame);
    Store::open(dir, to.clone())?.accept(&id, deadline, &frame)?;
    Ok(id)
}

fn contacts(identity: &GlauxIdentity, peers: Vec<GlauxPeer>) -> Result<Contacts, String> {
    if peers.len() > 64 {
        return Err("too many GlauxMail contacts".into());
    }
    let mut contacts = Contacts::new();
    let mut recipients = BTreeSet::new();
    for peer in peers {
        let contact = checked_contact(identity, &peer)?;
        if !recipients.insert(peer.recipient) || contacts.insert(peer.key, contact).is_some() {
            return Err("duplicate GlauxMail contact".into());
        }
    }
    Ok(contacts)
}

/// How long one frame and its receipt may take over a punched UDP path.
const UDP_BUDGET: Duration = Duration::from_secs(20);

enum Link {
    Tcp(TcpStream),
    I2p(TcpStream, Arc<AtomicBool>),
    Udp(Box<udp::Session>),
}
struct Connection {
    link: Link,
    deadline: Instant,
}
struct Plan {
    revoked: Arc<AtomicBool>,
    to: [u8; 32],
    recipient: String,
    routes: Vec<SocketAddr>,
    sam: Option<(String, Arc<sam::Session>)>,
    closing: Arc<AtomicBool>,
    /// The contact can be told of a punched path at all.
    signalled: bool,
}
struct Dialed {
    revoked: Arc<AtomicBool>,
    connection: Connection,
    via: Via,
    recipient: String,
    connected_at: Instant,
}
enum Via {
    Tcp(SocketAddr),
    Punched,
    I2p(String),
}
type PaymentDial = JoinHandle<io::Result<Dialed>>;
enum DeliveryFailure {
    Connect,
    Unconfirmed,
}
/// When it began, the worker, and the owner's word to stop: before the frame is
/// written, and over UDP also its repeats.
type ReceiptWorker = (Instant, JoinHandle<Result<(), DeliveryFailure>>, Arc<AtomicBool>);
impl Connection {
    fn left(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "GlauxMail connection timed out")
            })
    }
    fn frame(&mut self) -> io::Result<Vec<u8>> {
        if let Link::Udp(path) = &mut self.link {
            let bytes = path.receive(self.deadline)?;
            if bytes.is_empty() || bytes.len() > MAX_FRAME {
                return Err(bad());
            }
            return Ok(bytes);
        }
        let mut len = [0; 4];
        self.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(bad());
        }
        let mut bytes = vec![0; len];
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > MAX_FRAME {
            return Err(bad());
        }
        if let Link::Udp(path) = &mut self.link {
            return path.send(bytes);
        }
        self.write_all(&u32::try_from(bytes.len()).map_err(|_| bad())?.to_be_bytes())?;
        self.write_all(bytes)
    }
    /// Over UDP: keep repeating the last frame until the other side has it.
    fn finish(&mut self) {
        if let Link::Udp(path) = &mut self.link {
            path.finish(self.deadline);
        }
    }
    fn tcp(&mut self) -> io::Result<&mut TcpStream> {
        match &mut self.link {
            Link::Tcp(stream) | Link::I2p(stream, _) => Ok(stream),
            Link::Udp(_) => Err(bad()),
        }
    }
}
impl Read for Connection {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            let left = self.left()?;
            if let Link::I2p(stream, closing) = &mut self.link {
                if closing.load(Ordering::Acquire) { return Err(io::ErrorKind::ConnectionAborted.into()); }
                stream.set_read_timeout(Some(left.min(Duration::from_millis(250))))?;
                match stream.read(b) {
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                    result => return result,
                }
            }
            let stream = self.tcp()?;
            stream.set_read_timeout(Some(left))?;
            return stream.read(b);
        }
    }
}
impl Write for Connection {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let left = self.left()?;
        let left = if let Link::I2p(_, closing) = &self.link {
            if closing.load(Ordering::Acquire) { return Err(io::ErrorKind::ConnectionAborted.into()); }
            left.min(Duration::from_secs(1))
        } else { left };
        let stream = self.tcp()?;
        stream.set_write_timeout(Some(left))?;
        stream.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp()?.flush()
    }
}
struct Shared {
    me: GlauxIdentity,
    peers: RwLock<Arc<Contacts>>,
    store: Mutex<Store>,
    closing: Arc<AtomicBool>,
    router: Option<i2p::Router>,
    direct: bool,
    /// Last address and observation time for each nearby contact.
    nearby: Mutex<lan::Nearby>,
}
impl Shared {
    fn inbox(&self) -> io::Result<MutexGuard<'_, Store>> {
        self.store.lock().map_err(|_| bad())
    }

    fn can_dial_direct(&self, contact: &Contact) -> bool {
        self.direct && contact.endpoint.is_some()
    }

    /// Whether a connection to this address may carry a frame for `to`.
    fn may_use(&self, to: &[u8; 32], contact: &Contact, endpoint: SocketAddr) -> bool {
        contact.endpoint == Some(endpoint)
            || contact.also.contains(&endpoint)
            || self.nearby.lock().is_ok_and(|nearby| nearby.get(to).is_some_and(|(at, _)| *at == endpoint))
    }
    /// Every route to a contact: where it was heard nearby, then its invitation.
    fn routes(&self, to: &[u8; 32], contact: &Contact) -> Vec<SocketAddr> {
        if !self.can_dial_direct(contact) { return Vec::new(); }
        let mut routes = Vec::new();
        if let Ok(nearby) = self.nearby.lock() {
            if let Some((at, heard)) = nearby.get(to) {
                if heard.elapsed() < lan::FORGET {
                    routes.push(*at);
                }
            }
        }
        for endpoint in contact.endpoint.into_iter().chain(contact.also.iter().copied()) {
            if !routes.contains(&endpoint) {
                routes.push(endpoint);
            }
        }
        routes
    }
    /// Call out in the local network and listen for contacts doing the same.
    fn keep_nearby(&self, port: u16, group_port: u16) {
        let Ok((socket, hearing)) = lan::socket(group_port) else { return };
        let mut next = Instant::now();
        let mut buffer = [0u8; 256];
        while !self.closing.load(Ordering::Acquire) {
            if Instant::now() >= next {
                if let Some(call) = lan::own_address().and_then(|ip| lan::beacon(&self.me, ip, port, self.me.time())) {
                    let _ = socket.send_to(&call, lan::target(group_port));
                }
                next = Instant::now().checked_add(lan::EVERY).unwrap_or_else(Instant::now);
            }
            if !hearing {
                thread::sleep(Duration::from_millis(400));
                continue;
            }
            let Ok((size, from)) = socket.recv_from(&mut buffer) else { continue };
            let Some(call) = buffer.get(..size) else { continue };
            let found = self.peers.read().ok().and_then(|peers| lan::read(call, from, &peers, self.me.time()));
            if let Some((key, address)) = found {
                if let Ok(mut nearby) = self.nearby.lock() {
                    // A contact newly heard hears this wallet back at once.
                    if nearby.insert(key, (address, Instant::now())).is_none() {
                        next = Instant::now();
                    }
                }
            }
        }
    }
    fn receive(&self, stream: TcpStream, accepted: Instant, authenticated: impl FnOnce([u8; 32])) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        let mut socket = Connection {
            link: Link::Tcp(stream),
            deadline: accepted.checked_add(FIRST_FRAME_BUDGET).ok_or_else(bad)?,
        };
        let frame = socket.frame()?;
        socket.deadline = accepted.checked_add(IO_BUDGET).ok_or_else(bad)?;
        self.accept_frame(&mut socket, &frame, |from| {
            authenticated(from);
            Ok(())
        })
    }
    /// A frame over a punched path: only from the contact that asked for it.
    fn receive_punched(&self, mut path: udp::Session, from: &[[u8; 32]]) -> io::Result<()> {
        let start = Instant::now();
        path.punch(start.checked_add(punch::PUNCH_WAIT).ok_or_else(bad)?)?;
        let mut socket = Connection {
            link: Link::Udp(Box::new(path)),
            deadline: Instant::now().checked_add(UDP_BUDGET).ok_or_else(bad)?,
        };
        let frame = socket.frame()?;
        self.accept_frame(&mut socket, &frame, |sender| if from.contains(&sender) { Ok(()) } else { Err(bad()) })?;
        socket.finish();
        Ok(())
    }
    fn accept_frame(
        &self,
        socket: &mut Connection,
        frame: &[u8],
        authenticated: impl FnOnce([u8; 32]) -> io::Result<()>,
    ) -> io::Result<()> {
        let _active = transfer::Activity::start(&self.me)?;
        let ack = {
            let peers = self.peers.read().map_err(|_| bad())?;
            let message = self.me.open(&peers, frame, false)?;
            let peer = peers.get(&message.from).ok_or_else(bad)?;
            if peer.endpoint.is_none() && !matches!(socket.link, Link::I2p(..)) { return Err(bad()); }
            std::str::from_utf8(&message.body).map_err(|_| bad())?;
            authenticated(message.from)?;
            let id = hash(frame);
            self.inbox()?.accept(&id, message.deadline, frame)?;
            self.me.ack(peer, &id, message.deadline)?
        };
        socket.send(&ack)
    }
}

pub(crate) struct GlauxMailbox {
    shared: Arc<Shared>,
    listener: Option<JoinHandle<()>>,
    sam_worker: Option<JoinHandle<()>>,
    calling: Option<JoinHandle<()>>,
    punch: Option<Arc<Punch>>,
    answering: Vec<([u8; 32], JoinHandle<()>)>,
    cursor: Option<[u8; 32]>,
    problem: Option<String>,
    inbox_scan_failed: bool,
    sending: BTreeMap<[u8; 32], ReceiptWorker>,
    // These workers own only a public endpoint, never a frame or wallet keys.
    dialing: BTreeMap<[u8; 32], PaymentDial>,
}
impl GlauxMailbox {
    #[cfg(test)]
    pub(crate) fn start(
        me: GlauxIdentity,
        listen: SocketAddr,
        peers: Vec<GlauxPeer>,
        data_dir: &Path,
    ) -> Result<Self, String> {
        Self::start_on(me, &[listen], peers, data_dir, None, None)
    }
    /// Listen on every address that can be opened; at least one must open.
    /// IPv6 goes first: where one socket also takes IPv4, the IPv4 one is
    /// then refused as taken and is not needed.
    /// `nearby`: the port to call out in the local network, and the group
    /// port to use; none keeps the wallet silent there.
    #[cfg(test)]
    pub(crate) fn start_on(
        me: GlauxIdentity,
        listen: &[SocketAddr],
        peers: Vec<GlauxPeer>,
        data_dir: &Path,
        nearby: Option<(u16, u16)>,
        stun: Option<Vec<String>>,
    ) -> Result<Self, String> {
        Self::start_routed(me, listen, peers, data_dir, nearby, stun, None)
    }
    pub(crate) fn start_routed(
        me: GlauxIdentity,
        listen: &[SocketAddr],
        peers: Vec<GlauxPeer>,
        data_dir: &Path,
        nearby: Option<(u16, u16)>,
        stun: Option<Vec<String>>,
        sam_port: Option<u16>,
    ) -> Result<Self, String> {
        if listen.is_empty() && (sam_port.is_none() || nearby.is_some() || stun.is_some()) {
            return Err("Invalid GlauxMail listener mode".into());
        }
        // The punched path shares the listener's port number, over UDP.
        let port = listen.first().map(SocketAddr::port);
        let peers = contacts(&me, peers)?;
        let store =
            Store::open(data_dir, me.clone()).map_err(|_| "GlauxMail storage unavailable")?;
        let mut listeners = Vec::new();
        for address in listen {
            if let Ok(listener) = TcpListener::bind(address) {
                listener
                    .set_nonblocking(true)
                    .map_err(|_| "GlauxMail listener unavailable")?;
                listeners.push(listener);
            }
        }
        if !listen.is_empty() && listeners.is_empty() {
            return Err("GlauxMail cannot listen on the chosen address".into());
        }
        let shared = Arc::new(Shared {
            me,
            peers: RwLock::new(Arc::new(peers)),
            store: Mutex::new(store),
            closing: Arc::new(AtomicBool::new(false)),
            direct: !listeners.is_empty(),
            router: sam_port.map(|_| i2p::Router::default()),
            nearby: Mutex::new(lan::Nearby::new()),
        });
        let sam_worker = sam_port.map(|port|
            i2p::Router::start(shared.clone(), port, data_dir.to_owned())
        ).transpose().map_err(|_| "GlauxMail I2P worker could not start")?;
        let calling = nearby.and_then(|(port, group_port)| {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("glauxmail-nearby".into())
                .spawn(move || shared.keep_nearby(port, group_port))
                .ok()
        });
        let shared_listener = Arc::clone(&shared);
        let worker = if listeners.is_empty() { None } else { Some(thread::Builder::new()
            .name("glauxmail-listen".into())
            .spawn(move || {
                let mut serving: Vec<(std::net::IpAddr, JoinHandle<Option<[u8; 32]>>)> = Vec::new();
                let mut admission = admission::Admission::default();
                while !shared_listener.closing.load(Ordering::Acquire) {
                    for (group, worker) in serving.extract_if(.., |(_, worker)| worker.is_finished()) {
                        if let Ok(Some(contact)) = worker.join() {
                            admission.authenticated(group, contact);
                        }
                    }
                    if serving.len() < admission::MAX_ACTIVE {
                        if let Some((stream, remote)) = listeners.iter().find_map(|l| l.accept().ok()) {
                            let accepted = Instant::now();
                            let group = admission::group(remote.ip());
                            let (has_slot, announced) = shared_listener.peers.read().map_or((false, false), |peers| {
                                let announced = |group| peers.values().any(|contact| {
                                    contact.endpoint.iter().chain(&contact.also).any(|at| admission::group(at.ip()) == group)
                                });
                                (admission.has_slot(group, serving.iter().map(|(ip, _)| *ip), |key| peers.contains_key(key), announced),
                                    announced(group))
                            });
                            if !admission.allow(group, announced, accepted)
                                || !has_slot
                            {
                                drop(stream);
                                thread::sleep(Duration::from_millis(5));
                                continue;
                            }
                            let state = Arc::clone(&shared_listener);
                            if let Ok(task) = thread::Builder::new()
                                .name("glauxmail-in".into())
                                .spawn(move || {
                                    let mut authenticated = None;
                                    let _ = state.receive(stream, accepted, |contact| authenticated = Some(contact));
                                    authenticated
                                })
                            {
                                serving.push((group, task));
                            }
                            continue;
                        }
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                for (_, task) in serving {
                    let _ = task.join();
                }
            })
            .map_err(|_| {
                shared.closing.store(true, Ordering::Release);
                if let Some(job) = &sam_worker { job.thread().unpark(); }
                "GlauxMail listener could not start"
            })?) };
        let punch = port.zip(stun).and_then(|(port, servers)| Punch::open(port, servers).ok());
        Ok(Self {
            shared,
            listener: worker,
            sam_worker,
            calling,
            punch,
            answering: Vec::new(),
            cursor: None,
            problem: None,
            inbox_scan_failed: false,
            sending: BTreeMap::new(),
            dialing: BTreeMap::new(),
        })
    }
    pub(crate) fn i2p_status(&self) -> (&'static str, String) {
        self.shared.router.as_ref().map_or(("off", String::new()), i2p::Router::status)
    }
    pub(crate) fn current_problem(&self) -> Option<&str> {
        match self.inbox_status() {
            (_, Some("inbox_read_retry")) => Some("GlauxMail: inbox read will be retried"),
            (true, _) => Some("GlauxMail: a damaged inbox entry requires attention"),
            _ => self.problem.as_deref(),
        }
    }
    pub(crate) fn discovering_nearby(&self) -> bool {
        self.calling.as_ref().is_some_and(|worker| !worker.is_finished())
    }

    pub(crate) fn inbox_status(&self) -> (bool, Option<&'static str>) {
        let Ok(store) = self.shared.inbox() else {
            return (false, Some("inbox_read_retry"));
        };
        store.inbox_status(self.inbox_scan_failed)
    }
    pub(crate) fn archive_damaged(&self) -> io::Result<usize> {
        self.shared.inbox()?.archive_damaged()
    }
    pub(crate) fn offline_inbox(
        dir: &Path,
        me: &GlauxIdentity,
        archive: bool,
    ) -> io::Result<(usize, (bool, Option<&'static str>))> {
        if !dir.join("glaux-mail-v1").try_exists()? {
            return Ok((0, (false, None)));
        }
        let mut store = Store::open(dir, me.clone())?;
        let count = if archive { store.archive_damaged()? } else { 0 };
        Ok((count, store.inbox_status(false)))
    }
    /// Finish the waiting mail of removed contacts, see `Store::retire`.
    pub(crate) fn retire(&self, removed: impl Fn(&[u8; 32]) -> bool) -> io::Result<()> {
        self.shared.inbox()?.retire(removed)
    }
    /// The same while the listener is off. None means there is no inbox yet.
    pub(crate) fn retire_offline(
        dir: &Path,
        me: &GlauxIdentity,
        removed: impl Fn(&[u8; 32]) -> bool,
    ) -> io::Result<Option<(bool, Option<&'static str>)>> {
        if !dir.join("glaux-mail-v1").try_exists()? {
            return Ok(None);
        }
        let store = Store::open(dir, me.clone())?;
        store.retire(removed)?;
        Ok(Some(store.inbox_status(false)))
    }
    pub(crate) fn confirmed_time(&self, time: u64) {
        if let Ok(mut store) = self.shared.inbox() {
            store.note_time(time);
        }
    }
    pub(crate) fn update_peers(&mut self, peers: Vec<GlauxPeer>) -> Result<(), String> {
        let mut peers = contacts(&self.shared.me, peers)?;
        let mut current = self.shared.peers.write().map_err(|_| "GlauxMail contacts unavailable")?;
        // A dial can outlive its invitation by minutes. Revoke that generation
        // even if the same key is subsequently added back. Keep unrelated dials.
        for (key, old) in current.iter() {
            if let Some(new) = peers.get_mut(key).filter(|new| {
                new.encrypt.to_string() == old.encrypt.to_string() && new.endpoint == old.endpoint
                    && new.also == old.also && new.i2p == old.i2p && new.signal == old.signal
            }) {
                new.revoked = old.revoked.clone();
            } else {
                old.revoked.store(true, Ordering::Release);
                if let Ok(mut nearby) = self.shared.nearby.lock() { nearby.remove(key); }
            }
        }
        *current = Arc::new(peers);
        Ok(())
    }
    fn peers(&self) -> io::Result<Arc<Contacts>> {
        self.shared
            .peers
            .read()
            .map(|p| Arc::clone(&p))
            .map_err(|_| bad())
    }
    fn peer_route(shared: &Shared, e: &Envelope) -> io::Result<Plan> {
        let (to, _) = destination(e)?;
        if shared.closing.load(Ordering::Acquire) {
            return Err(bad());
        }
        let contacts = Arc::clone(&*shared.peers.read().map_err(|_| bad())?);
        let peer = contacts.get(to).ok_or_else(bad)?;
        Ok(Plan {
            revoked: peer.revoked.clone(),
            to: *to,
            recipient: peer.encrypt.to_string(),
            routes: shared.routes(to, peer),
            sam: peer.i2p.clone().zip(shared.router.as_ref().and_then(i2p::Router::session)),
            closing: shared.closing.clone(),
            signalled: peer.signal.is_some(),
        })
    }

    fn connect(punch: Option<Arc<Punch>>, plan: Plan) -> io::Result<Dialed> {
        let Plan { to, routes, recipient, sam, closing, revoked, signalled } = plan;
        let cancelled = || closing.load(Ordering::Acquire) || revoked.load(Ordering::Acquire);
        if cancelled() { return Err(io::ErrorKind::ConnectionAborted.into()); }
        if let Some((address, session)) = sam {
            match session.connect(&address, &revoked) {
                Ok(socket) => return Ok(Dialed {
                    revoked: revoked.clone(),
                    connection: i2p::stream(socket, closing)?,
                    via: Via::I2p(address),
                    connected_at: Instant::now(),
                    recipient,
                }),
                Err(error) if routes.is_empty() || cancelled() || error.kind() == io::ErrorKind::WouldBlock => return Err(error),
                Err(_) => {}
            }
        }
        // No direct address was authorised by both sides. In particular, never
        // dial a nearby address or a punched path for an I2P-only contact.
        if routes.is_empty() { return Err(io::ErrorKind::NotConnected.into()); }
        let mut failure = io::Error::new(io::ErrorKind::NotConnected, "no GlauxMail route");
        for endpoint in routes {
            if cancelled() { return Err(io::ErrorKind::ConnectionAborted.into()); }
            match TcpStream::connect_timeout(&endpoint, IO_BUDGET) {
                Ok(stream) => {
                    let connected_at = Instant::now();
                    let deadline = connected_at.checked_add(IO_BUDGET).ok_or_else(bad)?;
                    return Ok(Dialed {
                        revoked: revoked.clone(),
                        connection: Connection { link: Link::Tcp(stream), deadline },
                        via: Via::Tcp(endpoint),
                        recipient,
                        connected_at,
                    });
                }
                Err(error) => failure = error,
            }
        }
        if let Some(punch) = punch.filter(|_| signalled) {
            if cancelled() { return Err(io::ErrorKind::ConnectionAborted.into()); }
            let path = punch.dial_current(to, &revoked)?;
            path.peer().ok_or_else(bad)?;
            let connected_at = Instant::now();
            return Ok(Dialed {
                revoked: revoked.clone(),
                connection: Connection {
                    link: Link::Udp(Box::new(path)),
                    deadline: connected_at.checked_add(UDP_BUDGET).ok_or_else(bad)?,
                },
                via: Via::Punched,
                recipient,
                connected_at,
            });
        }
        Err(failure)
    }
    /// The punched path, for the wallet's signal channel.
    pub(crate) fn punch(&self) -> Option<Arc<Punch>> {
        self.punch.clone()
    }
    /// Stop outstanding punched sessions and STUN without closing TCP or LAN discovery.
    pub(crate) fn stop_punch(&mut self) {
        if let Some(punch) = self.punch.take() {
            punch.close();
        }
    }

    pub(crate) fn start_punch(&mut self, port: u16, servers: Vec<String>) -> io::Result<()> {
        self.punch = Some(Punch::open(port, servers)?);
        Ok(())
    }
    /// A contact offered a punched path: answer it and wait for its frame.
    /// `from`: every contact who named the signal key the offer came from. One
    /// of them can have named the key of another, so who it is is told by the
    /// message itself, which its sender signs.
    pub(crate) fn accept_punch(&mut self, from: &[[u8; 32]], session: [u8; 16], peer: SocketAddr) -> bool {
        self.answering.retain(|(_, worker)| !worker.is_finished());
        let Ok(peers) = self.peers() else { return false };
        let from: Vec<[u8; 32]> = from.iter().copied().filter(|key| peers.contains_key(key)).collect();
        let Some(first) = from.first().copied() else { return false };
        // One contact does not take every path (its next message may come while
        // the last one ends), and a place stays free for this wallet's own dial.
        if self.answering.iter().filter(|(contact, _)| from.contains(contact)).count() >= 2 || self.answering.len().saturating_add(1) >= udp::MAX_SESSIONS {
            return false;
        }
        let Some(punch) = self.punch.as_ref() else { return false };
        // the answer goes to the key they share
        let Ok(path) = punch.accept(first, session, peer) else { return false };
        let shared = Arc::clone(&self.shared);
        let Ok(active) = transfer::Activity::start(&shared.me) else { return false };
        match thread::Builder::new()
            .name("glauxmail-punched".into())
            .spawn(move || {
                let _active = active;
                let _ = shared.receive_punched(path, &from);
            }) {
            Ok(worker) => {
                self.answering.push((first, worker));
                true
            }
            Err(_) => false,
        }
    }
    fn write_frame(
        shared: &Shared,
        e: &Envelope,
        mut ready: Dialed,
        payment: bool,
    ) -> io::Result<Connection> {
        let (to, cipher) = destination(e)?;
        let deadline = ready.connection.deadline;
        if payment {
            let first_frame = ready
                .connected_at
                .checked_add(if matches!(ready.via, Via::I2p(_)) { i2p::FIRST } else { FIRST_FRAME_BUDGET })
                .ok_or_else(bad)?;
            let short_write = Instant::now()
                .checked_add(PAYMENT_WRITE_BUDGET)
                .ok_or_else(bad)?;
            ready.connection.deadline = first_frame.min(short_write);
        }
        {
            let current = shared.peers.try_read().map_err(|_| bad())?;
            if shared.closing.load(Ordering::Acquire)
                || ready.revoked.load(Ordering::Acquire)
                || !current.get(to).is_some_and(|p| {
                    p.encrypt.to_string() == ready.recipient && match &ready.via {
                        Via::Tcp(addr) => shared.can_dial_direct(p) && shared.may_use(to, p, *addr),
                        Via::Punched => shared.can_dial_direct(p),
                        Via::I2p(addr) => shared.router.is_some() && p.i2p.as_ref() == Some(addr),
                    }
                })
            {
                return Err(bad());
            }
            // A slow dial can cross the expiry boundary, including for S2
            // and chat. Never hold the inbox mutex during network I/O.
            if e.expires_at <= shared.me.time() || shared.inbox()?.terminal_expiry(e.expires_at)? {
                return Err(io::ErrorKind::TimedOut.into());
            }
            ready.connection.send(cipher)?;
        }
        ready.connection.deadline = deadline;
        Ok(ready.connection)
    }
    pub(crate) fn payment_dial(&self, id: &[u8; 32]) -> Option<bool> {
        self.dialing.get(id).map(JoinHandle::is_finished)
    }
    pub(crate) fn discard_ready_dial(&mut self, id: &[u8; 32]) {
        if self.payment_dial(id) == Some(true) {
            self.dialing.remove(id);
        }
    }
    fn read_receipt(shared: &Shared, e: &Envelope, mut connection: Connection) -> io::Result<()> {
        let (to, _) = destination(e)?;
        let frame = connection.frame()?;
        let contacts = shared.peers.read().map_err(|_| bad())?;
        let ack = shared.me.open(&contacts, &frame, true)?;
        if &ack.from != to || ack.body.as_slice() != e.event_id || ack.deadline != e.expires_at {
            return Err(bad());
        }
        Ok(())
    }
    fn get_incoming(&mut self) -> io::Result<Option<Incoming>> {
        self.shared.inbox()?.retry_quarantine();
        for _ in 0..8 {
            let next = self.shared.inbox()?.next(self.cursor.as_ref())?;
            let Some((id, entry)) = next else {
                self.cursor = None;
                return Ok(None);
            };
            self.cursor = Some(id);
            let Some(m) = entry else { continue };
            if !self.peers()?.contains_key(&m.from) {
                continue;
            }
            return Ok(Some(Incoming {
                id,
                from: m.from,
                text: std::str::from_utf8(&m.body).map_err(|_| bad())?.into(),
            }));
        }
        Ok(None)
    }
    fn delivery_window(&mut self, expires: u64, local: u64) -> Option<Published> {
        let terminal = self.shared.inbox().and_then(|s| s.terminal_expiry(expires));
        match terminal {
            Ok(true) => {
                self.problem = Some(
                    "GlauxMail: the delivery window expired according to confirmed time".into(),
                );
                Some(Published::Expired)
            }
            Err(_) => {
                self.problem = Some("GlauxMail: could not persist confirmed time".into());
                Some(Published::Busy)
            }
            Ok(false) if expires <= local => {
                self.problem = Some("GlauxMail: delivery window elapsed on the device clock; waiting for confirmed time".into());
                Some(Published::Busy)
            }
            Ok(false) => None,
        }
    }
    fn store_reply(&self, id: &[u8; 32], text: &str) -> io::Result<Envelope> {
        let peers = self.peers()?;
        let store = self.shared.inbox()?;
        let frame = store.pending(id)?;
        if &hash(&frame) != id {
            return Err(bad());
        }
        let incoming = self.shared.me.authenticate(&frame, false)?;
        let reply = self
            .shared
            .me
            .data(peers.get(&incoming.from).ok_or_else(bad)?, text)?;
        store.save_reply(id, &reply)?;
        Ok(reply)
    }
    /// Collect an already authenticated receipt even when its window just
    /// closed. This path cannot schedule a dial or submit a frame.
    pub(crate) fn poll_receipt(&mut self, event: &[u8; 32]) -> Option<Published> {
        if !self.sending.get(event)?.1.is_finished() {
            return Some(Published::Busy);
        }
        let (_, worker, _) = self.sending.remove(event)?;
        match worker.join() {
            Ok(Ok(())) => {
                self.problem = None;
                Some(Published::Accepted)
            }
            failed => {
                self.problem = Some(match failed {
                    Ok(Err(DeliveryFailure::Connect)) => "GlauxMail: could not connect to the contact",
                    _ => "GlauxMail: no authenticated receipt from the contact",
                }.into());
                Some(Published::Unknown)
            }
        }
    }
    fn dispatch(&mut self, e: &Envelope, wallet_payment: bool) -> Published {
        if let Some(result) = self.poll_receipt(&e.event_id) {
            return result;
        }
        if let Some(result) = self.delivery_window(e.expires_at, self.shared.me.time()) {
            self.discard_ready_dial(&e.event_id);
            return result;
        }
        let ready = if wallet_payment && self.payment_dial(&e.event_id) == Some(true) {
            match self
                .dialing
                .remove(&e.event_id)
                .and_then(|w| w.join().ok())
                .and_then(Result::ok)
            {
                Some(socket) => Some(socket),
                None => {
                    self.problem = Some("GlauxMail: could not connect to the contact".into());
                    return Published::Unknown;
                }
            }
        } else {
            None
        };
        if ready.is_none() {
            let active = self
                .sending
                .values()
                .filter(|(_, w, _)| !w.is_finished())
                .count();
            if self.dialing.contains_key(&e.event_id)
                || self.dialing.len().saturating_add(active) >= MAX_OUTBOUND_ACTIVE
            {
                return Published::Busy;
            }
            // A queued envelope can outlive the local router. No dial has
            // failed yet, so bootstrap must not grow the peer's retry delay.
            if self.shared.router.as_ref().is_some_and(|router| router.session().is_none()) {
                let Ok((to, _)) = destination(e) else { return Published::Unknown };
                let Ok(peers) = self.peers() else { return Published::Unknown };
                let Some(peer) = peers.get(to) else { return Published::Unknown };
                if peer.i2p.is_some() && !self.shared.can_dial_direct(peer) {
                    return Published::Busy;
                }
            }
            if wallet_payment {
                let Ok(plan) = Self::peer_route(&self.shared, e) else {
                    return Published::Unknown;
                };
                let punch = self.punch.clone();
                let Ok(active) = transfer::Activity::start(&self.shared.me) else { return Published::Busy };
                match thread::Builder::new()
                    .name("glauxmail-connect".into())
                    .spawn(move || {
                        let _active = active;
                        Self::connect(punch, plan)
                    })
                {
                    Ok(w) => {
                        self.dialing.insert(e.event_id, w);
                    }
                    Err(_) => {
                        self.problem = Some("GlauxMail connection worker is unavailable".into());
                    }
                }
                return Published::Busy;
            }
        }
        if self.sending.len() >= 16 {
            // A caller may abandon an item. Forget only finished work. A later
            // retry still has the journalled envelope and the peer deduplicates it.
            let retired = self
                .sending
                .iter()
                .filter(|(_, (_, w, _))| w.is_finished())
                .min_by_key(|(_, (at, _, _))| *at)
                .map(|(id, _)| *id);
            if let Some(id) = retired {
                self.sending.remove(&id);
            } else {
                return Published::Busy;
            }
        }
        let shared = Arc::clone(&self.shared);
        let envelope = e.clone();
        let Ok(active) = transfer::Activity::start(&shared.me) else { return Published::Busy };
        // A fresh eligibility check in the wallet's serialized pump authorizes
        // an outgoing S1 only for this call. No S1-writing worker survives it.
        let sent = if let Some(ready) = ready {
            match Self::write_frame(&shared, e, ready, true) {
                Ok(connection) => Some(connection),
                Err(_) => {
                    self.problem =
                        Some("GlauxMail: no authenticated receipt from the contact".into());
                    return Published::Unknown;
                }
            }
        } else {
            None
        };
        let punch = self.punch.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        match thread::Builder::new()
            .name("glauxmail-out".into())
            .spawn(move || {
                let _active = active;
                let connection = match sent {
                    Some(connection) => connection,
                    None => {
                        let mut dialed = Self::peer_route(&shared, &envelope)
                            .and_then(|plan| Self::connect(punch, plan))
                            .map_err(|_| DeliveryFailure::Connect)?;
                        if stopped.load(Ordering::Acquire) { return Err(DeliveryFailure::Unconfirmed); }
                        if let Link::Udp(path) = &mut dialed.connection.link { path.stop_with(&stopped); }
                        Self::write_frame(&shared, &envelope, dialed, false)
                            .map_err(|_| DeliveryFailure::Unconfirmed)?
                    }
                };
                Self::read_receipt(&shared, &envelope, connection)
                    .map_err(|_| DeliveryFailure::Unconfirmed)
            }) {
            Ok(worker) => {
                self.sending.insert(e.event_id, (Instant::now(), worker, stop));
            }
            Err(_) => {
                self.problem = Some("GlauxMail delivery worker is unavailable".into());
            }
        }
        Published::Busy
    }
}
impl Mailbox for GlauxMailbox {
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        let peers = self.peers().map_err(|_| "GlauxMail contacts unavailable")?;
        let peer = peers.get(to).ok_or("GlauxMail contact unavailable")?;
        if !self.shared.can_dial_direct(peer)
            && (peer.i2p.is_none() || self.shared.router.as_ref().and_then(i2p::Router::session).is_none())
        {
            return Err("GlauxMail has no available route for this contact".into());
        }
        self.shared.me.data(peer, text)
            .map_err(|_| "GlauxMail could not seal the message".into())
    }
    fn publish(&mut self, e: &Envelope) -> Published {
        self.dispatch(e, true)
    }
    fn publish_chat(&mut self, e: &Envelope) -> Published {
        self.dispatch(e, false)
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        let pending = self.get_incoming();
        self.inbox_scan_failed = pending.is_err();
        pending.ok().flatten()
    }
    fn owns_incoming(&mut self, id: &[u8; 32]) -> Result<bool, String> {
        self.shared
            .inbox()
            .and_then(|store| store.owns(id))
            .map_err(|_| "GlauxMail inbox unavailable".into())
    }
    fn incoming_info(&mut self, id: &[u8; 32]) -> Result<(bool, Option<u64>), String> {
        self.shared
            .inbox()
            .and_then(|store| Ok((store.reply(id)?.is_some(), store.answered_until(id).unwrap_or_default())))
            .map_err(|_| "GlauxMail inbox unavailable".into())
    }
    fn finish_incoming(&mut self, id: &[u8; 32]) -> Result<(), String> {
        self.shared
            .inbox()
            .map_err(|_| "GlauxMail inbox unavailable")?
            .done(id)
            .map_err(|_| "GlauxMail inbox update failed".to_string())
    }
    fn done(&mut self, id: &[u8; 32]) {
        if self.finish_incoming(id).is_err() {
            self.problem = Some("GlauxMail inbox update failed".into());
        }
    }
    fn stop_reply(&mut self, id: &[u8; 32]) {
        let Ok(Some(reply)) = self.shared.inbox().and_then(|s| s.reply(id)) else { return };
        if let Some((_, _, stop)) = self.sending.get(&reply.event_id) {
            stop.store(true, Ordering::Release);
        }
    }
    fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> {
        let stored = self.shared.inbox().and_then(|s| s.reply(id));
        match stored {
            Ok(Some(e)) => Some(self.dispatch(&e, false)),
            Ok(None) => None,
            Err(_) => Some(Published::Busy),
        }
    }
    fn reply(&mut self, id: &[u8; 32], text: &str) -> Published {
        if let Some(out) = self.resend_reply(id) {
            return out;
        }
        match self.store_reply(id, text) {
            Ok(e) => self.dispatch(&e, false),
            Err(_) => Published::Busy,
        }
    }
    fn problem(&mut self) -> Option<String> {
        self.current_problem().map(str::to_owned)
    }
}
impl Drop for GlauxMailbox {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::Release);
        if let Some(worker) = self.sam_worker.take() {
            worker.thread().unpark();
            if let Some(session) = self.shared.router.as_ref().and_then(i2p::Router::session) { session.close(); }
            let _ = worker.join();
        }
        // Punched paths end at once, so no worker waits on one.
        self.stop_punch();
        for (_, answering) in std::mem::take(&mut self.answering) {
            let _ = answering.join();
        }
        for (_, dial) in std::mem::take(&mut self.dialing) {
            let _ = dial.join();
        }
        for (_, (_, worker, _)) in std::mem::take(&mut self.sending) {
            let _ = worker.join();
        }
        if let Some(t) = self.listener.take() {
            let _ = t.join();
        }
        if let Some(t) = self.calling.take() {
            let _ = t.join();
        }
    }
}
