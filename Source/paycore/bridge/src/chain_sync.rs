//! Keeping the wallet with the chain process: `chain_sync`.
//! Moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Follow the chain layer: tell it where the wallet stands and apply
    /// what it says comes next, until it has nothing new, cannot say, or
    /// [`MAX_CHAIN_STEPS`] steps were taken. The wallet's position is read
    /// from the journal before every step, so a step is never applied on
    /// top of anything but the block it was asked for.
    pub(crate) fn chain_sync(&mut self) -> Result<Value, Fail> {
        // until this call has run to "nothing new", the wallet may be behind
        self.at_tip = false;
        if self.core.money_locked() {
            // Own coins are found with the key. The chain process follows the
            // headers by itself; the blocks wait for the password (ADR-098).
            // Letters go on writing to the journal, so it is folded as ever.
            if self.core.journal_frames() >= self.fold_after {
                self.core.checkpoint()?;
            }
            return Ok(json!({ "chain": [], "tip_height": self.core.tip_height(), "more": false, "unknown": false }));
        }
        let feed = self.feed.as_mut().ok_or_else(no_chain)?;
        let clock = self.ports.local.clone();
        let began = clock.now();
        let remaining = || CHAIN_SYNC_BUDGET.saturating_sub(clock.since(began));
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
            let asking = clock.now();
            let answer = feed.next_in_slice(at, budget);
            self.asked.steps_took = self.asked.steps_took.saturating_add(clock.since(asking));
            if matches!(answer, Ok(None)) {
                break true;
            }
            self.asked.steps = self.asked.steps.saturating_add(1);
            let step = answer.and_then(|step| step.ok_or(chain_port::Unknown));
            // steps back that ran out are a branch that was left as well
            let left_branch = self.awaiting_chain_anchor || matches!(step, Ok(Step::ReanchorForked(_)));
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
                        self.vouched = self.vouched.map(|by| by.min(to));
                    } else {
                        self.core.chain_rollback(to)?;
                        self.kernel_history.rolled_back(to);
                        self.vouched = self.vouched.map(|by| by.min(to));
                        rolled_back = rolled_back.saturating_add(1);
                    }
                }
                Ok(Step::ReanchorExtending(tip)) => {
                    self.core.chain_reanchor_extending(tip.height, tip.hash)?;
                    self.kernel_history.clear();
                    reanchored = true;
                }
                Ok(Step::Reanchor(tip) | Step::ReanchorForked(tip)) => {
                    if left_branch {
                        self.core.chain_reanchor_forked(tip.height, tip.hash)?;
                        self.vouched = None;
                    } else {
                        self.core.chain_reanchor(tip.height, tip.hash)?;
                    }
                    self.kernel_history.clear();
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
            while let Some((next, since, whole)) = self.core.old_search().and_then(|s| Some((s.next?, s.since, s.whole))) {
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
                let asking = clock.now();
                // A wallet that knew its outputs up to a block says so:
                // what was there by that block may come without range
                // proofs, and is not fetched from anybody.
                let since = since.filter(|_| !full).map(|(height, hash)| Tip { height, hash });
                let quick = since.is_none() && !full && !whole;
                let answer = if quick { feed.old_outputs_quick_in_slice(next, budget) } else { feed.old_outputs_in_slice(next, since, budget) };
                self.asked.pieces_took = self.asked.pieces_took.saturating_add(clock.since(asking));
                let old = match answer {
                    Ok(Some(old)) => old,
                    Ok(None) => {
                        self.chain_sync_tail = Some(SyncTail::OldOutputs { full });
                        break;
                    }
                    Err(_) => {
                        self.asked.not_ready = self.asked.not_ready.saturating_add(1);
                        more_old = self.old_read_at.is_some_and(|at| clock.since(at) < self.old_coming_for);
                        break;
                    }
                };
                self.asked.pieces = self.asked.pieces.saturating_add(1);
                if !(if quick { old.answers_quick(next) } else if since.is_some() { old.answers_since(next) } else { old.answers(next) }) {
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
                self.old_read_at = Some(clock.now());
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
        self.missed_blocks &= !self.at_tip;
        let state = self.wallet_basis().state;
        self.vouched_height(state);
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
            self.core.checkpoint()?;
        }
        let tip_height = self.core.tip_height();
        let changed = applied > 0 || rolled_back > 0 || reanchored;
        let summary = json!({
            "applied": applied,
            "rolled_back": rolled_back,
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
}
