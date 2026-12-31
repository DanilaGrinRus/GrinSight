//! The wallet process of GrinSight.
//!
//! One process serves one profile directory. The interface starts it and
//! talks to it over its standard input and output: one JSON-RPC 2.0 request
//! per line in, one answer per line out, plus `paycore.event` notifications
//! about delivery. Nothing secret is taken from the command line or the
//! environment, and nothing is logged.
//!
//! * `host.*` methods are answered here: creating or restoring a profile,
//!   unlocking it with the password, locking it, changing the password.
//! * `paycore.*` methods go to the payment core of the unlocked profile,
//!   which lives on one worker thread (`fly_paycore_bridge::runner`).
//!   While the profile is locked they are refused.
//!
//! Nostr runs in a second process started for the unlocked profile and
//! stopped when it locks ([`transport`]). The optional GlauxMail listener
//! belongs to the unlocked profile. The chain is a port
//! ([`ChainPorts`]) to the program named by `--chain`; without one the wallet
//! runs with "nothing is known about the chain".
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

#[cfg(all(feature = "release-package", feature = "test-chain"))]
compile_error!("a release is not built with the test chain");

#[cfg(test)]
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;

pub mod chain;
pub mod onion;
pub mod profile;
pub mod contact_v2;
mod session;
mod checkpoints;
mod own_point;
pub mod tor_bridges;
mod transfer;
pub mod transport;
mod relay_preferences;
mod connection;
#[cfg_attr(not(test), path = "host_layout.rs")]
mod app_layout;

pub use session::{HostBridge, HostCore};

use fly_paycore_bridge::chain_port::Mark;
use fly_paycore_bridge::ports::{Broadcaster, ChainView, Clock, Kept};
use fly_paycore_bridge::runner::{Runner, RunnerError};
use fly_paycore_bridge::MAX_REQUEST_LEN;
use fly_paycore_guard_os::Origin;
use fly_paycore_store::GuardCheck;
use fly_paycore_wallet::transfer::{Restored, WalletSnapshot};
use fly_paycore_wallet::{Broadcast, ChainState};
use grin_keychain::ExtKeychain;
use profile::{Network, ProfileError, Secrets};
use relay_preferences::RelayPreferences;
use serde::Deserialize;
use serde_json::{json, Value};
use session::{Fail, Opened, Places};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
mod glaux;
mod glaux_transport;
mod backup;
mod board;
mod board_contact;
mod chat_requests;
mod book;
mod board_identity;
mod module_file;
mod modules;
mod senders;
mod till;
mod deals;
mod other_coins;
#[cfg(feature = "exchange-orkoswap")]
mod exchange;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use transport::{Launcher, Phase, Report, SharedReport};
use zeroize::{Zeroize, Zeroizing};

/// Version of the `host.*` methods.
pub const HOST_API_VERSION: u32 = 1;
/// Answers and notifications waiting to be written; notifications beyond
/// that are dropped and counted.
const MAX_WAITING_OUTPUT: usize = 256;

/// The three ports through which the core sees the chain.
pub struct ChainPorts {
    /// Hands a finalized transaction to the network.
    pub broadcaster: Box<dyn Broadcaster>,
    /// Confirmed time.
    pub clock: Box<dyn Clock>,
    /// What is known about the chain.
    pub chain: Box<dyn ChainView>,
}

/// Runs once on a newly created journal; see [`Setup::after_create`].
pub type AfterCreate = fn(&mut HostCore, &ExtKeychain, &Value) -> Result<(), String>;

/// What differs between the product program and a test program.
#[derive(Clone, Copy)]
pub struct Setup {
    /// Makes the chain ports, on the worker thread.
    pub ports: fn() -> ChainPorts,
    /// Runs once on a newly created journal with the `test` parameter of
    /// the request. The product has none.
    pub after_create: Option<AfterCreate>,
    /// Whether profiles on the chain of automated tests are accepted.
    pub allow_automated: bool,
    /// Cost of the password key derivation for new profile files.
    pub kdf_log_n: u8,
    /// Profile files that ask for less are refused.
    pub kdf_min_log_n: u8,
    /// Pause between two rounds of delivery.
    pub tick: Duration,
    /// Pause before a transport that is down is started again.
    pub transport_retry: Duration,
}

struct NoChain;
impl Broadcaster for NoChain {
    fn post_tx(&mut self, _tx: &[u8]) -> Broadcast {
        Broadcast::Unknown
    }
}
impl Clock for NoChain {
    fn confirmed_time(&self) -> Option<u64> {
        None
    }
}
impl ChainView for NoChain {
    fn chain_state(&self) -> ChainState {
        ChainState::Unknown
    }
    fn k_conf(&self) -> u64 {
        10
    }
    fn rangeproofs_authenticated(&self) -> bool {
        false
    }
}

impl Setup {
    /// The product. Until `--chain` names the chain program nothing is known
    /// about the chain, nothing is broadcast and no time is confirmed.
    pub fn product() -> Setup {
        Setup {
            ports: || ChainPorts {
                broadcaster: Box::new(NoChain),
                clock: Box::new(NoChain),
                chain: Box::new(NoChain),
            },
            after_create: None,
            allow_automated: false,
            // 2^17 blocks of 1 KB: 128 MB and a good part of a second
            kdf_log_n: 17,
            kdf_min_log_n: 15,
            tick: Duration::from_secs(2),
            transport_retry: Duration::from_secs(30),
        }
    }
}

/// A text that is wiped when dropped. The JSON parser may still have held
/// it in a buffer of its own; that copy is not ours to wipe.
struct Secret(Zeroizing<String>);
impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(|s| Secret(Zeroizing::new(s)))
    }
}

#[derive(Deserialize)]
struct Head {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    id: Option<Value>,
}

// A name the host does not know is refused: a misspelt name is never read as an absent parameter.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct HostParams {
    #[serde(default)]
    password: Option<Secret>,
    /// Explicit approval for this creation or restore request only.
    #[serde(default)]
    allow_short_password: bool,
    /// Nothing is received until three of the words have been given back.
    #[serde(default)]
    require_backup_confirmation: bool,
    #[serde(default)]
    new_password: Option<Secret>,
    #[serde(default)]
    mnemonic: Option<Secret>,
    /// `host.identity.import`: the message key brought from another wallet.
    #[serde(default)]
    nsec: Option<Secret>,
    #[serde(default)]
    network: Option<String>,
    #[serde(default)]
    words: Option<Secret>,
    /// `host.profile.delete`: the owner says the 24 words are written
    /// down, in place of typing two of them.
    #[serde(default)]
    words_kept: bool,
    /// `host.profile.create`: 12, 18 or 24 words; 24 when not said.
    #[serde(default)]
    word_count: Option<u8>,
    /// `host.profile.restore`: the month the words were made in, as 202503.
    /// Not said: everything is searched.
    #[serde(default)]
    born: Option<u32>,
    #[serde(default)]
    reset_guard: Option<bool>,
    /// `host.tor`: Tor off (`true`) or on.
    #[serde(default)]
    off: Option<bool>,
    /// `host.nostr`: use the mailbox with the saved route.
    enabled: Option<bool>,
    route_settings: Option<Value>,
    checkpoint_path: Option<PathBuf>,
    proof_path: Option<PathBuf>,
    file_path: Option<PathBuf>,
    expected_height: Option<u64>,
    confirmed: Option<bool>,
    action: Option<String>,
    way: Option<connection::Way>,
    expected_way: Option<connection::Way>,
    expected_revision: Option<u64>,
    bridges: Option<String>,
    checked: Option<bool>,
    consent: Option<bool>,
    decline_automatic: Option<bool>,
    temporary_sync: Option<bool>,
    temporary_only: Option<bool>,
    // An explicit retry of the setup wizard must gate the previous route before services start.
    setup_pending: Option<bool>,
    sync_over_tor: Option<bool>,
    nostr_direct: Option<bool>,
    board_route: Option<connection::ServiceRoute>,
    exchange_route: Option<connection::ServiceRoute>,
    route_profile: Option<u8>,
    verified_relays: Option<Vec<String>>,
    /// `host.profile.restore_transfer`: the copy and the password of that file.
    transfer_password: Option<Secret>,
    transfer_path: Option<PathBuf>,
    /// `host.window.suspend`: the window was only not used for a while. What the
    /// owner switched on with the password to be taken with nobody there stays on.
    #[serde(default)]
    keep_payouts: bool,
    /// `host.miner.payouts`: take payouts by themselves, from this sum in nanogrin.
    on: Option<bool>,
    min_amount: Option<String>,
    #[serde(default)]
    test: Option<Value>,
}

#[derive(Deserialize)]
struct HostRequest {
    #[serde(default)]
    params: Option<HostParams>,
}

struct HostFail {
    code: i32,
    kind: &'static str,
    reason: String,
}

fn fail(code: i32, kind: &'static str, reason: &str) -> HostFail {
    HostFail {
        code,
        kind,
        reason: reason.to_string(),
    }
}

fn profile_io(error: std::io::Error) -> HostFail {
    fail(-32049, "profile_io", &format!("{:?}", error.kind()))
}

fn bad_params(reason: &str) -> HostFail {
    fail(-32602, "invalid_params", reason)
}

/// Why a request's parameters were not read. Only an unknown name is told, as
/// a short plain word; nothing else of the request, which can hold a password.
fn unread_params(error: &serde_json::Error) -> HostFail {
    let text = error.to_string();
    let name = text.strip_prefix("unknown field `")
        .and_then(|rest| rest.rsplit_once("`, expected ").or_else(|| rest.rsplit_once("`, there are no fields")))
        .map(|(name, _)| name.chars().take(64)
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '?' }).collect::<String>());
    match name {
        Some(name) => bad_params(&format!("unknown parameter: {name}")),
        None => bad_params("params"),
    }
}

impl From<RunnerError> for HostFail {
    fn from(error: RunnerError) -> Self {
        match error {
            RunnerError::Busy => fail(-32050, "busy", ""),
            RunnerError::Stopped => fail(-32040, "locked", ""),
        }
    }
}

impl From<ProfileError> for HostFail {
    fn from(e: ProfileError) -> Self {
        match e {
            ProfileError::Missing => fail(-32041, "no_profile", ""),
            ProfileError::Exists => fail(-32042, "profile_exists", ""),
            ProfileError::Busy => fail(-32052, "profile_busy", ""),
            ProfileError::WrongPassword => fail(-32043, "wrong_password", ""),
            ProfileError::Damaged(what) => fail(-32048, "profile_damaged", what),
            ProfileError::BadInput(what) => bad_params(what),
            ProfileError::Io(kind) => fail(-32049, "profile_io", &format!("{kind:?}")),
            ProfileError::Rng => fail(-32049, "profile_io", "no randomness"),
        }
    }
}

impl From<Fail> for HostFail {
    fn from(e: Fail) -> Self {
        match e {
            Fail::GuardForeign => fail(-32044, "guard", "foreign"),
            Fail::GuardDamaged => fail(-32044, "guard", "damaged"),
            Fail::NoJournal => fail(-32047, "no_journal", ""),
            Fail::BusyOtherCopy => fail(-32054, "busy_other_copy", ""),
            Fail::OtherWallet => fail(-32056, "transfer_other_wallet", ""),
            Fail::Other(why) => fail(-32049, "profile_io", &why),
        }
    }
}

fn answer(id: &Value, result: Result<Value, HostFail>) -> Zeroizing<String> {
    let body = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(f) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": f.code,
                "message": f.kind,
                "data": {"kind": f.kind, "reason": f.reason},
            },
        }),
    };
    Zeroizing::new(body.to_string())
}

/// The writer of everything that leaves the process. Answers wait for
/// room; notifications never wait, so the worker is never held up by an
/// interface that has stopped reading.
#[derive(Clone)]
struct Out {
    lines: SyncSender<Zeroizing<String>>,
    dropped: Arc<AtomicU64>,
}

impl Out {
    fn answer(&self, line: Zeroizing<String>) {
        if !line.is_empty() {
            let _ = self.lines.send(line);
        }
    }
    fn event(&self, line: &str) {
        match self.lines.try_send(Zeroizing::new(line.to_string())) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

enum Line {
    End,
    Text,
    TooLong,
}

/// Read one line of at most `max` bytes into `buf`. A longer line is read
/// to its end and thrown away.
fn read_line<R: BufRead>(input: &mut R, buf: &mut Vec<u8>, max: usize) -> std::io::Result<Line> {
    buf.zeroize();
    // The whole room at once, while the buffer is empty and wiped. A buffer
    // that grows while it holds part of a request (the password, the words)
    // leaves that part behind in memory that is freed and never wiped.
    if buf.capacity() < max {
        buf.reserve_exact(max);
    }
    let mut too_long = false;
    let mut any = false;
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            return Ok(match (any, too_long) {
                (false, _) => Line::End,
                (true, true) => Line::TooLong,
                (true, false) => Line::Text,
            });
        }
        any = true;
        let (part, used, ended) = match chunk.iter().position(|b| *b == b'\n') {
            Some(at) => (chunk.get(..at).unwrap_or_default(), at.saturating_add(1), true),
            None => (chunk, chunk.len(), false),
        };
        if !too_long {
            if buf.len().saturating_add(part.len()) > max {
                too_long = true;
                buf.zeroize();
            } else {
                buf.extend_from_slice(part);
            }
        }
        input.consume(used);
        if ended {
            return Ok(if too_long { Line::TooLong } else { Line::Text });
        }
    }
}

struct Args {
    profile: PathBuf,
    guard_root: PathBuf,
    previous_guard_root: Option<PathBuf>,
    launcher: Option<(PathBuf, String)>,
    chain: Option<(PathBuf, Vec<String>)>,
    /// `--onion`: the Tor program for payments to and from the address.
    onion: Option<PathBuf>,
    /// `--tor-bridges`: the file of Tor bridges the user chose.
    tor_bridges: Option<PathBuf>,
    /// `--chain-direct-post`: the user agreed that a transaction may be
    /// sent from this computer's address when Tor fails.
    direct_post: bool,
    /// `--chain-no-tor`: the user switched Tor off.
    tor_off: bool,
    direct_chat: bool,
    nostr_off: bool,
    /// `--device-key-stdin`: the first line of the input is not a request
    /// but the device's key for the tail guard (see [`device_key_line`]).
    device_key_first: bool,
    managed_test_route: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let (mut profile, mut guard, mut program, mut relay, mut chain) = (None, None, None, None, None);
    let mut previous_guard = None;
    let mut onion = None;
    let mut tor_bridges = None;
    let mut peers = Vec::new();
    let mut direct_post = false;
    let mut tor_off = false;
    let mut direct_chat = false;
    let mut nostr_off = false;
    let mut device_key_first = false;
    let mut managed_test_route = false;
    let mut it = args.iter();
    while let Some(name) = it.next() {
        if name == "--chain-direct-post" {
            direct_post = true;
            continue;
        }
        if name == "--nostr-direct-chat" {
            direct_chat = true;
            continue;
        }
        if name == "--nostr-off" {
            nostr_off = true;
            continue;
        }
        if name == "--chain-no-tor" {
            tor_off = true;
            continue;
        }
        if name == "--managed-test-route" {
            managed_test_route = true;
            continue;
        }
        if name == "--device-key-stdin" {
            if cfg!(windows) {
                // Windows binds the guard to the user and the machine itself
                return Err(format!("{name} is not used on Windows"));
            }
            device_key_first = true;
            continue;
        }
        if name == "--chain-peer" {
            // may be given several times
            let value = it.next().ok_or_else(|| format!("{name} needs a value"))?;
            if value.is_empty() || value.len() > 512 || peers.len() >= 32 {
                return Err(format!("{name}: not usable"));
            }
            peers.push(value.clone());
            continue;
        }
        let slot = match name.as_str() {
            "--chain" => &mut chain,
            "--onion" => &mut onion,
            "--tor-bridges" => &mut tor_bridges,
            "--profile" => &mut profile,
            "--guard-dir" => &mut guard,
            "--previous-guard-dir" => &mut previous_guard,
            "--transport" => &mut program,
            "--relay" => &mut relay,
            _ => return Err(format!("unknown argument {name}")),
        };
        let value = it.next().ok_or_else(|| format!("{name} needs a value"))?;
        if slot.replace(value.clone()).is_some() {
            return Err(format!("{name} is given twice"));
        }
    }
    let profile = PathBuf::from(profile.ok_or("--profile <directory> is required")?);
    let (guard_root, previous_guard_root) = match (guard, previous_guard) {
        (Some(dir), previous) => (PathBuf::from(dir), previous.map(PathBuf::from)),
        (None, Some(_)) => return Err("--previous-guard-dir needs --guard-dir".to_string()),
        (None, None) => {
            let layout = app_layout::desktop(std::env::consts::OS, false, Some(&profile))
                .map_err(|_| "no place for the tail guard; pass --guard-dir")?;
            (layout.guard.primary, layout.guard.previous)
        }
    };
    let launcher = match (program, relay) {
        (Some(program), Some(relay)) if !relay.is_empty() && relay.len() <= 512 => {
            Some((PathBuf::from(program), relay))
        }
        (None, None) => None,
        _ => return Err("--transport and --relay go together".to_string()),
    };
    let chain = match chain {
        Some(program) => Some((PathBuf::from(program), peers)),
        None if peers.is_empty() => None,
        None => return Err("--chain-peer needs --chain".to_string()),
    };
    if direct_post && chain.is_none() {
        return Err("--chain-direct-post needs --chain".to_string());
    }
    if tor_off && chain.is_none() {
        return Err("--chain-no-tor needs --chain".to_string());
    }
    if direct_chat && launcher.is_none() {
        return Err("--nostr-direct-chat needs --transport and --relay".into());
    }
    if nostr_off && launcher.is_none() {
        return Err("--nostr-off needs --transport and --relay".into());
    }
    Ok(Args {
        profile,
        guard_root,
        previous_guard_root,
        launcher,
        chain,
        onion: onion.map(PathBuf::from),
        tor_bridges: tor_bridges.map(PathBuf::from),
        direct_post,
        direct_chat,
        tor_off,
        nostr_off,
        device_key_first,
        managed_test_route,
    })
}

/// The one line a host started with `--device-key-stdin` is given before
/// any request: `{"jsonrpc":"2.0","method":"host.device_key","params":{"key":"<64 hex digits>"}}`,
/// exactly so. The key is 32 bytes that whoever starts the host keeps under
/// a key of the device (on Android: the service, under a key of the Android
/// Keystore). An empty `key` says the device has no such keeper: the guard
/// is then bound to the password alone, and the status says so. Anything
/// else is a wrong start. The line is read without a JSON tree, so that no
/// copy of the key outlives the buffer it came in.
fn device_key_line(line: &[u8]) -> Result<Option<Zeroizing<[u8; 32]>>, &'static str> {
    const HEAD: &[u8] = br#"{"jsonrpc":"2.0","method":"host.device_key","params":{"key":""#;
    const TAIL: &[u8] = br#""}}"#;
    let wrong = "the first line must be the device key";
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let digits = line.strip_prefix(HEAD).and_then(|rest| rest.strip_suffix(TAIL)).ok_or(wrong)?;
    if digits.is_empty() {
        return Ok(None);
    }
    let mut key = Zeroizing::new([0u8; 32]);
    if digits.len() != 64 {
        return Err(wrong);
    }
    profile::decode_lower_hex(digits, &mut *key).ok_or(wrong)?;
    Ok(Some(key))
}

fn private_dir(path: &Path) -> std::io::Result<PathBuf> {
    if !path.is_dir() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(path)?;
    }
    // made absolute, not resolved: on Windows a resolved path gets a prefix
    // that not every program understands, and the transport is given one
    std::path::absolute(path)
}

#[derive(Clone)]
pub(crate) struct Nostr {
    launcher: Launcher,
    default_relays: String,
    preferences: Option<RelayPreferences>,
    enabled: bool,
}

impl Nostr {
    fn new(
        program: PathBuf,
        default_relay: String,
        tor: chain::TorSwitch,
        retry: Duration,
    ) -> Self {
        let default_relays = if default_relay == "wss://relay.floonet.dev" {
            connection::DEFAULT_RELAYS.to_owned()
        } else {
            default_relay
        };
        Self {
            launcher: Launcher {
                program,
                relay: default_relays.clone(),
                chat_relay: default_relays.clone(),
                socks_proxy: String::new(),
                direct_chat: false,
                payments_without_tor: false,
                invalid_preferences: false,
                data_dir: String::new(),
                retry,
                off: tor,
            },
            default_relays,
            preferences: None,
            enabled: false,
        }
    }

    fn configure(&mut self, enabled: bool, prefs: Option<RelayPreferences>, startup_direct: bool) {
        let prefs = prefs.filter(|prefs| !startup_direct || prefs.socks_proxy.is_empty());
        let defaults = RelayPreferences::default();
        let saved = prefs.as_ref().unwrap_or(&defaults);
        self.launcher.relay = if saved.relay.is_empty() { self.default_relays.clone() } else { saved.relay.clone() };
        self.launcher.chat_relay = if saved.chat_relay.is_empty() { self.default_relays.clone() } else { saved.chat_relay.clone() };
        self.launcher.socks_proxy.clone_from(&saved.socks_proxy);
        self.launcher.direct_chat = prefs.is_some() && (startup_direct || saved.direct_chat);
        self.launcher.payments_without_tor = saved.payments_without_tor;
        self.launcher.invalid_preferences = prefs.is_none();
        self.preferences = prefs;
        self.enabled = enabled;
    }
}

fn saved_relay_preferences(profile: &Path) -> Option<RelayPreferences> {
    profile.parent().and_then(|directory| RelayPreferences::load(directory).ok())
}

fn places(args: Args, setup: &Setup, device_key: Option<Zeroizing<[u8; 32]>>) -> Result<Places, String> {
    let profile = private_dir(&args.profile).map_err(|_| "the profile directory cannot be used")?;
    let guard_root = private_dir(&args.guard_root).map_err(|_| "the guard directory cannot be used")?;
    // the guard is worth something only where a copy of the profile does
    // not take it along; compared as resolved paths too, so that another
    // spelling of the profile (letter case, a link) is not taken for elsewhere
    let resolved_profile = profile.canonicalize().map_err(|_| "the profile directory cannot be resolved")?;
    let resolved_guard = guard_root.canonicalize().map_err(|_| "the guard directory cannot be resolved")?;
    if resolved_guard.starts_with(&resolved_profile) || guard_root.starts_with(&profile) {
        return Err("the guard directory must lie outside the profile directory".to_string());
    }
    let previous_guard_root = match args.previous_guard_root {
        Some(previous) => match previous.canonicalize() {
            Ok(resolved) if resolved == resolved_guard => None,
            Ok(resolved) if resolved.is_dir() && !resolved.starts_with(&resolved_profile) => {
                Some(std::path::absolute(previous).map_err(|_| "the previous guard directory cannot be used")?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            _ => return Err("the previous guard directory cannot be used".to_string()),
        },
        None => None,
    };
    if profile.to_str().is_none() {
        return Err("the profile path is not text".to_string());
    }
    if let Some(file) = args.tor_bridges {
        tor_bridges::set_file(file);
    }
    // one switch for everything that uses Tor (K189, K193)
    if args.managed_test_route && !setup.allow_automated {
        return Err("managed test route is unavailable in the product".into());
    }
    let tor = if setup.allow_automated && !args.managed_test_route {
        chain::tor_switch(args.tor_off)
    } else {
        chain::TorSet::managed(connection::open(&profile))
    };
    let nostr = args.launcher.map(|(program, default_relay)| {
        let mut nostr = Nostr::new(program, default_relay, tor.clone(), setup.transport_retry);
        nostr.configure(!args.nostr_off, saved_relay_preferences(&profile), setup.allow_automated && args.direct_chat);
        nostr
    });
    let direct_post = setup.allow_automated && args.direct_post;
    let tor_off = tor.clone();
    let chain = args.chain.map(|(program, peers)| chain::ChainProgram {
        program,
        peers,
        retry: setup.transport_retry,
        direct_post,
        tor_off,
    });
    let onion = args.onion.map(|program| onion::OnionProgram {
        program,
        data_dir: String::new(),
        retry: setup.transport_retry,
        off: tor.clone(),
    });
    Ok(Places {
        profile,
        guard_root,
        previous_guard_root,
        nostr,
        chain,
        onion,
        device_key,
        tor,
    })
}

struct OpenWallet {
    contact_display: Arc<Mutex<Option<contact_v2::Display>>>,
    witnesses: module_file::RouteWitnesses,
    contact_slot: contact_v2::Slot,
    runner: Runner,
    transfer: transfer::Slot,
    /// Opens a copy the wallet made by itself, to check it.
    copy_key: Option<transfer::copies::Key>,
    lease: Arc<profile::Lease>,
    network: Network,
    instance: [u8; 16],
    short_password: bool,
    own_point: Option<Arc<own_point::OwnPoint>>,
    other_addresses: Option<other_coins::Addresses>,
    /// Raised while the window is locked: nothing is accepted by itself.
    held: Arc<AtomicBool>,
    /// The words are not written down yet: nothing is received (ADR-079). It
    /// is lowered only after the profile on the disk says that they are.
    words_due: Arc<AtomicBool>,
    /// The copy of the contacts has not been renewed for a day or longer.
    copy_stopped: Arc<AtomicBool>,
}

/// The network of automated tests gets a book only where a test asks for it.
fn tested_book() -> bool {
    cfg!(feature = "test-chain") && std::env::var_os("GRINSIGHT_TEST_BOOK").is_some()
}

impl OpenWallet {
    fn contact_access(&self) -> contact_v2::Access {
        contact_v2::Access {
            lease: Arc::clone(&self.lease),
            display: Arc::clone(&self.contact_display),
            session: (self.network, self.instance),
        }
    }
}

struct Host {
    setup: Setup,
    places: Places,
    out: Out,
    runner: Option<OpenWallet>,
    // The Android service may keep the worker alive without an authorised window.
    // The flag belongs to this process only. A fresh process always starts locked.
    window_suspended: bool,
    /// Payouts were switched on in this session and have not been switched off.
    payouts_on: bool,
    report: SharedReport,
    chain_report: chain::SharedChainReport,
    /// The last saved value we observed while holding the profile lease.
    connection_on_disk: Option<connection::Route>,
    connection_revision: u64,
}

fn guard_name(check: GuardCheck) -> &'static str {
    match check {
        GuardCheck::Match => "match",
        GuardCheck::CaughtUp => "caught_up",
        GuardCheck::RolledBack => "rolled_back",
        GuardCheck::Missing => "missing",
    }
}

fn origin_name(origin: Origin) -> &'static str {
    match origin {
        Origin::Existing => "existing",
        Origin::Created => "created",
        Origin::Reset => "reset",
    }
}

fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, HostFail> {
    let mut bytes = Zeroizing::new([0u8; N]);
    getrandom::getrandom(bytes.as_mut()).map_err(|_| HostFail::from(ProfileError::Rng))?;
    Ok(bytes)
}

/// A new seed for 12, 18 or 24 words: 16, 24 or 32 bytes of entropy,
/// as grin-wallet keeps them. 24 words when nothing is said.
fn new_seed(words: Option<u8>) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    Ok(match words.unwrap_or(24) {
        12 => Zeroizing::new(random::<16>()?.to_vec()),
        18 => Zeroizing::new(random::<24>()?.to_vec()),
        24 => Zeroizing::new(random::<32>()?.to_vec()),
        _ => return Err(bad_params("word_count")),
    })
}

/// How many words a seed of this length is written with.
fn word_count(seed: &[u8]) -> usize {
    seed.len().saturating_mul(3) / 4
}

fn password(p: &Option<Secret>, name: &str) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    match p {
        Some(Secret(text)) if !text.is_empty() && text.len() <= profile::MAX_PASSWORD_LEN => {
            Ok(Zeroizing::new(text.as_bytes().to_vec()))
        }
        Some(_) => Err(bad_params(&format!("{name}: length"))),
        None => Err(bad_params(&format!("{name}: missing"))),
    }
}

fn new_password(p: &Option<Secret>, name: &str, setup: &Setup) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    let checked = password(p, name)?;
    if !setup.allow_automated && short_password(p) {
        return Err(fail(-32053, "new_password_too_short", ""));
    }
    Ok(checked)
}

fn creation_password(p: &HostParams, setup: &Setup) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    if p.allow_short_password {
        password(&p.password, "password")
    } else {
        new_password(&p.password, "password", setup)
    }
}

fn short_password(p: &Option<Secret>) -> bool {
    p.as_ref().is_some_and(|Secret(text)| text.chars().count() < profile::MIN_NEW_PASSWORD_CHARS)
}

/// The wallet process's own switch for payouts. The window reaches it only
/// through `host.miner.payouts`, which asks for the password.
const PAYOUTS: &str = "paycore.onion.payouts";

/// The message key (Nostr identity) leaves or enters the wallet only
/// for the password, as the 24 words are shown. The window asks the host;
/// these two requests of the wallet process are not taken from it directly.
pub(crate) fn identity_direct(method: &str) -> bool {
    matches!(method, "paycore.identity.export" | "paycore.identity.import")
}

/// The request to the wallet process behind `host.identity.export` or
/// `host.identity.import`, put together without a JSON tree so that the
/// key leaves no copy but this line. An imported key replaces the present
/// one, whose public key the wallet remembers.
pub(crate) fn identity_request(id: &Value, p: &HostParams, import: bool) -> Result<Zeroizing<String>, HostFail> {
    if !import {
        return Ok(Zeroizing::new(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"paycore.identity.export\",\"params\":{{}}}}"
        )));
    }
    let Some(Secret(said)) = &p.nsec else {
        return Err(bad_params("nsec: missing"));
    };
    let nsec = Zeroizing::new(said.trim().to_ascii_lowercase());
    if nsec.len() > 128 || !nsec.starts_with("nsec1") || !nsec.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return Err(bad_params("nsec"));
    }
    Ok(Zeroizing::new(format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"paycore.identity.import\",\"params\":{{\"nsec\":\"{}\",\"replace\":true}}}}",
        nsec.as_str()
    )))
}

/// The answer that carries the recovery phrase, put together without a
/// JSON tree so that no copy of the phrase outlives the line itself.
fn phrase_answer(id: &Value, seed: &[u8]) -> Result<Zeroizing<String>, HostFail> {
    let phrase = Zeroizing::new(
        grin_keychain::mnemonic::from_entropy(seed).map_err(|_| fail(-32049, "profile_io", "seed"))?,
    );
    if !phrase.bytes().all(|b| b.is_ascii_lowercase() || b == b' ') {
        return Err(fail(-32049, "profile_io", "seed"));
    }
    Ok(Zeroizing::new(format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"mnemonic\":\"{}\"}}}}",
        phrase.as_str()
    )))
}

/// How many numbered words have to be typed to delete a wallet.
pub const DELETE_WORDS: usize = 2;

/// Check a fixed number of numbered words such as "7 apple 19 river".
/// Invalid or repeated places are malformed. A wrong word returns `false`.
pub(crate) fn words_match(seed: &[u8], said: &str, count: usize) -> Result<bool, HostFail> {
    let phrase = Zeroizing::new(grin_keychain::mnemonic::from_entropy(seed).map_err(|_| fail(-32049, "profile_io", "seed"))?);
    let own: Vec<&str> = phrase.split(' ').collect();
    let parts: Vec<&str> = said.split(' ').filter(|part| !part.is_empty()).collect();
    if parts.len() != count.saturating_mul(2) {
        return Err(bad_params("words: unexpected number of words"));
    }
    let mut places: Vec<usize> = Vec::with_capacity(count);
    let mut all = true;
    let (pairs, _) = parts.as_chunks::<2>();
    for [number, word] in pairs {
        let Ok(place) = number.parse::<usize>() else {
            return Err(bad_params("words: a place and a word"));
        };
        if place == 0 || place > own.len() || places.contains(&place) {
            return Err(bad_params("words: different places"));
        }
        places.push(place);
        // every pair is looked at, right or wrong: the answer does not say which one failed
        all &= own.get(place.saturating_sub(1)).is_some_and(|mine| mine.eq_ignore_ascii_case(word));
    }
    Ok(all)
}

fn complete_backup(places: &Places, setup: &Setup, lease: &profile::Lease, p: &HostParams) -> Result<(), HostFail> {
    let pass = password(&p.password, "password")?;
    let mut opened = profile::open_profile(&places.profile, &pass, setup.kdf_min_log_n)?;
    let secrets = &mut opened.secrets;
    if !secrets.backup_pending {
        // Retrying after a lost reply is harmless and requires the same password.
        return Ok(());
    }
    let Some(Secret(said)) = &p.words else {
        return Err(bad_params("words: missing"));
    };
    if !words_match(&secrets.seed, said, 3)? {
        return Err(fail(-32051, "wrong_words", ""));
    }
    secrets.backup_pending = false;
    lease.reseal(&opened, &pass, setup.kdf_log_n)?;
    Ok(())
}

fn resume_backup(id: &Value, places: &Places, setup: &Setup, p: &HostParams) -> Result<Zeroizing<String>, HostFail> {
    let pass = password(&p.password, "password")?;
    let secrets = profile::open(&places.profile, &pass, setup.kdf_min_log_n)?;
    if !secrets.backup_pending {
        return Err(fail(-32056, "backup_not_pending", ""));
    }
    phrase_answer(id, &secrets.seed)
}

impl Host {
    fn lease(&self) -> Result<Arc<profile::Lease>, HostFail> {
        match &self.runner {
            Some(wallet) => Ok(Arc::clone(&wallet.lease)),
            None => Ok(Arc::new(profile::Lease::acquire(&self.places.profile)?)),
        }
    }

    fn words_due(&self) -> bool {
        self.runner.as_ref().is_some_and(|wallet| wallet.words_due.load(Ordering::SeqCst))
    }

    fn status(&self) -> Value {
        let state = if self.window_suspended {
            "locked"
        } else if self.runner.is_some() {
            "unlocked"
        } else if profile::exists(&self.places.profile) {
            "locked"
        } else {
            "none"
        };
        // Only the open worker identifies the active wallet. The on-disk
        // network is an unauthenticated hint for the locked login screen.
        let network = match &self.runner {
            Some(wallet) => Some(wallet.network),
            None => profile::network(&self.places.profile).ok(),
        }.map(Network::name);
        let chain: chain::ChainReport = self.chain_report.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        json!({
            "api_version": HOST_API_VERSION,
            "profile": state,
            "ui_scope": self.runner.as_ref().filter(|_| state == "unlocked")
                .map(|wallet| session::ui_directory(&wallet.instance)),
            "network": network,
            // what a copy of the profile and its guard would have to come
            // with to pass for the original
            "guard_binding": session::guard_binding(&self.places),
            "profile_storage_shared": session::profile_storage_shared(&self.places, self.runner.as_ref().map(|wallet| &wallet.instance)),
            // nothing is received until the owner has written the words down
            "words_due": self.words_due(),
            "copy_stopped": self.runner.as_ref().is_some_and(|wallet| wallet.copy_stopped.load(Ordering::SeqCst)),
            "short_password": self.runner.as_ref().is_some_and(|wallet| wallet.short_password),
            // where the rollback guards are kept, for the window to show: a
            // place on this computer, not a secret
            "guard_dir": session::shown_guard_root(&self.places, self.runner.as_ref().map(|wallet| &wallet.instance)).to_string_lossy(),
            "transport": self.transport_status(),
            "connection": self.connection_status(),
            // its state is the wallet's to ask: `paycore.onion.status`
            "onion": { "configured": self.places.onion.is_some() },
            // the owner's switch: with it set nothing here uses Tor
            "tor_off": chain::tor_is_off(&self.places.tor),
            "direct_post": self.places.tor.way().map_or_else(
                || self.places.chain.as_ref().is_some_and(|chain| chain.direct_post),
                |way| way == connection::Way::Direct,
            ),
            // how many Tor bridges the helper processes are given when they start
            "tor_bridges": { "lines": tor_bridges::count(&self.places.tor.bridge_text()), "usable": self.places.tor.bridge_text() != tor_bridges::UNUSABLE },
            "chain": {
                "configured": self.places.chain.is_some(),
                "phase": phase_name(chain.phase),
                "error": chain.error,
                "problem": chain.problem,
                "starts": chain.starts,
                "failures": chain.failures,
            },
        })
    }

    fn transport_status(&self) -> Value {
        let report = self.report.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let nostr = self.places.nostr.as_ref();
        let launcher = nostr.filter(|nostr| nostr.enabled).map(|nostr| &nostr.launcher);
        let active = launcher.map(Launcher::active_relays);
        let route = self.places.tor.way();
        let direct = self.places.tor.route().is_some_and(|route| route.nostr_direct());
        json!({
            "available": nostr.is_some(),
            "configured": launcher.is_some(),
            "route_settings": nostr.and_then(|nostr| nostr.preferences.as_ref()).map(RelayPreferences::to_value),
            "direct_chat": launcher.is_some_and(|l| route.map_or(l.direct_chat, |_| direct)),
            "socks_chat": route.is_none() && launcher.is_some_and(|l| !l.socks_proxy.is_empty()),
            "payments_without_tor": launcher.is_some_and(|l| route.map_or(l.payments_without_tor, |_| direct)),
            "relay_count": active.as_ref().map_or(0, |(payment, _)| payment.lines().count()),
            "chat_relay_count": active.as_ref().map_or(0, |(_, chat)| chat.lines().count()),
            "phase": phase_name(report.phase),
            "error": report.error,
            // The helper prefixes failures local to a relay group. Older helpers
            // have a single unscoped problem, which conservatively affects both.
            "problem_channel": report.problem.as_deref().map(|s| {
                if s.starts_with("Payments: ") { "payments" }
                else if s.starts_with("Chat: ") { "chat" }
                else { "both" }
            }),
            "problem": report.problem,
            "notice": report.notice,
            "starts": report.starts,
            "failures": report.failures,
        })
    }

    fn connection_status(&self) -> Value {
        let Some(route) = self.places.tor.route() else { return Value::Null };
        let network = self.connection_network().map(Network::name);
        let nostr = self.places.nostr.as_ref();
        let mut view = route.view();
        if let Some(fields) = view.as_object_mut() {
            let witnesses = self.runner.as_ref().map(|w| w.witnesses).unwrap_or_default();
            fields.insert("board_route".into(), json!(route.board_choice.map(|m| m.effective(witnesses.board))));
            fields.insert("exchange_route".into(), json!(route.exchange_choice.map(|m| m.effective(witnesses.exchange))));
            let checked = route.checked.as_ref().filter(|check| {
                network.is_none_or(|name| check.network == name)
                    && check.endpoints == self.connection_endpoints(&check.network)
            }).map(|check| check.at);
            fields.insert("checked".into(), json!(checked));
            fields.insert("revision".into(), json!(self.connection_revision));
            fields.insert("network".into(), json!(network));
            let usable = nostr.filter(|n| n.enabled && !n.launcher.invalid_preferences);
            fields.insert("nostr_enabled".into(), json!(usable.is_some()));
            fields.insert("relay".into(), json!(nostr.map(|n| &n.launcher.relay)));
            fields.insert("chat_relay".into(), json!(nostr.map(|n| &n.launcher.chat_relay)));
            fields.insert("temporary_sync".into(), json!(self.places.tor.temporary_sync()));
            let candidates = usable.map_or_else(Vec::new, |n|
                connection::RelaySelection::candidates(&n.launcher.relay, &n.launcher.chat_relay));
            fields.insert("probe_relays".into(), json!(candidates));
            let verified = route.verified_relays.as_ref().filter(|selection|
                usable.is_some_and(|n| selection.matches(&n.launcher.relay, &n.launcher.chat_relay)));
            fields.insert("verified_relays".into(), json!(verified.map(|selection| &selection.relays)));
            let active = usable.map(|n| n.launcher.active_relays());
            fields.insert("active_relay".into(), json!(active.as_ref().map(|(payment, _)| payment)));
            fields.insert("active_chat_relay".into(), json!(active.as_ref().map(|(_, chat)| chat)));
            fields.insert("peers".into(), json!(self.places.chain.as_ref().map(|chain| &chain.peers)));
        }
        view
    }

    fn reload_locked_connection(&mut self, lease: Option<&profile::Lease>) {
        if self.runner.is_some() || self.connection_on_disk.is_none() {
            return;
        }
        let profile = &self.places.profile;
        let saved = match lease {
            Some(lease) => connection::open_locked(profile, lease),
            None => connection::open(profile),
        };
        if self.connection_on_disk.as_ref() != Some(&saved) {
            self.connection_revision = self.connection_revision.saturating_add(1).max(saved.revision);
            self.places.tor.replace_route(saved.clone());
            self.connection_on_disk = Some(saved);
        }
    }

    fn connection_network(&self) -> Option<Network> {
        self.runner.as_ref().map(|wallet| wallet.network)
            .or_else(|| profile::network(&self.places.profile).ok())
    }

    fn connection_endpoints(&self, network: &str) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let nostr = self.places.nostr.as_ref().filter(|value| value.enabled);
        let endpoints = json!([
            network,
            self.places.chain.as_ref().map(|chain| &chain.peers),
            nostr.map(|value| (&value.launcher.relay, &value.launcher.chat_relay)),
        ]);
        Sha256::digest(endpoints.to_string()).into()
    }

    fn stop_temporary_sync(&mut self) -> Result<(), HostFail> {
        // Close the temporary gate before waiting for a busy worker. The
        // Pending route cannot restart payment services. A permanent route
        // has no lease, so suspending its window leaves its workers alone.
        if !self.places.tor.set_temporary_sync(false) { return Ok(()); }
        self.connection_revision = self.connection_revision.saturating_add(1);
        if let Some(wallet) = &self.runner {
            let stopped = wallet.runner.reconfigure_network(|| Ok(())).map_err(HostFail::from)
                .and_then(|r| r.map_err(profile_io));
            if stopped.is_err() { self.lock(); }
            return stopped;
        }
        Ok(())
    }

    fn configure_connection(&mut self, p: &HostParams) -> Result<Value, HostFail> {
        self.reload_locked_connection(None);
        let current = self.places.tor.route().ok_or_else(|| bad_params("unified connection is not available"))?;
        let action = p.action.as_deref().unwrap_or("status");
        if (p.board_route.is_some() || p.exchange_route.is_some())
            && !matches!(action, "services" | "direct" | "tor" | "checking" | "route_profile")
        {
            return Err(bad_params("unexpected service route"));
        }
        if action == "status" {
            return Ok(self.connection_status());
        }
        self.require_unchanged_connection(p, &current)?;
        if action == "renew_temporary_sync" {
            return self.renew_temporary_sync(p);
        }
        let revision = self.connection_revision.checked_add(1).ok_or_else(|| bad_params("connection revision exhausted"))?;
        if action == "stop_temporary_sync" {
            self.stop_temporary_sync()?;
            return Ok(self.connection_status());
        }
        let temporary_sync = p.temporary_sync == Some(true);
        if temporary_sync && (action != "checking" || current.way != connection::Way::Pending || p.consent != Some(true)) {
            return Err(bad_params("temporary direct chain sync needs explicit consent and a pending route"));
        }
        let checked = self.applied_connection_check(p, action)?;
        if temporary_sync && p.sync_over_tor.unwrap_or(current.sync_over_tor) && p.temporary_only != Some(true) {
            return Err(bad_params("direct startup is not allowed with Tor-only sync"));
        }
        if p.nostr_direct.is_some() && !matches!(action, "checking" | "tor" | "nostr_route" | "services") {
            return Err(bad_params("unexpected Nostr route"));
        }
        let profile = Self::requested_route_profile(p, action)?;
        if action == "route_profile" {
            return self.select_route_profile(p, &current, profile, revision);
        }
        let nostr_direct_at = Self::requested_nostr_direct(p, &current)?;
        if action == "services" {
            let next = Self::service_routes(current, p, revision, nostr_direct_at)?;
            return self.install_choices(p, next, revision, false);
        }
        let explicit = current.way.uses_tor() && p.expected_revision.is_some() && p.confirmed == Some(true);
        if matches!(action, "checking" | "tor") && current.sync_over_tor && p.sync_over_tor == Some(false)
            && (p.expected_revision.is_none() || p.confirmed != Some(true))
        {
            return Err(bad_params("direct sync needs explicit consent and a current revision"));
        }
        if action == "glaux_resume" {
            return self.resume_glaux_route(current, p.expected_revision.is_some() && p.confirmed == Some(true), revision);
        }
        if matches!(action, "board_route" | "exchange_route") {
            return self.set_module_route(p, action, current, explicit, revision);
        }
        let current = if matches!(action, "nostr_route" | "sync_over_tor") && current.route_profile != connection::RouteProfile::Custom {
            if !explicit { return Err(bad_params("select custom routing before editing individual routes")); }
            current.individual(revision)
        } else { current };
        if action == "nostr_route" {
            return self.set_nostr_route(p, current, nostr_direct_at, revision);
        }
        if action == "sync_over_tor" {
            return self.set_sync_over_tor(p, &current, explicit, revision);
        }
        let mut next = Self::route_for_action(p, action, &current, revision, checked)?;
        self.bind_verified_relays(p, &mut next)?;
        // Persist the wizard choice before starting any chain worker. In particular,
        // never publish a Tor route with the old default while waiting for a second RPC.
        next.inherit_profile(&current);
        if matches!(action, "checking" | "tor") {
            next.sync_over_tor = p.sync_over_tor.unwrap_or(next.sync_over_tor);
            if p.nostr_direct.is_some() {
                next.nostr_direct_at = nostr_direct_at;
            }
        }
        let next = Self::settle_route_profile(next, profile, revision)?;
        self.install_choices(p, next, revision, temporary_sync)
    }

    fn service_routes(
        current: connection::Route, p: &HostParams, revision: u64, nostr_direct_at: Option<u64>,
    ) -> Result<connection::Route, HostFail> {
        if current.way == connection::Way::Pending || p.expected_revision.is_none() || p.confirmed != Some(true) {
            return Err(bad_params("service choices require confirmation of a current route"));
        }
        let mut next = current;
        if p.sync_over_tor.is_some() || p.nostr_direct.is_some() {
            if !next.way.uses_tor() {
                return Err(bad_params("choose a Tor connection before editing sync and Nostr"));
            }
            next.sync_over_tor = p.sync_over_tor.unwrap_or(next.sync_over_tor);
            next.nostr_direct_at = nostr_direct_at;
        }
        let modes = [p.board_route, p.exchange_route];
        let breaks_preset = match next.route_profile {
            connection::RouteProfile::AllTor => modes.contains(&Some(connection::ServiceRoute::Direct)),
            connection::RouteProfile::Address => modes.contains(&Some(connection::ServiceRoute::Tor)),
            connection::RouteProfile::Custom => false,
        };
        if !next.profile_matches() || breaks_preset {
            next = next.individual(revision);
        }
        next.revision = revision;
        Ok(next)
    }

    /// Persist the entire form in the same atomic write and generation change as the route.
    fn install_choices(
        &mut self, p: &HostParams, mut next: connection::Route, revision: u64, temporary_sync: bool,
    ) -> Result<Value, HostFail> {
        let witnesses = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?.witnesses;
        Self::apply_choices(&mut next, p, witnesses)?;
        self.install_connection(next, revision, temporary_sync)
    }

    fn apply_choices(
        next: &mut connection::Route, p: &HostParams, witnesses: module_file::RouteWitnesses,
    ) -> Result<(), HostFail> {
        use connection::{RouteProfile, ServiceChoice, ServiceRoute, Way};
        for (selected, witness, slot) in [
            (p.board_route, witnesses.board, &mut next.board_choice),
            (p.exchange_route, witnesses.exchange, &mut next.exchange_choice),
        ] {
            let Some(mode) = selected else { continue };
            if p.expected_revision.is_none() || p.confirmed != Some(true) {
                return Err(bad_params("confirm the service routes and their current revision"));
            }
            *slot = Some(match mode {
                ServiceRoute::Off => ServiceChoice::Off,
                ServiceRoute::Tor if next.way != Way::Direct => ServiceChoice::Tor,
                ServiceRoute::Direct if next.route_profile != RouteProfile::AllTor => ServiceChoice::Direct(
                    witness.ok_or_else(|| fail(-32049, "connection_io", "service consent cannot be saved on this device"))?,
                ),
                _ => return Err(bad_params("service route conflicts with the selected profile")),
            });
        }
        Ok(())
    }

    /// The clock a connection change is stamped with.
    fn connection_clock() -> Result<u64, HostFail> {
        connection::timestamp().ok_or_else(|| bad_params("the connection needs a usable device clock"))
    }

    /// A change needs an open wallet and the connection the caller saw.
    fn require_unchanged_connection(&self, p: &HostParams, current: &connection::Route) -> Result<(), HostFail> {
        self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        if p.expected_revision.is_some_and(|revision| revision != self.connection_revision)
            || p.expected_way.is_some_and(|way| way != current.way)
        {
            return Err(fail(-32049, "connection_changed", "the connection was changed before applying this result"));
        }
        Ok(())
    }

    fn renew_temporary_sync(&mut self, p: &HostParams) -> Result<Value, HostFail> {
        if p.expected_revision.is_none() {
            return Err(bad_params("renewing temporary sync requires the current revision"));
        }
        if !self.places.tor.renew_temporary_sync() {
            return Err(fail(-32049, "connection_changed", "temporary sync is no longer active"));
        }
        Ok(self.connection_status())
    }

    /// The result of a connection check that a "tor" action applies, if any.
    fn applied_connection_check(&self, p: &HostParams, action: &str) -> Result<Option<connection::Checked>, HostFail> {
        if action == "tor" && p.checked == Some(true) {
            let network = p.network.as_deref().or(self.connection_network().map(Network::name)).unwrap_or("main");
            if !matches!(network, "main" | "test") || self.connection_network().is_some_and(|active| active.name() != network) {
                return Err(bad_params("the connection check used a different Grin network"));
            }
            if self.places.nostr.as_ref().filter(|n| n.enabled).is_some_and(|n| {
                saved_relay_preferences(&self.places.profile) != n.preferences
            }) {
                return Err(fail(-32049, "connection_changed", "the relay settings changed before applying this result"));
            }
            Ok(Some(connection::Checked { at: Self::connection_clock()?, network: network.to_string(), endpoints: self.connection_endpoints(network) }))
        } else {
            Ok(None)
        }
    }

    fn requested_route_profile(p: &HostParams, action: &str) -> Result<Option<connection::RouteProfile>, HostFail> {
        use connection::{RouteProfile, Way};
        match p.route_profile {
            Some(id) if matches!(action, "checking" | "route_profile") && p.expected_revision.is_some() =>
                Ok(Some(RouteProfile::from_id(id).ok_or_else(|| bad_params("unknown route profile"))?)),
            // Start direct sync and plain Tor in one write, without claiming a successful
            // probe or granting other services access. require_unchanged_connection has
            // matched the pending way and revision. Route::tor checks the bridge text.
            Some(id) if action == "tor" && id == RouteProfile::Address as u8
                && p.expected_way == Some(Way::Pending) && p.expected_revision.is_some()
                && p.way == Some(Way::Tor) && p.checked == Some(false)
                && p.sync_over_tor == Some(false) && p.nostr_direct == Some(true)
                && p.consent == Some(true) && p.confirmed == Some(true)
                && p.temporary_only != Some(true) && p.board_route.is_none() && p.exchange_route.is_none() =>
                Ok(Some(RouteProfile::Address)),
            Some(_) => Err(bad_params("unexpected route profile")),
            None => Ok(None),
        }
    }

    fn select_route_profile(
        &mut self, p: &HostParams, current: &connection::Route, profile: Option<connection::RouteProfile>, revision: u64,
    ) -> Result<Value, HostFail> {
        let selected = profile.filter(|_| p.confirmed == Some(true))
            .ok_or_else(|| bad_params("route profile needs confirmation"))?;
        let next = current.select_profile(selected, revision, Self::connection_clock()?)
            .ok_or_else(|| bad_params("choose a Tor route before setting a profile"))?;
        self.install_choices(p, next, revision, false)
    }

    /// When the direct Nostr exception was granted: now, never, or as saved.
    fn requested_nostr_direct(p: &HostParams, current: &connection::Route) -> Result<Option<u64>, HostFail> {
        match p.nostr_direct {
            Some(true) if p.expected_revision.is_some() && p.confirmed == Some(true) => Ok(Some(Self::connection_clock()?)),
            Some(true) => Err(bad_params("direct Nostr needs explicit consent and a current revision")),
            Some(false) => Ok(None),
            None => Ok(current.nostr_direct_at),
        }
    }

    fn resume_glaux_route(&mut self, current: connection::Route, explicit: bool, revision: u64) -> Result<Value, HostFail> {
        if !explicit {
            return Err(bad_params("resuming GlauxMail needs confirmation and a current revision"));
        }
        let next = current.resume_glaux(revision)
            .ok_or_else(|| bad_params("GlauxMail is not paused by the current route"))?;
        self.install_connection(next, revision, false)
    }

    fn set_module_route(
        &mut self, p: &HostParams, action: &str, current: connection::Route, explicit: bool, revision: u64,
    ) -> Result<Value, HostFail> {
        if (action == "board_route" && current.board_choice.is_some())
            || (action == "exchange_route" && current.exchange_choice.is_some())
        {
            return Err(bad_params("use the connection form to change the route"));
        }
        let direct = p.enabled.filter(|_| explicit).ok_or_else(|| bad_params("choose a current module route"))?;
        let next = current.with_module_route(revision, action == "board_route", direct);
        self.install_connection(next, revision, false)
    }

    fn set_nostr_route(
        &mut self, p: &HostParams, current: connection::Route, nostr_direct_at: Option<u64>, revision: u64,
    ) -> Result<Value, HostFail> {
        if !current.way.uses_tor() || p.nostr_direct.is_none() || p.expected_revision.is_none() {
            return Err(bad_params("choose a Tor route before setting a Nostr exception"));
        }
        let mut next = current;
        next.revision = revision;
        next.nostr_direct_at = nostr_direct_at;
        next.route_profile = connection::RouteProfile::Custom;
        self.install_connection(next, revision, false)
    }

    fn set_sync_over_tor(
        &mut self, p: &HostParams, current: &connection::Route, explicit: bool, revision: u64,
    ) -> Result<Value, HostFail> {
        let on = p.enabled.filter(|_| explicit).ok_or_else(|| bad_params("choose a current Tor sync route"))?;
        let next = current.with_sync_over_tor(revision, on);
        self.install_connection(next, revision, false)
    }

    /// The route the wizard actions ("direct", "checking", "offline", "tor") ask for.
    fn route_for_action(
        p: &HostParams, action: &str, current: &connection::Route, revision: u64, checked: Option<connection::Checked>,
    ) -> Result<connection::Route, HostFail> {
        use connection::Route;
        match action {
            "direct" if p.consent == Some(true) => Route::direct(revision, Self::connection_clock()?, p.decline_automatic == Some(true)),
            "checking" if current.way == connection::Way::Pending => Some(Route::pending_answered(revision)),
            "offline" => Some(Route::pending_answered(revision)),
            "tor" => Route::tor(
                p.way.ok_or_else(|| bad_params("missing Tor connection mode"))?,
                p.bridges.clone().ok_or_else(|| bad_params("missing bridge configuration"))?,
                revision,
                checked,
            ),
            _ => None,
        }.ok_or_else(|| bad_params("invalid route or missing direct connection consent"))
    }

    fn bind_verified_relays(&self, p: &HostParams, next: &mut connection::Route) -> Result<(), HostFail> {
        if let Some(relays) = &p.verified_relays {
            let launcher = self.places.nostr.as_ref().filter(|n| n.enabled && !n.launcher.invalid_preferences)
                .map(|n| &n.launcher)
                .filter(|_| next.way.uses_tor() && next.checked.is_some())
                .ok_or_else(|| bad_params("verified relays require a checked Tor route with Nostr enabled"))?;
            next.verified_relays = Some(connection::RelaySelection::new(relays.clone(), &launcher.relay, &launcher.chat_relay)
                .ok_or_else(|| bad_params("verified relays differ from the connection check candidates"))?);
        }
        Ok(())
    }

    fn settle_route_profile(
        mut next: connection::Route, profile: Option<connection::RouteProfile>, revision: u64,
    ) -> Result<connection::Route, HostFail> {
        if let Some(profile) = profile {
            next.apply_profile(profile);
            if !next.profile_matches() { return Err(bad_params("profile does not match routes")); }
        } else if !next.profile_matches() {
            // Editing just sync or Nostr while returning to Tor must keep the
            // preset's policy for every other service, including GlauxMail.
            next = next.individual(revision);
        }
        Ok(next)
    }

    fn install_connection(&mut self, next: connection::Route, revision: u64, temporary_sync: bool) -> Result<Value, HostFail> {
        use connection::Route;
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let path = connection::path(&self.places.profile).ok_or_else(|| bad_params("no connection settings path"))?;
        let _lease = self.lease()?;
        if self.connection_on_disk.as_ref() != Some(&connection::load(&path)) {
            return Err(fail(-32049, "connection_changed", "the saved connection was changed by another window"));
        }
        let gate = self.places.tor.clone();
        let refresh = gate.route().is_some_and(|saved| next.refreshes_check_of(&saved));
        // Only a helper whose own route changes is started anew.
        let kept = gate.route().map_or_else(Kept::default, |old| kept_helpers(&old, &next, gate.keeps_chain(&next)));
        let path_to_save = path.clone();
        let install = move || {
            let saved = connection::save(&path_to_save, &next);
            if saved.is_err() { connection::withdraw_direct(&path_to_save, &next); }
            // A failed write never authorizes a new route or resumes the old
            // direct route after the user requested a change. Nothing is kept then.
            let (route, kept) = if saved.is_ok() {
                (next, kept)
            } else {
                (Route::pending(revision), Kept::default())
            };
            gate.install_route(route, kept);
            if saved.is_ok() && temporary_sync {
                gate.set_temporary_sync(true);
            }
            saved
        };
        let installed = if refresh {
            match install() {
                Ok(()) => Ok(()),
                // A failed save selected Pending. Stop the old helpers as for a route change.
                Err(error) => wallet.runner.reconfigure_network(move || Err(error))?,
            }
        } else {
            wallet.runner.reconfigure_changed(kept, install)?
        };
        self.connection_on_disk = Some(connection::load(&path));
        self.connection_revision = revision;
        installed.map_err(|_| fail(-32049, "connection_io", "the connection settings could not be saved"))?;
        Ok(self.connection_status())
    }

    fn reconfigure_nostr(&mut self, p: &HostParams) -> Result<Value, HostFail> {
        let enabled = p.enabled.ok_or_else(|| bad_params("enabled: missing"))?;
        let Some(previous) = self.places.nostr.as_ref() else {
            return if enabled { Err(bad_params("Nostr is unavailable")) } else { Ok(self.transport_status()) };
        };
        let saved = saved_relay_preferences(&self.places.profile);
        let invalid = enabled && saved.is_none();
        let changed = enabled && p.route_settings.as_ref().is_some_and(|expected| {
            RelayPreferences::from_value(expected).ok().as_ref() != saved.as_ref()
        });
        let mut next = previous.clone();
        next.configure(enabled && !invalid && !changed, saved, false);
        let replace = previous.enabled != next.enabled
            || (next.enabled && (previous.preferences != next.preferences
                || previous.launcher.direct_chat != next.launcher.direct_chat));
        if replace {
            self.connection_revision = self.connection_revision.saturating_add(1);
        }
        let mut stale = false;
        if let Some(wallet) = self.runner.as_ref().filter(|_| replace) {
            let factory = next.enabled.then(|| session::nostr_factory(
                &self.places.profile, &wallet.instance, &next.launcher, self.report.clone(),
            )).transpose();
            match factory {
                Ok(factory) => {
                    let signal = next.enabled.then(|| session::signal_factory(
                        &self.places.profile, &wallet.instance, &next.launcher,
                    )).flatten();
                    let recheck = next.enabled;
                    let profile = self.places.profile.clone();
                    let approved = next.preferences.clone();
                    // The old helper may be completing a network request. Read
                    // the file again after it has stopped and before opening a
                    // connection on the saved route.
                    stale = !wallet.runner.replace_nostr(factory, signal, move || {
                        !recheck || saved_relay_preferences(&profile) == approved
                    })?;
                    next.enabled &= !stale;
                }
                Err(error) => {
                    wallet.runner.replace_nostr(None, None, || true)?;
                    next.enabled = false;
                    self.places.nostr = Some(next);
                    return Err(error.into());
                }
            }
        }
        self.places.nostr = Some(next);
        if invalid || changed || stale {
            return Err(bad_params("the saved messenger settings cannot be confirmed"));
        }
        Ok(self.transport_status())
    }

    fn network(&self, p: &HostParams) -> Result<Network, HostFail> {
        let name = p.network.as_deref().ok_or_else(|| bad_params("network: missing"))?;
        match Network::from_name(name) {
            Some(Network::Automated) if !self.setup.allow_automated => Err(bad_params("network: unknown")),
            Some(network) => Ok(network),
            None => Err(bad_params("network: unknown")),
        }
    }

    fn check_profile_replacement(&self) -> Result<(), HostFail> {
        if app_layout::is_collection_anchor(&self.places.profile) {
            return Err(fail(-32049, "collection_anchor", "wallet 1 identifies the collected folder"));
        }
        Ok(())
    }

    /// Make the journal and then the profile file of a new profile around
    /// `seed`. The profile stays locked. `restored`: the seed was brought
    /// by the user and may have a history. `copy`: what a transfer file adds.
    fn make_profile(&mut self, p: &HostParams, seed: Zeroizing<Vec<u8>>, restored: bool, copy: Option<WalletSnapshot>)
        -> Result<Option<Restored>, HostFail>
    {
        self.check_profile_replacement()?;
        let lease = self.lease()?;
        if profile::exists(&self.places.profile) {
            return Err(ProfileError::Exists.into());
        }
        let pass = creation_password(p, &self.setup)?;
        let secrets = Secrets {
            network: self.network(p)?,
            seed,
            root: random::<32>()?,
            guard_wrap: random::<32>()?,
            instance: *random::<16>()?,
            account: 0,
            backup_pending: !restored && p.require_backup_confirmation,
        };
        // sealed first: a password or seed that cannot be sealed leaves nothing behind
        let text = Zeroizing::new(profile::seal(&secrets, &pass, self.setup.kdf_log_n)?);
        let pending = session::creation::UnpublishedProfile::begin(&lease, &self.places, &secrets.instance, &text)
            .map_err(profile_io)?;
        let (places, setup) = (self.places.clone(), self.setup);
        let from = if restored { search_from(p.born, secrets.network != Network::Main)? } else { None };
        let extra = match self.setup.after_create {
            Some(_) => p.test.clone().unwrap_or(Value::Null),
            None => Value::Null,
        };
        let board_settings = board::settings(&self.places, &secrets);
        #[cfg(feature = "exchange-orkoswap")]
        let exchange_settings = exchange::settings(&self.places, &secrets);
        session::creation::checkpoint(&extra, "after_marker");
        // on a thread of its own: the chain selection of that thread and
        // the keychain end with it
        let made = thread::Builder::new()
            .name("paycore-create".into())
            .spawn(move || {
                session::create(&secrets, &places, &setup, &extra, restored, from, copy.as_ref(), pending)
                    .map(|(profile, taken)| (profile, taken, extra))
            })
            .map_err(|_| fail(-32049, "profile_io", "no thread"))?
            .join()
            .map_err(|_| fail(-32049, "profile_io", "creation failed"))?;
        let (unpublished, taken, extra) = made?;
        session::creation::checkpoint(&extra, "before_vault");
        if self.connection_on_disk.is_some() {
            connection::initialize_new(&self.places.profile, &lease).map_err(profile_io)?;
        }
        lease.write_new(&text)?;
        // The vault has committed. Failure of an optional module must not
        // report failed wallet creation or be retried on a later unlock.
        if board_settings.and_then(board::initialize_new).is_err() {
            eprintln!("fly-paycore-host: new profile saved with classifieds unavailable");
        }
        #[cfg(feature = "exchange-orkoswap")]
        if exchange_settings.and_then(exchange::initialize_new).is_err() {
            eprintln!("fly-paycore-host: new profile saved with the exchange off");
        }
        session::creation::checkpoint(&extra, "after_vault");
        unpublished.published();
        Ok(taken)
    }

    fn unlock_secrets(&self, lease: &profile::Lease, pass: &[u8]) -> Result<(Secrets, fly_paycore_bridge::PersonRoutes, Option<contact_v2::Display>), HostFail> {
        let opened = self.opened_for_session(pass)?;
        let (routes, display) = contact_v2::check_active(lease, &opened).map_err(ProfileError::Damaged)?;
        Ok((opened.secrets, routes, display))
    }

    fn unlock(&mut self, p: &HostParams) -> Result<Value, HostFail> {
        if self.window_suspended && self.runner.is_some() {
            let pass = password(&p.password, "password")?;
            let lease = self.lease()?;
            let (secrets, _, display) = self.unlock_secrets(&lease, &pass)?;
            if p.setup_pending == Some(true) || p.reset_guard == Some(true) {
                // A setup or guard reset needs an ordinary, fully closed session.
                return Err(fail(-32045, "already_unlocked", ""));
            }
            // The window was left: payouts are not on again by themselves.
            // A window locked for want of use did not hold them.
            if self.runner.as_ref().is_some_and(|wallet| wallet.held.load(Ordering::SeqCst)) { self.end_payouts()?; }
            // only now the window is open: an earlier return leaves the contacts closed
            if let Some(wallet) = &self.runner {
                *wallet.contact_display.lock().map_err(|_| bad_params("display unavailable"))? = display;
            }
            if let Some(wallet) = &self.runner { wallet.held.store(false, Ordering::SeqCst); }
            self.window_suspended = false;
            return Ok(json!({"resumed": true, "word_count": word_count(&secrets.seed), "words_due": self.words_due()}));
        }
        if self.runner.is_some() {
            return Err(fail(-32045, "already_unlocked", ""));
        }
        let pass = password(&p.password, "password")?;
        let lease = self.lease()?;
        let (mut secrets, mut routes, mut display) = self.unlock_secrets(&lease, &pass)?;
        if display.is_none() && (secrets.network != Network::Automated || tested_book()) {
            // Once in the life of a profile. A failure leaves it as it was, or
            // already changed: it is read again to know which. The wallet opens
            // all the same, only the contacts go on asking for the password.
            if contact_v2::prepare(&lease, &pass, self.setup.kdf_min_log_n, (secrets.network, secrets.instance)).is_err() {
                eprintln!("fly-paycore-host: the contact book was not prepared");
            }
            (secrets, routes, display) = self.unlock_secrets(&lease, &pass)?;
        }
        self.reload_locked_connection(Some(&lease));
        if secrets.network == Network::Automated && !self.setup.allow_automated {
            return Err(ProfileError::Damaged("network").into());
        }
        if p.setup_pending == Some(true) {
            let current = self.places.tor.route().ok_or_else(|| bad_params("unmanaged connection"))?;
            let path = connection::path(&self.places.profile).ok_or_else(|| bad_params("missing connection path"))?;
            let revision = self.connection_revision.checked_add(1)
                .ok_or_else(|| bad_params("connection revision exhausted"))?;
            // We hold the profile lease. No helper has started. A failed save
            // aborts unlock, and a crash after it leaves the wallet offline.
            let mut pending = connection::Route::pending(revision);
            pending.inherit_profile(&current);
            connection::save(&path, &pending)
                .map_err(|_| fail(-32049, "connection_io", "the connection settings could not be saved"))?;
            self.places.tor.replace_route(pending.clone());
            self.connection_on_disk = Some(pending);
            self.connection_revision = revision;
        }
        let network = secrets.network;
        let instance = secrets.instance;
        let words = word_count(&secrets.seed);
        let copy_key = transfer::copies::Key::derive(&secrets.seed, network);
        let reset = p.reset_guard.unwrap_or(false);
        let (places, setup, report, out) = (self.places.clone(), self.setup, self.report.clone(), self.out.clone());
        let chain_report = self.chain_report.clone();
        type Opening = Result<(Opened, Option<other_coins::Addresses>), Fail>;
        let slot: Arc<Mutex<Option<Opening>>> = Arc::new(Mutex::new(None));
        let told = slot.clone();
        let transfer = transfer::Slot::default();
        let worker_slot = transfer.clone();
        let contact_slot = contact_v2::Slot::default();
        let contact_worker = contact_slot.clone();
        let contact_display = Arc::new(Mutex::new(display));
        let contacts = contact_v2::Access {
            lease: Arc::clone(&lease), display: Arc::clone(&contact_display), session: (network, instance),
        };
        let held = Arc::new(AtomicBool::new(false));
        let worker_held = held.clone();
        let words_due = Arc::new(AtomicBool::new(secrets.backup_pending));
        let worker_due = Arc::clone(&words_due);
        let copy_stopped = Arc::new(AtomicBool::new(false));
        let worker_copy = Arc::clone(&copy_stopped);
        let started = Runner::start_with_services(
            move || {
                let (session, addresses) = other_coins::alongside_open(&secrets.seed, || {
                    session::open(&secrets, &places, &setup, reset, &report, &chain_report, routes)
                });
                let (bridge, outcome) = match session {
                    Ok((mut bridge, opened)) => {
                        bridge.set_payouts_hold(worker_held);
                        bridge.close_receiving_while(worker_due);
                        (Ok((bridge, modules::Modules::new(&places, &secrets, worker_slot, opened.witnesses,
                            contact_worker, contacts, worker_copy))), Ok((opened, addresses)))
                    }
                    Err(why) => (Err(String::new()), Err(why)),
                };
                if let Ok(mut slot) = told.lock() {
                    *slot = Some(outcome);
                }
                bridge
            },
            self.setup.tick,
            Box::new(move |note| out.event(note)),
        );
        let outcome = slot.lock().ok().and_then(|mut s| s.take());
        match (started, outcome) {
            (Ok(runner), Some(Ok((opened, other_addresses)))) => {
                if opened.nostr_settings_changed {
                    if let Some(nostr) = self.places.nostr.as_mut() {
                        nostr.enabled = false;
                    }
                }
                self.runner = Some(OpenWallet {
                    contact_display,
                    contact_slot,
                    transfer,
                    copy_key,
                    runner, lease, network, instance, short_password: short_password(&p.password),
                    witnesses: opened.witnesses,
                    own_point: opened.own_point,
                    other_addresses,
                    held,
                    words_due,
                    copy_stopped,
                });
                Ok(json!({
                    "guard": guard_name(opened.guard),
                    "guard_key": origin_name(opened.guard_key),
                    "recovered": opened.recovered,
                    "word_count": words,
                    "words_due": self.words_due(),
                }))
            }
            (_, Some(Err(why))) => Err(why.into()),
            _ => Err(fail(-32049, "profile_io", "the profile could not be opened")),
        }
    }

    fn lock(&mut self) {
        self.window_suspended = false;
        self.payouts_on = false;
        if let Some(wallet) = self.runner.take() {
            // nothing more is accepted by itself while the worker ends
            wallet.held.store(true, Ordering::SeqCst);
            // returns when the worker, the core and the transport are gone
            wallet.runner.stop();
            self.places.tor.set_temporary_sync(false);
            self.connection_revision = self.connection_revision.saturating_add(1);
        }
    }

    fn checkpoint_tool(&self, operation: &str, unavailable: &'static str) -> Result<Command, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let program = self.places.chain.as_ref()
            .ok_or_else(|| fail(-32033, unavailable, ""))?;
        let mut command = Command::new(&program.program);
        command.arg(operation).arg(wallet.network.name())
            .stdin(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        Ok(command)
    }

    fn checkpoint_command(&self, operation: &str, unavailable: &'static str) -> Result<Command, HostFail> {
        let mut command = self.checkpoint_tool(operation, unavailable)?;
        // Only this unlocked instance chooses the destination and network.
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        command.arg(session::chain_dir(&self.places.profile, &wallet.instance));
        Ok(command)
    }

    fn host_call(&mut self, method: &str, id: &Value, line: &str) -> Zeroizing<String> {
        if let Some(op) = method.strip_prefix("host.contact_v2.") {
            return answer(id, contact_v2::rpc::call(self, op, line));
        }
        if method == "host.profile.export_transfer" {
            return answer(id, transfer::export(self, line));
        }
        if method == "host.profile.verify_transfer" {
            return answer(id, transfer::verify(self, line));
        }
        let request: HostRequest = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(error) => return answer(id, Err(unread_params(&error))),
        };
        let p = request.params.unwrap_or_default();
        let result = match method {
            "host.window.suspend" => {
                self.window_suspended = self.runner.is_some();
                if let Some(wallet) = &self.runner {
                    // before the call below: a busy wallet may not hear that one
                    if !p.keep_payouts { wallet.held.store(true, Ordering::SeqCst); }
                    wallet.contact_display.lock().unwrap_or_else(|e| e.into_inner()).take();
                }
                // A busy wallet keeps the mark, and the next unlock tries again.
                if !p.keep_payouts { let _ = self.end_payouts(); }
                self.stop_temporary_sync().map(|()| self.status())
            }
            "host.status" => {
                self.reload_locked_connection(None);
                Ok(self.status())
            }
            "host.profile.check_storage" => Ok(session::profile_storage_report(
                &self.places,
                self.runner.as_ref().map(|wallet| &wallet.instance),
            )),
            "host.profile.create" => match new_seed(p.word_count) {
                Ok(seed) => {
                    let made = self.make_profile(&p, seed.clone(), false, None);
                    match made.and_then(|_| phrase_answer(id, &seed)) {
                        Ok(line) => return line,
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            },
            "host.profile.restore" => self.restore(&p, None).map(|_| json!({})),
            "host.profile.restore_transfer" => transfer::restore(self, &p),
            "host.profile.complete_backup" => self.lease()
                .and_then(|lease| complete_backup(&self.places, &self.setup, &lease, &p))
                .map(|()| {
                    // The profile says it now, so the open wallet may hear it.
                    if let Some(wallet) = &self.runner { wallet.words_due.store(false, Ordering::SeqCst); }
                    json!({})
                }),
            "host.profile.resume_backup" => match self.lease()
                .and_then(|_lease| resume_backup(id, &self.places, &self.setup, &p)) {
                Ok(line) => return line,
                Err(e) => Err(e),
            },
            // Verify against the active profile without returning any secret.
            "host.profile.verify_password" if self.runner.is_some() => password(&p.password, "password")
                .and_then(|pass| self.profile_for_session(&pass))
                .map(|_| json!({})),
            "host.profile.verify_password" => Err(fail(-32040, "locked", "")),
            "host.profile.mnemonic" => {
                let shown = password(&p.password, "password")
                    .and_then(|pass| self.profile_for_session(&pass))
                    .and_then(|secrets: Secrets| phrase_answer(id, &secrets.seed));
                match shown {
                    Ok(line) => return line,
                    Err(e) => Err(e),
                }
            }
            "host.identity.export" | "host.identity.import" => {
                let asked = password(&p.password, "password")
                    .and_then(|pass| self.profile_for_session(&pass))
                    .and_then(|_| identity_request(id, &p, method == "host.identity.import"))
                    .and_then(|line| match &self.runner {
                        None => Err(fail(-32040, "locked", "")),
                        Some(wallet) => wallet.runner.call(&line).map_err(HostFail::from),
                    });
                match asked {
                    Ok(text) => return Zeroizing::new(text),
                    Err(e) => Err(e),
                }
            }
            "host.miner.payouts" | "host.till.auto" => match self.miner_payouts(id, &p, method == "host.till.auto") {
                Ok(text) => return Zeroizing::new(text),
                Err(e) => Err(e),
            },
            "host.profile.change_password" => self.change_password(&p).map(|()| json!({})),
            "host.profile.delete" => self.delete(&p).map(|()| json!({})),
            "host.unlock" => self.unlock(&p),
            "host.previous_chain" => self.previous_chain(),
            "host.delete_previous_chain" => self.delete_previous_chain(&p),
            "host.export_preserved_checkpoint" => self.export_preserved_checkpoint(&p),
            "host.import_checkpoint" => Err(checkpoints::file_start_disabled()),
            "host.import_point" => self.import_point(&p),
            "host.make_own_point" => self.make_own_point(),
            "host.remove_waypoint" => self.checkpoint_live(json!({"action":"remove_waypoint"})),
            "host.decline_genesis_transfer" => self.decline_genesis_transfer(),
            "host.export_checkpoint" => self.export_checkpoint(&p),
            "host.lock" => {
                self.lock();
                Ok(json!({}))
            }
            "host.nostr" => self.reconfigure_nostr(&p),
            "host.connection" => self.configure_connection(&p),
            // K193: the owner's Tor switch, locked or open, without a restart
            "host.tor" => match (p.off, self.places.chain.is_some()) {
                (Some(_), _) if self.places.tor.way().is_some() => {
                    Err(bad_params("use the connection selection to change network routes"))
                }
                (Some(off), true) => {
                    self.places.tor.store(off, std::sync::atomic::Ordering::SeqCst);
                    Ok(json!({ "off": off }))
                }
                (Some(_), false) => Err(bad_params("off: there is no chain program to send without Tor")),
                (None, _) => Err(bad_params("off: missing")),
            },
            // K201: the owner changed the bridges - locked or open, without
            // a restart of the wallet. The host is told nothing but "now":
            // the lines are in the file it was named at its start, and each
            // process that uses Tor is started anew with them.
            "host.tor.bridges" => {
                if self.places.tor.way().is_none() {
                    chain::bridges_changed(&self.places.tor);
                }
                let text = tor_bridges::text();
                Ok(json!({ "lines": tor_bridges::count(&text), "usable": text != tor_bridges::UNUSABLE }))
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        };
        answer(id, result)
    }

    fn restore(&mut self, p: &HostParams, copy: Option<WalletSnapshot>) -> Result<Option<Restored>, HostFail> {
        self.make_profile(p, seed_of(p)?, true, copy)
    }

    fn profile_for_session(&self, pass: &[u8]) -> Result<Secrets, HostFail> {
        Ok(self.opened_for_session(pass)?.secrets)
    }

    fn opened_for_session(&self, pass: &[u8]) -> Result<profile::OpenProfile, HostFail> {
        let opened = profile::open_profile(&self.places.profile, pass, self.setup.kdf_min_log_n)?;
        let secrets = &opened.secrets;
        if self.runner.as_ref().is_some_and(|wallet|
            wallet.instance != secrets.instance || wallet.network != secrets.network
        ) {
            return Err(fail(-32049, "profile_io", "the open wallet and the profile file differ"));
        }
        Ok(opened)
    }

    /// Payouts, or payments of the till's open orders, taken through Tor with
    /// nobody at the screen (ADR-068); one of the two at a time. On only
    /// for the password; off at once and without it. Nothing is saved: a
    /// closed wallet opens with this off.
    fn miner_payouts(&mut self, id: &Value, p: &HostParams, till: bool) -> Result<String, HostFail> {
        if self.runner.is_none() {
            return Err(fail(-32040, "locked", ""));
        }
        let on = p.on.ok_or_else(|| bad_params("on"))?;
        let params = if on {
            let params = if till { json!({"on": true, "till": true}) } else {
                json!({"on": true, "min_amount": p.min_amount.as_deref().ok_or_else(|| bad_params("min_amount"))?})
            };
            let pass = password(&p.password, "password")?;
            self.profile_for_session(&pass)?;
            params
        } else {
            // only its own: hiding the page of one does not end the other
            json!({"on": false, "till": till})
        };
        // marked before the call: an answer that is lost must not hide them
        self.payouts_on |= on;
        self.payouts_call(id, params)
    }

    fn payouts_call(&self, id: &Value, params: Value) -> Result<String, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": PAYOUTS, "params": params}).to_string();
        wallet.runner.call(&line).map_err(HostFail::from)
    }

    fn end_payouts(&mut self) -> Result<(), HostFail> {
        if self.payouts_on {
            self.payouts_call(&Value::Null, json!({"on": false}))?;
            self.payouts_on = false;
        }
        Ok(())
    }

    fn change_password(&mut self, p: &HostParams) -> Result<(), HostFail> {
        let lease = self.lease()?;
        let old = password(&p.password, "password")?;
        let opened = self.opened_for_session(&old)?;
        let secrets = &opened.secrets;
        let _journal_lock = if self.runner.is_none() {
            Some(session::lock_existing_journal(&self.places, &secrets.instance)?)
        } else {
            None
        };
        let new = new_password(&p.new_password, "new_password", &self.setup)?;
        lease.reseal(&opened, &new, self.setup.kdf_log_n)?;
        if let Some(wallet) = &mut self.runner {
            wallet.short_password = short_password(&p.new_password);
        }
        Ok(())
    }

    /// Delete the wallet from this computer: for its password and two of
    /// its 24 words by number - whoever asks has to have the words, because
    /// after this only the words bring the money back. The wallet is closed,
    /// its own directories go, the profile's file goes last.
    fn delete(&mut self, p: &HostParams) -> Result<(), HostFail> {
        self.check_profile_replacement()?;
        let lease = self.lease()?;
        let pass = password(&p.password, "password")?;
        // Two of the words, or the owner's word that all 24 are
        // written down; the password is asked either way
        if p.words.is_none() && !p.words_kept {
            return Err(bad_params("words or words_kept: missing"));
        }
        let secrets = self.profile_for_session(&pass)?;
        if let Some(Secret(said)) = &p.words {
            if !words_match(&secrets.seed, said, DELETE_WORDS)? {
                return Err(fail(-32051, "wrong_words", ""));
            }
        }
        self.lock();
        session::forget(&self.places, &secrets.instance, &lease)
    }

    /// One request line in, one answer line out (empty for a notification).
    fn handle(&mut self, line: &str) -> Zeroizing<String> {
        // a wallet whose worker has ended answers nothing: it is closed, and can be opened again
        if self.runner.as_ref().is_some_and(|wallet| wallet.runner.finished()) { self.lock(); }
        let head: Head = match serde_json::from_str(line) {
            Ok(h) => h,
            Err(e) if e.is_data() => return answer(&Value::Null, Err(fail(-32600, "invalid_request", ""))),
            Err(_) => return answer(&Value::Null, Err(fail(-32700, "parse_error", ""))),
        };
        let id = head.id.unwrap_or(Value::Null);
        let valid_id = matches!(id, Value::Null | Value::Number(_) | Value::String(_));
        let (Some(method), true, Some("2.0")) = (head.method.as_deref(), valid_id, head.jsonrpc.as_deref()) else {
            return answer(&Value::Null, Err(fail(-32600, "invalid_request", "")));
        };
        // All external dispatch paths must pass this gate. The worker continues
        // processing previously approved operations independently of window RPC.
        if self.window_suspended && !background_request(method, &id, line) {
            return answer(&id, Err(fail(-32040, "locked", "")));
        }
        // The keys of these addresses are made of the same words (ADR-079).
        if method == "other_coins.addresses" && self.words_due() {
            return answer(&id, Err(fail(-32026, "words_first", "")));
        }
        if method.starts_with("other_coins.") {
            return other_coins::call(method, &id, line,
                self.runner.as_ref().map(|wallet| wallet.other_addresses.as_ref()),
                |pass| self.profile_for_session(pass));
        }
        if method.starts_with("host.") && !wallet_module(method) {
            return self.host_call(method, &id, line);
        }
        if identity_direct(method) {
            return answer(&id, Err(fail(-32601, "method_not_found", "the message key moves with the password: host.identity.*")));
        }
        if method == PAYOUTS {
            return answer(&id, Err(fail(-32601, "method_not_found", "payouts are switched with the password: host.miner.payouts")));
        }
        match &self.runner {
            None => answer(&id, Err(fail(-32040, "locked", ""))),
            Some(_) if method == CHECKPOINTS && !window_checkpoint_action(line) => {
                answer(&id, Err(bad_params("this checkpoint action is asked through host.*")))
            }
            Some(wallet) => match wallet.runner.call(line) {
                Ok(text) => Zeroizing::new(text),
                Err(RunnerError::Busy) => answer(&id, Err(fail(-32050, "busy", ""))),
                Err(RunnerError::Stopped) => answer(&id, Err(fail(-32040, "locked", ""))),
            },
        }
    }
}

/// Methods answered by the modules of the open wallet, on its own thread
/// (`modules.rs`). Everything else under `host.` is answered here. A module
/// missing from this list is unreachable, whatever its own tests say:
/// `tests/host/window_methods.rs` asks for every method of the window.
fn wallet_module(method: &str) -> bool {
    // asks for the password, which only the outer host can check
    if method == "host.till.auto" { return false; }
    method == "host.chat_requests"
        || ["host.glaux.", "host.board.", "host.exchange.", "host.book.", "host.till.", "host.deals.", "host.copies."]
            .iter().any(|prefix| method.starts_with(prefix))
}

/// What the words of a restore stand for.
fn seed_of(p: &HostParams) -> Result<Zeroizing<Vec<u8>>, HostFail> {
    let Some(Secret(phrase)) = &p.mnemonic else {
        return Err(bad_params("mnemonic: missing"));
    };
    if phrase.len() > 1024 {
        return Err(fail(-32046, "bad_mnemonic", ""));
    }
    let words = Zeroizing::new(phrase.to_lowercase());
    grin_keychain::mnemonic::to_entropy(&words).map(Zeroizing::new).map_err(|_| fail(-32046, "bad_mnemonic", ""))
}

const CHECKPOINTS: &str = "paycore.chain.checkpoint_control";

/// The checkpoint actions the window may ask of the chain directly: the ones that name no file.
/// Those that take or make a file go through `host.*`, which checks every path first.
fn window_checkpoint_action(line: &str) -> bool {
    serde_json::from_str::<Value>(line).ok().is_some_and(|asked| {
        matches!(asked.pointer("/params/request/action").and_then(Value::as_str), Some("status" | "tx_observation"
            | "peers" | "gszkr" | "retry_genesis_transfer" | "ack_retired_points"))
    })
}

/// Numeric IDs belong to the UI. The foreground service has three read-only
/// probes with string IDs. Never pass arbitrary checkpoint actions through.
fn background_request(method: &str, id: &Value, line: &str) -> bool {
    let marker = id.as_str().unwrap_or_default();
    match method {
        "host.status" | "host.window.suspend" | "host.unlock" | "host.lock" => true,
        "paycore.send.status" => marker.starts_with("core-payment-notice-"),
        "host.glaux.discovery_active" => marker.starts_with("core-lan-discovery-"),
        CHECKPOINTS if marker.starts_with("core-genesis-power-") => {
            serde_json::from_str::<Value>(line).ok().and_then(|v| v.get("params").cloned())
                == Some(json!({"request":{"action":"status"}}))
        }
        _ => false,
    }
}

/// The debug log of one request (`GRINSIGHT_LOG=host=...`): its method, the
/// time and, for a refusal, the error's code. The request and the answer can
/// hold a password or the words of a wallet: only the method is read from the
/// one (into `Head`, which keeps nothing else) and only the code from the other.
fn note_request(request: &str, started: std::time::Instant, reply: &str) {
    if !fly_debug_log::enabled(fly_debug_log::Part::Host, fly_debug_log::Level::Debug) {
        return;
    }
    let ms = started.elapsed().as_millis();
    let method = serde_json::from_str::<Head>(request).ok().and_then(|head| head.method).unwrap_or_default();
    let code = refusal_code(reply);
    match code {
        None => fly_debug_log::dlog!(Host, Trace, "{method} ok {ms} ms"),
        Some(code) => fly_debug_log::dlog!(Host, Debug, "{method} refused ({code}) {ms} ms"),
    }
}

/// The error code of an answer, read without parsing the answer (which can
/// hold the words of a wallet): `None` for an answer with a result. The keys
/// of an answer are written in order, so a refusal begins with its error.
fn refusal_code(reply: &str) -> Option<i64> {
    const MARK: &str = "{\"error\":{\"code\":";
    let rest = reply.strip_prefix(MARK)?;
    let end = rest.find(|c: char| c != '-' && !c.is_ascii_digit()).unwrap_or(rest.len());
    rest.get(..end)?.parse::<i64>().ok()
}

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::None => "none",
        Phase::Starting => "starting",
        Phase::Ready => "ready",
        Phase::Down => "down",
    }
}

/// Run the host: read requests from `input` until it ends, write answers
/// and notifications to `output`. `args` are the command-line arguments
/// after the program name. Returns the exit code of the process.
pub fn run<R, W>(setup: Setup, args: &[String], mut input: R, output: W) -> u8
where
    R: BufRead,
    W: Write + Send + 'static,
{
    let mut buf = Vec::new();
    let started = parse_args(args).and_then(|a| {
        let device_key = if a.device_key_first {
            let read = match read_line(&mut input, &mut buf, 512) {
                Ok(Line::Text) => device_key_line(&buf).map_err(str::to_string),
                _ => Err("the first line must be the device key".to_string()),
            };
            buf.zeroize();
            read?
        } else {
            None
        };
        places(a, &setup, device_key)
    });
    let places = match started {
        Ok(p) => p,
        Err(why) => {
            // the only thing ever written to standard error: a wrong start
            eprintln!("fly-paycore-host: {why}");
            fly_debug_log::dlog!(Host, Error, "a wrong start: {why}");
            return 2;
        }
    };
    fly_debug_log::dlog!(Host, Info, "started, version {}", env!("CARGO_PKG_VERSION"));
    let (lines, waiting) = mpsc::sync_channel::<Zeroizing<String>>(MAX_WAITING_OUTPUT);
    let dropped = Arc::new(AtomicU64::new(0));
    let missed = dropped.clone();
    let Ok(writer) = thread::Builder::new().name("host-output".into()).spawn(move || {
        let mut output = output;
        for line in waiting {
            let n = missed.swap(0, Ordering::SeqCst);
            if n > 0 {
                let note = json!({"jsonrpc": "2.0", "method": "host.events_dropped", "params": {"count": n}});
                if writeln!(output, "{note}").is_err() {
                    return;
                }
            }
            if writeln!(output, "{}", line.as_str()).is_err() || output.flush().is_err() {
                return;
            }
        }
    }) else {
        return 2;
    };
    let connection_on_disk = places.tor.route();
    let connection_revision = connection_on_disk.as_ref().map_or(0, |route| route.revision);
    let mut host = Host {
        setup,
        places,
        out: Out { lines, dropped },
        runner: None,
        window_suspended: false,
        payouts_on: false,
        report: Arc::new(Mutex::new(Report::default())),
        chain_report: Arc::new(Mutex::new(chain::ChainReport::default())),
        connection_on_disk,
        connection_revision,
    };
    for note in session::creation::recover(&host.places) {
        host.out.event(&note);
    }
    // a little room beyond the largest request the core accepts
    let max = MAX_REQUEST_LEN.saturating_add(1024);
    let mut code = 0;
    loop {
        match read_line(&mut input, &mut buf, max) {
            Ok(Line::End) => break,
            Ok(Line::TooLong) => host
                .out
                .answer(answer(&Value::Null, Err(fail(-32600, "invalid_request", "too large")))),
            Ok(Line::Text) => {
                let reply = match std::str::from_utf8(&buf) {
                    Ok(text) if text.trim().is_empty() => Zeroizing::new(String::new()),
                    Ok(text) => {
                        let started = std::time::Instant::now();
                        let reply = host.handle(text);
                        note_request(text, started, &reply);
                        reply
                    }
                    Err(_) => answer(&Value::Null, Err(fail(-32700, "parse_error", ""))),
                };
                host.out.answer(reply);
            }
            Err(_) => {
                code = 1;
                break;
            }
        }
    }
    buf.zeroize();
    fly_debug_log::dlog!(Host, Info, "the interface is gone (code {code}): locking and ending");
    // the interface is gone: lock, let the last lines out, and end
    host.lock();
    drop(host);
    let _ = writer.join();
    code
}

#[cfg(test)]
mod note_tests {
    use super::{answer, fail, refusal_code};
    use serde_json::{json, Value};

    #[test]
    fn background_service_can_only_poll_observations() {
        use super::background_request;
        let marker = json!("core-genesis-power-test");
        let method = "paycore.chain.checkpoint_control";
        let status = r#"{"params":{"request":{"action":"status"}}}"#;
        assert!(background_request(method, &marker, status));
        assert!(!background_request(method, &json!(1), status));
        assert!(!background_request(method, &marker, r#"{"params":{"request":{"action":"remove_waypoint"}}}"#));
        assert!(!background_request(method, &marker, r#"{"params":{"request":{"action":"status","replace":true}}}"#));
        assert!(background_request("paycore.send.status", &json!("core-payment-notice-test"), ""));
        assert!(background_request("host.glaux.discovery_active", &json!("core-lan-discovery-test"), ""));
        assert!(!background_request("paycore.send.prepare", &json!("core-payment-notice-test"), ""));
    }

    /// An action with a file reaches the chain only from the host's own methods. The last
    /// request names the action twice: what counts is the one the chain would read.
    #[test]
    fn the_window_asks_the_chain_directly_only_for_actions_without_files() {
        use super::window_checkpoint_action;
        let asked = |action: &str| window_checkpoint_action(
            &json!({"jsonrpc":"2.0","id":1,"method":super::CHECKPOINTS,
                "params":{"request":{"action":action,"file_path":"x"}}}).to_string());
        for action in ["status", "tx_observation", "peers", "gszkr", "retry_genesis_transfer", "ack_retired_points"] {
            assert!(asked(action), "{action}");
        }
        for action in ["export", "import_point", "preview_waypoint", "install_waypoint", "remove_waypoint",
            "old_search_committed", "", "Status"] {
            assert!(!asked(action), "{action}");
        }
        assert!(!window_checkpoint_action(r#"{"params":{}}"#));
        assert!(!window_checkpoint_action(r#"{"params":{"request":{"action":"status","action":"export"}}}"#));
    }

    /// The debug log reads the code of a refusal from the answer as the host
    /// writes it, and nothing from an answer with a result.
    #[test]
    fn the_code_of_a_refusal_is_read_from_the_answer() {
        let refused = answer(&json!(7), Err(fail(-32040, "locked", "")));
        assert_eq!(refusal_code(&refused), Some(-32040));
        let words = answer(&json!(8), Ok(json!({"error": {"code": 1}, "words": "\"error\":{\"code\":1"})));
        assert_eq!(refusal_code(&words), None, "a result is not read, even one that looks like an error");
        assert_eq!(refusal_code(&answer(&Value::Null, Ok(json!(true)))), None);
    }
}

#[cfg(test)]
mod request_buffer_tests {
    use super::checked::{Checked, TestResult};
    use super::{read_line, Line};
    use std::io::BufReader;

    /// A request with the password or the words can reach the host in several pieces. The
    /// buffer that collects it has its whole room from the start: a buffer that grows leaves the
    /// earlier pieces behind in memory nobody wipes. It is the same memory for every line.
    #[test]
    fn a_request_arriving_in_pieces_never_moves_the_buffer_that_is_wiped() -> TestResult {
        let max = 4096;
        let first = format!("{{\"method\":\"host.unlock\",\"params\":{{\"password\":\"{}\"}}}}", "p".repeat(300));
        let second = "s".repeat(3000);
        // seven bytes at a time, as a slow pipe gives them
        let mut input = BufReader::with_capacity(7, std::io::Cursor::new(format!("{first}\n{second}\n")));
        let mut buf = Vec::new();
        assert!(matches!(read_line(&mut input, &mut buf, max).checked()?, Line::Text));
        assert_eq!(buf, first.as_bytes());
        assert!(buf.capacity() >= max, "the buffer grew with the line: room for {} bytes of {max}", buf.capacity());
        let (place, room) = (buf.as_ptr(), buf.capacity());
        assert!(matches!(read_line(&mut input, &mut buf, max).checked()?, Line::Text));
        assert_eq!(buf, second.as_bytes());
        assert_eq!((buf.as_ptr(), buf.capacity()), (place, room));
        assert!(matches!(read_line(&mut input, &mut buf, max).checked()?, Line::End));
        assert!(buf.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod device_key_tests {
    use super::checked::{Checked, TestResult};
    use super::device_key_line;

    fn line(key: &str) -> Vec<u8> {
        format!(r#"{{"jsonrpc":"2.0","method":"host.device_key","params":{{"key":"{key}"}}}}"#).into_bytes()
    }

    /// The first line of a host told to expect the device's key is that
    /// line and nothing else: 64 lower-case hex digits, or an empty key for
    /// a device that keeps none. A request, a key of another length or in
    /// other letters, a line with anything added - a wrong start. Read the
    /// same way on every system, though only Android gives the line.
    #[test]
    fn the_device_key_line_is_exactly_that_line() -> TestResult {
        let digits: String = (0u8..32).map(|byte| format!("{:02x}", byte.wrapping_mul(9).wrapping_add(1))).collect();
        let key = device_key_line(&line(&digits)).checked()?.checked()?;
        let expected: Vec<u8> = (0u8..32).map(|byte| byte.wrapping_mul(9).wrapping_add(1)).collect();
        assert_eq!(key.as_slice(), expected.as_slice());
        // a line ending the Windows way is the same line
        let mut windows = line(&digits);
        windows.push(b'\r');
        assert_eq!(device_key_line(&windows).checked()?.checked()?.as_slice(), expected.as_slice());
        assert!(device_key_line(&line("")).checked()?.is_none(), "a device with no key of its own");

        let spaced = String::from_utf8(line(&digits)).checked()?.replace("\"params\":", "\"params\": ").into_bytes();
        let mut trailing = line(&digits);
        trailing.extend_from_slice(b" ");
        let mut twice = line(&digits);
        twice.extend_from_slice(&line(&digits));
        let wrong: Vec<Vec<u8>> = vec![
            line(&digits[..62]),
            line(&format!("{digits}00")),
            line(&digits.to_uppercase().replace('0', "A")),
            line(&digits.replace('1', "g")),
            line(&format!("{}\\u0030", &digits[..58])),
            spaced,
            trailing,
            twice,
            br#"{"jsonrpc":"2.0","id":1,"method":"host.status","params":{}}"#.to_vec(),
            Vec::new(),
        ];
        for bad in wrong {
            assert!(device_key_line(&bad).is_err(), "{}", String::from_utf8_lossy(&bad));
        }
        Ok(())
    }
}

// An active listener under Tor is already permitted on a confirmed Direct
// route. In the other direction the wallet must first check the mail grant.
fn same_glaux_policy(old: &connection::Route, new: &connection::Route) -> bool {
    !old.glaux_paused() && !new.glaux_paused() && old.way != connection::Way::Pending
        && (new.way == connection::Way::Direct || (old.way.uses_tor() && new.way.uses_tor()))
}

/// Where the search of a restored wallet begins, by the month its owner names:
/// `None` for the whole chain. A month before the network or after today is a
/// slip of the pen: searched by it, the wallet would show no money.
fn search_from(born: Option<u32>, testnet: bool) -> Result<Option<&'static Mark>, HostFail> {
    let Some(month) = born else { return Ok(None) };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| bad_params("born"))?.as_secs();
    if !(1..=12).contains(&(month % 100)) || month < Mark::launch(testnet) || month > Mark::month_of(now) {
        return Err(bad_params("born"));
    }
    Ok(Mark::for_words_of(testnet, month))
}

/// Which helpers a saved change of the connection leaves running.
/// A helper is kept only when everything it was started with is the same in
/// both routes; whatever is in doubt starts it anew, for a helper that is
/// kept goes on as it was started - directly, if that is how it ran.
///
/// Tor users follow the selected bridges. Direct users need no Tor
/// configuration, but their individual permissions must stay in scope.
/// - Nostr (and the GlauxMail signalling on the same launcher): whether it
///   connects directly, and the relays a connection check selected;
/// - the Tor of the address: nothing more;
/// - the board and the exchange: whether the route sends them directly or
///   holds them to Tor (their grants live in their own stores and are not
///   changed here; each also compares its own configuration at every step);
/// - the chain: [`chain::TorSet::keeps_chain`], as before;
/// - the GlauxMail listener: [`same_glaux_policy`], as before.
fn kept_helpers(old: &connection::Route, new: &connection::Route, chain: bool) -> Kept {
    let tor = old.way == new.way && old.bridges == new.bridges;
    let same_board = old.board_choice == new.board_choice && old.board_direct() == new.board_direct() && old.board_forced_tor() == new.board_forced_tor();
    let same_exchange = old.exchange_choice == new.exchange_choice && old.exchange_direct() == new.exchange_direct()
        && old.exchange_forced_tor() == new.exchange_forced_tor();
    Kept {
        chain,
        glaux: same_glaux_policy(old, new),
        glaux_if_permitted: old.way == connection::Way::Direct && new.way.uses_tor()
            && !old.glaux_paused() && !new.glaux_paused(),
        direct_modules: !tor && old.way.uses_tor() && new.way.uses_tor() && same_board && same_exchange,
        nostr: (old.nostr_direct() && new.nostr_direct())
            || (tor && old.nostr_direct() == new.nostr_direct() && old.verified_relays == new.verified_relays),
        onion: tor,
        board: tor && same_board,
        exchange: tor && same_exchange,
    }
}

#[cfg(test)]
mod kept_helpers_tests {
    use super::{chain, connection, kept_helpers, Kept};
    use connection::{Route, RouteProfile, Way};

    const ALL: Kept = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
        nostr: true, onion: true, board: true, exchange: true };

    fn some<T>(value: Option<T>) -> std::io::Result<T> {
        value.ok_or_else(|| std::io::Error::other("test route"))
    }

    #[test]
    fn service_form_requires_current_consent_and_keeps_independent_routes() -> std::io::Result<()> {
        use super::{Host, HostParams, module_file::RouteWitnesses};
        use connection::{ServiceChoice, ServiceRoute};
        let tor = some(Route::tor(Way::Tor, String::new(), 1, None))?;
        let mut p = HostParams {
            board_route: Some(ServiceRoute::Direct),
            exchange_route: Some(ServiceRoute::Off),
            ..HostParams::default()
        };
        let witnesses = RouteWitnesses { board: Some([1; 16]), exchange: Some([2; 16]) };
        assert!(Host::apply_choices(&mut tor.clone(), &p, witnesses).is_err());
        p.confirmed = Some(true);
        assert!(Host::apply_choices(&mut tor.clone(), &p, witnesses).is_err());
        p.expected_revision = Some(1);
        assert!(Host::apply_choices(&mut tor.clone(), &p, RouteWitnesses::default()).is_err());
        let mut next = some(Host::service_routes(tor.clone(), &p, 2, None).ok())?;
        some(Host::apply_choices(&mut next, &p, witnesses).ok())?;
        assert_eq!(next.revision, 2);
        assert!(next.board_direct() && !next.exchange_direct());
        assert_eq!(next.exchange_choice, Some(ServiceChoice::Off));
        assert_eq!(some(next.board_choice)?.effective(witnesses.exchange), ServiceRoute::Off);
        assert_eq!(some(next.board_choice)?.effective(None), ServiceRoute::Off);
        assert_eq!(some(next.board_choice)?.effective(witnesses.board), ServiceRoute::Direct);
        assert!(!kept(&tor, &next).board && !kept(&tor, &next).exchange);
        let private = some(next.select_profile(RouteProfile::AllTor, 3, 10))?;
        assert_eq!(private.board_choice, Some(ServiceChoice::Tor));
        assert_eq!(private.exchange_choice, Some(ServiceChoice::Off));
        assert!(Host::apply_choices(&mut private.clone(), &p, witnesses).is_err());
        assert!(Host::service_routes(Route::pending(4), &p, 5, None).is_err());
        let mut offline = Route::pending_answered(5);
        offline.inherit_profile(&private);
        let mut direct = some(Route::direct(6, 11, false))?;
        direct.inherit_profile(&offline);
        assert!(!direct.board_direct() && !direct.exchange_direct());
        assert!(serde_json::from_str::<HostParams>(r#"{"board_route":"automatic"}"#).is_err());
        Ok(())
    }

    fn edited(route: &Route, edit: impl FnOnce(&mut Route)) -> Route {
        let mut next = route.clone();
        edit(&mut next);
        next
    }

    /// As `install_connection` decides it: against the route in force.
    fn kept(old: &Route, new: &Route) -> Kept {
        kept_helpers(old, new, chain::TorSet::managed(old.clone()).keeps_chain(new))
    }

    fn obfs4() -> std::io::Result<String> {
        // any two lines the bridge check takes; only their text matters here
        let line = |n: u8| format!("obfs4 192.0.2.{n}:443 {} cert=abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefgh iat-mode=0", "A".repeat(40));
        let text = format!("{}\n{}", line(1), line(2));
        some(Route::tor(Way::Obfs4, text.clone(), 1, None)).map(|_| text)
    }

    /// (a) The same setting again, under a new revision and a new consent
    /// time, keeps every helper - on Tor, with bridges, direct and offline.
    #[test]
    fn a_repeated_setting_keeps_every_helper() -> std::io::Result<()> {
        let tor = some(Route::tor(Way::Tor, String::new(), 1, None))?;
        let bridged = some(Route::tor(Way::Obfs4, obfs4()?, 1, None))?;
        let address = some(tor.select_profile(RouteProfile::Address, 2, 10))?;
        let custom = tor.clone().with_module_route(2, true, true);
        for old in [tor.clone(), bridged, address.clone(), custom] {
            assert_eq!(kept(&old, &edited(&old, |r| r.revision = 9)), ALL, "{old:?}");
        }
        // the same module route and the same Nostr exception, chosen again
        assert_eq!(kept(&tor.clone().with_module_route(2, true, true), &tor.clone().with_module_route(3, true, true)), ALL);
        assert_eq!(kept(&address, &edited(&address, |r| { r.nostr_direct_at = Some(99); r.revision = 9; })), ALL);
        // direct again: a new consent time and nothing else
        let direct = some(Route::direct(3, 10, false))?;
        assert_eq!(kept(&direct, &some(Route::direct(4, 20, false))?), ALL);
        // offline again: the helpers rest and stay as they are; the chain
        // and the mail listener are never carried across "no route"
        let offline = Route::pending_answered(5);
        assert_eq!(kept(&offline, &Route::pending_answered(6)), Kept { chain: false, glaux: false, ..ALL });
        // A preset change never pauses an independently enabled listener.
        let private = some(tor.select_profile(RouteProfile::AllTor, 2, 10))?;
        assert_eq!(kept(&private, &edited(&private, |r| r.revision = 9)), ALL);
        Ok(())
    }

    /// (b) One participant's route changes: that participant alone is
    /// started anew, in both directions.
    #[test]
    fn one_participants_route_restarts_that_participant_alone() -> std::io::Result<()> {
        let tor = some(Route::tor(Way::Tor, String::new(), 1, None))?;
        // the board: Tor -> direct -> held to Tor -> direct
        let board_direct = tor.clone().with_module_route(2, true, true);
        let board_tor = board_direct.clone().with_module_route(3, true, false);
        assert_eq!(kept(&tor, &board_direct), Kept { board: false, ..ALL });
        assert_eq!(kept(&board_direct, &board_tor), Kept { board: false, ..ALL });
        assert_eq!(kept(&board_tor, &board_direct), Kept { board: false, ..ALL });
        // the exchange
        let exchange_direct = board_tor.clone().with_module_route(4, false, true);
        let exchange_tor = exchange_direct.clone().with_module_route(5, false, false);
        assert_eq!(kept(&board_tor, &exchange_direct), Kept { exchange: false, ..ALL });
        assert_eq!(kept(&exchange_direct, &exchange_tor), Kept { exchange: false, ..ALL });
        assert_eq!(kept(&exchange_tor, &exchange_direct), Kept { exchange: false, ..ALL });
        // the chain: direct sync -> through Tor -> direct
        let synced = tor.with_sync_over_tor(6, true);
        assert_eq!(kept(&tor, &synced), Kept { chain: false, ..ALL });
        assert_eq!(kept(&synced, &synced.with_sync_over_tor(7, false)), Kept { chain: false, ..ALL });
        // (c) Nostr: through Tor -> direct -> through Tor
        let nostr_direct = edited(&tor, |r| { r.nostr_direct_at = Some(50); r.revision = 8; });
        assert!(!tor.nostr_direct() && nostr_direct.nostr_direct());
        assert_eq!(kept(&tor, &nostr_direct), Kept { nostr: false, ..ALL });
        assert_eq!(kept(&nostr_direct, &edited(&tor, |r| r.revision = 9)), Kept { nostr: false, ..ALL });
        // Nostr: other relays out of a connection check
        let check = connection::Checked { at: 10, network: "test".into(), endpoints: [1; 32] };
        let checked = edited(&tor, |r| r.checked = Some(check));
        // two selections bound to different candidate lists
        let picked = |candidates: &str| -> std::io::Result<Route> {
            let relays = some(connection::RelaySelection::new(Vec::new(), candidates, ""))?;
            Ok(edited(&checked, |r| { r.verified_relays = Some(relays); r.revision = 10; }))
        };
        let (first, second) = (picked("wss://a.example")?, picked("wss://b.example")?);
        assert_ne!(first.verified_relays, second.verified_relays);
        assert_eq!(kept(&checked, &first), Kept { nostr: false, ..ALL });
        assert_eq!(kept(&first, &second), Kept { nostr: false, ..ALL });
        assert_eq!(kept(&second, &checked), Kept { nostr: false, ..ALL });
        assert_eq!(kept(&first, &edited(&first, |r| r.revision = 11)), ALL);
        // GlauxMail: an older preset may still have a suspended listener.
        let paused = edited(&tor, |r| { r.route_profile = RouteProfile::AllTor; r.sync_over_tor = true; });
        let resumed = some(paused.clone().resume_glaux(4))?;
        assert_eq!(kept(&paused, &resumed), Kept { glaux: false, ..ALL });
        Ok(())
    }

    /// (c) Bridge changes restart Tor users. Keeping an IP listener on
    /// entry into Tor is conditional on its independent permission.
    #[test]
    fn the_way_and_the_bridges_restart_every_helper_that_may_use_tor() -> std::io::Result<()> {
        let tor = some(Route::tor(Way::Tor, String::new(), 1, None))?;
        let direct = some(Route::direct(2, 10, false))?;
        let lines = obfs4()?;
        let bridged = some(Route::tor(Way::Obfs4, lines.clone(), 3, None))?;
        let own = some(Route::tor(Way::Own, lines.clone(), 4, None))?;
        let other_lines = some(Route::tor(Way::Obfs4, some(lines.lines().next())?.to_string(), 5, None))?;
        let offline = Route::pending_answered(6);
        let none = Kept::default();
        for (old, new) in [
            (&tor, &offline), (&offline, &tor), (&direct, &offline), (&offline, &direct),
        ] {
            assert_eq!(kept(old, new), none, "{:?} -> {:?}", old.way, new.way);
        }
        for route in [&tor, &bridged] {
            assert_eq!(kept(route, &direct), Kept { glaux: true, ..none });
            assert_eq!(kept(&direct, route), Kept { glaux_if_permitted: true, ..none });
        }
        // The chain also publishes through Tor, so it follows the bridges.
        for (old, new) in [(&tor, &bridged), (&bridged, &tor), (&bridged, &other_lines), (&other_lines, &bridged), (&bridged, &own), (&own, &bridged)] {
            let after = kept(old, new);
            assert_eq!(after, Kept { glaux: true, direct_modules: true, ..none }, "{:?} -> {:?}", old.way, new.way);
            assert!(after.glaux, "the listener does not use Tor");
        }
        // a preset moves several participants at once, and only those
        let address = some(tor.select_profile(RouteProfile::Address, 7, 10))?;
        assert_eq!(kept(&tor, &address), Kept { onion: true, glaux: true, chain: true, ..none });
        let via_bridge = some(bridged.select_profile(RouteProfile::Address, 8, 11))?;
        assert_eq!(kept(&address, &via_bridge), Kept { glaux: true, nostr: true, direct_modules: true, ..none });
        assert_eq!(kept(&via_bridge, &direct), Kept { glaux: true, nostr: true, ..none });
        assert_eq!(kept(&direct, &via_bridge), Kept { glaux_if_permitted: true, nostr: true, ..none });
        let private = some(address.select_profile(RouteProfile::AllTor, 8, 11))?;
        assert_eq!(kept(&address, &private), Kept { glaux: true, onion: true, ..none });
        assert_eq!(kept(&private, &address), Kept { glaux: true, onion: true, ..none });
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn glaux_listener_survives_module_changes_but_not_policy_revocation() -> std::io::Result<()> {
    use connection::{Route, RouteProfile, Way};
    let tor = Route::tor(Way::Tor, String::new(), 1, None).ok_or_else(|| std::io::Error::other("tor"))?;
    let board = tor.clone().with_module_route(2, true, true);
    assert!(same_glaux_policy(&tor, &board));
    assert!(!same_glaux_policy(&board, &Route::pending(3)));
    let mut paused = tor;
    paused.route_profile = RouteProfile::AllTor;
    paused.sync_over_tor = true;
    assert!(!same_glaux_policy(&board, &paused));
    assert!(!same_glaux_policy(&paused, &board));
    Ok(())
}
