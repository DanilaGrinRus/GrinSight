//! A listener holds a single immutable snapshot. Neither late files nor
//! fallback to another generation can change it during a transfer.
use super::*;
use crate::node::gszkr::server::Lan;
use std::{net::TcpListener, sync::OnceLock, thread};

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
    let mut advertised = None;
    let mut outstanding = Vec::with_capacity(4);
    while !stop.load(Ordering::Acquire) && lan.is_none_or(|l| l.alive()) {
        if outstanding.is_empty() || advertised.is_none_or(|t: Instant| t.elapsed() >= ROUND) {
            traffic.allow_reply(snapshot.whole.saturating_add(224))?;
        }
        match listener.accept() {
            Ok((socket, peer)) => {
                if lan.is_some_and(|l| !l.allows(peer)) {
                    continue;
                }
                let Ok(mut stream) = Channel::new(socket, stop, traffic, deadline(REQUEST)?) else {
                    continue;
                };
                stream.lan = lan;
                // A malformed request or disconnected client cannot stop the listener.
                match snapshot.respond(&mut stream) {
                    Ok(CATALOG | HELLO) => {
                        advertised = Some(Instant::now());
                        outstanding.clear();
                        outstanding.extend([M3, M5, M6, M51]);
                    }
                    Ok(kind) => outstanding.retain(|k| *k != kind),
                    Err(_) => {}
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
}
