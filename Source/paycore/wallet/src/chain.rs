//! Facts of the chain: the tip, branches, advance, rollback, reanchoring and the search for earlier outputs.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;
use std::collections::HashSet;

fn check_archive_rows(rows: impl IntoIterator<Item = ([u8; 33], u64)>) -> Result<(), CoreError> {
    let mut commitments = HashSet::new();
    let mut positions = HashSet::new();
    for (commit, pos) in rows {
        if !commitments.insert(commit) || !positions.insert(pos) {
            return Err(CoreError::Refused("a duplicate archive output or position"));
        }
    }
    Ok(())
}

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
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

    pub(crate) fn rewind_outputs(&self, outputs: &[(Commitment, RangeProof, u64, bool)], birth: Option<u64>) -> Result<Vec<FoundOut>, CoreError> {
        if outputs.is_empty() {
            return Ok(Vec::new());
        }
        let scanner = scan::OutputRewinder::new(&self.keychain, birth.map(|h| (self.network, h)));
        let state = &self.st;
        let scan_slice = |slice: &[(Commitment, RangeProof, u64, bool)]| -> Result<Vec<FoundOut>, CoreError> {
            let mut found = Vec::new();
            for (commit, proof, pos, coinbase) in slice {
                let owned = scanner.rewind(*commit, *proof)
                    .map_err(|_| CoreError::Refused("unsupported or invalid output proof"))?;
                if let Some(f) = owned {
                    found.push(FoundOut {
                        commit: commit.0.to_vec(),
                        key_id: f.key_id.to_bytes().to_vec(),
                        value: f.amount,
                        coinbase: *coinbase,
                        pos: *pos,
                    });
                } else if birth.is_none() && !state.outputs.is_empty() && state.known_output(&commit.0).is_some() {
                    // The archive says the commitment is live. A failed
                    // rewind here must not become evidence of a spend.
                    return Err(CoreError::Refused("an archive proof does not open a known output"));
                }
            }
            Ok(found)
        };
        // An archive does not authenticate individual creation heights. Try both
        // proof formats, sharing the read-only scanner and retaining PMMR order.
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
        fly_debug_log::dlog!(Wallet, Debug, "chain: advance to {} with {} outputs", a.height, a.outputs.len());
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
    pub(crate) fn after_outputs_found(&mut self) -> Result<(), CoreError> {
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
    pub(crate) fn pass_standard_keys_used_elsewhere(&mut self) -> Result<(), CoreError> {
        // Another wallet of these words gives out the same numbers at the same
        // time: a step ahead would be taken by both. Random branches part them
        // for good (ADR-075).
        // A repeat far behind the counter was answered before: by the owner's
        // word that the other wallet is gone ([`Core::standard_keys_return`]).
        if self.st.branch.legacy_next().is_some_and(|next| {
            next < fly_paycore_keys::ledger::LEGACY_RESERVED
                && self.st.standard_key_given_twice(next.saturating_sub(fly_paycore_keys::ledger::LEGACY_MARGIN))
        }) {
            self.commit_sealed(Event::LegacyCounter { next: fly_paycore_keys::ledger::LEGACY_RESERVED })?;
            self.keys_elsewhere = true;
            return Ok(());
        }
        let Some(highest) = self.st.standard_index_used_elsewhere() else {
            return Ok(());
        };
        let next = fly_paycore_keys::ledger::legacy_after_search(Some(highest));
        self.commit_sealed(Event::LegacyCounter { next })?;
        self.keys_elsewhere = true;
        Ok(())
    }

    /// Whether, in this opening, standard keys of these
    /// words were found on the chain that this wallet did not hand out:
    /// the same words are used in another wallet too. The counter has been
    /// moved past them; the owner is told not to keep both open.
    pub fn standard_keys_used_elsewhere(&self) -> bool {
        self.keys_elsewhere
    }

    /// Whether new outputs take the standard keys `m/0/0/n` now. Until
    /// then (a restore or a wallet of 0.5.2B before the chain is followed to
    /// the top and the search is over) they come from a branch, and moving
    /// outputs onto the standard keys has to wait. Once they have ended
    /// ([`Core::standard_keys_ended`]) it cannot be done at all.
    pub fn standard_keys_ready(&self) -> bool {
        self.st.branch.peek_legacy().is_some()
    }

    /// Whether this wallet gives out no standard keys any more: another wallet
    /// of the same words was found giving out the same ones, or they ran out.
    pub fn standard_keys_ended(&self) -> bool {
        self.st.branch.legacy_next().is_some() && self.st.branch.peek_legacy().is_none()
    }

    /// Where the standard keys would begin after a return, if there are any left.
    fn standard_keys_after_return(&self) -> Option<u32> {
        let highest = self.st.highest_standard_index().max(self.st.highest_recorded_standard_index());
        Some(fly_paycore_keys::ledger::legacy_after_restore(highest))
            .filter(|next| *next < fly_paycore_keys::ledger::LEGACY_RESERVED)
    }

    /// Whether [`Core::standard_keys_return`] could be asked for.
    pub fn standard_keys_can_return(&self) -> bool {
        self.standard_keys_ended() && self.standard_keys_after_return().is_some()
    }

    /// The owner says that the other wallet of these words is not used any
    /// more: standard keys are given out again, far past every one seen so far
    /// (ADR-075). Written with the events of a recovery, which forget the
    /// counter, so earlier versions read the journal. They also close every
    /// payment that is not over, so with one under way this is refused. A stop
    /// between the two leaves the random keys in use.
    pub fn standard_keys_return(&mut self) -> Result<(), CoreError> {
        if !self.standard_keys_ended() {
            return Err(CoreError::Refused("the standard keys are in use"));
        }
        if self.st.tip.is_none() || self.st.old_search_running() {
            return Err(CoreError::Refused("the search for old outputs is not over"));
        }
        if self.st.payments_under_way() {
            return Err(CoreError::Refused("payments are still under way"));
        }
        let next = self.standard_keys_after_return().ok_or(CoreError::Refused("no standard keys are left"))?;
        let seen = self.st.branches_on_chain();
        let branch = self.st.branch.fresh_branch_avoiding(&seen).map_err(ledger_error)?;
        self.commit_sealed(Event::Recovery { branch })?;
        self.commit_sealed(Event::LegacyCounter { next })?;
        self.keys_elsewhere = false;
        Ok(())
    }

    /// Make the counter of standard keys known once the wallet knows what
    /// its words were given before: it has a tip, the caller has followed
    /// the chain up to the top, and no search for old outputs is under way.
    /// The counter then starts past the highest standard key of the seed seen
    /// so far, spent or not, with a wide margin: keys handed out before for
    /// payments not yet in a block, and keys whose outputs were spent before
    /// the search could see them (ADR-075). The wallet's own records count as well: a
    /// second recovery would otherwise hand out again what was promised after
    /// the first. `true` if it was set now. A wallet made
    /// from new words is given its counter at creation instead
    /// ([`Core::standard_keys_from`] with 0).
    pub fn standard_keys_settle(&mut self) -> Result<bool, CoreError> {
        if self.st.branch.legacy_next().is_some() || self.st.old_search_running() || self.st.tip.is_none() {
            return Ok(false);
        }
        use fly_paycore_keys::ledger::{legacy_after_restore, legacy_after_search, LEGACY_RESERVED};
        let recorded = self.st.highest_recorded_standard_index();
        let highest = self.st.highest_standard_index().max(recorded);
        let next = if self.st.standard_key_given_twice(0) {
            self.keys_elsewhere = true;
            LEGACY_RESERVED
        } else if recorded.is_some() {
            // an older copy of this very journal: it knows what it gave out
            // up to the copy, spent or not
            legacy_after_search(highest)
        } else {
            legacy_after_restore(highest)
        };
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

    pub(crate) fn leave_a_branch_used_elsewhere(&mut self) -> Result<(), CoreError> {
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
        fly_debug_log::dlog!(Wallet, Info, "chain: roll back to {height}");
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
        fly_debug_log::dlog!(Wallet, Info, "chain: new anchor at {height}");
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
            check_archive_rows(bare.iter().copied())?;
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
        } else {
            check_archive_rows(p.outputs.iter().map(|(commit, _, pos, _)| (commit.0, *pos)))?;
            // The anchor height is not the creation height of its individual live outputs.
            found = self.rewind_outputs(&p.outputs, None)?;
        }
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
}
