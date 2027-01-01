//! The chain in the state: the archive search, earlier outputs, advancing and rolling back.
//! Methods of `State`, moved out of state.rs unchanged (0.5.3).

use super::*;

/// Not a height: the record of a coin from before the chain was begun anew.
pub(super) const GONE: u64 = 0;

/// How deep a payment has to lie when the chain is begun anew to be
/// remembered as seen. The last few blocks before a program was closed are the
/// ones that another branch may have replaced since.
const R_SEEN: u64 = 10;

impl OutputRec {
    /// The block it was spent in, as far as one is known.
    pub(crate) fn spent_in(&self) -> Option<u64> {
        if self.spent == Some(GONE) { self.recalled } else { self.spent }.filter(|height| *height != GONE)
    }
}

impl SendRec {
    /// The evidence that it was dead is gone. That it was stays known.
    pub(super) fn revive(&mut self) {
        self.stopped |= self.dead;
        self.dead = false;
    }
}

impl State {
    pub(super) fn begin_archive_search(&mut self, since: Option<(u64, Vec<u8>)>) {
        if self.archive_instances {
            for send in self.sends.values_mut() {
                if send.by_search {
                    send.by_search = false;
                    send.kernel_height = None;
                }
                if send.conflict_from_archive {
                    send.conflict_height = None;
                    send.conflict_from_archive = false;
                    send.revive();
                }
            }
        }
        self.old = Some(self.search_anew(since));
    }

    /// A search from the first piece; one the owner asked for stays one.
    pub(super) fn search_anew(&self, since: Option<(u64, Vec<u8>)>) -> OldSearch {
        OldSearch { whole: self.old.as_ref().is_some_and(|search| search.whole), ..OldSearch::start_since(since) }
    }

    /// Signatures, exposed paths, in-flight operations and the association
    /// with their inputs survive. Only claims about a particular chain go.
    pub(super) fn discard_chain_evidence(&mut self, remember: bool, keep_settled: Option<u64>, recall: bool) {
        // Where a coin stands on another chain is not known, only that it was
        // spent once. `GONE` keeps that and shows nothing: should the coin
        // appear at another place, it has come back. An event of an earlier
        // version forgets all, as it did when what follows it was written.
        //
        // The usual cause is no fork but a program with a newer starting point:
        // its headers begin above the block the wallet stood at. What lies
        // `R_UNDO` below that block is as settled as an undo can say. It stays: a
        // payment made long ago is not in question again. Only a branch that was
        // left asks for `R_SETTLED`: the chain layer follows a change of branch
        // deeper than a wallet can undo.
        let tip = self.tip.as_ref().map_or(0, |(height, _)| *height);
        let settled = |height: u64| keep_settled.is_some_and(|depth| tip.saturating_sub(height) >= depth);
        // What lies less deep is asked for again. That it was seen in a block is
        // kept beside it: what the search of unspent outputs cannot show, a
        // payment whose money has moved on since, is known by that alone.
        let seen = |kernel: Option<u64>, before: Option<u64>| if recall {
            kernel.filter(|height| tip.saturating_sub(*height) >= R_SEEN).or(before)
        } else { None };
        for o in self.outputs.values().filter(|o| o.bound && settled(o.height)) {
            Self::retain_bound_spend(&mut self.drafts, o, o.spent);
        }
        for o in self.outputs.values_mut() {
            o.recalled = match o.spent {
                _ if !recall => None,
                Some(GONE) => o.recalled,
                spent => (o.height != GONE && tip.saturating_sub(o.height) >= R_SEEN).then_some(spent.unwrap_or(GONE)),
            };
        }
        self.outputs.retain(|_, o| remember && (o.returned || o.spent.is_some() || o.recalled.is_some() || settled(o.height)));
        for o in self.outputs.values_mut() {
            o.spent = Some(GONE);
            o.bound = false;
            o.old &= o.recalled.is_some();
        }
        for s in self.sends.values_mut() {
            if s.kernel_height.is_some_and(settled) {
                continue;
            }
            s.seen_at = seen(s.kernel_height.filter(|_| !s.by_search), s.seen_at);
            s.kernel_height = None;
            s.by_search = false;
            s.binding_interrupted = true;
            s.conflict_height = None;
            s.conflict_from_archive = false;
            s.revive();
        }
        for d in self.drafts.values_mut().filter(|d| !d.kernel_height.is_some_and(settled)) {
            d.seen_at = seen(d.kernel_height.filter(|_| d.bound), d.seen_at);
            d.kernel_height = None;
            d.bound = false;
            d.bound_spent = None;
            d.binding_interrupted = true;
        }
    }

    /// The coins that were spent once, for a copy: those that came back first,
    /// then the newest.
    pub(crate) fn spent_before(&self, most: usize) -> Vec<&OutputRec> {
        let mut coins: Vec<&OutputRec> = self.outputs.values().filter(|o| o.returned || o.spent.is_some()).collect();
        coins.sort_by(|a, b| b.returned.cmp(&a.returned).then(b.pos.cmp(&a.pos)).then(a.commit.cmp(&b.commit)));
        coins.truncate(most);
        coins
    }

    /// Such a coin from a copy. Nothing of it is shown.
    pub(crate) fn remember_spent(&mut self, commit: Vec<u8>, key_id: Vec<u8>, value: u64, pos: u64, returned: bool) {
        self.outputs.insert(hex(&commit), OutputRec {
            commit, key_id, value, coinbase: false, height: GONE, pos, bound: false, spent: Some(GONE), old: false, returned, recalled: None,
        });
    }

    /// The block up to which the wallet knows every output of its own, if
    /// a gap opened now: the block it stands at, when it has all it ever
    /// had - no search was ever needed, or the last one has read every
    /// piece. A wallet in the middle of a search knows no more than that
    /// search was begun with.
    pub(crate) fn known_up_to(&self) -> Option<(u64, Vec<u8>)> {
        let tip = self.tip.clone()?;
        match &self.old {
            None => Some(tip),
            Some(search) if search.next.is_none() && !search.again => Some(tip),
            Some(search) => search.since.clone(),
        }
    }

    /// An output the wallet has a record of, spent or not.
    pub(crate) fn known_output(&self, commit: &[u8]) -> Option<&OutputRec> {
        self.outputs.get(&hex(commit))
    }

    /// Take one piece of the old outputs (specification 7.19).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn old_piece(
        &mut self,
        piece: u64,
        last: bool,
        pieces: u64,
        before: u64,
        at_height: u64,
        at_hash: &[u8],
        found: &[FoundOut],
    ) -> Result<(), CoreError> {
        let Some(search) = self.old.as_mut() else {
            return Err(CoreError::Refused("no search for old outputs is under way"));
        };
        if search.next != Some(piece) {
            return Err(CoreError::Refused("not the piece that is next"));
        }
        // The piece says what is unspent after one block. Only a wallet
        // that stands at that very block has seen every spend up to it and
        // none after it.
        if self.tip.as_ref().map(|(height, hash)| (*height, hash.as_slice())) != Some((at_height, at_hash)) {
            return Err(CoreError::Refused("the piece is for another block"));
        }
        // An output younger than `before` may be missing from the piece;
        // the wallet must have it from its blocks.
        if before > at_height || self.continuous_since > before {
            return Err(CoreError::Refused("the piece does not reach the wallet's blocks"));
        }
        if piece.checked_add(1).map(|after| if last { after == pieces } else { after < pieces }) != Some(true) {
            return Err(CoreError::Refused("the piece does not fit the number of pieces"));
        }
        if let Some(born) = self.born.as_mut().filter(|_| !found.is_empty()) {
            born.met = true;
        }
        for f in found {
            let key = hex(&f.commit);
            // at another place in the set it is another one, not the same one found again
            let returned = self.outputs.get(&key)
                .is_some_and(|previous| previous.returned || previous.pos != f.pos);
            if !search.again {
                search.seen.insert(key.clone());
            }
            if let Some(previous) = self.outputs.get(&key) {
                if previous.spent.is_none() {
                    if !self.archive_instances || previous.pos == f.pos {
                        continue;
                    }
                    if previous.height >= self.continuous_since || f.pos < previous.pos {
                        return Err(CoreError::Refused("archive output position conflicts with checked blocks"));
                    }
                }
                if self.archive_instances && (previous.pos != f.pos || previous.spent == Some(GONE)) {
                    if let Some(undo) = self.undo.last_mut().filter(|u| u.height == at_height) {
                        undo.archive_replacements.push(previous.clone());
                    }
                }
                Self::retain_bound_spend(&mut self.drafts, previous, previous.spent.or(Some(at_height)));
            }
            // The archive attests this instance by `before`; its creation
            // height and its association with a local draft are unknown, unless
            // the wallet read this very one in a block before.
            let came = self.outputs.get(&key).filter(|o| o.recalled.is_some() && !o.old && o.pos == f.pos
                && o.key_id == f.key_id && o.value == f.value && o.height <= before).map(|o| o.height);
            // a payment that stayed confirmed has its money back in its own block
            let bound = came.is_some() && self.drafts.values().any(|d| d.bound && d.kernel_height == came
                && d.commit == f.commit && d.key_id == f.key_id && d.value == f.value);
            self.outputs.insert(
                key,
                OutputRec {
                    commit: f.commit.clone(),
                    key_id: f.key_id.clone(),
                    value: f.value,
                    coinbase: f.coinbase,
                    height: came.unwrap_or(before),
                    pos: f.pos,
                    bound,
                    spent: None,
                    old: came.is_none(),
                    returned,
                    recalled: None,
                },
            );
            search.found = search.found.saturating_add(1);
        }
        // A live input invalidates an archive-only inference immediately.
        // A kernel observed directly in a block is handled by block undo.
        for s in self.sends.values_mut() {
            if s.by_search && s.inputs.iter().any(|input| found.iter().any(|f| f.commit == *input)) {
                s.kernel_height = None;
                s.by_search = false;
            }
        }
        // Legacy journal events applied positive evidence piece by piece.
        for s in self.sends.values_mut().filter(|_| !self.archive_instances) {
            let evidence = s.change.as_ref().is_some_and(|(_, _, change)| found.iter().any(|f| f.commit == *change));
            if evidence && Self::in_flight(s) && s.fin.is_some() {
                s.kernel_height = Some(before);
                s.by_search = true;
            }
        }
        if search.runs.last().map(|(height, _)| *height) != Some(at_height) {
            search.runs.push((at_height, piece));
        }
        search.floor = Some(search.floor.map_or(before, |floor| floor.min(before)));
        search.ceiling = search.ceiling.max(before);
        search.pieces = pieces;
        search.next = if last { None } else { piece.checked_add(1) };
        if !last {
            return Ok(());
        }
        // A search of the whole chain is over: nothing is left unlooked at.
        if search.since.is_none() {
            self.born = None;
        }
        // Every piece has been read. An output the wallet holds that
        // existed by the time each piece was complete, and that none of
        // them showed, was spent in blocks the wallet did not see.
        let floor = search.floor.unwrap_or(before);
        search.whole = false;
        let again = std::mem::take(&mut search.again);
        let seen = std::mem::take(&mut search.seen);
        if again {
            return Ok(());
        }
        let mut gone = Vec::new();
        for (key, o) in self.outputs.iter_mut() {
            if o.spent.is_none() && o.height <= floor && !seen.contains(key) {
                o.spent = Some(at_height);
                gone.push(o.commit.clone());
            }
        }
        // an operation in flight that counted on one of them is contested
        // The coins of every payment that is known to have taken its own.
        let taken: Vec<(OpId, Vec<Vec<u8>>)> = self.sends.values()
            .filter(|s| !s.cancelled && s.fin.is_some() && s.seen_at.is_none()
                && (s.kernel_height.is_some() || s.change.as_ref().is_some_and(|(_, _, c)| seen.contains(&hex(c)))))
            .map(|s| (s.op, s.inputs.clone())).collect();
        let mut undo = self.undo.last_mut().filter(|u| self.archive_conflict_undo && u.height == at_height);
        for (id, s) in &mut self.sends {
            // A coin of it is there, or another payment took one: it was on a branch that is gone.
            if s.seen_at.is_some() && s.inputs.iter().any(|i| self.outputs.get(&hex(i)).is_some_and(|o| o.spent.is_none())
                || taken.iter().any(|(op, coins)| *op != s.op && coins.contains(i))) {
                s.seen_at = None;
            }
            if self.archive_instances && s.fin.is_some()
                && s.change.as_ref().is_some_and(|(_, _, c)| seen.contains(&hex(c)))
            {
                // A change leaf alone cannot outweigh a live input. Decide only
                // after the entire archive and the contiguous blocks are known.
                let live_input = s.inputs.iter().any(|i| self.outputs.get(&hex(i)).is_some_and(|o| o.spent.is_none()));
                if s.conflict_from_archive {
                    s.conflict_height = None;
                    s.conflict_from_archive = false;
                    s.revive();
                }
                if live_input {
                    // Archive observations cannot establish a conflict here.
                    // A conflict witnessed directly in a block remains evidence.
                    continue;
                }
                if Self::in_flight(s) && s.conflict_height.is_none() {
                    s.kernel_height = Some(s.seen_at.unwrap_or(search.ceiling));
                    s.by_search = true;
                }
            }
            // Its kernel was read in a block, and every coin it took is gone:
            // it took them. Without change nothing else on the chain says so.
            if let Some(seen) = s.seen_at.filter(|_| Self::in_flight(s) && s.fin.is_some() && (s.conflict_height.is_none() || s.conflict_from_archive)) {
                if s.inputs.iter().all(|i| self.outputs.get(&hex(i)).is_none_or(|o| o.spent.is_some())) {
                    s.conflict_height = None;
                    s.conflict_from_archive = false;
                    s.kernel_height = Some(seen);
                    s.by_search = true;
                    continue;
                }
            }
            if !Self::in_flight(s) || s.conflict_height.is_some() {
                continue;
            }
            let missing = s.inputs.iter().any(|input| match self.outputs.get(&hex(input)) {
                None => true,
                Some(o) if self.archive_conflict_undo => o.spent.is_some(),
                Some(_) => gone.contains(input),
            });
            if missing {
                s.conflict_height = Some(at_height);
                s.conflict_from_archive = self.archive_instances;
                if let Some(u) = undo.as_deref_mut() {
                    u.archive_conflicts.push(id.clone());
                }
            }
        }
        // Money that was read in a block and is not unspent now has moved on. What
        // is still where it was is the money of that payment.
        for d in self.drafts.values_mut().filter(|d| d.kernel_height.is_none() && !d.abandoned && !d.key_reused) {
            let Some(seen) = d.seen_at else { continue };
            match self.outputs.get_mut(&hex(&d.commit)).filter(|o| o.spent.is_none()) {
                None => d.bound_spent = Some(seen),
                Some(o) if o.height == seen && o.key_id == d.key_id && o.value == d.value => o.bound = true,
                Some(_) => continue,
            }
            d.kernel_height = Some(seen);
            d.bound = true;
        }
        if let Some(search) = self.old.as_mut() {
            search.gone = search.gone.saturating_add(u64::try_from(gone.len()).unwrap_or(u64::MAX));
        }
        Ok(())
    }

    pub(super) fn advance(
        &mut self,
        height: u64,
        hash: &[u8],
        found: &[FoundOut],
        spent: &[Vec<u8>],
        kernels: &[Vec<u8>],
        v_delta: &[u8],
    ) -> Result<(), CoreError> {
        if let Some((tip, _)) = &self.tip {
            if tip.checked_add(1) != Some(height) {
                return Err(CoreError::Refused("block does not extend the tip"));
            }
        } else {
            self.continuous_since = height;
        }
        let mut u = Undo {
            height,
            prev_tip: self.tip.clone(),
            ..Undo::default()
        };
        let has_kernel = |excess: &[u8]| kernels.iter().any(|k| k == excess);

        // kernels of own operations
        for (key, s) in self.sends.iter_mut() {
            if let Some(f) = &s.fin {
                if (s.kernel_height.is_none() || (self.archive_instances && s.by_search)) && has_kernel(&f.excess) {
                    s.kernel_height = Some(height);
                    s.by_search = false;
                    u.send_kernels.push(key.clone());
                }
            }
        }
        for (key, d) in self.drafts.iter_mut() {
            if d.kernel_height.is_none() && has_kernel(&d.excess) {
                d.kernel_height = Some(height);
                u.draft_kernels.push(key.clone());
            }
        }

        // own outputs created by this block
        if let Some(born) = self.born.as_mut().filter(|_| !found.is_empty()) {
            born.met = true;
        }
        for f in found {
            let key = hex(&f.commit);
            if let Some(previous) = self.outputs.get(&key).filter(|o| o.spent.is_none()) {
                let predates_gap = self.archive_instances && previous.height < self.continuous_since
                    && previous.pos < f.pos && self.old.as_ref().is_some_and(|s| s.next.is_some());
                if !predates_gap {
                    return Err(CoreError::Refused("output already alive"));
                }
            }
            // Automatic binding (Level 5, section 3 step 2): the record was
            // made before the output was disclosed, its kernel is in this
            // very block, the state advanced without a gap since the record's
            // R, and this is the first such inclusion.
            let mut bound = false;
            for (dkey, d) in self.drafts.iter_mut() {
                if d.commit == f.commit
                    && !d.bound
                    && !d.abandoned
                    && !d.binding_interrupted
                    && d.kernel_height == Some(height)
                    && d.r_height < height
                    && self.continuous_since <= d.r_height
                {
                    d.bound = true;
                    bound = true;
                    u.draft_bound.push(dkey.clone());
                }
            }
            for s in self.sends.values() {
                if let Some((_, _, c)) = &s.change {
                    if *c == f.commit
                        && !s.binding_interrupted
                        && s.kernel_height == Some(height)
                        && s.r_height < height
                        && self.continuous_since <= s.r_height
                    {
                        bound = true;
                    }
                }
            }
            let previous = self.outputs.insert(
                key.clone(),
                OutputRec {
                    commit: f.commit.clone(),
                    key_id: f.key_id.clone(),
                    value: f.value,
                    coinbase: f.coinbase,
                    height,
                    pos: f.pos,
                    bound,
                    spent: None,
                    old: false,
                    // a reorganisation takes the record back before this
                    returned: self.outputs.get(&key).is_some_and(|previous| previous.returned || previous.pos != f.pos),
                    recalled: None,
                },
            );
            u.created.push(key);
            if let Some(previous) = previous {
                // When the old instance was spent inside a gap, the new block
                // supplies the evidence. Rollback restores the exact old record.
                Self::retain_bound_spend(&mut self.drafts, &previous, previous.spent.or(Some(height)));
                u.replaced_outputs.push(previous);
            }
        }

        // own outputs spent by this block
        for c in spent {
            let key = hex(c);
            let hit = match self.outputs.get_mut(&key) {
                Some(o) if o.spent.is_none() && o.height < height => {
                    o.spent = Some(height);
                    true
                }
                _ => false,
            };
            if !hit {
                continue;
            }
            u.spent.push(key);
            // spent by someone else's transaction: every operation in flight
            // that counted on this input is contested
            for (skey, s) in self.sends.iter_mut() {
                if Self::in_flight(s)
                    && s.conflict_height.is_none()
                    && s.inputs.iter().any(|i| i == c)
                {
                    s.conflict_height = Some(height);
                    s.conflict_from_archive = false;
                    s.seen_at = None;
                    u.conflicts.push(skey.clone());
                }
            }
        }

        // a conflict R_UNDO deep kills the operation and frees its inputs
        for (skey, s) in self.sends.iter_mut() {
            if let Some(h) = s.conflict_height {
                if Self::in_flight(s) && height.saturating_sub(h).saturating_add(1) >= R_UNDO {
                    s.dead = true;
                    u.died.push(skey.clone());
                }
            }
        }

        self.tip = Some((height, hash.to_vec()));
        if !v_delta.is_empty() {
            self.v_deltas.push((height, v_delta.to_vec()));
        }
        self.undo.push(u);
        let max = usize::try_from(R_UNDO).unwrap_or(usize::MAX);
        if self.undo.len() > max {
            let cut = self.undo.len().saturating_sub(max);
            self.undo.drain(..cut);
        }
        Ok(())
    }

    pub(crate) fn rollback_floor(&self) -> Option<u64> {
        let height = self.tip.as_ref()?.0;
        let depth = u64::try_from(self.undo.len()).unwrap_or(u64::MAX);
        Some(height.saturating_sub(depth).max(self.v_base.as_ref().map_or(0, |(h, _)| *h)))
    }

    pub(super) fn rollback(&mut self, to: u64) -> Result<(), CoreError> {
        let (tip, _) = self.tip.clone().ok_or(CoreError::Refused("no tip"))?;
        if to >= tip {
            return Err(CoreError::Refused("nothing to roll back"));
        }
        let depth =
            usize::try_from(tip.saturating_sub(to)).map_err(|_| CoreError::Refused("too deep"))?;
        if depth > self.undo.len() {
            return Err(CoreError::Refused("deeper than the undo log: re-anchor"));
        }
        if self.v_base.as_ref().map(|(h, _)| *h > to).unwrap_or(false) {
            return Err(CoreError::Refused("below the snapshot of V: re-anchor"));
        }
        for draft in self.drafts.values_mut() {
            if draft.bound_spent.is_some_and(|height| height > to) {
                draft.bound_spent = None;
            }
            if draft.seen_at.is_some_and(|height| height > to) {
                if draft.kernel_height == draft.seen_at {
                    draft.kernel_height = None;
                    draft.bound = false;
                }
                draft.seen_at = None;
            }
        }
        for send in self.sends.values_mut().filter(|send| send.seen_at.is_some_and(|height| height > to)) {
            if send.by_search && send.kernel_height == send.seen_at {
                send.kernel_height = None;
                send.by_search = false;
            }
            send.seen_at = None;
        }
        self.v_deltas.retain(|(h, _)| *h <= to);
        let mut recheck_archive = false;
        for _ in 0..depth {
            let u = self.undo.pop().ok_or(CoreError::Corrupt)?;
            // Archive updates were made after applying this block.
            for previous in u.archive_replacements.into_iter().rev() {
                // What is only remembered says nothing about this chain.
                recheck_archive |= previous.spent != Some(GONE);
                self.outputs.insert(hex(&previous.commit), previous);
            }
            for k in &u.died {
                if let Some(s) = self.sends.get_mut(k) {
                    s.revive();
                }
            }
            // K3: the reserve returns in the same event that removes the conflict
            for k in &u.conflicts {
                if let Some(s) = self.sends.get_mut(k) {
                    s.conflict_height = None;
                    s.conflict_from_archive = false;
                }
            }
            for id in &u.archive_conflicts {
                if let Some(s) = self.sends.get_mut(id) {
                    s.conflict_height = None;
                    s.conflict_from_archive = false;
                    s.revive();
                }
                recheck_archive = true;
            }
            for k in &u.spent {
                if let Some(o) = self.outputs.get_mut(k) {
                    o.spent = None;
                }
            }
            for k in &u.created {
                self.outputs.remove(k);
            }
            for previous in u.replaced_outputs {
                self.outputs.insert(hex(&previous.commit), previous);
            }
            for k in &u.draft_bound {
                if let Some(d) = self.drafts.get_mut(k) {
                    d.bound = false;
                }
            }
            for k in &u.draft_kernels {
                if let Some(d) = self.drafts.get_mut(k) {
                    d.kernel_height = None;
                }
            }
            for k in &u.send_kernels {
                if let Some(s) = self.sends.get_mut(k) {
                    s.kernel_height = None;
                }
            }
            self.tip = u.prev_tip;
        }
        let recheck_sends = self.archive_instances && self.sends.values().any(|s| s.fin.is_some() && (s.by_search || Self::in_flight(s)))
            && self.old.as_ref().is_some_and(|search| search.runs.iter().any(|(read_at, _)| *read_at > to));
        if let Some(search) = self.old.as_mut() {
            if search.ceiling > to {
                // Outputs the search added may be younger than the block
                // the wallet is back at, and not exist on the other
                // branch. They go, and the search starts over.
                self.outputs.retain(|_, o| !(o.old && o.height > to));
                // and with them what they said about operations: a
                // kernel height above this block that the undo records
                // did not take back was not read from a block
                for s in self.sends.values_mut() {
                    if s.kernel_height.is_some_and(|height| height > to) {
                        s.kernel_height = None;
                        s.by_search = false;
                    }
                }
                // what the wallet knew before the gap it still knows
                *search = OldSearch { whole: search.whole, ..OldSearch::start_since(search.since.take()) };
            } else if let Some(first) = search.runs.iter().position(|(read_at, _)| *read_at > to) {
                // What was read above that block said what was unspent on
                // the branch that is gone: an output spent there, and so
                // not shown, may be alive on the other one.
                let piece = search.runs.get(first).map(|(_, piece)| *piece);
                search.runs.truncate(first);
                if search.next.is_none() {
                    search.again = true;
                }
                search.next = piece;
            }
        }
        if recheck_archive {
            // A partial retry finds live outputs but cannot certify that an
            // input is still absent. Require a complete scan of this fork.
            self.begin_archive_search(None);
        } else if recheck_sends {
            let since = self.old.as_mut().and_then(|s| s.since.take());
            self.begin_archive_search(since);
        }
        Ok(())
    }
}
