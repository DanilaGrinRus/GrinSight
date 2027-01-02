//! Send and receive automata of the payment core (specification rev. 0.4,
//! sections 6-9; stages E3, E4, E5 and the status table of E7).
//!
//! Every change of state is an [`Event`] that is first committed to the
//! journal and only then applied to memory by the one function [`State::apply`];
//! opening a wallet replays the same events through the same function. What a
//! caller may show to the outside world (S1, S2, the signed transaction) is
//! returned only after the journal confirmed that the event is durable and
//! covered by the tail guard, and the signing code can only be reached with
//! that confirmation in hand.
//!
//! Chain facts (`chain_advance`, `chain_rollback`) are taken as already
//! verified by the caller (Level 5); this crate does not talk to any network.
//! The Grin chain type and fee base are process-wide settings of `grin_core`
//! and must be set by the application before use.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

pub mod request;
mod slates;
mod state;
pub mod trace;
pub mod transfer;
// The methods of `Core`, by what they do; each file holds one `impl Core`.
mod lifecycle;
mod identity;
mod messages;
mod money;
mod chain;
mod send;
mod delivery;
mod receive;
mod status;
mod invoice;

pub use money::{on_a_stack_of_its_own, wipe_stack};
pub use slates::{PaymentProof, MAX_SLATEPACK_LEN};
pub use state::{ChainState, Row, SendStatus};

use fly_paycore_keys::ledger::BranchState;
use fly_paycore_keys::path::KeyPath;
use fly_paycore_keys::scan;
use fly_paycore_store::{
    CommitError, Dir, Guard, GuardCheck, Identity, LockedDir, OpenError, RootKey, Sealed, Store, KIND_RECOVERY,
};
use grin_keychain::{ExtKeychain, Identifier, Keychain, SwitchCommitmentType, IDENTIFIER_SIZE};
use grin_util::secp::pedersen::{Commitment, RangeProof};
use grin_util::secp::{ContextFlag, Secp256k1};
use sha2::{Digest, Sha256};
use state::{DraftRec, Event, FoundOut, Interrupted, SendRec, State};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

/// Why the money is not locked now.
pub const PAYMENT_UNDER_WAY: &str = "a payment is under way";
const SESSION_ENDED: &str = "signing session ended; start a new exchange";

/// Frame kind used for every event of this layer.
pub const KIND_EVENT: u8 = 0x20;
/// Reorg depth beyond which the wallet re-anchors (specification: `R_undo`).
pub const R_UNDO: u64 = 720;
/// The deepest change of branch the chain layer follows (`MAX_REORG` of its
/// headers): what lies this far below a position holds on any chain it moves to.
pub const R_SETTLED: u64 = 1440;
/// Open receive drafts allowed at once.
pub const MAX_OPEN_DRAFTS: usize = 16;
/// Words in the check code of a contact (K199): 66 bits.
pub const CHECK_WORDS: usize = 6;
/// Lifetime of a receive draft in seconds of confirmed time (7 days).
pub const DRAFT_TTL_SECS: u64 = 7 * 24 * 3600;
/// Largest slate accepted, checked before parsing.
pub const MAX_SLATE_LEN: usize = 64 * 1024;
/// Contacts a wallet keeps; each has its own connection in the transport.
pub use fly_paycore_mailbox::MAX_CONTACTS;
/// Longest contact name, in bytes of UTF-8.
pub const MAX_CONTACT_NAME: usize = 64;
/// Maximum encoded Glaux invitation kept in a contact.
pub const MAX_GLAUX_INVITE_LEN: usize = 4096;
/// Public keys of replaced transport identities that are remembered.
pub const MAX_PREVIOUS_IDENTITIES: usize = 16;
/// Largest sealed delivery envelope kept with an operation.
pub const MAX_ENVELOPE_LEN: usize = 128 * 1024;
/// The first line of a text message in the mailbox: what follows is words
/// for a person, never a slate (K120).
pub use fly_paycore_mailbox::MESSAGE_PREFIX;
/// Whether these are words said in a group.
pub fn is_group(text: &str) -> bool { state::groups::is_group(text) }
/// Longest text message, in bytes of UTF-8 (K122).
pub use fly_paycore_mailbox::MAX_MESSAGE_LEN;
/// Messages kept per contact; the oldest goes first (K122).
pub const MAX_MESSAGES_PER_CONTACT: usize = 100;
/// Own messages to one contact that may wait for the relay at once (K121).
pub const MAX_WAITING_MESSAGES: usize = 100;

/// Identifier of a send operation (random, local).
pub type OpId = [u8; 16];
/// Slate UUID bytes.
pub type SlateId = [u8; 16];

/// Why the core refused. No variant carries key material.
#[derive(Debug, PartialEq, Eq)]
pub enum CoreError {
    /// The journal could not be opened or created.
    Open(String),
    /// A journal commit failed; see [`CommitError`].
    Commit(CommitError),
    /// Journal content does not follow the rules of this layer.
    Corrupt,
    /// The random generator of the operating system failed.
    Rng,
    /// A slate could not be parsed or does not pass validation.
    BadSlate(&'static str),
    /// The request is not allowed in the current state.
    Refused(&'static str),
    /// No such operation or draft.
    NotFound,
    /// A different S2 was already chosen for this operation, or a different
    /// S1 was already answered under this slate id.
    Conflict,
    /// The operation was armed for signing but no result was recorded: it is
    /// unknown whether a signature exists. Nothing is signed again.
    UnknownOutcome,
    /// Not enough spendable funds.
    InsufficientFunds,
    /// Spending the typed amount would leave nothing for the recipient.
    FeeConsumesAmount,
    /// Additional amount needed to cover the requested payment and its fee.
    FeeShortfall(u64),
    /// The amount or commission differs from what the owner reviewed.
    SendQuoteChanged,
    /// A cryptographic or transaction-building step failed.
    Build,
    /// The output this key and amount would make is already one of the
    /// wallet's outputs; it is not made a second time.
    RepeatedCommitment,
    /// The owner has not written the recovery words down yet: without them
    /// money taken now would be lost with the device.
    WordsFirst,
    /// The key to the coins is away ([`Core::money_lock`]): the owner has to
    /// bring it back with the password first.
    MoneyLocked,
}

impl From<CommitError> for CoreError {
    fn from(e: CommitError) -> Self {
        CoreError::Commit(e)
    }
}
impl From<OpenError> for CoreError {
    fn from(e: OpenError) -> Self {
        CoreError::Open(format!("{:?}", e))
    }
}

/// What happened while opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenReport {
    /// Outcome of the tail-guard check.
    pub guard: GuardCheck,
    /// A rollback or move was detected: a new branch was opened and every
    /// operation that existed is locked against signing.
    pub recovered: bool,
}

/// One block's worth of verified facts.
#[derive(Clone, Debug, Default)]
pub struct Advance {
    /// Height of the block; must be the tip height plus one.
    pub height: u64,
    /// Hash of the block header.
    pub hash: [u8; 32],
    /// Every output the block adds, with its range proof, MMR position and
    /// whether it is a coinbase output.
    pub outputs: Vec<(Commitment, RangeProof, u64, bool)>,
    /// Every commitment the block spends.
    pub inputs: Vec<Commitment>,
    /// Excess of every kernel in the block.
    pub kernels: Vec<Commitment>,
}

impl Advance {
    /// Add an output from plain bytes, as a chain layer outside this
    /// process hands them over. `false` if the range proof has no valid
    /// length; nothing is added then.
    pub fn push_output(&mut self, commit: &[u8; 33], proof: &[u8], pos: u64, coinbase: bool) -> bool {
        let mut bytes = [0u8; grin_util::secp::constants::MAX_PROOF_SIZE];
        let Some(slot) = bytes.get_mut(..proof.len()).filter(|_| !proof.is_empty()) else {
            return false;
        };
        slot.copy_from_slice(proof);
        let proof = RangeProof {
            proof: bytes,
            plen: proof.len(),
        };
        self.outputs.push((Commitment(*commit), proof, pos, coinbase));
        true
    }
    /// Add a spent commitment.
    pub fn push_input(&mut self, commit: &[u8; 33]) {
        self.inputs.push(Commitment(*commit));
    }
    /// Add the excess of a kernel.
    pub fn push_kernel(&mut self, excess: &[u8; 33]) {
        self.kernels.push(Commitment(*excess));
    }
}

/// One piece of the outputs that are older than the wallet's blocks, as the
/// chain layer handed it over (specification 7.19).
#[derive(Clone, Debug, Default)]
pub struct OldPiece {
    /// Number of the piece.
    pub piece: u64,
    /// Whether it is the last one.
    pub last: bool,
    /// How many pieces there are.
    pub pieces: u64,
    /// The height up to which the piece is complete.
    pub before: u64,
    /// The block after which the outputs of the piece are unspent: height
    /// and header hash.
    pub at: (u64, [u8; 32]),
    /// The outputs: commitment, range proof, MMR position, coinbase.
    pub outputs: Vec<(Commitment, RangeProof, u64, bool)>,
    /// For a piece that came without range proofs: what is unspent in it,
    /// commitment and MMR position. `outputs` is empty then. Only a
    /// search that began with a block the wallet knew its outputs up to
    /// takes such a piece.
    pub bare: Option<Vec<([u8; 33], u64)>>,
}

impl OldPiece {
    /// Add an output from plain bytes. `false` if the range proof has no
    /// valid length; nothing is added then.
    pub fn push_output(&mut self, commit: &[u8; 33], proof: &[u8], pos: u64, coinbase: bool) -> bool {
        let mut carrier = Advance::default();
        let pushed = carrier.push_output(commit, proof, pos, coinbase);
        self.outputs.append(&mut carrier.outputs);
        pushed
    }
}

/// Where the search for old outputs stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OldProgress {
    /// The piece to read next; `None` once every piece has been read.
    pub next: Option<u64>,
    /// How many pieces there were when the last one was read; 0 before
    /// the first.
    pub pieces: u64,
    /// Outputs the search has added to the wallet.
    pub found: u64,
    /// Outputs the wallet held that the search found spent.
    pub gone: u64,
    /// The block up to which the wallet knew every output of its own when
    /// the search began, if it did: height and header hash. The chain
    /// layer is asked with it, and may then give pieces without range
    /// proofs for what was there by that block.
    pub since: Option<(u64, [u8; 32])>,
    /// Whether it reads whole range proofs only: every search the owner asks
    /// for after the first one.
    pub whole: bool,
}

/// An own output that no record of a payment stands for (K194).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unrecorded {
    /// Its commitment.
    pub commit: Vec<u8>,
    /// Its value, in nanogrin.
    pub value: u64,
    /// The block it was seen in; for one found by the search for old
    /// outputs (`old`), a block by which it existed.
    pub height: u64,
    /// Found by the search for old outputs, not in a block.
    pub old: bool,
    /// A block reward.
    pub coinbase: bool,
    /// The block that spent it, if it is spent.
    pub spent: Option<u64>,
    /// Its key is one of those drawn for a reply made with no record: a
    /// contact's automatic payment or a payout (ADR-068).
    pub automatic: bool,
}

/// Balance by category, in nanogrin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balance {
    /// Unspent, mature, not reserved.
    pub spendable: u64,
    /// Unspent but held by an operation in flight.
    pub reserved: u64,
    /// Unspent coinbase not yet mature.
    pub immature: u64,
    /// Unspent and marked "not to be spent" by the owner (K195): the
    /// wallet's own choice of inputs passes it by.
    pub kept: u64,
}


/// What seals a slate for a contact: gives the envelope, or says why not.
pub type Seal<'a> = &'a mut dyn FnMut(&[u8]) -> Result<Envelope, String>;
/// One unspent output of the wallet (K195).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnOutput {
    /// Its commitment.
    pub commit: Vec<u8>,
    /// Its value, in nanogrin.
    pub value: u64,
    /// The block it was seen in; found by the search for old outputs
    /// (`old`), a block by which it existed.
    pub height: u64,
    /// Found by the search for old outputs.
    pub old: bool,
    /// A block reward.
    pub coinbase: bool,
    /// Held by a payment under way.
    pub reserved: bool,
    /// A block reward that cannot be spent yet.
    pub immature: bool,
    /// Marked "not to be spent" by the owner.
    pub kept: bool,
    /// Whether the output key is a standard path `m/0/0/n`, the one
    /// grin-wallet and other wallets find with the same words. `false`: a
    /// branch `m/0/0/b/i` or a stateless path, seen only by GrinSight.
    /// `None`: the key is not of a known class.
    pub main_account: Option<bool>,
    /// The `n` of a standard path `m/0/0/n`: the key number other wallets
    /// show for it too.
    pub key_index: Option<u32>,
    /// It was spent before and is on the chain again; spent first.
    pub returned: bool,
}

/// Fingerprint of the canonical JSON preparation parameters under a client intent id.
pub fn send_intent_digest(terms: &[u8]) -> [u8; 32] { Sha256::digest(terms).into() }

/// Prepared send: what to hand to the recipient.
#[derive(Debug)]
pub struct Prepared {
    /// Local identifier of the operation.
    pub op: OpId,
    /// S1 as slate JSON (version 4).
    pub s1: Vec<u8>,
    /// Proof that the operation and its reservation are durable.
    pub sealed: Sealed,
}

/// How an ordinary send interprets the amount entered by the owner.
#[derive(Clone, Copy, Debug, Default)]
pub struct SendPricing {
    pub amount_includes_fee: bool,
    pub auto_fee: bool,
}

/// The amount and optional exact set of inputs for an ordinary send.
pub struct SendTerms {
    pub entered: u64,
    pub pricing: SendPricing,
    pub chosen: Option<(Vec<[u8; 33]>, bool)>,
}

/// Read-only calculation of the amounts in a payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SendQuote {
    pub entered: u64,
    pub amount: u64,
    pub fee: u64,
    pub debit: u64,
}

/// Finalized send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finalized {
    /// The transaction, Grin binary serialization.
    pub tx: Vec<u8>,
    /// S3 as slate JSON.
    pub s3: Vec<u8>,
    /// Kernel excess.
    pub excess: [u8; 33],
    /// The recipient's signed acknowledgement, if one was requested.
    pub payment_proof: Option<PaymentProof>,
}

/// The payment core of one wallet account.
pub struct Core<D: Dir, G: Guard, K: Keychain> {
    store: Store<D, G>,
    network: u8,
    genesis: [u8; 32],
    /// The key to the coins; it can be away while the wallet is open.
    money: money::Money<K>,
    /// Arithmetic on public keys and on the keys of letters: no secret of its own.
    secp: Secp256k1,
    st: State,
    maturity: u64,
    signs: u64,
    /// Round-one messages commit to a fresh random nonce. Only this live
    /// session can finish them. Neither map participates in journal replay.
    send_contexts: BTreeMap<OpId, slates::SigningContext>,
    /// Arm frames written by this session whose sole context has not been used.
    deferred_arms: BTreeMap<OpId, Sealed>,
    invoice_contexts: BTreeMap<SlateId, slates::SigningContext>,
    /// Only a completed reopen can distinguish a missing Final from a
    /// durable one whose guard update failed. Never infer this in-session.
    reopened_arms: BTreeSet<Interrupted>,
    /// Local replacements must not expose their intermediate S1/S2 via
    /// the incoming payment history. Rebuilt from sends on every open.
    local_returns: BTreeSet<SlateId>,
    /// Per-contact private counter and retained group arrivals for this opening.
    received_in_session: BTreeMap<[u8; 32], messages::Arrivals>,
    timing: Timing,
    /// K196: how many of its smallest outputs a payment takes along on
    /// the owner's standing word; 0: none. In memory only.
    gather: usize,
    /// Standard keys `m/0/0/n` of these words turned up on
    /// the chain that this journal did not hand out: the words are in use in
    /// another wallet as well. In memory: told once per opening.
    keys_elsewhere: bool,
    /// Payments found mined below the kept blocks. In memory: whoever reads
    /// the chain says it again after each opening ([`Core::set_mined_in_history`]).
    mined_in_history: std::collections::BTreeSet<OpId>,
    /// Payments whose kernel was looked for there to the end. In memory, as
    /// above ([`Core::set_history_checked`]).
    history_checked: std::collections::BTreeSet<OpId>,
    /// While it says so, nothing is taken: see [`Core::may_receive`]. The host
    /// opens it once the profile says that the words are written down.
    words_due: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Keys for replies without a record; read from the folder when first needed.
    automatic_keys: std::sync::Mutex<Option<fly_paycore_keys::automatic::AutomaticKeys>>,
}

/// The blocks of key numbers taken for replies without a record. Earlier
/// versions do not know the file and leave it alone.
const AUTOMATIC_KEYS: &str = "automatic-keys";
const AUTOMATIC_ENTRY: u64 = fly_paycore_keys::automatic::ENTRY as u64;
/// A reply without a record is refused for now: its key could not be written
/// down. The request is as good as before and can be answered later.
pub const NO_KEY_RECORD: &str = "the record of automatic keys cannot be written";

/// The wallet state a snapshot and the frames after it make: the single
/// path from files to state, shared by [`Core::open`] and the golden-journal
/// check.
fn replay(snapshot: Option<&[u8]>, frames: &[fly_paycore_store::Frame]) -> Result<State, CoreError> {
    let mut st = match snapshot {
        Some(s) => State::decode(s)?,
        None => State::new(0),
    };
    for f in frames {
        if f.kind != KIND_EVENT && f.kind != KIND_RECOVERY {
            return Err(CoreError::Corrupt);
        }
        let ev = Event::decode(&f.body)?;
        st.apply(&ev)?;
    }
    Ok(st)
}

/// Where the time of following the chain went since the journal was
/// opened. A measurement and nothing else: no decision reads it, it is not
/// written anywhere, and it says nothing about what the wallet holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// Trying the wallet's keys on the range proofs of blocks and of pieces
    /// of old outputs.
    pub keys: std::time::Duration,
    /// Checking a chain event against the state before it is written.
    pub check: std::time::Duration,
    /// Writing chain events to the journal, the wait for the disk included.
    pub write: std::time::Duration,
    /// Taking a written chain event into the state.
    pub apply: std::time::Duration,
    /// Chain events written.
    pub events: u64,
}

/// A refusal of the key ledger: a failed random generator stays [`CoreError::Rng`].
fn ledger_error(e: fly_paycore_keys::ledger::LedgerError) -> CoreError {
    match e {
        fly_paycore_keys::ledger::LedgerError::Rng => CoreError::Rng,
        fly_paycore_keys::ledger::LedgerError::TooManyBranches => {
            CoreError::Refused("this wallet opened the most branches it may")
        }
        _ => CoreError::Corrupt,
    }
}

fn random16() -> Result<[u8; 16], CoreError> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|_| CoreError::Rng)?;
    Ok(b)
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// What paying an invoice would take ([`Core::invoice_review`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvoiceReview {
    pub id: SlateId,
    /// What the invoice asks for.
    pub amount: u64,
    /// The fee of the inputs this wallet would spend now, or spent.
    pub fee: u64,
    /// The height from which the invoice cannot be paid; 0 if it names none.
    pub ttl_cutoff_height: u64,
    /// The operation, if this wallet has paid this very invoice already.
    pub paid: Option<OpId>,
}

/// Which message of the exchange a slate is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlateStage {
    /// The sender's first message of an ordinary payment.
    S1,
    /// The recipient's reply.
    S2,
    /// The finished ordinary payment.
    S3,
    /// The payee's invoice.
    I1,
    /// The payer's reply to an invoice.
    I2,
    /// The finished invoice payment.
    I3,
    /// None of the above.
    Unknown,
}

/// One text message of a conversation (K120–K122).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Identifier of the message on the transport.
    pub id: [u8; 32],
    /// Sent by this wallet.
    pub out: bool,
    /// Unix seconds by the clock of whoever kept it; for showing only.
    pub at: u64,
    /// The words, as written; showing them is the interface's care (О1–О5, О9).
    pub text: String,
    /// What is known about its delivery.
    pub state: MessageState,
}

/// What is known about a message. «A relay accepted» is not «read» (О10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageState {
    /// It came from the contact.
    Received,
    /// Sent; no relay has accepted it yet.
    Waiting,
    /// A relay accepted it.
    RelayAccepted,
    /// Its delivery window closed before a relay accepted it.
    Expired,
    /// Brought back from the owner's contact book; only shown.
    Archived,
}

/// The wallet's transport identity, without its secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportIdentity {
    /// Public key contacts know this wallet by.
    pub public: [u8; 32],
    /// Brought in by the user rather than made here.
    pub imported: bool,
    /// Public keys of earlier identities, oldest first.
    pub previous: Vec<[u8; 32]>,
}

/// Someone payments can be delivered to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    /// Transport key of the contact.
    pub key: [u8; 32],
    /// Name the user gave.
    pub name: String,
    /// Authenticated Glaux invitation. Absent for Nostr contacts.
    pub glaux_invite: Option<String>,
    /// Slatepack address of the contact, if known.
    pub address: Option<[u8; 32]>,
    /// K199: the owner compared the check code with the contact.
    pub checked: bool,
}

fn usable_glaux_invite(invite: &str) -> bool {
    !invite.is_empty() && invite.len() <= MAX_GLAUX_INVITE_LEN && invite.trim() == invite
        && !invite.chars().any(char::is_control)
}

fn bech32_encode(hrp: &str, key: &[u8; 32]) -> Result<String, CoreError> {
    use bech32::ToBase32;
    bech32::encode(hrp, key.to_base32()).map_err(|_| CoreError::Build)
}

fn bech32_decode(hrp: &str, text: &str) -> Result<Zeroizing<[u8; 32]>, CoreError> {
    use bech32::FromBase32;
    let bad = CoreError::BadSlate("not a key in that form");
    let text = text.trim();
    if text.len() > 100 {
        return Err(bad);
    }
    let (got, data) = bech32::decode(text).map_err(|_| CoreError::BadSlate("not a key in that form"))?;
    let bytes = Zeroizing::new(Vec::<u8>::from_base32(&data).map_err(|_| CoreError::BadSlate("not a key in that form"))?);
    if got != hrp {
        return Err(bad);
    }
    let key = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| CoreError::BadSlate("not a key in that form"))?;
    Ok(Zeroizing::new(key))
}

/// A transport public key in the form users pass around (`npub1вЂ¦`).
pub fn npub_encode(key: &[u8; 32]) -> Result<String, CoreError> {
    bech32_encode("npub", key)
}

/// Read a transport public key from its `npub1вЂ¦` form.
pub fn npub_decode(text: &str) -> Result<[u8; 32], CoreError> {
    bech32_decode("npub", text).map(|k| *k)
}

/// A transport secret key in its backup form (`nsec1вЂ¦`).
pub fn nsec_encode(secret: &[u8; 32]) -> Result<Zeroizing<String>, CoreError> {
    bech32_encode("nsec", secret).map(Zeroizing::new)
}

/// Read a transport secret key from its `nsec1вЂ¦` form.
pub fn nsec_decode(text: &str) -> Result<Zeroizing<[u8; 32]>, CoreError> {
    bech32_decode("nsec", text)
}

/// Slate JSON as Slatepack text, readable by anyone who sees it. Use it when
/// the channel itself is private (the message transport) or the user will
/// hand the text over personally.
pub fn slatepack_encode(slate: &[u8]) -> Result<String, CoreError> {
    slates::slatepack_encode(slate, None, None)
}

/// Encrypt a Slatepack for a wallet address inside an authenticated delivery.
pub fn slatepack_encode_between(slate: &[u8], sender: [u8; 32], recipient: [u8; 32]) -> Result<String, CoreError> {
    slates::slatepack_encode(slate, Some(sender), Some(recipient))
}

/// What a slate says about itself (K119): read for showing before the user
/// decides, never signed, stored or compared with the wallet. The amount and
/// fee are the other side's words until the wallet's own checks accept the
/// slate in `receive_*`, `send_finalize` or `invoice_*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlateSummary {
    pub stage: SlateStage,
    pub id: SlateId,
    pub amount: u64,
    pub fee: u64,
    pub ttl_cutoff_height: u64,
    /// Payment proof addresses, when the slate asks for a proof.
    pub sender: Option<[u8; 32]>,
    pub receiver: Option<[u8; 32]>,
}

/// Read a slate for showing; checks the format only and changes nothing.
pub fn slate_summary(slate: &[u8]) -> Result<SlateSummary, CoreError> {
    slates::summary(slate)
}

/// Tell which message of the exchange a slate is. Checks the format only.
pub fn slate_stage(slate: &[u8]) -> Result<SlateStage, CoreError> {
    slates::stage_of(slate)
}

pub use fly_paycore_mailbox::Envelope;

type Sealer<'a> = (
    [u8; 32],
    &'a mut dyn FnMut(&[u8]) -> Result<Envelope, String>,
);

/// The variations of preparing a send.
#[derive(Default)]
struct How<'a> {
    request: Option<([u8; 32], String)>,
    intent: Option<(OpId, [u8; 32])>,
    /// K195: the outputs the owner chose to pay with, and whether one
    /// marked "not to be spent" among them may be spent this once.
    chosen: Option<(Vec<[u8; 33]>, bool)>,
    /// The payment whose exact inputs this one brings back to the wallet.
    returns: Option<OpId>,
    proof_to: Option<[u8; 32]>,
    seal: Option<Sealer<'a>>,
    pricing: Option<SendPricing>,
    expected: Option<(u64, u64)>,
}

/// What happened to one publication of an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryNote {
    /// No definite answer from the relay.
    RelayUnknown,
    /// A relay acknowledged the message.
    RelayAccepted,
    /// The delivery window closed.
    Expired,
    /// The transport queue is busy; try later.
    QueueBusy,
    /// The transport queue is full.
    QueueFull,
}

/// Delivery state shown next to an operation. It says nothing about the
/// payment itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryStatus {
    /// Stored, not published yet.
    Queued,
    /// Published without a definite answer.
    WaitingRelay,
    /// A relay acknowledged the message.
    RelayAccepted,
    /// The delivery window closed.
    Expired,
    /// The transport queue is busy.
    QueueBusy,
    /// The transport queue is full.
    QueueFull,
}

/// Outcome of handing a transaction to a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broadcast {
    /// The node accepted it into its pool.
    Accepted,
    /// The node refused it.
    Rejected,
    /// No answer: it may or may not have been accepted.
    Unknown,
}

/// Audit item 4: a planted output with the commitment the next key and
/// amount would make stops the wallet with a clear error.
#[cfg(test)]
mod repeated_commitment {
    use super::*;
    use fly_paycore_store::sim::{Sim, SimDir, SimGuard};

    const GRIN: u64 = 1_000_000_000;

    fn wallet(sim: &Sim) -> Result<Core<SimDir, SimGuard, ExtKeychain>, String> {
        grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::AutomatedTesting);
        let keychain = ExtKeychain::from_seed(&[1; 32], true).map_err(|e| format!("{e:?}"))?;
        let id = Identity { network: 2, genesis: [7; 32], instance: [9; 16] };
        let mut core = Core::create(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), id, keychain, 0, 3)
            .map_err(|e| format!("{e:?}"))?;
        core.chain_advance(&Advance { height: 1, hash: [1; 32], ..Advance::default() })
            .map_err(|e| format!("{e:?}"))?;
        Ok(core)
    }

    fn plant(core: &mut Core<SimDir, SimGuard, ExtKeychain>, key_id: &Identifier, value: u64) -> Result<(), String> {
        let commit = core
            .money
            .key()
            .map_err(|e| format!("{e:?}"))?
            .commit(value, key_id, SwitchCommitmentType::Regular)
            .map_err(|e| format!("{e:?}"))?;
        let rec = state::OutputRec {
            commit: commit.0.to_vec(),
            key_id: key_id.to_bytes().to_vec(),
            value,
            coinbase: false,
            height: 1,
            pos: 1,
            bound: false,
            spent: None,
            old: false,
            returned: false,
            recalled: None,
        };
        core.st.outputs.insert(state::hex(&commit.0), rec);
        Ok(())
    }

    #[test]
    fn a_planted_match_is_refused_and_nothing_is_written() -> Result<(), String> {
        let sim = Sim::new();
        let mut core = wallet(&sim)?;
        // an invoice is on no chain yet, and its output is not made twice
        core.invoice_issue(2_000_000_000, None).map_err(|e| format!("{e:?}"))?;
        let key = core.st.drafts.values().next().ok_or("no draft")?.key_id.clone();
        assert!(core.st.key_known(&key));
        let key = Identifier::from_bytes(&key);
        assert_eq!(core.refuse_known_commitment(&key, 2_000_000_000), Err(CoreError::RepeatedCommitment));
        assert_eq!(core.refuse_known_commitment(&key, GRIN), Ok(()));

        // the same check covers a stateless key
        let stateless = KeyPath::stateless(0, 1, 2, 3).ok_or("stateless path")?.to_identifier();
        plant(&mut core, &stateless, GRIN)?;
        assert_eq!(core.refuse_known_commitment(&stateless, GRIN), Err(CoreError::RepeatedCommitment));
        assert_eq!(core.refuse_known_commitment(&stateless, 3_000_000_000), Ok(()));
        Ok(())
    }

    /// Closed for receiving, the wallet neither signs, nor writes, nor tells
    /// its address, and the same calls work once the words are written down.
    #[test]
    fn nothing_is_received_before_the_words_are_written_down() -> Result<(), String> {
        let sim = Sim::new();
        let mut core = wallet(&sim)?;
        let due = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        core.close_receiving_while(due.clone());
        let closed = || Err(CoreError::WordsFirst);
        assert_eq!(core.invoice_issue(GRIN, None).map(|_| ()), closed());
        assert_eq!(core.receive_addresses().map(|_| ()), closed());
        assert_eq!(core.request_issue(GRIN, "tgrin1").map(|_| ()), closed());
        assert_eq!(core.receive_payout(b"", 1).map(|_| ()), closed());
        assert!(core.st.drafts.is_empty());
        due.store(false, std::sync::atomic::Ordering::SeqCst);
        core.receive_addresses().map_err(|e| format!("{e:?}"))?;
        core.invoice_issue(GRIN, None).map_err(|e| format!("{e:?}"))?;
        Ok(())
    }

    /// Audit item 5: a failed generator of the key ledger reaches the caller
    /// as `CoreError::Rng`.
    #[test]
    fn a_failed_generator_is_an_rng_error() {
        assert_eq!(ledger_error(fly_paycore_keys::ledger::LedgerError::Rng), CoreError::Rng);
        let st = fly_paycore_keys::ledger::BranchState::default();
        let refused = st.fresh_branch_with(&[], |_| Err(fly_paycore_keys::ledger::LedgerError::Rng));
        assert_eq!(refused.map_err(ledger_error), Err(CoreError::Rng));
    }
}
