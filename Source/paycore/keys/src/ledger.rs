//! The instance branch and its counter, and the counter of the standard
//! paths `m/a/0/n` of grin-wallet. The wallet keeps this state in its own
//! journal events and replays it through the `note_*` methods.
//!
//! The counter of standard paths is not random: after a restore from the
//! words or from an older copy it would start again where the copy left off.
//! So it is *unknown* until the wallet says what was handed out before
//! ([`BranchState::legacy_raise`], after the search for old outputs), it is
//! forgotten again when a rollback or move is detected
//! ([`BranchState::legacy_forget`]), and while it is unknown no standard path
//! is handed out at all. It never goes down, and it stops at
//! [`LEGACY_RESERVED`]: above that begin the parents of branches.
//!
//! A path that was handed out is never handed out twice (invariant K7): a
//! journal that lost the record afterwards is caught by the tail guard and
//! continues on a new random branch (K15, K16).
use crate::path::KeyPath;

/// Paths `m/a/0/n` the counter jumps over after a restore: keys handed out
/// before it for payments not yet in a block (step 3 of the move to the
/// standard keys).
pub const LEGACY_MARGIN: u32 = 1000;
/// Paths `m/a/0/n` the counter jumps over when it is made known after a
/// restore (ADR-075). The search sees only outputs that still exist: keys above
/// the highest of them may have been used and spent. Handing one out again with
/// the same amount would repeat an old commitment, and the old payment could be
/// sent once more.
pub const LEGACY_UNSEEN: u32 = 16_384;
/// Branches one journal will open before refusing. The specification budgets
/// about a hundred per seed; this is a hard stop far above that.
pub const MAX_BRANCHES: usize = 4096;
/// Branch count from which [`BranchState::budget_exceeded`] reports true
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
    /// The state or a record does not follow the ledger's rules.
    Corrupt,
    /// The random generator of the operating system failed.
    Rng,
    /// The journal already opened [`MAX_BRANCHES`] branches.
    TooManyBranches,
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
/// The wallet passes only indexes below [`LEGACY_RESERVED`]; a key
/// another wallet handed out above it does not move the counter.
pub fn legacy_after_search(highest_found: Option<u32>) -> u32 {
    let past = highest_found.map_or(0, |h| h.saturating_add(1));
    past.saturating_add(LEGACY_MARGIN).min(LEGACY_RESERVED)
}

/// The counter when it is made known: like [`legacy_after_search`], with
/// [`LEGACY_UNSEEN`] for the keys whose outputs are spent and left no trace.
pub fn legacy_after_restore(highest_found: Option<u32>) -> u32 {
    let past = highest_found.map_or(0, |h| h.saturating_add(1));
    past.saturating_add(LEGACY_UNSEEN).min(LEGACY_RESERVED)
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
        random_branch(&self.branches, seen, fill)
    }

    /// Record that a branch was opened (for a layer that embeds the ledger
    /// in its own frames).
    pub fn note_branch(&mut self, branch: u32) -> Result<(), LedgerError> {
        if self.branches.contains(&branch) || self.branches.len() >= MAX_BRANCHES {
            return Err(LedgerError::Corrupt);
        }
        self.branches.push(branch);
        self.next_index = 0;
        Ok(())
    }

    /// Record that `(branch, index)` was handed out: only the next index of
    /// the current branch.
    pub fn note_issued(&mut self, branch: u32, index: u32) -> Result<(), LedgerError> {
        if self.current() != Some(branch) || index != self.next_index {
            return Err(LedgerError::Corrupt);
        }
        self.next_index = index.checked_add(1).ok_or(LedgerError::Corrupt)?;
        Ok(())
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
            s.note_branch(r.u32().ok_or(LedgerError::Corrupt)?)?;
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
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn os_random(b: &mut [u8; 4]) -> Result<(), LedgerError> {
    getrandom::getrandom(b).map_err(|_| LedgerError::Rng)
}

fn random_branch(
    opened: &[u32],
    seen: &[u32],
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
        if v >= LEGACY_RESERVED && !opened.contains(&v) && !seen.contains(&v) {
            return Ok(v);
        }
    }
    Err(LedgerError::Rng)
}
