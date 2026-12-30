//! What the Grin network code is given to talk to.
//!
//! The network code of the node expects a whole node behind it: something
//! that takes blocks and transactions and can serve history. This process is
//! not a node. It takes headers, how much work peers claim and the segments
//! of state it asked for, and it serves nothing: every request for data is answered with an error, never with a
//! panic and never with made-up data.
use chrono::{DateTime, Utc};
use fly_chain_headers::Net;
use grin_chain as chain;
use grin_chain::txhashset::BitmapChunk;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{self, Committed, OutputIdentifier, Segment, SegmentIdentifier, TxKernel};
use grin_core::pow::Difficulty;
use grin_p2p::types::{HeaderSegmentAcceptance, TxHashSetRead};
use grin_p2p::types::NetAdapter;
use grin_p2p::{Capabilities, ChainAdapter, PeerAddr, PeerInfo};
use grin_util::secp::pedersen::RangeProof;
use std::fs::File;
use std::net::SocketAddr;
use std::path::PathBuf;
use crate::state::Arrived;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

/// What reaches the one thread that owns the header chain.
pub enum Event {
    /// Headers from a peer: an answer to a request, or an announcement.
    Headers {
        /// Queue space held until delivery or cancellation.
        slot: PeerSlot,
        /// Ticket of the physical connection that provided the data.
        ticket: Option<Arc<AtomicBool>>,
        /// Who sent them.
        from: SocketAddr,
        /// The headers, as the network code parsed them.
        headers: Vec<core::BlockHeader>,
    },
    /// A chunk of a standard `Headers` reply, with its connection identity.
    HeaderReply {
        /// Queue space held until delivery or cancellation.
        slot: PeerSlot,
        /// Who sent the chunk.
        from: SocketAddr,
        /// Identifies the exact connection that read it.
        ticket: Arc<AtomicBool>,
        /// Headers parsed by the network code.
        headers: Vec<core::BlockHeader>,
    },
    /// A local export worker requests an authenticated historical run.
    HistoricalRun {
        /// Hash of the verified header immediately before the run.
        locator: Hash,
        /// Peers that did not provide this run on this attempt.
        avoid: Vec<SocketAddr>,
        /// Canonical serialized header bytes received for this export attempt.
        bytes: Arc<AtomicU64>,
        /// Headers received before filtering and selecting the requested run.
        rows: Arc<AtomicU64>,
        /// A bounded standard reply, or no suitable source before the deadline.
        reply: SyncSender<Option<(SocketAddr, Vec<core::BlockHeader>)>>,
    },
    /// A data supplier replied to a ping. Never use its work or height as evidence.
    DataReply {
        /// Queue space held until delivery or cancellation.
        slot: PeerSlot,
        /// Physical connection, even when reconnecting to the same address.
        ticket: Option<Arc<AtomicBool>>,
        /// Monotonic time at the adapter, before the chain event queue.
        received: std::time::Instant,
        /// Peer whose ping was answered.
        from: SocketAddr,
    },
    /// What a peer says about its own chain.
    Seen {
        /// Queue space held until delivery or cancellation.
        slot: PeerSlot,
        /// Ignore announcements from a previous connection at the same address.
        ticket: Option<Arc<AtomicBool>>,
        /// Monotonic time at the adapter, before the chain event queue.
        received: std::time::Instant,
        /// The peer.
        from: SocketAddr,
        /// Total work it claims.
        work: u64,
        /// Height it claims.
        height: u64,
    },
    /// A connection attempt ended.
    Connected {
        /// Completion on the dial thread, before waiting in the event queue.
        finished: std::time::Instant,
        /// Only the chain generation that requested this connection may accept it.
        origin: Arc<()>,
        /// The address tried.
        addr: SocketAddr,
        /// The peer, or why not.
        peer: Result<Arc<grin_p2p::Peer>, String>,
        /// Reply permission for address discovery on this connection.
        ticket: Arc<AtomicBool>,
        /// When the node last answered on this connection (see [`heard_clock`]).
        heard: Arc<AtomicU64>,
        /// A dropped header frame or difficulty update invalidates this lane.
        header_gap: Arc<AtomicBool>,
    },
    /// Addresses supplied in reply to our request on one specific connection.
    Advertised {
        /// Originating named peer.
        from: SocketAddr,
        /// Identity of that connection, not reusable after reconnect.
        ticket: Arc<AtomicBool>,
        /// Bounded, filtered candidates for data transfers only.
        addrs: Vec<SocketAddr>,
    },
    /// A segment of the state from a peer.
    Segment {
        /// The share of its connection in the queue.
        share: PieceShare,
        /// Ticket of the physical connection that provided the data.
        ticket: Option<Arc<AtomicBool>>,
        /// Who sent it.
        from: SocketAddr,
        /// The header it says the state is at.
        block: Hash,
        /// The segment.
        piece: Arrived,
    },
    /// A block from a peer.
    Block {
        /// The share of its connection in the queue.
        share: PieceShare,
        /// Ticket of the physical connection that provided the data.
        ticket: Option<Arc<AtomicBool>>,
        /// Who sent it.
        from: SocketAddr,
        /// The block.
        block: Box<core::Block>,
    },
    /// Local workers have finished checking bodies. The flag coalesces queued wakeups.
    CheckedBodies(Arc<AtomicBool>),
    /// News of an asking of the public nodes about the tip.
    Surveyed(Box<crate::accept::Surveyed>),
    /// The wallet asks what comes after its position.
    Ask {
        /// The wallet's position, if it has one.
        at: Option<fly_paycore_chain_port::Tip>,
        /// Where the answer goes.
        reply: SyncSender<Result<fly_paycore_chain_port::Step, fly_paycore_chain_port::Unknown>>,
    },
    /// The wallet asks for a piece of the outputs older than the blocks.
    AskOld {
        /// Number of the piece.
        piece: u64,
        /// The block the wallet says it knew its outputs up to, if it
        /// named one.
        since: Option<fly_paycore_chain_port::Tip>,
        /// Where the answer goes.
        reply: SyncSender<Result<fly_paycore_chain_port::OldOutputs, fly_paycore_chain_port::Unknown>>,
    },
    /// The wallet asks for a public kernel interval or a public leaf position.
    AskKernel {
        /// The checked wallet tip and requested public history.
        query: fly_paycore_chain_port::kernel::Query,
        /// Where the answer goes.
        reply: SyncSender<Result<fly_paycore_chain_port::kernel::Answer, fly_paycore_chain_port::Unknown>>,
    },
    /// Time-bounded local statistics request, optionally scheduling replacements.
    PeerPanel {
        /// Validated by the owner before changing the replacement queue.
        data: serde_json::Value,
        /// A request left in the queue past this instant has no effect.
        deadline: std::time::Instant,
        /// Current measurements and replacement progress.
        reply: SyncSender<Result<String, String>>,
    },
    /// A local checkpoint operation, serialized with branch changes.
    CheckpointControl {
        /// Bounded UTF-8 request from the local wallet host.
        request: String,
        /// Published receipt or reason for refusal.
        reply: SyncSender<Result<String, String>>,
    },
    /// The wallet asks for a starting point made from this chain (K188).
    Point {
        /// The selected block and survey generation observed by the caller.
        expected: (fly_paycore_chain_port::Tip, u64),
        /// Where the record, or why there is none, goes.
        reply: SyncSender<Result<Vec<u8>, String>>,
    },
    /// The owner switched Tor off or back on (K193).
    Tor {
        /// Off.
        off: bool,
        /// Where "taken up" goes.
        reply: SyncSender<bool>,
    },
    /// The wallet hands a finished transaction over.
    Post {
        /// The transaction, as the wallet serialized it.
        tx: Vec<u8>,
        /// The owner agreed that this one goes out from this computer's
        /// address if Tor fails to send it (K192).
        direct: bool,
        /// Where the answer goes.
        reply: SyncSender<fly_paycore_chain_port::Posted>,
    },
    /// A node handed over a transaction that has a kernel this program
    /// looks out for.
    Heard {
        /// Queue space held until delivery or cancellation.
        slot: PeerSlot,
        /// Full hashes of the watched kernels in the checked transaction.
        kernels: Vec<Hash>,
        /// Dial target and generation of the exact link that delivered the copy.
        source: Option<(SocketAddr, Arc<AtomicBool>)>,
        /// Captured before verification, so a reorg can discard old evidence.
        received: std::time::Instant,
    },
    /// A peer requests a previously announced transaction. The chain owner
    /// checks the current basis and route before releasing it.
    RequestedTransaction {
        /// Hash of the announced kernel.
        kernel: Hash,
        /// The transaction if still available for direct delivery.
        reply: SyncSender<Option<core::Transaction>>,
    },
    /// Recheck a pending transaction on the chain owner's thread after a slow dial.
    AuthorizePost {
        /// Worker generation that requested the check.
        origin: Arc<()>,
        /// Transaction kernel identifiers.
        key: Vec<[u8;33]>,
        /// The node of the network the stem goes to, if it goes to one. Told
        /// before the first byte: its echo can come before the try has ended.
        stem_to: Option<SocketAddr>,
        /// A closed or late answer is a refusal.
        reply: SyncSender<bool>,
    },
    /// A try at sending a transaction through Tor ended.
    Sent {
        /// Node generation that submitted this attempt.
        origin: Arc<()>,
        /// The kernels of the transaction.
        key: Vec<[u8; 33]>,
        /// Which way it went, or why it did not.
        result: Result<crate::send::Way, crate::send::Failed>,
    },
    /// A name was looked up.
    Resolved {
        /// Identifies the discovery worker's chain generation.
        origin: Arc<()>,
        /// Answer from a built-in seed of a public node operator.
        operator: bool,
        /// The addresses found; empty if none.
        addrs: Vec<SocketAddr>,
    },
}

/// The end of our verified chain, as peers are told it.
#[derive(Default)]
pub struct OurTip {
    /// Cumulative serialized inbound sync payload, excluding framing and control traffic.
    pub sync_bytes: AtomicU64,
    /// All measured milestones in this generation have already been recorded.
    pub sync_samples_done: std::sync::atomic::AtomicBool,
    /// Total work.
    pub work: AtomicU64,
    /// Height.
    pub height: AtomicU64,
}

/// Segments and blocks that may wait in the queue at once. One can be a
/// few megabytes; more than were asked for are not kept waiting.
pub const MAX_WAITING_SEGMENTS: usize = 64;

/// How many of those places one connection may hold. A node is asked for fewer
/// at a time; one that sends without being asked cannot crowd out the answers
/// of the others, who would then be left as silent.
const MAX_WAITING_OF_ONE: usize = 16;

/// Held by a queued segment or block for the connection it came by.
#[derive(Default)]
pub struct PieceShare(Option<Arc<AtomicUsize>>);
impl Drop for PieceShare {
    fn drop(&mut self) {
        if let Some(own) = &self.0 { count_down(own); }
    }
}

/// Return the new count from the successful increment, without a second load.
fn count_up(counter: &AtomicUsize, limit: usize) -> Option<usize> {
    let mut seen = counter.load(Ordering::Relaxed);
    while seen < limit {
        let next = seen.saturating_add(1);
        match counter.compare_exchange_weak(seen, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(next),
            Err(now) => seen = now,
        }
    }
    None
}

/// Count one less; never below nothing.
pub fn count_down(counter: &AtomicUsize) {
    let mut seen = counter.load(Ordering::Relaxed);
    while let Some(less) = seen.checked_sub(1) {
        match counter.compare_exchange_weak(seen, less, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => seen = now,
        }
    }
}

// Keep a single FIFO so announcements and replies retain wire order. Bulk
// payloads already have a separate quota of 64. The high-rate messages below
// may occupy at most 160 more slots in the 256-event inbox. Wallet requests,
// transaction fetches, control events and timers never use these permits.
const MAX_PEER_EVENTS: usize = 160;
const MAX_ANNOUNCEMENTS: usize = 8;
const MAX_NOTICES: usize = 8;
const MAX_OBSERVATIONS: usize = 16;
// A full 512-header reply uses 16 frames. Leave room for another reply.
const MAX_REPLIES: usize = 32;

// Within the same 160 permits, protect one complete reply per control link
// for four busy links plus two concurrent requests. A dropped difficulty
// update also invalidates a header lane, so keep one per normal connection
// even at the largest catch-up target. All excess competes with bulk traffic.
const REPLY_FRAMES: usize = 16;
const CONTROL_REPLIES: usize = 6 * REPLY_FRAMES;
const CONTROL_NOTICES: usize = crate::node::BLOCK_PEERS;
const SHARED_EVENTS: usize = MAX_PEER_EVENTS - CONTROL_REPLIES - CONTROL_NOTICES;

#[derive(Clone, Default)]
struct Pools {
    shared: Arc<AtomicUsize>,
    control_notices: Arc<AtomicUsize>,
    control_replies: Arc<AtomicUsize>,
}

enum Lane {
    Notice,
    Announcement,
    Observation,
    Reply,
}

#[derive(Clone, Default)]
struct Backlog {
    pools: Pools,
    notices: Arc<AtomicUsize>,
    announcements: Arc<AtomicUsize>,
    observations: Arc<AtomicUsize>,
    replies: Arc<AtomicUsize>,
}

/// One queued peer message. Failed sends, stale events and shutdown also
/// release their permits, without blocking on a receiver.
pub struct PeerSlot {
    link: Arc<AtomicUsize>,
    pool: Arc<AtomicUsize>,
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        count_down(&self.pool);
        count_down(&self.link);
    }
}

impl Backlog {
    fn take(&self, kind: Lane, bulk_only: bool) -> Option<PeerSlot> {
        let (lane, limit) = match kind {
            Lane::Notice => (&self.notices, MAX_NOTICES),
            Lane::Announcement => (&self.announcements, MAX_ANNOUNCEMENTS),
            Lane::Observation => (&self.observations, MAX_OBSERVATIONS),
            Lane::Reply => (&self.replies, MAX_REPLIES),
        };
        let queued = count_up(lane, limit)?;
        // Charge exactly one pool. Taking the reserved permit first leaves
        // the same shared capacity regardless of which kind arrived first.
        let pools = &self.pools;
        let pool = match kind {
            Lane::Reply if !bulk_only && queued <= REPLY_FRAMES
                && count_up(&pools.control_replies, CONTROL_REPLIES).is_some() => &pools.control_replies,
            Lane::Notice if !bulk_only && queued == 1
                && count_up(&pools.control_notices, CONTROL_NOTICES).is_some() => &pools.control_notices,
            _ if count_up(&pools.shared, SHARED_EVENTS).is_some() => &pools.shared,
            _ => {
                count_down(lane);
                return None;
            }
        };
        Some(PeerSlot { link: lane.clone(), pool: pool.clone() })
    }
}

/// The adapter handed to every peer connection.
#[derive(Clone)]
pub struct Adapter {
    net: Net,
    bulk_only: bool,
    passive_budget: Arc<Mutex<std::collections::VecDeque<std::time::Instant>>>,
    connection: Option<(SocketAddr, Arc<AtomicBool>, bool)>,
    events: SyncSender<Event>,
    tip: Arc<OurTip>,
    waiting: Arc<AtomicUsize>,
    /// Of `waiting`, those of this connection.
    own_waiting: Arc<AtomicUsize>,
    backlog: Backlog,
    watch: Arc<Mutex<Watch>>,
    /// When the node of this connection last sent anything that was read.
    pub(crate) heard: Arc<AtomicU64>,
    pub(crate) header_gap: Arc<AtomicBool>,
}

/// Milliseconds since this process first asked: the clock of `heard`.
pub(crate) fn heard_clock() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the wallet's own transactions need of the network code, kept by
/// the thread that owns the chain and read here.
#[derive(Default)]
pub struct Watch {
    /// The kernels of the transactions this program has sent and has not
    /// seen in a block: a transaction from a node that has one of them is
    /// passed on, every other transaction of the network is dropped.
    pub kernels: Vec<([u8; 33], Hash)>,
    /// Still observed after first receipt, never announced on this account.
    pub passive: Vec<([u8; 33], Hash)>,
    /// The transactions this program has announced itself, by the hash of
    /// each kernel: a node that was told of one may ask for it.
    pub announced: Vec<(Hash, core::Transaction)>,
}

impl Adapter {
    /// An adapter that reports to `events` and tells peers `tip`.
    /// `waiting` counts the segments in the queue: whoever takes one out
    /// counts it down.
    pub fn new(net: Net, events: SyncSender<Event>, tip: Arc<OurTip>, waiting: Arc<AtomicUsize>, watch: Arc<Mutex<Watch>>) -> Adapter {
        Adapter { header_gap: Arc::default(), backlog: Backlog::default(), passive_budget: Default::default(), net, events, tip, waiting, own_waiting: Arc::default(), watch, connection: None, bulk_only: false, heard: Arc::new(AtomicU64::new(0)) }
    }
    fn count_payload<T: grin_core::ser::Writeable>(&self, value: &T, version: grin_core::ser::ProtocolVersion) {
        if self.tip.sync_samples_done.load(Ordering::Relaxed) {
            return;
        }
        // Count the wire encoding without copying potentially large proofs.
        struct Size(u64);
        impl std::io::Write for Size {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 = self.0.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        let mut size = Size(0);
        if grin_core::ser::serialize(&mut size, version, value).is_ok() {
            self.tip.sync_bytes.fetch_add(size.0, Ordering::Relaxed);
        }
    }
    pub(crate) fn connection(&self, addr: SocketAddr, ticket: Arc<AtomicBool>, bulk_only: bool, local_fixture: bool) -> Adapter {
        let heard = Arc::new(AtomicU64::new(heard_clock()));
        let backlog = Backlog { pools: self.backlog.pools.clone(), ..Default::default() };
        Adapter { header_gap: Arc::default(), backlog, own_waiting: Arc::default(), passive_budget: Default::default(), connection: Some((addr,ticket,local_fixture)), bulk_only, heard, ..self.clone() }
    }
    /// A place in the queue for a segment or a block. Whoever takes the event
    /// out counts `waiting` down; the share goes with the event.
    fn piece_place(&self) -> Option<PieceShare> {
        let share = if self.connection.is_some() {
            count_up(&self.own_waiting, MAX_WAITING_OF_ONE)?;
            PieceShare(Some(Arc::clone(&self.own_waiting)))
        } else {
            PieceShare::default()
        };
        count_up(&self.waiting, MAX_WAITING_SEGMENTS).map(|_| share)
    }
    /// Pass a segment on, unless too many are waiting already: then it is
    /// dropped, and asked for again when its time is up.
    fn tell_segment(&self, peer: &PeerInfo, block: Hash, piece: Arrived) {
        let Some(share) = self.piece_place() else { return };
        let event = Event::Segment { share, ticket: self.connection.as_ref().map(|c| Arc::clone(&c.1)),
            from: peer.addr.0,
            block,
            piece,
        };
        if self.events.try_send(event).is_err() {
            count_down(&self.waiting);
        }
    }
    /// Pass an event on. A full queue drops it: a peer that floods is not
    /// allowed to fill the memory, and whatever was dropped is asked for again.
    /// Anything a node sends - a ping, its answer, a header, a piece -
    /// says it is there.
    fn hear(&self) {
        self.heard.store(heard_clock(), Ordering::Relaxed);
    }
    fn announce(&self, peer: &PeerInfo, header: core::BlockHeader) {
        if let Some(slot) = self.backlog.take(Lane::Announcement, self.bulk_only) {
            self.tell(Event::Headers {
                slot,
                ticket: self.connection.as_ref().map(|c| Arc::clone(&c.1)),
                from: peer.addr.0,
                headers: vec![header],
            });
        }
    }

    fn tell(&self, event: Event) {
        let _ = self.events.try_send(event);
    }
}

fn not_served<T>() -> Result<T, chain::Error> {
    Err(chain::Error::Other("this peer serves no chain data".to_string()))
}

impl ChainAdapter for Adapter {
    fn total_difficulty(&self) -> Result<Difficulty, chain::Error> {
        Ok(Difficulty::from_num(self.tip.work.load(Ordering::Relaxed).max(1)))
    }
    fn total_height(&self) -> Result<u64, chain::Error> {
        Ok(self.tip.height.load(Ordering::Relaxed))
    }
    fn transaction_received(&self, tx: core::Transaction, stem: bool) -> Result<bool, chain::Error> {
        self.hear();
        // A transaction a node passes on is in its pool. Only one that
        // holds a kernel of the wallet's own is of any interest here; a
        // stem transaction is somebody's on its way and says nothing.
        if self.bulk_only || stem {
            return Ok(true);
        }
        let Ok(watch) = self.watch.lock() else { return Ok(true) };
        if watch.kernels.is_empty() && watch.passive.is_empty() {
            return Ok(true);
        }
        let received = std::time::Instant::now();
        let kernels: Vec<Hash> = tx.kernels().iter().filter_map(|kernel| {
            // Compare the cheap public commitment first, then bind the complete signed kernel.
            if !watch.kernels.iter().chain(&watch.passive).any(|(excess, _)| *excess == kernel.excess.0) {
                return None;
            }
            let hash = kernel.hash();
            watch.kernels.iter().chain(&watch.passive).any(|(_, expected)| *expected == hash).then_some(hash)
        }).collect();
        drop(watch);
        if !kernels.is_empty() {
            // Bound the validation work per connection. The first copy a node
            // passes on is well within it.
            {
                let Ok(mut budget) = self.passive_budget.lock() else { return Ok(true) };
                while budget.front().is_some_and(|t| received.saturating_duration_since(*t).as_secs() >= 1) {
                    budget.pop_front();
                }
                if budget.len() >= 16 { return Ok(true); }
                budget.push_back(received);
            }
            self.net.enter();
            // The sum costs little beside the range proofs of many outputs, and
            // is wrong when somebody else's outputs are put to our kernel.
            tx.verify_kernel_sums(tx.overage(), tx.offset.clone())
                .map_err(|_| chain::Error::Other("invalid transaction observation".to_string()))?;
            // P2P decoding does only lightweight structure checks. Aggregation is
            // allowed, but the received transaction must still verify in its own right.
            tx.validate(core::transaction::Weighting::AsTransaction)
                .map_err(|_| chain::Error::Other("invalid transaction observation".to_string()))?;
            let source = self.connection.as_ref().map(|(addr, id, _)| (*addr, id.clone()));
            if let Some(slot) = self.backlog.take(Lane::Observation, self.bulk_only) {
                self.tell(Event::Heard { slot, kernels, source, received });
            }
        }
        Ok(true)
    }
    fn get_transaction(&self, kernel: Hash) -> Option<core::Transaction> {
        if self.bulk_only { return None; }
        // Ignore unrelated requests on the network thread. An announcement
        // can outlive its payment basis or its direct-route permission.
        if !self.watch.lock().ok()?.announced.iter().any(|(hash, _)| *hash == kernel) {
            return None;
        }
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.events.try_send(Event::RequestedTransaction { kernel, reply }).ok()?;
        answer.recv_timeout(std::time::Duration::from_secs(2)).ok()?
    }
    fn tx_kernel_received(&self, _: Hash, _: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        Ok(true)
    }
    fn block_received(&self, block: core::Block, peer: &PeerInfo, _: chain::Options) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&block, peer.version);
        // its header first, as news about the chain; then the block itself,
        // unless too much is waiting already
        if !self.bulk_only {
            self.announce(peer, block.header.clone());
        }
        if let Some(share) = self.piece_place() {
            let event = Event::Block { share, ticket: self.connection.as_ref().map(|c| Arc::clone(&c.1)),
                from: peer.addr.0,
                block: Box::new(block),
            };
            if self.events.try_send(event).is_err() {
                count_down(&self.waiting);
            }
        }
        Ok(true)
    }
    fn compact_block_received(&self, block: core::CompactBlock, peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&block, peer.version);
        if self.bulk_only { return Ok(true); }
        self.announce(peer, block.header);
        Ok(true)
    }
    fn header_received(&self, header: core::BlockHeader, peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&header, peer.version);
        if self.bulk_only { return Ok(true); }
        self.announce(peer, header);
        Ok(true)
    }
    fn headers_received(&self, headers: &[core::BlockHeader], peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        // GetHeaders has no request identifier. After losing a frame we
        // must not let a continuation answer a later poll. The owner closes
        // this connection even if the inbox could not carry a wakeup.
        if self.header_gap.load(Ordering::Acquire) { return Ok(true); }
        for header in headers { self.count_payload(header, peer.version); }
        if let Some((_, ticket, _)) = &self.connection {
            let Some(slot) = self.backlog.take(Lane::Reply, self.bulk_only) else {
                self.header_gap.store(true, Ordering::Release);
                return Ok(true);
            };
            if self.events.try_send(Event::HeaderReply {
                slot,
                from: peer.addr.0,
                ticket: ticket.clone(),
                headers: headers.to_vec(),
            }).is_err() {
                self.header_gap.store(true, Ordering::Release);
            }
        }
        Ok(true)
    }
    fn locate_headers(&self, _: &[Hash]) -> Result<Vec<core::BlockHeader>, chain::Error> {
        Ok(Vec::new())
    }
    fn locate_header_segment(&self, _: SegmentIdentifier, _: &PeerInfo) -> Result<Option<Vec<core::BlockHeader>>, chain::Error> {
        Ok(None)
    }
    fn get_block(&self, _: Hash, _: &PeerInfo) -> Option<core::Block> {
        None
    }
    fn txhashset_read(&self, _: Hash) -> Option<TxHashSetRead> {
        None
    }
    fn txhashset_archive_header(&self) -> Result<core::BlockHeader, chain::Error> {
        not_served()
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
        // never written to: no archive is ever accepted
        std::env::temp_dir().join(name.replace(['/', '\\', ':'], "_"))
    }
    fn get_kernel_segment(&self, _: Hash, _: SegmentIdentifier) -> Result<Segment<TxKernel>, chain::Error> {
        not_served()
    }
    fn get_bitmap_segment(&self, _: Hash, _: SegmentIdentifier) -> Result<(Segment<BitmapChunk>, Hash), chain::Error> {
        not_served()
    }
    fn get_output_segment(&self, _: Hash, _: SegmentIdentifier) -> Result<(Segment<OutputIdentifier>, Hash), chain::Error> {
        not_served()
    }
    fn get_rangeproof_segment(&self, _: Hash, _: SegmentIdentifier) -> Result<Segment<RangeProof>, chain::Error> {
        not_served()
    }
    fn receive_bitmap_segment(&self, block: Hash, output_root: Hash, segment: Segment<BitmapChunk>, peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&segment, peer.version);
        self.tell_segment(peer, block, Arrived::Bitmap { output_root, segment });
        Ok(true)
    }
    fn receive_output_segment(&self, block: Hash, _bitmap_root: Hash, segment: Segment<OutputIdentifier>, peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&segment, peer.version);
        // the root of the bitmap the peer names is not used: the bitmap
        // collected here has its own, bound to the header
        self.tell_segment(peer, block, Arrived::Output(segment));
        Ok(true)
    }
    fn receive_rangeproof_segment(&self, block: Hash, segment: Segment<RangeProof>, peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&segment, peer.version);
        self.tell_segment(peer, block, Arrived::Rangeproof(segment));
        Ok(true)
    }
    fn receive_kernel_segment(&self, block: Hash, segment: Segment<TxKernel>, peer: &PeerInfo) -> Result<bool, chain::Error> {
        self.hear();
        self.count_payload(&segment, peer.version);
        self.tell_segment(peer, block, Arrived::Kernel(segment));
        Ok(true)
    }
    fn receive_header_segment(&self, _: SegmentIdentifier, _: &[core::BlockHeader], _: &PeerInfo) -> Result<HeaderSegmentAcceptance, chain::Error> {
        Ok(HeaderSegmentAcceptance::Accepted)
    }
}

impl NetAdapter for Adapter {
    fn find_peer_addrs(&self, _: Capabilities) -> Vec<PeerAddr> {
        Vec::new()
    }
    fn peer_addrs_received(&self, addrs: Vec<PeerAddr>) {
        self.hear();
        if self.bulk_only { return; }
        let Some((from,ticket,local_fixture)) = &self.connection else { return };
        if ticket.swap(false, Ordering::AcqRel) {
            let addrs = crate::bulk_peers::candidates(addrs.into_iter().map(|p| p.0), *local_fixture);
            self.tell(Event::Advertised { from: *from, ticket: ticket.clone(), addrs });
        }
    }
    fn peer_difficulty(&self, addr: PeerAddr, work: Difficulty, height: u64) {
        let received = std::time::Instant::now();
        self.hear();
        let Some(slot) = self.backlog.take(Lane::Notice, self.bulk_only) else {
            if !self.bulk_only {
                self.header_gap.store(true, Ordering::Release);
            }
            return;
        };
        let ticket = self.connection.as_ref().map(|c| Arc::clone(&c.1));
        if self.bulk_only {
            self.tell(Event::DataReply { slot, ticket, received, from: addr.0 });
            return;
        }
        if self.events.try_send(Event::Seen {
            slot,
            ticket,
            received,
            from: addr.0,
            work: work.to_num(),
            height,
        }).is_err() {
            self.header_gap.store(true, Ordering::Release);
        }
    }
    fn is_banned(&self, _: PeerAddr) -> bool {
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use grin_core::ser::{self, DeserializationMode, ProtocolVersion};
    use grin_p2p::types::{Direction, PeerLiveInfo};
    use grin_util::RwLock;
    use std::sync::mpsc;

    #[test]
    fn latency_uses_arrival_on_the_current_connection_before_queueing() -> Result<(), &'static str> {
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(2);
        let base = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default());
        let addr = test_peer(9).addr.0;
        for bulk in [false, true] {
            let id = Arc::new(AtomicBool::new(false));
            let link = base.connection(addr, Arc::clone(&id), bulk, true);
            let start = std::time::Instant::now();
            link.peer_difficulty(PeerAddr(addr), Difficulty::min_dma(), 1);
            let queued = std::time::Instant::now();
            let (ticket, received) = match inbox.try_recv().unwrap() {
                Event::Seen { ticket, received, .. } if !bulk => (ticket, received),
                Event::DataReply { ticket, received, .. } if bulk => (ticket, received),
                _ => return Err("wrong peer role"),
            };
            assert!(ticket.is_some_and(|actual| Arc::ptr_eq(&actual, &id)));
            assert!((start..=queued).contains(&received));
        }
        Ok(())
    }

    #[test]
    fn only_one_solicited_address_list_from_a_named_connection_is_forwarded() {
        let (events, inbox) = mpsc::sync_channel(4);
        let base = Adapter::new(Net::Automated, events, Arc::new(OurTip::default()), Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Watch::default())));
        let named = SocketAddr::from(([127,0,0,1],3414));
        let other = SocketAddr::from(([8,8,8,8],3414));
        let permission = Arc::new(AtomicBool::new(false));
        let connection = base.connection(named, permission.clone(), false, false);
        connection.peer_addrs_received(vec![PeerAddr(other)]);
        assert!(inbox.try_recv().is_err());
        permission.store(true, Ordering::Release);
        base.connection(named, permission.clone(), true, false).peer_addrs_received(vec![PeerAddr(other)]);
        assert!(inbox.try_recv().is_err());
        connection.peer_addrs_received(vec![PeerAddr(other), PeerAddr(other)]);
        assert!(matches!(inbox.try_recv(), Ok(Event::Advertised { from, ticket, addrs })
            if from == named && Arc::ptr_eq(&ticket,&permission) && addrs == [other]));
        connection.peer_addrs_received(vec![PeerAddr(other)]);
        assert!(inbox.try_recv().is_err());
    }

    fn test_peer(port: u16) -> PeerInfo {
        PeerInfo {
            capabilities: Capabilities::UNKNOWN,
            user_agent: String::new(),
            version: ProtocolVersion::local(),
            addr: PeerAddr(SocketAddr::from(([127, 0, 0, 1], port))),
            direction: Direction::Outbound,
            live_info: Arc::new(RwLock::new(PeerLiveInfo::new(Difficulty::min_dma()))),
        }
    }

    impl Pools {
        fn used(&self) -> usize {
            self.shared.load(Ordering::Relaxed)
                + self.control_notices.load(Ordering::Relaxed)
                + self.control_replies.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn peer_bursts_leave_room_for_payments_and_keep_header_replies_in_order() {
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(256);
        let base = Adapter::new(Net::Automated, events.clone(), Arc::default(), Arc::default(), Arc::default());
        let peer = test_peer(9);
        let link = base.connection(peer.addr.0, Arc::default(), false, true);
        for _ in 0..MAX_NOTICES {
            link.peer_difficulty(PeerAddr(peer.addr.0), Difficulty::min_dma(), 1);
        }
        assert_eq!(link.backlog.pools.used(), MAX_NOTICES);
        // Leave a full reply's last frame for after the bulk traffic.
        let chunk = vec![core::BlockHeader::default(); 32];
        for _ in 1..REPLY_FRAMES {
            link.headers_received(&chunk, &peer).unwrap();
        }
        for port in 10..21 {
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            let other = base.connection(addr, Arc::default(), true, true);
            for _ in 0..512 {
                other.peer_difficulty(PeerAddr(addr), Difficulty::min_dma(), 1);
            }
        }
        assert_eq!(base.backlog.pools.shared.load(Ordering::Relaxed), SHARED_EVENTS);
        assert!(!link.header_gap.load(Ordering::Acquire));
        link.headers_received(&chunk, &peer).unwrap();
        assert!(!link.header_gap.load(Ordering::Acquire));
        assert_eq!(link.backlog.replies.load(Ordering::Relaxed), REPLY_FRAMES);
        for _ in 0..MAX_WAITING_SEGMENTS {
            events.try_send(Event::CheckedBodies(Arc::default())).unwrap();
        }
        let (reply, _answer) = mpsc::sync_channel(1);
        events.try_send(Event::Post { tx: Vec::new(), direct: false, reply }).unwrap();
        let (reply, _answer) = mpsc::sync_channel(1);
        events.try_send(Event::Tor { off: false, reply }).unwrap();
        for _ in 0..MAX_NOTICES {
            assert!(matches!(inbox.try_recv(), Ok(Event::Seen { .. })));
        }
        for _ in 1..REPLY_FRAMES {
            assert!(matches!(inbox.try_recv(), Ok(Event::HeaderReply { headers, .. }) if headers.len() == 32));
        }
        for _ in (MAX_NOTICES - 1)..SHARED_EVENTS {
            assert!(matches!(inbox.try_recv(), Ok(Event::DataReply { .. })));
        }
        assert!(matches!(inbox.try_recv(), Ok(Event::HeaderReply { headers, .. }) if headers.len() == 32));
        for _ in 0..MAX_WAITING_SEGMENTS {
            assert!(matches!(inbox.try_recv(), Ok(Event::CheckedBodies(_))));
        }
        assert!(matches!(inbox.try_recv(), Ok(Event::Post { .. })));
        assert!(matches!(inbox.try_recv(), Ok(Event::Tor { .. })));
        assert_eq!(base.backlog.pools.used(), 0);
    }

    /// One node that sends pieces nobody asked for leaves room for the others.
    #[test]
    fn one_connection_cannot_fill_the_places_for_pieces() {
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(256);
        let base = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default());
        let (pushy, honest) = (test_peer(10), test_peer(11));
        let link = |peer: &PeerInfo| base.connection(peer.addr.0, Arc::default(), true, true);
        let (from_pushy, from_honest) = (link(&pushy), link(&honest));
        for _ in 0..MAX_WAITING_SEGMENTS {
            from_pushy.block_received(core::Block::default(), &pushy, chain::Options::NONE).unwrap();
        }
        from_honest.block_received(core::Block::default(), &honest, chain::Options::NONE).unwrap();
        let mut queued: Vec<_> = inbox.try_iter().collect();
        assert_eq!(queued.len(), MAX_WAITING_OF_ONE + 1);
        assert!(matches!(queued.last(), Some(Event::Block { from, .. }) if *from == honest.addr.0));
        // a piece that was taken out leaves its place to the next one
        queued.remove(0);
        from_pushy.block_received(core::Block::default(), &pushy, chain::Options::NONE).unwrap();
        from_pushy.block_received(core::Block::default(), &pushy, chain::Options::NONE).unwrap();
        assert_eq!(inbox.try_iter().count(), 1);
    }

    #[test]
    fn recovery_header_replies_use_only_shared_capacity() {
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(256);
        let base = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default());
        let chunk = vec![core::BlockHeader::default(); 32];
        for port in 10..13 {
            let peer = test_peer(port);
            let bulk = base.connection(peer.addr.0, Arc::default(), true, true);
            for _ in 0..REPLY_FRAMES {
                bulk.headers_received(&chunk, &peer).unwrap();
            }
            assert!(!bulk.header_gap.load(Ordering::Acquire));
        }
        let peer = test_peer(13);
        let bulk = base.connection(peer.addr.0, Arc::default(), true, true);
        for _ in 0..REPLY_FRAMES {
            bulk.headers_received(&chunk, &peer).unwrap();
        }
        assert!(bulk.header_gap.load(Ordering::Acquire));
        assert_eq!(base.backlog.pools.used(), SHARED_EVENTS);
        let peer = test_peer(14);
        let control = base.connection(peer.addr.0, Arc::default(), false, true);
        control.peer_difficulty(PeerAddr(peer.addr.0), Difficulty::min_dma(), 1);
        for _ in 0..REPLY_FRAMES {
            control.headers_received(&chunk, &peer).unwrap();
        }
        assert!(!control.header_gap.load(Ordering::Acquire));
        assert_eq!(inbox.try_iter().count(), SHARED_EVENTS + 1 + REPLY_FRAMES);
        assert_eq!(base.backlog.pools.used(), 0);
    }

    #[test]
    fn four_busy_links_leave_two_full_replies_and_a_notice_per_control_link() {
        Net::Automated.enter();
        for busy_first in [true, false] {
            let (events, inbox) = mpsc::sync_channel(256);
            let base = Adapter::new(Net::Automated, events.clone(), Arc::default(), Arc::default(), Arc::default());
            let links: Vec<_> = (10..22).map(|port| {
                let peer = test_peer(port);
                (base.connection(peer.addr.0, Arc::default(), false, true), peer)
            }).collect();
            let chunk = vec![core::BlockHeader::default(); 32];
            for busy in [busy_first, !busy_first] {
                if busy {
                    for (link, peer) in links.iter().take(4).cycle().take(4 * REPLY_FRAMES + SHARED_EVENTS) {
                        link.headers_received(&chunk, peer).unwrap();
                    }
                } else {
                    for (link, peer) in links.iter().skip(4).take(2) {
                        for _ in 0..REPLY_FRAMES {
                            link.headers_received(&chunk, peer).unwrap();
                        }
                        assert_eq!(link.backlog.replies.load(Ordering::Relaxed), REPLY_FRAMES);
                    }
                }
            }
            for (link, peer) in &links {
                link.peer_difficulty(PeerAddr(peer.addr.0), Difficulty::min_dma(), 1);
                assert!(!link.header_gap.load(Ordering::Acquire));
            }
            assert_eq!(base.backlog.pools.used(), MAX_PEER_EVENTS);
            for _ in 0..MAX_WAITING_SEGMENTS {
                events.try_send(Event::CheckedBodies(Arc::default())).unwrap();
            }
            let (reply, _answer) = mpsc::sync_channel(1);
            events.try_send(Event::Post { tx: Vec::new(), direct: false, reply }).unwrap();
            assert_eq!(inbox.try_iter().count(), MAX_PEER_EVENTS + MAX_WAITING_SEGMENTS + 1);
            assert_eq!(base.backlog.pools.used(), 0);
        }
    }

    #[test]
    fn a_gap_on_one_link_still_requires_reconnecting() {
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(256);
        let base = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default());
        let peer = test_peer(9);
        let link = base.connection(peer.addr.0, Arc::default(), false, true);
        let chunk = vec![core::BlockHeader::default(); 32];
        for _ in 0..MAX_REPLIES {
            link.headers_received(&chunk, &peer).unwrap();
        }
        assert!(!link.header_gap.load(Ordering::Acquire));
        link.headers_received(&chunk, &peer).unwrap();
        assert!(link.header_gap.load(Ordering::Acquire));
        assert_eq!(inbox.try_iter().count(), MAX_REPLIES);
        assert_eq!(base.backlog.pools.used(), 0);
        // A late continuation cannot become a new response on this socket.
        link.headers_received(&chunk, &peer).unwrap();
        assert!(inbox.try_recv().is_err());
        let replacement = base.connection(peer.addr.0, Arc::default(), false, true);
        replacement.headers_received(&chunk, &peer).unwrap();
        assert!(matches!(inbox.try_recv(), Ok(Event::HeaderReply { .. })));
        assert_eq!(replacement.backlog.replies.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_full_or_closed_inbox_does_not_leak_slots_or_block_retries() {
        Net::Automated.enter();
        let (events, inbox) = mpsc::sync_channel(1);
        let base = Adapter::new(Net::Automated, events, Arc::default(), Arc::default(), Arc::default());
        let addr = SocketAddr::from(([127, 0, 0, 1], 9));
        let link = base.connection(addr, Arc::default(), true, true);
        let send = || link.peer_difficulty(PeerAddr(addr), Difficulty::min_dma(), 1);
        for _ in 0..20 { send(); }
        assert_eq!(link.backlog.notices.load(Ordering::Relaxed), 1);
        assert!(inbox.try_recv().is_ok());
        send();
        assert_eq!(link.backlog.pools.used(), 1);
        let peer = test_peer(10);
        let control = base.connection(peer.addr.0, Arc::default(), false, true);
        control.headers_received(&[], &peer).unwrap();
        assert!(control.header_gap.load(Ordering::Acquire));
        assert_eq!(control.backlog.replies.load(Ordering::Relaxed), 0);
        assert_eq!(control.backlog.pools.control_replies.load(Ordering::Relaxed), 0);
        drop(inbox);
        send();
        let replacement = base.connection(peer.addr.0, Arc::default(), false, true);
        replacement.peer_difficulty(PeerAddr(peer.addr.0), Difficulty::min_dma(), 1);
        assert!(replacement.header_gap.load(Ordering::Acquire));
        assert_eq!(replacement.backlog.notices.load(Ordering::Relaxed), 0);
        assert_eq!(link.backlog.pools.used(), 0);
        assert_eq!(link.backlog.notices.load(Ordering::Relaxed), 0);
    }

    /// A peer may send segments faster than they are looked at, asked for
    /// or not. No more than a fixed number wait at once; the rest are
    /// dropped, and what was wanted among them is asked for again.
    #[test]
    fn segments_do_not_pile_up() {
        let (events, inbox) = mpsc::sync_channel::<Event>(256);
        let waiting = Arc::new(AtomicUsize::new(0));
        let adapter = Adapter::new(Net::Automated, events, Arc::new(OurTip::default()), waiting.clone(), Arc::new(Mutex::new(Watch::default())));
        let peer = PeerInfo {
            capabilities: Capabilities::UNKNOWN,
            user_agent: String::new(),
            version: ProtocolVersion::local(),
            addr: PeerAddr("127.0.0.1:9".parse().unwrap()),
            direction: Direction::Outbound,
            live_info: Arc::new(RwLock::new(PeerLiveInfo::new(Difficulty::min_dma()))),
        };
        // a segment with nothing in it: an identifier, two empty lists, an empty proof
        let empty = || -> Segment<TxKernel> {
            let mut bytes = vec![11u8];
            bytes.extend_from_slice(&[0u8; 8 + 8 + 8 + 8]);
            ser::deserialize(&mut &bytes[..], ProtocolVersion::local(), DeserializationMode::default()).unwrap()
        };
        let block = Hash::from_vec(&[7; 32]);
        for _ in 0..MAX_WAITING_SEGMENTS + 30 {
            adapter.receive_kernel_segment(block, empty(), &peer).unwrap();
        }
        assert_eq!(waiting.load(Ordering::Relaxed), MAX_WAITING_SEGMENTS);
        assert_eq!(inbox.try_iter().count(), MAX_WAITING_SEGMENTS);
        // once they are taken out and counted down there is room again
        waiting.store(MAX_WAITING_SEGMENTS - 1, Ordering::Relaxed);
        adapter.receive_kernel_segment(block, empty(), &peer).unwrap();
        adapter.receive_kernel_segment(block, empty(), &peer).unwrap();
        assert_eq!(inbox.try_iter().count(), 1);

        // when the queue itself is full - of anything - a segment that
        // found no place in it is not counted as waiting
        let (events, inbox) = mpsc::sync_channel::<Event>(3);
        let waiting = Arc::new(AtomicUsize::new(0));
        let adapter = Adapter::new(Net::Automated, events, Arc::new(OurTip::default()), waiting.clone(), Arc::new(Mutex::new(Watch::default())));
        for _ in 0..10 {
            adapter.receive_kernel_segment(block, empty(), &peer).unwrap();
        }
        assert_eq!((waiting.load(Ordering::Relaxed), inbox.try_iter().count()), (3, 3));
    }
}
