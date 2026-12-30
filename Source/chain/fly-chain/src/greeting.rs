//! One deadline over a whole Grin handshake. The network code bounds each
//! read only, so a node that sends one byte at a time, or whoever stands in
//! front of it, could hold the waiting thread for hours.
use grin_core::pow::Difficulty;
use grin_p2p::handshake::Handshake;
use grin_p2p::types::NetAdapter;
use grin_p2p::{Capabilities, Peer, PeerAddr};
use std::io;
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Longest handshake on an open stream.
pub(crate) const WITHIN: Duration = Duration::from_secs(20);

/// A node tells its guests apart by the IP address alone. While another wallet
/// or node of the same address is with it, or for as long as it takes to notice
/// that one left, it closes a new connection without a word.
pub(crate) const CLOSED: &str = "the connection was closed";

/// Close `socket` from outside, also under a read another thread waits in.
pub(crate) fn hang_up(socket: &TcpStream) {
    let _ = socket.shutdown(Shutdown::Both);
    #[cfg(windows)]
    fly_windows_socket::cancel_pending(socket);
}

/// Closes a stream when its time is up, unless dropped before.
pub(crate) struct Limit {
    began: Instant,
    within: Duration,
    _done: Sender<()>,
}

impl Limit {
    pub(crate) fn over(conn: &TcpStream, within: Duration) -> io::Result<Limit> {
        let began = Instant::now();
        let socket = conn.try_clone()?;
        let (done, ended) = channel::<()>();
        thread::Builder::new().name("fly-chain-greet".into()).spawn(move || {
            // Dropping `done` ends this wait as soon as the handshake is over.
            if matches!(ended.recv_timeout(within), Err(RecvTimeoutError::Timeout)) {
                hang_up(&socket);
            }
        })?;
        Ok(Limit { began, within, _done: done })
    }

    /// Whether the time is up.
    pub(crate) fn passed(&self) -> bool {
        self.began.elapsed() >= self.within
    }
}

/// Shake hands over `conn`, for no longer than `within` altogether.
pub(crate) fn greet(conn: TcpStream, addr: SocketAddr, work: u64, handshake: &Handshake, adapter: Arc<dyn NetAdapter>, within: Duration) -> Result<Peer, String> {
    let limit = Limit::over(&conn, within).map_err(|_| "no connection".to_string())?;
    // this process listens nowhere; it says so
    let nowhere = PeerAddr(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0));
    let peer = Peer::connect_to(conn, Capabilities::UNKNOWN, Difficulty::from_num(work), nowhere, PeerAddr(addr), handshake, adapter);
    let late = limit.passed();
    drop(limit);
    peer.map_err(|e| {
        let why = if late { "no answer in time" } else { handshake_error(&e) };
        why.to_string()
    })
}

fn handshake_error(e: &grin_p2p::Error) -> &'static str {
    match e {
        grin_p2p::Error::GenesisMismatch { .. } => "a node of another chain",
        grin_p2p::Error::Connection(_) | grin_p2p::Error::ConnectionClose => CLOSED,
        grin_p2p::Error::Timeout => "no answer in time",
        grin_p2p::Error::Serialization(_) | grin_p2p::Error::BadMessage | grin_p2p::Error::UnexpectedMessage => {
            "not a Grin node, or one this program cannot talk to"
        }
        grin_p2p::Error::Banned => "the node refuses this address",
        _ => "the handshake failed",
    }
}

/// Nodes on this computer for the length of one test.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use fly_chain_headers::Net;
    use grin_core::ser::{self, ProtocolVersion};
    use grin_p2p::msg::{self, MsgHeader, Type};
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    /// The node at `.0` takes one connection and announces a message of a
    /// kind nobody knows. It sends that a byte at a time, for two seconds in
    /// all: every byte restarts the read timeout of the network code.
    pub(crate) fn dripping() -> io::Result<(SocketAddr, JoinHandle<()>)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let node = thread::spawn(move || {
            Net::Automated.enter();
            let Ok((mut socket, _)) = listener.accept() else { return };
            let Ok(mut header) = ser::ser_vec(&MsgHeader::new(Type::Shake, 1024), ProtocolVersion::local()) else { return };
            if let Some(kind) = header.get_mut(2) { *kind = 200; }
            if socket.write_all(&header).is_err() { return; }
            for _ in 0..20 {
                thread::sleep(Duration::from_millis(100));
                if socket.write_all(&[0]).is_err() { return; }
            }
        });
        Ok((addr, node))
    }

    /// The node at `.0` shakes hands on one connection and gives it back.
    pub(crate) fn polite() -> io::Result<(SocketAddr, JoinHandle<Result<TcpStream, String>>)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let node = thread::spawn(move || {
            Net::Automated.enter();
            let (mut socket, _) = listener.accept().map_err(|e| e.to_string())?;
            let version = ProtocolVersion::local();
            let hand: msg::Hand = msg::read_message(&mut socket, version, Type::Hand).map_err(|e| format!("{e:?}"))?;
            let shake = msg::Shake {
                version, capabilities: Capabilities::UNKNOWN, genesis: hand.genesis,
                total_difficulty: hand.total_difficulty, user_agent: "loopback".into(),
            };
            let body = ser::ser_vec(&shake, version).map_err(|e| e.to_string())?;
            let length = u64::try_from(body.len()).map_err(|e| e.to_string())?;
            let mut frame = ser::ser_vec(&MsgHeader::new(Type::Shake, length), version).map_err(|e| e.to_string())?;
            frame.extend(body);
            socket.write_all(&frame).map_err(|e| e.to_string())?;
            Ok(socket)
        });
        Ok((addr, node))
    }

    /// What this side of a handshake needs on the automated network.
    pub(crate) fn ours() -> (Handshake, Arc<dyn NetAdapter>) {
        Net::Automated.enter();
        let (events, _inbox) = std::sync::mpsc::sync_channel(1);
        let adapter = crate::adapter::Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default())
            .connection(SocketAddr::from((Ipv4Addr::LOCALHOST, 1)), Arc::default(), false, true);
        let genesis = grin_core::core::hash::Hash::from_vec(&Net::Automated.genesis_hash());
        (crate::handshake(genesis), Arc::new(adapter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    type Checked = Result<(), Box<dyn std::error::Error>>;

    fn greeting(addr: SocketAddr, within: Duration) -> io::Result<Result<Peer, String>> {
        let (handshake, adapter) = fixture::ours();
        Ok(greet(TcpStream::connect(addr)?, addr, 1, &handshake, adapter, within))
    }

    #[test]
    fn a_handshake_sent_byte_by_byte_ends_at_its_deadline() -> Checked {
        let (addr, node) = fixture::dripping()?;
        let began = Instant::now();
        let ended = greeting(addr, Duration::from_millis(200))?.err();
        assert!(began.elapsed() < Duration::from_millis(1_400));
        assert_eq!(ended.as_deref(), Some("no answer in time"));
        node.join().map_err(|_| "node panicked")?;
        Ok(())
    }

    #[test]
    fn a_finished_handshake_is_not_cut_at_the_deadline() -> Checked {
        let (addr, node) = fixture::polite()?;
        let within = Duration::from_millis(500);
        let peer = greeting(addr, within)??;
        let mut socket = node.join().map_err(|_| "node panicked")??;
        // Read past the deadline: an open, quiet stream has nothing to give.
        socket.set_read_timeout(Some(within.saturating_add(Duration::from_millis(200))))?;
        let quiet = socket.read(&mut [0u8]).err().map(|e| e.kind());
        assert!(matches!(quiet, Some(io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)), "{quiet:?}");
        assert!(peer.is_connected());
        peer.stop("test finished");
        Ok(())
    }

    /// Sends a `Headers` message that claims `count` headers and carries one,
    /// and answers whether the connection was closed for it.
    fn closed_after_headers(count: u16) -> Result<bool, Box<dyn std::error::Error>> {
        use grin_core::ser::{self, ProtocolVersion};
        use grin_p2p::msg::{MsgHeader, Type};
        use std::io::Write;

        // The reader thread knows only the network of the whole process.
        grin_core::global::init_global_chain_type(fly_chain_headers::Net::Automated.chain_type());
        let (addr, node) = fixture::polite()?;
        let peer = greeting(addr, Duration::from_secs(5))??;
        let mut socket = node.join().map_err(|_| "node panicked")??;
        let version = ProtocolVersion::local();
        let header = grin_core::pow::mine_genesis_block().map_err(|e| e.to_string())?.header;
        let mut body = count.to_be_bytes().to_vec();
        body.extend(ser::ser_vec(&header, version).map_err(|e| e.to_string())?);
        let length = u64::try_from(body.len())?;
        let mut frame = ser::ser_vec(&MsgHeader::new(Type::Headers, length), version).map_err(|e| e.to_string())?;
        frame.extend(body);
        socket.write_all(&frame)?;
        socket.set_read_timeout(Some(Duration::from_secs(1)))?;
        let left = socket.read(&mut [0u8]).map_err(|e| e.kind());
        peer.stop("test finished");
        match left {
            Ok(0) | Err(io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => Ok(true),
            Err(io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
            other => Err(format!("{other:?}").into()),
        }
    }

    /// A count of zero in front of a header must end the connection like any
    /// other broken message, not the thread that reads it: without that thread
    /// the connection stays open and deaf until it is found silent.
    #[test]
    fn a_headers_message_with_a_wrong_count_closes_the_connection() -> Checked {
        assert!(!closed_after_headers(1)?, "a right message was refused");
        assert!(closed_after_headers(0)?);
        assert!(closed_after_headers(2)?);
        Ok(())
    }

    /// The bound of the output and kernel counts follows the height a sender
    /// claims; the largest height must not overflow it.
    #[test]
    fn a_header_that_claims_the_largest_height_is_read() -> Checked {
        use grin_core::core::{BlockHeader, UntrustedBlockHeader};
        use grin_core::ser::{self, DeserializationMode, ProtocolVersion};
        use grin_core::{consensus, global, pow};

        fly_chain_headers::Net::Automated.enter();
        let mut header = pow::mine_genesis_block().map_err(|e| e.to_string())?.header;
        header.height = u64::MAX;
        header.version = consensus::header_version(header.height);
        pow::pow_size(&mut header, Difficulty::from_num(1), global::proofsize(), global::min_edge_bits())
            .map_err(|e| e.to_string())?;
        let version = ProtocolVersion::local();
        let bytes = ser::ser_vec(&header, version).map_err(|e| e.to_string())?;
        let read: UntrustedBlockHeader = ser::deserialize(&mut bytes.as_slice(), version, DeserializationMode::default())
            .map_err(|e| e.to_string())?;
        assert_eq!(BlockHeader::from(read), header);
        Ok(())
    }
}
