//! GrinSight's chain process.
//!
//! Verify headers from the starting point and follow the branch with the
//! most verified work. Check PIBD segments against the archive header, then
//! apply each subsequent block under its verified header. Report applied
//! state and tip selection separately to the wallet.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    missing_docs
)]

pub mod accept;
pub mod adapter;
mod bootstrap;
mod independent;
pub(crate) mod bulk_peers;
pub use bootstrap::check_exported_pair;
pub use bootstrap::{decline_genesis_transfer, genesis_transfer_status};
pub use bootstrap::{pack_checkpoint, pack_profile_checkpoint};
pub use bootstrap::{apply_checkpoint, archive_waypoint, checkpoint_from_other_start, preview_checkpoint, CheckpointInfo, CheckpointKind};
pub mod feed;
mod files;
pub mod follow;
mod greeting;
pub mod net;
pub mod node;
pub mod old;
pub mod post;
/// WebTunnel bridges from the Tor Project's service (`moat-webtunnel`).
pub mod moat_fetch;
/// Fetch the key of a Nostr name through Tor.
pub mod nip05_fetch;
pub mod probe;
mod route_probe;
pub use route_probe::probe_node_checked;
pub mod schedule;
pub mod send;
pub mod state;

use adapter::Event;
use fly_chain_headers::Net;
use node::{Settings, SharedView, View};
use std::sync::mpsc::SyncSender;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Bytes that do not hold what they should, saying why.
pub(crate) fn invalid_because(why: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, why.into())
}

/// Version advertised to peers over Tor. Must match the UI version.
pub const GRINSIGHT_VERSION: &str = "0.6.5T";

/// Only proxied handshakes identify GrinSight to avoid linking a direct IP to a wallet.
pub fn tor_agent() -> String {
    format!("{} GrinSight/{GRINSIGHT_VERSION}", grin_p2p::msg::user_agent())
}

/// Use the standard Grin agent on direct connections.
pub fn handshake(genesis: grin_core::core::hash::Hash) -> grin_p2p::handshake::Handshake {
    grin_p2p::handshake::Handshake::new(genesis, grin_p2p::types::P2PConfig::default()).with_proxied_agent(tor_agent())
}

/// Name of the file a test build reads its starting point from.
pub const TEST_START_FILE: &str = "start.json";
/// Optional test-only counterpart to the origin compiled into a release.
#[cfg(feature = "test-net")]
pub const TEST_ORIGIN_FILE: &str = "start.origin";

/// Name of the obsolete, unmarked starting point file preserved on startup.
pub const OWN_POINT_FILE: &str = "own-point.json";

/// Who vouches for the starting point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PointKind {
    /// No starting point has been selected.
    #[default]
    Unknown,
    /// An unvouched starting point of the automated test chain.
    Development,
    /// Made for this release and named, when it was made, by public
    /// nodes of two operators on different networks: the maker of the
    /// release.
    Release,
    /// Old file points were archived before using the built-in point.
    ReleaseAfterRetirement,
    /// Made and authenticated for this wallet from its verified chain.
    Own,
    /// Reconstructed by local sequential verification beginning at the exact network genesis.
    Genesis,
    /// Reopened a local compact record previously made after autonomous verification.
    LocalGenesis,
    /// Started from the context authenticated by the local recursive receipt.
    ZeroRisk,
}

impl PointKind {
    /// What is said wherever the starting point is mentioned.
    pub fn note(self) -> &'static str {
        match self {
            PointKind::Unknown => "starting point not selected",
            PointKind::Development => "development starting point: nobody vouches for it",
            PointKind::Release => "built-in starting point: vouched for by the program",
            PointKind::ReleaseAfterRetirement => "built-in starting point after old file points were archived",
            PointKind::Genesis => "local starting point: headers checked from network genesis",
            PointKind::LocalGenesis => "locally saved point: headers checked from network genesis",
            PointKind::ZeroRisk => "starting headers verified by the ZeroRisk receipt",
            PointKind::Own => "starting point made by this wallet from its verified chain",
        }
    }
    /// Whether what is selected on top of the point is provisional.
    pub fn provisional(self) -> bool {
        matches!(self, Self::Unknown | Self::Development)
    }
    pub(crate) fn built_in(self) -> bool {
        matches!(self, Self::Release | Self::ReleaseAfterRetirement)
    }
    pub(crate) fn autonomous(self) -> bool {
        matches!(self, Self::Genesis | Self::LocalGenesis)
    }
}

/// The starting point the program goes from, and who vouches for it.
#[derive(Clone, Debug)]
pub struct Point {
    /// The record, for the header chain.
    pub record: Vec<u8>,
    /// Who vouches for it.
    pub kind: PointKind,
}

/// Export a verified starting point with enough history before the archive
/// to check coinbase maturity. The record must pass the startup check.
pub fn point_from(chain: &fly_chain_headers::chain::HeaderChain, made: u64) -> Result<Vec<u8>, String> {
    // Reject a chain whose starting point conflicts with the embedded proof.
    if refused(chain.start()) {
        return Err("no starting point of your own is made from this chain: it began at a point the proof in this program does not reach; clear your own point first".to_string());
    }
    let tip = chain.tip().height;
    let at = node::checkpoint_height(tip);
    let record = match chain.record_at(at, made) {
        Ok(Some(record)) => record,
        Ok(None) => {
            return Err(format!(
                "no new starting point can be made yet: it would be at block {at}, and it has to be at least three above the point this program started from ({}); the tip is {tip}",
                chain.start().height()
            ))
        }
        Err(_) => return Err("the header file cannot be read".to_string()),
    };
    match fly_chain_headers::checkpoint::check(&record, chain.net()) {
        Ok(start) if start.height() == at && !refused(&start) => Ok(record),
        _ => Err("the starting point made does not pass its own check".to_string()),
    }
}

/// A missing proof is distinct from a proof that rejects this start.
#[cfg(feature = "history-proof")]
fn refused(start: &fly_chain_headers::checkpoint::Start) -> bool {
    matches!(fly_chain_headers::proof::history_of(start), fly_chain_headers::proof::History::Refused(_))
}

#[cfg(not(feature = "history-proof"))]
fn refused(_start: &fly_chain_headers::checkpoint::Start) -> bool {
    false
}

#[derive(Clone, Copy)]
enum StartSource {
    Standalone,
    Wallet(Option<[u8; 32]>),
}

fn release_point(net: Net, data_dir: &Path) -> Result<Point, String> {
    use fly_chain_headers::checkpoint;
    let vouched = |record: &[u8], origin: &[u8]| {
        checkpoint::check(record, net).ok().is_some_and(|start| {
            fly_chain_headers::origin::Origin::read(origin).is_some_and(|origin| origin.vouches_for(&start))
        })
    };
    if net != Net::Automated {
        let baked = fly_chain_headers::baked_point(net).ok_or("no starting point for this network")?;
        if !vouched(baked.record, baked.origin) {
            return Err("the built-in starting point does not pass its check".into());
        }
        return Ok(Point { record: baked.record.to_vec(), kind: PointKind::Release });
    }
    #[cfg(feature = "test-net")]
    {
        use std::io::Read;
        let record = std::fs::read(data_dir.join(TEST_START_FILE))
            .map_err(|_| "the test network needs a starting point in the data directory")?;
        if let Ok(file) = std::fs::File::open(data_dir.join(TEST_ORIGIN_FILE)) {
            let limit = u64::try_from(fly_chain_headers::origin::MAX_ORIGIN_LEN).unwrap_or(u64::MAX).saturating_add(1);
            let mut origin = Vec::new();
            if file.take(limit).read_to_end(&mut origin).is_ok() && vouched(&record, &origin) {
                return Ok(Point { record, kind: PointKind::Release });
            }
        }
        Ok(Point { record, kind: PointKind::Development })
    }
    #[cfg(not(feature = "test-net"))]
    {
        let _ = data_dir;
        Err("the network of automated tests is not served by this program".into())
    }
}

fn choose_start(
    net: Net,
    data_dir: &Path,
    source: StartSource,
    honor_genesis: bool,
) -> Result<(Point, Option<PathBuf>), String> {
    if net == Net::Automated && !cfg!(feature = "test-net") {
        return Err("the network of automated tests is not served by this program".into());
    }
    let explicit_genesis = honor_genesis
        && fly_paycore_chain_port::bootstrap::selected(data_dir, net.tag()).map_err(|e| e.to_string())?;
    let own = if explicit_genesis {
        None
    } else {
        let digest = match source { StartSource::Standalone => None, StartSource::Wallet(digest) => digest };
        bootstrap::owned::load(net, data_dir, digest)
            .map_err(|e| format!("the saved starting point could not be opened: {e}"))?
    };
    let genesis = explicit_genesis
        || (honor_genesis && bootstrap::has_autonomous_state(data_dir).map_err(|e| e.to_string())?);
    let mut point = if genesis {
        // Keep the explicit choice. The genesis verifier validates any saved state.
        Point { record: Vec::new(), kind: PointKind::Genesis }
    } else if let Some(record) = own {
        Point { record, kind: PointKind::Own }
    } else {
        release_point(net, data_dir)?
    };
    let retired = bootstrap::owned::retire_legacy(net, data_dir, matches!(source, StartSource::Wallet(_)))
        .map_err(|e| format!("previous starting points could not be archived: {e}"))?;
    if retired.is_some() && point.kind == PointKind::Release {
        point.kind = PointKind::ReleaseAfterRetirement;
    }
    Ok((point, retired))
}

/// Choose the built-in start of a standalone diagnostic, preserving obsolete file starts.
pub fn starting_point(net: Net, data_dir: &Path) -> Result<Point, String> {
    choose_start(net, data_dir, StartSource::Standalone, false).map(|(point, _)| point)
}

/// How the user wants transactions sent.
#[derive(Clone, Debug, Default)]
pub struct Sending {
    /// The user agreed that a transaction Tor fails to send goes out from
    /// this computer's address.
    pub direct_post: bool,
    /// The user switched Tor off (K189).
    pub tor_off: bool,
    /// Tor bridges the user chose, one a line; empty for none.
    pub tor_bridges: String,
    /// The user wants headers, state and blocks fetched through Tor too.
    /// Otherwise a wallet syncs directly and only sends transactions through Tor.
    pub sync_over_tor: bool,
    /// For trials and tests only: collect the state anew once nodes give
    /// theirs out this many blocks above it. None: a week's worth.
    pub roll_after: Option<u64>,
}

/// Start the node on a thread of its own. `genesis` is the genesis hash the
/// caller expects for `net`; a mismatch means caller and program disagree
/// about the chain, and nothing is started.
///
/// Makes `net` the chain type of the whole process: one process, one chain.
pub fn start(
    net: Net,
    genesis: [u8; 32],
    data_dir: PathBuf,
    peers: Vec<String>,
    sending: Sending,
    stop: Arc<AtomicBool>,
) -> Result<(SharedView, SyncSender<Event>, JoinHandle<()>), String> {
    start_with(net, genesis, data_dir, peers, sending, StartSource::Standalone, stop)
}

/// Start with the optional exact digest authenticated by the unlocked wallet
/// host over its private chain pipe. The digest is rechecked against the file.
pub fn start_wallet(
    net: Net,
    genesis: [u8; 32],
    data_dir: PathBuf,
    peers: Vec<String>,
    sending: Sending,
    own_point_digest: Option<[u8; 32]>,
    stop: Arc<AtomicBool>,
) -> Result<(SharedView, SyncSender<Event>, JoinHandle<()>), String> {
    start_with(net, genesis, data_dir, peers, sending, StartSource::Wallet(own_point_digest), stop)
}

fn start_with(
    net: Net,
    genesis: [u8; 32],
    data_dir: PathBuf,
    peers: Vec<String>,
    sending: Sending,
    source: StartSource,
    stop: Arc<AtomicBool>,
) -> Result<(SharedView, SyncSender<Event>, JoinHandle<()>), String> {
    if genesis != net.genesis_hash() {
        return Err("the wallet names another genesis than this program has for that network".to_string());
    }
    let (point, retired_points) = choose_start(net, &data_dir, source, true)?;
    grin_core::global::init_global_chain_type(net.chain_type());
    if grin_core::global::GLOBAL_CHAIN_TYPE.borrow() != net.chain_type() {
        return Err("this process already serves another network".to_string());
    }
    // Grin's peer reader decodes kernels before it calls our adapter.
    grin_core::global::init_global_nrd_enabled(net != Net::Main);
    let fixture = cfg!(feature = "test-net") && net == Net::Automated;
    let route_fixed = matches!(source, StartSource::Wallet(_)) && !fixture;
    let route = match () {
        #[cfg(feature = "test-net")]
        () if fixture => net::Route::Loopback,
        // The routed client extends the default budget for Snowflake.
        () if route_fixed && !sending.tor_off && sending.sync_over_tor => net::Route::tor(
            data_dir.clone(), sending.tor_bridges.clone(), std::time::Duration::from_secs(180),
        ),
        () => net::Route::Native,
    };
    let mut tips = accept::Setup::of(net, &data_dir);
    tips.asker = tips.asker.take().map(|asker| route.asker(asker));
    let view: SharedView = Arc::new(Mutex::new(View::default()));
    let settings = Settings {
        net,
        tips,
        data_dir,
        peers,
        record: point.record,
        point: point.kind,
        retired_points,
        direct_post: !route_fixed && sending.direct_post,
        tor_off: sending.tor_off,
        roll_after: sending.roll_after,
        tor_bridges: sending.tor_bridges,
        route,
        route_fixed,
    };
    let shared = view.clone();
    let (events, inbox) = std::sync::mpsc::sync_channel::<Event>(256);
    let to_node = events.clone();
    let handle = std::thread::Builder::new()
        .name("fly-chain-node".into())
        .spawn(move || node::run(settings, shared, stop, events, inbox))
        .map_err(|_| "the node thread could not be started".to_string())?;
    Ok((view, to_node, handle))
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use fly_paycore_chain_port::bootstrap as choice;
    use std::{fs, io};
    use std::error::Error;

    type ResultOf<T> = Result<T, Box<dyn Error>>;

    fn baked(net: Net) -> ResultOf<&'static [u8]> {
        Ok(fly_chain_headers::baked_point(net).ok_or("missing release point")?.record)
    }

    fn start(net: Net, root: &Path) -> ResultOf<(Point, Option<PathBuf>)> {
        Ok(choose_start(net, root, StartSource::Wallet(None), true)?)
    }

    #[test]
    fn the_starting_point_is_built_in_on_each_product_network() -> ResultOf<()> {
        let root = tempfile::tempdir()?;
        for net in [Net::Main, Net::Test] {
            let (point, retired) = start(net, root.path())?;
            assert_eq!(point.kind, PointKind::Release);
            assert_eq!(point.record, baked(net)?);
            assert_eq!(retired, None);
        }
        Ok(())
    }

    #[test]
    fn existing_autonomous_files_select_local_verification_across_restarts() -> ResultOf<()> {
        for file in ["autonomous-headers-v1.bin", "autonomous-compact-v1.bin", "autonomous-active-v1.copy"] {
            let root = tempfile::tempdir()?;
            fs::write(root.path().join(file), b"existing bytes are for the autonomous reader to verify")?;
            assert_eq!(start(Net::Main, root.path())?.0.kind, PointKind::Genesis);
            assert!(!choice::selected(root.path(), Net::Main.tag())?);
            assert_eq!(start(Net::Main, root.path())?.0.kind, PointKind::Genesis);
        }
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("genesis-main-v1.intent"))?;
        assert!(start(Net::Main, root.path()).is_err());
        Ok(())
    }

    #[test]
    fn retired_points_keep_all_original_bytes_and_the_notice_until_acknowledged() -> ResultOf<()> {
        let root = tempfile::tempdir()?;
        let net = Net::Test;
        let record = baked(net)?;
        let pair = root.path().join("imported-gshp1-v1");
        fs::create_dir(&pair)?;
        fs::write(pair.join("checkpoint.json"), record)?;
        fs::write(pair.join("history.proof"), b"legacy proof bytes")?;
        let legacy = root.path().join(OWN_POINT_FILE);
        fs::write(&legacy, record)?;
        let (point, retired) = start(net, root.path())?;
        assert_eq!(point.kind, PointKind::ReleaseAfterRetirement);
        assert_eq!(point.record, record);
        let slot = retired.ok_or("retirement notice missing")?;
        assert_eq!(fs::read(slot.join(OWN_POINT_FILE))?, record);
        assert_eq!(fs::read(slot.join("imported-gshp1-v1/checkpoint.json"))?, record);
        assert_eq!(fs::read(slot.join("imported-gshp1-v1/history.proof"))?, b"legacy proof bytes");
        assert!(!legacy.try_exists()?);
        assert!(!pair.try_exists()?);
        assert_eq!(start(net, root.path())?.1.as_ref(), Some(&slot));
        bootstrap::owned::acknowledge(&slot)?;
        assert_eq!(start(net, root.path())?.1, None);
        assert_eq!(fs::read(slot.join(OWN_POINT_FILE))?, record);
        Ok(())
    }

    #[test]
    fn retirement_keeps_the_sources_when_a_network_does_not_match_or_archiving_fails() -> ResultOf<()> {
        let root = tempfile::tempdir()?;
        let foreign = baked(Net::Main)?;
        let legacy = root.path().join(OWN_POINT_FILE);
        fs::write(&legacy, foreign)?;
        let refused = start(Net::Test, root.path()).err().ok_or("wrong network accepted")?;
        assert!(refused.to_string().contains("another network"), "{refused}");
        assert_eq!(fs::read(&legacy)?, foreign);
        assert!(!root.path().join("retired-points-v1").try_exists()?);
        let local = baked(Net::Test)?;
        fs::write(&legacy, local)?;
        fs::write(root.path().join("retired-points-v1"), b"blocked destination")?;
        let refused = start(Net::Test, root.path()).err().ok_or("bad archive destination accepted")?;
        assert!(refused.to_string().contains("could not be archived"), "{refused}");
        assert_eq!(fs::read(&legacy)?, local);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_legacy_file_rolls_back_an_earlier_retirement_move() -> ResultOf<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir()?;
        let record = baked(Net::Test)?;
        let pair = root.path().join("imported-gshp1-v1");
        fs::create_dir(&pair)?;
        fs::write(pair.join("checkpoint.json"), record)?;
        fs::write(pair.join("history.proof"), b"legacy proof bytes")?;
        let legacy = root.path().join(OWN_POINT_FILE);
        fs::write(&legacy, record)?;
        let locked = fs::OpenOptions::new().read(true).share_mode(1).open(&legacy)?;
        let refused = start(Net::Test, root.path()).err().ok_or("locked file was retired")?;
        assert!(refused.to_string().contains("could not be archived"), "{refused}");
        assert_eq!(fs::read(&legacy)?, record);
        assert_eq!(fs::read(pair.join("checkpoint.json"))?, record);
        assert_eq!(fs::read(pair.join("history.proof"))?, b"legacy proof bytes");
        assert_eq!(bootstrap::owned::pending_notice(root.path())?, None);
        drop(locked);
        assert!(start(Net::Test, root.path())?.1.is_some());
        Ok(())
    }

    #[test]
    fn a_wallet_reopens_only_the_exact_record_named_by_its_host() -> ResultOf<()> {
        use grin_core::{core::hash::HashWriter, ser::Writer};
        let root = tempfile::tempdir()?;
        let net = Net::Test;
        let record = baked(net)?;
        let mut hash = HashWriter::default();
        hash.write_fixed_bytes(record).map_err(io::Error::other)?;
        let mut digest = [0; 32];
        hash.finalize(&mut digest);
        let file = root.path().join(bootstrap::owned::OWNED);
        let envelope = serde_json::json!({"record":std::str::from_utf8(record)?,"mac":"validated by the test host"});
        fs::write(&file, serde_json::to_vec(&envelope)?)?;
        let (point, retired) = choose_start(net, root.path(), StartSource::Wallet(Some(digest)), true)?;
        assert_eq!(point.kind, PointKind::Own);
        assert_eq!(point.record, record);
        assert_eq!(retired, None);
        assert!(choose_start(net, root.path(), StartSource::Wallet(Some([0; 32])), true).is_err());
        assert!(start(net, root.path()).is_err());
        assert!(starting_point(net, root.path()).is_err());
        assert_eq!(fs::read(&file)?, serde_json::to_vec(&envelope)?);
        let foreign = tempfile::tempdir()?;
        let copied = foreign.path().join(bootstrap::owned::OWNED);
        fs::copy(&file, &copied)?;
        assert!(choose_start(net, foreign.path(), StartSource::Wallet(None), true).is_err());
        let mut changed = envelope.clone();
        changed["record"] = serde_json::Value::String(format!("{} ", std::str::from_utf8(record)?));
        fs::write(&file, serde_json::to_vec(&changed)?)?;
        assert!(choose_start(net, root.path(), StartSource::Wallet(Some(digest)), true).is_err());
        assert_eq!(fs::read(&file)?, serde_json::to_vec(&changed)?);
        assert_eq!(fs::read(&copied)?, serde_json::to_vec(&envelope)?);
        Ok(())
    }

    #[test]
    fn an_explicit_genesis_start_does_not_open_an_inactive_authored_record() -> ResultOf<()> {
        let root = tempfile::tempdir()?;
        let net = Net::Test;
        let inactive = root.path().join(bootstrap::owned::OWNED);
        let contents = b"an interrupted saved record";
        fs::write(&inactive, contents)?;
        assert!(start(net, root.path()).is_err());
        choice::schedule(root.path(), net.tag())?;
        assert_eq!(start(net, root.path())?.0.kind, PointKind::Genesis);
        assert_eq!(fs::read(&inactive)?, contents);
        Ok(())
    }

    #[test]
    fn a_legacy_ui_point_moves_only_from_the_managed_profile_that_owns_it() -> ResultOf<()> {
        let temp = tempfile::tempdir()?;
        let id = "1234567890abcdef1234567890abcdef";
        let area = temp.path().join("profiles").join(id);
        let chain = area.join("profile").join(format!("chain-{id}"));
        fs::create_dir_all(&chain)?;
        let record = baked(Net::Test)?;
        let old = area.join(OWN_POINT_FILE);
        fs::write(&old, record)?;
        let slot = start(Net::Test, &chain)?.1.ok_or("retirement notice missing")?;
        assert_eq!(fs::read(slot.join("previous-ui-own-point.json"))?, record);
        assert!(!old.try_exists()?);
        let ambiguous = area.join("profile").join(format!("chain-{}", "0".repeat(32)));
        fs::create_dir(&ambiguous)?;
        fs::write(&old, record)?;
        assert_eq!(start(Net::Test, &ambiguous)?.1, None);
        assert_eq!(fs::read(&old)?, record);
        Ok(())
    }
}

#[cfg(test)]
mod agent_tests {
    #[test]
    fn the_node_names_itself_grinsight_only_through_tor() {
        let plain = grin_p2p::msg::user_agent();
        assert!(plain.starts_with("MW/Grin "), "{plain}");
        let agent = super::tor_agent();
        assert_eq!(agent, format!("{plain} GrinSight/{}", super::GRINSIGHT_VERSION));
        let handshake = super::handshake(grin_core::core::hash::Hash::from_vec(&[0; 32]));
        assert_eq!(handshake.agent_for(true), agent);
        assert_eq!(handshake.agent_for(false), plain);
    }
}

/// The chain process as the wallet's process starts it: the configuration,
/// then the wallet's questions until `input` closes; the worker is stopped
/// and waited for before it returns. Its exit code: 0, or 2 when it could
/// not serve. A function, so that a program that may not start
/// others (iOS) runs it on a thread of its own.
pub fn serve_wallet(mut input: impl std::io::Read, mut output: impl std::io::Write) -> u8 {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let mut worker = None;
    let served = fly_paycore_chain_pipe::serve(&mut input, &mut output, |config: fly_paycore_chain_pipe::Config| {
        let net = fly_chain_headers::Net::from_tag(config.network).ok_or("a network this program does not know")?;
        let (view, events, handle) = start_wallet(net, config.genesis, std::path::PathBuf::from(config.data_dir), config.peers,
            Sending { direct_post: config.direct_post, tor_off: config.tor_off, tor_bridges: config.tor_bridges, sync_over_tor: config.sync_over_tor, roll_after: None },
            config.own_point_digest, stop.clone())?;
        worker = Some(handle);
        Ok(feed::Feed::new(view, events))
    });
    stop.store(true, Ordering::Relaxed);
    if let Some(handle) = worker {
        let _ = handle.join();
    }
    if served.is_ok() { 0 } else { 2 }
}

/// The chain program built in: see [`command`].
pub fn embedded(args: Vec<String>, input: Box<dyn std::io::Read + Send>, output: Box<dyn std::io::Write + Send>) -> u8 {
    command(args, input, output)
}


/// The commands of the chain program that the wallet's interface starts,
/// in the form a built-in helper takes (`fly_paycore_pipe_link::Embedded`):
/// none (the chain process of the wallet), `probe-node` and
/// `moat-webtunnel` and `nip05`, with the arguments, input and output of the program.
/// The exit code as the program's: 3 for a bridge program that failed.
/// For iOS, where no program may start another.
pub fn command(args: Vec<String>, mut input: Box<dyn std::io::Read + Send>, mut output: Box<dyn std::io::Write + Send>) -> u8 {
    use std::io::{Read, Write};
    match args.first().map(String::as_str) {
        None => serve_wallet(input, output),
        Some("moat-webtunnel") => moat_fetch::run_to(&args, &mut output),
        Some("nip05") => nip05_fetch::run(&args, input, output),
        Some("probe-node") => {
            // as the program: the host's --chain-peer limit, with CRLF per address
            const MAX_PEERS: usize = 32;
            const MAX_ADDRESS: usize = 512;
            const MAX_INPUT: usize = 16_448; // MAX_PEERS × (MAX_ADDRESS + 2)
            let [_, network, state, bridges, seconds] = args.as_slice() else { return 2 };
            let net = match network.as_str() {
                "main" => Net::Main,
                "test" => Net::Test,
                _ => return 2,
            };
            let Ok(seconds @ 1..=300) = seconds.parse::<u64>() else { return 2 };
            let mut lines = String::new();
            let limit = u64::try_from(MAX_INPUT.saturating_add(1)).unwrap_or(u64::MAX);
            if input.by_ref().take(limit).read_to_string(&mut lines).is_err() || lines.len() > MAX_INPUT {
                return 2;
            }
            let peers: Vec<_> = lines.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect();
            if peers.len() > MAX_PEERS || peers.iter().any(|peer| peer.len() > MAX_ADDRESS || !peer.bytes().all(|byte| byte.is_ascii_graphic())) {
                return 2;
            }
            match probe_node_checked(net, Path::new(state), Path::new(bridges), peers, std::time::Duration::from_secs(seconds)) {
                Ok(true) => {
                    if writeln!(output, "node-ready").and_then(|()| output.flush()).is_err() {
                        return 1;
                    }
                    0
                }
                Ok(false) => 1,
                Err(_) => 3,
            }
        }
        Some(_) => 2,
    }
}
