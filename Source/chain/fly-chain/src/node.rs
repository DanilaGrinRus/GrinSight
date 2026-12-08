//! The one thread that owns the header chain and decides what to ask of
//! whom.
//!
//! Peers are a source of headers, of claims and of pieces of the state. Headers are verified before
//! they count for anything; claims ("my chain has this much work") decide
//! only whom to ask next. A peer that sends a header no valid chain can
//! contain is dropped for the rest of the run, and so is a peer that sends
//! a piece of state that does not fit the verified header. Nothing a peer
//! says is passed on as a fact.
use crate::accept::{Accept, Block, Facts, History, Surveyed};
use crate::adapter::{Adapter, Event, OurTip, Watch};
use fly_chain_tips::Said;
use crate::follow::{Follow, Got};
use crate::old::{Came, Old};
use crate::post::{Do, Outbox, Trail};
use crate::schedule::Piece;
use crate::state::{Arrived, Fetch, Took};
use fly_chain_state::advance::Rejected;
use fly_chain_state::blocks::BlocksError;
use fly_paycore_chain_port::{Step, Tip, Unknown};
use fly_chain_state::store::{Store, StoreError, ARCHIVE_ATTEMPTS};
use fly_chain_headers::chain::{DiscardedTail, ForkProbe, HeaderChain, OpenError, Outcome, MAX_BATCH};
use fly_chain_headers::rules::Reject;
use fly_chain_headers::Net;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::BlockHeader;
use grin_core::global;
use grin_core::pow::Difficulty;
use grin_p2p::handshake::Handshake;
use grin_p2p::{Capabilities, Peer, PeerAddr};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod bulk_discovery;
mod historical_runs;
mod kernel_history;
mod checkpoints;
mod gpu_archive;
mod cursor_history;
mod rolling;
mod zerorisk;
pub(crate) use checkpoints::WaypointState;

/// Peers kept connected.
pub const TARGET_PEERS: usize = 3;
/// Peers kept connected while there is much to fetch: the state, a long
/// run of blocks, the old outputs. A node is asked no faster for it -
/// there are more nodes to ask.
pub const BULK_PEERS: usize = 8;
/// 0.5.2: peers kept connected while the blocks catch up with the tip, on
/// a computer. That stage was measured to wait on the nodes, not on the
/// processor, and went about twice as fast with sixteen; the owner chose
/// twelve. The archive did not go faster with more peers and the search for
/// old outputs did not either, so those keep to [`BULK_PEERS`]; so does a phone.
pub const BLOCK_PEERS: usize = if cfg!(target_os = "android") { 8 } else { 12 };
/// Most addresses remembered from names and arguments.
pub(crate) const MAX_CANDIDATES: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// An answer shorter than a full one is over when nothing more of it has
/// come for this long. The network code hands an answer over in pieces and
/// does not say which piece is the last.
const REPLY_IDLE: Duration = Duration::from_secs(2);
const PING_EVERY: Duration = Duration::from_secs(10);
/// A connection over which the node has said nothing for this long - not
/// even an answer to the pings sent every `PING_EVERY` - is left, whatever
/// stopped it, and another node is taken.
const SILENT_AFTER: Duration = Duration::from_secs(60);
/// The same on the network of automated tests, so that its tests wait less.
const SILENT_AFTER_TEST_NET: Duration = Duration::from_secs(25);
/// A gap between two looks at the connections that means this program was
/// not running in between, in milliseconds.
const STOOD_STILL_MS: u64 = 5_000;
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);
const TICK: Duration = Duration::from_millis(200);
const REQUEST_GAP: Duration = Duration::from_millis(260);

/// A quota that matured during housekeeping needs one immediate round.
/// A deadline already considered by that round must not cause a busy loop.
fn next_housekeeping_wait(last_round: Instant, now: Instant, requests: impl Iterator<Item = Instant>) -> Duration {
    requests.filter_map(|sent| sent.checked_add(REQUEST_GAP))
        .filter(|deadline| *deadline > last_round)
        .map(|deadline| deadline.saturating_duration_since(now))
        .min().unwrap_or(TICK).min(TICK)
}
/// Blocks looked at for the wallet's kernels in one round of housekeeping.
const MAX_LOOKED: usize = 64;
/// How long a remark about a dropped peer stays in the problem text.
const REMARK_FOR: Duration = Duration::from_secs(120);
/// How long a peer is not asked again after an answer that added nothing to
/// the chain; doubled every time in a row, up to [`ASK_AGAIN_MAX`]. A claim
/// of more work is not a reason to ask without end.
const ASK_AGAIN: Duration = Duration::from_secs(30);
const ASK_AGAIN_MAX: Duration = Duration::from_secs(600);
/// Answers in a row that fit nowhere before a peer is left.
const MAX_DETACHED: u32 = 3;
/// How long the state is wanted while every place is taken by a node that
/// does not give its state out, before one of them is left for another.
const NO_STATE_NODE_FOR: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 3 } else { 30 });

/// Names that list nodes of the main network. From the Grin node's source.
pub const MAIN_SEEDS: &[&str] = &[
    "mainnet-seed.grinnode.live",
    "grincoin.org",
    "main.gri.mw",
    "mainnet.grinffindor.org",
    "main-seed.grin.money",
    "mainnet.grin-coffee.com",
    "main.seed.grin.raubritter.org",
    "mainnet.fountainoffairfortune.it",
];
/// The same for the test network.
pub const TEST_SEEDS: &[&str] = &[
    "testnet.grincoin.org",
    "test.gri.mw",
    "testnet.grinffindor.org",
    "test-seed.grin.money",
    "testnet.grin-coffee.com",
    "test.seed.grin.raubritter.org",
    "testnet.fountainoffairfortune.it",
];

/// What the node is started with.
#[derive(Clone)]
pub struct Settings {
    /// The network.
    pub net: Net,
    /// Directory for the header file.
    pub data_dir: PathBuf,
    /// Peers the user named, `host:port` or `host`. Empty: the network's
    /// seed names are asked.
    pub peers: Vec<String>,
    /// The record of the starting point.
    pub record: Vec<u8>,
    /// Who vouches for it.
    pub point: crate::PointKind,
    pub(crate) retired_points: Option<PathBuf>,
    /// Whom to ask whether the tip is the network's.
    pub tips: crate::accept::Setup,
    /// The user agreed that a transaction Tor fails to send goes out from
    /// this computer's address.
    pub direct_post: bool,
    /// The user switched Tor off (K189): none is brought up, and a
    /// transaction goes out over this program's own connections.
    pub tor_off: bool,
    /// Tor bridges the user chose, one a line; empty for none.
    pub tor_bridges: String,
    pub(crate) route: crate::net::Route,
    pub(crate) route_fixed: bool,
    /// For trials: see [`crate::Sending::roll_after`].
    pub(crate) roll_after: Option<u64>,
}

/// What the rest of the process may know about the node. A copy, renewed
/// several times a second.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// The profile requires a GPU point and its archive is not yet authenticated.
    pub(crate) gpu_basis_pending: bool,
    /// Last locally verified header while reopening an installed journal.
    pub(crate) gpu_replay_height: Option<u64>,
    /// Result of comparing the installed cross-device point to this very branch.
    pub(crate) waypoint: WaypointState,
    /// The header file is open and verified.
    pub ready: bool,
    /// Why the node cannot work at all, if it cannot.
    pub failed: Option<String>,
    /// Height of the starting point.
    pub start: u64,
    /// Who vouches for it.
    pub point: crate::PointKind,
    /// What this build knows of the history before the starting point, in
    /// words; nothing in a build without the proof of history (0.4.6e).
    pub history: Option<&'static str>,
    /// Height of the starting point whose header file gave way to this
    /// one's when the program started.
    pub replaced: Option<u64>,
    /// Height of the last verified header.
    pub height: u64,
    /// Its hash.
    pub hash: [u8; 32],
    /// Total work up to it.
    pub work: u64,
    /// Its own time, Unix seconds.
    pub time: u64,
    /// Headers found in the file and verified again at opening.
    pub kept: u64,
    /// Bytes cut from the file at opening.
    pub cut_bytes: u64,
    /// Cause of the first cut record at startup, independent of subsequent sync.
    pub header_recovery: Option<DiscardedTail>,
    /// Peers connected now.
    pub peers: usize,
    /// The greatest height a connected peer claims.
    pub best_seen: u64,
    /// At least one peer is connected and none claims more work than has
    /// been verified here.
    pub caught_up: bool,
    /// What stands in the way, in words for the user.
    pub problem: Option<String>,
    /// Progress of the local history operation, independent of selection.
    pub(crate) bootstrap_progress: Option<crate::bootstrap::Progress>,
    /// Required and available disk bytes while verification is paused.
    pub(crate) bootstrap_space: Option<(u64, u64)>,
    /// Whether there is active work that benefits from keeping the process awake.
    pub(crate) bootstrap_power_active: bool,
    pub(crate) genesis_metrics: Option<Arc<crate::bootstrap::metrics::Metrics>>,
    pub(crate) sync_payload_bytes: u64,
    /// 0.5.2: the lines of the measured stages so far, for the journal.
    pub stage_lines: Arc<Vec<String>>,
    /// The state being collected, once it is known at which header.
    pub state: Option<StateView>,
    /// The blocks applied since the archive header, once the state is
    /// collected.
    pub blocks: Option<BlocksView>,
    /// A local maturity failure stops block application on the first refusal.
    pub maturity_unknown_refusals: u64,
    /// The tip of the verified headers is selected: the time is
    /// confirmed, public nodes named this tip or one it is built on, and
    /// nothing stands against it.
    pub(crate) selected: bool,
    /// The public survey generation used to evaluate this view.
    pub(crate) generation: u64,
    /// Evidence for the time, to be rechecked when a reader uses this view.
    pub(crate) clock: Option<fly_chain_tips::time::Time>,
    /// A claim of more work went unsettled not long ago.
    pub caveat: bool,
    /// Why the tip is not selected, in words.
    pub unselected: Option<String>,
    /// The signs that are up, in words.
    pub signs: Option<String>,
    /// Why a transaction the wallet handed over is not out, in words.
    pub unsent: Option<String>,
}

impl View {
    /// Received and sent bootstrap bytes, verified header bytes, and
    /// normal synchronisation payload and currently staged disk bytes.
    /// No trust decision uses these counts.
    pub fn diagnostic_traffic(&self) -> (u64, u64, u64, u64, u64) {
        let (rx, tx, checked, staged) = self.genesis_metrics.as_ref().map_or((0, 0, 0, 0), |m| {
            (m.wire.received(), m.wire.sent(), m.verified_header_bytes.load(Ordering::Relaxed),
                m.staged_bytes.load(Ordering::Relaxed))
        });
        (rx, tx, checked, self.sync_payload_bytes, staged)
    }

    /// Reads the selected-header decision and the confirmed time at the same instant.
    pub fn selection(&self) -> (bool, Option<u64>) {
        self.selection_at(Instant::now(), clock_ms())
    }

    fn selection_at(&self, now: Instant, clock_ms: u64) -> (bool, Option<u64>) {
        let seconds = self.clock.and_then(|time| time.at(now, clock_ms))
            .and_then(|(low, _)| low.checked_div(1_000));
        (self.selected && !self.waypoint.conflict() && seconds.is_some(), seconds)
    }
}

/// How far the blocks have come.
#[derive(Clone, Debug, Default)]
pub struct BlocksView {
    /// Height of the archive header, where the blocks begin.
    pub base: u64,
    /// Height of the last block applied.
    pub height: u64,
    /// Its hash.
    pub hash: [u8; 32],
    /// Outputs unspent after it.
    pub unspent: u64,
    /// Blocks found in the file and applied again at opening.
    pub kept: u64,
    /// Bytes cut from the file at opening.
    pub cut_bytes: u64,
    /// Length of the file.
    pub file_bytes: u64,
    /// The last block applied is the tip of the verified header chain, and
    /// no connected node claims more work.
    pub at_tip: bool,
}

/// How far collecting the state has come.
#[derive(Clone, Debug, Default)]
pub struct StateView {
    /// Height of the archive header the state is at.
    pub height: u64,
    /// Hash of that header.
    pub hash: [u8; 32],
    /// Segments it takes in all.
    pub segments: u64,
    /// Segments taken.
    pub done: u64,
    /// Everything is collected and checked.
    pub complete: bool,
    /// Unspent outputs in the state, once it is complete.
    pub unspent: u64,
    /// Segments found in the file and verified again at opening.
    pub kept: u64,
    /// Bytes cut from the file at opening.
    pub cut_bytes: u64,
    /// Length of the file.
    pub file_bytes: u64,
    /// Milliseconds this program spent checking segments that came before
    /// their turn, and taking segments in.
    pub work_ms: (u64, u64),
    /// The height at which collecting was given up for this one, if the
    /// network moved on to a newer archive header meanwhile.
    pub again_from: Option<u64>,
}

/// The view shared with the thread that answers the wallet.
pub type SharedView = Arc<Mutex<View>>;

/// This computer's clock, in milliseconds since 1970.
pub(crate) fn clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn later(at: Instant, by: Duration) -> Instant {
    at.checked_add(by).unwrap_or(at)
}

#[derive(PartialEq, Eq)]
enum Try {
    Idle,
    Pending,
    Connected,
}

struct Candidate {
    bulk_only: bool,
    addr: SocketAddr,
    state: Try,
    next_try: Instant,
    next_fork_probe: Instant,
    wait: Duration,
    dropped: bool,
}

impl Candidate {
    fn new(addr: SocketAddr, bulk_only: bool, now: Instant) -> Self {
        Self { addr, bulk_only, state: Try::Idle, next_try: now, next_fork_probe: now, wait: RETRY_FIRST, dropped: false }
    }
}

/// DNS runs outside the chain thread. Keep its input until shutdown so a
/// computer that started without a network can discover peers later.
struct Names {
    names: Vec<String>,
    port: Option<u16>,
    origin: Arc<()>,
    pending: usize,
    retry_at: Instant,
    delay: Duration,
}

impl Names {
    fn new(names: Vec<String>, port: Option<u16>, now: Instant) -> Self {
        Self { names, port, origin: Arc::new(()), pending: 0, retry_at: now, delay: RETRY_FIRST }
    }

    fn lookup_if_needed(&mut self, now: Instant, connected: bool, start: impl FnOnce(Vec<String>, Option<u16>, Arc<()>) -> bool) {
        if connected {
            self.delay = RETRY_FIRST;
            return;
        }
        if self.pending != 0 || self.names.is_empty() || now < self.retry_at {
            return;
        }
        if start(self.names.clone(), self.port, self.origin.clone()) {
            self.pending = self.names.len();
        } else {
            self.back_off(now);
        }
    }

    fn answered(&mut self, origin: &Arc<()>, addrs: Vec<SocketAddr>, candidates: &mut Vec<Candidate>, now: Instant) {
        if !Arc::ptr_eq(&self.origin, origin) {
            return;
        }
        for addr in addrs {
            let named_room = candidates.iter().filter(|c| !c.bulk_only).count() < MAX_CANDIDATES;
            if let Some(candidate) = candidates.iter_mut().find(|c| c.addr == addr) {
                // A fresh DNS answer establishes origin for a *new* connection only.
                if candidate.state == Try::Idle && named_room {
                    candidate.bulk_only = false;
                }
            } else if named_room {
                candidates.push(Candidate::new(addr, false, now));
            }
        }
        self.pending = self.pending.saturating_sub(1);
        if self.pending == 0 {
            self.back_off(now);
        }
    }

    fn back_off(&mut self, now: Instant) {
        self.retry_at = later(now, self.delay);
        self.delay = self.delay.saturating_mul(2).min(RETRY_MAX);
    }
}

struct Link {
    bulk_only: bool,
    discovery_ticket: Arc<AtomicBool>,
    asked_addresses: bool,
    last_bulk: Option<Instant>,
    addr: SocketAddr,
    peer: Arc<Peer>,
    work: u64,
    height: u64,
    last_ping: Instant,
    /// When the node last answered on this connection (`adapter::heard_clock`).
    heard: Arc<AtomicU64>,
    detached: u32,
    /// Not asked before this moment.
    rest_until: Instant,
    /// Answers in a row that added nothing to the chain.
    fruitless: u32,
    /// Whether the node says it gives its state out in segments.
    pibd: bool,
}

/// A request for headers that is out.
#[derive(Clone, Copy)]
struct Pending {
    addr: SocketAddr,
    at: Instant,
    /// When the last piece of the answer came.
    last: Instant,
    /// Headers received since the request.
    got: usize,
    /// Whether any of them made the chain longer or heavier.
    progress: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// The answer may still be coming.
    Wait,
    /// As many headers as a node sends at once: there is more to ask for.
    Full,
    /// A shorter answer, and nothing more of it came: the node has no more.
    Done,
    /// No answer at all.
    Silent,
}

impl Pending {
    fn restart_after_pause(&mut self, last_service: Instant, now: Instant) {
        if now.saturating_duration_since(last_service) > crate::schedule::PAUSE {
            self.at = now;
            self.last = now;
        }
    }

    fn verdict(&self, now: Instant) -> Verdict {
        if self.got >= MAX_BATCH {
            Verdict::Full
        } else if self.got > 0 {
            if now.saturating_duration_since(self.last) >= REPLY_IDLE {
                Verdict::Done
            } else {
                Verdict::Wait
            }
        } else if now.saturating_duration_since(self.at) > REQUEST_TIMEOUT {
            Verdict::Silent
        } else {
            Verdict::Wait
        }
    }
}

mod phases;
mod stages;

#[derive(Clone, Copy)]
enum CachedArchive {
    Unchecked,
    Ahead(u64),
    OtherBranch,
    Waiting { next: Instant, delay: Duration },
    Checked,
}

const STAGED_ARCHIVE: &str = "staged-archive-v1";

struct Node {
    opened_headers: fly_chain_headers::chain::Opened,
    gpu_point: zerorisk::GpuPoint,
    phases: phases::Phases,
    stages: stages::Stages,
    /// Optional transfer migration has its own progress writer.
    transfer_view: SharedView,
    /// Profile root, also used when a local genesis tail has its own cache.
    profile_root: PathBuf,
    retired_points: Option<PathBuf>,
    preview_worker: Option<thread::JoinHandle<()>>,
    waypoint: WaypointState,
    fork_probe: Option<(SocketAddr, ForkProbe)>,
    /// When the connections were last looked over (`adapter::heard_clock`).
    house_kept: u64,
    recovery: Option<(SocketAddr, u64)>,
    switched_from: Option<(SocketAddr, u64)>,
    switch_retry: Option<(SocketAddr, Instant, Duration)>,
    chain: HeaderChain,
    point: crate::PointKind,
    /// What this build knows of the history before the starting point.
    past: Option<&'static str>,
    /// Where transactions to be sent through Tor are handed over.
    sender: Option<crate::send::Worker>,
    /// The owner's switch, shared with the thread that sends through Tor.
    tor_off: Arc<AtomicBool>,
    route: crate::net::Route,
    route_fixed: bool,
    /// How the last transaction went out.
    last_sent: Option<crate::send::Way>,
    /// Lines of the user's file of own nodes that named none.
    own_refused: usize,
    events: SyncSender<Event>,
    adapter: Arc<Adapter>,
    handshake: Arc<Handshake>,
    tip: Arc<OurTip>,
    candidates: Vec<Candidate>,
    links: Vec<Link>,
    asked: Option<Pending>,
    transfer_run: Option<historical_runs::TransferRun>,
    history_rates: crate::bootstrap::peers::Rates,
    retry_transfer: bool,
    discovery: Names,
    bulk_discovery_at: Option<Instant>,
    last_failure: Option<String>,
    remark: Option<(String, Instant)>,
    held: bool,
    file_trouble: bool,
    data_dir: PathBuf,
    fetch: Option<Fetch>,
    /// Opening a local archive needs no peers, even after a storage error.
    cached_archive: CachedArchive,
    cursor_history: cursor_history::CursorHistory,
    /// Why the state cannot be collected now, if it cannot.
    state_note: Option<String>,
    archive_wait: Option<ArchiveWait>,
    release_start: Option<u64>,
    again_from: Option<u64>,
    /// Since when the state has been wanted with no node to ask.
    no_state_node_since: Option<Instant>,
    follow: Option<Follow>,
    prefetched: Option<crate::follow::BodyQueue>,
    /// The state being collected anew at a later archive header.
    rolling: Option<rolling::Rolling>,
    roll_retry: Option<Instant>,
    /// Newest local secondary archive eligible for background resumption.
    resume_archive: Option<(u64, Hash, PathBuf)>,
    roll_after: Option<u64>,
    /// The height the wallet last asked from; none if it has not asked in this run.
    wallet_at: Option<u64>,
    body_turn: bool,
    /// Why the blocks cannot be followed, if they cannot.
    blocks_note: Option<String>,
    /// Remains set across retries until a verified archive is committed.
    archive_storage_error: bool,
    /// Height at which local maturity context was missing during application.
    maturity_failure: Option<u64>,
    // Next local reopen and its backoff after an I/O failure.
    blocks_retry: Option<(Instant, Duration)>,
    rotation_note: Option<String>,
    /// The outputs older than the blocks, for a wallet that asks.
    old: Old,
    history_kernels: kernel_history::HistoryKernels,
    /// The block a wallet last named as the one it knew its outputs up
    /// to, with the number of leaves of the output MMR after it.
    old_since: Option<(Tip, u64)>,
    /// The wallet's transactions that were sent, and the blocks whose
    /// kernels were looked at for them.
    outbox: Outbox,
    trail: Trail,
    watch: Arc<Mutex<Watch>>,
    waiting_segments: Arc<AtomicUsize>,
    /// Whether the tip is called selected, and the asking behind that.
    accept: Accept,
    /// The last headers of the verified chain, for the asking.
    history: History,
}

/// The height of the header at which nodes give their state out when the
/// chain is `tip` high: so far below the tip, and on a round height.
pub fn archive_height(tip: u64) -> u64 {
    archive_floor(tip.saturating_sub(u64::from(global::state_sync_threshold())))
}

/// Highest checkpoint that retains the headers needed to check coinbase
/// maturity when applying blocks after the current archive.
pub fn checkpoint_height(tip: u64) -> u64 {
    maturity_floor(archive_height(tip))
}

pub(crate) fn archive_floor(height: u64) -> u64 {
    let remainder = height.checked_rem(global::txhashset_archive_interval()).unwrap_or(0);
    height.saturating_sub(remainder)
}

pub(crate) fn maturity_floor(archive: u64) -> u64 {
    archive.saturating_sub(global::coinbase_maturity())
}

struct ArchiveWait {
    earliest_required: u64,
    remaining: u64,
    release: Option<u64>,
}

fn open_error(e: OpenError) -> String {
    match e {
        OpenError::Start(_) => "the starting point of this program does not pass its own check".to_string(),
        OpenError::Io(kind) => format!("the header file cannot be used ({kind})"),
        OpenError::Busy => "another chain process has the header file open".to_string(),
        OpenError::OtherStart => "the header file belongs to another starting point; it was left as it is".to_string(),
    }
}

fn handshake_error(e: &grin_p2p::Error) -> &'static str {
    match e {
        grin_p2p::Error::GenesisMismatch { .. } => "a node of another chain",
        grin_p2p::Error::Connection(_) | grin_p2p::Error::ConnectionClose => "the connection was closed",
        grin_p2p::Error::Timeout => "no answer in time",
        grin_p2p::Error::Serialization(_) | grin_p2p::Error::BadMessage | grin_p2p::Error::UnexpectedMessage => {
            "not a Grin node, or one this program cannot talk to"
        }
        grin_p2p::Error::Banned => "the node refuses this address",
        _ => "the handshake failed",
    }
}

fn reject_words(reject: Reject) -> &'static str {
    match reject {
        Reject::Height | Reject::Link => "does not follow the header before it",
        Reject::Unsupported => "is from before the fourth hard fork",
        Reject::Version => "has a version this program does not know - the chain may have changed its rules",
        Reject::Time => "is not later than the header before it",
        Reject::Sizes | Reject::Weight => "has impossible counts",
        Reject::EdgeBits | Reject::Pow => "has no valid proof of work",
        Reject::Work | Reject::Difficulty | Reject::Arithmetic => "claims work the rules do not give it",
        Reject::Root => "does not commit to the headers before it",
    }
}

/// The addresses of the nodes this program would connect to on `net`: of
/// the named `peers`, or - if none is named - of the network's seed names.
/// Looks names up, and waits for that.
pub fn addresses(net: Net, peers: &[String]) -> Vec<SocketAddr> {
    addresses_on(net, peers, &crate::net::Route::Native)
}

pub(crate) fn addresses_on(net: Net, peers: &[String], route: &crate::net::Route) -> Vec<SocketAddr> {
    let (seeds, port): (&[&str], Option<u16>) = match net {
        Net::Main => (MAIN_SEEDS, Some(grin_p2p::types::MAINNET_PEER_PORT)),
        Net::Test => (TEST_SEEDS, Some(grin_p2p::types::TESTNET_PEER_PORT)),
        Net::Automated => (&[], None),
    };
    let names: Vec<String> = if peers.is_empty() { seeds.iter().map(|s| (*s).to_string()).collect() } else { peers.to_vec() };
    let mut all: Vec<SocketAddr> = Vec::new();
    for name in names {
        for addr in route.lookup(&name, port) {
            if !all.contains(&addr) && all.len() < MAX_CANDIDATES {
                all.push(addr);
            }
        }
    }
    all
}

impl Node {
    fn control_links(&self) -> impl Iterator<Item = &Link> {
        self.links.iter().filter(|link| !link.bulk_only)
    }

    fn bulk_available(&self, addr: SocketAddr, now: Instant) -> bool {
        let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
            return false;
        };
        let gap_ok = link.last_bulk.is_none_or(|last| now.saturating_duration_since(last) >= REQUEST_GAP);
        let bodies = self.follow.as_ref().map(|f| &f.queue).or(self.prefetched.as_ref())
            .map_or(0, |q| q.outstanding(addr));
        let state = self.fetch.as_ref().map_or(0, |f| f.outstanding(addr))
            .saturating_add(self.rolling.as_ref().map_or(0, |rolling| rolling.outstanding(addr)));
        let discovery = usize::from(link.discovery_ticket.load(Ordering::Acquire));
        let headers = usize::from(self.asked.is_some_and(|pending| pending.addr == addr)
            || self.transfer_run.as_ref().is_some_and(|run| run.uses(addr)));
        let outstanding = bodies.saturating_add(state).saturating_add(self.old.outstanding(addr))
            .saturating_add(self.history_kernels.outstanding(addr))
            .saturating_add(discovery).saturating_add(headers);
        gap_ok && outstanding < crate::schedule::PER_PEER
    }

    fn note_bulk_request(&mut self, addr: SocketAddr) {
        if let Some(link) = self.links.iter_mut().find(|link| link.addr == addr) {
            link.last_bulk = Some(Instant::now());
        }
    }

    fn our_work(&self) -> u64 {
        self.chain.tip().total_work
    }

    fn candidate(&mut self, addr: SocketAddr) -> Option<&mut Candidate> {
        self.candidates.iter_mut().find(|c| c.addr == addr)
    }

    /// Leave a peer: now, and for the rest of the run if `for_good`.
    fn leave(&mut self, addr: SocketAddr, for_good: bool, why: &str) {
        self.history_link_lost(addr);
        if self.fork_probe.as_ref().is_some_and(|(peer, _)| *peer == addr) {
            self.fork_probe = None;
        }
        if let Some(at) = self.links.iter().position(|l| l.addr == addr) {
            let link = self.links.swap_remove(at);
            link.peer.stop(why);
        }
        if self.asked.is_some_and(|asked| asked.addr == addr) {
            self.asked = None;
        }
        if let Some(fetch) = &mut self.fetch {
            fetch.forget(addr);
        }
        if let Some(rolling) = &mut self.rolling {
            rolling.forget(addr);
        }
        if let Some(queue) = self.body_queue() {
            queue.forget(addr);
        }
        self.old.forget(addr);
        self.history_kernels.forget(addr);
        let now = Instant::now();
        if let Some(c) = self.candidate(addr) {
            c.state = Try::Idle;
            c.dropped = c.dropped || for_good;
            c.next_try = later(now, c.wait);
            c.wait = c.wait.saturating_mul(2).min(RETRY_MAX);
        }
    }

    fn ask(&mut self, addr: SocketAddr) {
        if !self.bulk_available(addr, Instant::now())
            || self.transfer_run.as_ref().is_some_and(|run| run.uses(addr))
        {
            return;
        }
        let mut locator: Vec<Hash> = self.chain.locator().iter().map(|h| Hash::from_vec(h)).collect();
        if self.point.autonomous() {
            let genesis = Hash::from_vec(&self.chain.net().genesis_hash());
            let cap = usize::try_from(grin_p2p::types::MAX_LOCATORS).unwrap_or(32);
            if let Some((_, probe)) = self.fork_probe.as_ref().filter(|(peer, _)| *peer == addr) {
                locator.insert(0, Hash::from_vec(&probe.hash()));
                locator.truncate(cap);
            }
            if !locator.contains(&genesis) && cap > 0 {
                locator.truncate(cap.saturating_sub(1));
                locator.push(genesis);
            }
        }
        let sent = self
            .links
            .iter()
            .find(|l| l.addr == addr)
            .map(|l| l.peer.send_header_request(locator).is_ok());
        match sent {
            Some(true) => {
                let now = Instant::now();
                self.note_bulk_request(addr);
                self.asked = Some(Pending {
                    addr,
                    at: now,
                    last: now,
                    got: 0,
                    progress: false,
                });
            }
            Some(false) => self.leave(addr, false, "a request could not be sent"),
            None => {}
        }
    }

    /// The answer to the request that is out has ended: note what it was
    /// worth, and let the peer rest if it was worth nothing.
    fn close_request(&mut self) {
        let Some(pending) = self.asked.take() else {
            return;
        };
        if let Some(link) = self.links.iter_mut().find(|l| l.addr == pending.addr) {
            if pending.progress {
                link.fruitless = 0;
            } else {
                let rest = ASK_AGAIN.saturating_mul(1u32.checked_shl(link.fruitless).unwrap_or(u32::MAX)).min(ASK_AGAIN_MAX);
                link.rest_until = later(Instant::now(), rest);
                link.fruitless = link.fruitless.saturating_add(1);
            }
        }
    }

    /// A peer can earn a replay by supplying stronger verified work. One
    /// unfinished cursor stays in memory. A reconnect does not reset its
    /// source's budget for starting a fresh investigation.
    fn investigate_fork(&mut self, from: SocketAddr, headers: &[BlockHeader]) -> std::io::Result<bool> {
        let fresh = headers.iter().position(|h| self.chain.hash_at(h.height) != Some(fly_chain_headers::hash_bytes(h)));
        let Some(batch) = fresh.and_then(|i| headers.get(i..)) else { return Ok(false) };
        let Some(first) = batch.first() else { return Ok(false) };
        let continuing = self.fork_probe.as_ref().is_some_and(|(peer, probe)|
            *peer == from && first.prev_hash.as_bytes() == probe.hash());
        if !continuing {
            let now = Instant::now();
            let Some(source) = self.candidate(from) else { return Ok(false) };
            if now < source.next_fork_probe {
                return Ok(false);
            }
            source.next_fork_probe = later(now, ASK_AGAIN_MAX);
            let Some(probe) = self.chain.fork_probe(first)? else { return Ok(false) };
            self.fork_probe = Some((from, probe));
        }
        let Some((_, probe)) = self.fork_probe.as_mut() else { return Ok(false) };
        if !probe.extend(&self.chain, batch, unix_now()) {
            self.fork_probe = None;
            return Ok(false);
        }
        if probe.heavier_than(&self.chain) {
            self.recovery = Some((from, self.our_work()));
        }
        Ok(true)
    }

    fn take(&mut self, from: SocketAddr, headers: &[BlockHeader]) {
        if !self.control_links().any(|l| l.addr == from) {
            return;
        }
        let previous_work = self.our_work();
        let follow = self.follow.as_ref();
        let cursors = &mut self.cursor_history;
        let dir = &self.data_dir;
        let offered = match self.chain.offer_before_switch(headers, unix_now(), |chain, shared, height| {
            cursors.before_switch(dir, chain, follow, shared, height)
        }) {
            Ok(offered) => offered,
            Err(_) => {
                self.file_trouble = true;
                // A local write can fail after the peer has answered.
                if let Some(pending) = self.asked.as_mut().filter(|pending| pending.addr == from) {
                    pending.got = pending.got.saturating_add(headers.len());
                    pending.last = Instant::now();
                    if pending.got >= MAX_BATCH {
                        self.asked = None;
                    }
                }
                if self.chain.switch_pending() && self.switch_retry.is_none() {
                    self.switch_retry = Some((from, later(Instant::now(), RETRY_FIRST), RETRY_FIRST));
                }
                return;
            }
        };
        self.file_trouble = false;
        self.held = offered.held;
        if let Some(reject) = offered.bad {
            self.remark = Some((
                format!("a node sent a header that {}; it was left", reject_words(reject)),
                Instant::now(),
            ));
            self.leave(from, true, "an invalid header");
            return;
        }
        let mut probe_progress = false;
        if self.point.autonomous()
            && matches!(offered.outcome, Outcome::TooDeep { .. } | Outcome::Detached)
            && self.asked.is_some_and(|p| p.addr == from)
        {
            match self.investigate_fork(from, headers) {
                Ok(progress) => probe_progress = progress,
                Err(_) => { self.file_trouble = true; return; }
            }
            if self.recovery.is_some() {
                return;
            }
        }
        if matches!(offered.outcome, Outcome::Switched { .. }) {
            self.switched_from = Some((from, previous_work));
            if self.chain.switch_pending() && self.switch_retry.is_none() {
                self.switch_retry = Some((from, later(Instant::now(), RETRY_FIRST), RETRY_FIRST));
            }
        }
        let detached = match offered.outcome {
            Outcome::Detached => !probe_progress,
            Outcome::TooDeep { depth } => {
                self.remark = Some((
                    format!("a node shows a branch that leaves the verified chain {depth} blocks back; it is not followed"),
                    Instant::now(),
                ));
                false
            }
            _ => false,
        };
        // a branch that only waits has not made the chain longer or heavier
        let selected_progress = matches!(offered.outcome, Outcome::Extended { .. } | Outcome::Switched { .. });
        if selected_progress {
            self.fork_probe = None;
        }
        let progress = selected_progress || probe_progress;
        let mut strikes = 0;
        if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
            link.detached = if detached { link.detached.saturating_add(1) } else { 0 };
            strikes = link.detached;
        }
        if strikes >= MAX_DETACHED {
            self.leave(from, false, "answers that fit nowhere");
            return;
        }
        let now = Instant::now();
        let mut full = false;
        if let Some(pending) = self.asked.as_mut().filter(|p| p.addr == from) {
            pending.got = pending.got.saturating_add(headers.len());
            pending.last = now;
            pending.progress = pending.progress || progress;
            full = pending.verdict(now) == Verdict::Full;
        }
        if full {
            // a full answer has more behind it
            let worth = self.asked.is_some_and(|p| p.progress);
            self.close_request();
            if worth && !offered.held {
                self.ask(from);
            }
        } else if detached && self.asked.is_none() {
            // news that hangs in the air: ask where it comes from
            self.ask(from);
        }
    }

    fn tend_switch(&mut self, now: Instant) {
        let Some((from, next, wait)) = self.switch_retry else { return };
        if !self.chain.switch_pending() {
            self.switch_retry = None;
            return;
        }
        if now < next {
            return;
        }
        let previous_work = self.our_work();
        let follow = self.follow.as_ref();
        let cursors = &mut self.cursor_history;
        let dir = &self.data_dir;
        let switched = self.chain.retry_switch(|chain, shared, height| {
            cursors.before_switch(dir, chain, follow, shared, height)
        });
        match switched {
            Ok(Outcome::Switched { .. }) => {
                self.switch_retry = self.chain.switch_pending()
                    .then_some((from, later(now, RETRY_FIRST), RETRY_FIRST));
                self.file_trouble = false;
                self.switched_from = Some((from, previous_work));
                self.fork_probe = None;
                self.refresh_waypoint();
                self.drop_noncanonical_archive();
            }
            Ok(_) => {
                self.switch_retry = None;
                self.file_trouble = false;
            }
            Err(_) => {
                self.file_trouble = true;
                let delay = wait.saturating_mul(2).min(RETRY_MAX);
                self.switch_retry = self.chain.switch_pending().then_some((from, later(now, delay), delay));
            }
        }
    }

    fn connect(&mut self, addr: SocketAddr) {
        let Some(bulk_only) = self.candidate(addr).map(|c| c.bulk_only) else { return };
        let ticket = Arc::new(AtomicBool::new(false));
        let local_fixture = cfg!(feature = "test-net") && self.chain.net() == Net::Automated;
        let adapter = Arc::new(self.adapter.connection(addr, ticket.clone(), bulk_only, local_fixture));
        let heard = adapter.heard.clone();
        let (events, handshake) = (self.events.clone(), self.handshake.clone());
        let route = self.route.clone();
        let work = self.our_work().max(1);
        let spawned = thread::Builder::new().name("fly-chain-connect".into()).spawn(move || {
            let peer = route.connect(&addr, CONNECT_TIMEOUT)
                .map_err(|_| "no connection".to_string())
                .and_then(|conn| {
                    // this process listens nowhere; it says so
                    let nowhere = PeerAddr(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0));
                    Peer::connect_to(conn, Capabilities::UNKNOWN, Difficulty::from_num(work), nowhere, PeerAddr(addr), &handshake, adapter)
                        .map(Arc::new)
                        .map_err(|e| handshake_error(&e).to_string())
                });
            let _ = events.send(Event::Connected { addr, peer, ticket, heard });
        });
        if let Some(c) = self.candidate(addr) {
            c.state = if spawned.is_ok() { Try::Pending } else { Try::Idle };
        }
    }

    fn handle(&mut self, event: Event, shared: &SharedView) {
        match event {
            Event::Resolved { origin, addrs } => {
                self.discovery.answered(&origin, addrs, &mut self.candidates, Instant::now());
            }
            Event::Connected { addr, peer, ticket, heard } => {
                let now = Instant::now();
                // the time the handshake took is not silence
                heard.store(crate::adapter::heard_clock(), Ordering::Relaxed);
                match peer {
                    Ok(peer) => {
                        let (work, height) = (peer.info.total_difficulty().to_num(), peer.info.height());
                        let pibd = peer.info.capabilities.contains(Capabilities::PIBD_HIST);
                        let bulk_only = self.candidate(addr).is_some_and(|c| c.bulk_only);
                        if bulk_only && !pibd {
                            peer.stop("bulk peer does not serve PIBD");
                            self.leave(addr, true, "bulk peer does not serve PIBD");
                            return;
                        }
                        if let Some(c) = self.candidate(addr) {
                            c.state = Try::Connected;
                            c.wait = RETRY_FIRST;
                        }
                        self.links.push(Link {
                            bulk_only, discovery_ticket: ticket, asked_addresses: false, last_bulk: None,
                            addr,
                            peer,
                            work,
                            height,
                            last_ping: now,
                            heard,
                            detached: 0,
                            rest_until: now,
                            fruitless: 0,
                            pibd,
                        });
                    }
                    Err(why) => {
                        self.last_failure = Some(why);
                        if let Some(c) = self.candidate(addr) {
                            c.state = Try::Idle;
                            c.next_try = later(now, c.wait);
                            c.wait = c.wait.saturating_mul(2).min(RETRY_MAX);
                        }
                    }
                }
            }
            Event::Advertised { from, ticket, addrs } => self.advertised(from, &ticket, addrs),
            Event::HistoricalRun { locator, avoid, bytes, rows, reply } => self.request_history(locator, avoid, bytes, rows, reply),
            Event::Seen { from, work, height } => {
                if let Some(link) = self.links.iter_mut().find(|l| l.addr == from) {
                    link.work = work;
                    link.height = height;
                }
            }
            Event::Headers { from, headers } => {
                let mut slot = shared.lock().unwrap_or_else(|p| p.into_inner());
                if self.waypoint.tip().is_some() || (slot.selected && slot.blocks.as_ref().is_some_and(|blocks| blocks.at_tip)) {
                    // A payment-basis reader must never see a selected tip
                    // that the header owner has just replaced.
                    self.take(from, &headers);
                    self.refresh_waypoint();
                    *slot = self.current_view();
                    drop(slot);
                } else {
                    drop(slot);
                    self.take(from, &headers);
                }
                self.drop_noncanonical_archive();
            }
            Event::HeaderReply { from, ticket, headers } => {
                let Some(bulk_only) = self.links.iter()
                    .find(|link| link.addr == from && Arc::ptr_eq(&link.discovery_ticket, &ticket))
                    .map(|link| link.bulk_only)
                else { return };
                if let Err(headers) = self.historical_chunk(from, headers) {
                    if !bulk_only {
                        self.handle(Event::Headers { from, headers }, shared);
                    }
                }
            }
            Event::Block { from, block } => {
                crate::adapter::count_down(&self.waiting_segments);
                if self.maturity_failure.is_none() && self.links.iter().any(|l| l.addr == from) {
                    let arrival = if let Some(follow) = self.follow.as_mut() {
                        let at = follow.header().height;
                        follow.queue.receive(from, *block, &self.chain, at)
                    } else if let (Some(queue), Some(fetch)) = (&mut self.prefetched, &self.fetch) {
                        queue.receive(from, *block, &self.chain, fetch.header().height)
                    } else { Got::Unasked };
                    match arrival {
                        Got::Invalid(source) => self.leave(source, true, "a block differs from its verified header"),
                        Got::Pushy => self.leave(from, false, "blocks nobody asked for"),
                        _ => {}
                    }
                }
            }
            Event::CheckedBodies(queued) => queued.store(false, Ordering::Release),
            Event::Surveyed(news) => self.surveyed(&news),
            Event::Ask { at, reply } => {
                // a wallet with no position yet begins at the archive header
                self.wallet_at = Some(at.map_or(0, |tip| tip.height));
                let at_tip = self.at_tip();
                let recovery = self.cursor_history.recovery(at, &self.chain);
                let allowed = self.gpu_basis_ready() && !self.waypoint.conflict();
                let answer = match self.follow.as_mut().filter(|_| allowed) {
                    Some(follow) => follow.step_with_recovery(at, &self.chain, at_tip, recovery),
                    None => Err(Unknown),
                };
                let _ = reply.try_send(answer);
            }
            Event::AskOld { piece, since, reply } => {
                let known = since.and_then(|since| self.leaves_after(since));
                if self.follow.is_some() {
                    self.old_search_measured(true);
                }
                let answer = match self.follow.as_ref().filter(|follow| self.gpu_basis_ready() && !self.waypoint.conflict() && follow.on_chain(&self.chain)) {
                    Some(follow) => self.old.ask(piece, known, Instant::now(), follow.live()),
                    None => Err(Unknown),
                };
                let _ = reply.try_send(answer);
            }
            Event::AskKernel { query, reply } => {
                let _ = reply.try_send(self.historical_kernel(query, Instant::now()));
            }
            Event::Tor { off, reply } => {
                if self.route_fixed {
                    let _ = reply.try_send(off == self.tor_off.load(Ordering::SeqCst));
                    return;
                }
                self.refresh_post_gate();
                self.tor_off.store(off, Ordering::SeqCst);
                let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                let todo = self.outbox.tor_switched(off, Instant::now(), &peers);
                self.carry_out(todo);
                self.tell_watch();
                let _ = reply.try_send(true);
            }
            Event::CheckpointControl { request, reply } => {
                let Ok(data) = serde_json::from_str::<serde_json::Value>(&request) else {
                    let _ = reply.try_send(Err("invalid checkpoint request".into()));
                    return;
                };
                if data.get("action").and_then(serde_json::Value::as_str) == Some("preview_waypoint") {
                    if let Err(error) = self.start_waypoint_preview(&data, &reply) {
                        let _ = reply.try_send(Err(error));
                    }
                    return;
                }
                // No payment-basis reader can observe the former policy between
                // a durable waypoint change and publication of its selection.
                let mut slot = shared.lock().unwrap_or_else(|p| p.into_inner());
                let result = self.checkpoint_control(&data);
                *slot = self.current_view();
                drop(slot);
                let _ = reply.try_send(result);
            }
            Event::Point { expected, reply } => {
                // Re-evaluate all prior events on the chain owner thread.
                // The normal housekeeping pass may still be behind this batch.
                self.tend_accept(Instant::now());
                let current = self.current_view();
                let made = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let result = current.check_point_request(expected).and_then(|()| {
                    let record = crate::point_from(&self.chain, made)?;
                    current.check_point_request(expected)?;
                    Ok(record)
                });
                let _ = reply.try_send(result);
            }
            Event::Post { tx, direct, reply } => {
                let at_tip = self.refresh_post_gate() && self.at_tip();
                let live = self.follow.as_ref().map(Follow::live);
                let (answer, todo) = self.outbox.post(&tx, Instant::now(), live, at_tip);
                if todo.is_some() && self.trail.at().is_none() {
                    // the blocks from here on are looked at for its kernels
                    if let Some(header) = self.follow.as_ref().map(Follow::header) {
                        self.trail.push(Tip {
                            height: header.height,
                            hash: fly_chain_headers::hash_bytes(header),
                        });
                    }
                }
                let mut todo: Vec<_> = todo.into_iter().collect();
                if direct && !self.route_fixed {
                    let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                    todo.extend(self.outbox.agree_direct(&tx, Instant::now(), &peers).1);
                }
                self.carry_out(todo);
                self.tell_watch();
                let _ = reply.try_send(answer);
            }
            Event::Sent { origin, key, result } => {
                if !Arc::ptr_eq(&origin, &self.discovery.origin) { return; }
                self.refresh_post_gate();
                let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                let done = match result {
                    Ok(way) => {
                        self.last_sent = Some(way);
                        Ok(())
                    }
                    Err(why) => Err(why),
                };
                let todo = self.outbox.sent(&key, done, Instant::now(), &peers);
                self.carry_out(todo.into_iter().collect());
                self.tell_watch();
            }
            Event::Heard { kernels } => {
                if self.outbox.heard(&kernels) {
                    self.tell_watch();
                }
            }
            Event::RequestedTransaction { kernel, reply } => {
                self.refresh_post_gate();
                let tx = self.outbox.announced_transactions().find(|(hash, _)| *hash == kernel).map(|(_, tx)| tx.clone());
                let _ = reply.try_send(tx);
            }
            Event::Segment { from, block, piece } => {
                crate::adapter::count_down(&self.waiting_segments);
                if !self.links.iter().any(|l| l.addr == from) {
                    return;
                }
                // what was asked for the state that is collected anew goes there
                if let Some(rolling) = self.rolling.as_mut().filter(|rolling| rolling.awaits(from, block, &piece)) {
                    if rolling.arrived(from, block, piece) == Took::Invalid {
                        self.remark = Some((
                            "a node sent a piece of the state that does not fit the verified header; it was left".to_string(),
                            Instant::now(),
                        ));
                        self.leave(from, true, "an invalid segment");
                    }
                    return;
                }
                if self.follow.is_some() && matches!(&piece, Arrived::Kernel(_)) {
                    if let Arrived::Kernel(segment) = piece {
                        self.arrived_kernel_history(from, block, segment);
                    }
                    return;
                }
                // once the state is collected, range proofs are for the wallet
                if let (Some(follow), Arrived::Rangeproof(_)) = (self.follow.as_ref(), &piece) {
                    let Arrived::Rangeproof(segment) = piece else {
                        return;
                    };
                    match self.old.arrived(from, block, segment, follow.live()) {
                        Came::Taken | Came::Unasked => {}
                        Came::Pushy => self.leave(from, false, "segments nobody asked for"),
                        Came::Invalid => {
                            self.remark = Some((
                                "a node sent range proofs that do not fit the verified header; it was left".to_string(),
                                Instant::now(),
                            ));
                            self.leave(from, true, "an invalid segment");
                        }
                    }
                    return;
                }
                let Some(fetch) = self.fetch.as_mut() else {
                    return;
                };
                match fetch.arrived(from, block, piece) {
                    Took::Taken | Took::Unasked | Took::Retry | Took::Fault | Took::Restarted | Took::Storage => {}
                    Took::Pushy => self.leave(from, false, "segments nobody asked for"),
                    Took::Invalid => {
                        self.remark = Some((
                            "a node sent a piece of the state that does not fit the verified header; it was left".to_string(),
                            Instant::now(),
                        ));
                        self.leave(from, true, "an invalid segment");
                    }
                }
            }
        }
    }

    /// No connected peer claims more work than is verified here.
    fn caught_up(&self) -> bool {
        let ours = self.our_work();
        self.control_links().map(|l| l.work).max().is_some_and(|best| best <= ours)
    }

    fn wait_for_maturity_context(&mut self, archive: u64) -> bool {
        let start = self.chain.start().height();
        let floor = maturity_floor(archive);
        if start <= floor {
            self.archive_wait = None;
            return false;
        }
        let interval = global::txhashset_archive_interval().max(1);
        let minimum = start.saturating_add(global::coinbase_maturity());
        let target = minimum.div_ceil(interval).saturating_mul(interval)
            .saturating_add(u64::from(global::state_sync_threshold()));
        let remaining = target.saturating_sub(self.chain.tip().height);
        self.archive_wait = Some(ArchiveWait {
            earliest_required: floor,
            remaining,
            release: self.release_start.filter(|height| *height <= floor),
        });
        self.state_note = Some(if archive < start {
            format!(
                "nodes give their state out at height {archive}, below this program's starting point ({start}); it can be collected in {remaining} blocks"
            )
        } else {
            format!(
                "coinbase maturity requires headers from height {floor} at archive {archive}; it can be collected in {remaining} blocks"
            )
        });
        true
    }

    /// Open or collect only when the chain carries the maturity context for
    /// the blocks that will follow this archive. Return true on a storage
    /// error that can be retried.
    fn open_state(&mut self, dir: &Path, header: BlockHeader, over: bool) -> bool {
        if self.wait_for_maturity_context(header.height) {
            return false;
        }
        let opened = match Fetch::open(dir, header.clone(), false) {
            Err(StoreError::Other(height, _)) if over => {
                let preserved = if self.chain.start().height() > maturity_floor(height) {
                    Self::preserve_maturity_archive(dir)
                } else {
                    Ok(())
                };
                if let Err(error) = preserved {
                    self.state_note = Some(format!("the previous archive cannot be preserved ({})", error.kind()));
                    return true;
                }
                Fetch::open(dir, header, true)
            }
            other => other,
        };
        match opened {
            Ok(fetch) => {
                self.prefetched = Some(crate::follow::BodyQueue::with_events(dir, self.chain.net(), self.events.clone()));
                self.fetch = Some(fetch);
                self.state_note = None;
                false
            }
            Err(StoreError::NotOurs) => {
                self.state_note = Some("the state file in the data directory is not this program's; it was left as it is".to_string());
                false
            }
            Err(StoreError::Busy) => {
                self.state_note = Some("another process has the state file open".to_string());
                true
            }
            // an earlier run's state at a header that is not on this chain:
            // nothing to say until it is known what to collect instead
            Err(StoreError::Other(..)) => false,
            Err(StoreError::Io(e)) => {
                self.state_note = Some(format!("the state file cannot be used ({})", e.kind()));
                true
            }
        }
    }

    fn open_cached_archive(&mut self, retry: CachedArchive) -> std::io::Result<CachedArchive> {
        struct Slot {
            dir: PathBuf,
            header: BlockHeader,
            marked: bool,
        }
        let dir = self.data_dir.clone();
        self.state_note = None;
        let mut result = CachedArchive::Checked;
        let mut candidates = Vec::new();
        let mut failure = None;
        // Distinguish an unreadable slot from an absent one. Keep looking:
        // a complete, independently verified sibling can serve the wallet.
        for slot in [dir.clone(), dir.join(STAGED_ARCHIVE), dir.join(rolling::ROLLED_ARCHIVE)] {
            let is_root = slot == dir;
            let (height, hash) = match Store::peek(&slot) {
                Ok(Some(record)) => record,
                Ok(None) => continue,
                Err(error) => {
                    failure = Some(error);
                    continue;
                }
            };
            if is_root && height > self.chain.tip().height {
                result = CachedArchive::Ahead(height);
                continue;
            }
            let Some(header) = self.chain.header_at(height)? else {
                if is_root && self.point.autonomous() && height < self.chain.start().height() {
                    self.state_note = Some(format!(
                        "the saved archive at {height} is older than the local checkpoint at {}; waiting for a current archive",
                        self.chain.start().height(),
                    ));
                }
                continue;
            };
            if header.hash() != hash {
                if is_root { result = CachedArchive::OtherBranch; }
                continue;
            }
            let marked = if is_root {
                false
            } else {
                match Self::has_live_marker(&slot, &header) {
                    Ok(marked) => marked,
                    Err(error) => {
                        failure = Some(error);
                        continue;
                    }
                }
            };
            candidates.push(Slot { dir: slot, header, marked });
        }
        if self.follow.is_some() || self.fetch.as_ref().is_some_and(Fetch::complete) {
            return Ok(result);
        }
        self.resume_archive = candidates.iter()
            .filter(|slot| slot.dir != dir)
            .max_by_key(|slot| slot.header.height)
            .map(|slot| (slot.header.height, slot.header.hash(), slot.dir.clone()));
        // Root and published archives have priority over unpublished slots.
        // Within that group try the newest first and prefer root on a tie.
        candidates.sort_by_key(|slot| std::cmp::Reverse((slot.dir == dir || slot.marked, slot.header.height)));
        let mut partial = self.fetch.take().map(|fetch| (fetch, self.prefetched.take()));
        let mut retry_note = None;
        for Slot { dir: slot, header, marked } in candidates {
            if partial.as_ref().is_some_and(|(fetch, _)| fetch.directory() == slot) {
                continue;
            }
            if self.open_state(&slot, header, false) {
                retry_note = self.state_note.take();
                continue;
            }
            let Some(fetch) = &self.fetch else { continue };
            if fetch.complete() {
                return Ok(result);
            }
            if marked {
                Self::unmark(&slot);
            }
            let found = self.fetch.take().map(|fetch| (fetch, self.prefetched.take()));
            if partial.is_none() {
                partial = found;
            }
        }
        if let Some((fetch, queue)) = partial {
            self.fetch = Some(fetch);
            self.prefetched = queue;
            self.archive_wait = None;
            self.state_note = None;
        } else if let Some(note) = retry_note {
            self.state_note = Some(note);
            return Ok(retry);
        } else if let Some(error) = failure {
            return Err(error);
        }
        Ok(result)
    }

    /// Resolve the local archive before competing for its file over the network.
    fn tend_cached_archive(&mut self, now: Instant) -> bool {
        let delay = match self.cached_archive {
            CachedArchive::Ahead(height) if self.chain.tip().height < height => return true,
            CachedArchive::Unchecked | CachedArchive::Ahead(_) => RETRY_FIRST,
            CachedArchive::Waiting { next, delay } if now >= next => delay.saturating_mul(2).min(RETRY_MAX),
            CachedArchive::Waiting { .. } => return false,
            CachedArchive::Checked | CachedArchive::OtherBranch => return true,
        };
        let retry = CachedArchive::Waiting { next: later(now, delay), delay };
        self.cached_archive = self.open_cached_archive(retry).unwrap_or_else(|error| {
            self.state_note = Some(format!("the saved archive cannot be read ({})", error.kind()));
            retry
        });
        !matches!(self.cached_archive, CachedArchive::Waiting { .. })
    }

    fn preserve_maturity_archive(dir: &Path) -> std::io::Result<()> {
        use fly_chain_state::store::FILE_NAME;
        let slot = tempfile::Builder::new()
            .prefix("retired-maturity-state-")
            .tempdir_in(dir)?;
        std::fs::rename(dir.join(FILE_NAME), slot.path().join(FILE_NAME))?;
        let slot = slot.keep();
        fly_chain_headers::chain::sync_directory(&slot)?;
        fly_chain_headers::chain::sync_directory(dir)
    }

    fn drop_noncanonical_archive(&mut self) {
        if self.fetch.as_ref().is_none_or(|fetch| {
            let header = fetch.header();
            // Ordinary compact rotation can discard the maturity window of
            // a completed archive. With a GPU point that archive would block
            // both wallet readiness and normal rolling indefinitely. Release
            // its handles and let ordinary state acquisition choose another.
            if self.gpu_point.configured() && maturity_floor(header.height) < self.chain.start().height() {
                return false;
            }
            // A running follower can still build on a valid archive below a
            // newer local compact point on that same branch.
            (self.follow.is_some() && header.height < self.chain.start().height())
                || self.chain.hash_at(header.height) == Some(fly_chain_headers::hash_bytes(header))
        }) {
            return;
        }
        self.again_from = self.fetch.as_ref().map(|archive| archive.header().height);
        self.follow = None;
        self.prefetched = None;
        self.fetch = None;
        self.blocks_retry = None;
        self.blocks_note = None;
        self.maturity_failure = None;
        self.old.taken_back();
        self.old_since = None;
        self.history_kernels = kernel_history::HistoryKernels::new(&self.data_dir);
        self.cached_archive = CachedArchive::Unchecked;
    }

    /// Wallet data must come from the selected headers and the independently
    /// checked archive. The proof journal never supplies wallet outputs.
    fn gpu_archive_bound(&self) -> bool {
        !self.gpu_point.configured() || self.fetch.as_ref()
            .is_some_and(|fetch| gpu_archive::binds_archive(&self.chain, fetch.header()))
    }

    fn gpu_basis_ready(&self) -> bool {
        self.gpu_point.ready_for(&self.chain) && self.gpu_archive_bound()
    }

    fn refresh_post_gate(&mut self) -> bool {
        let ready = !self.chain.switch_pending() && self.gpu_basis_ready() && !self.waypoint.conflict()
            && self.follow.as_ref().is_some_and(|follow| follow.on_chain(&self.chain));
        self.outbox.set_delivery_ready(ready);
        ready
    }

    /// The blocks applied reach the tip of the verified header chain, and
    /// no connected node claims more work than that chain has.
    fn at_tip(&self) -> bool {
        self.gpu_basis_ready() && !self.file_trouble && !self.chain.switch_pending() && self.recovery.is_none() && self.maturity_failure.is_none()
            && !self.waypoint.conflict() && self.caught_up()
            && self.follow.as_ref().is_some_and(|follow| {
                follow.header().height == self.chain.tip().height && follow.on_chain(&self.chain)
            })
    }

    fn body_queue(&mut self) -> Option<&mut crate::follow::BodyQueue> {
        match self.follow.as_mut() {
            Some(follow) => Some(&mut follow.queue),
            None => self.prefetched.as_mut(),
        }
    }

    /// Start checking bodies as soon as the archive header is known. Open
    /// the applied state only after every required segment has verified.
    fn tend_blocks(&mut self, now: Instant) {
        if self.maturity_failure.is_some() {
            return;
        }
        if self.follow.is_none() && self.fetch.as_ref().is_some_and(Fetch::complete) {
            let Some(fetch) = self.fetch.as_mut() else {
                return;
            };
            if self.blocks_retry.is_some_and(|(next, _)| now < next) {
                return;
            }
            if self.chain.hash_at(fetch.header().height) != Some(fly_chain_headers::hash_bytes(fetch.header())) {
                self.fetch = None;
                self.blocks_retry = None;
                self.blocks_note = None;
                return;
            }
            let dir = fetch.directory().to_owned();
            let header = fetch.header().clone();
            let opened = Follow::open_with_state(
                &dir,
                || {
                    if let Some(state) = fetch.take_state() {
                        return Ok(state);
                    }
                    // A disk error after handing over the state consumed it.
                    // Re-verify the local archive only once the blocks file is locked.
                    let (store, _) = Store::open(&dir, header.clone()).map_err(|e| match e {
                        StoreError::Io(e) => BlocksError::Io(e),
                        StoreError::Busy => BlocksError::Busy,
                        StoreError::NotOurs | StoreError::Other(..) => BlocksError::State,
                    })?;
                    store.finish().ok_or(BlocksError::State)
                },
                &self.chain,
            );
            let settled = if opened.is_ok() { self.settled_in(&dir, &header) } else { Ok(()) };
            if opened.is_err() || settled.is_err() {
                let wait = self
                    .blocks_retry
                    .map_or(RETRY_FIRST, |(_, wait)| wait.saturating_mul(2).min(RETRY_MAX));
                self.blocks_retry = Some((later(now, wait), wait));
            } else {
                self.blocks_retry = None;
            }
            if let Err(error) = settled {
                self.archive_storage_error = true;
                self.blocks_note = Some(format!("the active archive cannot be made durable ({})", error.kind()));
                return;
            }
            match opened {
                Ok(mut follow) => {
                    self.archive_storage_error = false;
                    if let Some(queue) = self.prefetched.take() {
                        follow.queue = queue;
                    }
                    self.follow = Some(follow);
                    self.blocks_note = None;
                    self.retire_superseded(&dir);
                }
                Err(BlocksError::NotOurs) => {
                    self.blocks_note =
                        Some("the file of blocks in the data directory is not this program's; it was left as it is".to_string())
                }
                Err(BlocksError::Busy) => self.blocks_note = Some("another process has the file of blocks open".to_string()),
                Err(BlocksError::Io(e)) => self.blocks_note = Some(format!("the file of blocks cannot be used ({})", e.kind())),
                Err(BlocksError::MaturityUnknown(height)) => {
                    self.maturity_failure = Some(height);
                    return;
                }
                Err(BlocksError::Other(..) | BlocksError::State) => {
                    self.blocks_note = Some("the collected state cannot be carried forward: a fault of this program".to_string())
                }
            }
        }
        let refused = if let Some(follow) = self.follow.as_mut() {
            if follow.rewind(&self.chain) > 0 {
                self.remark = Some((
                    "the chain moved to another branch; the blocks of the old one were taken back".into(),
                    now,
                ));
                self.old.taken_back();
            }
            follow.queue.poll(&self.chain)
        } else if let Some(queue) = self.prefetched.as_mut() {
            queue.poll(&self.chain)
        } else {
            return;
        };
        for (source, height, why) in refused {
            self.reject_body(source, height, why);
        }
        if let Some(follow) = self.follow.as_mut() {
            match follow.apply_ready(&self.chain) {
                Got::Invalid(from) => {
                    if let Some((height, why)) = follow.refused() {
                        self.reject_body(from, height, why);
                    }
                }
                Got::MaturityUnknown(height) => {
                    follow.sync();
                    self.maturity_failure = Some(height);
                    return;
                }
                Got::Taken | Got::Unasked | Got::Pushy => {}
            }
        }
        let queue = self.follow.as_mut().map(|follow| &mut follow.queue).or(self.prefetched.as_mut());
        let expired = queue.map(|q| q.expire_on(now, &self.chain)).unwrap_or_default();
        for addr in expired {
            self.leave(addr, false, "no answer to requests for blocks");
        }
        let capacity = crate::follow::window(self.links.iter().filter(|l| l.pibd).count());
        let peers: Vec<_> = self
            .links
            .iter()
            .filter(|l| l.pibd && self.bulk_available(l.addr, now))
            .map(|l| l.addr)
            .collect();
        let plan = if let Some(follow) = self.follow.as_mut() {
            let at = follow.header().height;
            let plan = follow.queue.plan(now, &self.chain, &peers, at, capacity);
            if plan.is_empty() && at == self.chain.tip().height {
                follow.sync();
            }
            plan
        } else if let (Some(q), Some(fetch)) = (&mut self.prefetched, &self.fetch) {
            if self.chain.hash_at(fetch.header().height) != Some(fly_chain_headers::hash_bytes(fetch.header())) {
                self.prefetched = None;
                return;
            }
            q.plan(now, &self.chain, &peers, fetch.header().height, capacity)
        } else {
            return;
        };
        let mut failed = Vec::new();
        for (addr, _, hash) in plan {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            if link
                .peer
                .send_block_request(Hash::from_vec(&hash), grin_chain::Options::SYNC)
                .is_err()
            {
                failed.push(addr);
            } else {
                self.note_bulk_request(addr);
                self.body_turn = false;
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    fn reject_body(&mut self, source: SocketAddr, height: u64, why: Rejected) {
        let what = match why {
            Rejected::Body => format!("a node sent, for the verified header at {height}, a block that is not a valid block; it was left"),
            _ => format!(
                "a node sent, for the verified header at {height}, a block that is not the block of the verified header; it was left"
            ),
        };
        self.remark = Some((what, Instant::now()));
        self.leave(source, true, "an invalid block");
    }

    /// How many peers to keep connected now. More while there is much to
    /// fetch; those connected for that are not sent away afterwards, but
    /// when they go they are not replaced.
    fn target_peers(&self, now: Instant) -> usize {
        let collecting = self.fetch.as_ref().is_some_and(|fetch| !fetch.complete());
        let tip = self.chain.tip().height;
        let behind = self.follow.as_ref().is_some_and(|follow| follow.header().height.saturating_add(crate::follow::WINDOW) < tip);
        if behind {
            BLOCK_PEERS
        } else if collecting || self.old.wanted(now) || self.history_kernels.active(now) || self.transfer_run.is_some() {
            BULK_PEERS
        } else {
            TARGET_PEERS
        }
    }

    /// The connected nodes that give their state out. If there is none
    /// and every place is taken, after a while one node makes room for
    /// another.
    fn able(&mut self, now: Instant) -> Vec<SocketAddr> {
        let able: Vec<SocketAddr> = self.links.iter().filter(|l| l.pibd).map(|l| l.addr).collect();
        if !able.is_empty() {
            self.no_state_node_since = None;
            return able;
        }
        let since = *self.no_state_node_since.get_or_insert(now);
        let full = self.links.len() >= self.target_peers(now);
        if let (true, true, Some(addr)) = (full, now.saturating_duration_since(since) >= NO_STATE_NODE_FOR, self.links.first().map(|l| l.addr)) {
            self.no_state_node_since = None;
            self.leave(addr, false, "it does not give its state out");
        }
        able
    }

    /// How many leaves the output MMR had after the block a wallet names
    /// as the one it knew its outputs up to; see [`old::leaves_after`].
    fn leaves_after(&mut self, since: Tip) -> Option<u64> {
        let on_chain = self.chain.hash_at(since.height);
        let applied = self.follow.as_ref()?.live().header().height;
        // the header is read from the file: once for a block, not once
        // for every piece
        if let Some((known, leaves)) = self.old_since {
            if known == since && on_chain == Some(since.hash) && applied >= since.height {
                return Some(leaves);
            }
        }
        let leaves = crate::old::leaves_after(since, on_chain, applied, || self.chain.header_at(since.height).ok().flatten())?;
        self.old_since = Some((since, leaves));
        Some(leaves)
    }

    /// Fetch the outputs older than the blocks, while a wallet reads them.
    fn tend_old(&mut self, now: Instant) {
        let Some(follow) = self.follow.as_ref() else {
            return;
        };
        // nodes answer only for the archive header they have now, and
        // where that is is known once the headers have caught up
        if self.caught_up() {
            if let Ok(Some(header)) = self.chain.header_at(archive_height(self.chain.tip().height)) {
                self.old.serve_at(&header, follow.live());
            }
        }
        for addr in self.old.expire(now) {
            self.leave(addr, false, "no answer to requests for range proofs");
        }
        if !self.old.wanted(now) {
            // lets go of what is held
            self.old.plan(now, &[]);
            return;
        }
        let mut able = self.able(now);
        // the peers the blocks were caught up with stay connected: the search keeps to its eight
        able.truncate(BULK_PEERS);
        able.retain(|addr|self.bulk_available(*addr,now));
        let mut failed = Vec::new();
        for (addr, block, id) in self.old.plan(now, &able) {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            if link.peer.send_rangeproof_segment_request(block, id).is_err() {
                failed.push(addr);
            } else {
                self.note_bulk_request(addr);
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    /// The wallet's transactions: the kernels of the blocks applied since
    /// the last look, and what is due with those not in a block.
    fn tend_post(&mut self, now: Instant) {
        if self.outbox.is_empty() {
            self.trail.clear();
            return;
        }
        if !self.refresh_post_gate() { return; }
        let at_tip = self.at_tip();
        if let Some(follow) = self.follow.as_mut() {
            for _ in 0..MAX_LOOKED {
                let at = self.trail.at();
                let recovery = self.cursor_history.recovery(at, &self.chain);
                match follow.step_with_recovery(at, &self.chain, at_tip, recovery) {
                    Ok(Step::Block(block)) => {
                        self.outbox.block(block.height, &block.kernels);
                        self.trail.push(Tip {
                            height: block.height,
                            hash: block.hash,
                        });
                    }
                    Ok(Step::Rollback { .. }) => {
                        // the chain has turned: back to the block where the branches part
                        let chain = &self.chain;
                        let parted = self.trail.back_to(|height| chain.hash_at(height));
                        self.outbox.taken_back(parted);
                    }
                    Ok(Step::Reanchor(tip) | Step::ReanchorExtending(tip)) => {
                        // the blocks kept begin above everything looked at
                        if self.trail.at().is_some() {
                            self.outbox.taken_back(None);
                        }
                        self.trail.clear();
                        self.trail.push(tip);
                    }
                    Ok(Step::Nothing) | Err(Unknown) => break,
                }
            }
        }
        let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
        let todo = self.outbox.tend(now, &peers);
        self.carry_out(todo);
        self.tell_watch();
    }

    /// Send what the outbox says is due.
    fn carry_out(&mut self, todo: Vec<Do>) {
        let mut failed = Vec::new();
        for item in todo {
            match item {
                Do::Stem { to, tx } => {
                    if let Some(link) = self.control_links().find(|l| l.addr == to) {
                        if link.peer.send_stem_transaction(&tx).is_err() {
                            failed.push(to);
                        }
                    }
                }
                Do::Announce { to, tx } => {
                    for link in self.control_links().filter(|l| to.contains(&l.addr)) {
                        if link.peer.send_transaction(&tx).is_err() {
                            failed.push(link.addr);
                        }
                    }
                }
                Do::Send { key, tx, fluff, turn } => {
                    // the nodes it may go to: those this program knows of
                    let mut nodes: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                    for c in self.candidates.iter().filter(|c| !c.bulk_only) {
                        if !nodes.contains(&c.addr) {
                            nodes.push(c.addr);
                        }
                    }
                    let job = crate::send::Job {
                        key: key.clone(),
                        tx,
                        fluff,
                        turn,
                        nodes,
                    };
                    let queued = self.sender.as_ref().is_some_and(|sender| sender.enqueue(job));
                    if !queued {
                        let peers: Vec<SocketAddr> = self.control_links().map(|l| l.addr).collect();
                        let more = self.outbox.sent(&key, Err("the transaction could not be handed to the sending thread".to_string()), Instant::now(), &peers);
                        self.carry_out(more.into_iter().collect());
                    }
                }
                Do::Ask { to, kernel } => {
                    if let Some(link) = self.control_links().find(|l| l.addr == to) {
                        if link.peer.send_tx_request(kernel).is_err() {
                            failed.push(to);
                        }
                    }
                }
            }
        }
        for addr in failed {
            self.leave(addr, false, "a transaction could not be sent");
        }
    }

    /// Tell the network code which kernels to look out for and which
    /// transactions it may give out.
    fn tell_watch(&self) {
        let fresh = Watch {
            kernels: self.outbox.watched(),
            announced: self.outbox.announced(),
        };
        match self.watch.lock() {
            Ok(mut slot) => *slot = fresh,
            Err(poisoned) => *poisoned.into_inner() = fresh,
        }
    }

    /// Collect the state: decide at which header, ask for what is wanted.
    fn tend_state(&mut self, now: Instant) {
        self.drop_noncanonical_archive();
        if !self.tend_cached_archive(now) {
            return;
        }
        if let Some(fetch) = self.fetch.as_mut() {
            fetch.retry_write(now);
            if fetch.complete() || fetch.file_trouble() {
                return;
            }
        }
        // where nodes give their state out is known once the headers have
        // caught up with them
        if self.caught_up() {
            let archive = archive_height(self.chain.tip().height);
            let collecting = self.fetch.as_ref().map(|fetch| fetch.header().height);
            if !self.wait_for_maturity_context(archive) && collecting.is_none_or(|height| height < archive) {
                // nothing yet, or the network has moved on: nodes answer
                // only for the archive header they have now
                if let Ok(Some(header)) = self.chain.header_at(archive) {
                    let preserved = matches!(self.cached_archive, CachedArchive::Ahead(_) | CachedArchive::OtherBranch);
                    let dir = if preserved {
                        self.data_dir.join(STAGED_ARCHIVE)
                    } else {
                        self.fetch.as_ref().map_or_else(|| self.data_dir.clone(), |fetch| fetch.directory().to_owned())
                    };
                    // the file is let go of before it is opened anew
                    self.fetch = None;
                    self.open_state(&dir, header, true);
                    if self.fetch.as_ref().is_some_and(|fetch| fetch.header().height == archive) {
                        self.again_from = collecting.or(self.again_from);
                    }
                }
            }
        }
        // whoever has left too much unanswered is left before anything
        // more is asked
        let Some(fetch) = self.fetch.as_mut().filter(|fetch| !fetch.complete()) else {
            return;
        };
        for addr in fetch.expire(now) {
            self.leave(addr, false, "no answer to requests for the state");
        }
        let mut able = self.able(now);
        able.retain(|addr|self.bulk_available(*addr,now));
        if able.is_empty() {
            return;
        }
        let Some(fetch) = self.fetch.as_mut() else {
            return;
        };
        let block = fetch.header().hash();
        let plan = fetch.plan(now, &able);
        let mut failed = Vec::new();
        for (addr, piece) in plan {
            let Some(link) = self.links.iter().find(|l| l.addr == addr) else {
                continue;
            };
            let sent = match piece {
                Piece::Bitmap(id) => link.peer.send_bitmap_segment_request(block, id),
                Piece::Output(id) => link.peer.send_output_segment_request(block, id),
                Piece::RangeproofTail(id) => link.peer.send_rangeproof_segment_request(block, id),
                Piece::KernelTail(id) => link.peer.send_kernel_segment_request(block, id),
            };
            if sent.is_err() {
                failed.push(addr);
            } else {
                self.note_bulk_request(addr);
                self.body_turn = true;
            }
        }
        for addr in failed {
            self.leave(addr, false, "a request could not be sent");
        }
    }

    fn keep_house(&mut self, now: Instant) {
        self.gpu_point.advance(&self.chain, clock_ms() / 1000);
        // connections that ended by themselves
        let gone: Vec<SocketAddr> = self.links.iter().filter(|l| !l.peer.is_connected()).map(|l| l.addr).collect();
        for addr in gone {
            self.leave(addr, false, "the connection ended");
        }
        // connections that stay open and say nothing, not even to a ping
        let quiet = if cfg!(feature = "test-net") && self.chain.net() == Net::Automated { SILENT_AFTER_TEST_NET } else { SILENT_AFTER };
        let quiet = u64::try_from(quiet.as_millis()).unwrap_or(u64::MAX);
        let heard_now = crate::adapter::heard_clock();
        // this program itself stood still - the device slept, or a long
        // piece of work kept it from sending its pings: that is not the
        // nodes' silence, and they are given their time anew
        if heard_now.saturating_sub(self.house_kept) >= STOOD_STILL_MS {
            for link in &self.links {
                link.heard.store(heard_now, Ordering::Relaxed);
            }
        }
        self.house_kept = heard_now;
        // anything a node sent counts (`Adapter::hear`), not only its pings
        let silent: Vec<SocketAddr> = self.links.iter()
            .filter(|l| heard_now.saturating_sub(l.heard.load(Ordering::Relaxed)) >= quiet)
            .map(|l| l.addr)
            .collect();
        for addr in silent {
            self.leave(addr, false, "the node has said nothing for too long");
        }
        self.discover(now);
        // the request that is out: answered in full, or not at all
        if let Some(pending) = self.asked {
            match pending.verdict(now) {
                Verdict::Done => self.close_request(),
                Verdict::Silent => self.leave(pending.addr, false, "no answer to a request"),
                Verdict::Full | Verdict::Wait => {}
            }
        }
        self.connect_available(now);
        // tell peers where this chain stands; their answer says where theirs does
        let tip = self.chain.tip();
        self.tip.work.store(tip.total_work, Ordering::Relaxed);
        self.tip.height.store(tip.height, Ordering::Relaxed);
        let mut failed = Vec::new();
        for link in &mut self.links {
            if now.saturating_duration_since(link.last_ping) >= PING_EVERY {
                link.last_ping = now;
                if link.peer.send_ping(Difficulty::from_num(tip.total_work.max(1)), tip.height).is_err() {
                    failed.push(link.addr);
                }
            }
        }
        for addr in failed {
            self.leave(addr, false, "a ping could not be sent");
        }
        // ask whoever claims the most work, if that is more than is verified
        if self.asked.is_none() {
            let best = self.control_links()
                .filter(|l| l.rest_until <= now)
                .max_by_key(|l| l.work)
                .map(|l| (l.addr, l.work));
            if let Some((addr, work)) = best {
                if work > tip.total_work {
                    self.ask(addr);
                }
            }
        }
        let transfer_waited = self.transfer_waited(now);
        if transfer_waited {
            self.tend_history_transfer(now);
        }
        if self.body_turn {
            self.tend_blocks(now);
            self.tend_state(now);
        } else {
            self.tend_state(now);
            self.tend_blocks(now);
        }
        self.tend_old(now);
        self.tend_rolling(now);
        self.tend_kernel_history(now);
        if !transfer_waited {
            self.tend_history_transfer(now);
        }
        self.tend_post(now);
        self.tend_accept(now);
        if self.remark.as_ref().is_some_and(|(_, at)| now.saturating_duration_since(*at) > REMARK_FOR) {
            self.remark = None;
        }
    }

    fn discover(&mut self, now: Instant) {
        let events = &self.events;
        let route = &self.route;
        let named_connected = self.control_links().next().is_some();
        self.discovery.lookup_if_needed(now, named_connected, |names, port, origin| {
            let events = events.clone();
            let route = route.clone();
            thread::Builder::new().name("fly-chain-names".into()).spawn(move || {
                for text in names {
                    let addrs = route.lookup(&text, port);
                    if events.send(Event::Resolved { origin: origin.clone(), addrs }).is_err() {
                        return;
                    }
                }
            }).is_ok()
        });
    }

    /// What the asking is told about this moment.
    fn refresh_history(&mut self) {
        let chain = &self.chain;
        self.history.refresh(
            chain.start().height(),
            chain.tip().height,
            |height| chain.hash_at(height),
            |height| {
                let header = chain.header_at(height).ok().flatten()?;
                Some(Block {
                    said: Said {
                        height: header.height,
                        hash: chain.hash_at(height)?,
                        total_difficulty: header.pow.total_difficulty.to_num(),
                    },
                    time: u64::try_from(header.timestamp.timestamp()).ok()?,
                })
            },
        );
    }

    fn start_height_time(&self) -> (u64, u64) {
        let anchor = &self.chain.start().anchor;
        (anchor.height, u64::try_from(anchor.timestamp.timestamp()).unwrap_or(0))
    }

    /// Whether the tip is called selected; starts an asking if one is due.
    fn tend_accept(&mut self, now: Instant) {
        self.refresh_history();
        let peers: Vec<std::net::IpAddr> = self.control_links().map(|l| l.addr.ip()).collect();
        let facts = Facts {
            history: &self.history,
            start: self.start_height_time(),
            caught_up: self.caught_up(),
            peers: &peers,
            now,
            clock_ms: clock_ms(),
        };
        let events = self.events.clone();
        let started = self.accept.tend_and_start(&facts, |ask| {
            thread::Builder::new()
                .name("fly-chain-tips".into())
                .spawn(move || {
                    crate::accept::survey(ask, |news| events.send(Event::Surveyed(Box::new(news))).is_ok());
                })
                .map(|_| ())
        });
        if started.is_err() {
            self.remark = Some(("a thread for asking public nodes could not be started".to_string(), now));
        }
    }

    /// News of an asking.
    fn surveyed(&mut self, news: &Surveyed) {
        self.refresh_history();
        let peers: Vec<std::net::IpAddr> = self.control_links().map(|l| l.addr.ip()).collect();
        let facts = Facts {
            history: &self.history,
            start: self.start_height_time(),
            caught_up: self.caught_up(),
            peers: &peers,
            now: Instant::now(),
            clock_ms: clock_ms(),
        };
        self.accept.took(news, &facts);
    }

    fn problem(&self) -> Option<String> {
        if let Some(reason) = self.gpu_point.pending_reason(&self.chain) { return Some(reason); }
        if self.gpu_point.configured() && self.archive_wait.is_some() {
            if let Some(note) = &self.state_note { return Some(note.clone()); }
        }
        if self.fetch.is_some() && !self.gpu_archive_bound() {
            return Some("waiting for a checked archive and its coinbase maturity window on the ZeroRisk chain".into());
        }
        if let Some(height) = self.maturity_failure {
            return Some(format!("could not check the maturity of a mining reward in block {height}; block application stopped due to a wallet error"));
        }
        if self.file_trouble || self.chain.switch_pending() {
            return Some("verified headers could not be written to the disk".to_string());
        }
        if self.prefetched.as_ref().is_some_and(|queue| queue.storage_trouble) {
            return Some("the downloaded blocks could not be written to the disk".to_string());
        }
        if self.fetch.as_ref().is_some_and(Fetch::file_trouble) {
            return Some("the collected state could not be written to the disk".to_string());
        }
        if matches!(self.cached_archive, CachedArchive::Waiting { .. }) {
            return self.state_note.clone();
        }
        if let Some(note) = &self.rotation_note {
            return Some(note.clone());
        }
        if self.follow.as_ref().is_some_and(Follow::body_read_pending) {
            return Some("reading a verified header or block from disk will be retried".to_string());
        }
        if let Some(fetch) = &self.fetch {
            if fetch.fault() {
                return Some("a piece of the state passes the node's own check and this program cannot read it: a fault of this program".to_string());
            }
            let retries = fetch.assembly_retries();
            if retries != 0 {
                let attempt = retries.saturating_add(1);
                return Some(format!("restarting archive collection (attempt {attempt} of {ARCHIVE_ATTEMPTS})"));
            }
        }
        if self.rolling.as_ref().is_some_and(rolling::Rolling::fault) {
            return Some("background archive collection stopped because a segment could not be read".to_string());
        }
        if let Some(note) = &self.blocks_note {
            return Some(note.clone());
        }
        if self.follow.as_ref().is_some_and(Follow::file_trouble) {
            return Some("the blocks could not be written to the disk".to_string());
        }
        if self.links.is_empty() {
            if let Some((remark, _)) = &self.remark {
                return Some(format!("{remark}; no other node is connected"));
            }
            if self.discovery.pending > 0 && self.candidates.is_empty() {
                return Some("looking up nodes".to_string());
            }
            if self.candidates.is_empty() {
                return Some("no node address is known: the names of the network's nodes did not resolve".to_string());
            }
            let tried = self.candidates.len();
            return Some(match &self.last_failure {
                Some(why) => format!("no node is connected ({tried} known; last attempt: {why})"),
                None => format!("no node is connected yet ({tried} known)"),
            });
        }
        if let Some((remark, _)) = &self.remark {
            return Some(remark.clone());
        }
        if self.held {
            return Some("the newest headers are ahead of this computer's clock; check the clock".to_string());
        }
        if let Some(fetch) = &self.fetch {
            if !fetch.complete() && !self.links.iter().any(|l| l.pibd) {
                return Some("no connected node gives its state out in segments".to_string());
            }
        }
        if self.own_refused > 0 {
            return Some(format!(
                "{} line(s) of {} name no node (https://host[:port][/path]) or one too many; they are not used",
                self.own_refused,
                crate::accept::OWN_NODES_FILE
            ));
        }
        self.state_note.clone()
    }

    fn blocks_view(&self) -> Option<BlocksView> {
        let follow = self.follow.as_ref()?;
        let reopened = follow.reopened();
        Some(BlocksView {
            base: follow.base(),
            height: follow.header().height,
            hash: fly_chain_headers::hash_bytes(follow.header()),
            unspent: u64::try_from(follow.unspent()).unwrap_or(u64::MAX),
            kept: reopened.kept,
            cut_bytes: reopened.cut_bytes,
            file_bytes: follow.file_len(),
            at_tip: self.at_tip(),
        })
    }

    fn state_view(&self) -> Option<StateView> {
        let fetch = self.fetch.as_ref()?;
        let (segments, done) = fetch.progress();
        let opened = fetch.opened();
        Some(StateView {
            height: fetch.header().height,
            hash: fly_chain_headers::hash_bytes(fetch.header()),
            segments,
            done,
            complete: fetch.complete(),
            unspent: fetch.unspent().unwrap_or(0),
            kept: opened.kept,
            cut_bytes: opened.cut_bytes,
            file_bytes: fetch.file_len(),
            work_ms: {
                let (check, take) = fetch.work();
                (u64::try_from(check.as_millis()).unwrap_or(u64::MAX), u64::try_from(take.as_millis()).unwrap_or(u64::MAX))
            },
            again_from: self.again_from,
        })
    }

    fn current_view(&self) -> View {
        let tip = self.chain.tip();
        let best = self.control_links().map(|l| l.work).max();
        let gpu_basis_ready = self.gpu_basis_ready();
        View {
            gpu_basis_pending: !gpu_basis_ready,
            gpu_replay_height: None,
            waypoint: self.waypoint,
            ready: true,
            failed: None,
            start: self.chain.start().height(),
            point: self.point,
            history: self.past,
            replaced: self.chain.replaced(),
            height: tip.height,
            hash: tip.hash,
            work: tip.total_work,
            time: tip.time,
            kept: self.opened_headers.kept,
            cut_bytes: self.opened_headers.cut_bytes,
            header_recovery: self.opened_headers.tail,
            peers: self.links.len(),
            best_seen: self.control_links().map(|l| l.height).max().unwrap_or(0),
            caught_up: best.is_some_and(|work| work <= tip.total_work),
            problem: self.problem(),
            bootstrap_progress: None,
            bootstrap_space: None,
            bootstrap_power_active: false,
            genesis_metrics: None,
            sync_payload_bytes: self.tip.sync_bytes.load(Ordering::Relaxed),
            stage_lines: self.stages.lines(),
            state: self.state_view(),
            blocks: self.blocks_view(),
            maturity_unknown_refusals: u64::from(self.maturity_failure.is_some()),
            selected: gpu_basis_ready && self.accept.selected().is_some_and(|said| said.height == tip.height && said.hash == tip.hash),
            generation: self.accept.generation(),
            clock: self.accept.clock_evidence(),
            caveat: self.accept.caveat(),
            unselected: self.accept.note(),
            signs: self.accept.signs_note(),
            unsent: self.outbox.trouble().map(|why| {
                format!(
                    "a transaction is not sent: {why}; tried again{}",
                    if self.outbox.direct() { "" } else { ", never from this computer's address without your agreement" }
                )
            }),
        }
    }

    /// What the measured stages are told at this moment.
    fn stage_look(&self, now: Instant) -> stages::Look {
        stages::Look {
            now,
            bytes: self.tip.sync_bytes.load(Ordering::Relaxed),
            peers: self.links.len(),
            archive: self.fetch.as_ref().map(crate::state::Fetch::in_flight),
            blocks: self.follow.as_ref().map(Follow::in_flight),
            old: Some(self.old.in_flight()),
        }
    }

    /// The wallet asks for its old outputs: the search is measured from the
    /// first question, and the traffic is counted again for it.
    fn old_search_measured(&mut self, active: bool) {
        let look = self.stage_look(Instant::now());
        if active && !self.stages.old_running() {
            self.tip.sync_samples_done.store(false, Ordering::Relaxed);
        }
        self.stages.old_search(active, &look);
    }

    fn publish(&mut self, view: &SharedView) {
        let mut fresh = self.current_view();
        let look = self.stage_look(Instant::now());
        self.stages.observe(&fresh, &look);
        fresh.stage_lines = self.stages.lines();
        if !self.tip.sync_samples_done.load(Ordering::Relaxed) {
            self.phases.observe(&fresh, self.tip.sync_bytes.load(Ordering::Relaxed));
            // the traffic is counted while the search for old outputs is measured too
            if self.phases.complete() && !self.stages.old_running() {
                self.tip.sync_samples_done.store(true, Ordering::Relaxed);
            }
        }
        let mut slot = view.lock().unwrap_or_else(|e| e.into_inner());
        fresh.genesis_metrics = slot.genesis_metrics.clone();
        *slot = fresh;
    }
}

/// What this build knows of the history before the starting point of
/// `chain`, in the words the program says of itself; nothing in a build
/// without the proof of history. The check takes under a second.
#[cfg(feature = "history-proof")]
fn past_words(chain: &HeaderChain) -> Option<&'static str> {
    use fly_chain_headers::proof::{history_of, History, Refused};
    match history_of(chain.start()) {
        History::Sampled(_) => Some(HISTORY_SAMPLED),
        History::Extended(_) => Some(HISTORY_EXTENDED),
        // a network the program carries no proof for: nothing is said, as before
        History::Unproved => None,
        // the proof with the program is for the point the program carries;
        // a point that does not carry it has none
        History::Refused(Refused::Point) => Some(HISTORY_OTHER_POINT),
        History::Refused(_) => Some(HISTORY_REFUSED),
    }
}

#[cfg(not(feature = "history-proof"))]
fn past_words(_chain: &HeaderChain) -> Option<&'static str> {
    None
}

/// The history before the starting point answered for every point of its work.
pub const HISTORY_SAMPLED: &str = "history: sampled";
/// The selected chain must reach the header proved by the ZeroRisk receipt
/// before the wallet gets a tip; the sampled proof is not checked.
pub const HISTORY_RECEIPT_GATED: &str = "history: gated by ZeroRisk receipt";

/// What the status says of the history before the start. `sampled` runs the
/// GSHP1 check and is called only when nothing stronger covers the start.
fn past_for(
    point: crate::PointKind,
    autonomous: bool,
    receipt_gates: bool,
    sampled: impl FnOnce() -> Option<&'static str>,
) -> Option<&'static str> {
    if point == crate::PointKind::ZeroRisk {
        Some("history: recursive receipt from network genesis")
    } else if autonomous {
        Some(if point == crate::PointKind::LocalGenesis {
            "history: locally saved after sequential verification from genesis"
        } else {
            "history: sequentially verified from network genesis"
        })
    } else if receipt_gates && point.built_in() {
        Some(HISTORY_RECEIPT_GATED)
    } else {
        sampled()
    }
}
/// K202: the history up to the program's point answered by sampling; from
/// there to the point in use the wallet that made it vouches.
pub const HISTORY_EXTENDED: &str = "history: sampled to the program's point";
/// The program's proof is for another starting point than the one in use.
pub const HISTORY_OTHER_POINT: &str = "history: not proved for this point";
/// The program's proof did not pass.
pub const HISTORY_REFUSED: &str = "history: the proof did not pass";

/// Run the node until `stop` is set. Blocks; meant for a thread of its own.
/// The network must already be the process's global chain type: the
/// network code runs on threads of its own and reads it from there.
///
/// `events` and `inbox` are the two ends of the queue this thread reads:
/// the network code writes to it, and so does whoever answers the wallet.
pub fn run(
    mut settings: Settings,
    view: SharedView,
    stop: Arc<AtomicBool>,
    events: SyncSender<Event>,
    inbox: Receiver<Event>,
) {
    while !stop.load(Ordering::Relaxed) {
        let Some(peer) = run_generation(settings.clone(), view.clone(), stop.clone(), events.clone(), &inbox) else {
            return;
        };
        let mut addrs = addresses_on(settings.net, &settings.peers, &settings.route);
        addrs.retain(|s| *s != peer);
        settings.peers = std::iter::once(peer).chain(addrs).map(|s| s.to_string()).collect();
    }
}

fn wait_start_event(inbox: &Receiver<Event>, settings: &mut Settings, view: &SharedView,
    waiting_reason: &str, timeout: Duration) -> bool {
    match inbox.recv_timeout(timeout) {
        Ok(Event::Ask { reply, .. }) => {
            let _ = reply.try_send(Err(Unknown));
        }
        Ok(Event::AskOld { reply, .. }) => {
            let _ = reply.try_send(Err(Unknown));
        }
        Ok(Event::AskKernel { reply, .. }) => {
            let _ = reply.try_send(Err(Unknown));
        }
        Ok(Event::Point { reply, .. }) => {
            let _ = reply.try_send(Err(waiting_reason.into()));
        }
        Ok(Event::CheckpointControl { request, reply }) => {
            let current = view.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let result = checkpoints::pending_status(&request, &current);
            let _ = reply.try_send(result);
        }
        Ok(Event::Post { tx, reply, .. }) => {
            use fly_paycore_chain_port::Posted;
            let status = if crate::post::read(&tx).is_ok() { Posted::Unknown } else { Posted::Rejected };
            let _ = reply.try_send(status);
        }
        Ok(Event::Tor { off, reply }) => {
            if !settings.route_fixed {
                settings.tor_off = off;
            }
            let _ = reply.try_send(settings.tor_off == off);
        }
        Err(RecvTimeoutError::Disconnected) => {
            return false;
        }
        _ => {}
    }
    true
}

fn run_generation(
    mut settings: Settings,
    view: SharedView,
    stop: Arc<AtomicBool>,
    events: SyncSender<Event>,
    inbox: &Receiver<Event>,
) -> Option<SocketAddr> {
    let phase_start = Instant::now();
    let net = settings.net;
    let directory = settings.data_dir.clone();
    let opening = View { point: settings.point, ..View::default() };
    *view.lock().unwrap_or_else(|p| p.into_inner()) = opening.clone();
    let mut last_replay = None;
    let gpu_point = zerorisk::GpuPoint::open_for_start(&directory, net, || clock_ms() / 1000, |progress| {
        if stop.load(Ordering::Relaxed) { return false; }
        let error = match progress {
            zerorisk::Startup::Replay(height) => {
                let now = Instant::now();
                if last_replay.is_some_and(|last| now.duration_since(last) < Duration::from_millis(40)) {
                    return true;
                }
                last_replay = Some(now);
                let reason = format!("verifying saved ZeroRisk anchor at block {height}");
                *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
                    gpu_basis_pending: true,
                    gpu_replay_height: Some(height),
                    problem: Some(reason.clone()),
                    ..opening.clone()
                };
                return wait_start_event(inbox, &mut settings, &view, &reason, Duration::ZERO);
            }
            zerorisk::Startup::Wait(error) => error,
        };
        let reason = format!("waiting to reopen the ZeroRisk point: {error}");
        *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
            gpu_basis_pending: true,
            problem: Some(reason.clone()),
            ..View::default()
        };
        let started = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let remaining = RETRY_FIRST.saturating_sub(started.elapsed());
            if remaining.is_zero() { return true; }
            if !wait_start_event(inbox, &mut settings, &view, &reason, TICK.min(remaining)) {
                return false;
            }
        }
        false
    })?;
    if let zerorisk::GpuPoint::Blocked(why) = &gpu_point {
        *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
            failed: Some(format!("ZeroRisk point rejected: {why}")),
            gpu_basis_pending: true,
            ..View::default()
        };
        return None;
    }
    // A successful retry hands status back to ordinary header/bootstrap
    // verification. The wallet still has no selected tip.
    *view.lock().unwrap_or_else(|p| p.into_inner()) = opening;
    let handoff = if settings.point.autonomous() {
        let dir = settings.data_dir.clone();
        let peers = settings.peers.clone();
        let route = settings.route.clone();
        let (worker_view, cancel) = (view.clone(), stop.clone());
        let (result, completed) = std::sync::mpsc::sync_channel(1);
        let worker = thread::Builder::new().name("fly-chain-genesis".into()).spawn(move || {
            net.enter();
            let _ = result.send(crate::bootstrap::prepare(net, &dir, &peers, &route, &worker_view, &cancel));
        });
        let worker = match worker {
            Ok(worker) => worker,
            Err(err) => {
                view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                    Some(format!("cannot start genesis bootstrap: {err}"));
                return None;
            }
        };
        loop {
            if stop.load(Ordering::Relaxed) {
                let _ = worker.join();
                return None;
            }
            match completed.try_recv() {
                Ok(Ok(done)) => {
                    if let Err(e) = fly_paycore_chain_port::bootstrap::schedule(&settings.data_dir, net.tag()) {
                        view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                            Some(format!("cannot preserve the local history choice: {e}"));
                        return None;
                    }
                    settings.record = done.record.clone();
                    if done.reopened_compact() {
                        settings.point = crate::PointKind::LocalGenesis;
                    }
                    break Some(done);
                }
                Ok(Err(err)) => {
                    view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                        Some(format!("autonomous bootstrap stopped: {err}"));
                    return None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                        Some("autonomous bootstrap worker stopped".into());
                    return None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            if !wait_start_event(inbox, &mut settings, &view, "verifying headers from genesis", TICK) {
                stop.store(true, Ordering::Relaxed);
                let _ = worker.join();
                return None;
            }
        }
    } else {
        None
    };
    let cache = settings.data_dir.clone();
    let header_dir = match gpu_archive::startup(&mut settings, &gpu_point) {
        Ok(dir) => dir,
        Err(error) => {
            *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
                failed: Some(format!("cannot open verified ZeroRisk header generation: {error}")),
                gpu_basis_pending: gpu_point.configured(),
                ..View::default()
            };
            return None;
        }
    };
    let opened_chain = match &handoff {
        Some(local) => local.open_chain(net),
        None => HeaderChain::open(&header_dir, net, &settings.record),
    };
    let (mut chain, opened) = match opened_chain {
        Ok(opened) => opened,
        Err(e) => {
            let failed = View {
                failed: Some(open_error(e)),
                ..View::default()
            };
            match view.lock() {
                Ok(mut slot) => *slot = failed,
                Err(poisoned) => *poisoned.into_inner() = failed,
            }
            return None;
        }
    };
    // A diagnostic write failure must not prevent using the verified prefix.
    if let Err(error) = checkpoints::save_header_recovery(&settings.data_dir, opened) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "fly-chain: cannot save header recovery diagnostic ({})", error.kind());
    }
    let transfer_view = Arc::new(Mutex::new(View::default()));
    let mut autonomous = match handoff.map(|h| h.install(&mut chain, events.clone(), &transfer_view)).transpose() {
        Ok(history) => history,
        Err(e) => {
            view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                Some(format!("could not install locally verified history: {e}"));
            return None;
        }
    };
    let tip = Arc::new(OurTip::default());
    let waiting_segments = Arc::new(AtomicUsize::new(0));
    let watch = Arc::new(Mutex::new(Watch::default()));
    let adapter: Arc<Adapter> = Arc::new(Adapter::new(net, events.clone(), tip.clone(), waiting_segments.clone(), watch.clone()));
    let genesis = Hash::from_vec(&net.genesis_hash());
    let (names, default_port): (Vec<String>, Option<u16>) = {
        let port = match net {
            Net::Main => Some(grin_p2p::types::MAINNET_PEER_PORT),
            Net::Test => Some(grin_p2p::types::TESTNET_PEER_PORT),
            Net::Automated => None,
        };
        let seeds: &[&str] = match net {
            Net::Main => MAIN_SEEDS,
            Net::Test => TEST_SEEDS,
            Net::Automated => &[],
        };
        let names = if settings.peers.is_empty() {
            seeds.iter().map(|s| (*s).to_string()).collect()
        } else {
            settings.peers.clone()
        };
        (names, port)
    };
    let handshake = Arc::new(crate::handshake(genesis));
    let tor_off = Arc::new(AtomicBool::new(settings.tor_off));
    let discovery = Names::new(names, default_port, Instant::now());
    let sender = {
        let tips = crate::accept::Setup::for_posting(net, &settings.data_dir);
        // the user's own nodes first: a transaction goes to a third party
        // only when none of them takes it
        let mut sources = tips.sources;
        sources.rotate_right(tips.own);
        crate::send::start(
            crate::send::Setup {
                // the switch decides while the program runs; the way itself is always there
                dial: if settings.route.is_tor() {
                    crate::send::Dial::Routed(settings.route.clone())
                } else {
                    crate::send::Dial::of(settings.data_dir.clone(), settings.tor_bridges.clone(), false)
                },
                off: tor_off.clone(),
                sources,
                own: tips.own,
                asker: tips.asker,
                handshake: handshake.clone(),
                adapter: adapter.clone(),
            },
            events.clone(), stop.clone(), discovery.origin.clone(),
        )
    };
    let past = past_for(settings.point, autonomous.is_some(), gpu_point.gates_tip(), || past_words(&chain));
    let waypoint = match crate::bootstrap::startup_waypoint(net, &settings.data_dir, &settings.record) {
        Ok(tip) => WaypointState::from(tip),
        Err(e) => {
            view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                Some(format!("the cross-device checkpoint could not be opened: {e}"));
            return None;
        }
    };
    let (cursor_history, cursor_note) = match cursor_history::CursorHistory::open(&cache, net) {
        Ok(history) => (history, None),
        Err(error) => (cursor_history::CursorHistory::default(),
            Some((format!("the saved wallet cursor history cannot be read ({})", error.kind()), Instant::now()))),
    };
    let mut node = Node {
        opened_headers: opened,
        gpu_point,
        phases: phases::Phases::new(phase_start),
        stages: stages::Stages::new(phase_start),
        transfer_view,
        profile_root: settings.data_dir.clone(),
        retired_points: settings.retired_points,
        preview_worker: None,
        waypoint,
        fork_probe: None,
        house_kept: crate::adapter::heard_clock(),
        recovery: None,
        switched_from: None,
        switch_retry: None,
        chain,
        point: settings.point,
        past,
        sender,
        last_sent: None,
        own_refused: crate::accept::own_nodes(&settings.data_dir).1,
        adapter,
        handshake,
        tip,
        candidates: Vec::new(),
        links: Vec::new(),
        asked: None,
        transfer_run: None,
        history_rates: crate::bootstrap::peers::Rates::default(),
        retry_transfer: false,
        discovery,
        bulk_discovery_at: None,
        last_failure: None,
        remark: cursor_note,
        held: false,
        file_trouble: false,
        data_dir: cache.clone(),
        fetch: None,
        cached_archive: CachedArchive::Unchecked,
        cursor_history,
        state_note: None,
        archive_wait: None,
        release_start: fly_chain_headers::baked_point(net)
            .and_then(|point| fly_chain_headers::checkpoint::check(point.record, net).ok())
            .map(|start| start.height()),
        again_from: None,
        no_state_node_since: None,
        follow: None,
        prefetched: None,
        rolling: None,
        roll_retry: None,
        resume_archive: None,
        roll_after: settings.roll_after.filter(|blocks| *blocks > 0),
        wallet_at: None,
        body_turn: false,
        blocks_note: None,
        archive_storage_error: false,
        maturity_failure: None,
        blocks_retry: None,
        rotation_note: None,
        old: Old::for_profile(&cache),
        history_kernels: kernel_history::HistoryKernels::new(&cache),
        old_since: None,
        // with Tor switched off the direct way is the only one, and the user chose it
        outbox: Outbox::with_tor(settings.direct_post, settings.tor_off),
        tor_off,
        route: settings.route,
        route_fixed: settings.route_fixed,
        trail: Trail::default(),
        watch,
        waiting_segments,
        events: events.clone(),
        accept: Accept::open(settings.tips, &cache),
        history: History::default(),
    };
    // the starting point and its files are open: from here the node talks to the network
    node.stages.point_opened(Instant::now());
    node.gpu_point.advance(&node.chain, clock_ms() / 1000);
    node.refresh_waypoint();
    node.publish(&view);
    // What earlier runs left - the state, the blocks - is taken up before
    // any node is looked for. Applying the blocks again can take a minute,
    // and this thread does nothing else meanwhile: a node connected during
    // that time would hear nothing from here and go away.
    let now = Instant::now();
    node.tend_state(now);
    node.tend_blocks(now);
    node.publish(&view);
    node.discover(Instant::now());
    let mut last_round = now;
    let mut last_service = Instant::now();
    let mut rotation_retry: Option<(Instant, Duration)> = None;
    let mut challenge_retry: Option<(Instant, Duration)> = None;
    while !stop.load(Ordering::Relaxed) {
        let wait = if challenge_retry.is_some() {
            TICK
        } else {
            next_housekeeping_wait(last_round, Instant::now(), node.links.iter().filter_map(|link| link.last_bulk))
        };
        let received = inbox.recv_timeout(wait);
        let service_at = Instant::now();
        if let Some(pending) = node.asked.as_mut() {
            pending.restart_after_pause(last_service, service_at);
        }
        last_service = service_at;
        match received {
            Ok(event) => node.handle(event, &view),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // whatever else is waiting, before the next round of housekeeping
        for _ in 0..64 {
            if node.recovery.is_some() || node.switched_from.is_some() {
                break;
            }
            let Ok(event) = inbox.try_recv() else { break };
            node.handle(event, &view);
        }
        node.tend_switch(Instant::now());
        let switched = node.switched_from.take();
        if std::mem::take(&mut node.retry_transfer) {
            if let Some(history) = autonomous.as_mut() {
                let _ = history.retry_transfer(events.clone(), &node.transfer_view);
            }
        }
        if let Some(store) = autonomous.as_ref() {
            let challenge_source = if store.still_on(&node.chain) {
                node.recovery
            } else {
                let source = switched.or(node.recovery).or_else(|| node.links.first().map(|l| (l.addr, node.our_work())));
                if source.is_none() {
                    *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
                        failed: Some("local checkpoint requires branch verification".into()),
                        ..View::default()
                    };
                    break;
                }
                source
            };
            if let Some((from, previous_work)) = challenge_source {
                node.recovery = challenge_source;
                if challenge_retry.is_some_and(|(next, _)| Instant::now() < next) {
                    continue;
                }
                if node.cursor_history.before_switch(&node.data_dir, &node.chain, node.follow.as_ref(), 0, 0).is_err() {
                    let delay = challenge_retry.map_or(RETRY_FIRST, |(_, wait)| wait.saturating_mul(2).min(RETRY_MAX));
                    let now = Instant::now();
                    challenge_retry = Some((later(now, delay), delay));
                    last_round = now;
                    node.file_trouble = true;
                    node.publish(&view);
                    continue;
                }
                *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
                    point: crate::PointKind::Genesis,
                    problem: Some("checking a competing branch from genesis".into()),
                    ..View::default()
                };
                drop(node.sender.take());
                let challenge = store.challenge(previous_work);
                for link in &node.links {
                    link.peer.stop("checking a competing branch");
                }
                return match challenge {
                    Ok(()) => Some(from),
                    Err(e) => {
                        view.lock().unwrap_or_else(|p| p.into_inner()).failed =
                            Some(format!("could not start branch verification: {e}"));
                        None
                    }
                };
            }
        }
        last_round = Instant::now();
        node.keep_house(last_round);
        if let Some(store) = autonomous.as_mut().filter(|_| !node.chain.switch_pending()
            && matches!(node.cached_archive, CachedArchive::Checked | CachedArchive::OtherBranch)
            && rotation_retry.is_none_or(|(next, _)| last_round >= next)) {
            let applied = node.follow.as_ref().map(|follow| follow.header().height)
                .or_else(|| node.fetch.as_ref().map(|fetch| fetch.header().height));
            match store.advance(&mut node.chain, applied) {
                Ok(()) => {
                    rotation_retry = None;
                    node.rotation_note = None;
                }
                Err(error) if matches!(error.kind(), std::io::ErrorKind::InvalidData | std::io::ErrorKind::InvalidInput) => {
                    *view.lock().unwrap_or_else(|p| p.into_inner()) = View {
                        failed: Some(format!("local checkpoint cannot be advanced: {error}")),
                        ..View::default()
                    };
                    break;
                }
                Err(error) => {
                    let delay = rotation_retry.map_or(RETRY_FIRST, |(_, wait)| wait.saturating_mul(2).min(RETRY_MAX));
                    rotation_retry = Some((later(Instant::now(), delay), delay));
                    node.rotation_note = Some(format!("local checkpoint rotation will retry ({})", error.kind()));
                }
            }
        }
        node.publish(&view);
    }
    drop(node.sender.take());
    for link in &node.links {
        link.peer.stop("shutting down");
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn an_active_receipt_skips_the_sampled_check() {
        use crate::PointKind::*;
        // the GSHP1 check must not run where the receipt or a stronger source covers the start
        let ran = std::cell::Cell::new(false);
        let never = || { ran.set(true); None };
        assert_eq!(past_for(Release, false, true, never), Some(HISTORY_RECEIPT_GATED));
        assert_eq!(past_for(ReleaseAfterRetirement, false, true, never), Some(HISTORY_RECEIPT_GATED));
        // stronger sources still win
        assert_eq!(past_for(Genesis, true, true, never), Some("history: sequentially verified from network genesis"));
        assert!(!ran.get(), "GSHP1 was checked");
        // without an active anchor the old path is kept
        assert_eq!(past_for(Release, false, false, || Some(HISTORY_SAMPLED)), Some(HISTORY_SAMPLED));
        assert_eq!(past_for(Own, false, true, || Some(HISTORY_SAMPLED)), Some(HISTORY_SAMPLED));
    }

    #[test]
    fn pending_headers_keep_a_fresh_deadline_after_a_program_pause() {
        let sent = Instant::now();
        let woke = sent + crate::schedule::PAUSE + REQUEST_TIMEOUT;
        let mut request = Pending { addr: SocketAddr::from(([127, 0, 0, 1], 1)), at: sent, last: sent, got: 0, progress: false };
        assert_eq!(request.verdict(woke), Verdict::Silent);
        request.restart_after_pause(sent, woke);
        assert_eq!(request.verdict(woke), Verdict::Wait);
        assert_eq!(request.verdict(woke + REQUEST_TIMEOUT + Duration::from_millis(1)), Verdict::Silent);
    }

    #[test]
    fn housekeeping_wakes_for_the_next_quota_and_never_spins_on_a_spent_deadline() {
        let sent = Instant::now();
        let deadline = sent + REQUEST_GAP;
        let early = deadline - Duration::from_millis(2);
        assert_eq!(next_housekeeping_wait(sent, early, std::iter::once(sent)), Duration::from_millis(2));
        assert_eq!(next_housekeeping_wait(early, deadline, std::iter::once(sent)), Duration::ZERO);
        assert_eq!(next_housekeeping_wait(deadline, deadline, std::iter::once(sent)), TICK);
        assert_eq!(next_housekeeping_wait(sent, sent, std::iter::empty()), TICK);
        assert_eq!(next_housekeeping_wait(sent, sent, std::iter::once(sent)), TICK);
    }

    #[test]
    fn offline_discovery_retries_without_restarting_or_overlapping_lookups() {
        let now = Instant::now();
        let names = vec!["seed-a.example".to_owned(), "seed-b.example".to_owned()];
        let mut discovery = Names::new(names.clone(), Some(3414), now);
        let origin = discovery.origin.clone();
        let mut candidates = Vec::new();
        let addr = "127.0.0.1:3414".parse().unwrap();
        discovery.lookup_if_needed(now, false, |batch, port, _| {
            assert_eq!(batch, names);
            assert_eq!(port, Some(3414));
            true
        });
        // Neither name resolved. Even if the resolver runs slowly, it
        // finishes the first batch before another is allowed to start.
        discovery.answered(&origin, Vec::new(), &mut candidates, now);
        let later = now + RETRY_MAX;
        discovery.lookup_if_needed(later, false, |_, _, _| unreachable!());
        discovery.answered(&origin, Vec::new(), &mut candidates, later);
        assert!(candidates.is_empty());
        discovery.lookup_if_needed(later, false, |_, _, _| unreachable!());
        let retry = later + RETRY_FIRST;
        discovery.lookup_if_needed(retry, false, |batch, _, _| {
            assert_eq!(batch, names);
            true
        });
        assert_eq!(discovery.pending, 2);
        discovery.answered(&Arc::new(()), vec![addr], &mut candidates, retry);
        assert!(candidates.is_empty(), "discard a late lookup from a previous chain generation");
        assert_eq!(discovery.pending, 2);
        discovery.answered(&origin, vec![addr], &mut candidates, retry);
        discovery.answered(&origin, vec![addr], &mut candidates, retry);
        assert!(matches!(candidates.as_slice(), [c] if c.addr == addr && c.state == Try::Idle && c.next_try == retry));
        // The second batch produced a connection. Healthy sync does not
        // poll DNS again after the retry interval.
        discovery.lookup_if_needed(retry + RETRY_MAX, true, |_, _, _| unreachable!());
        assert_eq!(discovery.pending, 0);
    }

    #[test]
    fn a_published_views_clock_expires_even_if_the_worker_has_not_republished() {
        use fly_chain_tips::time::{Time, KEPT_FOR};
        let at = Instant::now();
        let ms = 1_000_000;
        let view = View {
            selected: true,
            clock: Some(Time { low_ms: ms, high_ms: ms, at }),
            ..View::default()
        };
        assert!(view.selection_at(at, ms).0);
        let later = KEPT_FOR + Duration::from_secs(1);
        let clock = ms + u64::try_from(later.as_millis()).unwrap();
        assert_eq!(view.selection_at(at + later, clock), (false, None));
        assert_eq!(view.selection_at(at, ms + 3_600_000), (false, None));
    }

    /// An answer comes in pieces, and the pieces do not say which is the
    /// last. It is over when it is as long as an answer can be, or when a
    /// shorter one has stopped coming - not at its first piece, which would
    /// send a second request while the first is still being answered.
    #[test]
    fn an_answer_is_over_when_it_is_full_or_has_stopped() {
        let t0 = Instant::now();
        let mut p = Pending {
            addr: "127.0.0.1:1".parse().unwrap(),
            at: t0,
            last: t0,
            got: 0,
            progress: false,
        };
        assert_eq!(p.verdict(t0), Verdict::Wait);
        assert_eq!(p.verdict(t0 + REQUEST_TIMEOUT), Verdict::Wait);
        assert_eq!(p.verdict(t0 + REQUEST_TIMEOUT + Duration::from_millis(1)), Verdict::Silent);
        // the first piece of thirty-two headers
        p.got = 32;
        p.last = t0 + Duration::from_secs(1);
        assert_eq!(p.verdict(p.last), Verdict::Wait, "more may be on the way");
        assert_eq!(p.verdict(p.last + REPLY_IDLE - Duration::from_millis(1)), Verdict::Wait);
        assert_eq!(p.verdict(p.last + REPLY_IDLE), Verdict::Done);
        assert_eq!(p.verdict(t0 + REQUEST_TIMEOUT * 2), Verdict::Done, "an answer that began is not 'no answer'");
        p.got = MAX_BATCH - 1;
        assert_eq!(p.verdict(p.last), Verdict::Wait);
        p.got = MAX_BATCH;
        assert_eq!(p.verdict(p.last), Verdict::Full, "no need to wait: there is more to ask for");
    }
}
