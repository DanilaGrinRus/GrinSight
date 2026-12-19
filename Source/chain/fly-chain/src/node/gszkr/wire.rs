//! GSZKR 0.4.6–0.4.8. Only the caller chooses a route, listener and publishable pair.
//! A complete download is still an untrusted candidate.
use crate::node::zerorisk::VerifiedPair;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    net::TcpStream,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

mod boundary;
mod channel;
mod publish;
mod race;
pub(in crate::node) use boundary::{fetch_boundary, BoundaryReply};
pub(super) use channel::Traffic;
use channel::{check, deadline, Channel};
pub(super) use publish::serve_scoped;
pub(super) use race::{ordered, Round};

#[cfg(test)]
mod interop;
#[cfg(test)]
mod tests;

const MAGIC: &[u8; 4] = b"GSZK";
const MAINNET: u8 = 1;
const CATALOG: u8 = 1;
const M3: u8 = 3;
const M5: u8 = 5;
const M6: u8 = 6;
const M51: u8 = 0x51;
const HELLO: u8 = 0x45;
const REPLY: u8 = 0x80;
const FILE_LIMIT: usize = 3 * 1024 * 1024;
const PAIR_LIMIT: usize = 6 * 1024 * 1024;
pub(super) const MAX_SOURCES: usize = 8;
const MAX_CONNECTIONS: usize = 4;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum Version {
    V1 = 1,
    V2 = 2,
}

impl Version {
    fn header(self, kind: u8) -> Vec<u8> {
        let mut data = MAGIC.to_vec();
        data.extend([self as u8, MAINNET, kind]);
        data
    }

    fn accepts_range(self, raw: &[u8]) -> bool {
        raw.starts_with(b"GRINRPT1") || (self == Self::V2 && raw.starts_with(b"GRINRPT2"))
    }
}

fn read_header(stream: &mut impl Read) -> io::Result<(Version, u8)> {
    if fixed::<4>(stream)? != *MAGIC {
        return Err(invalid("GSZKR wrong protocol"));
    }
    let [version, network, kind] = fixed(stream)?;
    let version = match version {
        1 => Version::V1,
        2 => Version::V2,
        _ => return Err(invalid("GSZKR unsupported version")),
    };
    if network != MAINNET {
        return Err(invalid("GSZKR wrong network"));
    }
    Ok((version, kind))
}

/// Canonical, digest-bound metadata. Only a hint until reconstructed locally.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Offer {
    pub(super) version: Version,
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
    /// Preserve the original identifier of a local two-file cache.
    pub(super) fn new(pair: &VerifiedPair) -> io::Result<Self> {
        Self::from_pair(pair, Version::V1)
    }

    pub(super) fn from_pair(pair: &VerifiedPair, version: Version) -> io::Result<Self> {
        let header = pair.header();
        let (m3, m5) = pair.export_bytes();
        let mut offer = Self {
            version,
            id: [0; 32],
            height: header.height,
            hash: fly_chain_headers::hash_bytes(header),
            work: header.pow.total_difficulty.to_num(),
            m3: Part::new(m3)?,
            m5: Part::new(m5)?,
        };
        offer.validate_sizes()?;
        offer.id = Self::identifier(version, &offer.metadata());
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
        data.extend(gpu_point::image_for_height(self.height));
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

    fn catalog(self) -> Vec<u8> {
        let mut reply = self.version.header(CATALOG | REPLY);
        reply.push(1);
        reply.extend(self.id);
        reply.extend(self.metadata());
        reply
    }

    fn check_boundary(&self) -> io::Result<()> {
        // Cheap rejection only. The receipt and selected branch are checked separately.
        use gpu_point::{CUT_HASH, CUT_HEIGHT, CUT_WORK};
        if (self.height == CUT_HEIGHT && self.hash == CUT_HASH && self.work == CUT_WORK)
            || (self.height > CUT_HEIGHT && self.work > CUT_WORK)
        {
            Ok(())
        } else {
            Err(invalid("GSZKR unsupported boundary"))
        }
    }

    fn identifier(version: Version, data: &[u8]) -> [u8; 32] {
        Sha256::new()
            .chain_update(MAGIC)
            .chain_update([version as u8, MAINNET])
            .chain_update(data)
            .finalize()
            .into()
    }

    fn decode(version: Version, stream: &mut impl Read) -> io::Result<Self> {
        if fixed::<1>(stream)? != [1] {
            return Err(invalid("GSZKR expected a single offer"));
        }
        let id = fixed(stream)?;
        let bytes = fixed::<184>(stream)?;
        let mut data = bytes.as_slice();
        if fixed::<32>(&mut data)? != gpu_point::IMAGE_ID {
            return Err(invalid("GSZKR unknown M3 program"));
        }
        if fixed::<32>(&mut data)? != grin_kernel_verify::JOIN_IMAGE {
            return Err(invalid("GSZKR unknown M5 program"));
        }
        if id != Self::identifier(version, &bytes) {
            return Err(invalid("GSZKR wrong pair id"));
        }
        let offer = Self {
            version,
            id,
            height: u64::from_be_bytes(fixed(&mut data)?),
            hash: fixed(&mut data)?,
            work: u64::from_be_bytes(fixed(&mut data)?),
            m3: Part::decode(&mut data)?,
            m5: Part::decode(&mut data)?,
        };
        offer.validate_sizes()?;
        offer.check_boundary()?;
        Ok(offer)
    }
}

/// Only the four complete, digest-checked files identify a replay. A pair ID
/// commits to neither M5.1 nor M6. Transport version alone can change the ID.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Fingerprint([Part; 4]);

impl Fingerprint {
    fn matches(&self, offer: &Offer) -> bool {
        let [m3, m5, ..] = self.0;
        m3 == offer.m3 && m5 == offer.m5
    }
}

pub(super) struct Candidate {
    pub(super) offer: Offer,
    pub(super) m3: Vec<u8>,
    pub(super) m5: Vec<u8>,
    pub(super) m51: Vec<u8>,
    pub(super) m6: Vec<u8>,
    pub(super) fingerprint: Fingerprint,
}

impl Candidate {
    pub(super) fn payload_len(&self) -> usize {
        // Each component is at most 3 MiB.
        [self.m3.len(), self.m5.len(), self.m51.len(), self.m6.len()]
            .into_iter()
            .fold(0, usize::saturating_add)
    }
}

fn download(mut stream: Channel<'_>, offer: Offer, kind: u8) -> io::Result<(Part, Vec<u8>)> {
    let (part, limit) = match kind {
        M3 => (offer.m3, gpu_point::resume::MAX_POINT_BYTES),
        M5 => (offer.m5, grin_kernel_verify::MAX_POINT_BYTES),
        M51 => (
            Part::decode(&mut stream)?,
            grin_kernel_verify::history::LIMIT,
        ),
        M6 => (
            Part::decode(&mut stream)?,
            grin_rangeproof_verify::MAX_POINT_BYTES,
        ),
        _ => return Err(invalid("GSZKR unsupported file")),
    };
    let length = part.length(limit)?;
    if fixed::<32>(&mut stream)? != offer.id {
        return Err(invalid("GSZKR changed pair id"));
    }
    if u32::from_be_bytes(fixed(&mut stream)?) != part.size {
        return Err(invalid("GSZKR changed file size"));
    }
    let mut buffer = vec![0; length];
    stream.read_exact(&mut buffer)?;
    stream.eof()?;
    if Part::new(&buffer)? != part {
        return Err(invalid("GSZKR file SHA-256 mismatch"));
    }
    if kind == M6 && !offer.version.accepts_range(&buffer) {
        return Err(invalid("GSZKR incompatible M6"));
    }
    Ok((part, buffer))
}

/// One approved endpoint and route for an entire attempt. The only fallback
/// is a fresh v1 catalog if the peer closes before sending any v2 response.
struct Peer<'a, D> {
    source: &'a str,
    dial: D,
    stop: &'a AtomicBool,
    traffic: &'a Traffic,
    end: Instant,
}

impl<D: FnMut(&str, Duration) -> io::Result<TcpStream>> Peer<'_, D> {
    fn request(
        &mut self,
        version: Version,
        kind: u8,
        id: Option<[u8; 32]>,
    ) -> io::Result<Channel<'_>> {
        let mut request = version.header(kind);
        if let Some(id) = id {
            request.extend(id);
        }
        self.exchange(version, kind, &request)
    }

    fn exchange(&mut self, version: Version, kind: u8, request: &[u8]) -> io::Result<Channel<'_>> {
        let connection = self.traffic.connection(self.stop, self.end)?;
        check(self.stop, self.end)?;
        let remaining = self.end.saturating_duration_since(Instant::now());
        let socket = (self.dial)(self.source, CONNECT.min(remaining))?;
        let span = if matches!(kind, CATALOG | HELLO | boundary::BOUNDARY) {
            LIST
        } else {
            FILE
        };
        let until = self.end.min(deadline(span)?);
        let mut stream = Channel::new(socket, self.stop, self.traffic, until)?;
        stream.connection = Some(connection);
        stream.send(request)?;
        let mut first = [0];
        match stream.read(&mut first) {
            Ok(0) | Err(_) if self.stop.load(Ordering::Acquire) => {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            Ok(0) => return Err(io::ErrorKind::Unsupported.into()),
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                return Err(io::ErrorKind::Unsupported.into());
            }
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        if read_header(&mut first.as_slice().chain(&mut stream))? != (version, kind | REPLY) {
            return Err(invalid("GSZKR unexpected response"));
        }
        Ok(stream)
    }

    fn catalog(&mut self, version: Version) -> io::Result<Offer> {
        let mut response = self.request(version, CATALOG, None)?;
        let offer = Offer::decode(version, &mut response)?;
        response.eof()?;
        Ok(offer)
    }

    fn files(&mut self, offer: Offer) -> io::Result<Candidate> {
        let mut get = |kind| {
            let response = self.request(offer.version, kind, Some(offer.id))?;
            download(response, offer, kind)
        };
        let (_, m3) = get(M3)?;
        let (_, m5) = get(M5)?;
        let (p6, m6) = get(M6)?;
        let (p51, m51) = get(M51)?;
        Ok(Candidate {
            offer,
            m3,
            m5,
            m51,
            m6,
            fingerprint: Fingerprint([offer.m3, offer.m5, p51, p6]),
        })
    }

    fn probe(&mut self) -> io::Result<Offer> {
        match self.catalog(Version::V2) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => self.catalog(Version::V1),
            result => result,
        }
    }

    fn transfer(
        &mut self,
        offer: Offer,
        mut accept: impl FnMut(&Offer) -> bool,
    ) -> io::Result<Option<Candidate>> {
        if !accept(&offer) {
            return Ok(None);
        }
        // A stale request may be closed when the publisher replaces its
        // snapshot. Permit one restart on a changed catalog, without reusing
        // any prior part, and at most two catalog requests to one endpoint.
        match self.files(offer) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported && offer.version == Version::V2 => {
                let next = self.catalog(Version::V2)?;
                if offer == next || !accept(&next) {
                    return Err(invalid("GSZKR incomplete set"));
                }
                self.files(next).map(Some)
            }
            result => result.map(Some),
        }
    }
}

/// One pass. No implicit DNS, peer referrals or route fallback.
#[cfg(test)]
pub(super) fn fetch(
    sources: &[String],
    dial: impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    accept: impl FnMut(&Offer) -> bool,
    stop: &AtomicBool,
    traffic: &Traffic,
) -> io::Result<(String, Candidate)> {
    fetch_until(
        Round::serial(deadline(ROUND)?),
        sources,
        dial,
        accept,
        stop,
        traffic,
        |source, candidate, _| Some((source.to_owned(), candidate)),
    )
}

// Keep one deadline, one slot and one pass over the approved endpoints.
// Only the client can authenticate a complete download. A rejected set
// lets the next source try, even if its catalog entries are identical.
pub(super) fn fetch_until<T>(
    round: Round,
    sources: &[String],
    mut dial: impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    mut accept: impl FnMut(&Offer) -> bool,
    stop: &AtomicBool,
    traffic: &Traffic,
    mut verify: impl FnMut(&str, Candidate, Duration) -> Option<T>,
) -> io::Result<T> {
    let _slot = traffic.acquire_download()?;
    let mut last = None;
    let end = round.end;
    let mut probes = race::Probes::new(round, sources, traffic);
    while let Some((source, probe_time, offer)) = probes.next(stop, &mut dial)? {
        check(stop, end)?;
        let transfer = Instant::now();
        let source = source.as_str();
        let mut peer = Peer {
            source,
            dial: &mut dial,
            stop,
            traffic,
            end,
        };
        match offer.and_then(|offer| peer.transfer(offer, &mut accept)) {
            Ok(Some(candidate)) => {
                check(stop, end)?;
                // Do not charge a queued source for another donor's transfer
                // or the local time spent authenticating that donor.
                let delay = probe_time.saturating_add(transfer.elapsed());
                if let Some(checked) = verify(source, candidate, delay) {
                    check(stop, end)?;
                    return Ok(checked);
                }
            }
            Ok(None) => (),
            Err(error) => {
                use crate::schedule::quality::Outcome;
                if !stop.load(Ordering::Acquire) {
                    match error.kind() {
                        io::ErrorKind::InvalidData
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::Unsupported => traffic.record(source, Outcome::Invalid),
                        io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused => {
                            traffic.record(source, Outcome::Timeout)
                        }
                        _ => {}
                    }
                }
                // Keep a framing error visible even if the next source is offline.
                let framing = |e: &io::Error| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData
                            | io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::Unsupported
                    )
                };
                if last.as_ref().is_none_or(|err| !framing(err)) {
                    last = Some(error);
                }
            }
        }
    }
    check(stop, end)?;
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "GSZKR no eligible set")))
}
