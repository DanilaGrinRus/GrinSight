//! Rows and statuses of payments, kernels, observations and broadcasting.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Row of the Level 5 table for an incoming payment received with a draft.
    pub fn incoming_row(&self, slate_id: &SlateId, chain: ChainState, k_conf: u64) -> Option<Row> {
        self.st.incoming_row(slate_id, chain, k_conf)
    }

    /// Whether the wallet's file could not be written, as with a full disk. It then
    /// takes nothing more, not even blocks, until the wallet is opened again.
    pub fn storage_stopped(&self) -> bool {
        self.store.stopped()
    }

    /// The original S1 of a prepared operation, for review before signing.
    pub fn prepared_slate(&self, op: &OpId) -> Result<SlateSummary, CoreError> {
        let record = self.st.sends.get(&state::hex(op)).ok_or(CoreError::NotFound)?;
        if record.invoice_return {
            return Err(CoreError::Refused("a return is local to this wallet"));
        }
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
            .map(|s| (s.op, self.st.effective_status(s), s.amount, s.fee))
            .collect()
    }

    /// Outgoing history with the value of reserved unspent inputs in this
    /// snapshot. The last field is absent when the inputs are not yet known.
    pub fn sends_with_reservations(&self) -> Vec<(OpId, SendStatus, u64, u64, Option<u64>)> {
        let mut claimed = BTreeSet::new();
        self.st.sends.values().map(|s| {
            let reserved = self.st.history_reserve(s, &mut claimed);
            (s.op, self.st.effective_status(s), s.amount, s.fee, reserved)
        }).collect()
    }

    /// Active replacement per original operation in this history snapshot.
    pub fn active_replacements(&self) -> BTreeMap<OpId, OpId> {
        self.st.active_replacements()
    }

    /// Borrow only publishable transactions. Rebuild from current evidence after
    /// reorgs, without cloning old results or scanning the history once per send.
    pub fn pending_transactions(&self) -> BTreeMap<OpId, &[u8]> {
        let mut pending = BTreeMap::new();
        let mut replaced = Vec::new();
        for s in self.st.sends.values() {
            if s.cancelled || s.dead || s.kernel_height.is_some() {
                continue;
            }
            replaced.extend(s.replaces);
            if self.st.effective_status(s) == SendStatus::Finalized && !self.st.needs_the_owners_word(s) {
                if let Some(fin) = s.fin.as_ref().filter(|fin| !fin.tx.is_empty()) {
                    pending.insert(s.op, fin.tx.as_slice());
                }
            }
        }
        for op in replaced {
            pending.remove(&op);
        }
        pending
    }

    /// Invoice issuers own the transaction. A payer's I2 has no transaction.
    pub fn pending_invoice_transactions(&self) -> BTreeMap<SlateId, &[u8]> {
        self.st.drafts.values()
            .filter(|d| d.invoice.is_some() && !d.abandoned && d.kernel_height.is_none())
            // Its output is or was in the chain: the payer has paid. Were the
            // payer's coin made anew, the same transaction would take it too.
            .filter(|d| !self.st.outputs.contains_key(&state::hex(&d.commit)))
            .filter_map(|d| Some((d.slate_id, d.fin.as_ref()?.tx.as_slice())))
            .filter(|(_, tx)| !tx.is_empty())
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
            .map(|o| Unrecorded { commit: o.commit.clone(), value: o.value, height: o.height, old: o.old, coinbase: o.coinbase, spent: o.spent_in(),
                automatic: state::automatic_key(&o.key_id) })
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
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.by_search && s.kernel_height.is_some() && s.kernel_height != s.seen_at)
    }

    /// Public excess recorded at signing, independent of confirmation or reorg.
    pub fn send_kernel_excess(&self, op: &OpId) -> Option<[u8; 33]> {
        state::arr33(&self.st.sends.get(&state::hex(op))?.fin.as_ref()?.excess).ok()
    }

    /// Payments the verified chain shows as mined below the kept blocks, now.
    /// The search of old outputs marks such a payment as contested when it
    /// left no change; this explains it. Not written: a changed chain takes
    /// it back at once.
    pub fn set_mined_in_history(&mut self, ops: impl IntoIterator<Item = OpId>) {
        self.mined_in_history = ops.into_iter().collect();
    }

    /// Whether an unexplained conflict stops new payments.
    pub(crate) fn contested(&self) -> bool {
        self.st.any_contested(&self.mined_in_history)
            || self.st.sends.values().any(|s| !self.history_checked.contains(&s.op)
                && self.st.dead_by_inference(s, &self.mined_in_history))
    }

    /// Payments whose kernel was looked for in the verified history to the
    /// end, whatever came of it. A payment the search of old outputs merely
    /// took for dead holds new ones back until then: it may have been paid.
    /// Afterwards nothing more can be learned, and it holds nothing.
    pub fn set_history_checked(&mut self, ops: impl IntoIterator<Item = OpId>) {
        self.history_checked = ops.into_iter().collect();
    }

    /// Whether [`SendStatus::Dead`] rests only on what the search of old
    /// outputs did not show, not on a conflict seen in a block.
    pub fn send_death_inferred(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| self.st.dead_by_inference(s, &self.mined_in_history))
    }

    /// Signed outgoing payments whose kernel fell before the retained blocks
    /// and for which neither a body nor an old change output already suffices.
    /// The excess is for local matching only, never for a request to a peer.
    pub fn historical_kernel_candidates(&self) -> impl Iterator<Item = (OpId, u64, [u8; 33])> + '_ {
        self.st.sends.values().filter_map(|send| {
            if !self.st.historical_candidate(send) {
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

    /// Whether money whose record is not bound to its output lies deep enough:
    /// a payment that was given up and came all the same, or one that was
    /// answered before the chain was begun anew and paid after it. The row
    /// of such a record stays preliminary; here the output itself is looked at.
    pub fn incoming_late_settled(&self, slate_id: &SlateId, k_conf: u64) -> bool {
        let Some(d) = self.st.drafts.get(&state::hex(slate_id)) else { return false };
        let (Some(height), Some(tip)) = (d.kernel_height, self.tip_height()) else { return false };
        !d.key_reused && tip.saturating_sub(height).saturating_add(1) >= k_conf
            && self.st.known_output(&d.commit)
                .is_some_and(|o| o.key_id == d.key_id && o.value == d.value && o.height == height)
    }

    /// The block an outgoing payment was read in before the chain was begun anew,
    /// while the search has not yet said what became of its coins.
    pub fn send_seen_at(&self, op: &OpId) -> Option<u64> {
        self.st.sends.get(&state::hex(op))
            .filter(|s| s.kernel_height.is_none() && s.conflict_height.is_none() && !s.cancelled && self.old_search_running())?.seen_at
    }

    /// The same for an incoming payment.
    pub fn incoming_seen_at(&self, slate_id: &SlateId) -> Option<u64> {
        self.st.drafts.get(&state::hex(slate_id))
            .filter(|d| d.kernel_height.is_none() && !d.abandoned && !d.key_reused && self.old_search_running())?.seen_at
    }

    /// Whether an incoming payment was deep enough for "received" by block
    /// `by`, on the evidence the wallet holds now. A rollback takes that
    /// evidence away, so what it undid is never said to be received.
    pub fn incoming_settled_by(&self, slate_id: &SlateId, by: u64, k_conf: u64) -> bool {
        let Some(d) = self.st.drafts.get(&state::hex(slate_id)) else { return false };
        let deep = |height: u64| by.checked_sub(height).is_some_and(|above| above.saturating_add(1) >= k_conf);
        match d.kernel_height {
            Some(height) => deep(height) && (self.st.bound_spent(d).is_some() || self.incoming_late_settled(slate_id, k_conf)),
            None => self.st.receipt_found_by(d).is_some_and(deep),
        }
    }

    /// The block by which an incoming payment was in the chain, when its own
    /// block passed while the wallet was away and the search for old outputs
    /// found its money. An upper bound; no exact height is known.
    pub fn incoming_found_by(&self, slate_id: &SlateId) -> Option<u64> {
        self.st.receipt_found_by(self.st.drafts.get(&state::hex(slate_id))?)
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
        (!d.s1.is_empty() && !self.local_returns.contains(slate_id)).then(|| d.s1.clone())
    }

    /// An invoice this wallet issued (I1), as it is kept, while it
    /// is not given up: to be handed to the payer again. Reads only.
    pub fn issued_invoice(&self, slate_id: &SlateId) -> Option<Vec<u8>> {
        let d = self.st.drafts.get(&state::hex(slate_id))?;
        d.invoice.clone().filter(|_| !d.abandoned && d.kernel_height.is_none())
    }

    /// The reply this wallet made to an incoming payment (S2), as it is
    /// kept: to be handed to the sender again (K191). One given up, or whose
    /// key turned out to be used, is not handed out. Reads only.
    pub fn incoming_reply(&self, slate_id: &SlateId) -> Option<Vec<u8>> {
        let d = self.st.drafts.get(&state::hex(slate_id))?;
        (!d.s2.is_empty() && !d.abandoned && !d.key_reused && !self.local_returns.contains(slate_id)).then(|| d.s2.clone())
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

    /// Commitments of unspent own outputs with their values.
    pub fn unspent(&self) -> Vec<([u8; 33], u64)> {
        self.st.unspent()
    }

    // ----- broadcast bookkeeping ----------------------------------------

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
}
