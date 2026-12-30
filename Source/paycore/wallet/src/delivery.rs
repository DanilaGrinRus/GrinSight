//! Delivering a payment, its status, the reply, finalizing and signing, cancelling.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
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
        if late && self.contested() {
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
    /// the slate id and come from the designated delivery contact.
    /// Manual Slatepack import does not go through this mailbox lookup.
    pub fn send_find_for_reply(&self, s2: &[u8], from: &[u8; 32]) -> Result<OpId, CoreError> {
        let slate_id = slates::slate_id_of(s2)?;
        let s = self
            .st
            .sends
            .values()
            .find(|s| s.slate_id == slate_id && !s.invoice)
            .ok_or(CoreError::NotFound)?;
        if !s.delivery.as_ref().is_some_and(|d| d.contact.as_slice() == from.as_slice()) {
            return Err(CoreError::Refused("reply does not come from the recipient"));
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

    pub(crate) fn require_signing_tip(&self, selected: Option<(u64, [u8; 32])>) -> Result<(), CoreError> {
        let selected = selected.ok_or(CoreError::Refused("waiting for a verified chain before signing"))?;
        if self.tip() != Some(selected) {
            return Err(CoreError::Refused(
                "wallet state is not on the selected chain tip",
            ));
        }
        Ok(())
    }

    pub(crate) fn require_current(check: impl FnOnce() -> bool) -> Result<(), CoreError> {
        if check() {
            Ok(())
        } else {
            Err(CoreError::Refused("the selected chain changed"))
        }
    }

    pub(crate) fn require_signable_inputs<'a>(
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

    /// A private interruption is provable only after replay of an intact
    /// journal. A live deferred arm must still be able to finish normally.
    pub fn send_can_close_interrupted(&self, op: &OpId) -> bool {
        let interrupted = Interrupted::Send(*op);
        self.reopened_arms.contains(&interrupted)
            && !self.deferred_arms.contains_key(op) && !self.send_contexts.contains_key(op)
            && self.st.can_close_interrupted(interrupted)
    }

    /// Give up a recovered arm without signing it or reclaiming its key path.
    pub fn send_close_interrupted(&mut self, op: &OpId) -> Result<(), CoreError> {
        if !self.send_can_close_interrupted(op) {
            return Err(CoreError::Refused("this signing attempt cannot be closed"));
        }
        let interrupted = Interrupted::Send(*op);
        self.commit_sealed(Event::InterruptedClosed(interrupted))?;
        self.reopened_arms.remove(&interrupted);
        Ok(())
    }

    /// A lost suffix may contain the signed transaction. The only recovery
    /// offered for its unspent reserve is an exact-input local replacement.
    /// A stopped payment gives its coins back the same way.
    pub fn send_can_return_interrupted(&self, op: &OpId) -> bool {
        self.st.stopped_send(op).is_some()
            || (self.reopened_arms.contains(&Interrupted::Send(*op))
                && self.st.interrupted_send(op).is_some_and(|s| s.locked))
    }

    /// Whether the operation is prepared and locked after a detected
    /// rollback: it cannot be signed, and its reserve stays until the user
    /// gives it up.
    pub fn send_locked(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.locked)
            && self.send_unsigned(op)
    }

    /// Nothing of it was chosen for signing here. Another copy of the wallet
    /// may have spent an input since: it is contested then, and still the
    /// owner's to give up.
    pub fn send_unsigned(&self, op: &OpId) -> bool {
        match self.st.send_status(op) {
            Some(SendStatus::Prepared) => true,
            Some(SendStatus::Contested) => self.st.sends.get(&state::hex(op)).is_some_and(|s| s.armed.is_none() && s.fin.is_none()),
            _ => false,
        }
    }

    /// This unarmed operation lost its signer on lock or restart.
    pub fn send_session_expired(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.session_expired)
            && self.send_unsigned(op)
    }

    /// The protected journal saw a normal session end before this ordinary
    /// send could sign. This remains queryable after explicit release. It
    /// grants no right to sign, cancel or release the reserve.
    pub fn send_proven_unsigned(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| {
            s.ended_unsigned && s.locked && s.session_expired
                && s.armed.is_none() && s.fin.is_none() && s.kernel_height.is_none()
                && matches!(state::State::status_for(s), SendStatus::Prepared | SendStatus::Released)
        })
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

    /// When the sealed request of an operation stops waiting for its
    /// recipient (Unix seconds), if it has automatic delivery. A reply to a
    /// request the recipient already took may still come after it.
    pub fn delivery_deadline(&self, op: &OpId) -> Option<u64> {
        let d = self.st.sends.get(&state::hex(op))?.delivery.as_ref()?;
        (d.expires_at != 0).then_some(d.expires_at)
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
        if record.invoice_return {
            return Err(CoreError::Refused("a return is local to this wallet"));
        }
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
    pub(crate) fn may_take_reply(&self, rec: &SendRec) -> Result<(), CoreError> {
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
        if rec.invoice_return {
            return Err(CoreError::Refused("a return is local to this wallet"));
        }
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
        self.finalize_chosen_if_current(op, &s2, selected, still_current)
    }

    pub(crate) fn held_or_chosen(&self, op: &OpId) -> Result<Vec<u8>, CoreError> {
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
        still_current: impl FnMut() -> bool,
    ) -> Result<Finalized, CoreError> {
        if self.st.sends.get(&state::hex(op)).is_some_and(|s| s.invoice_return) {
            return Err(CoreError::Refused("a return is local to this wallet"));
        }
        self.finalize_chosen_if_current(op, s2, selected, still_current)
    }

    pub(crate) fn finalize_chosen_if_current(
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
        if rec.cancelled {
            return Err(CoreError::Refused("operation was cancelled"));
        }
        // A return can only use this wallet's own saved answer, including
        // when the chain changes immediately before consuming the nonce.
        if rec.invoice_return && !self.st.drafts.get(&state::hex(&rec.slate_id)).is_some_and(|d| {
            !d.abandoned && !d.key_reused && d.invoice.is_none()
                && d.s1 == rec.s1 && d.s2.as_slice() == s2 && d.value == rec.amount
        }) {
            return Err(CoreError::Conflict);
        }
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
    pub(crate) fn arm_late(
        &mut self,
        op: &OpId,
        rec: &SendRec,
        s2: &[u8],
        before_arm: impl FnOnce() -> Result<(), CoreError>,
    ) -> Result<(Sealed, SendRec), CoreError> {
        if self.contested() {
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
            if self.st.commitment_known(&commit.0) {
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
    pub(crate) fn sign(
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
}
