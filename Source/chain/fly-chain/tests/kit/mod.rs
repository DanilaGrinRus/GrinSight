//! What the tests of the program share: nodes to talk to - the Grin node's
//! own network code with headers, and if wanted a real chain, behind it -
//! and the program run as a process.
#![allow(dead_code)]
use crate::checked::{Checked, TestFailure, TestResult};

use chrono::{DateTime, Utc};
use fly_chain_headers::Net;
use fly_chain_state::testkit::Source;
use grin_chain as chain;
use grin_chain::txhashset::BitmapChunk;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{self, BlockHeader, OutputIdentifier, Segment, SegmentIdentifier, TxKernel};
use grin_core::global::{self, ChainTypes};
use grin_core::pow::Difficulty;
use grin_core::ser::{self, ProtocolVersion, Writeable};
use grin_p2p::handshake::Handshake;
use grin_p2p::msg::{self, GetHeaderProofs, HeaderProofs, MsgHeader, MsgHeaderWrapper, Type};
use grin_p2p::types::NetAdapter;
use grin_p2p::types::{HeaderSegmentAcceptance, TxHashSetRead};
use grin_p2p::{Capabilities, ChainAdapter, P2PConfig, Peer, PeerAddr, PeerInfo};
use grin_util::secp::pedersen::RangeProof;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub mod traffic;

#[cfg(not(target_os = "android"))]
pub const FLY: &str = env!("CARGO_BIN_EXE_fly-chain");
// Installed beside the test runner, independent of the cross-compile host.
#[cfg(target_os = "android")]
pub const FLY: &str = "./fly-chain";

pub struct Temp(pub PathBuf);
impl Temp {
    pub fn new(tag: &str) -> TestResult<Temp> {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let p = std::env::temp_dir().join(format!("fly-chain-{tag}-{}", u64::from_le_bytes(r)));
        std::fs::create_dir_all(&p).checked()?;
        Ok(Temp(p))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Replay = (Arc<std::collections::HashMap<Hash, core::Block>>, usize);

/// What the node's network code is given in these tests: a list of
/// headers and, for a node that gives its state out, the chain behind them.
pub struct Served {
    pub replay: std::sync::OnceLock<Replay>,
    pub referrals: Mutex<Vec<PeerAddr>>,
    pub discovery_requests: AtomicUsize,
    pub headers: Mutex<Vec<BlockHeader>>,
    pub requests: AtomicUsize,
    /// Work claimed in the handshake and in pongs, if not the chain's own.
    pub boast: Option<u64>,
    /// The node's chain, if it gives its state out in segments.
    pub source: Option<Arc<RwLock<Source>>>,
    /// Requests for segments received.
    pub asked: AtomicUsize,
    /// Requests for segments answered.
    pub answered: AtomicUsize,
    /// How many requests for segments are answered at all; the rest get
    /// silence, as a node gives when it cannot answer.
    pub limit: AtomicUsize,
    /// Send segments of the output MMR with every output changed.
    pub bend: AtomicBool,
    /// The largest segments of the output MMR this node gives; a request
    /// for a larger one gets silence.
    pub max_output_height: AtomicU8,
    /// The heights of the segments of the output MMR it was asked for.
    pub output_heights: Mutex<Vec<u8>>,
    /// Requests for blocks received.
    pub blocks_asked: AtomicUsize,
    pub bulk_reads: Mutex<Vec<std::time::Instant>>,
    /// Send blocks with a range proof changed.
    pub bend_blocks: AtomicBool,
    /// Answer no request for a block.
    pub mute_blocks: AtomicBool,
    /// Requests for segments of the rangeproof MMR received.
    pub proofs_asked: AtomicUsize,
    pub kernels_asked: AtomicUsize,
    pub bend_kernels: AtomicBool,
    /// Send segments of the rangeproof MMR with a proof changed.
    pub bend_proofs: AtomicBool,
    /// Header proofs: 1 - a field of the first header changed (its place
    /// in the header MMR is not affected by that), 2 - a hash of the first
    /// path changed.
    pub bend_header_proofs: AtomicUsize,
    /// Requests for header proofs received.
    pub header_proofs_asked: AtomicUsize,
    /// Stem transactions received: somebody's, on their way.
    pub stems: Mutex<Vec<core::Transaction>>,
    /// The transactions the node holds, as a node holds what it was sent
    /// and found valid.
    pub pool: Mutex<Vec<core::Transaction>>,
    /// Kernels of transactions it was told of and has yet to ask for.
    pub told: Mutex<Vec<Hash>>,
    /// Requests for a transaction received.
    pub txs_asked: AtomicUsize,
}
impl Served {
    /// The node's segmenter for the state at `hash`, as a node's adapter
    /// finds it: an error - which the network code turns into silence - if
    /// the node's archive header is another one.
    fn segmenter(&self, hash: Hash) -> Result<chain::txhashset::Segmenter, chain::Error> {
        self.bulk_reads.lock().map_err(|_|fixture_failure("bulk counter"))?.push(std::time::Instant::now());
        self.asked.fetch_add(1, Ordering::Relaxed);
        let none = || chain::Error::Other("none".into());
        let source = self.source.as_ref().ok_or_else(none)?.read().map_err(|_| fixture_failure("source lock"))?;
        let segmenter = source.chain.segmenter()?;
        if segmenter.header().hash() != hash || self.answered.load(Ordering::Relaxed) >= self.limit.load(Ordering::Relaxed) {
            return Err(none());
        }
        self.answered.fetch_add(1, Ordering::Relaxed);
        Ok(segmenter)
    }
    fn header_proofs(&self, anchor: Hash, heights: &[u64]) -> Result<Option<HeaderProofs>, chain::Error> {
        if self.source.is_none() {
            return Ok(None);
        }
        let headers = self.headers.lock().map_err(|_| fixture_failure("headers lock"))?;
        let Some(anchor) = headers.iter().find(|h| h.hash() == anchor) else {
            return Ok(None);
        };
        let mut backend = core::pmmr::VecBackend::<BlockHeader>::new();
        {
            let mut mmr = core::pmmr::PMMR::new(&mut backend);
            let before_anchor = usize::try_from(anchor.height).map_err(|_| fixture_failure("anchor height"))?;
            for header in headers.iter().take(before_anchor) {
                mmr.push(header).map_err(|_| fixture_failure("header range"))?;
            }
        }
        let wanted: Vec<BlockHeader> = heights.iter()
            .filter_map(|height| headers.get(usize::try_from(*height).ok()?).cloned())
            .collect();
        if wanted.len() != heights.len() {
            return Ok(None);
        }
        Ok(grin_p2p::header_proof::build_header_proofs(&backend, anchor, &wanted).ok())
    }
}

fn fixture_failure(operation: &str) -> chain::Error {
    chain::Error::Other(format!("failed node fixture operation: {operation}"))
}

impl ChainAdapter for Served {
    fn total_difficulty(&self) -> Result<Difficulty, chain::Error> {
        let headers = self.headers.lock().map_err(|_| fixture_failure("headers lock"))?;
        let own = headers.last().ok_or_else(|| fixture_failure("missing chain tip"))?.total_difficulty();
        Ok(self.boast.map_or(own, Difficulty::from_num))
    }
    fn total_height(&self) -> Result<u64, chain::Error> {
        let headers = self.headers.lock().map_err(|_| fixture_failure("headers lock"))?;
        Ok(headers.last().ok_or_else(|| fixture_failure("missing chain tip"))?.height)
    }
    fn locate_headers(&self, locator: &[Hash]) -> Result<Vec<BlockHeader>, chain::Error> {
        self.bulk_reads.lock().map_err(|_| fixture_failure("bulk counter"))?.push(Instant::now());
        self.requests.fetch_add(1, Ordering::Relaxed);
        let headers = self.headers.lock().map_err(|_| fixture_failure("headers lock"))?;
        // as a node does: the first hash it has on its chain, and what follows
        let known = locator.iter().find_map(|hash| headers.iter().position(|h| h.hash() == *hash));
        Ok(match known {
            Some(at) => headers.iter().skip(at.saturating_add(1)).take(512).cloned().collect(),
            None => Vec::new(),
        })
    }
    fn transaction_received(&self, tx: core::Transaction, stem: bool) -> Result<bool, chain::Error> {
        if stem {
            self.stems.lock().map_err(|_| fixture_failure("stem pool lock"))?.push(tx);
        } else {
            self.pool.lock().map_err(|_| fixture_failure("pool lock"))?.push(tx);
        }
        Ok(true)
    }
    fn get_transaction(&self, kernel: Hash) -> Option<core::Transaction> {
        // as a node does: from its pool, never a stem transaction
        self.txs_asked.fetch_add(1, Ordering::Relaxed);
        self.pool.lock().ok()?.iter().find(|tx| tx.kernels().iter().any(|k| k.hash() == kernel)).cloned()
    }
    fn tx_kernel_received(&self, kernel: Hash, _: &PeerInfo) -> Result<bool, chain::Error> {
        // a node asks whoever told it for the transaction; see `Node::start_with`
        self.told.lock().map_err(|_| fixture_failure("announced kernel lock"))?.push(kernel);
        Ok(true)
    }
    fn block_received(&self, _: core::Block, _: &PeerInfo, _: chain::Options) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn compact_block_received(&self, _: core::CompactBlock, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn header_received(&self, _: BlockHeader, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn headers_received(&self, _: &[BlockHeader], _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn locate_header_segment(&self, _: SegmentIdentifier, _: &PeerInfo) -> Result<Option<Vec<BlockHeader>>, chain::Error> {
        Ok(None)
    }
    fn get_block(&self, hash: Hash, _: &PeerInfo) -> Option<core::Block> {
        self.bulk_reads.lock().ok()?.push(std::time::Instant::now());
        self.blocks_asked.fetch_add(1, Ordering::Relaxed);
        if self.mute_blocks.load(Ordering::Relaxed) {
            return None;
        }
        let source = self.source.as_ref()?.read().ok()?;
        if let Some((blocks, delay)) = self.replay.get() {
            if let Some(block) = blocks.get(&hash) {
                if *delay != 0 {
                    std::thread::sleep(Duration::from_millis(*delay as u64));
                }
                return Some(block.clone());
            }
        }
        let mut block = source.chain.get_block(&hash).ok()?;
        if self.bend_blocks.load(Ordering::Relaxed) {
            // not the block the header is about: one range proof changed
            block.body.outputs.first_mut()?.proof.proof[30] ^= 1;
        }
        Some(block)
    }
    fn get_header_proofs(&self, anchor: Hash, heights: &[u64], _: &PeerInfo) -> Result<Option<HeaderProofs>, chain::Error> {
        self.header_proofs_asked.fetch_add(1, Ordering::Relaxed);
        let Some(mut proofs) = self.header_proofs(anchor, heights)? else {
            return Ok(None);
        };
        match self.bend_header_proofs.load(Ordering::Relaxed) {
            1 => {
                let item = proofs.items.first_mut().ok_or_else(|| fixture_failure("empty proof list"))?;
                item.header.output_mmr_size = item.header.output_mmr_size.checked_add(1)
                    .ok_or_else(|| fixture_failure("output size overflow"))?;
            }
            2 => {
                let item = proofs.items.first_mut().ok_or_else(|| fixture_failure("empty proof list"))?;
                *item.path.first_mut().ok_or_else(|| fixture_failure("missing proof sibling"))? = Hash::from_vec(&[7; 32]);
            }
            _ => {}
        }
        Ok(Some(proofs))
    }
    fn txhashset_read(&self, _: Hash) -> Option<TxHashSetRead> {
        None
    }
    fn txhashset_archive_header(&self) -> Result<BlockHeader, chain::Error> {
        Err(chain::Error::Other("none".into()))
    }
    fn txhashset_receive_ready(&self) -> bool {
        false
    }
    fn txhashset_download_update(&self, _: DateTime<Utc>, _: u64, _: u64) -> bool {
        false
    }
    fn txhashset_write(&self, _: Hash, _: File, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(false)
    }
    fn get_tmp_dir(&self) -> PathBuf {
        std::env::temp_dir()
    }
    fn get_tmpfile_pathname(&self, name: String) -> PathBuf {
        std::env::temp_dir().join(name)
    }
    fn get_kernel_segment(&self, hash: Hash, id: SegmentIdentifier) -> Result<Segment<TxKernel>, chain::Error> {
        self.kernels_asked.fetch_add(1, Ordering::Relaxed);
        let segment = self.segmenter(hash)?.kernel_segment(id)?;
        if !self.bend_kernels.load(Ordering::Relaxed) {
            return Ok(segment);
        }
        let (id, hash_pos, hashes, leaf_pos, mut leaves, proof) = segment.parts();
        if let Some(byte) = leaves.first_mut().and_then(|kernel| kernel.excess.0.first_mut()) {
            *byte ^= 1;
        }
        Ok(Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof))
    }
    fn get_bitmap_segment(&self, hash: Hash, id: SegmentIdentifier) -> Result<(Segment<BitmapChunk>, Hash), chain::Error> {
        self.segmenter(hash)?.bitmap_segment(id)
    }
    fn get_output_segment(&self, hash: Hash, id: SegmentIdentifier) -> Result<(Segment<OutputIdentifier>, Hash), chain::Error> {
        self.output_heights.lock().map_err(|_| fixture_failure("output height lock"))?.push(id.height);
        if id.height > self.max_output_height.load(Ordering::Relaxed) {
            self.bulk_reads.lock().map_err(|_|fixture_failure("bulk counter"))?.push(std::time::Instant::now());
        self.asked.fetch_add(1, Ordering::Relaxed);
            return Err(chain::Error::InvalidSegmentHeight);
        }
        let (segment, bitmap_root) = self.segmenter(hash)?.output_segment(id)?;
        if !self.bend.load(Ordering::Relaxed) {
            return Ok((segment, bitmap_root));
        }
        let (id, hash_pos, hashes, leaf_pos, mut leaves, proof) = segment.parts();
        for leaf in &mut leaves {
            leaf.commit.0[9] ^= 1;
        }
        Ok((Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof), bitmap_root))
    }
    fn get_rangeproof_segment(&self, hash: Hash, id: SegmentIdentifier) -> Result<Segment<RangeProof>, chain::Error> {
        self.proofs_asked.fetch_add(1, Ordering::Relaxed);
        let segment = self.segmenter(hash)?.rangeproof_segment(id)?;
        if std::env::var_os("GS11_MEASURE").is_some() {
            let bytes = ser::ser_vec(&segment, ProtocolVersion::local()).map_err(|_| fixture_failure("range size"))?.len();
            println!("range_response_body_bytes={}", bytes + 32);
        }
        if !self.bend_proofs.load(Ordering::Relaxed) {
            return Ok(segment);
        }
        let (id, hash_pos, hashes, leaf_pos, mut leaves, proof) = segment.parts();
        if let Some(leaf) = leaves.last_mut() {
            leaf.proof[9] ^= 1;
        }
        Ok(Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof))
    }
    fn receive_bitmap_segment(&self, _: Hash, _: Hash, _: Segment<BitmapChunk>, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn receive_output_segment(&self, _: Hash, _: Hash, _: Segment<OutputIdentifier>, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn receive_rangeproof_segment(&self, _: Hash, _: Segment<RangeProof>, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn receive_kernel_segment(&self, _: Hash, _: Segment<TxKernel>, _: &PeerInfo) -> Result<bool, chain::Error> {
        Ok(true)
    }
    fn receive_header_segment(&self, _: SegmentIdentifier, _: &[BlockHeader], _: &PeerInfo) -> Result<HeaderSegmentAcceptance, chain::Error> {
        Ok(HeaderSegmentAcceptance::Accepted)
    }
}
impl NetAdapter for Served {
    fn find_peer_addrs(&self, cap: Capabilities) -> Vec<PeerAddr> {
        if let Ok(mut reads) = self.bulk_reads.lock() { reads.push(Instant::now()); }
        self.discovery_requests.fetch_add(1, Ordering::Relaxed);
        if cap == Capabilities::PIBD_HIST_1 {
            self.referrals.lock().map(|addrs| addrs.clone()).unwrap_or_default()
        } else {
            vec![]
        }
    }
    fn peer_addrs_received(&self, _: Vec<PeerAddr>) {}
    fn peer_difficulty(&self, _: PeerAddr, _: Difficulty, _: u64) {}
    fn is_banned(&self, _: PeerAddr) -> bool {
        false
    }
}

/// A node: its headers and, if it has a chain behind them, its state.
pub struct Node {
    pub addr: SocketAddr,
    pub served: Arc<Served>,
    pub peers: Arc<Mutex<Vec<Peer>>>,
}

#[derive(Default)]
pub struct HeaderProofTraffic {
    pub pair_sent: AtomicBool,
    pub requests: AtomicUsize,
    pub responses: AtomicUsize,
}

fn encode_frame(
    out: &mut Vec<u8>,
    kind: Type,
    message: &impl Writeable,
    version: ProtocolVersion,
) -> TestResult {
    let body = ser::ser_vec(message, version).checked()?;
    let header = MsgHeader::new(kind, u64::try_from(body.len()).checked()?);
    ser::serialize(out, version, &header).checked()?;
    out.extend(body);
    Ok(())
}

fn forward_frame(input: &mut TcpStream, output: &mut TcpStream, version: ProtocolVersion) -> TestResult<Type> {
    let MsgHeaderWrapper::Known(header) = msg::read_header(input, version).checked()? else {
        return Err("unexpected message type in the loopback fixture".into());
    };
    ser::serialize(output, version, &header).checked()?;
    let copied = io::copy(&mut input.take(header.msg_len), output).checked()?;
    if copied != header.msg_len {
        return Err("truncated fixture message".into());
    }
    Ok(header.msg_type)
}

/// The bytes of one message, as a node would send it.
pub fn frame(kind: Type, message: &impl Writeable) -> TestResult<Vec<u8>> {
    let mut out = Vec::new();
    encode_frame(&mut out, kind, message, ProtocolVersion::local())?;
    Ok(out)
}

/// What a fixture in front of a node saw and how it behaves.
pub struct Front {
    /// The address the wallet is given in place of the node's.
    pub addr: SocketAddr,
    /// Connections made to it.
    pub accepted: Arc<AtomicUsize>,
    /// Connections the wallet's side ended.
    pub closed: Arc<AtomicUsize>,
    /// From the moment this is set nothing more from the node reaches the
    /// wallet; the connection stays open.
    pub mute: Arc<AtomicBool>,
}

fn in_front_of(mut wallet: TcpStream, node: SocketAddr, inject: &[u8], mute: Arc<AtomicBool>, closed: Arc<AtomicUsize>) -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let version = ProtocolVersion::local();
    let mut to_node = TcpStream::connect(node).checked()?;
    assert_eq!(forward_frame(&mut wallet, &mut to_node, version)?, Type::Hand);
    assert_eq!(forward_frame(&mut to_node, &mut wallet, version)?, Type::Shake);
    wallet.write_all(inject).checked()?;
    let mut from_wallet = wallet.try_clone().checked()?;
    let mut node_side = to_node.try_clone().checked()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut from_wallet, &mut node_side);
        closed.fetch_add(1, Ordering::Relaxed);
        let _ = node_side.shutdown(Shutdown::Both);
    });
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = match to_node.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        if mute.load(Ordering::Relaxed) {
            continue;
        }
        if wallet.write_all(buffer.get(..read).checked()?).is_err() {
            break;
        }
    }
    let _ = wallet.shutdown(Shutdown::Both);
    Ok(())
}

fn relay_header_proof_pair(
    listener: TcpListener,
    address: SocketAddr,
    frames: &[u8],
    traffic: Arc<HeaderProofTraffic>,
    version: ProtocolVersion,
) -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let (mut wallet, _) = listener.accept().checked()?;
    // The test must complete on this connection, including the old-output
    // request after sync. A reconnect cannot hide a dropped session.
    drop(listener);
    let mut node = TcpStream::connect(address).checked()?;
    assert_eq!(forward_frame(&mut wallet, &mut node, version)?, Type::Hand);
    assert_eq!(forward_frame(&mut node, &mut wallet, version)?, Type::Shake);
    wallet.write_all(frames).checked()?;
    traffic.pair_sent.store(true, Ordering::Relaxed);

    let mut from_wallet = wallet.try_clone().checked()?;
    let mut to_node = node.try_clone().checked()?;
    std::thread::spawn(move || {
        global::set_local_chain_type(ChainTypes::AutomatedTesting);
        while let Ok(kind) = forward_frame(&mut from_wallet, &mut to_node, version) {
            match kind {
                Type::GetHeaderProofs => { traffic.requests.fetch_add(1, Ordering::Relaxed); }
                Type::HeaderProofs => { traffic.responses.fetch_add(1, Ordering::Relaxed); }
                _ => {}
            }
        }
        let _ = to_node.shutdown(Shutdown::Write);
    });
    let _ = io::copy(&mut node, &mut wallet);
    let _ = wallet.shutdown(Shutdown::Both);
    Ok(())
}

impl Node {
    pub fn start(headers: &[BlockHeader]) -> TestResult<Node> {
        Node::start_as(headers, Net::Automated.genesis_hash(), None)
    }
    pub fn start_as(headers: &[BlockHeader], genesis: [u8; 32], boast: Option<u64>) -> TestResult<Node> {
        Node::start_with(headers, genesis, boast, None)
    }
    /// A node that gives out the state of `source`'s chain.
    pub fn with_state(source: &Arc<RwLock<Source>>) -> TestResult<Node> {
        let headers = source.read().checked()?.headers();
        Node::start_with(&headers, Net::Automated.genesis_hash(), None, Some(source.clone()))
    }
    pub fn bulk_with_claim(source: &Arc<RwLock<Source>>, work: u64) -> TestResult<Node> {
        let headers = source.read().checked()?.headers();
        Node::start_with(&headers, Net::Automated.genesis_hash(), Some(work), Some(source.clone()))
    }
    /// Send both header-proof messages before handing the wallet normal peer
    /// traffic. Keep the connection and the rest of the protocol on `Node`.
    pub fn with_unsolicited_header_proofs(&self, anchor_height: usize, prior_height: u64) -> TestResult<(SocketAddr, Arc<HeaderProofTraffic>)> {
        global::set_local_chain_type(ChainTypes::AutomatedTesting);
        let anchor = self.served.headers.lock().checked()?.get(anchor_height).checked()?.hash();
        let heights = [prior_height];
        let proofs = self.served.header_proofs(anchor, &heights).checked()?.checked()?;
        let request = GetHeaderProofs { anchor, heights: heights.to_vec() };
        let version = ProtocolVersion::local();
        let mut frames = Vec::new();
        encode_frame(&mut frames, Type::GetHeaderProofs, &request, version)?;
        encode_frame(&mut frames, Type::HeaderProofs, &proofs, version)?;

        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        let address = listener.local_addr().checked()?;
        let traffic = Arc::new(HeaderProofTraffic::default());
        let observed = traffic.clone();
        let node = self.addr;
        std::thread::spawn(move || {
            if let Err(err) = relay_header_proof_pair(listener, node, &frames, observed, version) {
                eprintln!("header-proof loopback relay: {err}");
            }
        });
        Ok((address, traffic))
    }
    pub fn with_services(source: &Arc<RwLock<Source>>, caps: Capabilities) -> TestResult<Node> {
        let headers = source.read().checked()?.headers();
        Node::listen(&headers, Net::Automated.genesis_hash(), None, Some(source.clone()), caps)
    }

    fn start_with(headers: &[BlockHeader], genesis: [u8; 32], boast: Option<u64>, source: Option<Arc<RwLock<Source>>>) -> TestResult<Node> {
        let capabilities = if source.is_some() {
            Capabilities::TXHASHSET_HIST | Capabilities::PIBD_HIST | Capabilities::PIBD_HIST_1
                | Capabilities::BLOCK_HIST | Capabilities::HEADER_PROOF_HIST | Capabilities::TX_KERNEL_HASH
        } else {
            Capabilities::TXHASHSET_HIST
        };
        Node::listen(headers, genesis, boast, source, capabilities)
    }

    fn listen(headers: &[BlockHeader], genesis: [u8; 32], boast: Option<u64>,
              source: Option<Arc<RwLock<Source>>>, capabilities: Capabilities) -> TestResult<Node> {
        global::init_global_chain_type(ChainTypes::AutomatedTesting);
        // The node reads blocks again on its connection threads when it
        // rewinds to the PIBD archive or serves a body.
        global::init_global_nrd_enabled(true);
        let served = Arc::new(Served {
            replay: std::sync::OnceLock::new(),
            referrals: Mutex::new(Vec::new()),
            discovery_requests: AtomicUsize::new(0),
            headers: Mutex::new(headers.to_vec()),
            requests: AtomicUsize::new(0),
            boast,
            source,
            asked: AtomicUsize::new(0),
            answered: AtomicUsize::new(0),
            limit: AtomicUsize::new(usize::MAX),
            bend: AtomicBool::new(false),
            max_output_height: AtomicU8::new(u8::MAX),
            output_heights: Mutex::new(Vec::new()),
            blocks_asked: AtomicUsize::new(0),
            bulk_reads: Mutex::default(),
            bend_blocks: AtomicBool::new(false),
            mute_blocks: AtomicBool::new(false),
            proofs_asked: AtomicUsize::new(0),
            kernels_asked: AtomicUsize::new(0),
            bend_kernels: AtomicBool::new(false),
            bend_proofs: AtomicBool::new(false),
            bend_header_proofs: AtomicUsize::new(0),
            header_proofs_asked: AtomicUsize::new(0),
            stems: Mutex::new(Vec::new()),
            pool: Mutex::new(Vec::new()),
            told: Mutex::new(Vec::new()),
            txs_asked: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        let addr = listener.local_addr().checked()?;
        let peers = Arc::new(Mutex::new(Vec::new()));
        let (adapter, kept) = (served.clone(), peers.clone());
        std::thread::spawn(move || {
            let handshake = Handshake::new(Hash::from_vec(&genesis), P2PConfig::default());
            for conn in listener.incoming().flatten() {
                let Ok(work) = adapter.total_difficulty() else { break };
                let net: Arc<dyn NetAdapter> = adapter.clone();
                if let Ok(peer) = Peer::accept(conn, capabilities, work, &handshake, net) {
                    let Ok(mut peers) = kept.lock() else { break };
                    peers.push(peer);
                }
            }
        });
        // told of a transaction by its kernel, a node asks for it
        let (adapter, kept) = (served.clone(), peers.clone());
        std::thread::spawn(move || loop {
            let told: Vec<Hash> = match adapter.told.lock() {
                Ok(mut told) => told.drain(..).collect(),
                Err(_) => break,
            };
            for kernel in told {
                let Ok(known) = kept.lock() else { return };
                for peer in known.iter() {
                    let _ = peer.send_tx_request(kernel);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        });
        Ok(Node { addr, served, peers })
    }
    /// An address in front of this node for the wallet to connect to. Each
    /// connection reaches the node; right after the handshake `inject` is
    /// written to the wallet as if the node had sent it, and from then on
    /// everything is passed both ways until `mute` is set.
    pub fn in_front(&self, inject: Vec<u8>) -> TestResult<Front> {
        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        let front = Front {
            addr: listener.local_addr().checked()?,
            accepted: Arc::new(AtomicUsize::new(0)),
            closed: Arc::new(AtomicUsize::new(0)),
            mute: Arc::new(AtomicBool::new(false)),
        };
        let (accepted, closed, mute, node) = (front.accepted.clone(), front.closed.clone(), front.mute.clone(), self.addr);
        std::thread::spawn(move || {
            for wallet in listener.incoming().flatten() {
                accepted.fetch_add(1, Ordering::Relaxed);
                let (inject, closed, mute) = (inject.clone(), closed.clone(), mute.clone());
                std::thread::spawn(move || {
                    if let Err(err) = in_front_of(wallet, node, &inject, mute, closed) {
                        eprintln!("fixture in front of a node: {err}");
                    }
                });
            }
        });
        Ok(front)
    }
    /// Pass a transaction on to everybody connected, as a node does with
    /// one it holds.
    pub fn relay(&self, tx: &core::Transaction) -> TestResult {
        self.served.pool.lock().checked()?.push(tx.clone());
        for peer in self.peers.lock().checked()?.iter() {
            let _ = peer.send_transaction(tx);
        }
        Ok(())
    }
    pub fn stems(&self) -> TestResult<usize> {
        Ok(self.served.stems.lock().checked()?.len())
    }
    pub fn pooled(&self) -> TestResult<usize> {
        Ok(self.served.pool.lock().checked()?.len())
    }
    pub fn set(&self, headers: &[BlockHeader]) -> TestResult {
        *self.served.headers.lock().checked()? = headers.to_vec();
        Ok(())
    }
    pub fn requests(&self) -> usize {
        self.served.requests.load(Ordering::Relaxed)
    }
    /// Tell everybody connected about the newest header, as a node does.
    pub fn announce(&self) -> TestResult {
        let tip = self.served.headers.lock().checked()?.last().checked()?.clone();
        for peer in self.peers.lock().checked()?.iter() {
            let _ = peer.send_header(&tip);
        }
        Ok(())
    }
}

pub struct Run {
    pub code: i32,
    pub out: String,
}
impl Run {
    /// The value of `key=` in the last line that starts with `line`.
    pub fn field(&self, line: &str, key: &str) -> TestResult<String> {
        let found = self.out.lines().rev().find(|l| l.contains(line))
            .ok_or_else(|| TestFailure::new(format_args!("no '{line}' in:\n{}", self.out)))?;
        let (_, value) = found.split_once(&format!("{key}="))
            .ok_or_else(|| TestFailure::new(format_args!("no {key} in: {found}")))?;
        Ok(value.split(' ').next().checked()?.to_string())
    }
}
/// `fly-chain headers ...`: follow the headers of the given nodes.
pub fn follow(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    trial("headers", data, peers, seconds)
}
/// `fly-chain blocks ...`: go on to apply the blocks to the tip.
pub fn apply(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    trial("blocks", data, peers, seconds)
}
/// `fly-chain select ...`: follow the blocks to the tip and wait until
/// the tip is selected.
#[allow(dead_code)]
pub fn select(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    trial("select", data, peers, seconds)
}
/// `fly-chain point ...`: follow the headers and make a starting point.
#[allow(dead_code)]
pub fn point(data: &Temp, peers: &[SocketAddr], extra: &[&str]) -> TestResult<Run> {
    let mut command = Command::new(FLY);
    command.args(["point", "--network", "automated", "--data"]).arg(&data.0);
    for peer in peers {
        command.args(["--peer", &peer.to_string()]);
    }
    let output = command.args(["--seconds", "60", "--steady", "6"]).args(extra).output().checked()?;
    Ok(Run {
        code: output.status.code().unwrap_or(-1),
        out: format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)),
    })
}
/// `fly-chain proofs ...`: follow the headers, then ask the nodes for
/// header proofs, each request twice.
pub fn proofs(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    let mut command = Command::new(FLY);
    command.args(["proofs", "--network", "automated", "--data"]).arg(&data.0);
    for peer in peers {
        command.args(["--peer", &peer.to_string()]);
    }
    let output = command.args(["--seconds", &seconds.to_string(), "--steady", "6", "--rounds", "2"]).output().checked()?;
    Ok(Run {
        code: output.status.code().unwrap_or(-1),
        out: format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)),
    })
}
/// `fly-chain proofs ... --sample N`: proofs for heights drawn over the history.
pub fn proofs_sample(data: &Temp, peers: &[SocketAddr], seconds: u64, sample: usize) -> TestResult<Run> {
    let mut command = Command::new(FLY);
    command.args(["proofs", "--network", "automated", "--data"]).arg(&data.0);
    for peer in peers {
        command.args(["--peer", &peer.to_string()]);
    }
    let output = command.args(["--seconds", &seconds.to_string(), "--steady", "6", "--sample", &sample.to_string()]).output().checked()?;
    Ok(Run {
        code: output.status.code().unwrap_or(-1),
        out: format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)),
    })
}
/// `fly-chain old ...`: go on to read the outputs older than the blocks.
pub fn read_old(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    trial("old", data, peers, seconds)
}
/// `fly-chain segments ...`: collect the state, then try segments of other heights.
pub fn segments(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    trial("segments", data, peers, seconds)
}
/// `fly-chain state ...`: go on to collect the state.
pub fn collect(data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    trial("state", data, peers, seconds)
}
fn trial(what: &str, data: &Temp, peers: &[SocketAddr], seconds: u64) -> TestResult<Run> {
    let mut command = Command::new(FLY);
    command.args([what, "--network", "automated", "--data"]).arg(&data.0);
    for peer in peers {
        command.args(["--peer", &peer.to_string()]);
    }
    let output = command.args(["--seconds", &seconds.to_string(), "--steady", "6"]).output().checked()?;
    Ok(Run {
        code: output.status.code().unwrap_or(-1),
        out: format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)),
    })
}
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn wait_for(what: &str, mut ready: impl FnMut() -> TestResult<bool>) -> TestResult {
    let started = Instant::now();
    while !ready()? {
        assert!(started.elapsed() < Duration::from_secs(40), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

