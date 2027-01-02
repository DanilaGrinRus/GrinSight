//! Adapter between the payment core and everything outside it.
//!
//! * [`Bridge::call`] speaks JSON-RPC 2.0 with methods under `paycore.`; the
//!   host process passes the windows' requests to it. It is
//!   transport-independent: one request string in, one response string out.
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
mod transfer;
mod contact_phrase;
pub mod ports;
pub use onion::{OnionFactory, ONION_HOLD, ONION_MAX_ASKS, ONION_MAX_EXPECTED, ONION_MIN_AMOUNT, ONION_POST_WITHIN};
pub mod runner;
// The methods of `Bridge`, by what they do; each file holds one `impl Bridge`.
mod setup;
mod person;
pub use person::{ContactChannel, PersonRoutes, Proof, Proofs, Proven, Refuted, PERSON_I2P};
mod call;
mod dispatch;
pub use dispatch::KeySlot;
mod tx_observation;
mod chain_sync;
mod delivery;
mod reserve;

use fly_paycore_store::{Dir, Guard};
use fly_paycore_wallet::{
    slate_stage, Broadcast, Core, CoreError, DeliveryNote, DeliveryStatus, Envelope, Finalized,
    MessageState, SendPricing, SendStatus, SendTerms, SlateStage,
};
use grin_keychain::Keychain;
use fly_paycore_chain_port::{ChainFeed, Step, Tip};
use fly_paycore_wallet::{Advance, OldPiece};
use ports::{Incoming, Mailbox, Ports, Published};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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
/// Empty pieces come at once, without the network, so a round may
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

/// How many blocks below the last one read a payment has to be received to
/// be shown as received at once when the wallet is opened, before it has
/// found the tip again: an hour of the chain.
const VOUCHED_AT_START: u64 = 60;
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
/// Requests for payment kept as they were read ([`Bridge`] field `read_requests`).
const MAX_READ_REQUESTS: usize = 64;
/// How long after a payment was accepted through Tor the money is not locked:
/// locking ends the connection the reply travels in.
const TOR_REPLY_TRAVELS: Duration = Duration::from_secs(20);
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
/// Slatepack text of a contact: a request or a reply takes a few KiB.
pub const MAX_INCOMING_SLATEPACK: usize = 16 * 1024;
// New automatic S2 attempts per unlocked profile, shared by both mailboxes.
const AUTO_REPLY_INTERVAL: Duration = Duration::from_millis(250);
const AUTO_REPLY_BURST: u32 = 8;
/// Smallest threshold the owner may set for payouts taken by themselves, in
/// nanogrin (1 GRIN): each output a stranger makes costs them that much.
pub const PAYOUT_MIN_THRESHOLD: u64 = 1_000_000_000;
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
            CoreError::WordsFirst => fail(-32026, "words_first", ""),
            CoreError::MoneyLocked => fail(-32027, "money_locked", ""),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        for half in [b >> 4, b & 15] { s.push(char::from_digit(u32::from(half), 16).unwrap_or('0')); }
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
    /// Where the host lays the key to the coins down ([`Bridge::set_money_keys`]).
    money_keys: Option<KeySlot<K>>,
    /// The money was locked and the blocks missed since are not all read yet:
    /// what the wallet does not know of is not taken for not having happened.
    missed_blocks: bool,
    /// An exchange is making an offer that this wallet has to answer.
    offer_expected: bool,
    /// When a reply last went to the Tor process, which says no more of it.
    tor_answered: Option<Instant>,
    /// Requests for payment that were read and wait in their mailbox. With the
    /// money locked they cannot be read again, and a reply that was already
    /// approved has to go on all the same.
    read_requests: VecDeque<([u8; 32], Vec<u8>)>,
    /// Messages held back since the money was locked, each told of once.
    held_back: BTreeSet<[u8; 32]>,
    ports: Ports,
    mailboxes: mailbox_route::Mailboxes,
    /// Sign held replies without asking, on the selected tip.
    auto_sign: bool,
    /// The owner approved automatic finalization of these specific sends.
    /// It lives as long as the signing contexts, in this unlocked session.
    auto_finalize: BTreeMap<[u8; 16], Instant>,
    // Local policy for authenticated incoming text only. Not part of the ledger.
    blocked_chat: BTreeSet<[u8; 32]>,
    proofs: Proofs,
    /// Persons whose six words differed, with the address they were read for.
    refuted: Refuted,
    /// Pasted or claimed replies wait for the owner for this signing session.
    manual_finalize: BTreeSet<[u8; 16]>,
    /// The mailbox authenticates the envelope ID and sender. Bind each
    /// approval to the decoded S1 until it is answered, declined or reoffered.
    approvals: VecDeque<delivery::Approval>,
    /// Requests the owner answered whose saved reply is still being sent, each
    /// with the fingerprint of its request. Also after a restart.
    resending: VecDeque<([u8; 32], [u8; 32])>,
    auto_reply_budget: AutoReplyBudget,
    /// Invalid messages per sender, in memory only.
    strikes: BTreeMap<[u8; 32], u32>,
    /// Where the next pump starts, so a stuck envelope cannot starve others.
    pump_cursor: usize,
    /// First and longest pause between publications of one envelope.
    publish_retry: (Duration, Duration),
    /// Polling and retry schedules live only in memory. After a restart everything is due.
    publish_wait: BTreeMap<[u8; 16], delivery::PublishWait>,
    /// The second way of payments GlauxMail has not delivered.
    reserves: BTreeMap<[u8; 16], reserve::Reserve>,
    /// The last answers, for the same request coming the other way.
    given: VecDeque<reserve::Given>,
    /// The same for letters: the second way of each.
    letter_reserves: BTreeMap<[u8; 32], reserve::Reserve>,
    /// The same for answers GlauxMail has not delivered, by the request's number.
    answer_reserves: BTreeMap<[u8; 32], reserve::Answer>,
    glaux_dials: BTreeMap<[u8; 16], [u8;32]>,
    /// The same for text messages, by message id.
    message_wait: BTreeMap<[u8; 32], delivery::PublishWait>,
    /// Replies to payment requests that relays refused: when each is tried again, and the pause before it.
    reply_wait: BTreeMap<[u8; 32], (std::time::Instant, std::time::Duration)>,
    /// Resume after the last attempted chat envelope, even if it is still busy.
    last_message_attempt: Option<[u8; 32]>,
    phrases: contact_phrase::Phrases,
    /// Slates cross the bridge as Slatepack text instead of going through
    /// the `SlateCodec` port.
    slatepack: bool,
    /// Switch unattended receive on by itself for a profile whose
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
    /// How long the chain layer was waited for; see `paycore.chain.timing`.
    asked: Asked,
    /// Whether the chain process has acknowledged cleanup after a completed search.
    old_cache_released: bool,
    kernel_history: historical_kernel::History,
    /// The highest block at which the wallet stood at the selected tip, on
    /// the branch it is on now ([`Bridge::vouched_height`]).
    vouched: Option<u64>,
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
#[cfg_attr(not(feature = "timing"), allow(dead_code))]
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
