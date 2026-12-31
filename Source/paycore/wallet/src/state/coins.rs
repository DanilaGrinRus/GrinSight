//! Coins: maturity, the balance, collecting, choosing inputs, and the rows of outputs.
//! Methods of `State`, moved out of state.rs unchanged (0.5.3).

use super::*;

impl State {
    pub(crate) fn mature(&self, o: &OutputRec, maturity: u64) -> bool {
        if !o.coinbase {
            return true;
        }
        match (&self.tip, o.height.checked_add(maturity)) {
            (Some((tip, _)), Some(at)) => *tip >= at,
            _ => false,
        }
    }

    /// Borrow commitments for one read. Rebuilding after a cancellation or
    /// reorg needs no cache invalidation. Individual spends still use reserved_by.
    fn input_index(&self, include: fn(&SendRec) -> bool) -> BTreeSet<&Vec<u8>> {
        self.sends.values().filter(|s| include(s))
            .flat_map(|s| &s.inputs).collect()
    }

    pub(crate) fn balance(&self, maturity: u64) -> Balance {
        let held = self.input_index(Self::in_flight);
        let mut b = Balance::default();
        for o in self.outputs.values().filter(|o| o.spent.is_none()) {
            let slot = if held.contains(&o.commit) {
                &mut b.reserved
            } else if self.is_kept(&o.commit) {
                // K195: marked "not to be spent" - the owner's, and not on offer
                &mut b.kept
            } else if !self.mature(o, maturity) {
                &mut b.immature
            } else {
                &mut b.spendable
            };
            *slot = slot.saturating_add(o.value);
        }
        b
    }

    /// Visit sends in the same order as reserved_by_except. A replacement can
    /// share inputs with its parent, but the balance counts each output once.
    pub(crate) fn history_reserve<'a>(
        &'a self, send: &SendRec, claimed: &mut BTreeSet<&'a [u8]>,
    ) -> Option<u64> {
        if !Self::in_flight(send) {
            return Some(0);
        }
        if send.inputs.is_empty() {
            return (send.late && send.armed.is_none()).then_some(0);
        }
        let mut total = 0u64;
        let mut complete = true;
        for input in &send.inputs {
            let Some(output) = self.outputs.get(&hex(input)) else {
                complete = false;
                continue;
            };
            if output.spent == Some(super::chain::GONE) {
                complete = false;
                continue;
            }
            if output.spent.is_none() && claimed.insert(output.commit.as_slice()) {
                total = total.saturating_add(output.value);
            }
        }
        // A reanchor can clear outputs while the payment still holds its
        // inputs. Show any reserve already in the balance, never a false zero.
        (complete || total != 0).then_some(total)
    }

    /// K196: what collecting outputs into one would spend and cost. With
    /// none named, every output the wallet could spend by its own choice -
    /// unspent, mature, held by no payment, not marked - the smallest
    /// first, `most` at most. Named ones are checked when the payment is made.
    /// Gives the commitments, the amount of the one output that is made
    /// and the fee. An explicit selection can move one output. Automatic
    /// collection requires two, and leaves outputs that cannot pay their fee.
    pub(crate) fn collect_plan(&self, chosen: Option<&[[u8; 33]]>, maturity: u64, most: usize) -> Result<(Vec<[u8; 33]>, u64, u64), CoreError> {
        let commits: Vec<[u8; 33]> = match chosen {
            Some(chosen) => chosen.to_vec(),
            None => {
                // what one more input costs: an output worth no more is left alone
                let one_more = grin_core::libtx::tx_fee(2, 1, 1).saturating_sub(grin_core::libtx::tx_fee(1, 1, 1));
                let mut pool: Vec<&OutputRec> = self
                    .outputs
                    .values()
                    .filter(|o| o.spent.is_none() && self.mature(o, maturity) && self.reserved_by(&o.commit).is_none() && !self.is_kept(&o.commit))
                    .filter(|o| o.value > one_more)
                    .collect();
                pool.sort_by(|a, b| b.returned.cmp(&a.returned).then(a.value.cmp(&b.value)).then(a.commit.cmp(&b.commit)));
                pool.into_iter().take(most).filter_map(|o| arr33(&o.commit).ok()).collect()
            }
        };
        if commits.len() < if chosen.is_some() { 1 } else { 2 } {
            return Err(CoreError::Refused("there are not two outputs to collect"));
        }
        let mut total = 0u64;
        for commit in &commits {
            let o = self.outputs.get(&hex(commit)).filter(|o| o.spent.is_none()).ok_or(CoreError::Refused("a chosen output is not an unspent output of this wallet"))?;
            total = total.checked_add(o.value).ok_or(CoreError::Build)?;
        }
        let fee = grin_core::libtx::tx_fee(commits.len(), 1, 1);
        let amount = total.checked_sub(fee).filter(|left| *left > 0).ok_or(CoreError::Refused("the outputs would not pay the fee of collecting them"))?;
        Ok((commits, amount, fee))
    }

    /// K196: on the owner's standing word, a payment takes some of the
    /// wallet's smallest outputs along, so that they come back as part of
    /// its one change output. Only a payment that has change takes any;
    /// `most` at most; never one that is marked, held, immature or would
    /// not pay for the fee it adds. The amount paid does not change.
    pub(crate) fn gather_small(&self, picked: &mut Picked, target: SpendTarget, maturity: u64, most: usize, expired: Option<&OpId>) -> Result<(), CoreError> {
        if picked.change == 0 || picked.inputs.is_empty() {
            return Ok(());
        }
        let mut pool: Vec<&OutputRec> = self
            .outputs
            .values()
            .filter(|o| o.spent.is_none() && self.mature(o, maturity) && self.reserved_by_except(&o.commit, expired).is_none() && !self.is_kept(&o.commit))
            .filter(|o| !picked.inputs.iter().any(|taken| taken.commit == o.commit))
            .collect();
        pool.sort_by(|a, b| a.value.cmp(&b.value).then(a.commit.cmp(&b.commit)));
        for o in pool.into_iter().take(most) {
            let fee_now = grin_core::libtx::tx_fee(picked.inputs.len(), 2, 1);
            let fee_with = grin_core::libtx::tx_fee(picked.inputs.len().saturating_add(1), 2, 1);
            if target.includes_fee() && fee_with >= target.entered {
                break;
            }
            // an output that does not pay for itself is left where it is
            if o.value <= fee_with.saturating_sub(fee_now) {
                continue;
            }
            picked.inputs.push(o.clone());
        }
        let total = picked.inputs.iter().try_fold(0u64, |acc, o| acc.checked_add(o.value)).ok_or(CoreError::Build)?;
        let shape = target.shape(total, picked.inputs.len()).ok_or(CoreError::Build)?;
        picked.change = shape.change;
        picked.fee = shape.fee;
        Ok(())
    }

    /// K195: whether the owner marked this output "not to be spent".
    pub(crate) fn is_kept(&self, commit: &[u8]) -> bool {
        self.kept.contains(&hex(commit))
    }

    /// K195: the wallet's unspent outputs, the largest first: each with
    /// what holds it back from being spent, if anything.
    pub(crate) fn unspent_outputs(&self, maturity: u64) -> Vec<(&OutputRec, bool, bool, bool)> {
        let held = self.input_index(Self::in_flight);
        let mut list: Vec<(&OutputRec, bool, bool, bool)> = self
            .outputs
            .values()
            .filter(|o| o.spent.is_none())
            .map(|o| (o, held.contains(&o.commit), !self.mature(o, maturity), self.is_kept(&o.commit)))
            .collect();
        drop(held);
        list.sort_by(|a, b| b.0.value.cmp(&a.0.value).then(a.0.commit.cmp(&b.0.commit)));
        list
    }

    pub(crate) fn unspent(&self) -> Vec<([u8; 33], u64)> {
        self.outputs
            .values()
            .filter(|o| o.spent.is_none())
            .filter_map(|o| Some((arr33(&o.commit).ok()?, o.value)))
            .collect()
    }

    /// Choose inputs for `amount`. A replacement must spend an input of the
    /// operation it replaces, so that the two transactions exclude each other.
    /// K195: pay `amount` with exactly these outputs, all of them. Each
    /// has to be the wallet's, unspent, mature and held by no payment; one
    /// marked "not to be spent" is taken only with the owner's separate
    /// word for this payment (`spend_kept`). Nothing is added to them and
    /// none is left out: if they do not cover the amount and its fee, the
    /// payment is refused.
    pub(crate) fn select_chosen(&self, target: SpendTarget, chosen: &[[u8; 33]], spend_kept: bool, maturity: u64, expired: Option<&OpId>) -> Result<(u64, Picked), CoreError> {
        if chosen.is_empty() {
            return Err(CoreError::Refused("no output is chosen"));
        }
        let mut inputs: Vec<OutputRec> = Vec::new();
        for commit in chosen {
            if inputs.iter().any(|o| o.commit == commit.as_slice()) {
                return Err(CoreError::Refused("an output is chosen twice"));
            }
            let o = self.outputs.get(&hex(commit)).filter(|o| o.spent.is_none()).ok_or(CoreError::Refused("a chosen output is not an unspent output of this wallet"))?;
            if !self.mature(o, maturity) || self.reserved_by_except(&o.commit, expired).is_some() {
                return Err(CoreError::Refused("a chosen output cannot be spent now"));
            }
            if self.is_kept(&o.commit) && !spend_kept {
                return Err(CoreError::Refused("a chosen output is marked not to be spent"));
            }
            inputs.push(o.clone());
        }
        let total = inputs.iter().try_fold(0u64, |acc, o| acc.checked_add(o.value)).ok_or(CoreError::Build)?;
        let count = inputs.len();
        if let Some(shape) = target.shape(total, count) {
            return Ok(shape.with_inputs(inputs));
        }
        let shortfall = target.shortfall(total, count);
        if target.auto_fee() && shortfall != CoreError::FeeConsumesAmount {
            if let Some(shape) = target.smaller(total, count) {
                return Ok(shape.with_inputs(inputs));
            }
        }
        Err(if target.pricing.is_some() { shortfall } else {
            CoreError::Refused("the chosen outputs do not cover the amount and its fee")
        })
    }

    pub(crate) fn select_inputs(
        &self,
        amount: u64,
        replaces: Option<&OpId>,
        maturity: u64,
    ) -> Result<Picked, CoreError> {
        self.select_priced_inputs(SpendTarget { entered: amount, pricing: None }, replaces, maturity, None).map(|(_, picked)| picked)
    }

    pub(crate) fn select_priced_inputs(
        &self,
        target: SpendTarget,
        replaces: Option<&OpId>,
        maturity: u64,
        expired: Option<&OpId>,
    ) -> Result<(u64, Picked), CoreError> {
        let old = match replaces {
            Some(op) => Some(self.sends.get(&hex(op)).ok_or(CoreError::NotFound)?),
            None => None,
        };
        let usable = |o: &OutputRec| -> bool {
            // K195: what the owner marked is never taken by the wallet's own choice
            if o.spent.is_some() || !self.mature(o, maturity) || self.is_kept(&o.commit) {
                return false;
            }
            match self.reserved_by_except(&o.commit, expired) {
                None => true,
                Some(holder) => old.map(|x| x.op == holder.op).unwrap_or(false),
            }
        };
        let mut pool: Vec<&OutputRec> = self.outputs.values().filter(|o| usable(o)).collect();
        // Outputs other wallets cannot see (branches, stateless receive) go
        // first, the largest first among them; then the standard ones
        // `m/0/0/n`. Payments thus move a wallet of 0.5.2B onto the standard
        // keys by themselves: the change comes back on one.
        // Before all of them one that came back after it was spent: the old
        // transaction could take it. Not one that would not pay for itself.
        let one_more = grin_core::libtx::tx_fee(2, 1, 1).saturating_sub(grin_core::libtx::tx_fee(1, 1, 1));
        let first = |o: &OutputRec| o.returned && o.value > one_more;
        pool.sort_by(|a, b| {
            first(b)
                .cmp(&first(a))
                .then(self.is_standard(a).cmp(&self.is_standard(b)))
                .then(b.value.cmp(&a.value))
                .then(a.commit.cmp(&b.commit))
        });
        let mut chosen: Vec<OutputRec> = Vec::new();
        if let Some(x) = old {
            let shared =
                pool.iter()
                    .find(|o| x.inputs.contains(&o.commit))
                    .ok_or(CoreError::Refused(
                        "the replaced operation has no unspent input left",
                    ))?;
            chosen.push((*shared).clone());
        }
        let forced = chosen.first().map(|c| c.commit.clone());
        let mut rest = pool
            .into_iter()
            .filter(|o| forced.as_ref() != Some(&o.commit));
        let mut total = chosen.first().map(|o| o.value).unwrap_or(0);
        let mut best: Option<(usize, SendShape)> = None;
        loop {
            if !chosen.is_empty() {
                let count = chosen.len();
                if let Some(shape) = target.shape(total, count) {
                    return Ok(shape.with_inputs(chosen));
                }
                if target.auto_fee() {
                    if let Some(shape) = target.smaller(total, count) {
                        if best.as_ref().is_none_or(|(_, previous)| shape.entered > previous.entered) {
                            best = Some((count, shape));
                        }
                    }
                }
            }
            match rest.next() {
                Some(o) => {
                    total = total.checked_add(o.value).ok_or(CoreError::Build)?;
                    chosen.push(o.clone());
                }
                None => break,
            }
        }
        let shortfall = target.shortfall(total, chosen.len());
        if shortfall != CoreError::FeeConsumesAmount {
            if let Some((count, shape)) = best {
                chosen.truncate(count);
                return Ok(shape.with_inputs(chosen));
            }
        }
        Err(if target.pricing.is_some() { shortfall } else { CoreError::InsufficientFunds })
    }

    /// Choose inputs for a late-locked send whose fee was fixed in S1.
    /// Refuses if that fee no longer pays for the transaction.
    pub(crate) fn select_inputs_fixed_fee(
        &self,
        amount: u64,
        fee: u64,
        maturity: u64,
    ) -> Result<Picked, CoreError> {
        // One that came back goes first if the fee allows for it.
        self.select_with_fixed_fee(amount, fee, maturity, true)
            .or_else(|_| self.select_with_fixed_fee(amount, fee, maturity, false))
    }

    fn select_with_fixed_fee(&self, amount: u64, fee: u64, maturity: u64, returned_first: bool) -> Result<Picked, CoreError> {
        let need = amount.checked_add(fee).ok_or(CoreError::Build)?;
        let mut pool: Vec<&OutputRec> = self
            .outputs
            .values()
            .filter(|o| {
                o.spent.is_none()
                    && self.mature(o, maturity)
                    && self.reserved_by(&o.commit).is_none()
                    && !self.is_kept(&o.commit)
            })
            .collect();
        let first = |o: &OutputRec| returned_first && o.returned;
        pool.sort_by(|a, b| first(b).cmp(&first(a)).then(b.value.cmp(&a.value)).then(a.commit.cmp(&b.commit)));
        let mut chosen: Vec<OutputRec> = Vec::new();
        let mut total = 0u64;
        for o in pool {
            if total >= need {
                break;
            }
            total = total.checked_add(o.value).ok_or(CoreError::Build)?;
            chosen.push(o.clone());
        }
        if total < need {
            return Err(CoreError::InsufficientFunds);
        }
        let change = total.checked_sub(need).ok_or(CoreError::Build)?;
        let outputs = if change > 0 { 2 } else { 1 };
        if fee < grin_core::libtx::tx_fee(chosen.len(), outputs, 1) {
            return Err(CoreError::Refused(
                "the fee fixed in S1 no longer pays for the transaction",
            ));
        }
        Ok(Picked {
            inputs: chosen,
            fee,
            change,
        })
    }

    pub(super) fn retain_bound_spend(drafts: &mut BTreeMap<String, DraftRec>, previous: &OutputRec, spent: Option<u64>) {
        if !previous.bound || spent.is_none() { return; }
        for draft in drafts.values_mut() {
            if draft.bound && draft.commit == previous.commit && draft.kernel_height == Some(previous.height) {
                draft.bound_spent = spent;
            }
        }
    }

    /// State of the exact instance bound by joint inclusion.
    pub(crate) fn bound_spent(&self, draft: &DraftRec) -> Option<bool> {
        if !draft.bound { return None; }
        if let Some(output) = self.outputs.get(&hex(&draft.commit)) {
            if output.bound && draft.kernel_height == Some(output.height) {
                return Some(output.spent.is_some());
            }
        }
        if draft.bound_spent.is_some() { return Some(true); }
        // Bound before the chain was begun anew, and the coin is one the search
        // asks about or has found: it is the same coin, only no longer tied to its block.
        self.outputs.get(&hex(&draft.commit))
            .filter(|o| o.key_id == draft.key_id && o.value == draft.value && (o.old || o.spent == Some(super::chain::GONE)))
            .map(|o| match o.spent {
                Some(super::chain::GONE) => !self.old.as_ref().is_some_and(|search| search.next.is_some()),
                spent => spent.is_some(),
            })
    }

    /// The block by which the money of this record was in the chain, when
    /// the wallet did not see the block that brought it: the search for old
    /// outputs found the very output the record promises. An upper bound,
    /// never the height of the kernel. Worked out from the outputs each time,
    /// so a changed chain takes it back with them.
    pub(crate) fn receipt_found_by(&self, d: &DraftRec) -> Option<u64> {
        if d.kernel_height.is_some() {
            return None;
        }
        self.outputs.get(&hex(&d.commit))
            // Found by the search, or read in a block before the chain was begun
            // anew: then the record was not tied to it, and the coin says it alone.
            .filter(|o| o.old || (d.binding_interrupted && (o.spent != Some(super::chain::GONE) || o.recalled.is_some())))
            // what was there before the record was made is not its payment
            .filter(|o| o.key_id == d.key_id && o.value == d.value && o.height > d.r_height)
            .map(|o| o.height)
    }

    pub(crate) fn incoming_row(
        &self,
        slate_id: &SlateId,
        chain: ChainState,
        k_conf: u64,
    ) -> Option<Row> {
        let d = self.drafts.get(&hex(slate_id))?;
        Some(match chain {
            ChainState::Unknown => Row::S1,
            ChainState::Behind => Row::S2,
            ChainState::AtTip => {
                let (tip, kh) = match (&self.tip, d.kernel_height) {
                    (Some((tip, _)), Some(kh)) => (*tip, kh),
                    _ => return Some(Row::S4),
                };
                let confirmations = tip.saturating_sub(kh).saturating_add(1);
                if confirmations < k_conf {
                    Row::S6
                } else if !d.bound {
                    Row::S7a
                } else if self.bound_spent(d).is_some() {
                    // alive, or spent by a recorded spend
                    Row::S8
                } else {
                    Row::S7
                }
            }
        })
    }

    /// Whether a coin that was spent before is on the chain again, unspent.
    pub(crate) fn coin_returned(&self) -> bool {
        self.outputs.values().any(|o| o.returned && o.spent.is_none())
    }

    /// K194: the wallet's own outputs that no record of a payment stands
    /// for - a payment received without state (unattended receive), by
    /// another copy of this wallet, or found by the search for old
    /// outputs. Change of this wallet's own payments and the outputs of
    /// the incoming payments it has a record of are not among them: what
    /// decides is the record itself, not the chain evidence that binds an
    /// output to it, which a gap in the blocks takes away.
    pub(crate) fn unrecorded(&self) -> Vec<&OutputRec> {
        let recorded: BTreeSet<&Vec<u8>> = self.sends.values()
            .filter_map(|s| s.change.as_ref().map(|(_, _, change)| change))
            .chain(self.drafts.values().map(|d| &d.commit))
            .collect();
        let mut found: Vec<&OutputRec> = self.outputs.values()
            .filter(|o| !recorded.contains(&o.commit) && (o.spent != Some(super::chain::GONE) || o.recalled.is_some())).collect();
        drop(recorded);
        found.sort_by(|a, b| b.height.cmp(&a.height).then(a.commit.cmp(&b.commit)));
        found
    }

    /// 0.5.2B-ref: own outputs spent in a block by no payment of this
    /// wallet: the same words used elsewhere (grin-wallet, another copy).
    /// By the block that spent them: (height, value, outputs), newest first.
    pub(crate) fn spent_elsewhere(&self) -> Vec<(u64, u64, u64)> {
        // A payment spent its inputs itself when its kernel is in a block, or
        // when it was signed to the end and nothing speaks against it: the
        // kernel height of a payment confirmed by the search of old outputs
        // is unknown again while that search runs anew. A cancelled, unsigned
        // or contested payment merely named them.
        let spent_by = |s: &SendRec| {
            s.kernel_height.is_some() || (s.fin.is_some() && !s.cancelled && !s.dead && s.conflict_height.is_none())
        };
        if !self.outputs.values().any(|o| o.spent.is_some()) {
            return Vec::new();
        }
        let ours = self.input_index(spent_by);
        // A coin remembered over a new starting point: what the search assumed of
        // the payment that took it is no sign of another copy of the words.
        let assumed = self.input_index(|s| s.fin.is_some() && !s.cancelled && (s.conflict_height.is_none() || s.conflict_from_archive));
        let mut by_block: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
        for o in self.outputs.values() {
            if let Some(height) = o.spent_in() {
                if !ours.contains(&o.commit) && !(o.spent == Some(super::chain::GONE) && assumed.contains(&o.commit)) {
                    let at = by_block.entry(height).or_insert((0, 0));
                    at.0 = at.0.saturating_add(o.value);
                    at.1 = at.1.saturating_add(1);
                }
            }
        }
        drop((ours, assumed));
        by_block.into_iter().rev().map(|(h, (v, n))| (h, v, n)).collect()
    }
}
