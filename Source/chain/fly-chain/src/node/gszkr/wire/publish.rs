//! A listener holds a single immutable snapshot. Neither late files nor
//! fallback to another generation can change it during a transfer.
use super::*;
use crate::node::gszkr::server::Lan;
use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv6Addr, TcpListener},
    sync::{Mutex, MutexGuard, OnceLock},
    thread,
};

/// Connections answered at the same time, in total and for one address.
/// All of them share the upload rate, so even the largest file still fits in FILE.
const ANSWERS: usize = 6;
const ANSWERS_PER_SOURCE: usize = 2;
/// Connections that wait for a place, in total and for one address: several
/// receivers can stand behind one. Nothing is read from them meanwhile.
const QUEUE: usize = 12;
const QUEUE_PER_SOURCE: usize = 4;
/// Longer than the largest file takes beside three others. Whoever gave up
/// meanwhile is let go when its turn comes.
const QUEUE_WAIT: Duration = Duration::from_secs(10);

fn instance() -> io::Result<[u8; 16]> {
    static INSTANCE: OnceLock<[u8; 16]> = OnceLock::new();
    if let Some(id) = INSTANCE.get() {
        return Ok(*id);
    }
    let mut id = [0; 16];
    getrandom::getrandom(&mut id).map_err(|_| io::Error::other("GSZKR instance"))?;
    Ok(*INSTANCE.get_or_init(|| id))
}

struct Snapshot<'a> {
    v2: Offer,
    v1: Option<Offer>,
    m3: &'a [u8],
    m5: &'a [u8],
    m51: (Part, &'a [u8]),
    m6: (Part, &'a [u8]),
    whole: usize,
}

impl<'a> Snapshot<'a> {
    // The owner supplied already verified M6 bytes for this exact header.
    // Transport bounds can be tighter than local import bounds.
    fn new(pair: &'a VerifiedPair, range: &'a [u8]) -> io::Result<Self> {
        let (m3, m5) = pair.export_bytes();
        let (_, history) = pair
            .export_history()
            .ok_or_else(|| invalid("GSZKR no M5.1"))?;
        if !Version::V2.accepts_range(range) {
            return Err(invalid("GSZKR incompatible M6"));
        }
        let v2 = Offer::from_pair(pair, Version::V2)?;
        v2.check_boundary()?;
        let v1 = Version::V1
            .accepts_range(range)
            .then(|| Offer::new(pair))
            .transpose()?;
        let m51 = Part::new(history)?;
        let m6 = Part::new(range)?;
        m51.length(grin_kernel_verify::history::LIMIT)?;
        m6.length(grin_rangeproof_verify::MAX_POINT_BYTES)?;
        // Each component is at most 3 MiB. Include both reply header formats.
        let whole = [m3.len(), m5.len(), history.len(), range.len()]
            .into_iter()
            .try_fold(2 * (43 + 79), usize::checked_add)
            .ok_or_else(|| invalid("GSZKR reply size"))?;
        Ok(Self {
            v2,
            v1,
            m3,
            m5,
            m51: (m51, history),
            m6: (m6, range),
            whole,
        })
    }

    fn respond(&self, stream: &mut Channel<'_>) -> io::Result<u8> {
        let (version, kind) = read_header(stream)?;
        let offer = match version {
            Version::V1 => self.v1.ok_or_else(|| invalid("GSZKR no v1 set"))?,
            Version::V2 => self.v2,
        };
        let mut reply = version.header(kind | REPLY);
        match kind {
            CATALOG => {
                let catalog = offer.catalog();
                stream.allow_complete(catalog.len().saturating_add(self.whole))?;
                return stream.reply(&catalog, &[]).map(|()| kind);
            }
            HELLO if version == Version::V2 => {
                reply.extend(instance()?);
                reply.extend(self.v1.map_or(0, |v| v.height).to_be_bytes());
                reply.extend(offer.catalog());
                stream.allow_complete(reply.len().saturating_add(self.whole))?;
                return stream.reply(&reply, &[]).map(|()| kind);
            }
            M3 | M5 | M6 | M51 => {}
            _ => return Err(invalid("GSZKR unsupported request")),
        }
        if fixed::<32>(stream)? != offer.id {
            return Err(invalid("GSZKR stale offer"));
        }
        let (part, body) = match kind {
            M3 => (offer.m3, self.m3),
            M5 => (offer.m5, self.m5),
            M6 => self.m6,
            M51 => self.m51,
            _ => return Err(invalid("GSZKR unsupported request")),
        };
        if matches!(kind, M6 | M51) {
            reply.extend(part.size.to_be_bytes());
            reply.extend(part.digest);
        }
        reply.extend(offer.id);
        reply.extend(part.size.to_be_bytes());
        stream.reply(&reply, body).map(|()| kind)
    }
}

/// One IPv4 address or one IPv6 /64, which a single host can fill on its own.
fn source(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => {
            let [a, b, c, d, ..] = ip.segments();
            Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0).into()
        }
        ip => ip,
    }
}

/// Whether the other side closed a connection that waited. Reads nothing.
fn gone(socket: &TcpStream) -> bool {
    match socket.set_nonblocking(true).and_then(|()| socket.peek(&mut [0; 1])) {
        Ok(n) => n == 0,
        Err(e) => e.kind() != io::ErrorKind::WouldBlock,
    }
}

/// What the listener and the threads answering its connections share.
#[derive(Default)]
struct Desk {
    active: Vec<IpAddr>,
    advertised: Option<Instant>,
    outstanding: Vec<u8>,
}

impl Desk {
    fn admit(&mut self, source: IpAddr) -> bool {
        let same = self.active.iter().filter(|a| **a == source).count();
        if self.active.len() >= ANSWERS || same >= ANSWERS_PER_SOURCE {
            return false;
        }
        self.active.push(source);
        true
    }

    fn finish(&mut self, source: IpAddr, answered: Option<u8>) {
        if let Some(at) = self.active.iter().position(|a| *a == source) {
            self.active.swap_remove(at);
        }
        match answered {
            Some(CATALOG | HELLO) => {
                self.advertised = Some(Instant::now());
                self.outstanding = vec![M3, M5, M6, M51];
            }
            Some(kind) => self.outstanding.retain(|k| *k != kind),
            None => {}
        }
    }

    fn nothing_promised(&self) -> bool {
        self.outstanding.is_empty() || self.advertised.is_none_or(|t| t.elapsed() >= ROUND)
    }
}

fn locked(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(|e| e.into_inner())
}

pub(in crate::node::gszkr) fn serve_scoped(
    listener: TcpListener,
    pair: &VerifiedPair,
    range: &[u8],
    stop: &AtomicBool,
    traffic: &Traffic,
    lan: Option<&Lan>,
) -> io::Result<()> {
    let _slot = traffic.acquire_upload()?;
    fly_chain_headers::Net::Main.enter();
    let snapshot = Snapshot::new(pair, range)?;
    listener.set_nonblocking(true)?;
    // Keep the listener available to finish serving a catalog just issued
    // near the quota. No new catalog is issued without a complete set budget.
    let desk = Mutex::new(Desk::default());
    let (desk, snapshot) = (&desk, &snapshot);
    // The scope returns only after every answer has ended, so the slot, the
    // port and the snapshot are never released while a thread still uses them.
    let mut queue: VecDeque<(TcpStream, IpAddr, Instant)> = VecDeque::new();
    thread::scope(|scope| {
        let serve = |socket: TcpStream, source: IpAddr| {
            let answer = move || {
                let mut stream = deadline(REQUEST)
                    .and_then(|end| Channel::new(socket, stop, traffic, end));
                // A malformed request or disconnected client cannot stop the listener.
                let answered = stream.as_mut().ok().and_then(|stream| {
                    stream.lan = lan;
                    snapshot.respond(stream).ok()
                });
                // Before the socket closes: the client connects again
                // for the next file as soon as it sees the end of this one.
                locked(desk).finish(source, answered);
                drop(stream);
            };
            let worker = thread::Builder::new()
                .name("gszkr-answer".into())
                .spawn_scoped(scope, answer);
            if worker.is_err() {
                locked(desk).finish(source, None);
            }
        };
        while !stop.load(Ordering::Acquire) && lan.is_none_or(|l| l.alive()) {
            if locked(desk).nothing_promised() {
                traffic.allow_reply(snapshot.whole.saturating_add(224))?;
            }
            queue.retain(|(_, _, since)| since.elapsed() < QUEUE_WAIT);
            if locked(desk).active.len() < ANSWERS {
                queue.retain(|(socket, _, _)| !gone(socket));
            }
            // in the order of arrival, but one address does not hold up the others
            let mut at = 0;
            while let Some((_, source, _)) = queue.get(at) {
                if locked(desk).admit(*source) {
                    if let Some((socket, source, _)) = queue.remove(at) {
                        serve(socket, source);
                    }
                } else {
                    at = at.saturating_add(1);
                }
            }
            match listener.accept() {
                Ok((socket, peer)) => {
                    if lan.is_some_and(|l| !l.allows(peer)) {
                        continue;
                    }
                    let source = source(peer.ip());
                    let same = queue.iter().filter(|(_, from, _)| *from == source).count();
                    if same == 0 && locked(desk).admit(source) {
                        serve(socket, source);
                    } else if queue.len() < QUEUE && same < QUEUE_PER_SOURCE {
                        queue.push_back((socket, source, Instant::now()));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionReset
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })
}

#[cfg(test)]
#[test]
fn places_are_limited_in_total_and_for_one_address_or_ipv6_64(
) -> Result<(), std::net::AddrParseError> {
    let mut desk = Desk::default();
    let first = source("2001:db8:1:2::1".parse()?);
    assert_eq!(first, source("2001:db8:1:2:ffff::9".parse()?));
    assert_ne!(first, source("2001:db8:1:3::1".parse()?));
    assert_eq!(
        source("::ffff:192.0.2.1".parse()?),
        source("192.0.2.1".parse()?)
    );
    for _ in 0..ANSWERS_PER_SOURCE {
        assert!(desk.admit(first));
    }
    assert!(!desk.admit(first));
    for host in ANSWERS_PER_SOURCE..ANSWERS {
        assert!(desk.admit(source(format!("192.0.2.{host}").parse()?)));
    }
    let late = source("198.51.100.1".parse()?);
    assert!(!desk.admit(late));
    desk.finish(first, Some(HELLO));
    assert!(!desk.nothing_promised());
    assert!(desk.admit(late) && !desk.admit(first));
    for kind in [M3, M5, M6, M51] {
        desk.finish(late, Some(kind));
    }
    assert!(desk.nothing_promised());
    assert_eq!(desk.active.len(), ANSWERS - 1);
    Ok(())
}
