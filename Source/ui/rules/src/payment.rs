//! The payments of the wallet as its history gives them, and which state each
//! is in. A state is a code with its numbers; the words are the window's. A
//! state the wallet did not name stays unnamed: it is never taken for a
//! payment that went through.

use crate::{flag, nano, number, text};
use serde_json::Value;

/// One outgoing operation, as the wallet's history gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendRow {
    /// The operation's number.
    pub op: String,
    /// The wallet's name for its state.
    pub state: String,
    /// What the recipient gets.
    pub amount: u64,
    /// The network fee.
    pub fee: u64,
    /// Value of held inputs, not the transfer plus its fee. Older hosts omit it.
    pub reserved: Option<u64>,
    /// The recipient's reply is held by the wallet and waits for a signature.
    pub held: bool,
    /// The payment of an invoice.
    pub invoice: bool,
    /// Prepared and locked after a detected rollback.
    pub locked: bool,
    /// The wallet was closed before it signed.
    pub session_expired: bool,
    /// The contact it was sent to, when it went through the transport.
    pub to: Option<String>,
    /// A payment to the exchange.
    pub orkoswap: bool,
    /// The block its kernel was seen in.
    pub kernel_height: Option<u64>,
    /// The kernel's excess.
    pub kernel_excess: Option<String>,
    /// Its kernel was proved from the history of kernels.
    pub kernel_from_history: bool,
    /// The block is only one by which the payment was there.
    pub kernel_height_bound: bool,
    /// An interrupted signing can be closed.
    pub can_close_signing: bool,
    /// The money of an interrupted signing can be sent back to oneself.
    pub can_return_interrupted: bool,
    /// How much kernel history has to be read to confirm it.
    pub kernel_history_bytes: Option<u64>,
    /// That history is being read.
    pub kernel_history_reading: bool,
    /// Deep enough in the chain when the wallet last stood at the tip: a block
    /// on its way in, or a chain to catch up with, does not change that.
    pub settled: bool,
    /// Part of that history cannot be had.
    pub kernel_history_uncovered: bool,
    /// The wallet signed it and keeps the final text.
    pub signed: bool,
    /// No reply to it was chosen for signing here. Neither this nor `signed`
    /// is true of a signing that was cut short: its outcome is not known.
    pub unsigned: bool,
    /// The block the wallet stood at when it was prepared.
    pub made: Option<u64>,
    /// The number of the payment's slate, as the wallet gives it.
    pub slate_id: String,
    /// K197: the payment this one replaces.
    pub replaces: Option<String>,
    /// The payment under way that replaces this one.
    pub replaced_by: Option<String>,
    /// K198: the owner agreed to the direct way for this payment.
    pub direct: bool,
    /// How far the request to the contact got.
    pub delivery: Option<String>,
    /// When the request sent to the contact stops waiting (Unix seconds).
    /// Older hosts omit it.
    pub delivery_until: Option<u64>,
    /// The reply waits for the owner, not for the wallet.
    pub manual_reply: bool,
    /// The network took it.
    pub broadcast_accepted: bool,
    /// The wallet keeps sending it.
    pub broadcast_pending: bool,
    /// For how long the wallet has been completing it by itself.
    pub auto_finalizing_seconds: Option<u64>,
}

impl SendRow {
    /// Reads one entry of `sends`.
    ///
    /// The wallet judges a payment only at the tip. Between two blocks it gives
    /// what it had found before under names of its own, and that is shown.
    pub fn read(send: &Value) -> Self {
        let mut row = Self::told(send);
        row.kernel_history_uncovered |= flag(send, "uncovered_before");
        if let (None, Some(height)) = (row.kernel_height, number(send, "proved_height")) {
            row.state = "confirmed".into();
            row.kernel_height = Some(height);
            row.kernel_from_history = true;
            row.kernel_height_bound = flag(send, "proved_bound");
        }
        // read in a block before the chain was begun anew, and being looked at again
        if let (None, Some(height)) = (row.kernel_height, number(send, "seen_height")) {
            row.state = "confirmed".into();
            row.kernel_height = Some(height);
        }
        row
    }

    fn told(send: &Value) -> Self {
        Self {
            op: text(send, "op").unwrap_or_default(),
            state: text(send, "state").unwrap_or_default(),
            amount: nano(send, "amount"),
            fee: nano(send, "fee"),
            reserved: send.get("reserved").and_then(Value::as_str).and_then(|s| s.parse().ok()),
            held: flag(send, "reply_held"),
            invoice: flag(send, "invoice"),
            locked: flag(send, "locked"),
            session_expired: flag(send, "session_expired"),
            to: text(send, "deliver_to"),
            orkoswap: send.get("service").and_then(Value::as_str) == Some("OrkoSwap"),
            kernel_height: number(send, "kernel_height"),
            kernel_excess: text(send, "kernel_excess"),
            kernel_from_history: flag(send, "kernel_from_history"),
            kernel_height_bound: flag(send, "kernel_height_bound"),
            can_close_signing: flag(send, "can_close_signing"),
            can_return_interrupted: flag(send, "can_return_interrupted"),
            kernel_history_bytes: number(send, "kernel_history_bytes"),
            settled: flag(send, "settled"),
            kernel_history_uncovered: flag(send, "kernel_history_uncovered"),
            kernel_history_reading: flag(send, "kernel_history_reading"),
            signed: flag(send, "signed"),
            unsigned: flag(send, "unsigned"),
            made: number(send, "made_height"),
            slate_id: text(send, "slate_id").unwrap_or_default(),
            replaces: text(send, "replaces"),
            replaced_by: text(send, "replaced_by"),
            direct: flag(send, "direct"),
            delivery: text(send, "delivery"),
            delivery_until: number(send, "delivery_expires_at"),
            manual_reply: flag(send, "reply_needs_signature"),
            broadcast_accepted: flag(send, "broadcast_accepted"),
            broadcast_pending: flag(send, "broadcast_pending"),
            auto_finalizing_seconds: number(send, "auto_finalizing_seconds"),
        }
    }

    /// A signing that was interrupted and gave no result: it can be closed.
    pub fn closeable_interruption(&self) -> bool {
        self.can_close_signing && self.state == "unknown" && self.kernel_height.is_none()
            && !self.invoice && !self.locked && self.replaced_by.is_none()
    }

    /// The block it is in, when that is known and not only a bound.
    pub fn exact_kernel_height(&self) -> Option<u64> {
        self.kernel_height.filter(|_| !self.kernel_height_bound)
    }

    /// Whether it is still on its way.
    pub fn under_way(&self) -> bool {
        matches!(self.state.as_str(), "prepared" | "finalized" | "unknown" | "awaiting_chain" | "contested" | "stopped")
    }

    /// Whether its money can be sent back to the wallet itself.
    pub fn can_return(&self, catching_up: bool) -> bool {
        (self.invoice && self.state == "finalized" || self.can_return_interrupted)
            && self.replaced_by.is_none()
            && self.kernel_height.is_none() && !self.kernel_history_uncovered && !catching_up
    }
}

/// An incoming payment as the wallet lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncomingRow {
    /// Its amount.
    pub value: u64,
    /// A payment from the exchange.
    pub orkoswap: bool,
    /// The fee, when this wallet pays it.
    pub fee: Option<u64>,
    /// The owner gave the wait up.
    pub abandoned: bool,
    /// Its key is already used by an output on the chain: it was cancelled.
    pub key_reused: bool,
    /// Handed out while the wallet still looks for its earlier coins.
    pub rechecking: bool,
    /// The wallet was closed before the invoice was completed.
    pub session_expired: bool,
    /// Whether a signature was given is not known.
    pub signature_unknown: bool,
    /// An interrupted signing can be closed.
    pub can_close_signing: bool,
    /// The wallet's name for its state.
    pub status: String,
    /// The number of the payment's slate.
    pub slate_id: String,
    /// The block its kernel was seen in.
    pub kernel_height: Option<u64>,
    /// Its block passed while the wallet was away, and the search for old
    /// outputs found the money: in the chain by this block at the latest.
    pub found_by: Option<u64>,
    /// That block is deep enough for "received", with the wallet at the tip.
    pub found_settled: bool,
    /// Received when the wallet last stood at the tip: a block on its way in,
    /// or a chain to catch up with, does not change that.
    pub settled: bool,
    /// The wallet does not judge it now: it is not at the tip.
    pub unjudged: bool,
    /// The kernel's excess.
    pub kernel_excess: Option<String>,
    /// The reply made to it is kept by the wallet.
    pub reply_kept: bool,
    /// K200: the sender's text is kept by the wallet.
    pub request_kept: bool,
    /// The invoice was issued locally and can be reopened.
    pub invoice: bool,
    /// The block the wallet stood at when it was answered.
    pub made: Option<u64>,
    /// Sender identified by the delivery service, if known.
    pub from: Option<String>,
}

impl IncomingRow {
    /// Reads one entry of `incoming`.
    pub fn read(inc: &Value) -> Self {
        let mut row = Self::told(inc);
        // read in a block before the chain was begun anew, and being looked at again
        if let (false, Some(height)) = (row.in_chain(), number(inc, "seen_height")) {
            row.kernel_height = Some(height);
            row.status = "preliminary".into();
            row.unjudged = true;
        }
        row
    }

    fn told(inc: &Value) -> Self {
        Self {
            value: nano(inc, "amount"),
            orkoswap: inc.get("service").and_then(Value::as_str) == Some("OrkoSwap"),
            fee: inc.get("fee").and_then(Value::as_str).and_then(|s| s.parse().ok()),
            abandoned: flag(inc, "abandoned"),
            key_reused: flag(inc, "key_reused"),
            rechecking: flag(inc, "rechecking"),
            session_expired: flag(inc, "session_expired"),
            can_close_signing: flag(inc, "can_close_signing"),
            signature_unknown: flag(inc, "signature_unknown"),
            status: text(inc, "status").unwrap_or_default(),
            slate_id: text(inc, "slate_id").unwrap_or_default(),
            kernel_height: number(inc, "kernel_height"),
            found_by: number(inc, "found_by_height"),
            found_settled: flag(inc, "found_settled") || flag(inc, "settled"),
            settled: flag(inc, "settled"),
            unjudged: matches!(inc.get("status_rule").and_then(Value::as_str), Some("S1" | "S2")),
            kernel_excess: text(inc, "kernel_excess"),
            reply_kept: flag(inc, "reply_kept"),
            request_kept: flag(inc, "request_kept"),
            invoice: flag(inc, "invoice"),
            made: number(inc, "made_height"),
            from: text(inc, "from"),
        }
    }

    /// Whether its money is in the chain, by its own block or by the search.
    pub fn in_chain(&self) -> bool {
        self.kernel_height.is_some() || self.found_by.is_some()
    }
}

/// Money of the wallet's own that came with no record of a payment (K194):
/// taken by unattended receive, by another copy of the wallet, or found by
/// the search for old money.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoundRow {
    /// The output's commitment.
    pub commit: String,
    /// Its amount.
    pub value: u64,
    /// The block it is in; found by the search, a block by which it was there.
    pub height: u64,
    /// Found by the search for old money.
    pub by_search: bool,
    /// A block reward.
    pub coinbase: bool,
    /// Taken by itself and of no contact, as far as the host knows: a payout.
    pub payout: bool,
    /// The transport key of the contact whose payment was taken by itself.
    pub from: Option<String>,
    /// Whether it was deep enough when the wallet last stood at the tip. Older
    /// hosts omit it: then the depth of now decides.
    pub settled: Option<bool>,
}

impl FoundRow {
    /// Reads one entry of `found`.
    pub fn read(found: &Value) -> Self {
        Self {
            commit: text(found, "commit").unwrap_or_default(),
            value: nano(found, "amount"),
            height: number(found, "height").unwrap_or(0),
            by_search: flag(found, "by_search"),
            coinbase: flag(found, "coinbase"),
            payout: flag(found, "automatic"),
            from: text(found, "from").filter(|key| !key.is_empty()),
            settled: found.get("settled").and_then(Value::as_bool),
        }
    }
}

/// A payment brought in from a transfer file. It is a record only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PastRow {
    /// The operation's number.
    pub op: String,
    /// The number of its slate.
    pub slate_id: String,
    /// It came in.
    pub incoming: bool,
    /// The payment of an invoice.
    pub invoice: bool,
    /// Its amount.
    pub value: u64,
    /// The fee, when it is known.
    pub fee: Option<u64>,
    /// The contact it was with.
    pub contact: Option<String>,
    /// The kernel's excess.
    pub excess: Option<String>,
    /// The block it is in.
    pub height: Option<u64>,
    /// The block is only one by which the payment was there.
    pub height_bound: bool,
}

impl PastRow {
    /// Reads one entry of `past`.
    pub fn read(past: &Value) -> Self {
        Self {
            op: text(past, "op").unwrap_or_default(),
            slate_id: text(past, "slate_id").unwrap_or_default(),
            incoming: flag(past, "incoming"),
            invoice: flag(past, "invoice"),
            value: nano(past, "amount"),
            fee: past.get("fee").filter(|fee| !fee.is_null()).map(|_| nano(past, "fee")),
            contact: text(past, "contact"),
            excess: text(past, "excess"),
            height: number(past, "height"),
            height_bound: flag(past, "height_bound"),
        }
    }
}

/// How a line of the history is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Nothing to add.
    Plain,
    /// The money is here.
    Good,
    /// Not finished, or it asks for a look.
    Open,
}

/// The state of an outgoing payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendState {
    /// It cannot be checked: part of the kernel history is missing.
    Uncovered,
    /// Signing was interrupted and gave no result.
    Interrupted,
    /// The signing session ended before a signature.
    SessionEnded,
    /// The reply is here and waits for the owner.
    AwaitsOwner,
    /// The reply is here and the wallet completes the payment by itself.
    AwaitsWallet,
    /// The network took it.
    InNetwork,
    /// Prepared before a restore: it cannot be signed, the money is reserved.
    BeforeRestore,
    /// The reserve was released by hand; an earlier signature is possible.
    Released,
    /// Signed; whoever issued the invoice sends it.
    WithIssuer,
    /// Prepared, waiting for the reply.
    Prepared,
    /// Cancelled.
    Cancelled,
    /// Whether it was signed is not known.
    OutcomeUnknown,
    /// Waits for the checked chain.
    AwaitsChain,
    /// Signed, going to the network.
    Signed,
    /// In a block.
    InBlock,
    /// Contested.
    Contested,
    /// It failed once and could be sent now: the wallet does not do it by itself.
    Stopped,
    /// It did not go through.
    Failed,
    /// The wallet named a state this program does not know.
    Unrecognised,
    /// Proved in the history of kernels, with at least so many confirmations.
    ProvedAtLeast(u64),
    /// Found by the search for old money, in the chain by this block.
    FoundBy(u64),
    /// Proved in the history of kernels, with so many confirmations.
    Proved(u64),
    /// In this block, with as many confirmations as the owner asks for.
    Settled(u64),
    /// In a block, with so many confirmations.
    Gaining(u64),
    /// Its confirmation is looked for in the history of kernels.
    ReadingHistory,
}

impl SendState {
    /// The state by the wallet's name for it alone.
    pub fn named(state: &str, invoice: bool, locked: bool) -> (Self, Tone) {
        match state {
            // prepared before a rollback: the wallet no longer knows whether it
            // was signed afterwards, and says neither "waiting" nor "cancelled"
            "prepared" if locked => (Self::BeforeRestore, Tone::Open),
            "released" => (Self::Released, Tone::Open),
            // the transaction of a paid invoice is with whoever issued it: this
            // wallet does not send it anywhere
            "finalized" if invoice => (Self::WithIssuer, Tone::Open),
            "prepared" => (Self::Prepared, Tone::Open),
            "cancelled" => (Self::Cancelled, Tone::Plain),
            "unknown" => (Self::OutcomeUnknown, Tone::Open),
            "awaiting_chain" => (Self::AwaitsChain, Tone::Open),
            "finalized" => (Self::Signed, Tone::Open),
            "confirmed" => (Self::InBlock, Tone::Plain),
            "contested" => (Self::Contested, Tone::Open),
            "stopped" => (Self::Stopped, Tone::Open),
            "dead" => (Self::Failed, Tone::Open),
            _ => (Self::Unrecognised, Tone::Open),
        }
    }

    /// The state of `row` without its place in the chain.
    pub fn of(row: &SendRow) -> (Self, Tone) {
        if row.closeable_interruption() {
            return (Self::Interrupted, Tone::Open);
        }
        if row.state == "prepared" && row.session_expired {
            return (Self::SessionEnded, Tone::Open);
        }
        if row.state == "prepared" && !row.locked {
            if row.manual_reply {
                return (Self::AwaitsOwner, Tone::Open);
            }
            if row.held {
                return (Self::AwaitsWallet, Tone::Open);
            }
        }
        if row.state == "finalized" && !row.invoice && row.broadcast_accepted {
            return (Self::InNetwork, Tone::Open);
        }
        Self::named(&row.state, row.invoice, row.locked)
    }

    /// The state of `row` in the history, with the wallet at block `tip` and
    /// `k_conf` confirmations asked for.
    pub fn in_history(row: &SendRow, tip: Option<u64>, k_conf: u64) -> (Self, Tone) {
        if row.kernel_history_uncovered && row.kernel_height.is_none() {
            return (Self::Uncovered, Tone::Open);
        }
        let (default, tone) = Self::of(row);
        let height = row.kernel_height.unwrap_or_default();
        let state = match confirmations(row.kernel_height, tip).filter(|_| row.state == "confirmed") {
            Some(have) if row.kernel_from_history && row.kernel_height_bound => Self::ProvedAtLeast(have.saturating_sub(1)),
            Some(_) if row.kernel_height_bound => Self::FoundBy(height),
            Some(have) if row.kernel_from_history => Self::Proved(have),
            Some(have) if have >= k_conf.max(1) => Self::Settled(height),
            Some(have) => Self::Gaining(have),
            _ if row.kernel_history_reading => Self::ReadingHistory,
            None => default,
        };
        (state, tone)
    }

    /// The code and the number that goes with it.
    pub fn code(self) -> (&'static str, Option<u64>) {
        match self {
            Self::Uncovered => ("uncovered", None),
            Self::Interrupted => ("interrupted", None),
            Self::SessionEnded => ("session_ended", None),
            Self::AwaitsOwner => ("awaits_owner", None),
            Self::AwaitsWallet => ("awaits_wallet", None),
            Self::InNetwork => ("in_network", None),
            Self::BeforeRestore => ("before_restore", None),
            Self::Released => ("released", None),
            Self::WithIssuer => ("with_issuer", None),
            Self::Prepared => ("prepared", None),
            Self::Cancelled => ("cancelled", None),
            Self::OutcomeUnknown => ("outcome_unknown", None),
            Self::AwaitsChain => ("awaits_chain", None),
            Self::Signed => ("signed", None),
            Self::InBlock => ("in_block", None),
            Self::Contested => ("contested", None),
            Self::Stopped => ("stopped", None),
            Self::Failed => ("failed", None),
            Self::Unrecognised => ("unrecognised", None),
            Self::ProvedAtLeast(n) => ("proved_at_least", Some(n)),
            Self::FoundBy(n) => ("found_by", Some(n)),
            Self::Proved(n) => ("proved", Some(n)),
            Self::Settled(n) => ("settled", Some(n)),
            Self::Gaining(n) => ("gaining", Some(n)),
            Self::ReadingHistory => ("reading_history", None),
        }
    }
}

/// The state of an incoming payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncomingState {
    /// Signing was interrupted and gave no result.
    Interrupted,
    /// Whether the invoice was signed is not known.
    SigningUnknown,
    /// Its key is used by another copy of the wallet: it was cancelled.
    KeyReused,
    /// The owner gave the wait up.
    Abandoned,
    /// The session of the invoice ended.
    SessionEnded,
    /// In a block, while the wallet is catching up with the tip.
    CatchingUp,
    /// Found by the search for old money, in the chain by this block.
    FoundBy(u64),
    /// Received, in this block.
    Settled(u64),
    /// Received; the block is not known.
    Received,
    /// In a block, with so many confirmations of those needed.
    Gaining(u64, u64),
    /// In a block, and no more is known.
    Preliminary,
    /// Not in a block; looked at again once earlier coins are found.
    Rechecking,
    /// Not in a block yet.
    NotInBlock,
}

impl IncomingState {
    /// The state of `row`, with the wallet at block `tip` and `k_conf`
    /// confirmations asked for.
    ///
    /// While the wallet is catching up with the tip it vouches for no status,
    /// and a payment that is in a block is not said to be unconfirmed (O44).
    /// One that was received by the last block it vouched for stays received.
    pub fn in_history(row: &IncomingRow, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (Self, Tone) {
        if row.signature_unknown && !row.in_chain() {
            return (if row.can_close_signing { Self::Interrupted } else { Self::SigningUnknown }, Tone::Open);
        }
        if row.key_reused && !row.in_chain() {
            return (Self::KeyReused, Tone::Open);
        }
        if row.abandoned && !row.in_chain() {
            return (Self::Abandoned, Tone::Plain);
        }
        if row.session_expired && !row.in_chain() {
            return (Self::SessionEnded, Tone::Open);
        }
        if catching_up && row.in_chain() && !row.settled {
            return (Self::CatchingUp, Tone::Plain);
        }
        if let (None, Some(by)) = (row.kernel_height, row.found_by) {
            return (Self::FoundBy(by), if row.found_settled { Tone::Good } else { Tone::Open });
        }
        let height = row.kernel_height.unwrap_or_default();
        match (row.status.as_str(), confirmations(row.kernel_height, tip)) {
            ("confirmed", Some(_)) => (Self::Settled(height), Tone::Good),
            // it came after its draft was closed: the search vouches for it
            (_, Some(_)) if row.found_settled => (Self::Settled(height), Tone::Good),
            ("confirmed", None) => (Self::Received, Tone::Good),
            ("preliminary", Some(have)) if have < k_conf => (Self::Gaining(have, k_conf), Tone::Open),
            // the block that makes it enough is read and not yet checked
            ("preliminary", Some(_)) if row.unjudged => (Self::Gaining(k_conf, k_conf), Tone::Open),
            ("preliminary", _) => (Self::Preliminary, Tone::Open),
            _ if row.rechecking => (Self::Rechecking, Tone::Open),
            _ => (Self::NotInBlock, Tone::Open),
        }
    }

    /// The code and the numbers that go with it.
    pub fn code(self) -> (&'static str, Option<u64>, Option<u64>) {
        match self {
            Self::Interrupted => ("interrupted", None, None),
            Self::SigningUnknown => ("signing_unknown", None, None),
            Self::KeyReused => ("key_reused", None, None),
            Self::Abandoned => ("abandoned", None, None),
            Self::SessionEnded => ("session_ended", None, None),
            Self::CatchingUp => ("catching_up", None, None),
            Self::FoundBy(n) => ("found_by", Some(n), None),
            Self::Settled(n) => ("settled", Some(n), None),
            Self::Received => ("received", None, None),
            Self::Gaining(have, need) => ("gaining", Some(have), Some(need)),
            Self::Preliminary => ("preliminary", None, None),
            Self::Rechecking => ("rechecking", None, None),
            Self::NotInBlock => ("not_in_block", None, None),
        }
    }
}

/// The state of money that came with no record of a payment (O49).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoundState {
    /// Found by the search for old money, in the chain by this block.
    FoundBy(u64),
    /// In a block, while the wallet is catching up with the tip.
    CatchingUp,
    /// Received, in this block.
    Settled(u64),
    /// In a block, with so many confirmations of those needed.
    Gaining(u64, u64),
    /// In a block, and no more is known.
    InBlock,
}

impl FoundState {
    /// The state of `row`, with the wallet at block `tip` and `k_conf`
    /// confirmations asked for.
    pub fn in_history(row: &FoundRow, tip: Option<u64>, k_conf: u64, catching_up: bool) -> (Self, Tone) {
        if row.by_search {
            return (Self::FoundBy(row.height), Tone::Good);
        }
        if row.settled == Some(true) {
            return (Self::Settled(row.height), Tone::Good);
        }
        if catching_up {
            return (Self::CatchingUp, Tone::Plain);
        }
        match confirmations(Some(row.height), tip) {
            Some(have) if have >= k_conf.max(1) && row.settled.is_none() => (Self::Settled(row.height), Tone::Good),
            // deep enough, and not yet checked at the tip: one word less than received
            Some(have) => (Self::Gaining(have.min(k_conf.max(1)), k_conf.max(1)), Tone::Open),
            None => (Self::InBlock, Tone::Open),
        }
    }

    /// The code and the numbers that go with it.
    pub fn code(self) -> (&'static str, Option<u64>, Option<u64>) {
        match self {
            Self::FoundBy(n) => ("found_by", Some(n), None),
            Self::CatchingUp => ("catching_up", None, None),
            Self::Settled(n) => ("settled", Some(n), None),
            Self::Gaining(have, need) => ("gaining", Some(have), Some(need)),
            Self::InBlock => ("in_block", None, None),
        }
    }
}

/// K197: what is said of a payment the owner takes back, and of the payment
/// that takes it back, instead of the state's usual words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Return {
    /// It did not work: the payment reached a block first.
    TooLate,
    /// One of the two will be in a block.
    UnderWay,
    /// The money is the owner's again.
    Done,
}

impl Return {
    /// `None`: the usual words stand.
    pub fn of(row: &SendRow, sends: &[SendRow]) -> Option<Self> {
        let ended = matches!(row.state.as_str(), "contested" | "dead");
        if ended && row.replaces.as_ref().is_some_and(|original|
            sends.iter().any(|payment| &payment.op == original && payment.state == "confirmed"))
        {
            return Some(Self::TooLate);
        }
        if row.replaced_by.is_some() && row.state == "finalized" {
            return Some(Self::UnderWay);
        }
        if ended && sends.iter().any(|x| x.replaces.as_deref() == Some(row.op.as_str()) && x.state == "confirmed") {
            return Some(Self::Done);
        }
        None
    }

    /// Its code.
    pub fn code(self) -> &'static str {
        match self {
            Self::TooLate => "too_late",
            Self::UnderWay => "under_way",
            Self::Done => "done",
        }
    }
}

/// What a payment waits for from the owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// The reply is here: look and agree.
    Confirm,
    /// It was passed on by hand: the recipient's text is to be pasted.
    Reply,
    /// It was sent to a contact who has not replied; it can be cancelled.
    Contact,
    /// It cannot be signed any more, and its reserve stays until given up.
    Locked,
}

impl Need {
    /// Every payment that holds money in reserve without a signature has a
    /// way out of it: nothing prepared is left without one.
    pub fn of(row: &SendRow) -> Option<Self> {
        if row.state == "awaiting_chain" && row.held {
            return Some(Self::Confirm);
        }
        // Unsigned, and another copy of the wallet spent its input.
        let unsigned = row.state == "contested" && !row.signed && (row.unsigned || row.locked || row.session_expired);
        if row.state != "prepared" && !unsigned {
            return None;
        }
        // It can only be given up: its coin is gone. A reply already held for
        // signing is not let go by the wallet.
        if unsigned && !row.locked && !row.session_expired {
            return (!row.held).then_some(Self::Contact);
        }
        Some(if row.locked || row.session_expired {
            Self::Locked
        } else if row.held {
            Self::Confirm
        } else if row.to.is_some() {
            Self::Contact
        } else {
            Self::Reply
        })
    }

    /// Its code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::Reply => "reply",
            Self::Contact => "contact",
            Self::Locked => "locked",
        }
    }
}

/// K196: the numbers of the payments this wallet made to itself - sent
/// and received under one number. Such a payment has one line, not two.
pub fn to_self(sends: &[SendRow], incoming: &[IncomingRow]) -> std::collections::BTreeSet<String> {
    sends.iter().filter(|s| !s.slate_id.is_empty() && incoming.iter().any(|i| i.slate_id == s.slate_id)).map(|s| s.slate_id.clone()).collect()
}

/// Whether the owner hid an operation (O50): one that stands at or below the
/// block the history was hidden through. What is still under way stands above
/// every block and so is never hidden; with no such block nothing is.
pub fn hidden(time: u64, through: u64) -> bool {
    through != 0 && time <= through
}

/// Where an operation stands in time among the others (O49): the block it
/// is in; one that is in no block yet but still under way stands above
/// everything; one that ended without a block stands where it was made.
pub fn op_time(in_block: Option<u64>, made: Option<u64>, under_way: bool) -> u64 {
    match (in_block, under_way) {
        (Some(height), _) => height,
        (None, true) => u64::MAX,
        (None, false) => made.unwrap_or(0),
    }
}

/// How many confirmations a payment seen in block `kernel` has when the
/// wallet stands at block `tip`: the block it is in counts as the first.
pub fn confirmations(kernel: Option<u64>, tip: Option<u64>) -> Option<u64> {
    let (kernel, tip) = (kernel?, tip?);
    Some(tip.checked_sub(kernel)?.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sent(state: &str) -> SendRow {
        SendRow { op: "a".into(), state: state.into(), ..SendRow::default() }
    }

    #[test]
    fn an_unknown_state_is_never_a_success() {
        for name in ["", "paid", "CONFIRMED", "something_new"] {
            assert_eq!(SendState::in_history(&sent(name), Some(9), 1), (SendState::Unrecognised, Tone::Open), "{name}");
        }
        let empty = SendRow::read(&json!({}));
        assert_eq!(SendState::of(&empty).0, SendState::Unrecognised);
        let odd = IncomingRow { status: "something_new".into(), kernel_height: Some(3), ..IncomingRow::default() };
        assert_eq!(IncomingState::in_history(&odd, Some(9), 1, false), (IncomingState::NotInBlock, Tone::Open));
        assert_eq!(Need::of(&sent("something_new")), None);
    }

    #[test]
    fn a_payment_is_settled_by_the_threshold_of_the_owner() {
        let row = SendRow { kernel_height: Some(100), ..sent("confirmed") };
        let state = |tip, k| SendState::in_history(&row, Some(tip), k).0;
        assert_eq!(state(100, 1), SendState::Settled(100));
        assert_eq!(state(101, 3), SendState::Gaining(2));
        assert_eq!(state(102, 3), SendState::Settled(100));
        assert_eq!(state(100, 0), SendState::Settled(100), "one confirmation is the least");
        assert_eq!(SendState::in_history(&row, None, 1).0, SendState::InBlock);
        let bound = SendRow { kernel_height_bound: true, kernel_from_history: true, ..row.clone() };
        assert_eq!(SendState::in_history(&bound, Some(109), 1).0, SendState::ProvedAtLeast(9));
        assert_eq!((bound.exact_kernel_height(), row.exact_kernel_height()), (None, Some(100)));
    }

    #[test]
    fn the_wallet_reads_its_history_whole() {
        let row = SendRow::read(&json!({"op":"a", "state":"prepared", "amount":"1500000000", "fee":"23000000", "reserved":"2000000000",
            "reply_held":true, "reply_needs_signature":true, "deliver_to":"key", "delivery":"relay_accepted", "delivery_expires_at":7,
            "slate_id":"s", "made_height":5, "a_new_field":{"of":"a newer host"}}));
        assert_eq!((row.amount, row.fee, row.reserved), (1_500_000_000, 23_000_000, Some(2_000_000_000)));
        assert_eq!((SendState::of(&row).0, Need::of(&row)), (SendState::AwaitsOwner, Some(Need::Confirm)));
        assert_eq!((row.delivery_until, row.made, row.under_way()), (Some(7), Some(5), true));
        let inc = IncomingRow::read(&json!({"amount":"5", "status":"preliminary", "kernel_height":100, "slate_id":"b", "reply_kept":true}));
        assert_eq!(IncomingState::in_history(&inc, Some(102), 10, false), (IncomingState::Gaining(3, 10), Tone::Open));
        assert_eq!(IncomingState::in_history(&inc, Some(102), 10, true), (IncomingState::CatchingUp, Tone::Plain));
        let past = PastRow::read(&json!({"op":"p", "amount":"7", "fee":null, "height":4}));
        assert_eq!((past.value, past.fee, past.height), (7, None, Some(4)));
        assert_eq!(PastRow::read(&json!({"fee":"3"})).fee, Some(3));
    }

    #[test]
    fn a_new_block_changes_no_word_of_a_payment_that_had_come() {
        // the same payments, as the wallet gives them at the tip and with a block on its way in
        let inc = |now: Value| {
            let mut row = json!({"amount":"5", "slate_id":"b", "kernel_height":100, "settled":true});
            if let (Some(row), Some(now)) = (row.as_object_mut(), now.as_object()) { row.extend(now.clone()); }
            IncomingRow::read(&row)
        };
        let (at_tip, between) = (inc(json!({"status":"confirmed", "status_rule":"S8"})), inc(json!({"status":"preliminary", "status_rule":"S2"})));
        let said = IncomingState::in_history(&at_tip, Some(120), 10, false);
        assert_eq!(said, (IncomingState::Settled(100), Tone::Good));
        for catching_up in [false, true] {
            assert_eq!(IncomingState::in_history(&between, Some(120), 10, catching_up), said, "{catching_up}");
            assert_eq!(IncomingState::in_history(&between, Some(121), 10, catching_up), said, "{catching_up}");
        }
        // the tenth block is read, and only its check is missing: not "preliminary", and not received either
        let fresh = inc(json!({"status":"preliminary", "status_rule":"S2", "settled":false}));
        assert_eq!(IncomingState::in_history(&fresh, Some(108), 10, false).0, IncomingState::Gaining(9, 10));
        assert_eq!(IncomingState::in_history(&fresh, Some(109), 10, false), (IncomingState::Gaining(10, 10), Tone::Open));

        // proved in the history of kernels: the proof is not judged between two blocks
        let sent = SendRow::read(&json!({"op":"a", "state":"finalized", "amount":"5", "kernel_height":null, "proved_height":17, "proved_bound":true, "settled":true}));
        assert_eq!(SendState::in_history(&sent, Some(40), 10).0, SendState::ProvedAtLeast(23));
        let unproved = SendRow::read(&json!({"op":"a", "state":"finalized", "amount":"5", "proved_height":null, "uncovered_before":true}));
        assert_eq!(SendState::in_history(&unproved, Some(40), 10).0, SendState::Uncovered);

        let found = FoundRow::read(&json!({"amount":"5", "height":100, "settled":true}));
        let unchecked = FoundRow { settled: Some(false), ..found.clone() };
        assert_eq!(FoundState::in_history(&unchecked, Some(109), 10, false), (FoundState::Gaining(10, 10), Tone::Open));
        for catching_up in [false, true] {
            assert_eq!(FoundState::in_history(&found, Some(120), 10, catching_up), (FoundState::Settled(100), Tone::Good));
        }
    }

    #[test]
    fn every_reserve_has_a_way_out() {
        let hold = |change: fn(&mut SendRow)| { let mut row = sent("prepared"); change(&mut row); Need::of(&row) };
        assert_eq!(hold(|_| {}), Some(Need::Reply));
        assert_eq!(hold(|r| r.to = Some("c".into())), Some(Need::Contact));
        assert_eq!(hold(|r| r.held = true), Some(Need::Confirm));
        assert_eq!(hold(|r| { r.held = true; r.locked = true; }), Some(Need::Locked));
        assert_eq!(hold(|r| r.session_expired = true), Some(Need::Locked));
        assert_eq!(hold(|r| { r.state = "awaiting_chain".into(); r.held = true; }), Some(Need::Confirm));
        assert_eq!(hold(|r| { r.state = "contested".into(); r.locked = true; }), Some(Need::Locked));
        assert_eq!(hold(|r| { r.state = "contested".into(); r.locked = true; r.signed = true; }), None);
        assert_eq!(hold(|r| { r.state = "contested".into(); r.unsigned = true; }), Some(Need::Contact), "it can be cancelled");
        assert_eq!(hold(|r| r.state = "contested".into()), None, "its signing was cut short: it may have paid");
        assert_eq!(hold(|r| { r.state = "contested".into(); r.unsigned = true; r.held = true; }), None);
        assert_eq!(hold(|r| { r.state = "contested".into(); r.signed = true; }), None);
        for ended in ["finalized", "confirmed", "cancelled", "dead", "released"] {
            assert_eq!(Need::of(&sent(ended)), None, "{ended}");
        }
    }

    #[test]
    fn what_is_under_way_stands_first_and_is_never_hidden() {
        assert_eq!((op_time(Some(7), Some(5), true), op_time(None, Some(5), true), op_time(None, Some(5), false), op_time(None, None, false)), (7, u64::MAX, 5, 0));
        assert_eq!((hidden(7, 0), hidden(0, 0), hidden(7, 7), hidden(8, 7), hidden(u64::MAX, 7), hidden(0, 7)), (false, false, true, false, false, true));
        assert_eq!((confirmations(Some(100), Some(100)), confirmations(Some(101), Some(100)), confirmations(None, Some(1))), (Some(1), None, None));
    }

    #[test]
    fn a_payment_taken_back_says_which_of_the_two_won() {
        let first = SendRow { op: "a".into(), replaced_by: Some("b".into()), ..sent("finalized") };
        let back = SendRow { op: "b".into(), replaces: Some("a".into()), ..sent("finalized") };
        let both = |a: &str, b: &str| {
            let rows = [SendRow { state: a.into(), ..first.clone() }, SendRow { state: b.into(), ..back.clone() }];
            (Return::of(&rows[0], &rows), Return::of(&rows[1], &rows))
        };
        assert_eq!(both("finalized", "finalized"), (Some(Return::UnderWay), None));
        assert_eq!(both("dead", "confirmed"), (Some(Return::Done), None));
        assert_eq!(both("confirmed", "contested"), (None, Some(Return::TooLate)));
        let mine = IncomingRow { slate_id: "s".into(), ..IncomingRow::default() };
        let paid = SendRow { slate_id: "s".into(), ..sent("confirmed") };
        assert!(to_self(&[paid, sent("confirmed")], &[mine, IncomingRow::default()]).contains("s"));
    }
}
