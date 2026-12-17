//! GSZKR v1. Only the caller chooses a route, listener and publishable pair.
//! A complete download is still an untrusted candidate.
use crate::node::zerorisk::VerifiedPair;
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    io::{self, Read},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

mod channel;
pub(super) use channel::Traffic;
use channel::{check, deadline, Channel};

#[cfg(test)]
mod tests;

const MAGIC: &[u8; 4] = b"GSZK";
const VERSION: u8 = 1;
const MAINNET: u8 = 1;
const CATALOG: u8 = 1;
const M3: u8 = 3;
const M5: u8 = 5;
const M6: u8 = 6;
const REPLY: u8 = 0x80;
const FILE_LIMIT: usize = 3 * 1024 * 1024;
const PAIR_LIMIT: usize = 6 * 1024 * 1024;
const MAX_OFFERS: u8 = 16;
const MAX_SOURCES: usize = 8;
const POLL: Duration = Duration::from_millis(10);
pub(super) const ROUND: Duration = Duration::from_secs(90);
const CONNECT: Duration = Duration::from_secs(10);
const LIST: Duration = Duration::from_secs(5);
const FILE: Duration = Duration::from_secs(25);
const REQUEST: Duration = Duration::from_secs(2);

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn fixed<const N: usize>(stream: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn header(kind: u8) -> Vec<u8> {
    let mut data = MAGIC.to_vec();
    data.extend([VERSION, MAINNET, kind]);
    data
}

fn read_header(stream: &mut impl Read) -> io::Result<u8> {
    if fixed::<4>(stream)? != *MAGIC {
        return Err(invalid("GSZKR wrong protocol"));
    }
    let [version, network, kind] = fixed(stream)?;
    if version != VERSION {
        return Err(invalid("GSZKR unsupported version"));
    }
    if network != MAINNET {
        return Err(invalid("GSZKR wrong network"));
    }
    Ok(kind)
}

/// Canonical, digest-bound metadata. Only a hint until reconstructed locally.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Offer {
    pub(super) id: [u8; 32],
    pub(super) height: u64,
    pub(super) hash: [u8; 32],
    pub(super) work: u64,
    m3: Part,
    m5: Part,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Part {
    size: u32,
    digest: [u8; 32],
}

impl Part {
    fn new(bytes: &[u8]) -> io::Result<Self> {
        Ok(Self {
            size: u32::try_from(bytes.len()).map_err(|_| invalid("GSZKR file too large"))?,
            digest: Sha256::digest(bytes).into(),
        })
    }

    fn decode(stream: &mut impl Read) -> io::Result<Self> {
        Ok(Self {
            size: u32::from_be_bytes(fixed(stream)?),
            digest: fixed(stream)?,
        })
    }

    fn length(self, limit: usize) -> io::Result<usize> {
        usize::try_from(self.size)
            .ok()
            .filter(|n| *n > 0 && *n <= FILE_LIMIT.min(limit))
            .ok_or_else(|| invalid("GSZKR invalid file size"))
    }
}

impl Offer {
    /// Rebuild every field from the verified boundary and its two original files.
    pub(super) fn new(pair: &VerifiedPair) -> io::Result<Self> {
        let header = pair.header();
        let (m3, m5) = pair.export_bytes();
        let mut offer = Self {
            id: [0; 32],
            height: header.height,
            hash: fly_chain_headers::hash_bytes(header),
            work: header.pow.total_difficulty.to_num(),
            m3: Part::new(m3)?,
            m5: Part::new(m5)?,
        };
        offer.validate_sizes()?;
        offer.id = Self::identifier(&offer.metadata());
        Ok(offer)
    }

    fn validate_sizes(&self) -> io::Result<()> {
        let m3 = self.m3.length(gpu_point::resume::MAX_POINT_BYTES)?;
        let m5 = self.m5.length(grin_kernel_verify::MAX_POINT_BYTES)?;
        if m3.saturating_add(m5) > PAIR_LIMIT {
            return Err(invalid("GSZKR pair too large"));
        }
        Ok(())
    }

    fn metadata(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(184);
        data.extend(gpu_point::IMAGE_ID);
        data.extend(grin_kernel_verify::JOIN_IMAGE);
        data.extend(self.height.to_be_bytes());
        data.extend(self.hash);
        data.extend(self.work.to_be_bytes());
        for part in [self.m3, self.m5] {
            data.extend(part.size.to_be_bytes());
            data.extend(part.digest);
        }
        data
    }

    fn identifier(data: &[u8]) -> [u8; 32] {
        Sha256::new()
            .chain_update(MAGIC)
            .chain_update([VERSION, MAINNET])
            .chain_update(data)
            .finalize()
            .into()
    }

    fn decode(stream: &mut impl Read) -> io::Result<Self> {
        let id = fixed(stream)?;
        let bytes = fixed::<184>(stream)?;
        let mut data = bytes.as_slice();
        if fixed::<32>(&mut data)? != gpu_point::IMAGE_ID {
            return Err(invalid("GSZKR unknown M3 program"));
        }
        if fixed::<32>(&mut data)? != grin_kernel_verify::JOIN_IMAGE {
            return Err(invalid("GSZKR unknown M5 program"));
        }
        if id != Self::identifier(&bytes) {
            return Err(invalid("GSZKR wrong pair id"));
        }
        let offer = Self {
            id,
            height: u64::from_be_bytes(fixed(&mut data)?),
            hash: fixed(&mut data)?,
            work: u64::from_be_bytes(fixed(&mut data)?),
            m3: Part::decode(&mut data)?,
            m5: Part::decode(&mut data)?,
        };
        offer.validate_sizes()?;
        Ok(offer)
    }
}

pub(super) struct Candidate {
    pub(super) offer: Offer,
    pub(super) m3: Vec<u8>,
    pub(super) m5: Vec<u8>,
    pub(super) payload_from_source: usize,
}

fn catalog(mut stream: Channel<'_>) -> io::Result<Vec<Offer>> {
    let [count] = fixed(&mut stream)?;
    if count > MAX_OFFERS {
        return Err(invalid("GSZKR too many offers"));
    }
    let mut offers = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let offer = Offer::decode(&mut stream)?;
        if !offers.contains(&offer) {
            offers.push(offer);
        }
    }
    stream.eof()?;
    offers.sort_by_key(|offer| Reverse((offer.work, offer.height)));
    Ok(offers)
}

fn download(mut stream: Channel<'_>, id: [u8; 32], part: Part) -> io::Result<Vec<u8>> {
    if fixed::<32>(&mut stream)? != id {
        return Err(invalid("GSZKR changed pair id"));
    }
    if u32::from_be_bytes(fixed(&mut stream)?) != part.size {
        return Err(invalid("GSZKR changed file size"));
    }
    // Offer::decode already applied both verifier limits before allocation.
    let mut buffer = vec![0; part.length(FILE_LIMIT)?];
    stream.read_exact(&mut buffer)?;
    stream.eof()?;
    if Part::new(&buffer)? != part {
        return Err(invalid("GSZKR file SHA-256 mismatch"));
    }
    Ok(buffer)
}

/// One pass. No implicit DNS, retries, peer referrals or route fallback.
#[cfg(test)]
pub(super) fn fetch(
    sources: &[String],
    dial: impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    accept: impl FnMut(&Offer) -> bool,
    stop: &AtomicBool,
    traffic: &Traffic,
) -> io::Result<(String, Candidate)> {
    fetch_until(
        deadline(ROUND)?,
        sources,
        dial,
        accept,
        stop,
        traffic,
        |source, candidate, _| Some((source.to_owned(), candidate)),
    )
}

// Keep one deadline, one slot and one pass over the approved endpoints.
// Only the client can authenticate a complete download. A rejected pair
// lets the next source try, even if its two file digests are identical.
pub(super) fn fetch_until<T>(
    end: Instant,
    sources: &[String],
    mut dial: impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    mut accept: impl FnMut(&Offer) -> bool,
    stop: &AtomicBool,
    traffic: &Traffic,
    mut verify: impl FnMut(&str, Candidate, Duration) -> Option<T>,
) -> io::Result<T> {
    let _slot = traffic.acquire_download()?;
    #[cfg(test)]
    let started = Instant::now();
    let mut seen = Vec::new();
    let mut staged: Option<(Offer, Vec<u8>)> = None;
    let mut last = None;
    for source in sources.iter().take(MAX_SOURCES) {
        if !source.is_empty() && source.len() <= 255 && !seen.contains(&source) {
            seen.push(source);
        }
    }
    traffic.prioritize(&mut seen);
    for source in seen {
        check(stop, end)?;
        let since = Instant::now();
        let mut query = |kind, id: Option<[u8; 32]>| {
            check(stop, end)?;
            let remaining = end.saturating_duration_since(Instant::now());
            let socket = dial(source, CONNECT.min(remaining))?;
            let span = if kind == CATALOG { LIST } else { FILE };
            let until = end.min(deadline(span)?);
            let mut stream = Channel::new(socket, stop, traffic, until)?;
            let mut request = header(kind);
            if let Some(id) = id {
                request.extend(id);
            }
            stream.send(&request)?;
            if read_header(&mut stream)? != (kind | REPLY) {
                return Err(invalid("GSZKR unexpected response"));
            }
            Ok(stream)
        };
        let attempt = (|| -> io::Result<Option<Candidate>> {
            let offers = catalog(query(CATALOG, None)?)?;
            let Some(offer) = offers.into_iter().find(|o| accept(o) && !traffic.recent(o)) else {
                return Ok(None);
            };
            #[cfg(test)]
            let found = started.elapsed();
            let mut payload_from_source = 0usize;
            if staged.as_ref().is_none_or(|(prior, _)| prior != &offer) {
                // Release any stale bytes before allocating for a different id.
                drop(staged.take());
                let m3 = download(query(M3, Some(offer.id))?, offer.id, offer.m3)?;
                payload_from_source = m3.len();
                staged = Some((offer, m3));
            }
            let m5 = download(query(M5, Some(offer.id))?, offer.id, offer.m5)?;
            let (_, m3) = staged.take().ok_or_else(|| invalid("GSZKR missing M3"))?;
            check(stop, end)?;
            #[cfg(test)]
            eprintln!(
                "GSZKR catalog_us={} download_us={}",
                found.as_micros(),
                started.elapsed().saturating_sub(found).as_micros()
            );
            payload_from_source = payload_from_source.saturating_add(m5.len());
            Ok(Some(Candidate {
                offer,
                m3,
                m5,
                payload_from_source,
            }))
        })();
        match attempt {
            Ok(Some(candidate)) => {
                if let Some(pair) = verify(source, candidate, since.elapsed()) {
                    return Ok(pair);
                }
            }
            Ok(None) => (),
            Err(error) => {
                use crate::schedule::quality::Outcome;
                if !stop.load(Ordering::Acquire) {
                    match error.kind() {
                        io::ErrorKind::InvalidData => traffic.record(source, Outcome::Invalid),
                        io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused => {
                            traffic.record(source, Outcome::Timeout)
                        }
                        _ => {}
                    }
                }
                last = Some(error);
            }
        }
    }
    check(stop, end)?;
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "GSZKR no eligible pair")))
}

// Ordered by diagnostic priority. A later source that lacks M6 or times
// out cannot hide an invalid response. A valid response always wins.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum RangeFailure {
    Missing,
    Network,
    Timeout,
    Rejected,
}

impl From<io::Error> for RangeFailure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::TimedOut => Self::Timeout,
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => Self::Rejected,
            _ => Self::Network,
        }
    }
}

// A v1 server without M6 closes this optional request without replying.
// Once a byte has arrived, a truncated header is an invalid reply.
fn range_header(stream: &mut impl Read) -> io::Result<u8> {
    let mut first = [0];
    if stream.read(&mut first)? == 0 {
        return Err(io::ErrorKind::NotFound.into());
    }
    read_header(&mut first.as_slice().chain(stream))
}

#[cfg(test)]
#[test]
fn missing_and_truncated_m6_are_distinct() {
    assert_eq!(
        range_header(&mut &[][..]).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let bytes = header(M6 | REPLY);
    for n in 1..bytes.len() {
        assert_eq!(
            RangeFailure::from(range_header(&mut &bytes[..n]).unwrap_err()),
            RangeFailure::Rejected
        );
    }
    assert_eq!(range_header(&mut bytes.as_slice()).unwrap(), M6 | REPLY);
}

// A separate optional request keeps the v1 catalog and pair ID unchanged.
// Only request an ID the peer has advertised, never reveal a private anchor.
pub(super) fn range(
    sources: &[String],
    pair: &VerifiedPair,
    mut dial: impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    stop: &AtomicBool,
    traffic: &Traffic,
    end: Instant,
) -> Result<crate::node::range_history::Candidate, RangeFailure> {
    let _slot = traffic.acquire_download()?;
    let expected = Offer::new(pair)?;
    let mut failure = RangeFailure::Missing;
    for source in sources.iter().take(MAX_SOURCES) {
        if let Err(error) = check(stop, end) {
            return Err(failure.max(error.into()));
        }
        let mut query = |kind| {
            check(stop, end)?;
            let socket = dial(
                source,
                CONNECT.min(end.saturating_duration_since(Instant::now())),
            )?;
            let mut stream = Channel::new(
                socket,
                stop,
                traffic,
                end.min(deadline(if kind == CATALOG { LIST } else { FILE })?),
            )?;
            let mut request = header(kind);
            if kind == M6 {
                request.extend(expected.id);
            }
            stream.send(&request)?;
            let reply = if kind == M6 {
                range_header(&mut stream)?
            } else {
                read_header(&mut stream)?
            };
            if reply != (kind | REPLY) {
                return Err(invalid("GSZKR unexpected response"));
            }
            Ok(stream)
        };
        let attempt = (|| {
            if !catalog(query(CATALOG)?)?.contains(&expected) {
                return Err(io::ErrorKind::NotFound.into());
            }
            let mut stream = query(M6)?;
            let part = Part::decode(&mut stream)?;
            part.length(grin_rangeproof_verify::MAX_POINT_BYTES)?;
            let raw = download(stream, expected.id, part)?;
            check(stop, end)?;
            crate::node::range_history::Candidate::remote(pair.header(), &raw).map_err(invalid)
        })();
        match attempt {
            Ok(point) => return Ok(point),
            Err(error) => failure = failure.max(error.into()),
        }
    }
    Err(failure)
}

#[cfg(test)]
pub(super) fn serve(
    listener: TcpListener,
    pair: &VerifiedPair,
    stop: &AtomicBool,
    traffic: &Traffic,
) -> io::Result<()> {
    serve_with_range(listener, pair, None, stop, traffic)
}

#[cfg(test)]
pub(super) fn serve_with_range(
    listener: TcpListener,
    pair: &VerifiedPair,
    range: Option<&[u8]>,
    stop: &AtomicBool,
    traffic: &Traffic,
) -> io::Result<()> {
    serve_scoped(listener, pair, range, stop, traffic, None)
}

pub(super) fn serve_scoped(
    listener: TcpListener,
    pair: &VerifiedPair,
    range: Option<&[u8]>,
    stop: &AtomicBool,
    traffic: &Traffic,
    lan: Option<&super::server::Lan>,
) -> io::Result<()> {
    let _slot = traffic.acquire_upload()?;
    let mut range = range
        .map(|bytes| Part::new(bytes).map(|part| (part, bytes)))
        .transpose()?;
    fly_chain_headers::Net::Main.enter();
    let offer = Offer::new(pair)?;
    let mut catalog_reply = header(CATALOG | REPLY);
    catalog_reply.push(1);
    catalog_reply.extend(offer.id);
    catalog_reply.extend(offer.metadata());
    listener.set_nonblocking(true)?;
    // Both files of the pair with their reply framing.
    let (m3, m5) = pair.export_bytes();
    let whole = m3
        .len()
        .saturating_add(m5.len())
        .saturating_add(header(M3 | REPLY).len().saturating_add(40).saturating_mul(2));
    while !stop.load(Ordering::Acquire) && lan.is_none_or(|l| l.alive()) {
        // A catalog that names a pair the quota can no longer carry would
        // only lead receivers to a closed connection. Stop accepting clients
        // then: the ended listener is what the panel reports.
        traffic.allow_reply(whole)?;
        match listener.accept() {
            Ok((socket, peer)) => {
                if lan.is_some_and(|l| !l.allows(peer)) {
                    continue;
                }
                let Ok(mut stream) = Channel::new(socket, stop, traffic, deadline(REQUEST)?) else {
                    continue;
                };
                stream.lan = lan;
                if range.is_none() {
                    if let Some(bytes) = lan.and_then(|lease| lease.range()) {
                        range = Some((Part::new(bytes)?, bytes));
                    }
                }
                // An invalid, slow or disconnected client cannot stop the listener.
                let _ = respond(&mut stream, &offer, pair, range, &catalog_reply);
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

fn respond(
    stream: &mut Channel<'_>,
    offer: &Offer,
    pair: &VerifiedPair,
    range: Option<(Part, &[u8])>,
    catalog_reply: &[u8],
) -> io::Result<()> {
    let kind = read_header(stream)?;
    if kind == CATALOG {
        return stream.reply(catalog_reply, &[]);
    }
    let mut reply = header(kind | REPLY);
    let body = match kind {
        M6 if fixed::<32>(stream)? == offer.id => {
            let (part, bytes) = range.ok_or_else(|| invalid("GSZKR no range"))?;
            reply.extend(part.size.to_be_bytes());
            reply.extend(part.digest);
            reply.extend(offer.id);
            reply.extend(part.size.to_be_bytes());
            bytes
        }
        M3 | M5 if fixed::<32>(stream)? == offer.id => {
            let (m3, m5) = pair.export_bytes();
            let (part, bytes) = if kind == M3 {
                (offer.m3, m3)
            } else {
                (offer.m5, m5)
            };
            reply.extend(offer.id);
            reply.extend(part.size.to_be_bytes());
            bytes
        }
        _ => return Err(invalid("GSZKR unsupported request")),
    };
    stream.reply(&reply, body)
}
