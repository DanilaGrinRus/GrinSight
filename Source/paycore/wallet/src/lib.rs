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

pub mod migrate;
pub mod request;
mod slates;
mod state;
pub mod trace;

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
use sha2::{Digest, Sha256};
use state::{DraftRec, Event, FoundOut, SendRec, State};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

const SESSION_ENDED: &str = "signing session ended; start a new exchange";

/// Frame kind used for every event of this layer.
pub const KIND_EVENT: u8 = 0x20;
/// Reorg depth beyond which the wallet re-anchors (specification: `R_undo`).
pub const R_UNDO: u64 = 720;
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
    /// Opaque change of the verified state V for this block, stored in the
    /// same frame (specification 5.6).
    pub v_delta: Vec<u8>,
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
    keychain: K,
    st: State,
    maturity: u64,
    signs: u64,
    /// Round-one messages commit to a fresh random nonce. Only this live
    /// session can finish them. Neither map participates in journal replay.
    send_contexts: BTreeMap<OpId, slates::SigningContext>,
    /// Arm frames written by this session whose sole context has not been used.
    deferred_arms: BTreeMap<OpId, Sealed>,
    invoice_contexts: BTreeMap<SlateId, slates::SigningContext>,
    /// Incoming messages committed during this opening, including messages trimmed from the history.
    received_in_session: BTreeMap<[u8; 32], u64>,
    timing: Timing,
    /// K196: how many of its smallest outputs a payment takes along on
    /// the owner's standing word; 0: none. In memory only.
    gather: usize,
}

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

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Create a wallet journal for `account` and open its first branch.
    /// `coinbase_maturity` is the network's value (mainnet 1440).
    pub fn create(
        dir: D,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        account: u32,
        coinbase_maturity: u64,
    ) -> Result<Self, CoreError> {
        let locked = LockedDir::acquire(dir).map_err(OpenError::from)?;
        Self::create_locked(locked, guard, root, id, keychain, account, coinbase_maturity)
    }

    /// Create a wallet under the journal lock already held by its caller.
    pub fn create_locked(
        locked: LockedDir<D>,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        account: u32,
        coinbase_maturity: u64,
    ) -> Result<Self, CoreError> {
        let store = Store::create_locked(locked, guard, root, id)?;
        let mut core = Core {
            store,
            network: id.network,
            genesis: id.genesis,
            keychain,
            st: State::new(account),
            maturity: coinbase_maturity,
            signs: 0,
            send_contexts: BTreeMap::new(),
            deferred_arms: BTreeMap::new(),
            invoice_contexts: BTreeMap::new(),
            received_in_session: BTreeMap::new(),
            timing: Timing::default(),
            gather: 0,
        };
        let branch = core.st.branch.fresh_branch().map_err(ledger_error)?;
        core.commit_sealed(Event::Init { account, branch, archive_conflict_undo: true, archive_instances: true })?;
        Ok(core)
    }

    /// Open a wallet journal and replay it.
    pub fn open(
        dir: D,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        coinbase_maturity: u64,
    ) -> Result<(Self, OpenReport), CoreError> {
        let locked = LockedDir::acquire(dir).map_err(OpenError::from)?;
        Self::open_locked(locked, guard, root, id, keychain, coinbase_maturity)
    }

    /// Replay a wallet under the journal lock already held by its caller.
    pub fn open_locked(
        locked: LockedDir<D>,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        coinbase_maturity: u64,
    ) -> Result<(Self, OpenReport), CoreError> {
        let opened = Store::open_locked(locked, guard, root, id)?;
        let st = replay(opened.snapshot.as_deref().map(Vec::as_slice), &opened.frames)?;
        let mut core = Core {
            store: opened.store,
            network: id.network,
            genesis: id.genesis,
            keychain,
            st,
            maturity: coinbase_maturity,
            signs: 0,
            send_contexts: BTreeMap::new(),
            deferred_arms: BTreeMap::new(),
            invoice_contexts: BTreeMap::new(),
            received_in_session: BTreeMap::new(),
            timing: Timing::default(),
            gather: 0,
        };
        let recovered = opened.guard.recovery_required();
        if recovered {
            let seen = core.st.branches_on_chain();
            let branch = core.st.branch.fresh_branch_avoiding(&seen).map_err(ledger_error)?;
            let ev = Event::Recovery { branch };
            let body = ev.encode()?;
            core.store.commit_recovery(&body)?;
            core.st.apply(&ev)?;
        } else if core.st.branch.current().is_none() {
            // creation did not get as far as its first frame
            let branch = core.st.branch.fresh_branch().map_err(ledger_error)?;
            let account = core.st.account;
            core.commit_sealed(Event::Init { account, branch, archive_conflict_undo: true, archive_instances: true })?;
        }
        if core.st.legacy_chain_evidence && core.st.old.is_some() && core.st.tip.is_some() {
            core.commit_plain(Event::ResetLegacyChainEvidence)?;
        }
        if !core.st.archive_conflict_undo {
            core.commit_plain(Event::EnableArchiveConflictUndo)?;
        }
        if !core.st.archive_instances {
            core.commit_plain(Event::EnableArchiveInstances)?;
        }
        if core.st.has_unfinished_session() {
            core.commit_sealed(Event::SigningSessionEnded)?;
        }
        Ok((
            core,
            OpenReport {
                guard: opened.guard,
                recovered,
            },
        ))
    }

    /// Golden journal (step 0 of the move to `m/0/0/n`): the state a journal
    /// replays to, encoded, with nothing written by the wallet. Unlike
    /// [`Core::open`] it commits no frame of its own (no recovery, no end of
    /// a signing session), so the bytes depend on the files alone. A later
    /// version must turn a journal written by 0.5.2B into the same bytes.
    #[doc(hidden)]
    pub fn replay_state(dir: D, guard: G, root: &RootKey, id: Identity) -> Result<Vec<u8>, CoreError> {
        let opened = Store::open(dir, guard, root, id)?;
        replay(opened.snapshot.as_deref().map(Vec::as_slice), &opened.frames)?.encode()
    }

    /// Golden journal: the state of this open wallet, encoded as a snapshot
    /// would be. For tests only; it holds the transport identity's secret.
    #[doc(hidden)]
    pub fn state_bytes(&self) -> Result<Vec<u8>, CoreError> {
        self.st.encode()
    }

    /// Commit an event that unlocks a disclosure, then apply it.
    fn commit_sealed(&mut self, ev: Event) -> Result<Sealed, CoreError> {
        // reject before writing anything the state machine would not accept
        self.st.clone_check(&ev)?;
        let body = ev.encode()?;
        let sealed = self.store.commit_sealed(KIND_EVENT, &body)?;
        self.st.apply(&ev)?;
        Ok(sealed)
    }

    /// K7: the path the next output key gets, with the `(branch, index)` its
    /// record carries, checked against the issuing rules of the key ledger.
    ///
    /// Once the counter of the standard paths is known, the next `m/a/0/n`,
    /// recorded as branch [`state::STANDARD_BRANCH`] (0, never drawn): the
    /// keys grin-wallet uses, so its scan finds them. While it is not known (a
    /// journal of an earlier version, a restore whose search is not over), the
    /// next index of the random branch, as before. A known but used-up counter
    /// is a refusal, never a fallback.
    fn next_key_path(&self) -> Result<(u32, u32, KeyPath), CoreError> {
        let account = self.st.account;
        let (branch, index, path) = if self.st.branch.legacy_next().is_some() {
            let index = self
                .st
                .branch
                .peek_legacy()
                .ok_or(CoreError::Refused("the standard keys m/0/0/n are used up"))?;
            (state::STANDARD_BRANCH, index, KeyPath::Legacy { account, index })
        } else {
            let (branch, index) = self.st.branch.peek().ok_or(CoreError::Refused("branch exhausted"))?;
            (branch, index, KeyPath::Branch { account, branch, index })
        };
        self.st
            .branch
            .check_issue(account, &path)
            .map_err(|_| CoreError::Refused("this key path may not be handed out"))?;
        Ok((branch, index, path))
    }

    /// Make the counter of the standard keys `m/0/0/n` known, or move it up:
    /// new outputs take `m/0/0/next` and on from now on. Refused while the
    /// search for old outputs is not over: until then the wallet does not
    /// know which of these keys were handed out before. A lower value than the
    /// counter has changes nothing.
    pub fn standard_keys_from(&mut self, next: u32) -> Result<(), CoreError> {
        if self.st.old_search_running() {
            return Err(CoreError::Refused("the search for old outputs is not over"));
        }
        if next > fly_paycore_keys::ledger::LEGACY_RESERVED {
            return Err(CoreError::Refused("the standard keys m/0/0/n end at 65535"));
        }
        self.commit_sealed(Event::LegacyCounter { next }).map(|_| ())
    }

    /// Audit item 4: the same key and the same amount make the same
    /// commitment, and a repeated commitment is a replay hazard. Before a key
    /// path is used for an output the wallet computes that output and refuses
    /// when it is already one of the wallet's outputs. Those are every output
    /// of this seed found in verified blocks and by the search for old
    /// outputs, so a match on the chain is caught as soon as the wallet has
    /// seen it. The refusal is an error, never a silent repeat.
    fn refuse_known_commitment(&self, key_id: &Identifier, amount: u64) -> Result<(), CoreError> {
        let commit = self
            .keychain
            .commit(amount, key_id, SwitchCommitmentType::Regular)
            .map_err(|_| CoreError::Build)?;
        if self.st.outputs.contains_key(&state::hex(&commit.0)) {
            return Err(CoreError::RepeatedCommitment);
        }
        Ok(())
    }

    /// Commit an event that unlocks nothing, then apply it.
    fn commit_plain(&mut self, ev: Event) -> Result<(), CoreError> {
        let began = std::time::Instant::now();
        self.st.clone_check(&ev)?;
        let checked = std::time::Instant::now();
        let body = ev.encode()?;
        self.store.commit(KIND_EVENT, &body)?;
        let written = std::time::Instant::now();
        self.st.apply(&ev)?;
        let t = &mut self.timing;
        t.check = t.check.saturating_add(checked.saturating_duration_since(began));
        t.write = t.write.saturating_add(written.saturating_duration_since(checked));
        t.apply = t.apply.saturating_add(written.elapsed());
        t.events = t.events.saturating_add(1);
        Ok(())
    }

    /// Where the time of following the chain went; see [`Timing`].
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// Frames written since the last fold of the journal (5.5).
    pub fn journal_frames(&self) -> u64 {
        self.store.frames_in_generation()
    }

    /// Fold the journal into a snapshot. `v_snapshot` is the caller's opaque
    /// snapshot of the verified state V at the current tip; with it, the
    /// per-block changes of V kept so far are dropped. It is written in the
    /// same atomic step as the wallet state.
    pub fn checkpoint(&mut self, v_snapshot: Option<Vec<u8>>) -> Result<(), CoreError> {
        let mut next = self.st.clone();
        if let Some(v) = v_snapshot {
            let tip = next
                .tip
                .as_ref()
                .map(|t| t.0)
                .ok_or(CoreError::Refused("chain state unknown"))?;
            next.v_base = Some((tip, v));
            next.v_deltas.clear();
        }
        let snap = Zeroizing::new(next.encode()?);
        self.store.checkpoint(&snap)?;
        self.st = next;
        Ok(())
    }

    /// The stored snapshot of V (with its height) and the per-block changes
    /// recorded after it, oldest first.
    #[allow(clippy::type_complexity)]
    pub fn v_state(&self) -> (Option<(u64, &[u8])>, Vec<(u64, &[u8])>) {
        (
            self.st.v_base.as_ref().map(|(h, v)| (*h, v.as_slice())),
            self.st
                .v_deltas
                .iter()
                .map(|(h, d)| (*h, d.as_slice()))
                .collect(),
        )
    }

    fn account_id(&self) -> Identifier {
        ExtKeychain::derive_key_id(2, self.st.account, 0, 0, 0)
    }

    /// The x-only public key of a transport secret, if the secret is usable.
    fn transport_public(&self, secret: &[u8; 32]) -> Result<[u8; 32], CoreError> {
        use grin_util::secp::key::{PublicKey, SecretKey};
        let bad = CoreError::BadSlate("not a usable key");
        let secp = self.keychain.secp();
        let sk = SecretKey::from_slice(secp, secret).map_err(|_| CoreError::BadSlate("not a usable key"))?;
        let pk = PublicKey::from_secret_key(secp, &sk).map_err(|_| CoreError::BadSlate("not a usable key"))?;
        let bytes = pk.serialize_vec(secp, true);
        let x = bytes.get(1..33).ok_or(bad)?;
        <[u8; 32]>::try_from(x).map_err(|_| CoreError::BadSlate("not a usable key"))
    }

    /// Whether 32 bytes are the x-only form of a point on the curve.
    fn transport_key_valid(&self, key: &[u8; 32]) -> bool {
        let mut full = [2u8; 33];
        if let Some(tail) = full.get_mut(1..) {
            tail.copy_from_slice(key);
        }
        grin_util::secp::key::PublicKey::from_slice(self.keychain.secp(), &full).is_ok()
    }

    fn identity_set(&mut self, secret: &[u8; 32], imported: bool, replace: bool) -> Result<[u8; 32], CoreError> {
        let public = self.transport_public(secret)?;
        if self.st.identity.is_some() && !replace {
            return Err(CoreError::Refused("the wallet already has a transport identity"));
        }
        self.commit_plain(Event::IdentitySet {
            secret: state::Secret(secret.to_vec()),
            public: public.to_vec(),
            imported,
        })?;
        Ok(public)
    }

    /// Make a new transport identity: a random key that has nothing to do
    /// with the wallet seed. The seed cannot bring it back; its backup is
    /// [`Core::identity_secret`]. With `replace`, an existing identity is
    /// retired (its public key is remembered); without, it is an error to
    /// have one already. Refused while a delivered payment waits for its
    /// reply.
    pub fn identity_create(&mut self, replace: bool) -> Result<[u8; 32], CoreError> {
        let mut secret = Zeroizing::new([0u8; 32]);
        // a random 32-byte string is a valid key except with negligible odds
        for _ in 0..8 {
            getrandom::getrandom(secret.as_mut()).map_err(|_| CoreError::Rng)?;
            if self.transport_public(&secret).is_ok() {
                return self.identity_set(&secret, false, replace);
            }
        }
        Err(CoreError::Rng)
    }

    /// Take a transport identity the user brought (a backup, or one used in
    /// another wallet). Same rules as [`Core::identity_create`].
    pub fn identity_import(&mut self, secret: &[u8; 32], replace: bool) -> Result<[u8; 32], CoreError> {
        self.identity_set(secret, true, replace)
    }

    /// The transport identity, without its secret.
    pub fn identity(&self) -> Option<TransportIdentity> {
        let i = self.st.identity.as_ref()?;
        Some(TransportIdentity {
            public: <[u8; 32]>::try_from(i.public.as_slice()).ok()?,
            imported: i.imported,
            previous: i
                .previous
                .iter()
                .filter_map(|p| <[u8; 32]>::try_from(p.as_slice()).ok())
                .collect(),
        })
    }

    /// The secret of the transport identity: for the transport process, and
    /// for the user's backup. Whoever has it can read and send messages as
    /// this wallet; it moves no money.
    pub fn identity_secret(&self) -> Option<Zeroizing<[u8; 32]>> {
        let i = self.st.identity.as_ref()?;
        <[u8; 32]>::try_from(i.secret.0.as_slice()).ok().map(Zeroizing::new)
    }

    /// Key under which the transport keeps its own files. Follows the
    /// identity: a new identity cannot read what the old one stored.
    pub fn transport_store_key(&self) -> Option<Zeroizing<[u8; 32]>> {
        use sha2::{Digest, Sha256};
        let secret = self.identity_secret()?;
        let mut h = Sha256::new();
        h.update(b"GrinSight Fly transport store key v1");
        h.update(secret.as_ref());
        Some(Zeroizing::new(h.finalize().into()))
    }

    /// Add a Nostr contact or change its name and address.
    pub fn contact_set(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>) -> Result<(), CoreError> {
        if !self.transport_key_valid(&key) {
            return Err(CoreError::Refused("contact is not usable"));
        }
        self.write_contact(key, name, address, None)
    }

    /// Save a Glaux invitation authenticated for this Ed25519 key by the transport.
    /// An invitation without a Slatepack address preserves the existing address on refresh.
    pub fn contact_set_glaux(
        &mut self,
        key: [u8; 32],
        name: &str,
        invite: &str,
        address: Option<[u8; 32]>,
    ) -> Result<(), CoreError> {
        if !usable_glaux_invite(invite) {
            return Err(CoreError::Refused("contact is not usable"));
        }
        let address = match address {
            Some(a) => Some(a),
            None => self.st.contacts.get(&state::hex(&key)).and_then(|c| c.address.as_deref())
                .map(<[u8; 32]>::try_from).transpose().map_err(|_| CoreError::Corrupt)?,
        };
        self.write_contact(key, name, address, Some(invite.to_owned()))
    }

    /// Edit an existing Glaux contact's local details, preserving the invitation.
    pub fn contact_edit_glaux(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>) -> Result<(), CoreError> {
        let contact = self.st.contacts.get(&state::hex(&key)).ok_or(CoreError::NotFound)?;
        let invite = contact.glaux_invite.clone().ok_or(CoreError::Refused("contact uses another transport"))?;
        self.write_contact(key, name, address, Some(invite))
    }

    fn write_contact(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>, glaux_invite: Option<String>) -> Result<(), CoreError> {
        if let Some(a) = &address {
            if ed25519_dalek::VerifyingKey::from_bytes(a).is_err() {
                return Err(CoreError::Refused("contact is not usable"));
            }
        }
        self.commit_plain(Event::ContactSet {
            key: key.to_vec(),
            name: name.to_string(),
            address: address.map(|a| a.to_vec()),
            glaux_invite,
        })
    }

    /// Full digest of the two Nostr public keys and their Grin receive
    /// addresses, used to bind a contact comparison to saved details.
    /// The digest is public and does not record the owner's trust mark.
    pub fn contact_phrase_binding(&self, key: &[u8; 32]) -> Result<[u8; 32], CoreError> {
        use sha2::Digest;
        let own = self.st.identity.as_ref().ok_or(CoreError::Refused("the wallet has no transport identity"))?;
        let c = self.st.contacts.get(&state::hex(key)).ok_or(CoreError::NotFound)?;
        if c.glaux_invite.is_some() {
            return Err(CoreError::Refused("the contact check code requires a Nostr contact"));
        }
        let theirs = c.address.as_ref().ok_or(CoreError::Refused("the contact has no address to check"))?;
        let mine = self.receive_address()?;
        // each side: its message key, then its address; the two sides in
        // one order whoever computes, so that both get the same words
        let mut sides = [[own.public.as_slice(), mine.as_slice()].concat(), [c.key.as_slice(), theirs.as_slice()].concat()];
        sides.sort();
        let mut hash = sha2::Sha256::new();
        hash.update(b"GrinSight contact check v1");
        for side in &sides {
            hash.update(side);
        }
        Ok(hash.finalize().into())
    }

    /// K199: the six words agree when each wallet has the other's message
    /// key and address right. They come from public keys. The owner can
    /// compare them over a channel of their own before marking a contact.
    pub fn contact_code(&self, key: &[u8; 32]) -> Result<Vec<String>, CoreError> {
        let digest = self.contact_phrase_binding(key)?;
        // six words of eleven bits each, from the first 66 bits
        let mut bits = digest.iter().flat_map(|byte| (0..8u32).rev().map(move |bit| (byte >> bit) & 1));
        let mut words = Vec::with_capacity(CHECK_WORDS);
        for _ in 0..CHECK_WORDS {
            let mut index = 0usize;
            for _ in 0..11 {
                index = (index << 1) | usize::from(bits.next().ok_or(CoreError::Build)?);
            }
            words.push(grin_keychain::mnemonic::WORDS.get(index).ok_or(CoreError::Build)?.clone());
        }
        Ok(words)
    }

    /// K199: set or take off the owner's mark that the check code of a
    /// contact was compared and was the same. Durable. It is taken off by
    /// the wallet itself when the contact's address is changed.
    pub fn contact_check(&mut self, key: &[u8; 32], on: bool) -> Result<(), CoreError> {
        let now = self.st.contacts.get(&state::hex(key)).ok_or(CoreError::NotFound)?.checked;
        if now == on {
            return Ok(());
        }
        // 0.5.2B-ref: under the tail guard, so that an older copy of the journal
        // cannot bring an unchecked contact back as checked, or take the mark off.
        self.commit_sealed(Event::ContactChecked { key: key.to_vec(), on }).map(|_| ())
    }

    /// Remove a contact. Refused while a payment delivered to it waits for
    /// its reply.
    pub fn contact_remove(&mut self, key: &[u8; 32]) -> Result<(), CoreError> {
        self.commit_plain(Event::ContactRemoved { key: key.to_vec() })?;
        self.received_in_session.remove(key);
        Ok(())
    }

    /// Whether the transport key still belongs to a saved contact.
    pub fn has_contact(&self, key: &[u8; 32]) -> bool {
        self.st.contacts.contains_key(&state::hex(key))
    }

    /// The contacts, by name.
    pub fn contacts(&self) -> Vec<Contact> {
        let mut out: Vec<Contact> = self
            .st
            .contacts
            .values()
            .filter_map(|c| {
                Some(Contact {
                    key: <[u8; 32]>::try_from(c.key.as_slice()).ok()?,
                    name: c.name.clone(),
                    glaux_invite: c.glaux_invite.clone(),
                    address: match &c.address {
                        None => None,
                        Some(a) => Some(<[u8; 32]>::try_from(a.as_slice()).ok()?),
                    },
                    checked: c.checked,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.key.cmp(&b.key)));
        out
    }

    /// Send a text message to a contact (K121): the text is sealed for the
    /// contact without the network and written to the journal with its
    /// envelope in one frame; the delivery round publishes it. Returns the
    /// message id. `at` is the sender's clock, for showing only.
    pub fn message_send(
        &mut self,
        to: [u8; 32],
        text: &str,
        at: u64,
        seal: &mut dyn FnMut(&str) -> Result<Envelope, String>,
    ) -> Result<[u8; 32], CoreError> {
        self.st.outbound_contact(&to, "not a contact")?;
        if text.is_empty() || text.len() > MAX_MESSAGE_LEN {
            return Err(CoreError::Refused("message is not usable"));
        }
        let waiting = self
            .st
            .conversations
            .0
            .get(&state::hex(&to))
            .map_or(0, |list| list.iter().filter(|m| m.waiting()).count());
        if waiting >= MAX_WAITING_MESSAGES {
            return Err(CoreError::Refused("too many messages are waiting for this contact"));
        }
        let wire = format!("{MESSAGE_PREFIX}{text}");
        let envelope = seal(&wire).map_err(|_| CoreError::Refused("the transport cannot seal now"))?;
        self.commit_plain(Event::MessageOut {
            id: envelope.event_id.to_vec(),
            to: to.to_vec(),
            at,
            text: text.to_string(),
            envelope: envelope.bytes,
            expires_at: envelope.expires_at,
        })?;
        Ok(envelope.event_id)
    }

    /// Keep a text message that came from a contact (K120). `text` is the
    /// message without [`MESSAGE_PREFIX`]. `Ok(false)`: it is kept already
    /// (the transport offered it again). Written before the transport may
    /// forget it.
    pub fn message_received(&mut self, from: [u8; 32], id: [u8; 32], text: &str, at: u64) -> Result<bool, CoreError> {
        match self.commit_plain(Event::MessageIn {
            id: id.to_vec(),
            from: from.to_vec(),
            at,
            text: text.to_string(),
        }) {
            Ok(()) => {
                let count = self.received_in_session.entry(from).or_default();
                *count = count.saturating_add(1);
                Ok(true)
            }
            Err(CoreError::Conflict) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 0.5.2: keep a message of an earlier conversation, brought back from the
    /// owner's contact book. `Ok(false)`: a message with this id is kept
    /// already. It is never sent and never counted as received now.
    pub fn message_archive(&mut self, with: [u8; 32], id: [u8; 32], out: bool, text: &str, at: u64) -> Result<bool, CoreError> {
        match self.commit_plain(Event::MessageArchived { with: with.to_vec(), id: id.to_vec(), out, at, text: text.to_string() }) {
            Ok(()) => Ok(true),
            Err(CoreError::Conflict) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 0.5.2: forget the conversation with a contact on this device. Messages
    /// still waiting for a relay go with it and are not sent.
    pub fn conversation_clear(&mut self, key: [u8; 32]) -> Result<(), CoreError> {
        self.commit_plain(Event::ConversationCleared { key: key.to_vec() })?;
        self.received_in_session.remove(&key);
        Ok(())
    }

    /// Outgoing messages whose envelope still waits for a relay.
    pub fn message_pending(&self) -> Vec<[u8; 32]> {
        self.st
            .conversations
            .0
            .values()
            .flatten()
            .filter(|m| m.out && m.state == 0 && m.envelope.is_some())
            .filter_map(|m| <[u8; 32]>::try_from(m.id.as_slice()).ok())
            .collect()
    }

    /// The stored envelope of an outgoing message, to publish byte for byte.
    pub fn message_envelope(&self, id: &[u8; 32]) -> Option<Envelope> {
        let (_, m) = self.st.conversations.find(id)?;
        Some(Envelope {
            event_id: *id,
            bytes: m.envelope.clone()?,
            expires_at: m.expires_at,
        })
    }

    /// A relay accepted the message (`accepted`), or its window closed.
    /// Written once; the envelope is dropped.
    pub fn message_note(&mut self, id: &[u8; 32], accepted: bool) -> Result<(), CoreError> {
        self.commit_plain(Event::MessageNote {
            id: id.to_vec(),
            what: if accepted { 1 } else { 2 },
        })
    }

    /// The conversation with a contact, oldest first.
    pub fn messages(&self, with: &[u8; 32]) -> Vec<Message> {
        self.st
            .conversations
            .0
            .get(&state::hex(with))
            .map(|list| {
                list.iter()
                    .filter_map(|m| {
                        Some(Message {
                            id: <[u8; 32]>::try_from(m.id.as_slice()).ok()?,
                            out: m.out,
                            at: m.at,
                            text: m.text.clone(),
                            state: match (m.out, m.state) {
                                (_, state::ARCHIVED) => MessageState::Archived,
                                (false, _) => MessageState::Received,
                                (true, 1) => MessageState::RelayAccepted,
                                (true, 2) => MessageState::Expired,
                                (true, _) => MessageState::Waiting,
                            },
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// For each contact with a conversation: how many messages and the newest one's time and direction.
    pub fn conversations(&self) -> Vec<([u8; 32], usize, u64, bool)> {
        self.st
            .conversations
            .0
            .iter()
            .filter_map(|(k, list)| {
                let key = <[u8; 32]>::try_from(self.st.contacts.get(k)?.key.as_slice()).ok()?;
                let last = list.last()?;
                Some((key, list.len(), last.at, last.out))
            })
            .collect()
    }

    /// Incoming messages committed since opening, regardless of history trimming.
    pub fn received_in_session(&self, contact: &[u8; 32]) -> u64 {
        self.received_in_session.get(contact).copied().unwrap_or_default()
    }

    /// The secret behind the receive address. Lives only for one call.
    fn address_secret(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, CoreError> {
        let sec = grin_wallet_libwallet::address::address_from_derivation_path(
            &self.keychain,
            &self.account_id(),
            0,
        )
        .map_err(|_| CoreError::Build)?;
        Ok(zeroize::Zeroizing::new(sec.0))
    }

    /// Secret key of the receive address, for the one process that runs the
    /// onion service of that address: Tor announces a service only with
    /// the key that names it. Whoever holds it can also read Slatepack text
    /// encrypted for the address and sign as the address in a payment
    /// proof; it cannot spend. The host passes it to that process and
    /// nowhere else.
    pub fn address_secret_for_onion(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, CoreError> {
        self.address_secret()
    }

    /// Slatepack text as slate JSON. Plain packs and packs encrypted for
    /// this wallet's address are read; anything else is refused. Signs
    /// nothing and writes nothing.
    pub fn slatepack_decode(&self, text: &str) -> Result<Vec<u8>, CoreError> {
        if text.len() > MAX_SLATEPACK_LEN.saturating_mul(2) {
            return Err(CoreError::BadSlate("too large"));
        }
        let secret = self.address_secret()?;
        let key = ed25519_dalek::SigningKey::from_bytes(&secret);
        slates::slatepack_decode(text, Some(&key))
    }

    /// Slate JSON as Slatepack text encrypted for `address`, naming this
    /// wallet's address as the sender.
    pub fn slatepack_encode_for(
        &self,
        slate: &[u8],
        address: [u8; 32],
    ) -> Result<String, CoreError> {
        slates::slatepack_encode(slate, Some(self.receive_address()?), Some(address))
    }

    /// Public key of the account's receive address (index 0), as used in
    /// Slatepack addresses and payment proofs.
    pub fn receive_address(&self) -> Result<[u8; 32], CoreError> {
        let sec = grin_wallet_libwallet::address::address_from_derivation_path(
            &self.keychain,
            &self.account_id(),
            0,
        )
        .map_err(|_| CoreError::Build)?;
        Ok(ed25519_dalek::SigningKey::from_bytes(&sec.0)
            .verifying_key()
            .to_bytes())
    }

    /// Number of signatures made by this process (for tests of invariant K1).
    pub fn signatures_made(&self) -> u64 {
        self.signs
    }

    /// Journal tail (for tests of invariant K8).
    pub fn journal_tail(&self) -> fly_paycore_store::GuardValue {
        self.store.tail()
    }

    /// Whether this wallet opened more key branches than the risk budget
    /// (`BRANCH_BUDGET`, 100) allows; the window warns the owner.
    pub fn branch_budget_exceeded(&self) -> bool {
        self.st.branch.budget_exceeded()
    }

    /// Branch state of the key ledger.
    pub fn branches(&self) -> &BranchState {
        &self.st.branch
    }

    /// Current tip height known to the wallet.
    pub fn tip_height(&self) -> Option<u64> {
        self.st.tip.as_ref().map(|t| t.0)
    }

    /// The block the wallet stands at: height and header hash.
    pub fn tip(&self) -> Option<(u64, [u8; 32])> {
        let (height, hash) = self.st.tip.as_ref()?;
        Some((*height, <[u8; 32]>::try_from(hash.as_slice()).ok()?))
    }

    // ----- chain facts ---------------------------------------------------

    fn rewind_outputs(&self, outputs: &[(Commitment, RangeProof, u64, bool)], birth: Option<u64>) -> Result<Vec<FoundOut>, CoreError> {
        if outputs.is_empty() {
            return Ok(Vec::new());
        }
        let scanner = scan::OutputRewinder::new(&self.keychain, birth.map(|h| (self.network, h)));
        let scan_slice = |slice: &[(Commitment, RangeProof, u64, bool)]| -> Result<Vec<FoundOut>, CoreError> {
            let mut found = Vec::new();
            for (commit, proof, pos, coinbase) in slice {
                if let Some(f) = scanner.rewind(*commit, *proof).map_err(|_| CoreError::Build)? {
                    found.push(FoundOut {
                        commit: commit.0.to_vec(),
                        key_id: f.key_id.to_bytes().to_vec(),
                        value: f.amount,
                        coinbase: *coinbase,
                        pos: *pos,
                    });
                }
            }
            Ok(found)
        };
        // An archive does not authenticate individual creation heights. Try both
        // proof formats, sharing the read-only scanner and retaining PMMR order.
        #[cfg(not(target_family = "wasm"))]
        if birth.is_none() && outputs.len() >= 128 {
            let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
            let workers = cpus.min(4).min(outputs.len() / 64);
            if workers > 1 {
                return std::thread::scope(|scope| {
                    let mut chunks = outputs.chunks(outputs.len().div_ceil(workers));
                    let first = chunks.next().unwrap_or_default();
                    let jobs: Vec<_> = chunks.map(|chunk| {
                        let scan = &scan_slice;
                        let job = std::thread::Builder::new().spawn_scoped(scope, move || scan(chunk));
                        (chunk, job)
                    }).collect();
                    let mut found = scan_slice(first)?;
                    for (chunk, job) in jobs {
                        found.extend(match job {
                            Ok(worker) => worker.join().map_err(|_| CoreError::Build)??,
                            Err(_) => scan_slice(chunk)?,
                        });
                    }
                    Ok(found)
                });
            }
        }
        scan_slice(outputs)
    }

    /// Apply one verified block. Own outputs are found by rewinding every
    /// range proof with the wallet seed.
    pub fn chain_advance(&mut self, a: &Advance) -> Result<(), CoreError> {
        let began = std::time::Instant::now();
        let found = self.rewind_outputs(&a.outputs, Some(a.height))?;
        self.timing.keys = self.timing.keys.saturating_add(began.elapsed());
        self.commit_plain(Event::Advance {
            height: a.height,
            hash: a.hash.to_vec(),
            found,
            spent: a.inputs.iter().map(|c| c.0.to_vec()).collect(),
            kernels: a.kernels.iter().map(|c| c.0.to_vec()).collect(),
            v_delta: a.v_delta.clone(),
        })?;
        self.after_outputs_found()
    }

    /// K7 across copies of one seed. Two devices restored from the same words,
    /// or an earlier install, draw their branches at random and may (with
    /// probability about 2^-31 per pair) meet on one. When a verified output
    /// shows an index of the current branch that this journal has not handed
    /// out, the wallet moves to a new random branch that no output found on
    /// the chain uses, before it hands out another path.
    /// What the wallet rechecks whenever outputs of its seed were found:
    /// open drafts whose key is already used, then the current branch.
    fn after_outputs_found(&mut self) -> Result<(), CoreError> {
        for slate_id in self.st.drafts_with_reused_key() {
            self.commit_plain(Event::DraftKeyReused { slate_id })?;
            self.invoice_contexts.remove(&slate_id);
        }
        self.leave_a_branch_used_elsewhere()?;
        self.pass_standard_keys_used_elsewhere()
    }

    /// The same words handed out standard keys elsewhere (grin-wallet, another
    /// device): the counter goes past the highest found, with the margin, as
    /// after a search.
    fn pass_standard_keys_used_elsewhere(&mut self) -> Result<(), CoreError> {
        let Some(highest) = self.st.standard_index_used_elsewhere() else {
            return Ok(());
        };
        let next = fly_paycore_keys::ledger::legacy_after_search(Some(highest));
        self.commit_sealed(Event::LegacyCounter { next })?;
        Ok(())
    }

    /// Whether new outputs take the standard keys `m/0/0/n` now. Until
    /// then (a restore or a wallet of 0.5.2B before the chain is followed to
    /// the top and the search is over) they come from a branch, and moving
    /// outputs onto the standard keys has to wait.
    pub fn standard_keys_ready(&self) -> bool {
        self.st.branch.legacy_next().is_some()
    }

    /// Make the counter of standard keys known once the wallet knows what
    /// its words were given before: it has a tip, the caller has followed
    /// the chain up to the top, and no search for old outputs is under way.
    /// The counter then starts past the highest standard key of the seed seen
    /// so far, spent or not, with the margin for keys handed out before for
    /// payments not yet in a block. `true` if it was set now. A wallet made
    /// from new words is given its counter at creation instead
    /// ([`Core::standard_keys_from`] with 0).
    pub fn standard_keys_settle(&mut self) -> Result<bool, CoreError> {
        if self.st.branch.legacy_next().is_some() || self.st.old_search_running() || self.st.tip.is_none() {
            return Ok(false);
        }
        let next = fly_paycore_keys::ledger::legacy_after_search(self.st.highest_standard_index());
        self.commit_sealed(Event::LegacyCounter { next })?;
        Ok(true)
    }

    /// Whether the key of this draft turned out to be used by an output
    /// already on the chain; the draft was cancelled if it still could be.
    pub fn incoming_key_reused(&self, slate_id: &SlateId) -> bool {
        self.st.drafts.get(&state::hex(slate_id)).is_some_and(|d| d.key_reused)
    }

    /// Whether the search for old outputs is still under way: paths handed
    /// out now are checked again when it finds outputs.
    pub fn old_search_running(&self) -> bool {
        self.st.old_search_running()
    }

    fn leave_a_branch_used_elsewhere(&mut self) -> Result<(), CoreError> {
        if !self.st.current_branch_used_elsewhere() {
            return Ok(());
        }
        let seen = self.st.branches_on_chain();
        let branch = self.st.branch.fresh_branch_avoiding(&seen).map_err(ledger_error)?;
        self.commit_sealed(Event::BranchMove { branch })?;
        Ok(())
    }

    /// Undo every block above `height` (a reorg of at most [`R_UNDO`] blocks).
    pub fn chain_rollback(&mut self, height: u64) -> Result<(), CoreError> {
        self.commit_plain(Event::Rollback { height })
    }

    /// Lowest height reachable by the current undo journal and state snapshot.
    pub fn rollback_floor(&self) -> Option<u64> {
        self.st.rollback_floor()
    }

    /// Start over from a new anchor after a reorg deeper than [`R_UNDO`] or a
    /// gap in the verified bodies. Automatic binding of records made before
    /// `height` is no longer possible.
    ///
    /// With no proof that the old position is on this chain, restart
    /// the complete search. Local signatures and input reservations survive.
    pub fn chain_reanchor(&mut self, height: u64, hash: [u8; 32]) -> Result<(), CoreError> {
        self.commit_plain(Event::Reanchor {
            height, hash: hash.to_vec(), since: None, extends: Some(false),
        })
    }

    /// Re-anchor after the chain layer proved the previous wallet (height,
    /// hash) is an ancestor of this strictly newer archive header.
    pub fn chain_reanchor_extending(&mut self, height: u64, hash: [u8; 32]) -> Result<(), CoreError> {
        if !self.st.tip.as_ref().is_some_and(|(old, _)| *old < height) {
            return Err(CoreError::Refused("archive does not extend the previous position"));
        }
        self.commit_plain(Event::Reanchor {
            height, hash: hash.to_vec(), since: self.st.known_up_to(), extends: Some(true),
        })
    }

    // ----- old outputs --------------------------------------------------

    /// Start the search for outputs older than the wallet's blocks, from
    /// the first piece: for a wallet made from an existing seed, and
    /// whenever the user asks.
    pub fn old_search_start(&mut self) -> Result<(), CoreError> {
        self.commit_plain(Event::OldSearch {})
    }

    /// Where the search stands; `None` if none was ever asked for.
    pub fn old_search(&self) -> Option<OldProgress> {
        self.st.old.as_ref().map(|s| OldProgress {
            next: s.next,
            pieces: s.pieces,
            found: s.found,
            gone: s.gone,
            since: s.since.as_ref().and_then(|(height, hash)| Some((*height, <[u8; 32]>::try_from(hash.as_slice()).ok()?))),
        })
    }

    /// A bare lookup can only reuse ownership and output features at the same leaf.
    pub fn archive_position_changed(&self, commit: &[u8; 33], pos: u64) -> bool {
        self.st.known_output(commit).is_some_and(|known| known.pos != pos)
    }

    /// Take one piece of the old outputs. Own outputs are found by
    /// rewinding every range proof with the wallet seed. Returns how many
    /// of the outputs in the piece are the wallet's.
    ///
    /// In a piece without range proofs nothing can be found that way: the
    /// wallet looks its known outputs up in it. Such a piece is refused
    /// by a search for everything - it would read as "nothing of mine
    /// here" where nothing was looked for.
    pub fn old_apply(&mut self, p: &OldPiece) -> Result<usize, CoreError> {
        let began = std::time::Instant::now();
        let mut found = Vec::new();
        if let Some(bare) = &p.bare {
            if !p.outputs.is_empty() {
                return Err(CoreError::Refused("a piece without range proofs that has some"));
            }
            if !self.st.old.as_ref().is_some_and(|search| search.since.is_some()) {
                return Err(CoreError::Refused("a piece without range proofs in a search for everything"));
            }
            for (commit, pos) in bare {
                if let Some(known) = self.st.known_output(commit) {
                    if self.st.archive_instances && known.pos != *pos {
                        return Err(CoreError::Refused("a moved archive output needs its range proof"));
                    }
                    found.push(FoundOut {
                        commit: commit.to_vec(),
                        key_id: known.key_id.clone(),
                        value: known.value,
                        coinbase: known.coinbase,
                        pos: *pos,
                    });
                }
            }
        }
        // The anchor height is not the creation height of its individual live outputs.
        found.extend(self.rewind_outputs(&p.outputs, None)?);
        let own = found.len();
        self.timing.keys = self.timing.keys.saturating_add(began.elapsed());
        self.commit_plain(Event::Old {
            piece: p.piece,
            last: p.last,
            pieces: p.pieces,
            before: p.before,
            at_height: p.at.0,
            at_hash: p.at.1.to_vec(),
            found,
        })?;
        self.after_outputs_found()?;
        Ok(own)
    }

    /// Balance by category.
    pub fn balance(&self) -> Balance {
        self.st.balance(self.maturity)
    }

    // ----- sending -------------------------------------------------------

    /// Reserve inputs, build S1 and make both durable. `replaces` names a
    /// contested operation this payment repeats; the new transaction then
    /// spends one of its inputs so that at most one of the two can execute.
    /// While a contested operation exists, an unrelated send needs
    /// `not_a_repeat = true` (the user's explicit confirmation).
    pub fn send_prepare(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        replaces: Option<OpId>,
        not_a_repeat: bool,
    ) -> Result<Prepared, CoreError> {
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                replaces,
                not_a_repeat,
                ..How::default()
            },
        )
    }

    /// K195: like [`Core::send_prepare`] for a new payment, paid with
    /// exactly the outputs the owner chose - by hand, or to the contact
    /// `to` when `seal` is given, with a payment proof asked of
    /// `proof_to` if one is named. `spend_kept`: the owner's separate word
    /// that an output marked "not to be spent" among them is spent this once.
    pub fn send_prepare_chosen(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        chosen: Vec<[u8; 33]>,
        spend_kept: bool,
        proof_to: Option<[u8; 32]>,
        delivery: Option<([u8; 32], Seal<'_>)>,
    ) -> Result<Prepared, CoreError> {
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists: replace it or confirm this is not a repeat"));
        }
        let seal = match delivery {
            Some((contact, seal)) => {
                self.st.outbound_contact(&contact, "the recipient is not a contact")?;
                Some((contact, seal))
            }
            None => None,
        };
        self.prepare(amount, ttl_cutoff_height, How { chosen: Some((chosen, spend_kept)), proof_to, seal, ..How::default() })
    }

    /// K225: select inputs and calculate the payment without reserving
    /// outputs, creating any signing context or writing the journal.
    pub fn send_quote(&self, terms: &SendTerms) -> Result<SendQuote, CoreError> {
        self.send_quote_after_cancel(terms, None)
    }

    /// Preview the price after the owner cancels an expired contact payment.
    /// This only describes the available inputs. Prepare still checks the
    /// actual reservations and reprices after the separate cancellation.
    pub fn send_quote_after_cancel(&self, terms: &SendTerms, expired: Option<&OpId>) -> Result<SendQuote, CoreError> {
        if expired.is_some_and(|op| !self.st.expired_contact(op)) {
            return Err(CoreError::Refused("the expired contact payment is no longer available"));
        }
        self.st.tip.as_ref().ok_or(CoreError::Refused("chain state unknown"))?;
        self.require_complete_for_spend()?;
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists: replace it or confirm this is not a repeat"));
        }
        self.price_send(terms.entered, &How {
            chosen: terms.chosen.as_ref().map(|(inputs, kept)| (inputs.clone(), *kept)),
            pricing: Some(terms.pricing),
            ..How::default()
        }, expired).map(|(quote, _)| quote)
    }

    /// Prepare an ordinary send only for the recipient amount and fee
    /// the owner saw. Reprice inside the operation that reserves inputs.
    pub fn send_prepare_priced(
        &mut self,
        terms: SendTerms,
        expected: (u64, u64),
        ttl: u64,
        proof_to: Option<[u8; 32]>,
        seal: Option<Sealer<'_>>,
    ) -> Result<Prepared, CoreError> {
        self.send_prepare_priced_intent(terms, expected, ttl, proof_to, seal, None)
    }

    /// Like priced preparation, with an optional durable caller receipt.
    pub fn send_prepare_priced_intent(
        &mut self, terms: SendTerms, expected: (u64, u64), ttl: u64,
        proof_to: Option<[u8; 32]>, seal: Option<Sealer<'_>>, intent: Option<(OpId, [u8; 32])>,
    ) -> Result<Prepared, CoreError> {
        if let Some((id, _)) = intent {
            if self.st.sends.contains_key(&state::hex(&id)) || self.pending_send_receipt().is_some() {
                return Err(CoreError::Refused("check the previous payment receipt first"));
            }
        }
        if let Some((contact, _)) = &seal {
            self.st.outbound_contact(contact, "the recipient is not a contact")?;
        }
        self.prepare(terms.entered, ttl, How {
            intent,
            chosen: terms.chosen,
            pricing: Some(terms.pricing),
            expected: Some(expected),
            proof_to,
            seal,
            ..How::default()
        })
    }

    /// A result already committed under the same id, including after a restart.
    pub fn send_intent_replay(&self, id: &OpId, digest: &[u8; 32]) -> Result<bool, CoreError> {
        let Some(record) = self.st.sends.get(&state::hex(id)) else { return Ok(false) };
        if record.intent_digest.as_ref() != Some(digest) {
            return Err(CoreError::Refused("payment intent does not match the previous request"));
        }
        Ok(true)
    }

    /// A submitted payment whose receipt has not yet reached the window.
    pub fn pending_send_receipt(&self) -> Option<OpId> {
        self.st.sends.values().find(|s| s.intent_digest.is_some() && !s.receipt_seen).map(|s| s.op)
    }

    /// The window received the original result or displayed its recovered operation.
    pub fn acknowledge_send_receipt(&mut self, op: &OpId) -> Result<(), CoreError> {
        let record = self.st.sends.get(&state::hex(op)).ok_or(CoreError::NotFound)?;
        if record.intent_digest.is_none() { return Err(CoreError::Refused("no payment receipt for this operation")); }
        if record.receipt_seen { return Ok(()); }
        self.commit_plain(Event::ReceiptSeen { op: *op })
    }

    /// K196: the exact input commitments, output amount and fee. Reads only.
    pub fn collect_plan(&self, chosen: Option<&[[u8; 33]]>, most: usize) -> Result<(Vec<[u8; 33]>, u64, u64), CoreError> {
        self.st.collect_plan(chosen, self.maturity, most)
    }

    /// K196: prepare the payment to this wallet itself that turns several
    /// of its outputs into one: the outputs named, or - with none named -
    /// those the wallet could spend by its own choice, the smallest first,
    /// `most` at most. The amount is all they hold less the fee, so there
    /// is no change. The wallet answers it itself (`receive_draft`) and
    /// signs it as any payment. Gives the prepared payment, its amount,
    /// its fee and how many outputs it spends.
    pub fn collect_prepare(&mut self, chosen: Option<Vec<[u8; 33]>>, spend_kept: bool, most: usize) -> Result<(Prepared, u64, u64, usize), CoreError> {
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists: replace it or confirm this is not a repeat"));
        }
        let (commits, amount, fee) = self.st.collect_plan(chosen.as_deref(), self.maturity, most)?;
        let count = commits.len();
        let prepared = self.prepare(amount, 0, How { chosen: Some((commits, spend_kept)), ..How::default() })?;
        Ok((prepared, amount, fee, count))
    }

    /// K198: the owner agrees that this one signed payment may go to the
    /// network from this device's own address when Tor fails to send it.
    /// Written with the payment: it outlives a restart. Said again, it
    /// writes nothing.
    pub fn send_agree_direct(&mut self, op: &OpId) -> Result<(), CoreError> {
        if self.send_direct(op) {
            return Ok(());
        }
        self.commit_plain(Event::Direct { op: *op })
    }

    /// K198: whether the owner agreed to the direct way for this payment.
    pub fn send_direct(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.direct)
    }

    /// K197: the payment under way that replaces this one.
    pub fn send_replaced_by(&self, op: &OpId) -> Option<OpId> {
        self.st.replaced_by(op)
    }

    /// The payment this one replaces.
    pub fn send_replaces(&self, op: &OpId) -> Option<OpId> {
        self.st.sends.get(&state::hex(op))?.replaces
    }

    /// K196: the owner's standing word that a payment takes up to `most`
    /// of the wallet's smallest outputs along (0: none). Not written: the
    /// one who starts the wallet says it again.
    pub fn set_gather(&mut self, most: usize) {
        self.gather = most;
    }

    /// K196: whether payments take small outputs along now.
    pub fn gathers(&self) -> bool {
        self.gather > 0
    }

    /// K195: the wallet's unspent outputs, the largest first. Reads only.
    pub fn outputs(&self) -> Vec<OwnOutput> {
        self.st
            .unspent_outputs(self.maturity)
            .into_iter()
            .map(|(o, reserved, immature, kept)| {
                let path = (o.key_id.len() == IDENTIFIER_SIZE)
                    .then(|| Identifier::from_bytes(&o.key_id))
                    .and_then(|id| fly_paycore_keys::path::classify(&id));
                let main_account = path.map(|path| matches!(path, KeyPath::Legacy { account: 0, .. }));
                let key_index = match path {
                    Some(KeyPath::Legacy { account: 0, index }) => Some(index),
                    _ => None,
                };
                OwnOutput {
                    commit: o.commit.clone(), value: o.value, height: o.height,
                    old: o.old, coinbase: o.coinbase, reserved, immature, kept, main_account, key_index,
                }
            })
            .collect()
    }

    /// K195: set or take off the owner's mark "not to be spent" on an
    /// unspent output of this wallet. Durable: it outlives a restart.
    pub fn output_keep(&mut self, commit: &[u8; 33], on: bool) -> Result<(), CoreError> {
        if self.st.is_kept(commit) == on {
            return Ok(());
        }
        // whether the output is there to be marked is decided where the
        // event is applied; a refusal there writes nothing
        // 0.5.2B-ref: under the tail guard: an older copy of the journal must not
        // silently take "not to be spent" off an output.
        self.commit_sealed(Event::Keep { commit: commit.to_vec(), on }).map(|_| ())
    }

    /// Late lock: build S1 without reserving anything. Inputs, change and the
    /// change path are chosen when the reply is finalized and become durable
    /// in the arming frame, before the signature. The fee is fixed now; if it
    /// no longer pays for the transaction then, finalizing is refused and
    /// nothing is signed. Not available while a contested operation exists.
    pub fn send_prepare_late(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        recipient_address: Option<[u8; 32]>,
    ) -> Result<Prepared, CoreError> {
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                proof_to: recipient_address,
                late: true,
                ..How::default()
            },
        )
    }

    /// Like [`Core::send_prepare`], and ask the recipient at `recipient_address`
    /// (ed25519 key of its Slatepack address) for a signed payment proof. The
    /// proof is verified before anything is signed and returned with the result.
    pub fn send_prepare_with_proof(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        recipient_address: [u8; 32],
    ) -> Result<Prepared, CoreError> {
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                proof_to: Some(recipient_address),
                ..How::default()
            },
        )
    }

    /// A gap in the wallet search may hide a spend of an otherwise selectable output.
    fn require_complete_for_spend(&self) -> Result<(), CoreError> {
        if self.st.old.as_ref().is_some_and(|search| search.next.is_some()) {
            return Err(CoreError::Refused("the search for old outputs is not over"));
        }
        Ok(())
    }

    fn price_send(&self, entered: u64, how: &How<'_>, expired: Option<&OpId>) -> Result<(SendQuote, state::Picked), CoreError> {
        if entered == 0 {
            return Err(CoreError::Refused("amount must be positive"));
        }
        let target = state::SpendTarget { entered, pricing: how.pricing };
        let (entered, mut picked) = match &how.chosen {
            Some((commits, spend_kept)) => self.st.select_chosen(
                target, commits, *spend_kept, self.maturity, expired,
            )?,
            None => self.st.select_priced_inputs(target, how.replaces.as_ref(), self.maturity, expired)?,
        };
        // K196: only the wallet's own choice for a new, ordinary payment
        // takes small outputs along.
        if how.chosen.is_none() && !how.late && how.replaces.is_none() {
            self.st.gather_small(&mut picked, state::SpendTarget { entered, ..target }, self.maturity, self.gather, expired)?;
        }
        let fee = picked.fee;
        let (amount, debit) = if target.includes_fee() {
            let amount = entered.checked_sub(fee).filter(|&a| a > 0).ok_or(CoreError::FeeConsumesAmount)?;
            (amount, entered)
        } else {
            (entered, entered.checked_add(fee).ok_or(CoreError::Build)?)
        };
        Ok((SendQuote { entered, amount, fee, debit }, picked))
    }

    fn prepare(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        how: How<'_>,
    ) -> Result<Prepared, CoreError> {
        if amount == 0 {
            return Err(CoreError::Refused("amount must be positive"));
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        self.require_complete_for_spend()?;
        if ttl_cutoff_height != 0 && tip >= ttl_cutoff_height {
            return Err(CoreError::Refused("time-to-live already passed"));
        }
        match how.replaces {
            Some(old) => {
                if self.st.send_status(&old) != Some(SendStatus::Contested) {
                    return Err(CoreError::Refused(
                        "only a contested operation can be replaced",
                    ));
                }
            }
            None => {
                if self.st.any_contested() && !how.not_a_repeat {
                    return Err(CoreError::Refused(
                        "a contested operation exists: replace it or confirm this is not a repeat",
                    ));
                }
            }
        }
        let (branch, index, change_path) = self.next_key_path()?;
        let (quote, mut picked) = self.price_send(amount, &how, None)?;
        if how.expected.is_some_and(|shown| shown != (quote.amount, quote.fee)) {
            return Err(CoreError::SendQuoteChanged);
        }
        let amount = quote.amount;
        let How { replaces, proof_to, late, seal, .. } = how;
        if late {
            // only the fee estimate is kept; nothing is reserved
            picked.inputs.clear();
            picked.change = 0;
        }
        let (branch, index) = if late { (0, 0) } else { (branch, index) };
        let op = match how.intent { Some((id, _)) => id, None => random16()? };
        if picked.change > 0 {
            self.refuse_known_commitment(&change_path.to_identifier(), picked.change)?;
        }
        let built = slates::build_s1(
            &self.keychain,
            &self.account_id(),
            amount,
            ttl_cutoff_height,
            &picked,
            &change_path.to_identifier(),
            tip,
            proof_to,
        )?;
        // the envelope is sealed from the S1 in memory and becomes durable in
        // the same frame as the operation and its reserve
        let delivery = match seal {
            None => None,
            Some((contact, seal)) => {
                let env = seal(&built.s1).map_err(|_| {
                    CoreError::Refused("the transport could not seal the envelope")
                })?;
                if env.bytes.is_empty() || env.bytes.len() > MAX_ENVELOPE_LEN {
                    return Err(CoreError::Refused("envelope size is out of range"));
                }
                Some(state::DeliveryRec {
                    contact: contact.to_vec(),
                    event_id: env.event_id.to_vec(),
                    envelope: env.bytes,
                    expires_at: env.expires_at,
                    unknown: 0,
                    accepted: 0,
                    expired: false,
                    last: 0,
                })
            }
        };
        let rec = SendRec {
            request: how.request.map(|(id, text)| self.bind_request(id, text, &built.s1)).transpose()?,
            intent_digest: how.intent.map(|(_, digest)| digest),
            receipt_seen: false,
            op,
            slate_id: built.slate_id,
            s1: built.s1.clone(),
            legacy_context: (),
            session_expired: false,
            inputs: picked.inputs.iter().map(|i| i.commit.clone()).collect(),
            change: built.change,
            amount,
            fee: picked.fee,
            r_height: tip,
            binding_interrupted: false,
            replaces,
            invoice_return: false,
            branch,
            index,
            locked: false,
            cancelled: false,
            armed: None,
            fin: None,
            kernel_height: None,
            conflict_height: None,
            conflict_from_archive: false,
            dead: false,
            broadcasts: (0, 0, 0),
            invoice: false,
            late,
            delivery,
            armed_sel: None,
            held: None,
            by_search: false,
            released: false,
            direct: false,
        };
        let sealed = self.commit_sealed(Event::Prepared(Box::new(rec)))?;
        self.send_contexts.insert(op, built.context);
        Ok(Prepared {
            op,
            s1: built.s1,
            sealed,
        })
    }

    /// Prepare a send whose S1 travels by itself (automatic delivery).
    /// `seal` turns the S1 into the envelope for `contact`; the envelope is
    /// written in the same frame as the operation and its reserve, and can be
    /// read back with [`Core::delivery_envelope`] only after that frame is
    /// durable. Nothing may be published from the closure itself.
    pub fn send_prepare_delivery(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        proof_to: Option<[u8; 32]>,
        late: bool,
        contact: [u8; 32],
        seal: &mut dyn FnMut(&[u8]) -> Result<Envelope, String>,
    ) -> Result<Prepared, CoreError> {
        if late && self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        // before a slate exists or the transport is asked for anything
        self.st.outbound_contact(&contact, "the recipient is not a contact")?;
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                proof_to,
                late,
                seal: Some((contact, seal)),
                ..How::default()
            },
        )
    }

    /// The envelope to publish for an operation, exactly as stored. `None`
    /// once the operation is cancelled, locked, answered, or its delivery
    /// window is closed: nothing more may be published for it.
    pub fn delivery_envelope(&self, op: &OpId) -> Option<Envelope> {
        let s = self.st.sends.get(&state::hex(op))?;
        let d = s.delivery.as_ref()?;
        if self.st.send_status(op)? != SendStatus::Prepared
            || s.locked
            || d.expired
            || s.held.is_some()
        {
            return None;
        }
        // from the cut-off height on, a reply could not be signed any more
        let ttl = slates::s1_ttl(&s.s1).ok()?;
        if ttl > 0 && self.st.tip.as_ref().is_some_and(|(tip, _)| *tip >= ttl) {
            return None;
        }
        Some(Envelope {
            event_id: <[u8; 32]>::try_from(d.event_id.as_slice()).ok()?,
            bytes: d.envelope.clone(),
            expires_at: d.expires_at,
        })
    }

    /// Operations whose envelope still waits for a relay to accept it.
    pub fn delivery_pending(&self) -> Vec<OpId> {
        self.st
            .sends
            .values()
            .filter(|s| s.delivery.as_ref().is_some_and(|d| d.accepted == 0))
            .filter(|s| self.delivery_envelope(&s.op).is_some())
            .map(|s| s.op)
            .collect()
    }

    /// Record what happened to a publication. Changes no reserve and no
    /// signing right; a relay's answer says nothing about the payment.
    pub fn delivery_note(&mut self, op: &OpId, note: DeliveryNote) -> Result<(), CoreError> {
        let what = match note {
            DeliveryNote::RelayUnknown => 1,
            DeliveryNote::RelayAccepted => 2,
            DeliveryNote::Expired => 3,
            DeliveryNote::QueueBusy => 4,
            DeliveryNote::QueueFull => 5,
        };
        let d = self
            .st
            .sends
            .get(&state::hex(op))
            .ok_or(CoreError::NotFound)?
            .delivery
            .as_ref()
            .ok_or(CoreError::Refused("operation has no delivery"))?;
        // a note that changes nothing is not worth a frame
        let idle = match what {
            3 => d.expired,
            1 | 4 | 5 => d.last == what,
            _ => false,
        };
        if idle {
            return Ok(());
        }
        self.commit_plain(Event::Delivery { op: *op, what })
    }

    /// Delivery state of an operation, if it has automatic delivery.
    pub fn delivery_status(&self, op: &OpId) -> Option<DeliveryStatus> {
        let d = self.st.sends.get(&state::hex(op))?.delivery.as_ref()?;
        Some(if d.expired {
            DeliveryStatus::Expired
        } else if d.accepted > 0 {
            DeliveryStatus::RelayAccepted
        } else if d.last == 4 {
            DeliveryStatus::QueueBusy
        } else if d.last == 5 {
            DeliveryStatus::QueueFull
        } else if d.unknown > 0 {
            DeliveryStatus::WaitingRelay
        } else {
            DeliveryStatus::Queued
        })
    }

    /// Find the open operation an incoming S2 answers. The reply must carry
    /// the slate id of an operation that is still open and, for a delivered
    /// operation, come from the contact it was sent to. Reads only.
    pub fn send_find_for_reply(&self, s2: &[u8], from: &[u8; 32]) -> Result<OpId, CoreError> {
        let slate_id = slates::slate_id_of(s2)?;
        let s = self
            .st
            .sends
            .values()
            .find(|s| s.slate_id == slate_id && !s.invoice)
            .ok_or(CoreError::NotFound)?;
        if let Some(d) = &s.delivery {
            if d.contact.as_slice() != from.as_slice() {
                return Err(CoreError::Refused(
                    "reply does not come from the recipient",
                ));
            }
        }
        match self.st.send_status(&s.op) {
            Some(SendStatus::Prepared) if !s.locked => Ok(s.op),
            Some(SendStatus::Prepared) if s.session_expired => Err(CoreError::Refused(SESSION_ENDED)),
            Some(SendStatus::Cancelled | SendStatus::Released) => {
                Err(CoreError::Refused("operation was cancelled"))
            }
            Some(SendStatus::Prepared) => Err(CoreError::Refused(
                "operation is locked after a detected rollback",
            )),
            Some(_) => match &s.armed {
                Some(chosen) if sha(chosen) == sha(s2) => Ok(s.op),
                _ => Err(CoreError::Conflict),
            },
            None => Err(CoreError::NotFound),
        }
    }

    fn require_signing_tip(&self, selected: Option<(u64, [u8; 32])>) -> Result<(), CoreError> {
        let selected = selected.ok_or(CoreError::Refused("waiting for a verified chain before signing"))?;
        if self.tip() != Some(selected) {
            return Err(CoreError::Refused(
                "wallet state is not on the selected chain tip",
            ));
        }
        Ok(())
    }

    fn require_current(check: impl FnOnce() -> bool) -> Result<(), CoreError> {
        if check() {
            Ok(())
        } else {
            Err(CoreError::Refused("the selected chain changed"))
        }
    }

    fn require_signable_inputs<'a>(
        &self,
        inputs: impl Iterator<Item = &'a Vec<u8>>,
    ) -> Result<(), CoreError> {
        if inputs.into_iter().any(|commit| {
            !self.st.outputs.get(&state::hex(commit))
                .is_some_and(|output| output.spent.is_none() && self.st.mature(output, self.maturity))
        }) {
            return Err(CoreError::Refused("the reserved inputs are not available on the selected chain"));
        }
        Ok(())
    }

    /// Tip recorded when the reply of an operation was chosen for signing.
    pub fn armed_at(&self, op: &OpId) -> Option<(u64, Vec<u8>)> {
        self.st.sends.get(&state::hex(op))?.armed_sel.clone()
    }

    /// Cancel a prepared operation and release its inputs. Refused once an
    /// S2 has been chosen for signing, and for an operation locked after a
    /// detected rollback: whether that one was signed is not known, so it
    /// is not cancelled but given up ([`Core::send_release_locked`]).
    pub fn send_cancel(&mut self, op: &OpId) -> Result<(), CoreError> {
        // Chain evidence can change the displayed status of a locked send.
        // Only an explicit release may give up that lock.
        let cancellation = if self.st.expired_contact(op) {
            Event::ExpiredContactCancelled { op: *op }
        } else {
            if self.send_session_expired(op) {
                return Err(CoreError::Refused(SESSION_ENDED));
            }
            if self.st.sends.get(&state::hex(op)).is_some_and(|s| s.locked) {
                return Err(CoreError::Refused("operation is locked after a detected rollback"));
            }
            Event::Cancelled { op: *op }
        };
        self.commit_sealed(cancellation)?;
        self.send_contexts.remove(op);
        Ok(())
    }

    /// Whether the operation is prepared and locked after a detected
    /// rollback: it cannot be signed, and its reserve stays until the user
    /// gives it up.
    pub fn send_locked(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.locked)
            && self.st.send_status(op) == Some(SendStatus::Prepared)
    }

    /// This unarmed operation lost its signer on lock or restart.
    pub fn send_session_expired(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.session_expired)
            && self.st.send_status(op) == Some(SendStatus::Prepared)
    }

    /// Give up an operation locked after a detected rollback: its inputs
    /// are released and its context is closed. The journal that was lost
    /// may have held a signature of this payment, so it may still reach the
    /// chain; its status says so (`Released`) and is never "cancelled".
    /// Only for the user's explicit word, and only for a locked operation.
    pub fn send_release_locked(&mut self, op: &OpId) -> Result<(), CoreError> {
        if !self.st.sends.contains_key(&state::hex(op)) {
            return Err(CoreError::NotFound);
        }
        if !self.send_locked(op) {
            return Err(CoreError::Refused("operation is not locked"));
        }
        self.commit_sealed(Event::Cancelled { op: *op })?;
        Ok(())
    }

    /// The contact an operation's S1 was sent to, if it has automatic
    /// delivery.
    pub fn delivery_contact(&self, op: &OpId) -> Option<[u8; 32]> {
        let d = self.st.sends.get(&state::hex(op))?.delivery.as_ref()?;
        <[u8; 32]>::try_from(d.contact.as_slice()).ok()
    }

    /// The S1 of a prepared operation, exactly as stored: for passing it on
    /// by hand again. Nothing once the operation is no longer prepared.
    pub fn prepared_s1(&self, op: &OpId) -> Result<Vec<u8>, CoreError> {
        let record = self.st.sends.get(&state::hex(op)).ok_or(CoreError::NotFound)?;
        if record.locked {
            return Err(CoreError::Refused(if record.session_expired {
                SESSION_ENDED
            } else {
                "operation is locked after a detected rollback"
            }));
        }
        if self.st.send_status(op) != Some(SendStatus::Prepared) && !self.send_waiting_for_chain(op) {
            return Err(CoreError::Refused("payment is not prepared"));
        }
        Ok(record.s1.clone())
    }

    /// Status of a send operation.
    pub fn send_status(&self, op: &OpId) -> Option<SendStatus> {
        self.st.send_status(op)
    }

    /// Whether an operation that has no chosen reply may still get one.
    fn may_take_reply(&self, rec: &SendRec) -> Result<(), CoreError> {
        if rec.cancelled {
            return Err(CoreError::Refused("operation was cancelled"));
        }
        if rec.session_expired {
            return Err(CoreError::Refused(SESSION_ENDED));
        }
        if rec.locked {
            return Err(CoreError::Refused(
                "operation is locked after a detected rollback",
            ));
        }
        if rec.conflict_height.is_some() || rec.dead {
            return Err(CoreError::Refused(
                "an input was spent by another transaction",
            ));
        }
        if let Some((tip, _)) = &self.st.tip {
            let ttl = slates::s1_ttl(&rec.s1)?;
            if ttl != 0 && *tip >= ttl {
                return Err(CoreError::Refused("time-to-live passed"));
            }
        }
        Ok(())
    }

    /// Keep a reply that arrived by itself until the decision to sign. The
    /// reply passes every check made before signing; holding it signs
    /// nothing, reserves nothing and can still be followed by a cancel. The
    /// first valid reply is kept; the same reply again changes nothing and a
    /// different one is refused.
    pub fn send_hold_reply(&mut self, op: &OpId, s2: &[u8]) -> Result<(), CoreError> {
        if s2.len() > MAX_SLATE_LEN {
            return Err(CoreError::BadSlate("too large"));
        }
        let rec = self
            .st
            .sends
            .get(&state::hex(op))
            .ok_or(CoreError::NotFound)?
            .clone();
        if rec.cancelled {
            return Err(CoreError::Refused("operation was cancelled"));
        }
        if rec.session_expired && rec.armed.is_none() {
            return Err(CoreError::Refused(SESSION_ENDED));
        }
        if let Some(kept) = rec.armed.as_ref().or(rec.held.as_ref()) {
            return if sha(kept) == sha(s2) {
                Ok(())
            } else {
                Err(CoreError::Conflict)
            };
        }
        self.may_take_reply(&rec)?;
        slates::check_s2(&self.keychain, &rec.s1, s2)?;
        self.commit_plain(Event::ReplyHeld {
            op: *op,
            s2: s2.to_vec(),
        })
    }

    /// The reply held for an operation that can still be signed.
    pub fn send_held(&self, op: &OpId) -> Option<Vec<u8>> {
        let s = self.st.sends.get(&state::hex(op))?;
        if self.st.send_status(op)? != SendStatus::Prepared || s.locked {
            return None;
        }
        s.held.clone()
    }

    /// Recheck the chain just before arming and again before using the nonce.
    pub fn send_finalize_held_if_current(
        &mut self,
        op: &OpId,
        selected: Option<(u64, [u8; 32])>,
        still_current: impl FnMut() -> bool,
    ) -> Result<Finalized, CoreError> {
        let s2 = self.held_or_chosen(op)?;
        self.send_finalize_if_current(op, &s2, selected, still_current)
    }

    fn held_or_chosen(&self, op: &OpId) -> Result<Vec<u8>, CoreError> {
        let s = self
            .st
            .sends
            .get(&state::hex(op))
            .ok_or(CoreError::NotFound)?;
        s.armed
            .clone()
            .or_else(|| s.held.clone())
            .ok_or(CoreError::Refused("no reply is held for this operation"))
    }

    /// Operations that hold a reply and can still be signed.
    pub fn held_ops(&self) -> Vec<OpId> {
        self.st
            .sends
            .values()
            .filter(|s| self.send_held(&s.op).is_some()
                || (self.send_waiting_for_chain(&s.op)
                    && self.st.send_status(&s.op) == Some(SendStatus::Unknown)))
            .map(|s| s.op)
            .collect()
    }

    /// The original context and the durable arm receipt are still live.
    pub fn send_waiting_for_chain(&self, op: &OpId) -> bool {
        self.deferred_arms.contains_key(op) && self.send_contexts.contains_key(op)
    }

    /// Contacts whose reply is still awaited. A message from anyone else
    /// cannot be a reply and need not be parsed.
    pub fn delivery_contacts(&self) -> Vec<[u8; 32]> {
        let mut out: Vec<[u8; 32]> = self
            .st
            .sends
            .values()
            .filter(|s| s.held.is_none() && !s.locked)
            .filter(|s| self.st.send_status(&s.op) == Some(SendStatus::Prepared))
            .filter_map(|s| s.delivery.as_ref())
            .filter_map(|d| <[u8; 32]>::try_from(d.contact.as_slice()).ok())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Accept the recipient's S2, sign once and return the transaction.
    ///
    /// A repeat of the very same S2 after success returns the stored result
    /// without signing. A different S2 is refused. If an earlier attempt
    /// stopped between choosing S2 and recording a result, the outcome is
    /// unknown and nothing is signed.
    pub fn send_finalize_if_current(
        &mut self,
        op: &OpId,
        s2: &[u8],
        selected: Option<(u64, [u8; 32])>,
        mut still_current: impl FnMut() -> bool,
    ) -> Result<Finalized, CoreError> {
        if s2.len() > MAX_SLATE_LEN {
            return Err(CoreError::BadSlate("too large"));
        }
        let rec = self
            .st
            .sends
            .get(&state::hex(op))
            .ok_or(CoreError::NotFound)?
            .clone();
        let resuming = if let Some(chosen) = &rec.armed {
            if chosen.as_slice() != s2 {
                return Err(CoreError::Conflict);
            }
            if let Some(f) = &rec.fin {
                return Ok(Finalized {
                    tx: f.tx.clone(),
                    s3: f.s3.clone(),
                    excess: state::arr33(&f.excess)?,
                    payment_proof: f.proof.clone(),
                });
            }
            if !self.send_waiting_for_chain(op) {
                return Err(CoreError::UnknownOutcome);
            }
            true
        } else {
            false
        };
        self.require_signing_tip(selected)?;
        self.require_complete_for_spend()?;
        self.may_take_reply(&rec)?;
        self.require_signable_inputs(rec.inputs.iter())?;
        // everything that can be checked without the nonce, before arming
        let proof = slates::check_s2(&self.keychain, &rec.s1, s2)?;
        let mut check = || Self::require_current(&mut still_current);
        let (sealed, rec) = if resuming {
            (self.deferred_arms.remove(op).ok_or(CoreError::UnknownOutcome)?, rec)
        } else if rec.late {
            self.arm_late(op, &rec, s2, &mut check)?
        } else {
            check()?;
            let sealed = self.commit_sealed(Event::Armed {
                op: *op,
                s2: s2.to_vec(),
                sel: self.st.tip.clone(),
            })?;
            (sealed, rec)
        };
        let context = self.send_contexts.remove(op).ok_or(CoreError::UnknownOutcome)?;
        let mut fin = self.sign(sealed, &rec, context, s2, check)?;
        fin.payment_proof = proof.clone();
        self.commit_sealed(Event::Final {
            op: *op,
            tx: fin.tx.clone(),
            excess: fin.excess.to_vec(),
            s3: fin.s3.clone(),
            proof,
        })?;
        Ok(fin)
    }

    /// Late lock: choose the reserve and the change path and make them
    /// durable together with the choice of S2.
    fn arm_late(
        &mut self,
        op: &OpId,
        rec: &SendRec,
        s2: &[u8],
        before_arm: impl FnOnce() -> Result<(), CoreError>,
    ) -> Result<(Sealed, SendRec), CoreError> {
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        let picked = self
            .st
            .select_inputs_fixed_fee(rec.amount, rec.fee, self.maturity)?;
        let (branch, index, change_path) = self.next_key_path()?;
        let change = if picked.change > 0 {
            let id = change_path.to_identifier();
            let commit = self
                .keychain
                .commit(picked.change, &id, SwitchCommitmentType::Regular)
                .map_err(|_| CoreError::Build)?;
            if self.st.outputs.contains_key(&state::hex(&commit.0)) {
                return Err(CoreError::RepeatedCommitment);
            }
            Some((id.to_bytes().to_vec(), picked.change, commit.0.to_vec()))
        } else {
            None
        };
        before_arm()?;
        let sealed = self.commit_sealed(Event::ArmedLate {
            op: *op,
            s2: s2.to_vec(),
            inputs: picked.inputs.iter().map(|i| i.commit.clone()).collect(),
            change,
            branch,
            index,
            sel: self.st.tip.clone(),
        })?;
        let rec = self
            .st
            .sends
            .get(&state::hex(op))
            .ok_or(CoreError::Corrupt)?
            .clone();
        Ok((sealed, rec))
    }

    /// The only place a sender signature is made. It cannot be called without
    /// the receipt of the durable, guarded `Armed` event.
    fn sign(
        &mut self,
        armed: Sealed,
        rec: &SendRec,
        mut ctx: slates::SigningContext,
        s2: &[u8],
        before_nonce: impl FnOnce() -> Result<(), CoreError>,
    ) -> Result<Finalized, CoreError> {
        let inputs = rec
            .inputs
            .iter()
            .map(|c| {
                self.st
                    .outputs
                    .get(&state::hex(c))
                    .cloned()
                    .ok_or(CoreError::Corrupt)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let signatures = &mut self.signs;
        let finalized = slates::finalize(
            &self.keychain,
            &mut ctx,
            &inputs,
            rec.change.as_ref(),
            s2,
            rec.late,
            || {
                before_nonce()?;
                *signatures = signatures.saturating_add(1);
                Ok(())
            },
        );
        match finalized {
            Ok(fin) => Ok(fin),
            Err(slates::FinalizeError::Failed(error)) => Err(error),
            Err(slates::FinalizeError::WaitingForChain(error)) => {
                // Only the final chain check can return a live signer.
                // The wallet keeps the durable arm and its exact S2.
                self.send_contexts.insert(rec.op, ctx);
                self.deferred_arms.insert(rec.op, armed);
                Err(error)
            }
        }
    }

    // ----- receiving -----------------------------------------------------

    /// Receive with a draft (the user approved this payment): the record,
    /// the height R and a fresh branch path are durable before S2 is returned.
    /// `confirmed_time` is seconds of confirmed time, if the clock is confirmed.
    pub fn receive_draft(
        &mut self,
        s1: &[u8],
        confirmed_time: Option<u64>,
    ) -> Result<Vec<u8>, CoreError> {
        let parsed = slates::parse_s1(s1, self.tip_height())?;
        self.receive_parsed_draft(s1, parsed, confirmed_time, None)
    }

    fn receive_parsed_draft(&mut self, s1: &[u8], parsed: slates::ParsedS1, confirmed_time: Option<u64>, request_id: Option<[u8; 32]>) -> Result<Vec<u8>, CoreError> {
        let key = state::hex(&parsed.slate_id);
        if let Some(id) = request_id {
            if self.st.drafts.values().any(|d| d.request_id == Some(id) && d.slate_id != parsed.slate_id) {
                return Err(CoreError::Conflict);
            }
        }
        if let Some(d) = self.st.drafts.get(&key) {
            // same request again: the same bytes, no new signature
            return if d.s1_fp == sha(s1).to_vec() && request_id.is_none_or(|id| d.request_id == Some(id)) {
                Ok(d.s2.clone())
            } else {
                Err(CoreError::Conflict)
            };
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        if self.st.open_drafts() >= MAX_OPEN_DRAFTS {
            return Err(CoreError::Refused("too many open drafts"));
        }
        let (branch, index, path) = self.next_key_path()?;
        let key_id = path.to_identifier();
        self.refuse_known_commitment(&key_id, parsed.amount)?;
        let built = slates::build_s2(&self.keychain, &self.account_id(), &parsed, &key_id)?;
        let rec = DraftRec {
            slate_id: parsed.slate_id,
            request_id,
            s1_fp: sha(s1).to_vec(),
            s1: s1.to_vec(),
            s2: built.s2.clone(),
            key_id: key_id.to_bytes().to_vec(),
            commit: built.commit.to_vec(),
            value: parsed.amount,
            excess: built.excess.to_vec(),
            r_height: tip,
            binding_interrupted: false,
            created: confirmed_time,
            branch,
            index,
            abandoned: false,
            key_reused: false,
            kernel_height: None,
            bound: false,
            bound_spent: None,
            invoice: None,
            legacy_context: (),
            session_expired: false,
            armed: None,
            fin: None,
        };
        // S2 exists only in memory until this returns
        self.commit_sealed(Event::Draft(Box::new(rec)))?;
        Ok(built.s2)
    }

    /// Abandon a draft. Its path stays used; a payment that still arrives is
    /// found by the scan without automatic binding.
    pub fn draft_abandon(&mut self, slate_id: &SlateId) -> Result<(), CoreError> {
        self.commit_plain(Event::DraftAbandon {
            slate_id: *slate_id,
        })?;
        self.invoice_contexts.remove(slate_id);
        Ok(())
    }

    /// Abandon drafts older than seven days of confirmed time. Without a
    /// confirmed clock nothing expires.
    pub fn drafts_expire(&mut self, confirmed_time: Option<u64>) -> Result<usize, CoreError> {
        let now = match confirmed_time {
            Some(t) => t,
            None => return Ok(0),
        };
        let old = self.st.expired_drafts(now, DRAFT_TTL_SECS);
        for id in &old {
            self.draft_abandon(id)?;
        }
        Ok(old.len())
    }

    /// Receive without state (unattended receive, grin-wallet issue 844).
    /// Writes nothing. Only available while unattended receive is switched on.
    pub fn receive_stateless(&self, s1: &[u8], min_amount: u64) -> Result<Vec<u8>, CoreError> {
        if self.st.auto_receive.is_none() {
            return Err(CoreError::Refused("unattended receive is off"));
        }
        let parsed = slates::parse_s1(s1, self.st.tip.as_ref().map(|t| t.0))?;
        if parsed.amount < min_amount {
            return Err(CoreError::Refused("amount below the configured minimum"));
        }
        let path = KeyPath::stateless_random(self.st.account).map_err(|_| CoreError::Rng)?;
        self.st
            .branch
            .check_issue(self.st.account, &path)
            .map_err(|_| CoreError::Refused("this key path may not be handed out"))?;
        self.refuse_known_commitment(&path.to_identifier(), parsed.amount)?;
        Ok(slates::build_s2(
            &self.keychain,
            &self.account_id(),
            &parsed,
            &path.to_identifier(),
        )?
        .s2)
    }

    /// Switch unattended receive on or off. Switching on records the height
    /// from which wallet completeness rests on scanning (`LocalThenScan`).
    /// `rp_authenticated` must be true: without authenticated range proofs
    /// the outputs could not be found.
    pub fn set_auto_receive(&mut self, on: bool, rp_authenticated: bool) -> Result<(), CoreError> {
        if on && !rp_authenticated {
            return Err(CoreError::Refused(
                "unattended receive needs authenticated range proofs",
            ));
        }
        // 0.5.2B-ref: under the tail guard: an older copy of the journal must not
        // switch unattended receive back on.
        self.commit_sealed(Event::AutoReceive { on }).map(|_| ())
    }

    /// Whether the owner has ever switched unattended receive on or off.
    pub fn auto_receive_chosen(&self) -> bool {
        self.st.auto_receive_chosen
    }

    /// Height from which completeness rests on scanning, if unattended
    /// receive is on.
    pub fn auto_receive_since(&self) -> Option<u64> {
        self.st.auto_receive
    }

    // ----- statuses ------------------------------------------------------

    /// Row of the Level 5 table for an incoming payment received with a draft.
    pub fn incoming_row(&self, slate_id: &SlateId, chain: ChainState, k_conf: u64) -> Option<Row> {
        self.st.incoming_row(slate_id, chain, k_conf)
    }

    /// The original S1 of a prepared operation, for review before signing.
    pub fn prepared_slate(&self, op: &OpId) -> Result<SlateSummary, CoreError> {
        let record = self.st.sends.get(&state::hex(op)).ok_or(CoreError::NotFound)?;
        if self.st.send_status(op) != Some(SendStatus::Prepared) && !self.send_waiting_for_chain(op) {
            return Err(CoreError::Refused("payment is not prepared"));
        }
        let mut review = slates::summary(&record.s1)?;
        review.amount = record.amount;
        review.fee = record.fee;
        Ok(review)
    }

    /// Stored result of a finalized send (or a paid invoice, where `tx` is
    /// empty and `s3` holds the I2). Reads only; never signs.
    pub fn send_result(&self, op: &OpId) -> Option<Finalized> {
        let s = self.st.sends.get(&state::hex(op))?;
        let f = s.fin.as_ref()?;
        Some(Finalized {
            tx: f.tx.clone(),
            s3: f.s3.clone(),
            excess: state::arr33(&f.excess).ok()?,
            payment_proof: f.proof.clone(),
        })
    }

    /// Outgoing operations: id, state, amount, fee.
    pub fn sends(&self) -> Vec<(OpId, SendStatus, u64, u64)> {
        self.st
            .sends
            .values()
            .filter_map(|s| Some((s.op, self.st.send_status(&s.op)?, s.amount, s.fee)))
            .collect()
    }

    /// Whether the outgoing operation is the payment of an invoice: its
    /// transaction is completed and sent to the network by whoever issued
    /// the invoice, not by this wallet.
    pub fn send_is_invoice(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.invoice)
    }

    /// K194: own outputs no record of a payment stands for, newest first.
    /// Reads only.
    pub fn unrecorded_outputs(&self) -> Vec<Unrecorded> {
        self.st
            .unrecorded()
            .into_iter()
            .map(|o| Unrecorded { commit: o.commit.clone(), value: o.value, height: o.height, old: o.old, coinbase: o.coinbase, spent: o.spent })
            .collect()
    }

    /// 0.5.2B-ref: money of these words spent in blocks by no payment of this
    /// wallet (the same words in grin-wallet or another copy): by block,
    /// newest first, as (block, value, outputs).
    pub fn spent_elsewhere(&self) -> Vec<(u64, u64, u64)> {
        self.st.spent_elsewhere()
    }

    /// The block the wallet stood at when an outgoing payment was
    /// prepared: its place in time among the operations.
    pub fn send_made_height(&self, op: &OpId) -> Option<u64> {
        Some(self.st.sends.get(&state::hex(op))?.r_height)
    }

    /// The same for an incoming payment the wallet has a record of.
    pub fn incoming_made_height(&self, slate_id: &SlateId) -> Option<u64> {
        Some(self.st.drafts.get(&state::hex(slate_id))?.r_height)
    }

    /// The number of an outgoing payment's slate.
    pub fn send_slate_id(&self, op: &OpId) -> Option<SlateId> {
        Some(self.st.sends.get(&state::hex(op))?.slate_id)
    }

    /// The block an outgoing payment's kernel was seen in, if it was (K190).
    pub fn send_kernel_height(&self, op: &OpId) -> Option<u64> {
        self.st.sends.get(&state::hex(op))?.kernel_height
    }

    /// A height inferred from an archived change output only bounds inclusion.
    pub fn send_kernel_height_bound(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.by_search && s.kernel_height.is_some())
    }

    /// Public excess recorded at signing, independent of confirmation or reorg.
    pub fn send_kernel_excess(&self, op: &OpId) -> Option<[u8; 33]> {
        state::arr33(&self.st.sends.get(&state::hex(op))?.fin.as_ref()?.excess).ok()
    }

    /// Signed outgoing payments whose kernel fell before the retained blocks
    /// and for which neither a body nor an old change output already suffices.
    /// The excess is for local matching only, never for a request to a peer.
    pub fn historical_kernel_candidates(&self) -> impl Iterator<Item = (OpId, u64, [u8; 33])> + '_ {
        self.st.sends.values().filter_map(|send| {
            if send.cancelled || send.released || send.kernel_height.is_some()
                || send.r_height >= self.st.continuous_since
                || (send.conflict_height.is_some() && !send.conflict_from_archive)
                || send.inputs.iter().any(|input| self.st.known_output(input).is_some_and(|output| output.spent.is_none()))
            {
                return None;
            }
            let signed = send.fin.as_ref()?;
            Some((send.op, send.r_height, state::arr33(&signed.excess).ok()?))
        })
    }

    /// The block an incoming payment's kernel was seen in, if it was (K190).
    pub fn incoming_kernel_height(&self, slate_id: &SlateId) -> Option<u64> {
        self.st.drafts.get(&state::hex(slate_id))?.kernel_height
    }

    /// Public excess of the receive reply or finalized invoice. An unanswered
    /// invoice has no excess yet.
    pub fn incoming_kernel_excess(&self, slate_id: &SlateId) -> Option<[u8; 33]> {
        state::arr33(&self.st.drafts.get(&state::hex(slate_id))?.excess).ok()
    }

    /// K200: the sender's request of an incoming payment this wallet
    /// answered, as it came. Kept with the payment's record; gone when the
    /// payment is abandoned. A payment taken by unattended receive has no
    /// record and so no text. Reads only.
    pub fn incoming_request(&self, slate_id: &SlateId) -> Option<Vec<u8>> {
        let d = self.st.drafts.get(&state::hex(slate_id))?;
        (!d.s1.is_empty()).then(|| d.s1.clone())
    }

    /// 0.5.2B: an invoice this wallet issued (I1), as it is kept, while it
    /// is not given up: to be handed to the payer again. Reads only.
    pub fn issued_invoice(&self, slate_id: &SlateId) -> Option<Vec<u8>> {
        let d = self.st.drafts.get(&state::hex(slate_id))?;
        d.invoice.clone().filter(|_| !d.abandoned && d.kernel_height.is_none())
    }

    /// The reply this wallet made to an incoming payment (S2), as it is
    /// kept: to be handed to the sender again (K191). Reads only.
    pub fn incoming_reply(&self, slate_id: &SlateId) -> Option<Vec<u8>> {
        let d = self.st.drafts.get(&state::hex(slate_id))?;
        (!d.s2.is_empty()).then(|| d.s2.clone())
    }

    /// Receive drafts and issued invoices: slate id, value, abandoned.
    pub fn incomings(&self) -> Vec<(SlateId, u64, bool)> {
        self.st
            .drafts
            .values()
            .map(|d| (d.slate_id, d.value, d.abandoned))
            .collect()
    }

    /// What the core shows about an outgoing operation, for trace export.
    pub fn observe_send(&self, op: &OpId) -> Option<trace::Observation> {
        let status = self.st.send_status(op)?;
        let s = self.st.sends.get(&state::hex(op))?;
        let held = !s.inputs.is_empty()
            && matches!(
                status,
                SendStatus::Prepared
                    | SendStatus::Unknown
                    | SendStatus::Finalized
                    | SendStatus::Contested
            );
        Some(trace::Observation {
            status: if status == SendStatus::Confirmed {
                "confirmed"
            } else {
                "not_confirmed"
            },
            status_rule: None,
            known: true,
            spent: status == SendStatus::Confirmed,
            reserve: held,
            conflict: matches!(status, SendStatus::Contested | SendStatus::Dead),
            send_state: Some(status),
        })
    }

    /// What the core shows about an incoming payment received with a draft.
    pub fn observe_incoming(
        &self,
        slate_id: &SlateId,
        chain: ChainState,
        k_conf: u64,
    ) -> Option<trace::Observation> {
        let row = self.st.incoming_row(slate_id, chain, k_conf)?;
        let d = self.st.drafts.get(&state::hex(slate_id))?;
        let spent = self.st.bound_spent(d).unwrap_or(false);
        Some(trace::Observation {
            status: trace::status_word(row),
            status_rule: Some(row),
            known: true,
            spent,
            reserve: false,
            conflict: false,
            send_state: None,
        })
    }

    /// Row for an own output that has no deal record (stateless receive,
    /// restore): never above S3.
    pub fn unrecorded_output_row(&self, commit: &[u8; 33], chain: ChainState) -> Option<Row> {
        self.st.unrecorded_row(commit, chain)
    }

    /// Commitments of unspent own outputs with their values.
    pub fn unspent(&self) -> Vec<([u8; 33], u64)> {
        self.st.unspent()
    }

    // ----- broadcast bookkeeping ----------------------------------------

    /// The transactions of the invoices this wallet issued and completed
    /// whose kernel it has not seen in a block: slate id and transaction.
    /// The payer signs an invoice first and never has the transaction; the
    /// one who issued the invoice completes it, and it is theirs to hand
    /// to the network. An invoice that was given up is not among them.
    pub fn invoices_to_broadcast(&self) -> Vec<(SlateId, Vec<u8>)> {
        self.st
            .drafts
            .values()
            .filter(|d| d.invoice.is_some() && !d.abandoned && d.kernel_height.is_none())
            .filter_map(|d| Some((d.slate_id, d.fin.as_ref().map(|fin| fin.tx.clone()).filter(|tx| !tx.is_empty())?)))
            .collect()
    }

    /// Record the outcome of handing the finalized transaction to a node. An
    /// unknown outcome (timeout, dropped connection) is not a failure: the
    /// same bytes may be sent again, nothing is ever signed again.
    pub fn send_broadcast_result(
        &mut self,
        op: &OpId,
        outcome: Broadcast,
    ) -> Result<(), CoreError> {
        let outcome = match outcome {
            Broadcast::Accepted => 0,
            Broadcast::Rejected => 1,
            Broadcast::Unknown => 2,
        };
        self.commit_plain(Event::Broadcast { op: *op, outcome })
    }

    /// Broadcast attempts so far: accepted, rejected, unknown outcome.
    pub fn broadcast_attempts(&self, op: &OpId) -> Option<(u32, u32, u32)> {
        self.st.sends.get(&state::hex(op)).map(|s| s.broadcasts)
    }

    // ----- invoices -----------------------------------------------------

    /// Issue an invoice for `amount`: our output on a fresh branch path, the
    /// output path and height R are durable before I1 is returned.
    pub fn invoice_issue(
        &mut self,
        amount: u64,
        confirmed_time: Option<u64>,
    ) -> Result<(SlateId, Vec<u8>), CoreError> {
        if amount == 0 {
            return Err(CoreError::Refused("amount must be positive"));
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        if self.st.open_drafts() >= MAX_OPEN_DRAFTS {
            return Err(CoreError::Refused("too many open drafts"));
        }
        let (branch, index, path) = self.next_key_path()?;
        let key_id = path.to_identifier();
        self.refuse_known_commitment(&key_id, amount)?;
        let built = slates::build_i1(&self.keychain, &self.account_id(), amount, &key_id, tip)?;
        let rec = DraftRec {
            slate_id: built.slate_id,
            request_id: None,
            s1_fp: sha(&built.i1).to_vec(),
            s1: Vec::new(),
            s2: Vec::new(),
            key_id: key_id.to_bytes().to_vec(),
            commit: built.commit.to_vec(),
            value: amount,
            excess: Vec::new(),
            r_height: tip,
            binding_interrupted: false,
            created: confirmed_time,
            branch,
            index,
            abandoned: false,
            key_reused: false,
            kernel_height: None,
            bound: false,
            bound_spent: None,
            invoice: Some(built.i1.clone()),
            legacy_context: (),
            session_expired: false,
            armed: None,
            fin: None,
        };
        self.commit_sealed(Event::Draft(Box::new(rec)))?;
        self.invoice_contexts.insert(built.slate_id, built.context);
        Ok((built.slate_id, built.i1))
    }

    /// A previously issued invoice which can no longer sign a new answer.
    pub fn invoice_session_expired(&self, slate_id: &SlateId) -> bool {
        self.st.drafts.get(&state::hex(slate_id)).is_some_and(|d| d.session_expired && !d.abandoned)
    }

    /// An invoice whose signing attempt did not record a result.
    pub fn invoice_signature_unknown(&self, slate_id: &SlateId) -> bool {
        self.st.drafts.get(&state::hex(slate_id)).is_some_and(|d| d.invoice.is_some() && d.armed.is_some() && d.fin.is_none())
    }

    /// Complete an invoice we issued with the payer's I2: check it, sign once,
    /// return the transaction. Repeats and conflicts behave as in
    /// a regular payment.
    pub fn invoice_finalize(
        &mut self,
        slate_id: &SlateId,
        i2: &[u8],
    ) -> Result<Finalized, CoreError> {
        if i2.len() > MAX_SLATE_LEN {
            return Err(CoreError::BadSlate("too large"));
        }
        let rec = self
            .st
            .drafts
            .get(&state::hex(slate_id))
            .ok_or(CoreError::NotFound)?
            .clone();
        let i1 = rec.invoice.clone().ok_or(CoreError::NotFound)?;
        if let Some(chosen) = &rec.armed {
            if sha(chosen) != sha(i2) {
                return Err(CoreError::Conflict);
            }
            return match &rec.fin {
                Some(f) => Ok(Finalized {
                    tx: f.tx.clone(),
                    s3: f.s3.clone(),
                    excess: state::arr33(&f.excess)?,
                    payment_proof: None,
                }),
                None => Err(CoreError::UnknownOutcome),
            };
        }
        if rec.abandoned {
            return Err(CoreError::Refused("invoice was abandoned"));
        }
        if rec.session_expired {
            return Err(CoreError::Refused(SESSION_ENDED));
        }
        slates::check_i2(&self.keychain, &i1, i2, self.tip_height())?;
        let sealed = self.commit_sealed(Event::InvoiceArmed {
            slate_id: *slate_id,
            i2: i2.to_vec(),
        })?;
        let context = self.invoice_contexts.remove(slate_id).ok_or(CoreError::UnknownOutcome)?;
        let fin = self.sign_invoice(&sealed, &rec, context, i2)?;
        self.commit_sealed(Event::InvoiceFinal {
            slate_id: *slate_id,
            tx: fin.tx.clone(),
            excess: fin.excess.to_vec(),
            s3: fin.s3.clone(),
        })?;
        Ok(fin)
    }

    /// The only place a payee signature for an invoice is made; needs the
    /// receipt of the durable, guarded `InvoiceArmed` event.
    fn sign_invoice(
        &mut self,
        _armed: &Sealed,
        rec: &DraftRec,
        ctx: slates::SigningContext,
        i2: &[u8],
    ) -> Result<Finalized, CoreError> {
        self.signs = self.signs.saturating_add(1);
        slates::finalize_i2(&self.keychain, ctx, (&rec.key_id, rec.value), i2)
    }

    /// What paying the invoice `i1` would take, by this wallet's own
    /// count: the amount it asks for and the fee of the inputs that would
    /// be spent now. Reads only: nothing is reserved, nothing is signed,
    /// nothing is written. It checks the amounts and inputs that payment
    /// would use. For an invoice this wallet has paid already
    /// it gives the stored numbers and the operation.
    pub fn invoice_review(&self, i1: &[u8]) -> Result<InvoiceReview, CoreError> {
        let parsed = slates::parse_i1(i1)?;
        if let Some(s) = self
            .st
            .sends
            .values()
            .find(|s| s.slate_id == parsed.slate_id)
        {
            return match &s.armed {
                Some(seen) if s.invoice && s.fin.is_some() && sha(seen) == sha(i1) => {
                    Ok(InvoiceReview {
                        id: parsed.slate_id,
                        amount: s.amount,
                        fee: s.fee,
                        ttl_cutoff_height: parsed.slate.ttl_cutoff_height,
                        paid: Some(s.op),
                    })
                }
                _ => Err(CoreError::Conflict),
            };
        }
        slates::check_ttl(parsed.slate.ttl_cutoff_height, self.tip_height())?;
        self.require_complete_for_spend()?;
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        if self.st.tip.is_none() {
            return Err(CoreError::Refused("chain state unknown"));
        }
        let picked = self.st.select_inputs(parsed.amount, None, self.maturity)?;
        Ok(InvoiceReview {
            id: parsed.slate_id,
            amount: parsed.amount,
            fee: picked.fee,
            ttl_cutoff_height: parsed.slate.ttl_cutoff_height,
            paid: None,
        })
    }

    /// Pay an invoice: reserve inputs, sign, and make everything durable
    /// before I2 is returned. Paying is the payer's one signature, so the
    /// same I1 again returns the stored I2 and never a second payment.
    /// `max_amount` and `max_fee` are the limits the user agreed to. The
    /// inputs are chosen at the moment of paying, and if their fee has
    /// become higher than `max_fee` since the numbers were shown, nothing
    /// is signed.
    pub fn invoice_pay_agreed_if_current(
        &mut self,
        i1: &[u8],
        max_amount: u64,
        max_fee: u64,
        selected: Option<(u64, [u8; 32])>,
        mut still_current: impl FnMut() -> bool,
    ) -> Result<(OpId, Vec<u8>), CoreError> {
        let parsed = slates::parse_i1(i1)?;
        if let Some(s) = self
            .st
            .sends
            .values()
            .find(|s| s.slate_id == parsed.slate_id)
        {
            return match (&s.armed, &s.fin) {
                (Some(seen), Some(f)) if s.invoice && sha(seen) == sha(i1) => {
                    Ok((s.op, f.s3.clone()))
                }
                _ => Err(CoreError::Conflict),
            };
        }
        self.require_signing_tip(selected)?;
        slates::check_ttl(parsed.slate.ttl_cutoff_height, self.tip_height())?;
        self.require_complete_for_spend()?;
        if parsed.amount > max_amount {
            return Err(CoreError::Refused("invoice asks for more than agreed"));
        }
        if self.st.any_contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        let (branch, index, change_path) = self.next_key_path()?;
        let change_id = change_path.to_identifier();
        let picked = self.st.select_inputs(parsed.amount, None, self.maturity)?;
        if picked.fee > max_fee {
            return Err(CoreError::Refused("the fee is higher than agreed"));
        }
        self.require_signable_inputs(picked.inputs.iter().map(|input| &input.commit))?;
        if picked.change > 0 {
            self.refuse_known_commitment(&change_id, picked.change)?;
        }
        Self::require_current(&mut still_current)?;
        let built = slates::build_i2(
            &self.keychain,
            &self.account_id(),
            &parsed,
            &picked,
            &change_id,
            || Self::require_current(still_current),
        )?;
        self.signs = self.signs.saturating_add(1);
        let op = random16()?;
        let rec = SendRec {
            request: None,
            intent_digest: None,
            receipt_seen: false,
            op,
            slate_id: parsed.slate_id,
            s1: Vec::new(),
            legacy_context: (),
            session_expired: false,
            inputs: picked.inputs.iter().map(|i| i.commit.clone()).collect(),
            change: built.change,
            amount: parsed.amount,
            fee: picked.fee,
            r_height: tip,
            binding_interrupted: false,
            replaces: None,
            invoice_return: false,
            branch,
            index,
            locked: false,
            cancelled: false,
            armed: Some(i1.to_vec()),
            fin: Some(state::FinalRec {
                tx: Vec::new(),
                excess: built.excess.to_vec(),
                s3: built.i2.clone(),
                proof: None,
            }),
            kernel_height: None,
            conflict_height: None,
            conflict_from_archive: false,
            dead: false,
            broadcasts: (0, 0, 0),
            invoice: true,
            late: false,
            delivery: None,
            armed_sel: None,
            held: None,
            by_search: false,
            released: false,
            direct: false,
        };
        // the signed I2 exists only in memory until this returns
        self.commit_sealed(Event::InvoicePaid(Box::new(rec)))?;
        Ok((op, built.i2))
    }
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
    /// 0.5.2: brought back from the owner's contact book; only shown.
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
    replaces: Option<OpId>,
    not_a_repeat: bool,
    proof_to: Option<[u8; 32]>,
    late: bool,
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
            .keychain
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
        };
        core.st.outputs.insert(state::hex(&commit.0), rec);
        Ok(())
    }

    #[test]
    fn a_planted_match_is_refused_and_nothing_is_written() -> Result<(), String> {
        let sim = Sim::new();
        let mut core = wallet(&sim)?;
        let (branch, index) = core.st.branch.peek().ok_or("no branch")?;
        let next = KeyPath::Branch { account: 0, branch, index }.to_identifier();
        plant(&mut core, &next, GRIN)?;
        let drafts = core.st.drafts.len();
        // the invoice would make exactly the planted output
        assert_eq!(core.invoice_issue(GRIN, None).err(), Some(CoreError::RepeatedCommitment));
        // nothing was handed out: the same path is still next, no draft
        assert_eq!(core.st.branch.peek(), Some((branch, index)));
        assert_eq!(core.st.drafts.len(), drafts);
        // another amount makes another commitment and goes through
        core.invoice_issue(2_000_000_000, None).map_err(|e| format!("{e:?}"))?;
        assert_ne!(core.st.branch.peek(), Some((branch, index)));

        // the same check covers a stateless key
        let stateless = KeyPath::stateless_random(0).map_err(|e| format!("{e:?}"))?.to_identifier();
        plant(&mut core, &stateless, GRIN)?;
        assert_eq!(core.refuse_known_commitment(&stateless, GRIN), Err(CoreError::RepeatedCommitment));
        assert_eq!(core.refuse_known_commitment(&stateless, 3_000_000_000), Ok(()));
        Ok(())
    }

    /// Audit item 5: a failed generator of the key ledger reaches the caller
    /// as `CoreError::Rng`, the same error the stateless path gives.
    #[test]
    fn a_failed_generator_is_an_rng_error() {
        assert_eq!(ledger_error(fly_paycore_keys::ledger::LedgerError::Rng), CoreError::Rng);
        let st = fly_paycore_keys::ledger::BranchState::default();
        let refused = st.fresh_branch_with(&[], |_| Err(fly_paycore_keys::ledger::LedgerError::Rng));
        assert_eq!(refused.map_err(ledger_error), Err(CoreError::Rng));
        let stateless = KeyPath::stateless_with(0, |_| Err(fly_paycore_keys::path::RngError));
        assert_eq!(stateless.map_err(|_| CoreError::Rng), Err(CoreError::Rng));
    }
}
