//! Adapter between the payment core and everything outside it.
//!
//! * [`Bridge::call`] speaks JSON-RPC 2.0 with methods under `paycore.`; the
//!   host mounts it wherever the UI already talks to Rust (for the Flutter
//!   app: the local service's `/rpc`). It is transport-independent: one
//!   request string in, one response string out.
//! * [`ports`] are the traits the host implements for the outside world:
//!   broadcast, clock, chain view, slate text format, message transport.
//! * `paycore.delivery.*` moves slates through the message transport. What
//!   arrives from there is untrusted and bounded: a fixed number of messages
//!   per call and per sender, nothing parsed from a sender nobody waits
//!   for, and a sender who keeps sending invalid slates is muted.
//!
//! What never crosses this boundary: the seed, keys, signing contexts and
//! the journal key. The host opens the [`Core`] itself and hands it over;
//! no method takes or returns secret material. Chain facts are not fed
//! through JSON either: the chain layer calls `core_mut().chain_advance`.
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

/// The `Mailbox` port across a process boundary: the wallet's side is
/// [`pipe::PipeMailbox`], given to [`ports::Ports::mailbox`].
pub use fly_paycore_chain_pipe as chain_pipe;
pub use fly_paycore_chain_port as chain_port;
pub use fly_paycore_mailbox_pipe as pipe;
pub use fly_paycore_onion_pipe as onion_pipe;
mod onion;
mod mailbox_route;
mod historical_kernel;
mod contact_phrase;
pub mod ports;
pub use onion::{OnionFactory, ONION_HOLD, ONION_MAX_ASKS, ONION_MIN_AMOUNT, ONION_POST_WITHIN};
pub mod runner;

use fly_paycore_store::{Dir, Guard};
use fly_paycore_wallet::{
    slate_stage, Broadcast, Core, CoreError, DeliveryNote, DeliveryStatus, Envelope, Finalized,
    MessageState, SendPricing, SendStatus, SendTerms, SlateStage, MESSAGE_PREFIX,
};
use grin_keychain::Keychain;
use fly_paycore_chain_port::{ChainFeed, Step, Tip};
use fly_paycore_wallet::{Advance, OldPiece};
use ports::{Incoming, Mailbox, Ports, Published};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Version of the method set. Raised when a method changes incompatibly.
pub const API_VERSION: u32 = 1;
/// Largest request accepted, checked before parsing.
pub const MAX_REQUEST_LEN: usize = 256 * 1024;
/// Envelopes published by one `paycore.delivery.pump`.
pub const MAX_PUMP: usize = 16;
// Yield to queued wallet/UI requests after a slow transport call.
const DELIVERY_SLICE: Duration = Duration::from_secs(2);
/// Steps of the chain taken in one call: blocks applied, steps back, new
/// starting points. More wait for the next call, so that a long catch-up
/// does not keep the interface waiting.
pub const MAX_CHAIN_STEPS: usize = 64;
/// Most pieces of the old outputs read in one `paycore.chain.sync`.
/// 0.5.2: empty pieces come at once, without the network, so a round may
/// read many; the round's time budget still bounds it.
pub const MAX_OLD_PIECES: usize = 256;
/// Time one sync round may spend waiting for the next verified block or
/// starting more work before returning to queued wallet requests.
pub const CHAIN_SYNC_BUDGET: Duration = Duration::from_millis(300);
/// For this long after a piece of old outputs was read, the next piece is
/// taken to be on its way: `paycore.chain.sync` that meets a piece which is
/// not there yet still says `more`, and the next round follows without the
/// pause. The chain layer fetches pieces from several nodes and they come
/// out of order: the one that is next is often the last of a run to
/// arrive, and waiting the pause out for it leaves the rest lying. After
/// this long without a piece the chain layer has nothing to give - no
/// nodes, a new archive header - and is asked at the ordinary pace.
pub const OLD_COMING_FOR: Duration = Duration::from_secs(5);
/// How often a finished transaction that is not in the chain yet is handed
/// to the chain layer again by `paycore.send.pump`. Handing it over again
/// is how the wallet learns that nodes have it, and how it gets sent after
/// the chain layer was restarted; the chain layer sends nothing twice.
pub const BROADCAST_EVERY: Duration = Duration::from_secs(30);
/// Frames after which the journal is folded into a snapshot (5.5, K118).
/// Every block the wallet follows writes a frame: about three days of
/// blocks, after which the fold takes the journal back to its start.
pub const FOLD_AFTER: u64 = 4096;
/// Pause before an envelope that a relay did not accept is offered again.
/// It doubles with every attempt up to [`PUBLISH_RETRY_MAX`]: a relay that
/// refuses is not asked a thousand times, and the journal is not filled
/// with notes about it.
pub const PUBLISH_RETRY_FIRST: Duration = Duration::from_secs(2);
/// Longest pause between two publications of the same envelope.
pub const PUBLISH_RETRY_MAX: Duration = Duration::from_secs(300);
/// Messages taken from the transport by one `paycore.delivery.receive`.
pub const MAX_RECEIVE: usize = 16;
/// Messages of one sender handled by one `paycore.delivery.receive`; the
/// rest stay with the transport for a later call.
pub const MAX_PER_SENDER: u32 = 4;
/// Invalid messages after which a sender is ignored until the wallet is
/// reopened or a new payment to that contact is started.
pub const MAX_STRIKES: u32 = 8;
/// Senders whose invalid messages are counted; more are not tracked and
/// their messages are dropped unread.
pub const MAX_TRACKED_SENDERS: usize = 1024;
/// Largest text taken from the transport, checked before decoding.
pub const MAX_INCOMING_TEXT: usize = 96 * 1024;
// New automatic S2 attempts per unlocked profile, shared by both mailboxes.
const AUTO_REPLY_INTERVAL: Duration = Duration::from_millis(250);
const AUTO_REPLY_BURST: u32 = 8;
const AUTO_RECEIVE_CHAIN: &str = "the chain is unavailable for automatic receive";

#[derive(Default)]
struct AutoReplyBudget {
    next: Option<Instant>,
}

impl AutoReplyBudget {
    fn take(&mut self, now: Instant) -> bool {
        let next = self.next.unwrap_or(now).max(now);
        let burst_room = AUTO_REPLY_INTERVAL.saturating_mul(AUTO_REPLY_BURST.saturating_sub(1));
        if next.saturating_duration_since(now) > burst_room {
            return false;
        }
        let Some(after) = next.checked_add(AUTO_REPLY_INTERVAL) else {
            return false;
        };
        self.next = Some(after);
        true
    }
}

#[cfg(test)]
mod auto_reply_tests {
    use super::*;

    #[test]
    fn automatic_reply_budget_refills_one_attempt_at_a_time_up_to_the_burst() {
        let mut budget = AutoReplyBudget::default();
        let now = Instant::now();
        for _ in 0..AUTO_REPLY_BURST {
            assert!(budget.take(now));
        }
        assert!(!budget.take(now));
        assert!(!budget.take(now + Duration::from_millis(249)));
        let next = now + AUTO_REPLY_INTERVAL;
        assert!(budget.take(next));
        assert!(!budget.take(next));
        let later = now + Duration::from_secs(60);
        for _ in 0..AUTO_REPLY_BURST {
            assert!(budget.take(later));
        }
        assert!(!budget.take(later));
    }
}

/// An error on its way to the caller: code, stable kind, optional reason.
struct Fail {
    code: i64,
    kind: &'static str,
    reason: String,
}

fn fail(code: i64, kind: &'static str, reason: &str) -> Fail {
    Fail {
        code,
        kind,
        reason: reason.to_string(),
    }
}

/// The most confirmations the owner can ask for before "received" (K190).
pub const MAX_K_CONF: u64 = 1000;

fn bad_params(reason: &str) -> Fail {
    fail(-32602, "invalid_params", reason)
}

impl From<CoreError> for Fail {
    fn from(e: CoreError) -> Fail {
        match e {
            CoreError::BadSlate(r) => fail(-32010, "bad_slate", r),
            CoreError::Refused(r) => fail(-32011, "refused", r),
            CoreError::NotFound => fail(-32012, "not_found", ""),
            CoreError::Conflict => fail(-32013, "conflict", ""),
            CoreError::UnknownOutcome => fail(-32014, "unknown_outcome", ""),
            CoreError::InsufficientFunds => fail(-32015, "insufficient_funds", ""),
            CoreError::FeeConsumesAmount => fail(-32016, "fee_consumes_amount", ""),
            CoreError::FeeShortfall(missing) => fail(-32017, "fee_shortfall", &missing.to_string()),
            CoreError::SendQuoteChanged => fail(-32018, "send_quote_changed", ""),
            CoreError::Commit(c) => fail(-32020, "storage", &format!("{c:?}")),
            CoreError::Open(_) => fail(-32021, "storage_open", ""),
            CoreError::Corrupt => fail(-32022, "corrupt", ""),
            CoreError::Rng => fail(-32023, "rng", ""),
            CoreError::Build => fail(-32024, "build", ""),
            CoreError::RepeatedCommitment => fail(-32025, "repeated_commitment", ""),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => c.checked_sub(b'0'),
            b'a'..=b'f' => c.checked_sub(b'a').and_then(|v| v.checked_add(10)),
            b'A'..=b'F' => c.checked_sub(b'A').and_then(|v| v.checked_add(10)),
            _ => None,
        }
    };
    b.chunks(2)
        .map(|pair| match pair {
            [hi, lo] => Some(nibble(*hi)?.checked_mul(16)?.checked_add(nibble(*lo)?)?),
            _ => None,
        })
        .collect()
}

/// Typed access to the `params` object.
/// Most outputs one collecting payment spends (K196): the transaction
/// stays far below the size a node takes.
const MAX_COLLECT: usize = 100;
/// Most small outputs a payment takes along on the owner's word (K196).
const GATHER_MOST: usize = 8;

struct Params<'a>(&'a Map<String, Value>);

fn self_payment_quote(
    inputs: &[[u8; 33]], amount: u64, fee: u64, spend_kept: bool,
) -> Value {
    let mut commits: Vec<_> = inputs.iter().map(|commit| hex(commit)).collect();
    commits.sort_unstable();
    json!({
        "amount": amount.to_string(), "fee": fee.to_string(), "inputs": inputs.len(),
        "commitments": commits, "replaces": null, "spend_kept": spend_kept,
    })
}

fn require_self_payment_quote(params: &Params<'_>, quote: &Value) -> Result<(), Fail> {
    match params.0.get("quote") {
        Some(approved) if approved == quote => Ok(()),
        Some(_) => Err(fail(-32011, "refused", "the payment plan has changed; review it again")),
        None => Err(bad_params("quote")),
    }
}

impl Params<'_> {
    fn text(&self, name: &str) -> Result<&str, Fail> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| bad_params(name))
    }

    /// Nanogrin: a non-negative integer, or a decimal string (the form used
    /// in results, safe for 53-bit number platforms).
    fn amount(&self, name: &str) -> Result<u64, Fail> {
        match self.0.get(name) {
            Some(Value::Number(n)) => n.as_u64().ok_or_else(|| bad_params(name)),
            Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                s.parse::<u64>().map_err(|_| bad_params(name))
            }
            _ => Err(bad_params(name)),
        }
    }

    fn amount_or(&self, name: &str, default: u64) -> Result<u64, Fail> {
        if self.0.contains_key(name) {
            self.amount(name)
        } else {
            Ok(default)
        }
    }

    fn flag(&self, name: &str) -> Result<bool, Fail> {
        match self.0.get(name) {
            None => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(bad_params(name)),
        }
    }

    fn send_terms(&self) -> Result<SendTerms, Fail> {
        let chosen = self.commits_opt("inputs")?;
        let spend_kept = self.flag("spend_kept")?;
        if spend_kept && chosen.is_none() {
            return Err(bad_params("spend_kept goes with inputs"));
        }
        Ok(SendTerms {
            entered: self.amount("amount")?,
            pricing: SendPricing {
                amount_includes_fee: self.flag("amount_includes_fee")?,
                auto_fee: self.flag("auto_fee")?,
            },
            chosen: chosen.map(|inputs| (inputs, spend_kept)),
        })
    }

    fn bytes<const N: usize>(&self, name: &str) -> Result<[u8; N], Fail> {
        unhex(self.text(name)?)
            .and_then(|v| <[u8; N]>::try_from(v).ok())
            .ok_or_else(|| bad_params(name))
    }

    /// A list of output commitments in hex, at most 256; absent is `None`.
    fn commits_opt(&self, name: &str) -> Result<Option<Vec<[u8; 33]>>, Fail> {
        let list = match self.0.get(name) {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Array(list)) if list.len() <= 256 => list,
            Some(_) => return Err(bad_params(name)),
        };
        let mut out = Vec::with_capacity(list.len());
        for item in list {
            let bytes = item.as_str().and_then(unhex).ok_or_else(|| bad_params(name))?;
            out.push(<[u8; 33]>::try_from(bytes.as_slice()).map_err(|_| bad_params(name))?);
        }
        Ok(Some(out))
    }

    fn bytes_opt<const N: usize>(&self, name: &str) -> Result<Option<[u8; N]>, Fail> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => self.bytes(name).map(Some),
        }
    }
}

fn delivery_name(s: DeliveryStatus) -> &'static str {
    match s {
        DeliveryStatus::Queued => "queued",
        DeliveryStatus::WaitingRelay => "waiting_relay",
        DeliveryStatus::RelayAccepted => "relay_accepted",
        DeliveryStatus::Expired => "expired",
        DeliveryStatus::QueueBusy => "queue_busy",
        DeliveryStatus::QueueFull => "queue_full",
    }
}

/// What became of an incoming message: its kind for the UI, whether the
/// transport may forget it, and extra fields of the event.
type Handled = (&'static str, bool, Vec<(&'static str, Value)>);

/// Slate bytes as the text that leaves the bridge.
fn encode_text(
    slatepack: bool,
    codec: &mut dyn ports::SlateCodec,
    slate: &[u8],
) -> Result<String, String> {
    if slatepack {
        fly_paycore_wallet::slatepack_encode(slate)
            .map_err(|_| "slate cannot be written as Slatepack text".to_string())
    } else {
        codec.encode(slate)
    }
}

fn delivery_text(
    codec: &mut dyn ports::SlateCodec,
    slate: &[u8],
    slatepack: bool,
    addresses: Option<([u8; 32], [u8; 32])>,
) -> Result<String, String> {
    if let Some((sender, recipient)) = addresses {
        return fly_paycore_wallet::slatepack_encode_between(slate, sender, recipient)
            .map_err(|_| "slate cannot be encrypted for the contact".to_string());
    }
    encode_text(slatepack, codec, slate)
}

fn message_state_name(state: MessageState) -> &'static str {
    match state {
        MessageState::Received => "received",
        MessageState::Waiting => "waiting",
        MessageState::RelayAccepted => "relay_accepted",
        MessageState::Expired => "expired",
        MessageState::Archived => "archived",
    }
}

/// Seconds of this computer's clock, for the time shown with a message
/// only; nothing is decided on it.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn stage_name(stage: SlateStage) -> &'static str {
    match stage {
        SlateStage::S1 => "S1",
        SlateStage::S2 => "S2",
        SlateStage::S3 => "S3",
        SlateStage::I1 => "I1",
        SlateStage::I2 => "I2",
        SlateStage::I3 => "I3",
        SlateStage::Unknown => "unknown",
    }
}

fn no_mailbox() -> Fail {
    fail(-32031, "no_mailbox", "")
}

fn no_chain() -> Fail {
    fail(-32032, "no_chain", "")
}

fn outcome_name(outcome: Broadcast) -> &'static str {
    match outcome {
        Broadcast::Accepted => "accepted",
        Broadcast::Rejected => "rejected",
        Broadcast::Unknown => "unknown",
    }
}

fn status_name(s: SendStatus) -> &'static str {
    match s {
        SendStatus::Prepared => "prepared",
        SendStatus::Cancelled => "cancelled",
        SendStatus::Released => "released",
        SendStatus::Unknown => "unknown",
        SendStatus::Finalized => "finalized",
        SendStatus::Confirmed => "confirmed",
        SendStatus::Contested => "contested",
        SendStatus::Dead => "dead",
    }
}

/// The payment core together with its ports.
pub struct Bridge<D: Dir, G: Guard, K: Keychain> {
    core: Core<D, G, K>,
    ports: Ports,
    mailboxes: mailbox_route::Mailboxes,
    /// Sign held replies without asking, on the selected tip.
    auto_sign: bool,
    /// The owner approved automatic finalization of these specific sends.
    /// It lives as long as the signing contexts, in this unlocked session.
    auto_finalize: BTreeMap<[u8; 16], Instant>,
    /// Pasted or claimed replies wait for the owner for this signing session.
    manual_finalize: BTreeSet<[u8; 16]>,
    /// Smallest amount answered by unattended receive through the mailbox.
    min_auto_amount: u64,
    auto_reply_budget: AutoReplyBudget,
    /// Invalid messages per sender, in memory only.
    strikes: BTreeMap<[u8; 32], u32>,
    /// Where the next pump starts, so a stuck envelope cannot starve others.
    pump_cursor: usize,
    /// First and longest pause between publications of one envelope.
    publish_retry: (Duration, Duration),
    /// When each waiting envelope may be offered again, and the pause that
    /// led there. In memory only: after a restart everything is due.
    publish_wait: BTreeMap<[u8; 16], (Instant, Duration)>,
    glaux_dials: BTreeMap<[u8; 16], [u8;32]>,
    /// The same for text messages, by message id.
    message_wait: BTreeMap<[u8; 32], (Instant, Duration)>,
    phrases: contact_phrase::Phrases,
    /// Slates cross the bridge as Slatepack text instead of going through
    /// the `SlateCodec` port.
    slatepack: bool,
    /// 0.5.1: switch unattended receive on by itself for a profile whose
    /// owner never chose. The product sets it; tests choose for themselves.
    auto_receive_default: bool,
    /// A failed default-setting write is retried at most once per interval.
    auto_receive_failure: Option<(Instant, Fail)>,
    auto_receive_failure_notice: bool,
    /// Where verified blocks come from, if the host has a chain layer.
    feed: Option<Box<dyn ChainFeed>>,
    /// A rollback below the journal floor needs a fresh verified anchor.
    awaiting_chain_anchor: bool,
    /// Which additional sync request to finish before asking for another block.
    chain_sync_tail: Option<SyncTail>,
    /// Starts the transport whenever the identity or the contacts change.
    factory: Option<ports::MailboxFactory>,
    /// Why the transport is not running, if the factory failed.
    transport_error: Option<String>,
    /// How long the chain layer was waited for; see `paycore.chain.timing`.
    asked: Asked,
    /// Whether the chain process has acknowledged cleanup after a completed search.
    old_cache_released: bool,
    kernel_history: historical_kernel::History,
    /// When a piece of old outputs was last read, and for how long after
    /// that the next one is taken to be on its way.
    old_read_at: Option<Instant>,
    old_coming_for: Duration,
    /// Whether the last `paycore.chain.sync` ended with the chain layer
    /// saying "nothing new": the wallet has every block the layer has.
    at_tip: bool,
    /// Confirmations after which an incoming payment is called received,
    /// if the owner chose a number (K190): at least 1. A word about the
    /// status only; it changes nothing about what can be spent.
    k_conf_owner: Option<u64>,
    /// When each finished transaction was last handed to the chain layer
    /// and what the answer was. In memory only.
    posted: BTreeMap<[u8; 16], (Instant, Broadcast)>,
    /// The same for the transactions of invoices this wallet issued, by slate.
    posted_invoices: BTreeMap<[u8; 16], (Instant, Broadcast)>,
    broadcast_every: Duration,
    fold_after: u64,
    /// Payments to and from an address through Tor.
    onion: onion::Side,
}

/// Counts and waits of following the chain layer since the bridge was
/// made. A measurement: nothing is decided by it.
#[derive(Default)]
struct Asked {
    rounds: u64,
    steps: u64,
    steps_took: Duration,
    pieces: u64,
    pieces_took: Duration,
    not_ready: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SyncTail {
    OldOutputs { full: bool },
    OldCleanup,
    HistoricalKernel,
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Wrap a core the host has opened.
    pub fn new(core: Core<D, G, K>, mut ports: Ports) -> Self {
        let mailboxes = mailbox_route::Mailboxes::new(ports.mailbox.take());
        Bridge {
            core,
            ports,
            mailboxes,
            auto_sign: false,
            auto_finalize: BTreeMap::new(),
            manual_finalize: BTreeSet::new(),
            min_auto_amount: 0,
            auto_reply_budget: AutoReplyBudget::default(),
            strikes: BTreeMap::new(),
            pump_cursor: 0,
            publish_retry: (PUBLISH_RETRY_FIRST, PUBLISH_RETRY_MAX),
            publish_wait: BTreeMap::new(),
            glaux_dials: BTreeMap::new(),
            message_wait: BTreeMap::new(),
            phrases: contact_phrase::Phrases::default(),
            slatepack: false,
            auto_receive_default: false,
            auto_receive_failure: None,
            auto_receive_failure_notice: false,
            feed: None,
            awaiting_chain_anchor: false,
            chain_sync_tail: None,
            factory: None,
            transport_error: None,
            asked: Asked::default(),
            old_cache_released: false,
            kernel_history: historical_kernel::History::default(),
            old_read_at: None,
            old_coming_for: OLD_COMING_FOR,
            at_tip: false,
            k_conf_owner: None,
            posted: BTreeMap::new(),
            posted_invoices: BTreeMap::new(),
            broadcast_every: BROADCAST_EVERY,
            fold_after: FOLD_AFTER,
            onion: onion::Side::default(),
        }
    }

    /// Give the bridge the chain layer to take verified blocks from. Without
    /// one, chain facts reach the core only through [`Bridge::core_mut`].
    pub fn set_chain_feed(&mut self, feed: Box<dyn ChainFeed>) {
        self.feed = Some(feed);
        self.awaiting_chain_anchor = false;
        self.chain_sync_tail = None;
    }

    /// Change for how long after a piece of old outputs the next one is
    /// taken to be on its way ([`OLD_COMING_FOR`]). Tests use zero.
    pub fn set_old_coming_for(&mut self, coming_for: Duration) {
        self.old_coming_for = coming_for;
    }

    /// Change how often a finished transaction is handed to the chain
    /// layer again ([`BROADCAST_EVERY`]). Tests use zero.
    pub fn set_broadcast_every(&mut self, every: Duration) {
        self.broadcast_every = every;
    }

    /// Change after how many frames the journal is folded ([`FOLD_AFTER`]).
    /// Tests use a few.
    pub fn set_fold_after(&mut self, frames: u64) {
        self.fold_after = frames.max(1);
    }

    /// Change the pauses between publications of one envelope (the first
    /// and the longest). Tests use zero.
    pub fn set_publish_retry(&mut self, first: Duration, longest: Duration) {
        self.publish_retry = (first, longest.max(first));
    }

    /// Let the bridge start the transport itself: now, and again whenever
    /// its identity or network changes. While the wallet has no identity
    /// there is no transport. A transport given in [`Ports::mailbox`] is replaced.
    pub fn set_mailbox_factory(&mut self, factory: ports::MailboxFactory) {
        self.stop_nostr();
        self.install_nostr(Some(factory));
    }

    /// Retire both relay clients before checking consent for their replacements.
    pub fn replace_nostr(
        &mut self,
        factory: Option<ports::MailboxFactory>,
        signal: Option<ports::MailboxFactory>,
        still_allowed: impl FnOnce() -> bool,
    ) -> bool {
        if let Some(glaux) = self.mailboxes.glaux.as_mut() {
            glaux.replace_signal_factory(None);
        }
        self.stop_nostr();
        let allowed = still_allowed();
        if allowed {
            if let (Some(glaux), Some(signal)) = (self.mailboxes.glaux.as_mut(), signal) {
                glaux.replace_signal_factory(Some(signal));
            }
        }
        self.install_nostr(factory.filter(|_| allowed));
        allowed
    }

    fn install_nostr(&mut self, factory: Option<ports::MailboxFactory>) {
        self.factory = factory;
        self.start_nostr();
        if self.mailboxes.nostr.is_none() {
            self.phrases.clear_transport();
        }
    }

    /// Give the session an independent GlauxMail transport.
    pub fn set_glaux_mailbox(&mut self, mailbox: Box<dyn ports::GlauxControl>) {
        self.mailboxes.glaux = Some(mailbox);
        self.update_glaux_contacts();
    }

    /// Issue a one-day GlauxMail invitation after the board caller has obtained direct-address consent.
    pub fn issue_board_glaux_invite(&mut self, listing: [u8; 32]) -> Result<String, String> {
        self.mailboxes.glaux.as_mut().ok_or("GlauxMail invitation issuance is unavailable")?
            .issue_board_invite(listing)
    }

    fn update_glaux_contacts(&mut self) {
        let contacts: Vec<_> = self.core.contacts().into_iter().filter_map(|c| c.glaux_invite.map(|invite| (c.key, invite))).collect();
        self.mailboxes.glaux_keys = contacts.iter().map(|(key, _)| *key).collect();
        if let Some(mailbox) = self.mailboxes.glaux.as_mut() {
            mailbox.update_contacts(&contacts);
        }
    }

    fn update_nostr_contacts(&mut self, previous: Vec<[u8; 32]>) {
        let contacts = self.contact_keys();
        if contacts == previous {
            return;
        }
        if let Err(why) = self.mailboxes.set_nostr_contacts(&contacts) {
            self.transport_error = Some(why.chars().take(200).collect());
        }
    }

    /// Stop the transport and start it again from what the journal says.
    fn restart_transport(&mut self) {
        self.update_glaux_contacts();
        if self.factory.is_none() {
            return;
        }
        self.stop_nostr();
        self.start_nostr();
    }

    fn stop_nostr(&mut self) {
        // the old one goes first: two transports must not answer for one identity
        self.mailboxes.drop_nostr();
        self.transport_error = None;
        // a new transport has not been asked anything yet
        self.publish_wait.clear();
        self.message_wait.clear();
    }

    fn reconfigure_network(
        &mut self,
        install: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.at_tip = false;
        self.awaiting_chain_anchor = false;
        self.chain_sync_tail = None;
        if let Some(feed) = self.feed.as_mut() {
            feed.suspend_network();
        }
        self.stop_nostr();
        self.suspend_onion_network();
        if let Some(glaux) = self.mailboxes.glaux.as_mut() {
            glaux.suspend_network();
        }
        let result = install();
        self.start_nostr();
        self.update_glaux_contacts();
        result
    }

    fn start_nostr(&mut self) {
        let contacts = self.contact_keys();
        let Some(factory) = self.factory.as_mut() else {
            return;
        };
        let (Some(identity_secret), Some(store_key), Some(identity)) = (
            self.core.identity_secret(),
            self.core.transport_store_key(),
            self.core.identity(),
        ) else {
            return;
        };
        let spec = ports::TransportSpec {
            identity_secret,
            identity_public: identity.public,
            store_key,
            contacts,
        };
        match factory(&spec) {
            Ok(mailbox) => self.mailboxes.nostr = Some(mailbox),
            Err(why) => self.transport_error = Some(why.chars().take(200).collect()),
        }
    }

    fn contact_keys(&self) -> Vec<[u8; 32]> {
        let mut keys: Vec<_> = self.core.contacts().into_iter()
            .filter(|c| c.glaux_invite.is_none()).map(|c| c.key).collect();
        keys.sort_unstable();
        keys
    }

    fn identity_json(&self) -> Result<Value, Fail> {
        Ok(match self.core.identity() {
            None => json!({ "public": null }),
            Some(i) => json!({
                "public": hex(&i.public),
                "npub": fly_paycore_wallet::npub_encode(&i.public)?,
                "imported": i.imported,
                "previous": i
                    .previous
                    .iter()
                    .map(fly_paycore_wallet::npub_encode)
                    .collect::<Result<Vec<_>, _>>()?,
            }),
        })
    }

    /// Exchange slates as Slatepack text, the format other Grin wallets
    /// read and write, instead of using the `SlateCodec` port. Text coming
    /// in may be plain or encrypted for this wallet's address; text going
    /// out is plain, so it relies on the channel for privacy: the message
    /// transport encrypts it, a user pasting it by hand should know.
    pub fn set_slatepack(&mut self, on: bool) {
        self.slatepack = on;
    }

    /// Unattended receive is on by default: switched on as soon as the
    /// chain can authenticate range proofs, unless the owner chose.
    pub fn set_auto_receive_default(&mut self, on: bool) {
        self.auto_receive_default = on;
    }

    fn decode_text(&mut self, text: &str) -> Result<Vec<u8>, String> {
        if self.slatepack {
            self.core
                .slatepack_decode(text)
                .map_err(|_| "not Slatepack text this wallet can read".to_string())
        } else {
            self.ports.codec.decode(text)
        }
    }

    fn delivery_addresses(&self, contact: &[u8; 32]) -> Result<Option<([u8; 32], [u8; 32])>, CoreError> {
        if !self.slatepack {
            return Ok(None);
        }
        self.core.contacts().into_iter().find(|c| &c.key == contact)
            .and_then(|c| c.address)
            .map(|recipient| self.core.receive_address().map(|sender| (sender, recipient)))
            .transpose()
    }

    /// Let replies that arrive through the mailbox be signed without asking
    /// the user. Off by default. It is a host decision and deliberately not
    /// a JSON method. Even when on, signing happens only while the chain
    /// layer reports a selected tip and the wallet state stands on it.
    pub fn set_auto_sign(&mut self, on: bool) {
        self.auto_sign = on;
    }

    /// Smallest amount unattended receive answers through the mailbox.
    pub fn set_min_auto_amount(&mut self, nanogrin: u64) {
        self.min_auto_amount = nanogrin;
    }

    /// The core, for reads by the host.
    pub fn core(&self) -> &Core<D, G, K> {
        &self.core
    }

    /// The core, for the chain layer (`chain_advance`, `chain_rollback`,
    /// `chain_reanchor`, `checkpoint`).
    pub fn core_mut(&mut self) -> &mut Core<D, G, K> {
        &mut self.core
    }

    /// Give the core back (closing the wallet).
    pub fn into_core(self) -> Core<D, G, K> {
        self.core
    }

    /// Handle one JSON-RPC 2.0 request and return the response text. Never
    /// panics on any input. A request without `id` (a notification) is
    /// executed and answered with an empty string. Batches are not supported.
    pub fn call(&mut self, request: &str) -> String {
        if request.len() > MAX_REQUEST_LEN {
            return respond(
                Value::Null,
                Err(fail(-32600, "invalid_request", "too large")),
            );
        }
        let parsed: Value = match serde_json::from_str(request) {
            Ok(v) => v,
            Err(_) => return respond(Value::Null, Err(fail(-32700, "parse_error", ""))),
        };
        let Some(obj) = parsed.as_object() else {
            return respond(Value::Null, Err(fail(-32600, "invalid_request", "")));
        };
        let id = obj.get("id").cloned();
        let valid_id = matches!(
            id,
            None | Some(Value::Null) | Some(Value::Number(_)) | Some(Value::String(_))
        );
        let method = obj.get("method").and_then(Value::as_str);
        let (Some(method), true, Some("2.0")) =
            (method, valid_id, obj.get("jsonrpc").and_then(Value::as_str))
        else {
            return respond(Value::Null, Err(fail(-32600, "invalid_request", "")));
        };
        let empty = Map::new();
        let params = match obj.get("params") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(m)) => m,
            Some(_) => {
                return respond(
                    id.unwrap_or(Value::Null),
                    Err(bad_params("params must be an object")),
                )
            }
        };
        let result = self.dispatch(method, &Params(params));
        match id {
            Some(id) => respond(id, result),
            None => String::new(),
        }
    }

    fn wallet_basis(&self) -> ports::PaymentBasis {
        let basis = self.ports.chain.payment_basis();
        let state = match basis.state {
            fly_paycore_wallet::ChainState::AtTip
                if basis.selected.is_none() || basis.selected != self.core.tip() =>
            {
                fly_paycore_wallet::ChainState::Behind
            }
            state => state,
        };
        // how many confirmations make an incoming payment "received" is the
        // owner's to say (K190); the chain layer's number stands until they do
        ports::PaymentBasis { state, k_conf: self.k_conf_owner.unwrap_or(basis.k_conf).max(1), ..basis }
    }

    fn with_signing_chain<T>(
        &mut self,
        sign: impl FnOnce(&mut Core<D, G, K>, Option<(u64, [u8; 32])>, &mut dyn FnMut() -> bool) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let selected = self.wallet_basis().signing_tip();
        let chain = &self.ports.chain;
        let mut still_current = || selected.is_some() && chain.payment_basis().signing_tip() == selected;
        sign(&mut self.core, selected, &mut still_current)
    }

    fn finalize_held(&mut self, op: &[u8; 16]) -> Result<Finalized, CoreError> {
        self.with_signing_chain(|core, selected, check| core.send_finalize_held_if_current(op, selected, check))
    }

    fn wait_for_user_signature(&mut self, op: &[u8; 16]) {
        if self.core.send_held(op).is_some() || self.core.send_waiting_for_chain(op) {
            self.auto_finalize.remove(op);
            self.manual_finalize.insert(*op);
        }
    }

    fn auto_finalize_held(&mut self, op: &[u8; 16]) -> Result<(), CoreError> {
        if self.manual_finalize.contains(op) {
            return Err(CoreError::Refused("the held reply waits for the owner's signature"));
        }
        self.finalize_held(op)?;
        Ok(())
    }

    fn reply_needs_signature(&self, op: &[u8; 16]) -> bool {
        self.core.send_held(op).is_some()
            && (self.manual_finalize.contains(op) || (!self.auto_sign && !self.auto_finalize.contains_key(op)))
    }

    /// A window can attach again while the wallet process is still open.
    fn auto_finalizing_seconds(&self, op: &[u8; 16], status: SendStatus) -> Option<u64> {
        if !matches!(status, SendStatus::Prepared | SendStatus::Finalized) && !self.core.send_waiting_for_chain(op) {
            return None;
        }
        let started = *self.auto_finalize.get(op)?;
        Some(self.ports.clock.monotonic_now().saturating_duration_since(started).as_secs())
    }

    fn require_signing_tip(&self) -> Result<(), CoreError> {
        self.wallet_basis().signing_tip()
            .map(|_| ())
            .ok_or(CoreError::Refused("waiting for a verified chain before signing"))
    }

    fn automatic_reply(&self, slate: &[u8], minimum: u64) -> Result<Vec<u8>, CoreError> {
        if !self.ports.chain.unattended_receive_allowed() {
            return Err(CoreError::Refused(AUTO_RECEIVE_CHAIN));
        }
        let reply = self.core.receive_stateless(slate, minimum)?;
        // An unpublished stateless reply can be discarded if policy changed
        // during signing. A saved transport envelope follows its own retry rules.
        if !self.ports.chain.unattended_receive_allowed() {
            return Err(CoreError::Refused(AUTO_RECEIVE_CHAIN));
        }
        Ok(reply)
    }

    fn outgoing_state(&self, op: &[u8; 16], status: SendStatus) -> &'static str {
        if status == SendStatus::Unknown && self.core.send_waiting_for_chain(op) {
            "awaiting_chain"
        } else {
            status_name(status)
        }
    }

    fn slate_in(&mut self, p: &Params<'_>) -> Result<Vec<u8>, Fail> {
        let text = p.text("slate")?;
        self.decode_text(text)
            .map_err(|e| fail(-32030, "codec", &e))
    }

    fn slate_out(&mut self, slate: &[u8]) -> Result<Value, Fail> {
        encode_text(self.slatepack, self.ports.codec.as_mut(), slate)
            .map(Value::String)
            .map_err(|e| fail(-32030, "codec", &e))
    }

    fn finalized(&mut self, fin: &Finalized) -> Result<Value, Fail> {
        let summary = fly_paycore_wallet::slate_summary(&fin.s3)?;
        let proof = match &fin.payment_proof {
            None => Value::Null,
            Some(p) => json!({
                "amount": p.amount.to_string(),
                "excess": hex(&p.excess),
                "sender_address": hex(&p.sender_address),
                "receiver_address": hex(&p.receiver_address),
                "signature": hex(&p.signature),
            }),
        };
        Ok(json!({
            "tx": hex(&fin.tx),
            "slate": self.slate_out(&fin.s3)?,
            "excess": hex(&fin.excess),
            "amount": (summary.amount > 0).then(|| summary.amount.to_string()),
            "fee": (summary.fee > 0).then(|| summary.fee.to_string()),
            "payment_proof": proof,
        }))
    }

    fn balance_json(&self) -> Value {
        let b = self.core.balance();
        // While the search for old outputs is under way the sums
        // are what the wallet knows, not all the seed holds: an
        // output may yet be found, and one may yet prove spent.
        // The sums are given as they are, with that said.
        let incomplete = self.core.old_search().is_some_and(|search| search.next.is_some());
        json!({
            "spendable": b.spendable.to_string(),
            "reserved": b.reserved.to_string(),
            "immature": b.immature.to_string(),
            // K195: unspent and marked "not to be spent" by the owner
            "kept": b.kept.to_string(),
            "incomplete": incomplete,
        })
    }

    fn dispatch(&mut self, method: &str, p: &Params<'_>) -> Result<Value, Fail> {
        match method {
            "paycore.info" => Ok(json!({
                "api_version": API_VERSION,
                "max_request_len": MAX_REQUEST_LEN,
                "max_slate_len": fly_paycore_wallet::MAX_SLATE_LEN,
                "max_open_drafts": fly_paycore_wallet::MAX_OPEN_DRAFTS,
                "draft_ttl_secs": fly_paycore_wallet::DRAFT_TTL_SECS,
                "r_undo": fly_paycore_wallet::R_UNDO,
                "tip_height": self.core.tip_height(),
                "auto_receive_since": self.core.auto_receive_since(),
                "auto_receive_error": self.auto_receive_failure.as_ref().map(|(_, error)| &error.reason),
                // key branches this journal opened, and whether that is above the risk budget
                "branches": self.core.branches().branches().len(),
                "branch_budget_exceeded": self.core.branch_budget_exceeded(),
            })),
            "paycore.balance" => Ok(self.balance_json()),
            "paycore.address" => {
                let (key, address) = self.core.receive_addresses()?;
                Ok(json!({ "address": hex(&key), "slatepack": address }))
            }
            // ----- the wallet's outputs and the owner's marks (K195)
            "paycore.outputs.list" => {
                let list: Vec<Value> = self
                    .core
                    .outputs()
                    .into_iter()
                    .map(|o| {
                        json!({
                            "commit": hex(&o.commit),
                            "amount": o.value.to_string(),
                            "height": o.height,
                            "by_search": o.old,
                            "coinbase": o.coinbase,
                            "state": if o.reserved { "reserved" } else if o.immature { "immature" } else { "spendable" },
                            "kept": o.kept,
                            "main_account": o.main_account,
                            "key_index": o.key_index,
                        })
                    })
                    .collect();
                // 0.5.2B-ref step 4: new outputs (and a move) take m/0/0/n only once
                // the wallet knows which of those keys its words were given
                Ok(json!({ "outputs": list, "tip_height": self.core.tip_height(), "standard_ready": self.core.standard_keys_ready() }))
            }
            "paycore.outputs.keep" => {
                let commit = p.bytes::<33>("commit")?;
                let on = match p.0.get("on") {
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(bad_params("on")),
                };
                self.core.output_keep(&commit, on)?;
                Ok(json!({ "kept": on }))
            }
            // K196: selected outputs into one, by a payment to this wallet
            // itself. Prepared, answered and signed here in one call; if
            // the answer or the signature fails, the payment is cancelled
            // and its outputs are free again. The transaction goes to the
            // network the way every signed payment does.
            "paycore.outputs.collect" => {
                let chosen = p.commits_opt("inputs")?;
                let spend_kept = p.flag("spend_kept")?;
                if spend_kept && chosen.is_none() {
                    return Err(bad_params("spend_kept goes with inputs"));
                }
                // asked what it would come to: nothing is made or written
                let plan = p.flag("plan")?;
                if !plan { self.require_signing_tip()?; }
                let (commits, amount, fee) = self.core.collect_plan(chosen.as_deref(), MAX_COLLECT)?;
                let quote = self_payment_quote(&commits, amount, fee, spend_kept);
                if plan { return Ok(quote); }
                require_self_payment_quote(p, &quote)?;
                let (prepared, amount, fee, count) = self.core.collect_prepare(Some(commits), spend_kept, MAX_COLLECT)?;
                let op = prepared.op;
                // the wallet answers its own request and signs the answer.
                // A failure on the way leaves an ordinary payment in the
                // history, to be finished or cancelled like any other: the
                // store that failed lets nothing more be written before the
                // wallet is opened again
                let slate = self.slate_out(&prepared.s1)?;
                let mut ask = Map::new();
                ask.insert("slate".into(), slate);
                let reply = self.dispatch("paycore.receive.draft", &Params(&ask))?;
                let mut end = Map::new();
                end.insert("op".into(), json!(hex(&op)));
                end.insert("slate".into(), reply.get("slate").cloned().unwrap_or(Value::Null));
                let done = self.dispatch("paycore.send.finalize", &Params(&end))?;
                Ok(json!({ "op": hex(&op), "amount": amount.to_string(), "fee": fee.to_string(), "inputs": count, "tx": done.get("tx").cloned().unwrap_or(Value::Null) }))
            }
            // K197: the owner takes back a signed payment that is in no
            // block: the wallet pays itself with the same inputs, and only
            // one of the two can be in a block. `plan`: only what it comes to
            "paycore.history" => {
                let basis = self.wallet_basis();
                let history_is_current = self.at_tip
                    && basis.state == fly_paycore_wallet::ChainState::AtTip
                    && self.core.old_search().is_none_or(|search| search.next.is_none());
                let sends: Vec<Value> = self
                    .core
                    .sends()
                    .into_iter()
                    .map(|(op, st, amount, fee)| {
                        let observed = self.core.send_kernel_height(&op);
                        let excess = self.core.send_kernel_excess(&op);
                        let historical = (history_is_current && observed.is_none())
                            .then(|| self.kernel_history.evidence(&op)).flatten();
                        let (accepted, rejected, unknown) = if st == SendStatus::Finalized {
                            self.core.broadcast_attempts(&op).unwrap_or_default()
                        } else {
                            (0, 0, 0)
                        };
                        json!({
                            "op": hex(&op),
                            "state": if historical.is_some() { "confirmed" } else { self.outgoing_state(&op, st) },
                            "amount": amount.to_string(),
                            "fee": fee.to_string(),
                            "delivery": self.core.delivery_status(&op).map(delivery_name),
                            "reply_held": self.core.send_held(&op).is_some() || self.core.send_waiting_for_chain(&op),
                            "reply_needs_signature": self.reply_needs_signature(&op),
                            "auto_finalizing_seconds": historical.is_none().then(|| self.auto_finalizing_seconds(&op, st)).flatten(),
                            "request_id": self.core.send_request_id(&op).map(|id| hex(&id)),
                            "invoice": self.core.send_is_invoice(&op),
                            "locked": self.core.send_locked(&op),
                            "session_expired": self.core.send_session_expired(&op),
                            "deliver_to": self.core.delivery_contact(&op).map(|key| hex(&key)),
                            "kernel_height": observed.or(historical.map(|e| e.height)),
                            "kernel_excess": excess.map(|e| hex(&e)),
                            "kernel_from_history": historical.is_some(),
                            "kernel_height_bound": self.core.send_kernel_height_bound(&op) || historical.is_some_and(|e| !e.exact),
                            "kernel_history_bytes": self.kernel_history.consent(&op),
                            "kernel_history_reading": self.kernel_history.working(&op),
                            // the payment's own number: an incoming payment
                            // with the same one is this wallet paying itself (K196)
                            "slate_id": self.core.send_slate_id(&op).map(|id| hex(&id)),
                            // K197: the payment this one replaces, and the
                            // payment under way that replaces this one
                            "direct": self.core.send_direct(&op),
                            "broadcast_accepted": accepted > 0,
                            "broadcast_pending": unknown > 0 && rejected == 0,
                            "replaces": self.core.send_replaces(&op).map(|id| hex(&id)),
                            "replaced_by": self.core.send_replaced_by(&op).map(|id| hex(&id)),
                            "made_height": self.core.send_made_height(&op),
                            "signed": excess.is_some(),
                        })
                    })
                    .collect();
                let drafts = self.core.incomings();
                let incoming: Vec<Value> = drafts.into_iter()
                    .map(|(id, value, abandoned)| {
                        let evidence = self.core.observe_incoming(&id, basis.state, basis.k_conf);
                        let request = self.core.incoming_request(&id);
                        let fee = request.as_deref()
                            .and_then(|s1| fly_paycore_wallet::slate_summary(s1).ok())
                            .filter(|s1| s1.stage == SlateStage::S1 && s1.fee > 0)
                            .map(|s1| s1.fee.to_string());
                        json!({
                            "status": evidence.as_ref().map(|o| o.status),
                            "status_rule": evidence.as_ref().and_then(|o| o.status_rule).map(|r| format!("{r:?}")),
                            "slate_id": hex(&id),
                            "request_id": self.core.incoming_request_id(&id).map(|req| hex(&req)),
                            "amount": value.to_string(),
                            "fee": fee,
                            "abandoned": abandoned,
                            // its key is already used on the chain: cancelled, the owner is told
                            "key_reused": self.core.incoming_key_reused(&id),
                            // handed out while the search for old outputs runs: checked again
                            "rechecking": !abandoned && self.core.old_search_running(),
                            "session_expired": self.core.invoice_session_expired(&id),
                            "signature_unknown": self.core.invoice_signature_unknown(&id),
                            "kernel_height": self.core.incoming_kernel_height(&id),
                            "kernel_excess": self.core.incoming_kernel_excess(&id).map(|e| hex(&e)),
                            "made_height": self.core.incoming_made_height(&id),
                            "reply_kept": self.core.incoming_reply(&id).is_some(),
                            // K200: the sender's text is kept and can be shown again
                            "request_kept": request.is_some(),
                            // 0.5.2B: an invoice issued here, whose text can be shown again
                            "invoice": self.core.issued_invoice(&id).is_some(),
                        })
                    })
                    .collect();
                // K194: money that came with no record of a payment is listed too
                let found: Vec<Value> = self
                    .core
                    .unrecorded_outputs()
                    .into_iter()
                    .map(|o| {
                        json!({
                            "commit": hex(&o.commit),
                            "amount": o.value.to_string(),
                            "height": o.height,
                            "by_search": o.old,
                            "coinbase": o.coinbase,
                            "spent_height": o.spent,
                        })
                    })
                    .collect();
                // 0.5.2B-ref: what the same words spent elsewhere, by block
                let spent_elsewhere: Vec<Value> = self
                    .core
                    .spent_elsewhere()
                    .into_iter()
                    .map(|(height, value, outputs)| json!({ "height": height, "amount": value.to_string(), "outputs": outputs }))
                    .collect();
                let k_conf = basis.k_conf;
                Ok(json!({ "sends": sends, "incoming": incoming, "found": found, "spent_elsewhere": spent_elsewhere, "at_tip": basis.state == fly_paycore_wallet::ChainState::AtTip, "k_conf": k_conf, "gather": self.core.gathers(), "tip_height": self.core.tip_height() }))
            }
            "paycore.history.download_kernel" => {
                let op = p.bytes::<16>("op")?;
                let bytes = p.amount("bytes")?;
                if !self.core.historical_kernel_candidates().any(|(candidate, _, _)| candidate == op)
                    || !self.kernel_history.approve(&op, bytes)
                {
                    return Err(CoreError::Refused("the kernel history estimate changed").into());
                }
                Ok(json!({}))
            }

            // ----- reading a slate before deciding (K119)
            "paycore.slate.read" => {
                let slate = self.slate_in(p)?;
                let sum = fly_paycore_wallet::slate_summary(&slate)?;
                Ok(json!({
                    "stage": stage_name(sum.stage),
                    "slate_id": hex(&sum.id),
                    // a reply in the compact form does not repeat them: null,
                    // never a zero a window could show as a real amount
                    "amount": (sum.amount > 0).then(|| sum.amount.to_string()),
                    "fee": (sum.fee > 0).then(|| sum.fee.to_string()),
                    "ttl_cutoff_height": sum.ttl_cutoff_height,
                    "sender_address": sum.sender.map(|a| hex(&a)),
                    "receiver_address": sum.receiver.map(|a| hex(&a)),
                }))
            }

            // ----- sending
            "paycore.send.intent" => {
                if let Some(op) = self.core.pending_send_receipt() {
                    return Ok(json!({"pending": hex(&op)}));
                }
                let mut id = [0u8; 16];
                getrandom::getrandom(&mut id).map_err(|_| CoreError::Rng)?;
                Ok(json!({"intent_id": hex(&id)}))
            }
            "paycore.send.ack" => {
                self.core.acknowledge_send_receipt(&p.bytes::<16>("op")?)?;
                Ok(json!({}))
            }
            "paycore.send.quote" => {
                let terms = p.send_terms()?;
                let expired = p.bytes_opt::<16>("expired_contact_op")?;
                let quote = self.core.send_quote_after_cancel(&terms, expired.as_ref())?;
                Ok(json!({
                    "entered": quote.entered.to_string(),
                    "amount": quote.amount.to_string(),
                    "fee": quote.fee.to_string(),
                    "debit": quote.debit.to_string(),
                }))
            }
            "paycore.send.prepare" => {
                let terms = p.send_terms()?;
                let ttl = p.amount_or("ttl_cutoff_height", 0)?;
                let proof_to = p.bytes_opt::<32>("proof_to")?;
                let replaces = p.bytes_opt::<16>("replaces")?;
                let late = p.flag("late")?;
                let not_a_repeat = p.flag("not_a_repeat")?;
                let deliver_to = p.bytes_opt::<32>("deliver_to")?;
                let auto_finalize = p.flag("auto_finalize")?;
                if auto_finalize && deliver_to.is_none() {
                    return Err(bad_params("auto_finalize needs a delivery contact"));
                }
                let priced = ["amount_includes_fee", "auto_fee", "expected_amount", "expected_fee"]
                    .iter()
                    .any(|key| p.0.contains_key(*key));
                let expected = if priced {
                    Some((p.amount("expected_amount")?, p.amount("expected_fee")?))
                } else {
                    None
                };
                if (terms.chosen.is_some() || priced) && (late || replaces.is_some() || not_a_repeat) {
                    return Err(bad_params("inputs and send quotes are for ordinary payments only"));
                }
                let intent = if let Some(id) = p.bytes_opt::<16>("intent_id")? {
                    if expected.is_none() { return Err(bad_params("intent_id requires quoted terms")); }
                    let canonical: BTreeMap<_, _> = p.0.iter().collect();
                    let bytes = serde_json::to_vec(&canonical).map_err(|_| bad_params("invalid intent"))?;
                    let digest = fly_paycore_wallet::send_intent_digest(&bytes);
                    if self.core.send_intent_replay(&id, &digest)? {
                        return Ok(json!({"op":hex(&id), "replayed":true}));
                    }
                    Some((id, digest))
                } else { None };
                if let Some(to) = deliver_to {
                    if replaces.is_some() || not_a_repeat {
                        return Err(bad_params(
                            "deliver_to cannot be combined with replaces or not_a_repeat",
                        ));
                    }
                    let slatepack = self.slatepack;
                    let addresses = self.delivery_addresses(&to)?;
                    if !self.mailboxes.running() { return Err(no_mailbox()); }
                    if self.mailboxes.nostr_waiting(&to) {
                        return Err(fail(-32019, "transport_starting", ""));
                    }
                    let codec = &mut self.ports.codec;
                    let mailbox = &mut self.mailboxes;
                    let mut seal = |s1: &[u8]| -> Result<Envelope, String> {
                        let text = delivery_text(codec.as_mut(), s1, slatepack, addresses)?;
                        mailbox.seal(&to, &text)
                    };
                    let prepared = if let Some(expected) = expected {
                        self.core.send_prepare_priced_intent(terms, expected, ttl, proof_to, Some((to, &mut seal)), intent)?
                    } else if let Some((inputs, spend_kept)) = terms.chosen {
                        self.core.send_prepare_chosen(terms.entered, ttl, inputs, spend_kept, proof_to, Some((to, &mut seal)))?
                    } else {
                        self.core.send_prepare_delivery(terms.entered, ttl, proof_to, late, to, &mut seal)?
                    };
                    if auto_finalize {
                        self.auto_finalize.insert(prepared.op, self.ports.clock.monotonic_now());
                    }
                    // a new payment to a contact gives it a clean slate
                    self.strikes.remove(&to);
                    return Ok(json!({
                        "op": hex(&prepared.op),
                        "slate": self.slate_out(&prepared.s1)?,
                        "delivery": "queued",
                    }));
                }
                if let Some(expected) = expected {
                    let prepared = self.core.send_prepare_priced_intent(terms, expected, ttl, proof_to, None, intent)?;
                    return Ok(json!({ "op": hex(&prepared.op), "slate": self.slate_out(&prepared.s1)? }));
                }
                if let Some((inputs, spend_kept)) = terms.chosen {
                    let prepared = self.core.send_prepare_chosen(terms.entered, ttl, inputs, spend_kept, proof_to, None)?;
                    return Ok(json!({ "op": hex(&prepared.op), "slate": self.slate_out(&prepared.s1)? }));
                }
                let amount = terms.entered;
                let prepared = match (late, proof_to, replaces) {
                    (true, _, None) => self.core.send_prepare_late(amount, ttl, proof_to)?,
                    (true, _, Some(_)) => {
                        return Err(bad_params("late lock cannot replace an operation"))
                    }
                    (false, Some(to), None) => {
                        if not_a_repeat {
                            return Err(bad_params(
                                "proof_to cannot be combined with not_a_repeat",
                            ));
                        }
                        self.core.send_prepare_with_proof(amount, ttl, to)?
                    }
                    (false, Some(_), Some(_)) => {
                        return Err(bad_params("proof_to cannot be combined with replaces"))
                    }
                    (false, None, _) => {
                        self.core
                            .send_prepare(amount, ttl, replaces, not_a_repeat)?
                    }
                };
                Ok(json!({
                    "op": hex(&prepared.op),
                    "slate": self.slate_out(&prepared.s1)?,
                }))
            }
            "paycore.send.finalize" => {
                let op = p.bytes::<16>("op")?;
                let s2 = self.slate_in(p)?;
                self.core.send_hold_reply(&op, &s2)?;
                self.wait_for_user_signature(&op);
                let fin = self.finalize_held(&op)?;
                self.finalized(&fin)
            }
            "paycore.send.cancel" => {
                // `release_locked`: the user was told that a payment locked
                // after a rollback may have been signed, and gives it up
                let op = p.bytes::<16>("op")?;
                if p.flag("release_locked")? {
                    self.core.send_release_locked(&op)?;
                } else {
                    self.core.send_cancel(&op)?;
                }
                self.forget_onion_send(&op);
                Ok(json!({}))
            }
            "paycore.send.status" => {
                let op = p.bytes::<16>("op")?;
                let st = self.core.send_status(&op).ok_or(CoreError::NotFound)?;
                let observed = self.core.send_kernel_height(&op);
                let historical = self.kernel_history.evidence(&op).filter(|_| {
                    observed.is_none() && self.at_tip
                        && self.core.old_search().is_none_or(|search| search.next.is_none())
                        && self.wallet_basis().state == fly_paycore_wallet::ChainState::AtTip
                });
                let (accepted, rejected, unknown) =
                    self.core.broadcast_attempts(&op).unwrap_or((0, 0, 0));
                let obs = self.core.observe_send(&op).ok_or(CoreError::NotFound)?;
                Ok(json!({
                    "state": if historical.is_some() { "confirmed" } else { self.outgoing_state(&op, st) },
                    "kernel_height": observed.or(historical.map(|e| e.height)),
                    "kernel_from_history": historical.is_some(),
                    "kernel_height_bound": self.core.send_kernel_height_bound(&op) || historical.is_some_and(|e| !e.exact),
                    "session_expired": self.core.send_session_expired(&op),
                    "reserve": obs.reserve,
                    "conflict": obs.conflict,
                    "broadcasts": { "accepted": accepted, "rejected": rejected, "unknown": unknown },
                    "delivery": self.core.delivery_status(&op).map(delivery_name),
                    "reply_held": self.core.send_held(&op).is_some() || self.core.send_waiting_for_chain(&op),
                    "reply_needs_signature": self.reply_needs_signature(&op),
                    "auto_finalizing_seconds": historical.is_none().then(|| self.auto_finalizing_seconds(&op, st)).flatten(),
                }))
            }
            "paycore.send.hold_reply" => {
                let op = p.bytes::<16>("op")?;
                if p.0.contains_key("slate") {
                    let s2 = self.slate_in(p)?;
                    self.core.send_hold_reply(&op, &s2)?;
                } else if self.core.send_held(&op).is_none() && !self.core.send_waiting_for_chain(&op) {
                    return Err(CoreError::Refused("no reply is held for this operation").into());
                }
                self.wait_for_user_signature(&op);
                Ok(json!({}))
            }
            "paycore.send.finalize_held" => {
                // the user looked at the payment and confirmed it
                let op = p.bytes::<16>("op")?;
                self.wait_for_user_signature(&op);
                let fin = self.finalize_held(&op)?;
                self.finalized(&fin)
            }

            // ----- transport identity and contacts
            "paycore.identity.get" => self.identity_json(),
            "paycore.identity.create" => {
                let before = self.core.identity().map(|i| i.public);
                self.core.identity_create(p.flag("replace")?)?;
                if before != self.core.identity().map(|i| i.public) {
                    self.phrases = contact_phrase::Phrases::default();
                    self.restart_transport();
                }
                self.identity_json()
            }
            "paycore.identity.import" => {
                let before = self.core.identity().map(|i| i.public);
                let secret = fly_paycore_wallet::nsec_decode(p.text("nsec")?)
                    .map_err(|_| bad_params("nsec"))?;
                self.core.identity_import(&secret, p.flag("replace")?)?;
                if before != self.core.identity().map(|i| i.public) {
                    self.phrases = contact_phrase::Phrases::default();
                    self.restart_transport();
                }
                self.identity_json()
            }
            "paycore.identity.export" => {
                // the backup of the identity; whoever reads it can speak as
                // this wallet on the transport, though not spend from it
                let secret = self.core.identity_secret().ok_or(CoreError::NotFound)?;
                let nsec = fly_paycore_wallet::nsec_encode(&secret)?;
                Ok(json!({ "nsec": nsec.as_str() }))
            }
            "paycore.contacts.list" => {
                let now = Instant::now();
                let list = self
                    .core
                    .contacts()
                    .iter()
                    .map(|c| {
                        Ok(json!({
                            "key": hex(&c.key),
                            "npub": if c.glaux_invite.is_none() { Some(fly_paycore_wallet::npub_encode(&c.key)?) } else { None },
                            "transport": if c.glaux_invite.is_some() { "glaux" } else { "nostr" },
                            "needs_signed_invite": c.glaux_invite.as_deref().is_some_and(|invite| invite.starts_with("glaux1:")),
                            "name": c.name,
                            "address": c.address.as_ref().map(|a| hex(a)),
                            "phrase": self.contact_phrase_state(&c.key, c.address.is_some(), c.glaux_invite.is_none(), now),
                            // K199: the owner compared the check code with this contact
                            "checked": c.checked,
                        }))
                    })
                    .collect::<Result<Vec<Value>, Fail>>()?;
                Ok(json!({ "contacts": list }))
            }
            // K199: the six words both wallets show when each has the
            // other's key and address right; and the owner's mark that
            // they were compared
            "paycore.contacts.code" => {
                let key = p.bytes::<32>("key")?;
                Ok(json!({ "words": self.core.contact_code(&key)? }))
            }
            "paycore.contacts.compare" => {
                let key = p.bytes::<32>("key")?;
                if let Some(expected) = p.bytes_opt::<32>("expected_address")? {
                    if !self.core.contacts().iter().any(|c| c.key == key && c.address == Some(expected)) {
                        return Err(CoreError::Refused("the contact details changed").into());
                    }
                }
                self.start_contact_phrase(key)
            }
            "paycore.contacts.check" => {
                let key = p.bytes::<32>("key")?;
                let on = match p.0.get("on") {
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(bad_params("on")),
                };
                self.set_contact_checked(key, on)?;
                Ok(json!({ "checked": on }))
            }
            "paycore.contacts.add" | "paycore.contacts.set" => {
                let key = match p.bytes_opt::<32>("key")? {
                    Some(k) => k,
                    None => fly_paycore_wallet::npub_decode(p.text("npub")?)
                        .map_err(|_| bad_params("npub"))?,
                };
                let name = p.text("name")?;
                let address = p.bytes_opt::<32>("address")?;
                let adding = method == "paycore.contacts.add";
                if adding && self.core.has_contact(&key) {
                    return Ok(json!({"added": false}));
                }
                let before = self.contact_keys();
                if self.mailboxes.glaux_keys.contains(&key) {
                    self.core.contact_edit_glaux(key, name, address)?;
                } else {
                    self.core.contact_set(key, name, address)?;
                }
                self.invalidate_contact_phrase(&key);
                self.update_nostr_contacts(before);
                Ok(if adding { json!({"added": true}) } else { json!({}) })
            }
            // ----- text messages to contacts (K120–K122)
            "paycore.messages.send" => {
                let to = p.bytes::<32>("key")?;
                let text = p.text("text")?.to_string();
                if text.starts_with(contact_phrase::PREFIX) {
                    return Err(CoreError::Refused("reserved contact comparison message").into());
                }
                let at = unix_now();
                if !self.mailboxes.running() { return Err(no_mailbox()); }
                let mailbox = &mut self.mailboxes;
                let mut seal = |wire: &str| mailbox.seal(&to, wire);
                let id = self.core.message_send(to, &text, at, &mut seal)?;
                Ok(json!({ "id": hex(&id), "state": "waiting" }))
            }
            // 0.5.2: messages of an earlier conversation, from the owner's
            // contact book: kept and shown as from the archive, never sent
            "paycore.messages.archive" => {
                let with = p.bytes::<32>("key")?;
                let items = p.0.get("items").and_then(Value::as_array).ok_or_else(|| bad_params("items"))?;
                if items.len() > 200 {
                    return Err(bad_params("items"));
                }
                let (mut added, mut kept) = (0u64, 0u64);
                for item in items {
                    let id = item.get("id").and_then(Value::as_str).and_then(unhex).and_then(|v| <[u8; 32]>::try_from(v).ok()).ok_or_else(|| bad_params("id"))?;
                    let text = item.get("text").and_then(Value::as_str).ok_or_else(|| bad_params("text"))?;
                    let at = item.get("at").and_then(Value::as_u64).ok_or_else(|| bad_params("at"))?;
                    let out = match item.get("dir").and_then(Value::as_str) {
                        Some("out") => true,
                        Some("in") => false,
                        _ => return Err(bad_params("dir")),
                    };
                    if text.starts_with(contact_phrase::PREFIX) {
                        continue;
                    }
                    if self.core.message_archive(with, id, out, text, at)? { added = added.saturating_add(1); } else { kept = kept.saturating_add(1); }
                }
                Ok(json!({ "added": added, "kept": kept }))
            }
            "paycore.messages.clear" => {
                let key = p.bytes::<32>("key")?;
                self.core.conversation_clear(key)?;
                Ok(json!({}))
            }
            "paycore.messages.list" => {
                let with = p.bytes::<32>("key")?;
                let list: Vec<Value> = self
                    .core
                    .messages(&with)
                    .into_iter()
                    .map(|m| {
                        json!({
                            "id": hex(&m.id),
                            "dir": if m.out { "out" } else { "in" },
                            "at": m.at,
                            "text": m.text,
                            "state": message_state_name(m.state),
                        })
                    })
                    .collect();
                Ok(json!({
                    "messages": list,
                    "received_in_session": self.core.received_in_session(&with),
                }))
            }
            "paycore.messages.summary" => {
                let list: Vec<Value> = self
                    .core
                    .conversations()
                    .into_iter()
                    .map(|(key, count, at, out)| {
                        json!({
                            "key": hex(&key), "count": count, "last_at": at,
                            "last_dir": if out { "out" } else { "in" },
                            "received_in_session": self.core.received_in_session(&key),
                        })
                    })
                    .collect();
                Ok(json!({ "conversations": list }))
            }
            "paycore.contacts.remove" => {
                let key = p.bytes::<32>("key")?;
                let before = self.contact_keys();
                self.core.contact_remove(&key)?;
                self.invalidate_contact_phrase(&key);
                self.update_glaux_contacts();
                self.update_nostr_contacts(before);
                Ok(json!({}))
            }
            "paycore.transport.status" => Ok(json!({
                "identity": self.core.identity().is_some(),
                "running": self.mailboxes.running(),
                "error": self.transport_error,
            })),
            "paycore.transport.restart" => {
                self.restart_transport();
                Ok(json!({
                    "running": self.mailboxes.running(),
                    "error": self.transport_error,
                }))
            }

            "host.glaux.status" => Ok(self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?.status()),
            "host.glaux.discovery_active" => Ok(json!(self.mailboxes.glaux.as_ref().is_some_and(|m| m.discovering_nearby()))),
            "host.glaux.issue" => {
                let days = match p.0.get("days") {
                    Some(value) => value.as_u64().ok_or_else(|| bad_params("days"))?,
                    None => 7,
                };
                self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?.issue_invite(days)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))
            }
            "host.glaux.invitations" => self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?
                .issued_invitations().map_err(|why| fail(-32035, "glaux_refused", &why)),
            "host.glaux.archive_damaged" => {
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                let archived = mailbox.archive_damaged()
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                Ok(json!({ "archived": archived, "status": mailbox.status() }))
            }
            "host.glaux.stun" => {
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                mailbox.set_stun(p.text("servers")?)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                Ok(mailbox.status())
            }
            "host.glaux.configure" => {
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                if !p.0.contains_key("enabled") { return Err(bad_params("enabled")); }
                let advertise = if p.0.contains_key("advertise") { p.text("advertise")? } else { "" };
                // 0.5.2: the owner's consent to run beside Tor comes with the request that needs it
                if p.0.contains_key("beside_tor") {
                    mailbox.set_beside_tor(p.flag("beside_tor")?).map_err(|why| fail(-32035, "glaux_refused", &why))?;
                }
                mailbox.configure(p.flag("enabled")?, p.text("listen")?, advertise)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                Ok(mailbox.status())
            }
            "host.glaux.add" | "host.glaux.preview" => {
                let invite = p.text("invite")?.trim();
                let expected = p.bytes_opt::<32>("expected_key")?;
                let mailbox = self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?;
                let (key, address, code) = mailbox.inspect_invite(invite)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                let previous = self.core.contacts().into_iter().find(|contact| contact.key == key);
                let stored = match (expected, previous.as_ref()) {
                    (Some(expected), Some(contact)) if expected == key && contact.glaux_invite.is_some() => {
                        contact.glaux_invite.as_deref()
                    }
                    (None, None) => None,
                    (None, Some(_)) => return Err(fail(-32035, "glaux_refused", "Edit the existing GlauxMail contact to update its invitation")),
                    (Some(_), _) => return Err(fail(-32035, "glaux_refused", "GlauxMail invitation uses a different contact key")),
                };
                let (endpoint, previous_endpoint) = mailbox.invite_addresses(invite, stored, &key)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                if method == "host.glaux.add" {
                    if p.text("endpoint")?.parse::<std::net::SocketAddr>().ok() != Some(endpoint) {
                        return Err(bad_params("confirm the address from the checked invitation"));
                    }
                    self.core.contact_set_glaux(key, p.text("name")?, invite, address)?;
                    self.update_glaux_contacts();
                }
                Ok(json!({
                    "key": hex(&key), "check_code": code, "endpoint": endpoint.to_string(),
                    "previous_endpoint": previous_endpoint.map(|addr| addr.to_string()),
                    "without_expiry": invite.starts_with("glaux2:"),
                }))
            }

            // ----- delivery through the message transport
            "paycore.chain.sync" => self.chain_sync(),
            // what the core's decisions are made against, asked now
            "paycore.wallet.chain_status" => {
                let basis = self.wallet_basis();
                let balance = self.balance_json();
                let signing_wait = basis.signing_wait().or_else(|| {
                    self.core.old_search().is_some_and(|search| search.next.is_some())
                        .then_some(ports::SigningWait::Recovery)
                });
                // The display takes selection, time and confirmation policy from
                // the same chain reply. A selected tip without valid time cannot
                // certify the wallet, even if the provider reports it at the tip.
                Ok(json!({
                    "balance": balance,
                    "state": match basis.state {
                        fly_paycore_wallet::ChainState::AtTip if basis.confirmed_time.is_none() => "behind",
                        fly_paycore_wallet::ChainState::AtTip => "at_tip",
                        fly_paycore_wallet::ChainState::Behind => "behind",
                        fly_paycore_wallet::ChainState::Unknown => "unknown",
                    },
                    "selected_height": basis.confirmed_time.and(basis.selected).map(|(height, _)| height),
                    "confirmed_time": basis.confirmed_time,
                    "k_conf": basis.k_conf,
                    "tip_height": self.core.tip_height(),
                    "signing_wait": signing_wait.map(ports::SigningWait::code),
                }))
            }
            "paycore.chain.status" => Ok(json!({
                "state": match self.ports.chain.chain_state() {
                    fly_paycore_wallet::ChainState::AtTip => "at_tip",
                    fly_paycore_wallet::ChainState::Behind => "behind",
                    fly_paycore_wallet::ChainState::Unknown => "unknown",
                },
                "k_conf": self.ports.chain.k_conf(),
                "rangeproofs_authenticated": self.ports.chain.rangeproofs_authenticated(),
                "selected_height": self.ports.chain.selected_tip().map(|(height, _)| height),
                "confirmed_time": self.ports.clock.confirmed_time(),
                "tip_height": self.core.tip_height(),
            })),
            // K188: a starting point made by the chain layer from the chain
            // it verified; the reason there is none is the layer's own
            "paycore.chain.point" => {
                let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                match feed.point().map(String::from_utf8) {
                    Ok(Ok(point)) if !point.is_empty() => Ok(json!({ "point": point })),
                    Ok(_) => Err(fail(-32033, "no_point", "the starting point made is not text")),
                    Err(why) => Err(fail(-32033, "no_point", &why)),
                }
            }
            "paycore.chain.checkpoint_control" => {
                let request = p.0.get("request").filter(|v| v.is_object()).ok_or_else(|| bad_params("request"))?;
                if request.get("action").and_then(Value::as_str) == Some("old_search_committed") {
                    return Err(bad_params("reserved for the wallet journal"));
                }
                // Only the wallet journal can say that old-output recovery is
                // complete. Ignore caller-supplied cursors, including on restart.
                let status;
                let request = if request.get("action").and_then(Value::as_str) == Some("status") {
                    let finished = self.core.old_search().is_none_or(|search| search.next.is_none());
                    status = json!({"action":"status","wallet_ready_at":self.core.tip().filter(|_| finished)});
                    &status
                } else { request };
                let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                let receipt = feed.checkpoint_control(&request.to_string()).map_err(|why| fail(-32033, "checkpoint_refused", &why))?;
                serde_json::from_str(&receipt).map_err(|_| fail(-32033, "checkpoint_refused", "invalid chain receipt"))
            }
            "paycore.chain.bootstrap_genesis" => {
                let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                feed.schedule_genesis().map_err(|why| fail(-32033, "bootstrap_refused", &why))?;
                Ok(json!({ "scheduled": true }))
            }
            // the search for outputs older than the wallet's blocks
            "paycore.search.start" => {
                self.core.old_search_start()?;
                Ok(self.search_json())
            }
            "paycore.search.status" => Ok(self.search_json()),
            // Where the time of following the chain went since the profile
            // was opened: a measurement for whoever tunes the program, with
            // nothing of the wallet's contents in it. Milliseconds.
            "paycore.chain.timing" => {
                let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
                let wallet = self.core.timing();
                Ok(json!({
                    "rounds": self.asked.rounds,
                    "blocks": { "asked": self.asked.steps, "ask_ms": ms(self.asked.steps_took) },
                    "pieces": { "read": self.asked.pieces, "not_ready": self.asked.not_ready, "ask_ms": ms(self.asked.pieces_took) },
                    "wallet": {
                        "events": wallet.events,
                        "keys_ms": ms(wallet.keys),
                        "check_ms": ms(wallet.check),
                        "write_ms": ms(wallet.write),
                        "apply_ms": ms(wallet.apply),
                    },
                }))
            }
            "paycore.delivery.pump" => self.delivery_pump(p.flag("now")?),
            "paycore.delivery.receive" => self.delivery_receive(),
            "paycore.delivery.reply" => {
                // the user approved an incoming payment by hand; the reply
                // goes back the way the payment came
                let id = p.bytes::<32>("id")?;
                let text = p.text("slate")?;
                if !self.mailboxes.running() { return Err(no_mailbox()); }
                let mailbox = self.mailboxes.for_reply(&id)
                    .map_err(|reason| fail(-32035, "incoming_unavailable", &reason))?;
                let outcome = match mailbox.resend_reply(&id) {
                    Some(o) => o,
                    None => mailbox.reply(&id, text),
                };
                let sent = outcome == Published::Accepted;
                if sent {
                    self.mailboxes.finish_incoming(&id)
                        .map_err(|reason| fail(-32035, "incoming_unavailable", &reason))?;
                }
                Ok(json!({ "sent": sent }))
            }
            "paycore.delivery.ack" => {
                let id = p.bytes::<32>("id")?;
                if !self.mailboxes.running() { return Err(no_mailbox()); }
                self.mailboxes.finish_incoming(&id)
                    .map_err(|reason| fail(-32035, "incoming_unavailable", &reason))?;
                Ok(json!({}))
            }
            "paycore.send.review" => {
                let op = p.bytes::<16>("op")?;
                let review = self.core.prepared_slate(&op)?;
                let s1 = self.core.prepared_s1(&op)?;
                let slate = match self.core.request_answer_for_send(&op)? {
                    Some(answer) => Value::String(answer),
                    None => self.slate_out(&s1)?,
                };
                Ok(json!({ "op": hex(&op), "amount": review.amount.to_string(), "fee": review.fee.to_string(),
                    "receiver_address": review.receiver.map(|key| hex(&key)),
                    "can_cancel": !self.core.send_waiting_for_chain(&op),
                    "request_id": self.core.send_request_id(&op).map(|id| hex(&id)),
                    "slate_id": hex(&review.id), "slate": slate }))
            }
            "paycore.send.result" => {
                let op = p.bytes::<16>("op")?;
                let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
                self.finalized(&fin)
            }
            "paycore.send.broadcast" => {
                let op = p.bytes::<16>("op")?;
                if self.kernel_history.evidence(&op).is_some() {
                    return Err(CoreError::Refused("this payment has already been proved in the chain").into());
                }
                let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
                if fin.tx.is_empty() {
                    return Err(CoreError::Refused("the payee broadcasts a paid invoice").into());
                }
                // K197: a payment the owner is taking back is not sent again
                if self.core.send_replaced_by(&op).is_some() {
                    return Err(CoreError::Refused("this payment is being taken back").into());
                }
                // the same stored bytes every time; nothing is signed here.
                // `direct`: the owner agrees that this one payment may go out
                // from this computer's address if Tor fails to send it (K192)
                // K198: the agreement is written with the payment before it
                // is acted on, and holds for every later sending of it
                if p.flag("direct")? {
                    self.core.send_agree_direct(&op)?;
                }
                let outcome = if self.core.send_direct(&op) {
                    self.ports.broadcaster.post_tx_direct(&fin.tx)
                } else {
                    self.ports.broadcaster.post_tx(&fin.tx)
                };
                self.core.send_broadcast_result(&op, outcome)?;
                self.posted.insert(op, (Instant::now(), outcome));
                Ok(json!({ "outcome": outcome_name(outcome) }))
            }
            "paycore.send.pump" => self.send_pump(),

            // ----- payments to and from an address through Tor (K151-K158)
            "paycore.onion.status" => Ok(self.onion_status()),
            "paycore.onion.send" => self.onion_send(&p.bytes::<16>("op")?),
            "paycore.onion.pump" => self.onion_pump(),
            "paycore.onion.accept" => self.onion_accept(p.amount("id")?, &p.bytes::<16>("slate_id")?),
            "paycore.onion.decline" => {
                self.onion_decline(p.amount("id")?);
                Ok(json!({}))
            }

            // ----- receiving
            "paycore.receive.draft" => {
                let s1 = self.slate_in(p)?;
                let now = self.ports.clock.confirmed_time();
                let s2 = self.core.receive_draft(&s1, now)?;
                Ok(json!({ "slate": self.slate_out(&s2)? }))
            }
            "paycore.receive.auto" => {
                let s1 = self.slate_in(p)?;
                let min = p.amount_or("min_amount", 0)?;
                let s2 = self.automatic_reply(&s1, min)?;
                Ok(json!({ "slate": self.slate_out(&s2)? }))
            }
            "paycore.receive.set_auto" => {
                let on = match p.0.get("on") {
                    Some(Value::Bool(b)) => *b,
                    _ => return Err(bad_params("on")),
                };
                let authenticated = self.ports.chain.rangeproofs_authenticated();
                self.core.set_auto_receive(on, authenticated)?;
                self.auto_receive_failure = None;
                self.auto_receive_failure_notice = false;
                Ok(json!({ "auto_receive_since": self.core.auto_receive_since() }))
            }
            "paycore.receive.status" => {
                let id = p.bytes::<16>("slate_id")?;
                let ports::PaymentBasis { state, k_conf, .. } = self.wallet_basis();
                let obs = self
                    .core
                    .observe_incoming(&id, state, k_conf)
                    .ok_or(CoreError::NotFound)?;
                Ok(obs.to_json())
            }
            // K191: the reply made to an incoming payment, again, as it is kept
            "paycore.receive.reply" => {
                let id = p.bytes::<16>("slate_id")?;
                let s2 = self.core.incoming_reply(&id).ok_or(CoreError::NotFound)?;
                Ok(json!({ "slate": self.slate_out(&s2)? }))
            }
            // K200: the sender's request of an incoming payment, again, as it came
            "paycore.receive.request" => {
                let id = p.bytes::<16>("slate_id")?;
                let s1 = self.core.incoming_request(&id).ok_or(CoreError::NotFound)?;
                Ok(json!({ "slate": self.slate_out(&s1)? }))
            }
            // K190: how many confirmations make an incoming payment "received"
            "paycore.settings.confirmations" => {
                let count = p.amount("count")?;
                if !(1..=MAX_K_CONF).contains(&count) {
                    return Err(bad_params("count"));
                }
                self.k_conf_owner = Some(count);
                Ok(json!({ "k_conf": count }))
            }
            // K196: the owner's standing word that payments take small
            // outputs along; in memory, said again at every start
            "paycore.settings.gather" => {
                let on = match p.0.get("on") {
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(bad_params("on")),
                };
                self.core.set_gather(if on { GATHER_MOST } else { 0 });
                Ok(json!({ "gather": on }))
            }
            "paycore.receive.abandon" => {
                self.core.draft_abandon(&p.bytes::<16>("slate_id")?)?;
                Ok(json!({}))
            }
            "paycore.receive.expire" => {
                let now = self.ports.clock.confirmed_time();
                let closed = self.core.drafts_expire(now)?;
                Ok(json!({ "closed": closed }))
            }

            // ----- invoices
            "paycore.request.issue" => {
                let (text, id) = self.core.request_issue(p.amount("amount")?, p.text("payer")?)?;
                Ok(json!({"request": text, "request_id": hex(&id)}))
            }
            "paycore.request.review" => {
                let review = self.core.request_review(p.text("request")?)?;
                let state = review.paid_op.and_then(|op| self.core.send_status(&op).map(|status| {
                    if status == SendStatus::Prepared && self.core.send_session_expired(&op) {
                        "session_expired"
                    } else {
                        self.outgoing_state(&op, status)
                    }
                }));
                Ok(json!({"request_id": hex(&review.id), "amount": review.amount.to_string(),
                    "fee": review.fee.to_string(), "address": review.address,
                    "paid_op": review.paid_op.map(|op| hex(&op)), "state": state}))
            }
            "paycore.request.pay" => {
                let request = p.text("request")?;
                let amount = p.amount("max_amount")?;
                let fee = p.amount("max_fee")?;
                if let Some(existing) = p.bytes_opt::<16>("existing_op")? {
                    if self.core.request_review(request)?.paid_op != Some(existing)
                        || self.core.send_status(&existing) != Some(SendStatus::Prepared)
                        || self.core.send_session_expired(&existing)
                        || self.core.send_locked(&existing) {
                        return Err(CoreError::Conflict.into());
                    }
                }
                let (op, slate, id) = self.with_signing_chain(|core, tip, current| {
                    core.request_pay(request, amount, fee, tip, current)
                })?;
                Ok(json!({"op": hex(&op), "slate": slate, "request_id": hex(&id)}))
            }
            "paycore.request.receive" => {
                let now = self.ports.clock.confirmed_time();
                let (s2, id) = self.core.request_receive(p.text("slate")?, now)?;
                Ok(json!({"slate": self.slate_out(&s2)?, "request_id": hex(&id)}))
            }
            "paycore.invoice.issue" => {
                let amount = p.amount("amount")?;
                let now = self.ports.clock.confirmed_time();
                let (id, i1) = self.core.invoice_issue(amount, now)?;
                Ok(json!({ "slate_id": hex(&id), "slate": self.slate_out(&i1)?, "rechecked": self.core.old_search_running() }))
            }
            "paycore.invoice.text" => {
                let id = p.bytes::<16>("slate_id")?;
                let i1 = self.core.issued_invoice(&id).ok_or(CoreError::NotFound)?;
                Ok(json!({ "slate": self.slate_out(&i1)? }))
            }
            "paycore.invoice.finalize" => {
                let id = p.bytes::<16>("slate_id")?;
                let i2 = self.slate_in(p)?;
                let fin = self.core.invoice_finalize(&id, &i2)?;
                self.finalized(&fin)
            }
            "paycore.invoice.review" => {
                // the wallet's own numbers for the screen; reads only
                let i1 = self.slate_in(p)?;
                let review = self.core.invoice_review(&i1)?;
                Ok(json!({
                    "slate_id": hex(&review.id),
                    "amount": review.amount.to_string(),
                    "fee": review.fee.to_string(),
                    "ttl_cutoff_height": review.ttl_cutoff_height,
                    "paid_op": review.paid.map(|op| hex(&op)),
                }))
            }
            "paycore.invoice.pay" => {
                // Both ceilings are part of the user's confirmation.
                let max = p.amount("max_amount")?;
                let max_fee = p.amount("max_fee")?;
                let i1 = self.slate_in(p)?;
                let (op, i2) = self.with_signing_chain(|core, selected, check| {
                    core.invoice_pay_agreed_if_current(&i1, max, max_fee, selected, check)
                })?;
                Ok(json!({ "op": hex(&op), "slate": self.slate_out(&i2)? }))
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    /// Follow the chain layer: tell it where the wallet stands and apply
    /// what it says comes next, until it has nothing new, cannot say, or
    /// [`MAX_CHAIN_STEPS`] steps were taken. The wallet's position is read
    /// from the journal before every step, so a step is never applied on
    /// top of anything but the block it was asked for.
    fn chain_sync(&mut self) -> Result<Value, Fail> {
        // until this call has run to "nothing new", the wallet may be behind
        self.at_tip = false;
        let feed = self.feed.as_mut().ok_or_else(no_chain)?;
        let began = Instant::now();
        let remaining = || CHAIN_SYNC_BUDGET.saturating_sub(began.elapsed());
        let resuming = self.chain_sync_tail.take();
        let (mut applied, mut rolled_back, mut reanchored, mut unknown) = (0u32, 0u32, false, false);
        let mut left = MAX_CHAIN_STEPS;
        let mut at_tip = false;
        self.asked.rounds = self.asked.rounds.saturating_add(1);
        let more = resuming.is_some() || loop {
            let budget = remaining();
            if left == 0 || budget.is_zero() {
                break true;
            }
            left = left.saturating_sub(1);
            let at = if self.awaiting_chain_anchor {
                None
            } else {
                self.core.tip().map(|(height, hash)| Tip { height, hash })
            };
            let asking = Instant::now();
            let answer = feed.next_in_slice(at, budget);
            self.asked.steps_took = self.asked.steps_took.saturating_add(asking.elapsed());
            if matches!(answer, Ok(None)) {
                break true;
            }
            self.asked.steps = self.asked.steps.saturating_add(1);
            let step = answer.and_then(|step| step.ok_or(chain_port::Unknown));
            if self.awaiting_chain_anchor {
                self.awaiting_chain_anchor = false;
                if !matches!(step, Ok(Step::Reanchor(_))) {
                    unknown = true;
                    break false;
                }
            }
            match step {
                Err(_) => {
                    // not "nothing new": the chain layer could not say
                    unknown = true;
                    break false;
                }
                Ok(Step::Nothing) => {
                    at_tip = true;
                    break false;
                }
                Ok(Step::Block(block)) => {
                    let mut advance = Advance {
                        height: block.height,
                        hash: block.hash,
                        v_delta: block.v_delta.clone(),
                        ..Advance::default()
                    };
                    for o in &block.outputs {
                        if !advance.push_output(&o.commit, &o.proof, o.pos, o.coinbase) {
                            return Err(CoreError::Refused("a block with a malformed range proof").into());
                        }
                    }
                    block.inputs.iter().for_each(|c| advance.push_input(c));
                    block.kernels.iter().for_each(|c| advance.push_kernel(c));
                    self.core.chain_advance(&advance)?;
                    applied = applied.saturating_add(1);
                }
                Ok(Step::Rollback { to }) => {
                    if self.core.rollback_floor().is_some_and(|floor| to < floor) {
                        // This branch cannot be reached by undo. A fresh-position
                        // query is answered from the feed's verified active archive.
                        // Keep the old state until that archive is actually available.
                        self.awaiting_chain_anchor = true;
                    } else {
                        self.core.chain_rollback(to)?;
                        rolled_back = rolled_back.saturating_add(1);
                    }
                }
                Ok(Step::ReanchorExtending(tip)) => {
                    self.core.chain_reanchor_extending(tip.height, tip.hash)?;
                    reanchored = true;
                }
                Ok(Step::Reanchor(tip)) => {
                    self.core.chain_reanchor(tip.height, tip.hash)?;
                    reanchored = true;
                }
            }
        };
        // The old outputs are read only by a wallet that has every block
        // the chain layer has: a piece says what is unspent after the last
        // of them.
        let (mut read, mut more_old) = (0usize, false);
        if at_tip || matches!(resuming, Some(SyncTail::OldOutputs { .. })) {
            let mut full = resuming == Some(SyncTail::OldOutputs { full: true });
            while let Some((next, since)) = self.core.old_search().and_then(|s| Some((s.next?, s.since))) {
                self.old_cache_released = false;
                let budget = remaining();
                if read >= MAX_OLD_PIECES || budget.is_zero() {
                    if full {
                        self.chain_sync_tail = Some(SyncTail::OldOutputs { full });
                    }
                    more_old = true;
                    break;
                }
                // "cannot say" is not "an empty piece": the piece is asked for again.
                // The chain layer fetches pieces as they are read: while pieces
                // have been coming, the next one is on its way and is asked for
                // without the pause; once none has come for a while, it is not.
                let asking = Instant::now();
                // A wallet that knew its outputs up to a block says so:
                // what was there by that block may come without range
                // proofs, and is not fetched from anybody.
                let since = since.filter(|_| !full).map(|(height, hash)| Tip { height, hash });
                let answer = feed.old_outputs_in_slice(next, since, budget);
                self.asked.pieces_took = self.asked.pieces_took.saturating_add(asking.elapsed());
                let old = match answer {
                    Ok(Some(old)) => old,
                    Ok(None) => {
                        self.chain_sync_tail = Some(SyncTail::OldOutputs { full });
                        break;
                    }
                    Err(_) => {
                        self.asked.not_ready = self.asked.not_ready.saturating_add(1);
                        more_old = self.old_read_at.is_some_and(|at| at.elapsed() < self.old_coming_for);
                        break;
                    }
                };
                self.asked.pieces = self.asked.pieces.saturating_add(1);
                if !(if since.is_some() { old.answers_since(next) } else { old.answers(next) }) {
                    break;
                }
                if self.core.tip() != Some((old.at.height, old.at.hash)) {
                    // the chain layer has a block the wallet has not: that first
                    more_old = true;
                    break;
                }
                if old.bare && old.outputs.iter().any(|o| self.core.archive_position_changed(&o.commit, o.pos)) {
                    full = true;
                    continue;
                }
                let mut piece = OldPiece {
                    piece: next,
                    last: old.next.is_none(),
                    pieces: old.pieces,
                    before: old.before,
                    at: (old.at.height, old.at.hash),
                    outputs: Vec::new(),
                    bare: old.bare.then(|| old.outputs.iter().map(|o| (o.commit, o.pos)).collect()),
                };
                if !old.bare {
                    for o in &old.outputs {
                        if !piece.push_output(&o.commit, &o.proof, o.pos, o.coinbase) {
                            return Err(CoreError::Refused("an old output with a malformed range proof").into());
                        }
                    }
                }
                self.core.old_apply(&piece)?;
                read = read.saturating_add(1);
                self.old_read_at = Some(Instant::now());
                full = false;
                if !at_tip {
                    break;
                }
            }
        }
        let budget = remaining();
        if (at_tip || resuming == Some(SyncTail::OldCleanup)) && self.chain_sync_tail.is_none()
            && !budget.is_zero() && !self.old_cache_released && self.core.old_search().is_some_and(|s| s.next.is_none())
        {
            match feed.release_old_cache_in_slice(budget) {
                Some(released) => self.old_cache_released = released,
                None => self.chain_sync_tail = Some(SyncTail::OldCleanup),
            }
        }
        if reanchored || rolled_back > 0 {
            self.kernel_history.clear();
        }
        let mut more_kernels = false;
        let budget = remaining();
        if (at_tip || resuming == Some(SyncTail::HistoricalKernel)) && self.chain_sync_tail.is_none()
            && !budget.is_zero() && self.core.old_search().is_none_or(|search| search.next.is_none())
        {
            if let Some((height, hash)) = self.core.tip() {
                match self.kernel_history.read(
                    feed.as_mut(),
                    Tip { height, hash },
                    self.core.historical_kernel_candidates(),
                    budget,
                ) {
                    Some(more) => more_kernels = more,
                    None => self.chain_sync_tail = Some(SyncTail::HistoricalKernel),
                }
            }
        }
        self.at_tip = at_tip && self.chain_sync_tail.is_none();
        // At the top of the chain with the search over the wallet knows which
        // standard keys m/0/0/n its words were given: from here on new
        // outputs take them (a wallet of 0.5.2B, a restore, a rollback).
        if self.at_tip {
            self.core.standard_keys_settle()?;
        }
        // The journal is folded as it grows (5.5, K118): every block writes
        // a frame, and a journal never folded would grow without end and in
        // the end be too long to open.
        if self.core.journal_frames() >= self.fold_after {
            self.core.checkpoint(None)?;
        }
        let tip_height = self.core.tip_height();
        let changed = applied > 0 || rolled_back > 0 || reanchored;
        let summary = json!({
            "applied": applied,
            "rolled_back": rolled_back,
            "reanchored": reanchored,
            "tip_height": tip_height,
        });
        let mut events = if changed { vec![summary] } else { Vec::new() };
        if read > 0 {
            events.push(json!({ "search": self.search_json() }));
        }
        Ok(json!({
            "chain": events,
            "tip_height": tip_height,
            "more": more || more_old || more_kernels || self.chain_sync_tail.is_some(),
            "unknown": unknown,
        }))
    }

    /// Where the search for old outputs stands.
    /// Hand one finished transaction that is not in the chain yet to the
    /// chain layer: the one that was handed over longest ago, if that was
    /// [`BROADCAST_EVERY`] ago or more. One at a time, because the answer
    /// is waited for and requests of the interface wait meanwhile.
    ///
    /// Only a wallet that has every block the chain layer has does this:
    /// a transaction whose block the wallet has not read yet is not in the
    /// chain as far as the wallet knows, and the chain layer - which
    /// forgets what it sent when it is restarted - would find its inputs
    /// spent and call it refused.
    ///
    /// The same stored bytes every time; nothing is signed here. The
    /// outcome is written to the journal only when it is not the one this
    /// handler got for that transaction last time, so that asking again
    /// and again does not fill the journal.
    fn send_pump(&mut self) -> Result<Value, Fail> {
        let nothing = || Ok(json!({ "broadcast": [] }));
        if !self.at_tip {
            return nothing();
        }
        let waiting: Vec<[u8; 16]> = self
            .core
            .sends()
            .into_iter()
            .filter(|(_, status, _, _)| *status == SendStatus::Finalized)
            .map(|(op, _, _, _)| op)
            .filter(|op| self.kernel_history.evidence(op).is_none())
            // K197: what the owner is taking back is not handed over again
            // while the payment that takes it back is under way
            .filter(|op| self.core.send_replaced_by(op).is_none())
            .collect();
        // Invoices this wallet issued and completed: the transaction is
        // here and nowhere else - the payer signed first and never had it.
        let invoices = self.core.invoices_to_broadcast();
        self.posted.retain(|op, _| waiting.contains(op));
        self.posted_invoices.retain(|slate, _| invoices.iter().any(|(id, _)| id == slate));
        let now = Instant::now();
        let ready = |last: Option<&(Instant, Broadcast)>| last.is_none_or(|(at, _)| now.saturating_duration_since(*at) >= self.broadcast_every);
        // one transaction a call: the one handed over longest ago, of
        // either kind; one never handed over comes first
        let due_send = waiting
            .iter()
            .filter(|op| ready(self.posted.get(*op)))
            .min_by_key(|op| self.posted.get(*op).map(|(at, _)| *at))
            .copied();
        let due_invoice = invoices
            .iter()
            .filter(|(slate, _)| ready(self.posted_invoices.get(slate)))
            .min_by_key(|(slate, _)| self.posted_invoices.get(slate).map(|(at, _)| *at));
        let last_send = due_send.map(|op| self.posted.get(&op).map(|(at, _)| *at));
        let last_invoice = due_invoice.map(|(slate, _)| self.posted_invoices.get(slate).map(|(at, _)| *at));
        let invoice_first = match (last_send, last_invoice) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(send), Some(invoice)) => invoice < send,
        };
        if invoice_first {
            let Some((slate, tx)) = due_invoice else {
                return nothing();
            };
            let before = self.posted_invoices.get(slate).map(|(_, outcome)| *outcome);
            let outcome = self.ports.broadcaster.post_tx(tx);
            self.posted_invoices.insert(*slate, (now, outcome));
            if before == Some(outcome) {
                return nothing();
            }
            // nothing of this is written: the invoice's record changes
            // when its kernel is in a block, not when it was handed over
            return Ok(json!({ "broadcast": [{ "invoice": hex(slate), "outcome": outcome_name(outcome) }] }));
        }
        let Some(op) = due_send else {
            return nothing();
        };
        let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
        let before = self.posted.get(&op).map(|(_, outcome)| *outcome);
        if fin.tx.is_empty() {
            // a paid invoice: the payee has the transaction, not this wallet
            self.posted.insert(op, (now, Broadcast::Unknown));
            return nothing();
        }
        // K198: where the owner agreed to the direct way for this payment,
        // it is said to the chain layer every time - that layer forgets
        let outcome = if self.core.send_direct(&op) { self.ports.broadcaster.post_tx_direct(&fin.tx) } else { self.ports.broadcaster.post_tx(&fin.tx) };
        self.posted.insert(op, (now, outcome));
        if before == Some(outcome) {
            return nothing();
        }
        self.core.send_broadcast_result(&op, outcome)?;
        Ok(json!({ "broadcast": [{ "op": hex(&op), "outcome": outcome_name(outcome) }] }))
    }

    fn search_json(&self) -> Value {
        match self.core.old_search() {
            None => json!({ "state": "none" }),
            Some(s) => {
                let mut view = json!({
                    "state": if s.next.is_some() { "reading" } else { "done" },
                    "next": s.next,
                    "pieces": s.pieces,
                    "found": s.found,
                    "gone": s.gone,
                });
                // a search that began with a block the wallet knew its
                // outputs up to says which: a height, nothing else
                if let (Some((height, _)), Some(map)) = (s.since, view.as_object_mut()) {
                    map.insert("since".to_string(), json!(height));
                }
                view
            }
        }
    }

    /// True only while a bounded Glaux connection worker is preparing a payment socket.
    pub(crate) fn awaiting_glaux_dial(&self) -> bool { !self.glaux_dials.is_empty() }

    /// A completed dial carries no payment data. The profile thread rechecks the
    /// journal and current delivery window immediately before the first wire write.
    pub(crate) fn advance_glaux_dials(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        for (op, event) in self.glaux_dials.clone() {
            let ready = self.mailboxes.glaux.as_ref().and_then(|m| m.payment_dial(&event));
            match ready {
                Some(false) => continue,
                Some(true) => {
                    if let Ok(Some(item)) = self.publish_eligible_operation(&op, Some(&event), Instant::now()) {
                        events.push(item);
                    }
                    if let Some(m) = self.mailboxes.glaux.as_mut() { m.discard_ready_dial(&event); }
                }
                None => {}
            }
            self.glaux_dials.remove(&op);
        }
        events
    }

    fn publish_eligible_operation(&mut self, op: &[u8;16], expected_glaux: Option<&[u8;32]>, at: Instant) -> Result<Option<Value>, Fail> {
        let (first, longest) = self.publish_retry;
        let Some(envelope) = self.core.delivery_envelope(op) else {
            return Ok(None);
        };
        if expected_glaux.is_some_and(|id| *id != envelope.event_id || !envelope.bytes.starts_with(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC)) {
            return Ok(None);
        }
        let note = if self.ports.clock.confirmed_time().is_some_and(|t| t >= envelope.expires_at) {
            DeliveryNote::Expired
        } else {
            match self.mailboxes.publish(&envelope) {
                Published::Accepted => DeliveryNote::RelayAccepted,
                Published::Unknown => DeliveryNote::RelayUnknown,
                Published::Busy => DeliveryNote::QueueBusy,
                Published::Full => DeliveryNote::QueueFull,
                Published::Expired => DeliveryNote::Expired,
            }
        };
        if self.mailboxes.glaux.as_ref().and_then(|m| m.payment_dial(&envelope.event_id)).is_some() {
            self.glaux_dials.insert(*op, envelope.event_id);
        } else {
            self.glaux_dials.remove(op);
        }
        let pause = match note {
            DeliveryNote::RelayAccepted | DeliveryNote::Expired => None,
            // the relay was asked and did not accept: longer each time
            DeliveryNote::RelayUnknown => Some(match self.publish_wait.get(op) {
                Some((_, last)) => last.saturating_mul(2).min(longest),
                None => first,
            }),
            // the transport did not get as far as a relay: soon again
            DeliveryNote::QueueBusy | DeliveryNote::QueueFull => Some(first),
        };
        match pause.and_then(|p| at.checked_add(p).map(|until| (until, p))) {
            Some(wait) => self.publish_wait.insert(*op, wait),
            None => self.publish_wait.remove(op),
        };
        self.core.delivery_note(op, note)?;
        Ok(Some(json!({"op": hex(op), "delivery": self.core.delivery_status(op).map(delivery_name)})))
    }

    /// Publish the envelopes that still wait for a relay. Each envelope is
    /// read from the journal and published byte for byte; what the relay
    /// answers is noted and changes nothing about the payment. An envelope
    /// that was not accepted waits before it is offered again, longer each
    /// time; `now` (the user asked) offers every waiting envelope at once.
    fn delivery_pump(&mut self, now: bool) -> Result<Value, Fail> {
        if !self.mailboxes.running() { return Err(no_mailbox()); }
        let confirmed = self.ports.clock.confirmed_time();
        if let (Some(glaux), Some(time)) = (&mut self.mailboxes.glaux, confirmed) {
            glaux.note_confirmed_time(time);
        }
        let pending = self.core.delivery_pending();
        let at = Instant::now();
        self.publish_wait.retain(|op, _| pending.contains(op));
        let due: Vec<_> = pending
            .iter()
            .filter(|op| now || self.publish_wait.get(*op).is_none_or(|(until, _)| at >= *until))
            .copied()
            .collect();
        let turn = due.len().min(MAX_PUMP);
        let start = self.pump_cursor.checked_rem(due.len()).unwrap_or(0);
        let mut out = Vec::new();
        for op in due.iter().cycle().skip(start).take(turn) {
            if at.elapsed() >= DELIVERY_SLICE { break; }
            if let Some(item) = self.publish_eligible_operation(op, None, at)? { out.push(item); }
        }
        self.pump_cursor = start.wrapping_add(out.len());
        let mailbox = &mut self.mailboxes;
        let (first, longest) = self.publish_retry;
        let mut sent = Vec::new();
        let messages = self.core.message_pending();
        self.message_wait.retain(|id, _| messages.contains(id));
        let due: Vec<[u8; 32]> = messages
            .iter()
            .filter(|id| now || self.message_wait.get(*id).is_none_or(|(until, _)| at >= *until))
            .take(MAX_PUMP)
            .copied()
            .collect();
        for id in &due {
            if !sent.is_empty() && at.elapsed() >= DELIVERY_SLICE { break; }
            let Some(envelope) = self.core.message_envelope(id) else {
                continue;
            };
            let expired = confirmed.is_some_and(|t| t >= envelope.expires_at);
            let outcome = if expired { Published::Expired } else { mailbox.publish_chat(&envelope) };
            let pause = match outcome {
                Published::Accepted | Published::Expired => None,
                Published::Unknown => Some(match self.message_wait.get(id) {
                    Some((_, last)) => last.saturating_mul(2).min(longest),
                    None => first,
                }),
                Published::Busy | Published::Full => Some(first),
            };
            match pause.and_then(|p| at.checked_add(p).map(|until| (until, p))) {
                Some(wait) => self.message_wait.insert(*id, wait),
                None => self.message_wait.remove(id),
            };
            // only what settles the message is written; retries are not
            match outcome {
                Published::Accepted => self.core.message_note(id, true)?,
                Published::Expired => self.core.message_note(id, false)?,
                _ => {}
            }
            sent.push(json!({
                "message": hex(id),
                "state": match outcome {
                    Published::Accepted => "relay_accepted",
                    Published::Expired => "expired",
                    _ => "waiting",
                },
            }));
        }
        let waiting = pending
            .len()
            .saturating_sub(out.len())
            .saturating_add(messages.len().saturating_sub(sent.len()));
        out.extend(sent);
        if at.elapsed() < DELIVERY_SLICE {
            if let Some(event) = self.publish_contact_phrase(Instant::now(), now) {
                out.push(event);
            }
        }
        Ok(json!({ "published": out, "waiting": waiting }))
    }

    fn strike(&mut self, from: &[u8; 32]) {
        if let Some(n) = self.strikes.get_mut(from) {
            *n = n.saturating_add(1);
        } else if self.strikes.len() < MAX_TRACKED_SENDERS {
            self.strikes.insert(*from, 1);
        }
    }

    fn try_default_auto_receive(&mut self) {
        // 0.5.1: unattended receive is on by default. A profile whose owner
        // never chose gets it as soon as the chain can authenticate range
        // proofs; the owner can switch it off, and that choice stays.
        if self.auto_receive_default
            && !self.core.auto_receive_chosen()
            && self.core.auto_receive_since().is_none()
            && self.ports.chain.rangeproofs_authenticated()
        {
            const RETRY: Duration = Duration::from_secs(30);
            if self.auto_receive_failure.as_ref().is_some_and(|(at, _)| at.elapsed() < RETRY) {
                return;
            }
            if let Err(error) = self.core.set_auto_receive(true, true) {
                let mut failure = Fail::from(error);
                failure.reason = format!("automatic receive setup failed: {}", failure.reason);
                self.auto_receive_failure = Some((Instant::now(), failure));
                self.auto_receive_failure_notice = true;
                return;
            }
        }
        self.auto_receive_failure = None;
        self.auto_receive_failure_notice = false;
    }

    /// Take messages from the transport. Everything here is untrusted input
    /// from the network; see the limits at the top of this file.
    fn delivery_receive(&mut self) -> Result<Value, Fail> {
        self.try_default_auto_receive();
        if let Some(time) = self.ports.clock.confirmed_time() {
            if let Some(glaux) = self.mailboxes.glaux.as_mut() {
                glaux.note_confirmed_time(time);
            }
            if let Some(nostr) = self.mailboxes.nostr.as_mut() {
                nostr.note_reply_expiry_time(time);
            }
        }
        let mut per_sender: BTreeMap<[u8; 32], u32> = BTreeMap::new();
        let mut events = Vec::new();
        // replies kept earlier are signed once the selected tip allows it
        let mut auto_signing_pending = false;
        self.auto_finalize.retain(|op, _| {
            let status = self.core.send_status(op);
            let pending = status == Some(SendStatus::Prepared) || self.core.send_waiting_for_chain(op);
            auto_signing_pending |= pending;
            pending || status == Some(SendStatus::Finalized)
        });
        self.manual_finalize.retain(|op| self.core.send_status(op) == Some(SendStatus::Prepared)
            || self.core.send_waiting_for_chain(op));
        if self.auto_sign || auto_signing_pending {
            for op in self.core.held_ops() {
                if !self.auto_sign && !self.auto_finalize.contains_key(&op) {
                    continue;
                }
                let kind = match self.auto_finalize_held(&op) {
                    Ok(()) => "reply_signed",
                    Err(CoreError::Refused(_)) => continue,
                    Err(CoreError::UnknownOutcome) => "unknown_outcome",
                    Err(e) => return Err(e.into()),
                };
                events.push(json!({ "kind": kind, "op": hex(&op) }));
            }
        }
        if !self.mailboxes.running() {
            return if events.is_empty() { Err(no_mailbox()) } else { Ok(json!({ "events": events })) };
        }
        let started = self.ports.clock.monotonic_now();
        for _ in 0..MAX_RECEIVE {
            if self.ports.clock.monotonic_now().saturating_duration_since(started) >= DELIVERY_SLICE { break; }
            let Some(msg) = self.mailboxes.next_incoming() else {
                break;
            };
            let (kind, ack, extra) = self.handle_incoming(&msg, &mut per_sender)?;
            if ack {
                self.mailboxes.done(&msg.id);
            }
            let mut event = Map::new();
            event.insert("kind".into(), kind.into());
            event.insert("from".into(), hex(&msg.from).into());
            event.insert("id".into(), hex(&msg.id).into());
            for (k, v) in extra {
                event.insert(k.into(), v);
            }
            events.push(Value::Object(event));
        }
        Ok(json!({ "events": events }))
    }

    /// Decide what one incoming message is and act on it. Returns the kind
    /// for the UI, whether the transport may forget the message, and extra
    /// fields. Only a storage failure is an error; it leaves the message
    /// with the transport.
    fn handle_incoming(
        &mut self,
        msg: &Incoming,
        per_sender: &mut BTreeMap<[u8; 32], u32>,
    ) -> Result<Handled, Fail> {
        let dropped = |why: &'static str| Ok(("dropped", true, vec![("reason", why.into())]));
        let known = self.strikes.get(&msg.from).copied();
        if known.is_some_and(|n| n >= MAX_STRIKES) {
            return dropped("sender is muted");
        }
        if known.is_none() && self.strikes.len() >= MAX_TRACKED_SENDERS {
            return dropped("too many senders");
        }
        let seen = per_sender.entry(msg.from).or_insert(0);
        if *seen >= MAX_PER_SENDER {
            return Ok(("deferred", false, vec![]));
        }
        *seen = seen.saturating_add(1);
        if msg.text.len() > MAX_INCOMING_TEXT {
            self.strike(&msg.from);
            return dropped("too large");
        }
        // words for a person: kept, never parsed as a slate (K120)
        if let Some(body) = msg.text.strip_prefix(MESSAGE_PREFIX) {
            if body.starts_with(contact_phrase::PREFIX) {
                return match self.read_contact_phrase(msg, body) {
                    Some(contact_phrase::IncomingPhrase::Check(check)) => Ok(("contact_phrase", true, vec![("check", check.into())])),
                    Some(contact_phrase::IncomingPhrase::PeerChecked { address }) => Ok(("contact_phrase", true, vec![
                        ("check", "peer_checked".into()),
                        ("address", hex(&address).into()),
                    ])),
                    Some(contact_phrase::IncomingPhrase::Recheck) => dropped("contact comparison needs a fresh check"),
                    None => dropped("contact comparison message did not apply"),
                };
            }
            return match self.core.message_received(msg.from, msg.id, body, unix_now()) {
                Ok(_) => Ok(("message", true, vec![])),
                Err(CoreError::Refused("not a contact")) => dropped("not a contact"),
                Err(CoreError::Refused(r)) => {
                    self.strike(&msg.from);
                    dropped(r)
                }
                Err(e) => Err(e.into()),
            };
        }
        let auto_receive = self.core.auto_receive_since().is_some();
        let slate = match self.decode_text(&msg.text) {
            Ok(s) => s,
            Err(_) => {
                self.strike(&msg.from);
                return dropped("not a slate");
            }
        };
        let stage = match slate_stage(&slate) {
            Ok(s) => s,
            Err(_) => {
                self.strike(&msg.from);
                return dropped("not a slate");
            }
        };
        match stage {
            SlateStage::S2 => {
                let op = match self.core.send_find_for_reply(&slate, &msg.from) {
                    Ok(op) => op,
                    Err(CoreError::BadSlate(_)) | Err(CoreError::NotFound) => {
                        self.strike(&msg.from);
                        return dropped("reply to nothing we sent");
                    }
                    Err(CoreError::Refused(r)) => return dropped(r),
                    Err(CoreError::Conflict) => return dropped("another reply was already chosen"),
                    Err(e) => return Err(e.into()),
                };
                match self.core.send_hold_reply(&op, &slate) {
                    Ok(()) => {}
                    Err(CoreError::BadSlate(_)) => {
                        self.strike(&msg.from);
                        return Ok(("dropped", true, vec![
                            ("reason", "reply does not match what was sent".into()),
                            ("op", hex(&op).into()),
                        ]));
                    }
                    Err(CoreError::Refused(r)) => return dropped(r),
                    Err(CoreError::Conflict) => return dropped("another reply was already chosen"),
                    Err(e) => return Err(e.into()),
                }
                let op_field = ("op", Value::String(hex(&op)));
                if self.auto_sign || self.auto_finalize.contains_key(&op) {
                    match self.auto_finalize_held(&op) {
                        Ok(()) => return Ok(("reply_signed", true, vec![op_field])),
                        Err(CoreError::Refused(_)) => {}
                        Err(CoreError::UnknownOutcome) => {
                            return Ok(("unknown_outcome", true, vec![op_field]))
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(("reply_held", true, vec![op_field]))
            }
            SlateStage::S1 => {
                let glaux = self.mailboxes.is_current_glaux(&msg.id);
                // 0.5.0: which payment the message carries, for whoever keeps a note of its sender
                let about: Vec<(&'static str, Value)> = fly_paycore_wallet::slate_summary(&slate)
                    .map(|sum| vec![
                        ("slate_id", Value::String(hex(&sum.id))),
                        ("amount", Value::String(sum.amount.to_string())),
                    ])
                    .unwrap_or_default();
                // Auto-receive controls creating a reply. An already signed and
                // saved reply keeps its original envelope across mode changes.
                let stored = self.mailboxes.resend_reply(&msg.id);
                let outcome = match stored {
                    Some(o) => o,
                    None if !auto_receive => {
                        let mut fields = vec![("slate", Value::String(msg.text.clone()))];
                        fields.extend(about);
                        return Ok(("needs_approval", false, fields));
                    }
                    None => {
                        if !self.core.has_contact(&msg.from) {
                            return dropped("not a contact");
                        }
                        if !self.auto_reply_budget.take(self.ports.clock.monotonic_now()) {
                            return Ok(("deferred", false, vec![("reason", "auto_receive_busy".into())]));
                        }
                        let addresses = self.delivery_addresses(&msg.from)?;
                        let reply = match self.automatic_reply(&slate, self.min_auto_amount)
                        {
                            Ok(s2) => s2,
                            Err(CoreError::BadSlate(_)) => {
                                self.strike(&msg.from);
                                return dropped("not a payment we can receive");
                            }
                            Err(CoreError::Refused(AUTO_RECEIVE_CHAIN)) =>
                                return Ok(("deferred", false, vec![("reason", "awaiting_chain".into())])),
                            Err(CoreError::Refused(r)) => return dropped(r),
                            Err(e) => return Err(e.into()),
                        };
                        let text = match delivery_text(
                            self.ports.codec.as_mut(),
                            &reply,
                            self.slatepack,
                            addresses,
                        ) {
                            Ok(t) => t,
                            Err(_) => return Ok(("reply_pending", false, vec![])),
                        };
                        self.mailboxes.reply(&msg.id, &text)
                    }
                };
                match outcome {
                    Published::Accepted => Ok(("payment_answered", true, about)),
                    Published::Expired if glaux => Ok(("reply_window_expired", true, vec![])),
                    _ => Ok(("reply_pending", false, vec![])),
                }
            }
            _ => dropped("unsupported message"),
        }
    }
}

fn respond(id: Value, result: Result<Value, Fail>) -> String {
    let body = match result {
        Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
        Err(f) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": f.code,
                "message": f.kind,
                "data": { "kind": f.kind, "reason": f.reason },
            },
        }),
    };
    body.to_string()
}
