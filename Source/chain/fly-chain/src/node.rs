//! A single thread owns the header chain and schedules peer requests.
//!
//! Claimed work guides requests. Only verified headers count towards chain
//! work. Invalid headers or state inconsistent with a verified header
//! disqualify the peer for this run.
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

mod book;
mod header_claim;
mod bulk_discovery;
mod onion_peers;
#[cfg(any(target_os = "android", test))]
mod network_return;
mod gszkr;
mod historical_runs;
mod kernel_history;
mod native_history;
mod range_history;
mod compact_transfer;
mod kernel_basis;
mod checkpoints;
mod gpu_archive;
mod cursor_history;
mod rolling;
mod zerorisk;
mod peers;
mod peer_panel;
mod peer_survey;
mod handle;
mod startup;
mod archive;
mod blocks;
pub(crate) mod donors;
mod tend;
mod parallel_dns;
mod report;
pub(crate) use checkpoints::WaypointState;

fn invalid_data() -> std::io::Error {
    std::io::ErrorKind::InvalidData.into()
}

/// Peers kept connected.
pub const TARGET_PEERS: usize = 3;
/// Peers kept connected while there is much to fetch: the state, a long
/// run of blocks, the old outputs. A node is asked no faster for it -
/// there are more nodes to ask.
pub const BULK_PEERS: usize = 8;
/// Target while catching up a long range of bodies. Archive transfers
/// and old-output searches still use BULK_PEERS on all platforms.
pub const BLOCK_PEERS: usize = 12;
/// Most addresses remembered from names and arguments.
pub(crate) const MAX_CANDIDATES: usize = 64;
const BACKUP_AFTER: Duration = Duration::from_secs(2);
// A second locator is cheap. Keep the longer body and archive timeouts.
const HEADER_BACKUP_AFTER: Duration = Duration::from_millis(800);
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
const DNS_ROUND: Duration = Duration::from_secs(30);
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
    /// Measured sync stages for the session log.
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
    /// An API-backed decision has no peer deadline. A peer-backed snapshot
    /// must expire even when the publisher stalls on disk I/O.
    pub(crate) peer_deadline: Option<Instant>,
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
        let fresh = self.peer_deadline.is_none_or(|end| now < end);
        (self.selected && fresh && !self.waypoint.conflict() && seconds.is_some(), seconds)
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
    onion: Option<String>,
    bulk_only: bool,
    addr: SocketAddr,
    state: Try,
    next_try: Instant,
    next_fork_probe: Instant,
    // A fresh socket must not erase a previous unanswered higher tip.
    claim: header_claim::Claim,
    wait: Duration,
    dropped: bool,
    last_named: Instant,
    // Persist only the last DNS/configured-source observation, never a
    // heartbeat from the cached address itself.
    named_unix: u64,
    dialing_since: Option<Instant>,
}

impl Candidate {
    fn new(addr: SocketAddr, bulk_only: bool, now: Instant) -> Self {
        Self {
            onion: None, addr, bulk_only, state: Try::Idle, next_try: now, next_fork_probe: now,
            claim: Default::default(), wait: RETRY_FIRST, dropped: false, last_named: now,
            named_unix: unix_now(), dialing_since: None,
        }
    }
}

/// DNS runs outside the chain thread. Keep its input until shutdown so a
/// computer that started without a network can discover peers later.
struct Names {
    names: Vec<String>,
    port: Option<u16>,
    origin: Arc<()>,
    // A DNS round may be superseded without invalidating live peer sessions.
    dns_origin: Arc<()>,
    operator_answers: Vec<SocketAddr>,
    early_list_sent: bool,
    check_networks_at: Instant,
    refresh_due: bool,
    pending: usize,
    retry_at: Instant,
    delay: Duration,
}

impl Names {
    fn new(names: Vec<String>, port: Option<u16>, now: Instant) -> Self {
        let origin = Arc::new(());
        Self {
            names, port, dns_origin: origin.clone(), origin, refresh_due: true, check_networks_at: now,
            operator_answers: Vec::new(), early_list_sent: false,
            pending: 0, retry_at: now, delay: RETRY_FIRST,
        }
    }

    fn lookup_if_needed(&mut self, now: Instant, connected: bool, start: impl FnOnce(Vec<String>, Option<u16>, Arc<()>) -> bool) {
        // Native resolution cannot be cancelled. Expire the generation,
        // not its worker slots. A late answer must not fill the new pool.
        if self.pending != 0 && now >= self.retry_at {
            self.dns_origin = Arc::new(());
            self.pending = 0;
        }
        // Even a full cache needs one fresh lookup on each network.
        if connected && !self.refresh_due {
            self.delay = RETRY_FIRST;
            return;
        }
        if self.pending != 0 || self.names.is_empty() || now < self.retry_at {
            return;
        }
        self.dns_origin = Arc::new(());
        self.operator_answers.clear();
        if start(self.names.clone(), self.port, self.dns_origin.clone()) {
            self.refresh_due = false;
            self.pending = self.names.len();
            self.retry_at = later(now, DNS_ROUND);
        } else {
            self.back_off(now);
        }
    }

    fn answered(&mut self, origin: &Arc<()>, addrs: Vec<SocketAddr>, candidates: &mut Vec<Candidate>, now: Instant) {
        if !Arc::ptr_eq(&self.dns_origin, origin) {
            return;
        }
        for addr in addrs {
            if addr.ip().is_unspecified() { continue; }
            if let Some(known) = candidates.iter_mut().find(|c| c.addr == addr) {
                // A DNS result cannot override a rejection, or promote an
                // established or pending data-only connection.
                if known.dropped { continue; }
                known.last_named = now;
                known.named_unix = unix_now();
                if !known.bulk_only || known.state != Try::Idle { continue; }
            }
            if candidates.iter().filter(|c| !c.bulk_only).count() >= MAX_CANDIDATES {
                // Only replace old, unsuccessful addresses. Retain rejection
                // records, new untried addresses and all in-flight work.
                let stale = candidates.iter().enumerate()
                    .filter(|(_, c)| !c.bulk_only && !c.dropped && c.state == Try::Idle && c.wait > RETRY_FIRST
                        && !c.claim.retained(now))
                    .min_by_key(|(_, c)| c.last_named);
                let Some((index, _)) = stale else { continue };
                candidates.remove(index);
            }
            if let Some(candidate) = candidates.iter_mut().find(|c| c.addr == addr) {
                candidate.bulk_only = false;
            } else {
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
    survey_lane: peer_survey::HeaderLane,
    header_batch: Option<(Instant, Duration)>,
    bulk_only: bool,
    meter: peer_panel::Meter,
    discovery_ticket: Arc<AtomicBool>,
    addresses_after: Option<Instant>,
    last_bulk: Option<Instant>,
    addr: SocketAddr,
    peer: Arc<Peer>,
    work: u64,
    height: u64,
    last_ping: Instant,
    /// When the node last answered on this connection (`adapter::heard_clock`).
    heard: Arc<AtomicU64>,
    header_gap: Arc<AtomicBool>,
    detached: u32,
    /// Not asked before this moment.
    rest_until: Instant,
    /// Answers in a row that added nothing to the chain.
    fruitless: u32,
    /// Highest verified competing header on this link since the last advance.
    side_height: u64,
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
    /// One backup per locator, even if the backup disconnects.
    hedged: bool,
    /// A concurrent answer already advanced the chain.
    superseded: bool,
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

fn headers_due(pending: &[Pending], now: Instant) -> bool {
    match pending {
        [] => true,
        [p] => {
            let advanced = if p.progress { p.last } else { p.at };
            p.superseded || (!p.hedged && now.saturating_duration_since(advanced) >= HEADER_BACKUP_AFTER)
        }
        _ => false,
    }
}

impl Pending {
    fn restart_after_pause(&mut self, last_service: Instant, now: Instant) {
        if now.saturating_duration_since(last_service) > crate::schedule::PAUSE {
            self.at = now;
            self.last = now;
        }
    }

    fn received(&mut self, count: usize, advanced: bool, now: Instant) {
        self.got = self.got.saturating_add(count);
        // Once verified headers start arriving, duplicates must not renew
        // the idle timer on their own.
        if !self.progress || advanced {
            self.last = now;
        }
        self.progress |= advanced;
    }

    fn verdict(&self, now: Instant) -> Verdict {
        if self.got >= MAX_BATCH {
            Verdict::Full
        } else if self.got > 0 {
            // A stream of duplicates must not keep a request alive indefinitely.
            if now.saturating_duration_since(self.last) >= REPLY_IDLE
                || (!self.progress && now.saturating_duration_since(self.at) > REQUEST_TIMEOUT)
            {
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
    // One reference per live dial worker, even if its list entry was removed.
    onion_dials: Arc<()>,
    peer_swap: peer_panel::Swap,
    points: gszkr::Session,
    opened_headers: fly_chain_headers::chain::Opened,
    gpu_point: zerorisk::GpuPoint,
    kernel_stage: kernel_basis::StageLog,
    phases: phases::Phases,
    stages: stages::Stages,
    /// Same view read by the wallet status port, including between event batches.
    published: SharedView,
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
    book: book::Book,
    idle_discovery_at: Instant,
    links: Vec<Link>,
    asked: Vec<Pending>,
    transfer_run: Option<historical_runs::TransferRun>,
    overlap: historical_runs::Overlap,
    history_rates: crate::bootstrap::peers::Rates,
    retry_transfer: bool,
    discovery: Names,
    peer_survey: peer_survey::Survey,
    bulk_discovery_at: Option<Instant>,
    extra_dial_after: Instant,
    #[cfg(target_os = "android")]
    network: network_return::NetworkReturn,
    last_failure: Option<String>,
    last_failed_addr: Option<SocketAddr>,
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
    ranges: range_history::Ranges,
    compact: compact_transfer::Session,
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
    independent: crate::independent::Clock,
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

fn seed_names(net: Net, peers: &[String]) -> (Vec<String>, Option<u16>) {
    let (seeds, port): (&[&str], Option<u16>) = match net {
        Net::Main => (MAIN_SEEDS, Some(grin_p2p::types::MAINNET_PEER_PORT)),
        Net::Test => (TEST_SEEDS, Some(grin_p2p::types::TESTNET_PEER_PORT)),
        Net::Automated => (&[], None),
    };
    let names: Vec<String> = if peers.is_empty() { seeds.iter().map(|s| (*s).to_string()).collect() } else { peers.to_vec() };
    (names, port)
}

fn challenge_peers(net: Net, peers: &[String], from: SocketAddr) -> Vec<String> {
    let (mut names, _) = seed_names(net, peers);
    names.retain(|name| name.parse::<SocketAddr>().ok() != Some(from));
    names.insert(0, from.to_string());
    names
}

pub(crate) fn addresses_on(net: Net, peers: &[String], route: &crate::net::Route) -> Vec<SocketAddr> {
    let (names, port) = seed_names(net, peers);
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

#[derive(Default)]
struct StartMode {
    automatic: bool,
    ordinary: bool,
}

enum Restart {
    Challenge(SocketAddr),
    EarlierHeaders,
}

impl Node {
    fn restart_candidates(&mut self) -> Vec<Candidate> {
        self.candidates.retain_mut(|c| {
            if c.onion.is_some() {
                c.dialing_since = None;
                c.state = Try::Idle;
                return true;
            }
            c.dropped
        });
        std::mem::take(&mut self.candidates)
    }
}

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
    let configured = settings.peers.clone();
    let mut mode = StartMode { automatic: configured.is_empty(), ordinary: false };
    // Owner-configured onion peers can supply data, never votes.
    let mut retired = onion_peers::initial(&configured, settings.net, settings.route.is_tor());
    while !stop.load(Ordering::Relaxed) {
        let Some((reason, exclusions, tor_off)) = run_generation(
            settings.clone(), view.clone(), stop.clone(), events.clone(), &inbox,
            retired, &mode,
            #[cfg(test)]
            None,
        ) else {
            return;
        };
        match reason {
            // Prefer the challenger but preserve names across DNS outages.
            Restart::Challenge(peer) => settings.peers = challenge_peers(settings.net, &configured, peer),
            Restart::EarlierHeaders => mode.ordinary = true,
        }
        settings.tor_off = tor_off;
        retired = exclusions;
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
        Ok(Event::PeerPanel { reply, .. }) => {
            let _ = reply.try_send(Err(crate::feed::POINT_BUSY.into()));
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
    retired: Vec<Candidate>,
    mode: &StartMode,
    #[cfg(test)] inspect: Option<&mut dyn FnMut(&mut Node)>,
) -> Option<(Restart, Vec<Candidate>, bool)> {
    let automatic = mode.automatic;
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
        let excluded = retired.iter().filter(|c| c.onion.is_none()).map(|c| c.addr).collect::<std::collections::BTreeSet<_>>();
        let route = settings.route.clone();
        let (worker_view, cancel) = (view.clone(), stop.clone());
        let (result, completed) = std::sync::mpsc::sync_channel(1);
        let worker = thread::Builder::new().name("fly-chain-genesis".into()).spawn(move || {
            net.enter();
            let _ = result.send(crate::bootstrap::prepare(net, &dir, &peers, &route, &worker_view, &cancel, excluded));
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
    let built_in = settings.point.built_in();
    let selection = if mode.ordinary && built_in {
        Ok(directory.clone())
    } else {
        gpu_archive::startup(&mut settings, &gpu_point)
    };
    let header_dir = match selection {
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
    let (names, default_port) = seed_names(net, &settings.peers);
    let handshake = Arc::new(crate::handshake(genesis));
    let tor_off = Arc::new(AtomicBool::new(settings.tor_off));
    let book = book::Book::open_scope(
        &cache, net, settings.route.is_tor(), &names,
        automatic || (cfg!(feature = "test-net") && net == Net::Automated),
        Instant::now(),
    );
    let mut retired = retired;
    book.warm(&mut retired, Instant::now());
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
                    crate::send::Dial::of(net, settings.data_dir.clone(), settings.tor_bridges.clone(), false)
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
        onion_dials: Arc::new(()),
        peer_swap: Default::default(),
        points: gszkr::Session::new(&cache, net),
        opened_headers: opened,
        gpu_point,
        kernel_stage: kernel_basis::StageLog::default(),
        phases: phases::Phases::new(phase_start),
        stages: stages::Stages::new(phase_start),
        published: Arc::clone(&view),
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
        candidates: retired,
        book,
        idle_discovery_at: later(Instant::now(), Duration::from_secs(3)),
        links: Vec::new(),
        asked: Vec::with_capacity(2),
        transfer_run: None,
        overlap: historical_runs::Overlap::default(),
        history_rates: crate::bootstrap::peers::Rates::default(),
        retry_transfer: false,
        discovery,
        peer_survey: peer_survey::Survey::default(),
        bulk_discovery_at: None,
        extra_dial_after: Instant::now(),
        #[cfg(target_os = "android")]
        network: network_return::NetworkReturn::new(Instant::now()),
        last_failure: None,
        last_failed_addr: None,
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
        ranges: range_history::Ranges::for_node(&cache, net),
        compact: compact_transfer::Session::new(&cache),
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
        independent: crate::independent::Clock::default(),
        accept: Accept::open(settings.tips, &cache),
        history: History::default(),
    };
    // the starting point and its files are open: from here the node talks to the network
    node.stages.point_opened(Instant::now());
    node.gpu_point.advance(&node.chain, clock_ms() / 1000);
    node.refresh_waypoint();
    node.publish();
    // Only an automatic direct wallet may reconnect while we replay.
    let online_start = matches!(net, Net::Main | Net::Test);
    #[cfg(test)]
    let online_start = online_start && inspect.is_none();
    let early_dns = automatic && online_start;
    let early_direct = early_dns && node.route_fixed && !mode.ordinary
        && settings.peers.is_empty() && matches!(node.route, crate::net::Route::Native);
    if early_dns && !stop.load(Ordering::Relaxed) {
        node.discover(Instant::now());
        if early_direct {
            let tip = node.chain.tip();
            node.tip.work.store(tip.total_work, Ordering::Relaxed);
            node.tip.height.store(tip.height, Ordering::Relaxed);
            for addr in node.book.restart_dials(&node.candidates, &node.route, Instant::now()) {
                if stop.load(Ordering::Relaxed) { return None; }
                node.connect(addr);
            }
        }
    }
    if online_start && !stop.load(Ordering::Relaxed) {
        node.independent.prefetch(&node.route, Instant::now());
    }
    let now = Instant::now();
    let mut startup = startup::Replay::new(inbox, &stop);
    node.tend_state(now, early_direct.then_some(&mut startup));
    let archive_done = Instant::now();
    node.tend_blocks(archive_done);
    node.stages.local_replay(now, archive_done, Instant::now());
    node.publish();
    #[cfg(test)]
    if let Some(inspect) = inspect {
        // Offline acceptance ends before peer discovery or outbound dials.
        inspect(&mut node);
        return None;
    }
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    // Early dials can queue replies during replay. Measure pauses from here,
    // retaining the original Android network-change marker.
    node.house_kept = crate::adapter::heard_clock();
    // DNS answers queued during replay compete for the remaining slots.
    // Do not wait for DNS on a cache hit or defer manual targets by a tick.
    let mut first_pass = true;
    let mut last_round = now;
    let mut last_service = Instant::now();
    let mut rotation_retry: Option<(Instant, Duration)> = None;
    let mut challenge_retry: Option<(Instant, Duration)> = None;
    let mut maturity_retry = gpu_archive::MaturityRetry::default();
    let release_seed = built_in && !mode.ordinary && node.point == crate::PointKind::ZeroRisk
        && node.chain.start().height() == zerorisk::HEIGHT && node.gpu_point.release_basis(&directory);
    while !stop.load(Ordering::Relaxed) {
        let wait = if std::mem::take(&mut first_pass) {
            Duration::ZERO
        } else if challenge_retry.is_some() {
            TICK
        } else if node.follow.as_mut().is_some_and(|f| f.take_sum_continuation()) {
            // Still service inbound events and cancellation between sum batches.
            Duration::ZERO
        } else {
            next_housekeeping_wait(last_round, Instant::now(), node.links.iter().filter_map(|link| link.last_bulk))
        };
        let received = startup.pending.take().map_or_else(|| inbox.recv_timeout(wait), Ok);
        let service_at = Instant::now();
        for pending in &mut node.asked {
            pending.restart_after_pause(last_service, service_at);
        }
        last_service = service_at;
        match received {
            Ok(event) => node.handle(event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // whatever else is waiting, before the next round of housekeeping
        for _ in 0..64 {
            if node.recovery.is_some() || node.switched_from.is_some() {
                break;
            }
            let Ok(event) = inbox.try_recv() else { break };
            node.handle(event);
        }
        let retry_at = Instant::now();
        if node.switch_retry.is_some() {
            node.update_headers(|node| node.tend_switch(retry_at));
        }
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
                // This socket becomes an explicit seed in challenge_peers.
                // A data-only link must never inherit that authority.
                let source = switched.or(node.recovery)
                    .or_else(|| node.control_links().next().map(|l| (l.addr, node.our_work())));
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
                    node.publish();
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
                    Ok(()) => Some((Restart::Challenge(from), node.restart_candidates(), node.tor_off.load(Ordering::Relaxed))),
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
        if release_seed && maturity_retry.needed(&node, last_round) {
            // Start over with the original release record. Keep ZeroRisk
            // mandatory and its selected header generation untouched.
            node.invalidate_published_basis();
            drop(node.sender.take());
            for link in &node.links {
                link.peer.stop("collecting earlier maturity headers");
            }
            return Some((Restart::EarlierHeaders, node.restart_candidates(), node.tor_off.load(Ordering::Relaxed)));
        }
        if let Some(store) = autonomous.as_mut().filter(|_| !node.chain.switch_pending()
            && node.gpu_point.ready_for(&node.chain)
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
        node.publish();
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
    fn fresh_dns_replaces_only_a_stale_idle_peer_in_a_full_pool() {
        let now = Instant::now();
        let mut discovery = Names::new(vec![], Some(3414), now);
        let origin = discovery.origin.clone();
        let peer = |port| SocketAddr::from(([127, 0, 0, 1], port));
        let mut pool = Vec::new();
        for port in 1..=u16::try_from(MAX_CANDIDATES).unwrap() {
            let mut candidate = Candidate::new(peer(port), false, now);
            match port {
                1 => candidate.dropped = true,
                2 => candidate.state = Try::Pending,
                3 => candidate.state = Try::Connected,
                _ => {}
            }
            if port <= 5 { candidate.wait = RETRY_FIRST.saturating_mul(2); }
            pool.push(candidate);
        }
        let mut retired = Candidate::new(peer(201), true, now);
        retired.dropped = true;
        pool.push(retired);
        discovery.answered(&origin, vec![peer(1), peer(201), peer(4), peer(200)], &mut pool, later(now, RETRY_FIRST));
        assert_eq!(pool.iter().filter(|c| !c.bulk_only).count(), MAX_CANDIDATES);
        assert!(pool.iter().any(|c| c.addr == peer(1) && c.dropped));
        assert!(pool.iter().any(|c| c.addr == peer(201) && c.dropped && c.bulk_only));
        assert!(pool.iter().any(|c| c.addr == peer(2) && c.state == Try::Pending));
        assert!(pool.iter().any(|c| c.addr == peer(3) && c.state == Try::Connected));
        assert!(pool.iter().any(|c| c.addr == peer(4)));
        assert!(!pool.iter().any(|c| c.addr == peer(5)));
        assert!(pool.iter().any(|c| c.addr == peer(200) && !c.dropped && c.next_try > now));
    }

    #[test]
    fn branch_challenge_keeps_seed_names_even_when_dns_is_offline() {
        let challenger = SocketAddr::from(([127, 0, 0, 1], 9001));
        let custom = vec!["node.example:9002".to_owned(), challenger.to_string()];
        assert_eq!(challenge_peers(Net::Main, &custom, challenger), [challenger.to_string(), custom.first().unwrap().clone()]);
        for (net, seeds) in [(Net::Main, MAIN_SEEDS), (Net::Test, TEST_SEEDS)] {
            let names = challenge_peers(net, &[], challenger);
            assert_eq!(names.first(), Some(&challenger.to_string()));
            assert!(names.iter().skip(1).map(String::as_str).eq(seeds.iter().copied()));
        }
    }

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
    fn header_backup_uses_last_progress_and_only_one_other_peer() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut p = Pending {
            addr: SocketAddr::from(([127, 0, 0, 1], 1)), at: t, last: t, got: 0,
            progress: false, hedged: false, superseded: false,
        };
        p.received(2, false, at(650));
        assert!(!headers_due(&[p], at(700)));
        assert!(headers_due(&[p], at(800)));
        p.received(32, true, at(810));
        p.received(32, false, at(1400));
        assert!(!headers_due(&[p], at(1500)));
        assert!(headers_due(&[p], at(1610)));
        p.hedged = true;
        assert!(!headers_due(&[p], at(1800)));
        p.superseded = true;
        assert!(!headers_due(&[p, p], at(1800)));
        assert!(headers_due(&[p], at(1800)));
    }

    #[test]
    fn pending_headers_keep_a_fresh_deadline_after_a_program_pause() {
        let sent = Instant::now();
        let woke = sent + crate::schedule::PAUSE + REQUEST_TIMEOUT;
        let mut request = Pending { addr: SocketAddr::from(([127, 0, 0, 1], 1)), at: sent, last: sent, got: 0, progress: false, hedged: false, superseded: false };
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
        let mut candidates = Vec::new();
        let addr = "127.0.0.1:3414".parse().unwrap();
        discovery.lookup_if_needed(now, false, |batch, port, _| {
            assert_eq!(batch, names);
            assert_eq!(port, Some(3414));
            true
        });
        // A slow round is not duplicated while its budget remains.
        let origin = discovery.dns_origin.clone();
        discovery.answered(&origin, Vec::new(), &mut candidates, now);
        let later = now + DNS_ROUND - Duration::from_millis(1);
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
        discovery.answered(&origin, vec![addr], &mut candidates, retry);
        assert!(candidates.is_empty(), "discard a late lookup from a previous round");
        assert_eq!(discovery.pending, 2);
        let origin = discovery.dns_origin.clone();
        discovery.answered(&origin, vec![addr], &mut candidates, retry);
        discovery.answered(&origin, vec![addr], &mut candidates, retry);
        assert!(matches!(candidates.as_slice(), [c] if c.addr == addr && c.state == Try::Idle && c.next_try == retry));
        // The second batch produced a connection. Healthy sync does not
        // poll DNS again after the retry interval.
        discovery.lookup_if_needed(retry + RETRY_MAX, true, |_, _, _| unreachable!());
        assert_eq!(discovery.pending, 0);
    }

    #[test]
    fn stalled_resolver_cannot_block_other_names_or_refresh_after_expiry() {
        let now = Instant::now();
        let mut names = Names::new(vec!["one".into(), "two".into()], Some(3414), now);
        names.lookup_if_needed(now, false, |_, _, _| true);
        let old = names.dns_origin.clone();
        let mut candidates = Vec::new();
        names.answered(&old, vec![], &mut candidates, now);
        let deadline = now + DNS_ROUND;
        names.lookup_if_needed(deadline, false, |_, _, _| true);
        assert_eq!(names.pending, 2);
        let addr = SocketAddr::from(([127, 0, 0, 1], 3414));
        names.answered(&old, vec![addr], &mut candidates, deadline);
        assert!(candidates.is_empty());
        let current = names.dns_origin.clone();
        names.answered(&current, vec![addr], &mut candidates, deadline);
        assert_eq!(candidates.len(), 1);
        assert_eq!(names.pending, 1);
    }

    #[test]
    fn stalled_publisher_cannot_extend_peer_evidence_with_a_valid_clock() {
        use fly_chain_tips::time::Time;
        let at = Instant::now();
        let ms = 1_000_000;
        let end = at + Duration::from_secs(90);
        let mut view = View {
            selected: true,
            clock: Some(Time { low_ms: ms, high_ms: ms, at }),
            peer_deadline: Some(end),
            ..View::default()
        };
        assert!(view.selection_at(at, ms).0);
        let (selected, time) = view.selection_at(end, ms + 90_000);
        assert!(!selected && time.is_some());
        view.peer_deadline = None;
        assert!(view.selection_at(end, ms + 90_000).0);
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
            hedged: false,
            superseded: false,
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
        p.last = t0 + REQUEST_TIMEOUT + Duration::from_millis(1);
        assert_eq!(p.verdict(p.last), Verdict::Done, "duplicates cannot renew the request");
        p.got = 32;
        p.received(32, true, p.last);
        assert_eq!(p.verdict(p.last), Verdict::Wait);
        let idle = p.last + REPLY_IDLE;
        p.received(1, false, idle);
        assert_eq!(p.verdict(idle), Verdict::Done);
        p.got = MAX_BATCH;
        assert_eq!(p.verdict(p.last), Verdict::Full, "no need to wait: there is more to ask for");
    }
}
