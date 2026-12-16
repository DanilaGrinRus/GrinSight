//! The instance branch and its counter, kept in the journal, and the
//! counter of the standard paths `m/a/0/n` of grin-wallet.
//!
//! A standard path is handed out the same way, with a [`Sealed`] receipt, but
//! its counter is not random: after a restore from the words or from an older
//! copy it would start again where the copy left off. So the counter is
//! *unknown* until the wallet says what was handed out before ([`BranchState::
//! legacy_raise`], after the search for old outputs), it is forgotten again
//! when a rollback or move is detected ([`KIND_RECOVERY`]), and while it is
//! unknown no standard path is handed out at all. It never goes down, and it
//! stops at [`LEGACY_RESERVED`]: above that begin the parents of branches.
//!
//! A path `m/a/0/branch/index` is handed out together with a [`Sealed`]
//! receipt: the journal frame recording it is durable and the tail guard
//! covers it. Only then may the output it derives be shown to anyone. A path
//! whose frame was lost in a crash was never returned, so its index may be
//! handed out again; a path that was returned is never handed out twice
//! (invariant K7), because a journal that lost the frame afterwards is caught
//! by the guard and continues on a new random branch (K15, K16).
use crate::path::KeyPath;
use fly_paycore_store::{
    CommitError, Dir, Frame, Guard, GuardCheck, Identity, OpenError, RootKey, Sealed, Store,
    KIND_RECOVERY,
};

/// Frame kind: a new branch was opened. Body: branch id.
pub const KIND_BRANCH_OPEN: u8 = 0x10;
/// Frame kind: a path was handed out. Body: branch id, index, account, tag.
pub const KIND_PATH_ISSUED: u8 = 0x11;
/// Frame kind: a standard path `m/a/0/n` was handed out. Body: index,
/// account, tag.
pub const KIND_LEGACY_ISSUED: u8 = 0x12;
/// Frame kind: the counter of standard paths is known to be at least this.
/// Body: the next index.
pub const KIND_LEGACY_RAISE: u8 = 0x13;
/// Paths `m/a/0/n` the counter jumps over after a restore: keys handed out
/// before it for payments not yet in a block (step 3 of the move to the
/// standard keys).
pub const LEGACY_MARGIN: u32 = 1000;
/// Longest caller tag stored with an issued path.
pub const MAX_TAG_LEN: usize = 64;
/// Branches one journal will open before refusing. The specification budgets
/// about a hundred per seed; this is a hard stop far above that.
pub const MAX_BRANCHES: usize = 4096;
/// Branch count from which [`PathLedger::branch_budget_exceeded`] reports true
/// (Level 5: collision risk budget of k <= 100 branches per seed).
pub const BRANCH_BUDGET: usize = 100;
/// New branches are never drawn below this value. Sequential legacy keys
/// `m/a/0/n` live in this range, and the key `m/a/0/B` of a legacy index `B`
/// is also the parent of branch `B`: keeping the two apart keeps every
/// branch parent from being a key grin-wallet may hand out for a coin.
pub const LEGACY_RESERVED: u32 = 0x1_0000;

/// New branches take 31 random bits: `m/a/0/branch/index` stays a
/// non-hardened path. Branches drawn by earlier versions with bit 31 set
/// are still recognised, spent and continued.
pub const BRANCH_MASK: u32 = 0x7fff_ffff;

/// Why a path may not be handed out now.
#[derive(Debug, PartialEq, Eq)]
pub enum IssueRefused {
    /// The counter of standard paths `m/a/0/n` is not known: a journal of
    /// an earlier version, or a restore whose search for old outputs is not
    /// over. Nothing is handed out until it is.
    CounterUnknown,
    /// A standard path that is not the next one of the counter.
    LegacyNotNext,
    /// The counter reached [`LEGACY_RESERVED`]: the next index would be the
    /// parent of a branch.
    LegacyExhausted,
    /// The legacy index equals a branch this journal opened: that key is the
    /// parent of the branch.
    LegacyIsBranchParent,
    /// A branch path that is not the next one of the current branch.
    NotNext,
    /// A path of another account.
    OtherAccount,
}

/// Why the ledger refused.
#[derive(Debug)]
pub enum LedgerError {
    /// The journal could not be opened or created.
    Open(OpenError),
    /// A frame could not be committed.
    Commit(CommitError),
    /// The journal content does not follow the ledger's rules.
    Corrupt,
    /// The random generator of the operating system failed.
    Rng,
    /// The branch has no indices left; reopen the wallet on a new branch.
    BranchExhausted,
    /// The journal already opened [`MAX_BRANCHES`] branches.
    TooManyBranches,
    /// The tag is longer than [`MAX_TAG_LEN`].
    TagTooLong,
    /// The counter of standard paths is not known yet.
    CounterUnknown,
    /// The counter of standard paths reached [`LEGACY_RESERVED`].
    LegacyExhausted,
}

impl From<OpenError> for LedgerError {
    fn from(e: OpenError) -> Self {
        LedgerError::Open(e)
    }
}
impl From<CommitError> for LedgerError {
    fn from(e: CommitError) -> Self {
        LedgerError::Commit(e)
    }
}

/// Branch state: every branch this journal ever opened, oldest first, the
/// next free index of the last one, and the next standard index `m/a/0/n`
/// once it is known.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BranchState {
    branches: Vec<u32>,
    next_index: u32,
    /// `None`: not known; no standard path may be handed out. At most
    /// [`LEGACY_RESERVED`], which means exhausted.
    legacy_next: Option<u32>,
}

/// The counter after the search for old outputs: past the highest standard
/// index found on the chain, and [`LEGACY_MARGIN`] further for keys handed
/// out before the restore whose payments are not in a block yet.
/// 0.5.3B: the wallet passes only indexes below [`LEGACY_RESERVED`]; a key
/// another wallet handed out above it does not move the counter.
pub fn legacy_after_search(highest_found: Option<u32>) -> u32 {
    let past = highest_found.map_or(0, |h| h.saturating_add(1));
    past.saturating_add(LEGACY_MARGIN).min(LEGACY_RESERVED)
}

impl BranchState {
    /// The branch paths are currently handed out from.
    pub fn current(&self) -> Option<u32> {
        self.branches.last().copied()
    }

    /// Every branch opened by this journal, oldest first.
    pub fn branches(&self) -> &[u32] {
        &self.branches
    }

    /// Index the next issued path will get.
    pub fn next_index(&self) -> u32 {
        self.next_index
    }

    /// Whether this journal opened more branches than the risk budget
    /// [`BRANCH_BUDGET`] allows. The owner is told; paths are still handed
    /// out up to [`MAX_BRANCHES`].
    pub fn budget_exceeded(&self) -> bool {
        self.branches.len() > BRANCH_BUDGET
    }

    /// The `(branch, index)` the next issued path will have.
    pub fn peek(&self) -> Option<(u32, u32)> {
        let branch = self.current()?;
        if self.next_index == u32::MAX {
            return None;
        }
        Some((branch, self.next_index))
    }

    /// The counter of standard paths `m/a/0/n`: `None` while unknown;
    /// [`LEGACY_RESERVED`] when exhausted.
    pub fn legacy_next(&self) -> Option<u32> {
        self.legacy_next
    }

    /// The standard index the next issued path will get, if one may be
    /// handed out now. An index that is the parent of a branch this journal
    /// opened is stepped over, never handed out.
    pub fn peek_legacy(&self) -> Option<u32> {
        (self.legacy_next?..LEGACY_RESERVED).find(|index| self.check_legacy_index(*index).is_ok())
    }

    /// Check that `path` may be handed out now by a journal of `account`.
    ///
    /// A branch path must be the next one of the current branch; a stateless
    /// path is always new; a standard path must be the next of a known,
    /// unexhausted counter and must not be the parent of a branch.
    pub fn check_issue(&self, account: u32, path: &KeyPath) -> Result<(), IssueRefused> {
        if path.account() != account {
            return Err(IssueRefused::OtherAccount);
        }
        match *path {
            KeyPath::Branch { branch, index, .. } => {
                if self.peek() == Some((branch, index)) {
                    Ok(())
                } else {
                    Err(IssueRefused::NotNext)
                }
            }
            KeyPath::Stateless { .. } => Ok(()),
            KeyPath::Legacy { index, .. } => {
                let next = self.legacy_next.ok_or(IssueRefused::CounterUnknown)?;
                if next >= LEGACY_RESERVED {
                    return Err(IssueRefused::LegacyExhausted);
                }
                if self.peek_legacy() == Some(index) {
                    return Ok(());
                }
                if index == next {
                    self.check_legacy_index(index)?;
                }
                Err(IssueRefused::LegacyNotNext)
            }
        }
    }

    /// A standard index must not equal a branch this journal opened: the key
    /// `m/a/0/B` is the parent of branch `B`. New branches are drawn at or
    /// above [`LEGACY_RESERVED`]; the check stands for anything older.
    pub fn check_legacy_index(&self, index: u32) -> Result<(), IssueRefused> {
        if self.branches.contains(&index) {
            Err(IssueRefused::LegacyIsBranchParent)
        } else {
            Ok(())
        }
    }

    /// A random branch identifier this journal has not used.
    pub fn fresh_branch(&self) -> Result<u32, LedgerError> {
        self.fresh_branch_avoiding(&[])
    }

    /// A random branch identifier that neither this journal nor any output in
    /// `seen` (branches found on the chain for this seed) uses.
    pub fn fresh_branch_avoiding(&self, seen: &[u32]) -> Result<u32, LedgerError> {
        self.fresh_branch_with(seen, os_random)
    }

    /// [`BranchState::fresh_branch_avoiding`] with the given generator. A
    /// failing generator, or one that keeps giving values that cannot be
    /// used, is [`LedgerError::Rng`]: there is no fallback branch and no
    /// counter.
    pub fn fresh_branch_with(
        &self,
        seen: &[u32],
        fill: impl FnMut(&mut [u8; 4]) -> Result<(), LedgerError>,
    ) -> Result<u32, LedgerError> {
        if self.branches.len() >= MAX_BRANCHES {
            return Err(LedgerError::TooManyBranches);
        }
        let mut taken = self.branches.clone();
        taken.extend_from_slice(seen);
        random_branch(&taken, fill)
    }

    /// Record that a branch was opened (for a layer that embeds the ledger
    /// in its own frames).
    pub fn note_branch(&mut self, branch: u32) -> Result<(), LedgerError> {
        self.open_branch(branch)
    }

    /// Record that `(branch, index)` was handed out.
    pub fn note_issued(&mut self, branch: u32, index: u32) -> Result<(), LedgerError> {
        self.issued(branch, index)
    }

    /// Record that the standard path `m/a/0/index` was handed out: only the
    /// one [`BranchState::peek_legacy`] names.
    pub fn note_legacy_issued(&mut self, index: u32) -> Result<(), LedgerError> {
        if self.peek_legacy() != Some(index) {
            return Err(LedgerError::Corrupt);
        }
        self.legacy_next = Some(index.checked_add(1).ok_or(LedgerError::Corrupt)?);
        Ok(())
    }

    /// The counter of standard paths is at least `next` (at most
    /// [`LEGACY_RESERVED`]). An unknown counter becomes known; a known one
    /// never goes down.
    pub fn legacy_raise(&mut self, next: u32) -> Result<(), LedgerError> {
        if next > LEGACY_RESERVED {
            return Err(LedgerError::Corrupt);
        }
        self.legacy_next = Some(self.legacy_next.map_or(next, |now| now.max(next)));
        Ok(())
    }

    /// Forget the counter of standard paths: a rollback or move was found,
    /// and what was handed out before is not known until the search for old
    /// outputs is over.
    pub fn legacy_forget(&mut self) {
        self.legacy_next = None;
    }

    fn open_branch(&mut self, branch: u32) -> Result<(), LedgerError> {
        if self.branches.contains(&branch) || self.branches.len() >= MAX_BRANCHES {
            return Err(LedgerError::Corrupt);
        }
        self.branches.push(branch);
        self.next_index = 0;
        Ok(())
    }

    fn issued(&mut self, branch: u32, index: u32) -> Result<(), LedgerError> {
        if self.current() != Some(branch) || index != self.next_index {
            return Err(LedgerError::Corrupt);
        }
        self.next_index = index.checked_add(1).ok_or(LedgerError::Corrupt)?;
        Ok(())
    }

    /// Apply one journal frame. Frames of kinds the ledger does not own are
    /// reported as `Ok(false)` and left to the caller.
    pub fn apply(&mut self, frame: &Frame) -> Result<bool, LedgerError> {
        let mut r = Bytes(&frame.body);
        match frame.kind {
            KIND_BRANCH_OPEN | KIND_RECOVERY => {
                let branch = r.u32().ok_or(LedgerError::Corrupt)?;
                if !r.is_empty() {
                    return Err(LedgerError::Corrupt);
                }
                self.open_branch(branch)?;
                if frame.kind == KIND_RECOVERY {
                    self.legacy_forget();
                }
                Ok(true)
            }
            KIND_LEGACY_ISSUED => {
                let index = r.u32().ok_or(LedgerError::Corrupt)?;
                let _account = r.u32().ok_or(LedgerError::Corrupt)?;
                if r.len() > MAX_TAG_LEN {
                    return Err(LedgerError::Corrupt);
                }
                self.note_legacy_issued(index)?;
                Ok(true)
            }
            KIND_LEGACY_RAISE => {
                let next = r.u32().ok_or(LedgerError::Corrupt)?;
                if !r.is_empty() {
                    return Err(LedgerError::Corrupt);
                }
                self.legacy_raise(next)?;
                Ok(true)
            }
            KIND_PATH_ISSUED => {
                let branch = r.u32().ok_or(LedgerError::Corrupt)?;
                let index = r.u32().ok_or(LedgerError::Corrupt)?;
                let _account = r.u32().ok_or(LedgerError::Corrupt)?;
                if r.len() > MAX_TAG_LEN {
                    return Err(LedgerError::Corrupt);
                }
                self.issued(branch, index)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Serialise for a checkpoint.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // bounded by MAX_BRANCHES, so the count always fits
        out.extend_from_slice(
            &u32::try_from(self.branches.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for b in &self.branches {
            out.extend_from_slice(&b.to_le_bytes());
        }
        out.extend_from_slice(&self.next_index.to_le_bytes());
        // absent while unknown: a state of an earlier version encodes to the
        // same bytes (golden journals)
        if let Some(next) = self.legacy_next {
            out.extend_from_slice(&next.to_le_bytes());
        }
        out
    }

    /// Parse a checkpoint. Trailing bytes, duplicate branches and absurd
    /// counts are rejected.
    pub fn decode(bytes: &[u8]) -> Result<BranchState, LedgerError> {
        let mut r = Bytes(bytes);
        let n = usize::try_from(r.u32().ok_or(LedgerError::Corrupt)?)
            .map_err(|_| LedgerError::Corrupt)?;
        if n > MAX_BRANCHES {
            return Err(LedgerError::Corrupt);
        }
        let mut s = BranchState::default();
        for _ in 0..n {
            s.open_branch(r.u32().ok_or(LedgerError::Corrupt)?)?;
        }
        s.next_index = r.u32().ok_or(LedgerError::Corrupt)?;
        if !r.is_empty() {
            s.legacy_raise(r.u32().ok_or(LedgerError::Corrupt)?)?;
        }
        if !r.is_empty() {
            return Err(LedgerError::Corrupt);
        }
        Ok(s)
    }
}

struct Bytes<'a>(&'a [u8]);
impl Bytes<'_> {
    fn u32(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*head))
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A path that may now be used: its record is durable and guarded.
#[derive(Debug)]
pub struct Issued {
    /// The path.
    pub path: KeyPath,
    /// Proof of the durable, guarded journal frame.
    pub sealed: Sealed,
}

/// What happened while opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenReport {
    /// Outcome of the tail-guard check.
    pub guard: GuardCheck,
    /// Whether a new branch was opened during this call (rollback, move, or
    /// a creation that had not got as far as its first branch).
    pub new_branch: bool,
}

/// The journal with the branch ledger on top.
pub struct PathLedger<D: Dir, G: Guard> {
    store: Store<D, G>,
    state: BranchState,
}

fn os_random(b: &mut [u8; 4]) -> Result<(), LedgerError> {
    getrandom::getrandom(b).map_err(|_| LedgerError::Rng)
}

fn random_branch(
    taken: &[u32],
    mut fill: impl FnMut(&mut [u8; 4]) -> Result<(), LedgerError>,
) -> Result<u32, LedgerError> {
    // 31 bits from the operating system; a value this journal already used,
    // or one in the legacy range, is drawn again. Sixteen consecutive repeats
    // do not happen with a working generator, and there is no fallback.
    for _ in 0..16 {
        let mut b = [0u8; 4];
        fill(&mut b)?;
        // 31 bits: the branch stays a non-hardened component like every
        // other index of the path, and k branches drawn for one seed meet
        // with probability about k^2 / 2^32 (birthday bound over 2^31).
        let v = u32::from_le_bytes(b) & BRANCH_MASK;
        if v >= LEGACY_RESERVED && !taken.contains(&v) {
            return Ok(v);
        }
    }
    Err(LedgerError::Rng)
}

impl<D: Dir, G: Guard> PathLedger<D, G> {
    /// Create a wallet journal and open its first branch.
    pub fn create(dir: D, guard: G, root: &RootKey, id: Identity) -> Result<Self, LedgerError> {
        let store = Store::create(dir, guard, root, id)?;
        let mut ledger = PathLedger {
            store,
            state: BranchState::default(),
        };
        ledger.open_new_branch(false)?;
        Ok(ledger)
    }

    /// Open a wallet journal. After a detected rollback or move, and when no
    /// branch exists yet, a new random branch is opened before returning.
    pub fn open(
        dir: D,
        guard: G,
        root: &RootKey,
        id: Identity,
    ) -> Result<(Self, OpenReport), LedgerError> {
        let opened = Store::open(dir, guard, root, id)?;
        let mut state = match opened.snapshot {
            Some(s) => BranchState::decode(&s)?,
            None => BranchState::default(),
        };
        for frame in &opened.frames {
            // Until later stages add their own kinds, every frame is the ledger's.
            if !state.apply(frame)? {
                return Err(LedgerError::Corrupt);
            }
        }
        let mut ledger = PathLedger {
            store: opened.store,
            state,
        };
        let recovery = opened.guard.recovery_required();
        let new_branch = recovery || ledger.state.current().is_none();
        if new_branch {
            ledger.open_new_branch(recovery)?;
        }
        Ok((
            ledger,
            OpenReport {
                guard: opened.guard,
                new_branch,
            },
        ))
    }

    fn open_new_branch(&mut self, recovery: bool) -> Result<(), LedgerError> {
        if self.state.branches.len() >= MAX_BRANCHES {
            return Err(LedgerError::TooManyBranches);
        }
        let branch = self.state.fresh_branch()?;
        let body = branch.to_le_bytes();
        if recovery {
            self.store.commit_recovery(&body)?;
        } else {
            self.store.commit_sealed(KIND_BRANCH_OPEN, &body)?;
        }
        self.state.open_branch(branch)?;
        if recovery {
            // as replaying the recovery frame does
            self.state.legacy_forget();
        }
        Ok(())
    }

    /// Hand out the next path of the current branch for `account`. `tag` is
    /// stored with the record (for example an operation identifier); it must
    /// not contain secrets beyond what the journal already protects.
    pub fn issue(&mut self, account: u32, tag: &[u8]) -> Result<Issued, LedgerError> {
        if tag.len() > MAX_TAG_LEN {
            return Err(LedgerError::TagTooLong);
        }
        let branch = self.state.current().ok_or(LedgerError::Corrupt)?;
        let index = self.state.next_index;
        if index == u32::MAX {
            return Err(LedgerError::BranchExhausted);
        }
        let mut body = Vec::with_capacity(12usize.saturating_add(tag.len()));
        body.extend_from_slice(&branch.to_le_bytes());
        body.extend_from_slice(&index.to_le_bytes());
        body.extend_from_slice(&account.to_le_bytes());
        body.extend_from_slice(tag);
        let sealed = self.store.commit_sealed(KIND_PATH_ISSUED, &body)?;
        self.state.issued(branch, index)?;
        Ok(Issued {
            path: KeyPath::Branch {
                account,
                branch,
                index,
            },
            sealed,
        })
    }

    /// Hand out the next standard path `m/account/0/n`. Refused while the
    /// counter is unknown or exhausted; the path is returned only with the
    /// receipt of its durable, guarded frame.
    pub fn issue_legacy(&mut self, account: u32, tag: &[u8]) -> Result<Issued, LedgerError> {
        if tag.len() > MAX_TAG_LEN {
            return Err(LedgerError::TagTooLong);
        }
        let index = match self.state.legacy_next {
            None => return Err(LedgerError::CounterUnknown),
            Some(_) => self.state.peek_legacy().ok_or(LedgerError::LegacyExhausted)?,
        };
        let mut body = Vec::with_capacity(8usize.saturating_add(tag.len()));
        body.extend_from_slice(&index.to_le_bytes());
        body.extend_from_slice(&account.to_le_bytes());
        body.extend_from_slice(tag);
        let sealed = self.store.commit_sealed(KIND_LEGACY_ISSUED, &body)?;
        self.state.note_legacy_issued(index)?;
        Ok(Issued { path: KeyPath::Legacy { account, index }, sealed })
    }

    /// Make the counter of standard paths known, or move it up: at least
    /// `next` from now on.
    pub fn legacy_raise(&mut self, next: u32) -> Result<Sealed, LedgerError> {
        let mut check = self.state.clone();
        check.legacy_raise(next)?;
        let sealed = self.store.commit_sealed(KIND_LEGACY_RAISE, &next.to_le_bytes())?;
        self.state = check;
        Ok(sealed)
    }

    /// Fold the journal into a snapshot and start a new generation.
    pub fn checkpoint(&mut self) -> Result<Sealed, LedgerError> {
        Ok(self.store.checkpoint(&self.state.encode())?)
    }

    /// Branch state.
    pub fn state(&self) -> &BranchState {
        &self.state
    }

    /// Whether this journal opened more branches than the risk budget allows.
    pub fn branch_budget_exceeded(&self) -> bool {
        self.state.budget_exceeded()
    }
}
