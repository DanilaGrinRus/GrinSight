//! Facts of the chain: the tip, branches, advance, rollback, reanchoring and the search for earlier outputs.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;
use fly_paycore_keys::quick::QUICK_LEN;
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

/// Standard keys left out by a wallet that did not search the whole chain. New
/// keys are random and none of these: the count only tells whether the same
/// words are in use elsewhere.
const UNSEEN_KEYS: u32 = 8_000;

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
        let scanner = scan::OutputRewinder::new(self.money.key()?, birth.map(|h| (self.network, h)));
        let state = &self.st;
        let scan_slice = |slice: &[(Commitment, RangeProof, u64, bool)]| -> Result<Vec<FoundOut>, CoreError> {
            let mut found = Vec::new();
            for (commit, proof, pos, coinbase) in slice {
                // no block has less than a whole proof
                let quick = proof.proof.get(..proof.plen).and_then(|bytes| <&[u8; QUICK_LEN]>::try_from(bytes).ok()).filter(|_| birth.is_none());
                let owned = quick.map_or_else(|| scanner.rewind(*commit, *proof), |quick| scanner.rewind_quick(*commit, quick))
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
        let strange = self.st.given_out_elsewhere(&found);
        self.commit_plain(Event::Advance {
            height: a.height,
            hash: a.hash.to_vec(),
            found,
            spent: a.inputs.iter().map(|c| c.0.to_vec()).collect(),
            kernels: a.kernels.iter().map(|c| c.0.to_vec()).collect(),
            v_delta: Vec::new(),
        })?;
        self.keys_elsewhere |= strange;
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
        let Some(highest) = self.st.standard_index_used_elsewhere() else {
            return Ok(());
        };
        let next = fly_paycore_keys::ledger::legacy_after_search(Some(highest));
        self.commit_sealed(Event::LegacyCounter { next })?;
        self.keys_elsewhere = true;
        Ok(())
    }

    /// Whether a coin of this wallet that was spent before is on the chain
    /// again. The old transaction can take it: the next payment spends it first.
    pub fn coin_returned(&self) -> bool {
        self.st.coin_returned()
    }

    /// Whether, in this opening, standard keys of these
    /// words were found on the chain that this wallet did not hand out:
    /// the same words are used in another wallet too. The counter has been
    /// moved past them; the owner is told not to keep both open.
    pub fn standard_keys_used_elsewhere(&self) -> bool {
        self.keys_elsewhere
    }

    /// Whether older outputs on other keys can be moved onto standard ones
    /// now: the wallet has followed the chain and its search is over, so it
    /// knows them all. New outputs take standard keys always (ADR-075).
    pub fn standard_keys_ready(&self) -> bool {
        self.st.tip.is_some() && !self.st.old_search_running()
    }

    /// Make the counter of standard keys known once the wallet knows what
    /// its words were given before: it has a tip, the caller has followed
    /// the chain up to the top, and no search for old outputs is under way.
    /// The counter then starts past the highest standard key of the seed seen
    /// so far, spent or not, with the margin for keys handed out before for
    /// payments not yet in a block. The wallet's own records count as well: a
    /// second recovery would otherwise hand out again what was promised after
    /// the first. `true` if it was set now. A wallet made
    /// from new words is given its counter at creation instead
    /// ([`Core::standard_keys_from`] with 0).
    pub fn standard_keys_settle(&mut self) -> Result<bool, CoreError> {
        if self.st.branch.legacy_next().is_some() || self.st.old_search_running() || self.st.tip.is_none() {
            return Ok(false);
        }
        let highest = self.st.highest_standard_index().max(self.st.highest_recorded_standard_index());
        let mut next = fly_paycore_keys::ledger::legacy_after_search(highest);
        // The date may be wrong, and keys used before it were not seen
        if self.st.born.is_some() {
            next = next.saturating_add(UNSEEN_KEYS).min(fly_paycore_keys::ledger::LEGACY_RESERVED);
        }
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
            height, hash: hash.to_vec(), since: self.st.tip.clone(), extends: Some(false), settled: true, deep: false, recall: true,
        })
    }

    /// The same when the chain layer has another block where the wallet stood.
    /// What was mined less than [`R_SETTLED`](crate::R_SETTLED) below may have been
    /// on the branch that was left, and is not confirmed until it is met again.
    pub fn chain_reanchor_forked(&mut self, height: u64, hash: [u8; 32]) -> Result<(), CoreError> {
        fly_debug_log::dlog!(Wallet, Info, "chain: new anchor at {height} after a change of branch");
        self.commit_plain(Event::Reanchor {
            height, hash: hash.to_vec(), since: self.st.tip.clone(), extends: Some(false), settled: true, deep: true, recall: false,
        })
    }

    /// Re-anchor after the chain layer proved the previous wallet (height,
    /// hash) is an ancestor of this strictly newer archive header.
    pub fn chain_reanchor_extending(&mut self, height: u64, hash: [u8; 32]) -> Result<(), CoreError> {
        if !self.st.tip.as_ref().is_some_and(|(old, _)| *old < height) {
            return Err(CoreError::Refused("archive does not extend the previous position"));
        }
        self.commit_plain(Event::Reanchor {
            height, hash: hash.to_vec(), since: self.st.known_up_to(), extends: Some(true), settled: false, deep: false, recall: false,
        })
    }

    // ----- old outputs --------------------------------------------------

    /// Start the search for outputs older than the wallet's blocks, from
    /// the first piece: for a wallet made from an existing seed, and
    /// whenever the user asks.
    pub fn old_search_start(&mut self) -> Result<(), CoreError> {
        self.commit_plain(Event::OldSearch {})
    }

    /// The first search of a restored wallet whose words were not in use before
    /// this block: what was full by then comes without range proofs and is not
    /// fetched from anybody (ADR-088). [`Core::old_search_start`] looks at it later.
    pub fn old_search_start_from(&mut self, month: u32, height: u64, hash: [u8; 32]) -> Result<(), CoreError> {
        self.commit_plain(Event::OldSearchFrom(state::Born { month, height, hash: hash.to_vec(), met: false }))
    }

    /// The month (as 202502) and the block below which no output was ever
    /// looked for, if there is one.
    pub fn searched_from(&self) -> Option<(u32, u64)> {
        self.st.born.as_ref().map(|born| (born.month, born.height))
    }

    /// Whether a wallet searched from a date has met no coin of its own, in the
    /// search or in the blocks: the sign that the date may be wrong.
    pub fn never_had_money(&self) -> bool {
        self.st.born.as_ref().is_some_and(|born| !born.met)
    }

    /// Where the search stands; `None` if none was ever asked for.
    pub fn old_search(&self) -> Option<OldProgress> {
        self.st.old.as_ref().map(|s| OldProgress {
            next: s.next,
            pieces: s.pieces,
            found: s.found,
            gone: s.gone,
            whole: s.whole,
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
            if self.st.old.as_ref().is_some_and(|search| search.whole) && p.outputs.iter().any(|(_, proof, _, _)| proof.plen == QUICK_LEN) {
                return Err(CoreError::Refused("a quick piece in a search by whole range proofs"));
            }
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
