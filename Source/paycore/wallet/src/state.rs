//! Wallet state and the single function that changes it.
use crate::{Balance, CoreError, OpId, SendPricing, SlateId, R_SETTLED, R_UNDO};
use fly_paycore_keys::ledger::BranchState;
use fly_paycore_keys::path::{classify, KeyPath};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// The methods of `State`, by what they do; each file holds one `impl State`.
mod query;
pub(crate) mod groups;
mod coins;
mod apply;
mod chain;

pub(crate) fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len().saturating_mul(2));
    for b in b {
        // written many times for every payment: no text of its own for each byte
        for half in [b >> 4, b & 15] { s.push(char::from_digit(u32::from(half), 16).unwrap_or('0')); }
    }
    s
}

/// The branch a record carries for a standard path `m/a/0/index`: branch 0
/// is never drawn (branches start at `LEGACY_RESERVED`), and a journal of an
/// earlier version, which has no counter of standard paths, refuses such a
/// record as corrupt instead of reading it wrongly.
pub(crate) const STANDARD_BRANCH: u32 = 0;

/// Record that the path of a new output was handed out: a standard path when
/// the record carries [`STANDARD_BRANCH`], else the next index of the branch.
fn note_path(branch: &mut BranchState, at: u32, index: u32) -> Result<(), CoreError> {
    if at == STANDARD_BRANCH {
        branch.note_legacy_issued(index)
    } else {
        branch.note_issued(at, index)
    }
    .map_err(|_| CoreError::Corrupt)
}

/// The path class of an output's key identifier, as found in its range proof.
fn own_path(key_id: &[u8]) -> Option<KeyPath> {
    if key_id.len() != grin_keychain::IDENTIFIER_SIZE {
        return None;
    }
    classify(&grin_keychain::Identifier::from_bytes(key_id))
}

/// Whether an output's key was drawn at random for a reply without a record.
pub(crate) fn automatic_key(key_id: &[u8]) -> bool {
    own_path(key_id).is_some_and(|path| path.is_automatic())
}

pub(crate) fn arr33(b: &[u8]) -> Result<[u8; 33], CoreError> {
    b.try_into().map_err(|_| CoreError::Corrupt)
}

/// An output of this wallet seen in a verified block.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct OutputRec {
    pub commit: Vec<u8>,
    pub key_id: Vec<u8>,
    pub value: u64,
    pub coinbase: bool,
    pub height: u64,
    pub pos: u64,
    /// Bound to a local record by joint inclusion with its kernel (`Create`).
    pub bound: bool,
    /// Height of the block that spent it.
    pub spent: Option<u64>,
    /// Found by the search for old outputs, not in a block: `height` is
    /// then a height by which it existed, not the one it was created at.
    #[serde(default)]
    pub old: bool,
    /// The same key and amount were on the chain before and were spent. The
    /// transaction that spent them can be sent again and would take this one.
    /// Written only when it is so: earlier versions read all other journals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub returned: bool,
    /// Read in a block before the chain was begun anew at a later starting
    /// point: its height is the block it came in, and this the block it was
    /// spent in, or 0. For the history; no evidence of where it is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recalled: Option<u64>,
}

/// The search for the wallet's outputs that are older than its blocks
/// (specification 7.19). The chain layer hands over what is unspent piece
/// by piece; the wallet keeps what its seed opens and, once every piece has
/// been read, knows which of the outputs it had are gone.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct OldSearch {
    /// The piece to read next; `None` once all have been read.
    pub next: Option<u64>,
    /// How many pieces there were when the last one was read.
    pub pieces: u64,
    /// The lowest and the highest height up to which a piece read so far
    /// was complete.
    pub floor: Option<u64>,
    pub ceiling: u64,
    /// Own outputs the pieces have shown to be unspent.
    pub seen: BTreeSet<String>,
    /// The heights the wallet stood at while it read, each with the first
    /// piece read there. What was read above a block that is taken back
    /// is read again.
    pub runs: Vec<(u64, u64)>,
    /// Reading again after the search was over: outputs are added, none is
    /// given up.
    pub again: bool,
    /// How many outputs the search added, and how many it found gone.
    pub found: u64,
    pub gone: u64,
    /// The block up to which the wallet knew every output of its own when
    /// this search began: the block it stood at before the gap. Up to
    /// there the search has nothing to find, only to learn what is still
    /// unspent. `None`: the search is for everything.
    pub since: Option<(u64, Vec<u8>)>,
    /// Asked for by the owner: it reads whole range proofs, as a look that
    /// does not lean on the file of the first one (ADR-094). Not kept once
    /// the search is over: 0.6.8 does not know this word in a snapshot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct FoundOut {
    pub commit: Vec<u8>,
    pub key_id: Vec<u8>,
    pub value: u64,
    pub coinbase: bool,
    pub pos: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinalRec {
    pub tx: Vec<u8>,
    pub excess: Vec<u8>,
    pub s3: Vec<u8>,
    #[serde(default)]
    pub proof: Option<crate::slates::PaymentProof>,
}

// Older encrypted events and snapshots stored libwallet's serialized signing
// context. Recognize the old field without decoding it into signing material.
fn discard_old_context<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<(), D::Error> {
    serde::de::IgnoredAny::deserialize(reader).map(|_| ())
}

/// A send operation. Signing secrets live only in the current wallet session.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendRec {
    pub op: OpId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<crate::request::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_digest: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub receipt_seen: bool,
    pub slate_id: SlateId,
    pub s1: Vec<u8>,
    #[serde(default, rename = "ctx", deserialize_with = "discard_old_context", skip_serializing)]
    pub legacy_context: (),
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_expired: bool,
    /// An ordinary session end observed this send before Armed. Older
    /// snapshots only recorded a lock, which can also survive a recovery.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended_unsigned: bool,
    pub inputs: Vec<Vec<u8>>,
    /// Change output: key id, value, commitment.
    pub change: Option<(Vec<u8>, u64, Vec<u8>)>,
    pub amount: u64,
    pub fee: u64,
    pub r_height: u64,
    #[serde(default)]
    pub binding_interrupted: bool,
    pub replaces: Option<OpId>,
    /// Local self-payment spending exactly the inputs of a signed invoice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invoice_return: bool,
    pub branch: u32,
    pub index: u32,
    pub locked: bool,
    pub cancelled: bool,
    pub armed: Option<Vec<u8>>,
    pub fin: Option<FinalRec>,
    pub kernel_height: Option<u64>,
    pub conflict_height: Option<u64>,
    /// An inferred absence in the archive can be superseded by new archive
    /// evidence. A spend actually observed in a block has separate provenance.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub conflict_from_archive: bool,
    pub dead: bool,
    /// It was dead once, and what showed that has gone: a rollback, a new
    /// anchor or a new search. The owner may have paid once more since, so
    /// the wallet never sends it by itself. Only the owner's word takes the
    /// mark off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// The block the wallet stood at when the owner asked to send it although
    /// it was stopped. A coin made anew later needs the owner's word again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<u64>,
    /// Broadcast attempts: (accepted, rejected, unknown outcome).
    #[serde(default)]
    pub broadcasts: (u32, u32, u32),
    /// This operation pays an invoice (signed when created).
    #[serde(default)]
    pub invoice: bool,
    /// K198: the owner agreed that this one payment may go to the network
    /// from this device's own address when Tor fails to send it.
    #[serde(default)]
    pub direct: bool,
    /// Late lock: inputs, change and the change path are chosen and made
    /// durable in the arming frame, not when S1 is built.
    #[serde(default)]
    pub late: bool,
    /// Automatic delivery of S1: the sealed envelope and what became of it.
    #[serde(default)]
    pub delivery: Option<DeliveryRec>,
    /// Tip of the verified chain when the reply was chosen for signing.
    #[serde(default)]
    pub armed_sel: Option<(u64, Vec<u8>)>,
    /// A verified reply that waits for the decision to sign. Holding it
    /// gives no right to sign and reserves nothing.
    #[serde(default)]
    pub held: Option<Vec<u8>>,
    /// `kernel_height` was not read from a block: the search for old
    /// outputs found this operation's change output on the chain, and the
    /// height is one by which the operation was in it.
    #[serde(default)]
    pub by_search: bool,
    /// The block its kernel was read in, from before the chain was begun anew
    /// at a later starting point. No evidence by itself: once the search has
    /// shown that its inputs are gone, it says which payment took them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<u64>,
    /// Cancelled while locked after a detected rollback: the reserve was
    /// released at the user's word, but the journal that was lost may have
    /// held a signature of this payment. It is not called cancelled.
    #[serde(default)]
    pub released: bool,
}

/// The envelope that carries S1 to the recipient and its delivery history.
/// Nothing here is secret: the envelope is already encrypted for the contact.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryRec {
    /// Who the envelope is for (transport identity, 32 bytes).
    pub contact: Vec<u8>,
    /// Identifier of the envelope; every retry carries the same one.
    pub event_id: Vec<u8>,
    /// The sealed envelope, sent again byte for byte on retry.
    pub envelope: Vec<u8>,
    /// Unix seconds after which the envelope is no longer published.
    pub expires_at: u64,
    /// Publications without a definite answer.
    pub unknown: u32,
    /// Publications a relay acknowledged.
    pub accepted: u32,
    /// The transport reported the delivery window closed.
    pub expired: bool,
    /// Last note: 0 none, 1 unknown, 2 accepted, 3 expired, 4 busy, 5 full.
    pub last: u8,
}

/// A receive draft (Level 5, 5.1).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftRec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<[u8; 32]>,
    pub slate_id: SlateId,
    pub s1_fp: Vec<u8>,
    /// K200: the sender's request as it came, kept to be shown again.
    /// Empty: an invoice of the wallet's own, a draft made before this
    /// was kept, or one that was abandoned.
    #[serde(default)]
    pub s1: Vec<u8>,
    pub s2: Vec<u8>,
    pub key_id: Vec<u8>,
    pub commit: Vec<u8>,
    pub value: u64,
    pub excess: Vec<u8>,
    pub r_height: u64,
    #[serde(default)]
    pub binding_interrupted: bool,
    pub created: Option<u64>,
    pub branch: u32,
    pub index: u32,
    pub abandoned: bool,
    /// The key of this draft turned out to be used by an output already on
    /// the chain (another copy of the seed, or an earlier install). An open
    /// draft is cancelled; the owner is told.
    #[serde(default)]
    pub key_reused: bool,
    pub kernel_height: Option<u64>,
    pub bound: bool,
    /// Spend of the bound output instance, retained if a new instance
    /// takes its commitment's place in the live index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_spent: Option<u64>,
    /// The block its money was read in, from before the chain was begun anew at
    /// a later starting point. Money that is spent since is not found by the
    /// search of unspent outputs, and it came all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<u64>,
    /// For an invoice we issued: the I1 handed out.
    #[serde(default)]
    pub invoice: Option<Vec<u8>>,
    #[serde(default, rename = "ctx", deserialize_with = "discard_old_context", skip_serializing)]
    pub legacy_context: (),
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_expired: bool,
    /// The I2 chosen for signing.
    #[serde(default)]
    pub armed: Option<Vec<u8>>,
    /// The result.
    #[serde(default)]
    pub fin: Option<FinalRec>,
}

/// A sending operation and a received invoice have different ID namespaces.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Interrupted {
    Send(OpId),
    Invoice(SlateId),
}

/// Everything that can happen to a wallet. Each event is one journal frame.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Event {
    Init {
        account: u32,
        branch: u32,
        #[serde(default)]
        archive_conflict_undo: bool,
        #[serde(default)]
        archive_instances: bool,
    },
    Recovery {
        branch: u32,
    },
    /// An opener cannot resume signing operations from another wallet session.
    SigningSessionEnded,
    Prepared(Box<SendRec>),
    Cancelled {
        op: OpId,
    },
    /// A contact payment that lost its unarmed signer in an ordinary session end.
    ExpiredContactCancelled { op: OpId },
    InterruptedClosed(Interrupted),
    Armed {
        op: OpId,
        s2: Vec<u8>,
        #[serde(default)]
        sel: Option<(u64, Vec<u8>)>,
    },
    /// A note about the delivery of S1. Never touches reserves or signing.
    Delivery {
        op: OpId,
        what: u8,
    },
    /// A verified reply is kept until the decision to sign.
    ReplyHeld {
        op: OpId,
        s2: Vec<u8>,
    },
    /// The transport identity is created, imported or replaced.
    IdentitySet {
        secret: Secret,
        public: Vec<u8>,
        imported: bool,
    },
    /// A contact is added or changed.
    ContactSet {
        key: Vec<u8>,
        name: String,
        address: Option<Vec<u8>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        glaux_invite: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chat_only: bool,
    },
    /// A contact is removed.
    ContactRemoved {
        key: Vec<u8>,
    },
    /// The owner grouped two existing routes for display, or separated them.
    ContactLink {
        pair: ContactPair,
        linked: bool,
    },
    /// A text message to a contact, sealed, with its envelope (K121).
    MessageOut {
        id: Vec<u8>,
        to: Vec<u8>,
        at: u64,
        text: String,
        /// Explicit local choice, never inferred from ordinary text on replay.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        group_choice: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        group_targets: Vec<String>,
        envelope: Vec<u8>,
        expires_at: u64,
    },
    /// A text message from a contact, stored before the transport forgets
    /// it (K120).
    MessageIn {
        id: Vec<u8>,
        from: Vec<u8>,
        at: u64,
        text: String,
    },
    /// What became of an outgoing message: 1 a relay accepted it, 2 its
    /// delivery window closed. Either way its envelope is dropped (K121).
    MessageNote {
        id: Vec<u8>,
        what: u8,
    },
    /// A message of an earlier conversation with a contact, brought
    /// back from the owner's contact book. It was neither received nor is it
    /// to be sent: it is only shown, marked as from the archive.
    MessageArchived {
        with: Vec<u8>,
        id: Vec<u8>,
        out: bool,
        at: u64,
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        local_exit: bool,
    },
    /// The owner cleared the conversation with a contact here. The
    /// contact, its check mark and payments stay.
    ConversationCleared {
        key: Vec<u8>,
    },
    /// Arming of a late-locked send: the reserve and the change path become
    /// durable in the same frame as the choice of S2.
    ArmedLate {
        op: OpId,
        s2: Vec<u8>,
        inputs: Vec<Vec<u8>>,
        change: Option<(Vec<u8>, u64, Vec<u8>)>,
        branch: u32,
        index: u32,
        #[serde(default)]
        sel: Option<(u64, Vec<u8>)>,
    },
    Final {
        op: OpId,
        tx: Vec<u8>,
        excess: Vec<u8>,
        s3: Vec<u8>,
        proof: Option<crate::slates::PaymentProof>,
    },
    Draft(Box<DraftRec>),
    Broadcast {
        op: OpId,
        outcome: u8,
    },
    InvoicePaid(Box<SendRec>),
    InvoiceArmed {
        slate_id: SlateId,
        i2: Vec<u8>,
    },
    InvoiceFinal {
        slate_id: SlateId,
        tx: Vec<u8>,
        excess: Vec<u8>,
        s3: Vec<u8>,
    },
    DraftAbandon {
        slate_id: SlateId,
    },
    Advance {
        height: u64,
        hash: Vec<u8>,
        found: Vec<FoundOut>,
        spent: Vec<Vec<u8>>,
        kernels: Vec<Vec<u8>>,
        v_delta: Vec<u8>,
    },
    Rollback {
        height: u64,
    },
    Reanchor {
        height: u64,
        hash: Vec<u8>,
        /// The block up to which the wallet knew every output of its own,
        /// as it found when the gap opened; the search that follows does
        /// not look for unknown outputs below it.
        /// With `extends: false` there is no such block. The position left
        /// behind stands here since 0.6.7 and says that the coins spent before
        /// are remembered; earlier versions wrote nothing and do not read it.
        since: Option<(u64, Vec<u8>)>,
        /// Absent in older journals, before the chain layer attested ancestry.
        #[serde(default)]
        extends: Option<bool>,
        /// With `extends: false`: what lies deep below the position left
        /// behind stays confirmed. Absent in journals written before that: what
        /// follows such an event there counts on everything being forgotten.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        settled: bool,
        /// With `settled`: the wallet stood on a branch that was left, and only
        /// what lies `R_SETTLED` below stays, not `R_UNDO`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deep: bool,
        /// With `settled` and without `deep`: payments that lay `R_SEEN` below
        /// the position left behind are remembered as seen there. Absent in
        /// journals written before that, which are read as they were written.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        recall: bool,
    },
    ResetLegacyChainEvidence,
    /// Switch an existing journal to reversible archive conflict observations.
    EnableArchiveConflictUndo,
    EnableArchiveInstances,
    /// Start the search for old outputs, from the first piece.
    OldSearch {},
    /// The same for a wallet whose owner says when its words were made: what
    /// is older than this block is not searched (ADR-088). Written only when a
    /// date was given; versions before 0.6.8 cannot open such a journal.
    OldSearchFrom(Born),
    /// One piece of the old outputs, read while the wallet stood at the
    /// block `at_height`, `at_hash`.
    Old {
        piece: u64,
        last: bool,
        pieces: u64,
        before: u64,
        at_height: u64,
        at_hash: Vec<u8>,
        found: Vec<FoundOut>,
    },
    AutoReceive {
        on: bool,
    },
    /// K195: the owner's mark "not to be spent" on an output, set or taken off.
    Keep {
        commit: Vec<u8>,
        on: bool,
    },
    /// K199: the owner's mark that the check code of a contact was compared
    /// and was the same, set or taken off.
    ContactChecked {
        key: Vec<u8>,
        on: bool,
    },
    ReceiptSeen { op: OpId },
    /// K198: the owner's agreement to the direct way for one signed payment.
    Direct {
        op: OpId,
    },
    /// The owner's word to send a payment that the wallet had stopped.
    SendAgain {
        op: OpId,
    },
    /// K7 across copies of one seed: a verified output already used an
    /// index of the current branch that this journal had not handed out
    /// (another device, or an earlier install restored from the words).
    /// Paths come from this new branch from now on.
    BranchMove {
        branch: u32,
    },
    /// The counter of the standard paths `m/a/0/n` is known to be at least
    /// `next`: set after the search for old outputs, never lowered.
    LegacyCounter {
        next: u32,
    },
    /// An output on the chain uses the key of this draft with another
    /// commitment: the draft is cancelled if it can still be (not bound, no
    /// I2 chosen for signing, no kernel seen) and marked in any case.
    DraftKeyReused {
        slate_id: SlateId,
    },
}

impl Event {
    /// The kind of an event, for the debug log: its name and nothing it holds.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Event::Init { .. } => "init",
            Event::Recovery { .. } => "recovery",
            Event::SigningSessionEnded => "signing_session_ended",
            Event::Prepared(..) => "prepared",
            Event::Cancelled { .. } => "cancelled",
            Event::ExpiredContactCancelled { .. } => "expired_contact_cancelled",
            Event::InterruptedClosed(_) => "interrupted_closed",
            Event::Armed { .. } => "armed",
            Event::Delivery { .. } => "delivery",
            Event::ReplyHeld { .. } => "reply_held",
            Event::IdentitySet { .. } => "identity_set",
            Event::ContactSet { .. } => "contact_set",
            Event::ContactRemoved { .. } => "contact_removed",
            Event::ContactLink { .. } => "contact_link",
            Event::MessageOut { .. } => "message_out",
            Event::MessageIn { .. } => "message_in",
            Event::MessageNote { .. } => "message_note",
            Event::MessageArchived { .. } => "message_archived",
            Event::ConversationCleared { .. } => "conversation_cleared",
            Event::ArmedLate { .. } => "armed_late",
            Event::Final { .. } => "final",
            Event::Draft(..) => "draft",
            Event::Broadcast { .. } => "broadcast",
            Event::InvoicePaid(..) => "invoice_paid",
            Event::InvoiceArmed { .. } => "invoice_armed",
            Event::InvoiceFinal { .. } => "invoice_final",
            Event::DraftAbandon { .. } => "draft_abandon",
            Event::Advance { .. } => "advance",
            Event::Rollback { .. } => "rollback",
            Event::Reanchor { .. } => "reanchor",
            Event::ResetLegacyChainEvidence => "reset_legacy_chain_evidence",
            Event::EnableArchiveConflictUndo => "enable_archive_conflict_undo",
            Event::EnableArchiveInstances => "enable_archive_instances",
            Event::OldSearch { .. } => "old_search",
            Event::OldSearchFrom(..) => "old_search_from",
            Event::Old { .. } => "old",
            Event::AutoReceive { .. } => "auto_receive",
            Event::Keep { .. } => "keep",
            Event::ContactChecked { .. } => "contact_checked",
            Event::ReceiptSeen { .. } => "receipt_seen",
            Event::Direct { .. } => "direct",
            Event::SendAgain { .. } => "send_again",
            Event::BranchMove { .. } => "branch_move",
            Event::LegacyCounter { .. } => "legacy_counter",
            Event::DraftKeyReused { .. } => "draft_key_reused",
        }
    }
}

impl Event {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, CoreError> {
        serde_json::to_vec(self).map_err(|_| CoreError::Corrupt)
    }
    pub(crate) fn decode(b: &[u8]) -> Result<Event, CoreError> {
        serde_json::from_slice(b).map_err(|_| CoreError::Corrupt)
    }
}

/// What one block changed, kept for `R_UNDO` blocks.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Undo {
    height: u64,
    prev_tip: Option<(u64, Vec<u8>)>,
    created: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaced_outputs: Vec<OutputRec>,
    /// Prior instances displaced by an archive observation at this tip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archive_replacements: Vec<OutputRec>,
    spent: Vec<String>,
    send_kernels: Vec<String>,
    draft_kernels: Vec<String>,
    draft_bound: Vec<String>,
    conflicts: Vec<String>,
    /// Sends found conflicted when the archive scan finished at this block.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archive_conflicts: Vec<String>,
    died: Vec<String>,
}

/// State of a send operation as shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendStatus {
    /// S1 handed out, inputs reserved, nothing signed.
    Prepared,
    /// Cancelled before signing; inputs released.
    Cancelled,
    /// Locked by a detected rollback and then given up by the user: inputs
    /// released, but a signature may exist in the journal that was lost, so
    /// the payment may still reach the chain.
    Released,
    /// An S2 was chosen but no result is recorded. Whether a signature exists
    /// is unknown; inputs stay reserved.
    Unknown,
    /// Signed; the transaction may be broadcast.
    Finalized,
    /// The kernel is in the chain.
    Confirmed,
    /// One of the inputs was spent by another transaction less than `R_UNDO`
    /// blocks ago; a reorg could still revive this payment.
    Contested,
    /// The conflicting spend is `R_UNDO` deep; inputs are released.
    Dead,
}

/// The "state" axis of Level 5, supplied by the chain layer when asking for
/// a status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainState {
    /// No verified state for the current chain.
    Unknown,
    /// Verified up to a height below the tip.
    Behind,
    /// Verified at the tip.
    AtTip,
}

/// Rows of the Level 5 status table (section 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// State unknown: preliminary.
    S1,
    /// State behind the tip: preliminary.
    S2,
    /// No local deal record: preliminary.
    S3,
    /// Kernel inclusion not proven: not confirmed.
    S4,
    /// Too few confirmations: preliminary.
    S6,
    /// Kernel proven, output bound but neither alive nor spent: not confirmed.
    S7,
    /// Kernel proven, output not bound to the record: preliminary.
    S7a,
    /// Confirmed.
    S8,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    #[serde(with = "branch_serde")]
    pub branch: BranchState,
    pub account: u32,
    pub outputs: BTreeMap<String, OutputRec>,
    pub sends: BTreeMap<String, SendRec>,
    pub drafts: BTreeMap<String, DraftRec>,
    /// Prior snapshots have no proof that an invoice arm survived without
    /// a subsequent Recovery. Preserve only evidence seen since the last gap.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub checkpoint_invoice_arms: BTreeSet<SlateId>,
    /// Derived from the frames. Do not change old replay bytes. Fold this
    /// evidence into the snapshot only when a new checkpoint is written.
    #[serde(skip)]
    pub journal_invoice_arms: BTreeSet<SlateId>,
    pub tip: Option<(u64, Vec<u8>)>,
    /// Height from which the verified state advanced without a gap.
    pub continuous_since: u64,
    undo: Vec<Undo>,
    /// Old snapshots did not record whether a gap preserved the wallet's chain.
    #[serde(default = "legacy_snapshot")]
    pub legacy_chain_evidence: bool,
    #[serde(default)]
    pub archive_conflict_undo: bool,
    /// Replay old archive decisions as written, then recheck them on upgrade.
    #[serde(default)]
    pub archive_instances: bool,
    pub auto_receive: Option<u64>,
    /// Whether the owner ever switched unattended receive on or off.
    /// A new profile has it on as soon as the chain allows, unless the
    /// owner chose; an old snapshot cannot tell, so it counts as chosen.
    #[serde(default = "chosen_before")]
    pub auto_receive_chosen: bool,
    /// K195: the outputs the owner marked "not to be spent", by commitment.
    /// A mark outlives a gap in the blocks: the output it names is found
    /// again by the search and is still marked.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub kept: std::collections::BTreeSet<String>,
    /// Opaque chain data an old journal may hold, with the height it
    /// describes. Not written any more; kept readable.
    pub v_base: Option<(u64, Vec<u8>)>,
    /// The same by block, with their heights.
    pub v_deltas: Vec<(u64, Vec<u8>)>,
    /// The transport identity under which contacts see this wallet.
    #[serde(default)]
    pub identity: Option<IdentityRec>,
    /// Contacts by transport key (hex).
    #[serde(default)]
    pub contacts: BTreeMap<String, ContactRec>,
    /// Each pair occurs once. No history or permissions move between its keys.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub contact_links: BTreeSet<ContactPair>,
    /// The search for old outputs: asked for, under way or over.
    #[serde(default)]
    pub old: Option<OldSearch>,
    /// The block before which the owner says the words were not in use. Outputs
    /// older than it were never looked for, whatever the search has finished.
    /// A search for everything takes it away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub born: Option<Born>,
    /// Text messages by contact key (hex), oldest first (K120–K122).
    #[serde(default)]
    pub conversations: Conversations,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub group_choices: BTreeMap<String, groups::Choice>,
    /// Payments a restored profile took from a copy: shown, never counted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub past_payments: Vec<crate::transfer::Payment>,
}

/// One text message of a conversation.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageRec {
    pub id: Vec<u8>,
    pub out: bool,
    pub at: u64,
    pub text: String,
    /// Outgoing: the sealed envelope, kept until a relay accepted it or its
    /// window closed.
    #[serde(default)]
    pub envelope: Option<Vec<u8>>,
    #[serde(default)]
    pub expires_at: u64,
    /// Outgoing: 0 waiting for a relay, 1 a relay accepted it, 2 expired.
    #[serde(default)]
    pub state: u8,
}

/// K122 (ред. 0.41): a conversation keeps `MAX_MESSAGES_PER_CONTACT`
/// messages besides own messages still waiting for a relay (they are the
/// delivery queue and never go here); the oldest of the others go.
/// `MessageRec::state` of a message brought back from a contact book.
pub(crate) const ARCHIVED: u8 = 3;

fn trim_conversation(list: &mut Vec<MessageRec>) {
    let waiting = list.iter().filter(|r| r.waiting()).count();
    while list.len() > crate::MAX_MESSAGES_PER_CONTACT.saturating_add(waiting) {
        let Some(i) = list.iter().position(|r| !r.waiting()) else { break };
        list.remove(i);
    }
}

impl MessageRec {
    /// An own message no relay has accepted yet and whose window is open.
    pub(crate) fn waiting(&self) -> bool {
        self.out && self.state == 0
    }
}

/// The conversations behind a shared pointer: every event is checked on a
/// copy of the state, and the conversations are copied only when an event
/// changes them, not for every block.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Conversations(pub std::sync::Arc<BTreeMap<String, Vec<MessageRec>>>);

impl Serialize for Conversations {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Conversations {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Conversations(std::sync::Arc::new(BTreeMap::deserialize(d)?)))
    }
}

impl Conversations {
    pub(crate) fn find(&self, id: &[u8]) -> Option<(&String, &MessageRec)> {
        self.0.iter().find_map(|(k, list)| list.iter().find(|m| m.id == id).map(|m| (k, m)))
    }
}

/// Bytes that are wiped when dropped and never printed.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub(crate) struct Secret(pub Vec<u8>);
impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// The transport identity: a key of its own, not derived from the wallet
/// seed. The seed cannot bring it back; its backup is the key itself.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdentityRec {
    pub secret: Secret,
    pub public: Vec<u8>,
    pub imported: bool,
    /// Public keys of earlier identities, oldest first.
    pub previous: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContactPair {
    pub nostr: [u8; 32],
    pub glaux: [u8; 32],
}

impl ContactPair {
    pub fn other(&self, key: &[u8]) -> Option<[u8; 32]> {
        if key == self.nostr {
            Some(self.glaux)
        } else if key == self.glaux {
            Some(self.nostr)
        } else {
            None
        }
    }
}

/// Someone payments can be delivered to.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContactRec {
    pub key: Vec<u8>,
    pub name: String,
    /// Slatepack address (payment-proof key) of the contact, if known.
    pub address: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glaux_invite: Option<String>,
    /// Introduced via an unverified chat request. Preserve this across edits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_only: bool,
    /// K199: the owner compared the check code with the contact and it
    /// was the same. Holds for the key and the address it was made for.
    #[serde(default)]
    pub checked: bool,
}

mod branch_serde {
    use fly_paycore_keys::ledger::BranchState;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(b: &BranchState, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&b.encode())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BranchState, D::Error> {
        let bytes = Vec::<u8>::deserialize(d)?;
        BranchState::decode(&bytes).map_err(|_| serde::de::Error::custom("branch state"))
    }
}

/// Where the owner's date led to: the first block of a month.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Born {
    /// As 202502.
    pub month: u32,
    pub height: u64,
    pub hash: Vec<u8>,
    /// A coin of the wallet was met since, wherever it is now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub met: bool,
}

impl Born {
    fn since(&self) -> (u64, Vec<u8>) { (self.height, self.hash.clone()) }
}

impl OldSearch {
    /// A search for everything that has read nothing yet.
    pub(crate) fn start() -> OldSearch {
        OldSearch::start_since(None)
    }

    /// A search that has read nothing yet, by a wallet that knew every
    /// output of its own up to the block `since`.
    pub(crate) fn start_since(since: Option<(u64, Vec<u8>)>) -> OldSearch {
        OldSearch {
            next: Some(0),
            since,
            ..OldSearch::default()
        }
    }
}

fn legacy_snapshot() -> bool { true }
fn chosen_before() -> bool { true }

/// Inputs chosen for a send.
pub(crate) struct Picked {
    pub inputs: Vec<OutputRec>,
    pub fee: u64,
    pub change: u64,
}

/// The amount typed in a send and whether it already includes the fee.
#[derive(Clone, Copy)]
pub(crate) struct SpendTarget {
    pub entered: u64,
    pub pricing: Option<SendPricing>,
}

struct SendShape {
    entered: u64,
    fee: u64,
    change: u64,
}

impl SendShape {
    fn with_inputs(self, inputs: Vec<OutputRec>) -> (u64, Picked) {
        (self.entered, Picked { inputs, fee: self.fee, change: self.change })
    }
}

impl SpendTarget {
    pub(crate) fn includes_fee(self) -> bool {
        self.pricing.is_some_and(|p| p.amount_includes_fee)
    }

    fn auto_fee(self) -> bool {
        self.pricing.is_some_and(|p| p.auto_fee)
    }

    fn shape(self, total: u64, count: usize) -> Option<SendShape> {
        let fee = grin_core::libtx::tx_fee(count, 1, 1);
        let exact = if self.includes_fee() {
            self.entered == total && total > fee
        } else {
            total.checked_sub(fee) == Some(self.entered)
        };
        if self.entered > 0 && exact {
            return Some(SendShape { entered: self.entered, fee, change: 0 });
        }
        let fee = grin_core::libtx::tx_fee(count, 2, 1);
        let debit = if self.includes_fee() {
            (self.entered > fee).then_some(self.entered)?
        } else {
            self.entered.checked_add(fee)?
        };
        let change = total.checked_sub(debit).filter(|&left| left > 0)?;
        Some(SendShape { entered: self.entered, fee, change })
    }

    /// At most the requested amount. Exact spends use one output. With
    /// change, leave at least one nanogrin for the change output.
    fn smaller(self, total: u64, count: usize) -> Option<SendShape> {
        let fee = grin_core::libtx::tx_fee(count, 1, 1);
        let entered = if self.includes_fee() {
            self.entered.min(total)
        } else {
            let whole = total.checked_sub(fee)?;
            if whole <= self.entered {
                whole
            } else {
                let with_change = grin_core::libtx::tx_fee(count, 2, 1);
                self.entered.min(total.checked_sub(with_change)?.checked_sub(1)?)
            }
        };
        if entered == 0 || entered >= self.entered {
            return None;
        }
        Self { entered, ..self }.shape(total, count)
    }

    fn shortfall(self, total: u64, count: usize) -> CoreError {
        let fee = grin_core::libtx::tx_fee(count.max(1), 1, 1);
        let with_change = grin_core::libtx::tx_fee(count.max(1), 2, 1);
        if self.includes_fee() {
            let floor = if total > self.entered { with_change } else { fee };
            if self.entered <= floor {
                return CoreError::FeeConsumesAmount;
            }
            return CoreError::FeeShortfall(self.entered.saturating_sub(total));
        }
        let whole = self.entered.saturating_add(fee);
        let need = if total <= whole { whole } else { self.entered.saturating_add(with_change).saturating_add(1) };
        CoreError::FeeShortfall(need.saturating_sub(total).max(1))
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;
