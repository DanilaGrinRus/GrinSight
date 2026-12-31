//! Direct diagnostic and bootstrap connections to a Grin node.
use grin_core::core::hash::Hash;
use grin_core::core::{BlockHeader, OutputIdentifier, Segment, SegmentIdentifier};
use grin_core::pow::Difficulty;
use grin_core::ser::{self, ProtocolVersion};
use grin_p2p::msg::{
    self, GetPeerAddrs, Hand, MsgHeader, MsgHeaderWrapper, OutputSegmentResponse, PeerAddrs,
    Ping, Pong, SegmentRequest, SegmentResponse, Shake, Type,
};
use grin_util::secp::pedersen::RangeProof;
use grin_p2p::{Capabilities, PeerAddr};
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
