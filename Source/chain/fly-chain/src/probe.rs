//! Direct diagnostic and bootstrap connections to a Grin node.
//!
//! A node with the HEADER_PROOF_HIST extension (mimblewimble/grin pull
//! request 3963) gives, for a header it is asked about, the header and its
//! path in the header MMR up to the root that a later header - the anchor -
//! commits to. This module asks for such proofs, checks them and measures
//! the answers with the `header-proofs-probe` feature. The chain process
//! never relies on these proofs.
//!
//! The anchor is a header of the chain this program has verified from its
//! starting point. What a proof is checked for:
//!
//! * the answer is the answer to the question: the anchor, and the heights
//!   that were asked for, in order;
//! * every header is a leaf of the header MMR the anchor commits to (the
//!   node's own check, `verify_memberships`). A leaf of that MMR is made of
//!   the proof-of-work nonces alone, so this says nothing yet about the
//!   other fields of the header;
//! * every header carries a valid proof of work for all its fields
//!   (`pow::verify_size`): that binds the fields to the nonces;
//! * for a header whose two predecessors came in the same answer, the
//!   node's full check of the three (`verify_header_proofs_with_pow`):
//!   links, times, total work, and the difficulty the consensus rules
//!   demand of it;
//! * a header at a height this program has verified itself is, byte for
//!   byte, the header it has.
//!
//! The connection is made by hand: the node's network code hands a
//! received answer of this kind to nobody.
use grin_core::core::hash::Hash;
#[cfg(feature = "header-proofs-probe")]
use grin_core::core::hash::Hashed;
use grin_core::core::{BlockHeader, OutputIdentifier, Segment, SegmentIdentifier};
#[cfg(feature = "header-proofs-probe")]
use grin_core::pow;
use grin_core::pow::Difficulty;
use grin_core::ser::{self, ProtocolVersion};
#[cfg(feature = "header-proofs-probe")]
use grin_p2p::header_proof::{verify_header_proofs_with_pow, verify_memberships};
use grin_p2p::msg::{
    self, GetPeerAddrs, Hand, MsgHeader, MsgHeaderWrapper, OutputSegmentResponse, PeerAddrs,
    Ping, Pong, SegmentRequest, SegmentResponse, Shake, Type,
};
#[cfg(feature = "header-proofs-probe")]
use grin_p2p::msg::{GetHeaderProofs, HeaderProofItem, HeaderProofs};
use grin_util::secp::pedersen::RangeProof;
use grin_p2p::{Capabilities, PeerAddr};
#[cfg(feature = "header-proofs-probe")]
use grin_p2p::MAX_HEADER_PROOF_ITEMS;
use std::io::{self,Read,Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Between two requests to one node, as everywhere in this program.
pub const ASK_GAP: Duration = Duration::from_millis(250);
/// The largest message that is read past instead of ending the session.
const MAX_OTHER_MESSAGE: u64 = 8 * 1024 * 1024;
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const HEADER_TIMEOUT: Duration = Duration::from_secs(20);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(6);

/// P2P bytes observed by the bootstrap connections, without TCP/IP headers.
/// For successful handshakes the vendor's canonical frame sizes are included.
#[derive(Debug, Default)]
pub(crate) struct Traffic {
    received: AtomicU64,
    sent: AtomicU64,
}

impl Traffic {
    pub(crate) fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub(crate) fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    fn receive(&self, bytes: u64) {
        self.received.fetch_add(bytes, Ordering::Relaxed);
    }

    fn send(&self, bytes: u64) {
        self.sent.fetch_add(bytes, Ordering::Relaxed);
    }
}

fn frame_size<T: ser::Writeable>(body: &T, version: ProtocolVersion) -> Option<u64> {
    let bytes = ser::ser_vec(body, version).ok()?;
    u64::try_from(bytes.len().saturating_add(MsgHeader::LEN)).ok()
}


/// The heights to ask for so that each of `tops` comes with its two
/// predecessors: strictly increasing, none twice. `None` if that is more
/// than one request may carry, or a height has no two predecessors.
#[cfg(feature = "header-proofs-probe")]
pub fn with_predecessors(tops: &[u64]) -> Option<Vec<u64>> {
    let mut heights = Vec::new();
    for top in tops {
        heights.extend([top.checked_sub(2)?, top.checked_sub(1)?, *top]);
    }
    heights.sort_unstable();
    heights.dedup();
    (!heights.is_empty() && heights.len() <= usize::from(MAX_HEADER_PROOF_ITEMS)).then_some(heights)
}

/// `count` heights spread evenly over `low..high`, the lowest of them at
/// least two above `low`, in increasing order and none twice.
#[cfg(feature = "header-proofs-probe")]
pub fn spread(low: u64, high: u64, count: u64) -> Vec<u64> {
    let first = low.saturating_add(2);
    if first >= high || count == 0 {
        return Vec::new();
    }
    let span = high.saturating_sub(first);
    let mut tops: Vec<u64> = (0..count).map(|i| first.saturating_add(span.saturating_mul(i).checked_div(count).unwrap_or(0))).collect();
    tops.dedup();
    tops
}

/// At most `count` heights drawn from `low..high` by `random`, in
/// increasing order. The stretch is cut into runs of three heights and a
/// run is drawn at most once, so each height drawn has its two
/// predecessors to itself and above `low`. When the stretch has no more
/// runs than `count`, every run is taken. `random` is asked a bounded
/// number of times: a source that repeats itself gives fewer heights, not
/// an endless wait.
#[cfg(feature = "header-proofs-probe")]
pub fn sample(low: u64, high: u64, count: usize, mut random: impl FnMut() -> u64) -> Vec<u64> {
    // the run `slot` holds low + 3*slot ..= low + 3*slot + 2, and all of it lies below `high`
    let slots = high.saturating_sub(low) / 3;
    let top = |slot: u64| low.saturating_add(slot.saturating_mul(3)).saturating_add(2);
    let wanted = u64::try_from(count).unwrap_or(u64::MAX);
    if slots <= wanted {
        return (0..slots).map(top).collect();
    }
    let mut drawn = std::collections::BTreeSet::new();
    let mut tries = count.saturating_mul(64);
    while drawn.len() < count && tries > 0 {
        tries = tries.saturating_sub(1);
        drawn.insert(random().checked_rem(slots).unwrap_or(0));
    }
    drawn.into_iter().map(top).collect()
}

/// What an answer was found to hold.
#[cfg(feature = "header-proofs-probe")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    /// Headers shown to be leaves of the anchor's header MMR.
    pub members: usize,
    /// Headers whose proof of work covers their fields.
    pub pow: usize,
    /// Headers that passed the full check together with their two predecessors.
    pub full: usize,
    /// Headers from before the fourth hard fork: the full check does not apply to them.
    pub before_hf4: usize,
    /// Headers that are the ones this program had verified itself.
    pub same: usize,
}

#[cfg(feature = "header-proofs-probe")]
fn bytes_of(header: &BlockHeader) -> Option<Vec<u8>> {
    ser::ser_vec(header, ProtocolVersion::local()).ok()
}

/// Check an answer to a request for `asked` under `anchor`. `known` gives
/// the header this program has verified at a height, if it has one.
#[cfg(feature = "header-proofs-probe")]
pub fn check(anchor: &BlockHeader, proofs: &HeaderProofs, asked: &[u64], known: impl Fn(u64) -> Option<BlockHeader>) -> Result<Checked, String> {
    if proofs.anchor != anchor.hash() {
        return Err("the answer is for another anchor".to_string());
    }
    let got: Vec<u64> = proofs.items.iter().map(|item| item.header.height).collect();
    if got != asked {
        return Err("the answer holds other heights than were asked for".to_string());
    }
    verify_memberships(anchor, proofs)?;
    let mut checked = Checked {
        members: proofs.items.len(),
        ..Checked::default()
    };
    for item in &proofs.items {
        let height = item.header.height;
        // the leaf is the nonces; the proof of work ties the other fields to them
        pow::verify_size(&item.header).map_err(|_| format!("the header at {height} carries no valid proof of work for its fields"))?;
        checked.pow = checked.pow.saturating_add(1);
        if let Some(ours) = known(height) {
            if bytes_of(&ours).is_none() || bytes_of(&ours) != bytes_of(&item.header) {
                return Err(format!("the header at {height} is not the one this program has verified"));
            }
            checked.same = checked.same.saturating_add(1);
        }
    }
    // the full check, for every header whose two predecessors are here
    for (at, item) in proofs.items.iter().enumerate() {
        let height = item.header.height;
        let before: Vec<BlockHeader> = proofs
            .items
            .iter()
            .take(at)
            .rev()
            .take(2)
            .map(|item| item.header.clone())
            .collect();
        let together = match (before.first(), before.get(1)) {
            (Some(one), Some(two)) => height.checked_sub(1) == Some(one.height) && height.checked_sub(2) == Some(two.height),
            _ => false,
        };
        if !together {
            continue;
        }
        if item.header.version < grin_core::core::HeaderVersion(5) {
            checked.before_hf4 = checked.before_hf4.saturating_add(1);
            continue;
        }
        let alone = HeaderProofs {
            anchor: proofs.anchor,
            mmr_size: proofs.mmr_size,
            items: vec![HeaderProofItem {
                header: item.header.clone(),
                path: item.path.clone(),
            }],
        };
        verify_header_proofs_with_pow(anchor, &alone, &before)?;
        checked.full = checked.full.saturating_add(1);
    }
    Ok(checked)
}

/// What the node's own helper says about an answer taken as a whole, with
/// nothing trusted beforehand.
#[cfg(feature = "header-proofs-probe")]
pub fn helper_on_whole(anchor: &BlockHeader, proofs: &HeaderProofs) -> Result<(), String> {
    verify_header_proofs_with_pow(anchor, proofs, &[])
}

/// An answer and what it cost.
#[cfg(feature = "header-proofs-probe")]
pub struct Answer {
    /// The proofs.
    pub proofs: HeaderProofs,
    /// Bytes of the message, header included.
    pub bytes: u64,
    /// From the request written to the answer read.
    pub took: Duration,
}

/// A peer's software label for a single diagnostic line.
pub fn display_agent(agent: &str) -> String {
    agent.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(60).collect()
}

// A socket idle timeout alone can be restarted by every byte. Bootstrap
// replies also have a fixed end-to-end deadline for their entire frame.
struct ReplyStream<'a> {
    socket: &'a TcpStream,
    until: Option<Instant>,
    traffic: Option<&'a Traffic>,
}
impl Read for ReplyStream<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if let Some(until) = self.until {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.socket.set_read_timeout(Some(left))?;
        }
        let count = self.socket.read(bytes)?;
        if let Some(traffic) = self.traffic {
            traffic.receive(u64::try_from(count).unwrap_or(u64::MAX));
        }
        Ok(count)
    }
}

/// A connection to one node, made by hand.
pub struct Session {
    conn: TcpStream,
    version: ProtocolVersion,
    /// What the node says it can do.
    pub capabilities: Capabilities,
    /// What the node calls itself.
    pub user_agent: String,
    /// How long connecting and the handshake took.
    pub connected_in: Duration,
    work: Difficulty,
    pub(crate) remote_work: u64,
    remote_height: Option<u64>,
    pub(crate) work_changed: bool,
    pub(crate) reply_budget: u64,
    height: u64,
    last_sent: Option<Instant>,
    handshake_bytes: (u64, u64),
    traffic: Option<Arc<Traffic>>,
}

impl Session {
    /// Connect and shake hands. `genesis` is the genesis hash of the
    /// network; `work` and `height` are what this side says of its chain.
    pub fn connect(addr: SocketAddr, genesis: [u8; 32], work: u64, height: u64) -> Result<Session, String> {
        Self::connect_on(&crate::net::Route::Native, addr, genesis, work, height)
    }

    pub(crate) fn connect_on(route: &crate::net::Route, addr: SocketAddr, genesis: [u8; 32], work: u64, height: u64) -> Result<Session, String> {
        Self::connect_within(route, addr, genesis, work, height, CONNECT_TIMEOUT)
    }

    pub(crate) fn connect_within(route: &crate::net::Route, addr: SocketAddr, genesis: [u8; 32], work: u64, height: u64, within: Duration) -> Result<Session, String> {
        let began = Instant::now();
        let conn = route.connect(&addr, within).map_err(|e| format!("no connection ({})", e.kind()))?;
        Self::handshake_on(conn, addr, genesis, work, height, began, crate::greeting::WITHIN)
    }

    // The survey and the prefetch keep a cancellation handle to the routed
    // socket before entering the vendor handshake. Its per-read timeout alone
    // is no deadline for the whole exchange, so `within` closes the socket.
    pub(crate) fn handshake_on(mut conn: TcpStream, addr: SocketAddr, genesis: [u8; 32], work: u64, height: u64, began: Instant, within: Duration) -> Result<Session, String> {
        let genesis = Hash::from_vec(&genesis);
        let handshake = crate::handshake(genesis);
        let nowhere = PeerAddr(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0));
        let work = Difficulty::from_num(work.max(1));
        // The vendor handshake chooses the name it gives by the same comparison.
        let proxied = conn.peer_addr().is_ok_and(|socket| socket != addr);
        let limit = crate::greeting::Limit::over(&conn, within).map_err(|e| format!("no connection ({})", e.kind()))?;
        let info = handshake
            .initiate_to(Capabilities::UNKNOWN, work, nowhere, PeerAddr(addr), &mut conn)
            .map_err(|e| {
                match e {
                    _ if limit.passed() => "no answer to the handshake in time",
                    grin_p2p::Error::GenesisMismatch { .. } => "a node of another chain",
                    // a node closes a second connection from an address it still holds one from
                    grin_p2p::Error::Connection(_) | grin_p2p::Error::ConnectionClose => "the node closed the connection during the handshake",
                    grin_p2p::Error::Timeout => "no answer to the handshake in time",
                    grin_p2p::Error::Banned => "the node refuses this address",
                    grin_p2p::Error::Serialization(_) | grin_p2p::Error::BadMessage | grin_p2p::Error::UnexpectedMessage => "not a Grin node, or one this program cannot talk to",
                    _ => "the handshake failed",
                }
                .to_string()
            })?;
        drop(limit);
        let remote_work = info.total_difficulty().to_num();
        let version = ProtocolVersion::local();
        // The vendor handshake owns the TcpStream directly. Count its two
        // canonical frame lengths on success, not a reconstructed estimate
        // of any invalid or truncated handshake.
        let sent = frame_size(&Hand {
            version,
            capabilities: Capabilities::UNKNOWN,
            nonce: 0, // The randomly chosen nonce has the same wire width.
            genesis,
            total_difficulty: work,
            sender_addr: nowhere,
            receiver_addr: info.addr,
            user_agent: handshake.agent_for(proxied),
        }, version).unwrap_or(0);
        let received = frame_size(&Shake {
            version: info.version,
            capabilities: info.capabilities,
            genesis,
            total_difficulty: info.total_difficulty(),
            user_agent: info.user_agent.clone(),
        }, version).unwrap_or(0);
        Ok(Session {
            conn,
            remote_work,
            remote_height: None,
            work_changed: false,
            reply_budget: MAX_OTHER_MESSAGE,
            version: info.version,
            capabilities: info.capabilities,
            user_agent: display_agent(&info.user_agent),
            connected_in: began.elapsed(),
            work,
            height,
            last_sent: None,
            handshake_bytes: (received, sent),
            traffic: None,
        })
    }

    pub(crate) fn set_traffic(&mut self, traffic: Arc<Traffic>) {
        let (received, sent) = std::mem::take(&mut self.handshake_bytes);
        traffic.receive(received);
        traffic.send(sent);
        self.traffic = Some(traffic);
    }

    /// Ask for a numerical height before the first GetHeaders request.
    /// Its Pong is read with the bounded header exchange.
    pub(crate) fn request_height(&mut self) -> Result<(), String> {
        let ping = Ping {
            total_difficulty: self.work,
            height: self.height,
        };
        self.send_request(Type::Ping, &ping).map(|_| ())
    }

    pub(crate) fn advertised_height(&self) -> Option<u64> {
        self.remote_height
    }

    /// Ask for one bounded standard Headers frame. The caller supplies the
    /// locators from its verified tail or the start of a hinted range.
    /// None means a timed-out exchange: do not issue another Headers request
    /// on this connection, since the protocol has no request identifier.
    pub(crate) fn request_headers(
        &mut self,
        locators: &[[u8; 32]],
    ) -> Result<Option<HeaderBatch>, String> {
        self.request_headers_within(locators, HEADER_TIMEOUT)
    }

    pub(crate) fn request_headers_within(&mut self, locators: &[[u8; 32]], within: Duration) -> Result<Option<HeaderBatch>, String> {
        if within.is_zero() { return Ok(None); }
        struct Batch(Vec<BlockHeader>);
        impl ser::Readable for Batch {
            fn read<R: ser::Reader>(r: &mut R) -> Result<Self, ser::Error> {
                let n = r.read_u16()?;
                if u32::from(n) > grin_p2p::MAX_BLOCK_HEADERS {
                    return Err(ser::Error::TooLargeReadErr);
                }
                let mut v = Vec::with_capacity(usize::from(n));
                for _ in 0..n {
                    v.push(BlockHeader::read(r)?);
                }
                Ok(Self(v))
            }
        }
        let limit = usize::try_from(grin_p2p::MAX_LOCATORS).unwrap_or(0);
        if locators.is_empty() || locators.len() > limit {
            return Err("invalid header locator size".into());
        }
        let locator = msg::Locator {
            hashes: locators.iter().map(|hash| Hash::from_vec(hash)).collect(),
        };
        self.exchange::<_, Batch>(Type::GetHeaders, &locator, Type::Headers, within.min(HEADER_TIMEOUT))
            .map(|reply| reply.map(|(batch, _, took)| HeaderBatch { headers: batch.0, took }))
    }

    /// Header bootstrap needs ordinary peers, including non-PIBD ones.
    /// Segment donors are requested separately by node::bulk_discovery.
    pub(crate) fn discover_candidates(&mut self) -> Result<Option<Vec<SocketAddr>>, String> {
        let request = GetPeerAddrs { capabilities: Capabilities::UNKNOWN };
        self.exchange::<_, PeerAddrs>(
            Type::GetPeerAddrs, &request, Type::PeerAddrs, DISCOVERY_TIMEOUT,
        ).map(|reply| reply.map(|(addrs, _, _)| addrs.into_iter().map(|peer| peer.0).collect()))
    }

    /// Whether the node says it gives its state out in segments.
    pub fn serves_state(&self) -> bool {
        crate::node::donors::Request::Segments.supported(self.capabilities)
    }

    /// Whether the node says it gives header proofs.
    #[cfg(feature = "header-proofs-probe")]
    pub fn serves_proofs(&self) -> bool {
        self.capabilities.contains(Capabilities::HEADER_PROOF_HIST)
    }

    fn send<T: ser::Writeable>(&mut self, kind: Type, body: &T) -> Result<(), String> {
        let body = ser::ser_vec(body, self.version).map_err(|_| "the request cannot be written".to_string())?;
        let len = u64::try_from(body.len()).map_err(|_| "the request cannot be written".to_string())?;
        let mut bytes = ser::ser_vec(&MsgHeader::new(kind, len), self.version).map_err(|_| "the request cannot be written".to_string())?;
        bytes.extend_from_slice(&body);
        let Some(traffic) = self.traffic.as_deref() else {
            return self.conn.write_all(&bytes)
                .map_err(|e| format!("the request could not be sent ({})", e.kind()));
        };
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            let written = match self.conn.write(remaining) {
                Ok(0) => return Err("the request could not be sent (write zero)".into()),
                Ok(written) => written,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("the request could not be sent ({})", err.kind())),
            };
            traffic.send(u64::try_from(written).unwrap_or(u64::MAX));
            remaining = remaining.get(written..).ok_or("invalid socket write count")?;
        }
        Ok(())
    }

    /// Ask for the headers at `heights` with their proofs under the anchor
    /// with the hash `anchor`. `None`: no answer came within `wait`. A node
    /// ignores a request it cannot or will not answer, so that is an
    /// outcome and not a failure of the connection - but what was read
    /// half-way is lost, and the session should not be used again if the
    /// wait ended in the middle of a message.
    #[cfg(feature = "header-proofs-probe")]
    pub fn ask(&mut self, anchor: Hash, heights: &[u64], wait: Duration) -> Result<Option<Answer>, String> {
        let request = GetHeaderProofs {
            anchor,
            heights: heights.to_vec(),
        };
        let got: Option<(HeaderProofs, u64, Duration)> = self.exchange(Type::GetHeaderProofs, &request, Type::HeaderProofs, wait)?;
        Ok(got.map(|(proofs, bytes, took)| Answer { proofs, bytes, took }))
    }

    /// Ask for a segment of the rangeproof MMR at the header `block`.
    /// `None`: no answer within `wait`.
    pub fn ask_rangeproofs(&mut self, block: Hash, id: SegmentIdentifier, wait: Duration) -> Result<Option<Piece<RangeProof>>, String> {
        let request = SegmentRequest { block_hash: block, identifier: id };
        let got: Option<(SegmentResponse<RangeProof>, u64, Duration)> = self.exchange(Type::GetRangeProofSegment, &request, Type::RangeProofSegment, wait)?;
        Ok(got.map(|(answer, bytes, took)| Piece {
            block: answer.block_hash,
            segment: answer.segment,
            bitmap_root: None,
            bytes,
            took,
        }))
    }

    /// Ask for a segment of the output MMR at the header `block`. The
    /// answer carries the root of the bitmap's accumulator as well.
    pub fn ask_outputs(&mut self, block: Hash, id: SegmentIdentifier, wait: Duration) -> Result<Option<Piece<OutputIdentifier>>, String> {
        let request = SegmentRequest { block_hash: block, identifier: id };
        let got: Option<(OutputSegmentResponse, u64, Duration)> = self.exchange(Type::GetOutputSegment, &request, Type::OutputSegment, wait)?;
        Ok(got.map(|(answer, bytes, took)| Piece {
            block: answer.response.block_hash,
            segment: answer.response.segment,
            bitmap_root: Some(answer.output_bitmap_root),
            bytes,
            took,
        }))
    }

    fn send_request<T: ser::Writeable>(&mut self, ask: Type, body: &T) -> Result<Instant, String> {
        if let Some(last) = self.last_sent {
            std::thread::sleep(ASK_GAP.saturating_sub(last.elapsed()));
        }
        let began = Instant::now();
        self.send(ask, body)?;
        self.last_sent = Some(began);
        Ok(began)
    }

    /// Send one request and read until its answer comes, answering pings
    /// and reading past everything else. `None`: no answer within `wait`.
    fn exchange<B: ser::Writeable, R: ser::Readable>(&mut self, ask: Type, body: &B, answer: Type, wait: Duration) -> Result<Option<(R, u64, Duration)>, String> {
        let began = self.send_request(ask, body)?;
        let until = if matches!(answer, Type::Headers | Type::PeerAddrs) {
            began.checked_add(wait)
        } else {
            None
        };
        let mut remaining = self.reply_budget;
        loop {
            let mut stream = ReplyStream {
                socket: &self.conn,
                until,
                traffic: self.traffic.as_deref(),
            };
            let left = wait.saturating_sub(began.elapsed());
            if left.is_zero() {
                return Ok(None);
            }
            let _ = self.conn.set_read_timeout(Some(left));
            let header = match msg::read_header(&mut stream, self.version) {
                Ok(MsgHeaderWrapper::Known(header)) => header,
                Ok(MsgHeaderWrapper::Unknown(len, _)) if len <= MAX_OTHER_MESSAGE => {
                    if until.is_some() {
                        remaining = remaining
                            .checked_sub(len.saturating_add(11))
                            .ok_or("unsolicited message budget exhausted")?;
                    }
                    msg::read_discard(len, &mut stream).map_err(|_| "the connection ended".to_string())?;
                    continue;
                }
                Ok(MsgHeaderWrapper::Unknown(..)) => return Err("the node sent a message too large to read past".to_string()),
                Err(grin_p2p::Error::Connection(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
                Err(_) => return Err("the connection ended".to_string()),
            };
            // the body may take its time, the wait for it is not cut short
            let _ = self.conn.set_read_timeout(Some(wait.max(Duration::from_secs(10))));
            if until.is_some() && header.msg_type != answer {
                remaining = remaining
                    .checked_sub(header.msg_len.saturating_add(11))
                    .ok_or("unsolicited message budget exhausted")?;
            }
            if header.msg_type == answer {
                if header.msg_len > self.reply_budget && answer == Type::Headers {
                    return Err("header reply exceeds the session budget".to_string());
                }
                let read: R = msg::read_body(&header, &mut stream, self.version).map_err(|_| "the answer could not be read".to_string())?;
                let took = began.elapsed();
                if until.is_some() && took >= wait {
                    return Ok(None);
                }
                let bytes = header.msg_len.saturating_add(u64::try_from(MsgHeader::LEN).unwrap_or(0));
                return Ok(Some((read, bytes, took)));
            }
            match header.msg_type {
                Type::Ping => {
                    let ping: Ping = msg::read_body(&header, &mut stream, self.version)
                        .map_err(|_| "the connection ended".to_string())?;
                    self.work_changed |= self.remote_work != ping.total_difficulty.to_num();
                    self.remote_height = Some(ping.height);
                    let pong = Pong {
                        total_difficulty: self.work,
                        height: self.height,
                    };
                    self.send(Type::Pong, &pong)?;
                }
                Type::Pong => {
                    let pong: Pong = msg::read_body(&header, &mut stream, self.version)
                        .map_err(|_| "the connection ended".to_string())?;
                    self.work_changed |= self.remote_work != pong.total_difficulty.to_num();
                    self.remote_height = Some(pong.height);
                }
                _ if header.msg_len <= MAX_OTHER_MESSAGE => {
                    msg::read_discard(header.msg_len, &mut stream).map_err(|_| "the connection ended".to_string())?;
                }
                _ => return Err("the node sent a message too large to read past".to_string()),
            }
        }
    }
}

/// The bounded response to one GetHeaders request.
pub(crate) struct HeaderBatch {
    pub(crate) headers: Vec<BlockHeader>,
    pub(crate) took: Duration,
}

/// A segment a node gave, and what it cost.
pub struct Piece<T> {
    /// The header the node says the segment is at.
    pub block: Hash,
    /// The segment.
    pub segment: Segment<T>,
    /// The root of the bitmap's accumulator, where the answer carries one.
    pub bitmap_root: Option<Hash>,
    /// Bytes of the message, header included.
    pub bytes: u64,
    /// From the request written to the answer read.
    pub took: Duration,
}

#[cfg(test)]
mod bootstrap_tests {
    use super::*;
    use std::net::TcpListener;

    fn protocol_error(error: impl std::fmt::Debug) -> io::Error {
        io::Error::other(format!("{error:?}"))
    }

    fn send_wire(socket: &mut TcpStream, kind: Type, body: &[u8]) -> io::Result<u64> {
        let len = u64::try_from(body.len()).map_err(io::Error::other)?;
        let header = MsgHeader::new(kind, len);
        let mut packet = ser::ser_vec(&header, ProtocolVersion::local()).map_err(io::Error::other)?;
        packet.extend_from_slice(body);
        socket.write_all(&packet)?;
        u64::try_from(packet.len()).map_err(io::Error::other)
    }

    fn size<T: ser::Writeable>(body: &T) -> io::Result<u64> {
        frame_size(body, ProtocolVersion::local()).ok_or_else(|| io::Error::other("fixture frame size"))
    }

    #[test]
    fn a_node_that_drips_its_handshake_is_left_at_the_deadline() -> io::Result<()> {
        let net = fly_chain_headers::Net::Automated;
        net.enter();
        let (addr, node) = crate::greeting::fixture::dripping()?;
        let began = Instant::now();
        let ended = Session::handshake_on(TcpStream::connect(addr)?, addr, net.genesis_hash(), 1, 0, began, Duration::from_millis(200));
        assert!(began.elapsed() < Duration::from_millis(1_400));
        assert_eq!(ended.err().as_deref(), Some("no answer to the handshake in time"));
        node.join().map_err(|_| io::Error::other("node panicked"))
    }

    #[test]
    fn bootstrap_meter_counts_handshake_referrals_and_rejected_header_bytes() -> io::Result<()> {
        let net = fly_chain_headers::Net::Automated;
        net.enter();
        let genesis = net.genesis_hash();
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let addr = listener.local_addr()?;
        let neighbor = SocketAddr::from(([127, 0, 0, 1], 19000));
        let thread = std::thread::spawn(move || -> io::Result<(u64, u64)> {
            net.enter();
            let version = ProtocolVersion::local();
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(4)))?;
            let hand: Hand = msg::read_message(&mut socket, version, Type::Hand).map_err(protocol_error)?;
            let mut client_sent = size(&hand)?;
            assert_eq!(hand.genesis, Hash::from_vec(&genesis));
            let shake = Shake {
                version,
                capabilities: Capabilities::UNKNOWN,
                genesis: hand.genesis,
                total_difficulty: hand.total_difficulty,
                user_agent: "loopback".into(),
            };
            let raw = ser::ser_vec(&shake, version).map_err(io::Error::other)?;
            let mut client_received = send_wire(&mut socket, Type::Shake, &raw)?;
            let request: GetPeerAddrs = msg::read_message(&mut socket, version, Type::GetPeerAddrs)
                .map_err(protocol_error)?;
            client_sent = client_sent.saturating_add(size(&request)?);
            let referrals = PeerAddrs { peers: vec![PeerAddr(neighbor)] };
            let raw = ser::ser_vec(&referrals, version).map_err(io::Error::other)?;
            client_received = client_received.saturating_add(send_wire(&mut socket, Type::PeerAddrs, &raw)?);
            let ping: Ping = msg::read_message(&mut socket, version, Type::Ping)
                .map_err(protocol_error)?;
            client_sent = client_sent.saturating_add(size(&ping)?);

            let loc: msg::Locator = msg::read_message(&mut socket, version, Type::GetHeaders)
                .map_err(protocol_error)?;
            assert_eq!(loc.hashes, [Hash::from_vec(&[1; 32]), Hash::from_vec(&[2; 32])]);
            client_sent = client_sent.saturating_add(size(&loc)?);
            let raw = ser::ser_vec(&msg::Headers { headers: Vec::new() }, version).map_err(io::Error::other)?;
            client_received = client_received.saturating_add(send_wire(&mut socket, Type::Headers, &raw)?);

            let loc: msg::Locator = msg::read_message(&mut socket, version, Type::GetHeaders)
                .map_err(protocol_error)?;
            client_sent = client_sent.saturating_add(size(&loc)?);
            client_received = client_received.saturating_add(send_wire(
                &mut socket, Type::Headers, &u16::MAX.to_be_bytes(),
            )?);
            Ok((client_received, client_sent))
        });

        let meter = Arc::new(Traffic::default());
        let mut session = Session::connect(addr, genesis, 1, 0).map_err(io::Error::other)?;
        session.set_traffic(meter.clone());
        let began = Instant::now();
        assert_eq!(session.discover_candidates().map_err(io::Error::other)?, Some(vec![neighbor]));
        session.request_height().map_err(io::Error::other)?;
        assert!(began.elapsed() >= ASK_GAP);
        let batch = session.request_headers(&[[1; 32], [2; 32]]).map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("missing header answer"))?;
        assert!(batch.headers.is_empty());
        assert!(session.request_headers(&[[3; 32]]).is_err());
        let (received, sent) = thread.join().map_err(|_| io::Error::other("frame fixture panicked"))??;
        assert_eq!((meter.received(), meter.sent()), (received, sent));
        Ok(())
    }
}

#[cfg(all(test, feature = "header-proofs-probe"))]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// Each height comes with its two predecessors, in order and once; a
    /// request never carries more than the node takes.
    #[test]
    fn heights_come_with_their_predecessors() {
        assert_eq!(with_predecessors(&[10]), Some(vec![8, 9, 10]));
        assert_eq!(with_predecessors(&[10, 20]), Some(vec![8, 9, 10, 18, 19, 20]));
        assert_eq!(with_predecessors(&[20, 10]), Some(vec![8, 9, 10, 18, 19, 20]), "in order whatever the order given");
        assert_eq!(with_predecessors(&[10, 11]), Some(vec![8, 9, 10, 11]), "none twice");
        assert_eq!(with_predecessors(&[2]), Some(vec![0, 1, 2]));
        assert_eq!(with_predecessors(&[1]), None, "no two predecessors");
        assert_eq!(with_predecessors(&[]), None);
        let most: Vec<u64> = (0..21).map(|i| 100 + 10 * i).collect();
        assert_eq!(with_predecessors(&most).unwrap().len(), 63);
        let more: Vec<u64> = (0..22).map(|i| 100 + 10 * i).collect();
        assert_eq!(with_predecessors(&more), None, "sixty-six heights are more than a request carries");
    }

    /// A sample: runs of three that do not touch, inside the stretch, each
    /// at most once, as many as asked for or all there are.
    #[test]
    fn a_sample_is_drawn_in_runs_of_three() {
        let mut state = 7u64;
        let mut random = move || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            state >> 11
        };
        let tops = sample(1, 4_117_948, 1000, &mut random);
        assert_eq!(tops.len(), 1000);
        assert!(tops.windows(2).all(|pair| pair[0] + 3 <= pair[1]), "no two runs touch");
        assert!(tops.iter().all(|top| *top >= 3 && *top < 4_117_948 && (top - 1) % 3 == 2));
        assert!(tops.iter().any(|top| *top < 1_048_320) && tops.iter().any(|top| *top > 3_000_000), "over the whole stretch");
        for request in tops.chunks(21) {
            assert_eq!(with_predecessors(request).unwrap().len(), request.len() * 3);
        }
        // a short stretch: every run, whatever the source says
        assert_eq!(sample(1, 20, 50, || 0), vec![3, 6, 9, 12, 15, 18]);
        assert_eq!(sample(1, 4, 50, || 0), vec![3]);
        assert_eq!(sample(1, 3, 50, || 0), Vec::<u64>::new());
        assert_eq!(sample(10, 5, 50, || 0), Vec::<u64>::new());
        assert_eq!(sample(1, 1000, 0, || 0), Vec::<u64>::new());
        // a source that repeats itself: fewer heights, and an end
        assert_eq!(sample(1, 1000, 5, || 4), vec![15]);
    }

    /// Heights are spread over the whole stretch, each with room for its
    /// two predecessors above the lower end, and none at the upper end.
    #[test]
    fn heights_are_spread_over_the_stretch() {
        assert_eq!(spread(100, 200, 4), vec![102, 126, 151, 175]);
        assert_eq!(spread(100, 104, 4), vec![102, 103], "a short stretch gives fewer");
        assert_eq!(spread(100, 102, 4), Vec::<u64>::new());
        assert_eq!(spread(100, 50, 4), Vec::<u64>::new());
        assert_eq!(spread(100, 200, 0), Vec::<u64>::new());
        let many = spread(1_048_320, 4_113_930, 21);
        assert_eq!(many.len(), 21);
        assert!(many.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(*many.first().unwrap() == 1_048_322 && *many.last().unwrap() < 4_113_930);
    }
}
