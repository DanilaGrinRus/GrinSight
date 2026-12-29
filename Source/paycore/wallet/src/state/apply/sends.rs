//! `State::apply`, outgoing payments.
//! Arms of the one `match` in apply.rs, moved unchanged (0.5.4A).

use super::*;

impl State {
    pub(super) fn apply_prepared(&mut self, rec: &Box<SendRec>) -> Result<(), CoreError> {
        if rec.request.as_ref().is_some_and(|req| self.sends.values().any(|s| s.request.as_ref().is_some_and(|other| other.id == req.id))) {
            return Err(CoreError::Conflict);
        }
        let key = hex(&rec.op);
        if rec.invoice_return {
            let parent = rec.replaces.and_then(|op| self.sends.get(&hex(&op))).ok_or(CoreError::Corrupt)?;
            let paid = parent.invoice && parent.fin.is_some();
            let uncertain = parent.locked && self.interrupted_send(&parent.op).is_some();
            let stopped = self.stopped_send(&parent.op).is_some();
            if !(paid || uncertain || stopped) || parent.inputs.is_empty()
                || rec.inputs != parent.inputs || rec.change.is_some() || rec.late || rec.delivery.is_some()
            {
                return Err(CoreError::Corrupt);
            }
        }
        if self.sends.contains_key(&key) || rec.receipt_seen || rec.ended_unsigned
            || rec.armed.is_some()
            || rec.fin.is_some()
            || rec.cancelled
            || rec.locked
            || rec.armed_sel.is_some()
            || rec.held.is_some()
        {
            return Err(CoreError::Corrupt);
        }
        if let Some(d) = &rec.delivery {
            self.outbound_contact(&d.contact, "the recipient is not a contact")?;
            let clean = d.contact.len() == 32
                && d.event_id.len() == 32
                && !d.envelope.is_empty()
                && d.envelope.len() <= crate::MAX_ENVELOPE_LEN
                && d.unknown == 0
                && d.accepted == 0
                && !d.expired
                && d.last == 0;
            if !clean {
                return Err(CoreError::Corrupt);
            }
            if self.sends.values().any(|x| {
                x.delivery
                    .as_ref()
                    .is_some_and(|y| y.event_id == d.event_id)
            }) {
                return Err(CoreError::Conflict);
            }
        }
        if rec.late {
            // nothing is reserved and no path is issued yet
            if !rec.inputs.is_empty() || rec.change.is_some() || rec.replaces.is_some() {
                return Err(CoreError::Corrupt);
            }
            self.sends.insert(key, (**rec).clone());
            return Ok(());
        }
        for c in &rec.inputs {
            let o = self.outputs.get(&hex(c)).ok_or(CoreError::Corrupt)?;
            let free = match self.reserved_by(c) {
                None => true,
                Some(holder) => rec.replaces == Some(holder.op),
            };
            if o.spent.is_some() || !free {
                return Err(CoreError::Refused("input not available"));
            }
        }
        note_path(&mut self.branch, rec.branch, rec.index)?;
        self.sends.insert(key, (**rec).clone());
        Ok(())
    }

    pub(super) fn apply_cancelled(&mut self, op: &OpId) -> Result<(), CoreError> {
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        if s.armed.is_some() {
            return Err(CoreError::Refused("an S2 was already chosen for signing"));
        }
        if s.cancelled {
            return Err(CoreError::Refused("already cancelled"));
        }
        s.cancelled = true;
        // what a rollback locked may have been signed in the part
        // of the journal that was lost: said so from here on
        s.released = s.locked;
        Ok(())
    }

    pub(super) fn apply_expired_contact_cancelled(&mut self, op: &OpId) -> Result<(), CoreError> {
        if !self.expired_contact(op) {
            return Err(CoreError::Refused("only an expired contact payment can be cancelled this way"));
        }
        let send = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        send.cancelled = true;
        Ok(())
    }

    pub(super) fn apply_interrupted_closed(&mut self, interrupted: &Interrupted) -> Result<(), CoreError> {
        if !self.can_close_interrupted(*interrupted) {
            return Err(CoreError::Refused("this signing attempt cannot be closed"));
        }
        match interrupted {
            Interrupted::Send(op) => {
                let send = self.sends.get_mut(&hex(op)).ok_or(CoreError::Corrupt)?;
                send.cancelled = true;
            }
            Interrupted::Invoice(id) => {
                let draft = self.drafts.get_mut(&hex(id)).ok_or(CoreError::Corrupt)?;
                draft.abandoned = true;
                self.journal_invoice_arms.remove(id);
                self.checkpoint_invoice_arms.remove(id);
            }
        }
        Ok(())
    }

    pub(super) fn apply_armed(
        &mut self,
        op: &OpId,
        s2: &Vec<u8>,
        sel: &Option<(u64, Vec<u8>)>,
    ) -> Result<(), CoreError> {
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        if s.armed.is_some() || s.cancelled || s.locked || s.late {
            return Err(CoreError::Refused("operation cannot be armed"));
        }
        if s.conflict_height.is_some() || s.dead {
            return Err(CoreError::Refused(
                "an input was spent by another transaction",
            ));
        }
        s.armed = Some(s2.clone());
        s.armed_sel = sel.clone();
        Ok(())
    }

    pub(super) fn apply_reply_held(&mut self, op: &OpId, s2: &Vec<u8>) -> Result<(), CoreError> {
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        if s.armed.is_some()
            || s.cancelled
            || s.locked
            || s.dead
            || s.conflict_height.is_some()
        {
            return Err(CoreError::Refused("operation takes no reply"));
        }
        if s.held.is_some() {
            return Err(CoreError::Conflict);
        }
        if s2.is_empty() || s2.len() > crate::MAX_SLATE_LEN {
            return Err(CoreError::Corrupt);
        }
        s.held = Some(s2.clone());
        Ok(())
    }

    pub(super) fn apply_delivery(&mut self, op: &OpId, what: &u8) -> Result<(), CoreError> {
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        let d = s
            .delivery
            .as_mut()
            .ok_or(CoreError::Refused("operation has no delivery"))?;
        match what {
            1 => d.unknown = d.unknown.saturating_add(1),
            2 => d.accepted = d.accepted.saturating_add(1),
            3 => d.expired = true,
            4 | 5 => {}
            _ => return Err(CoreError::Corrupt),
        }
        d.last = *what;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_armed_late(
        &mut self,
        op: &OpId,
        s2: &Vec<u8>,
        inputs: &Vec<Vec<u8>>,
        change: &Option<(Vec<u8>, u64, Vec<u8>)>,
        branch: &u32,
        index: &u32,
        sel: &Option<(u64, Vec<u8>)>,
    ) -> Result<(), CoreError> {
        let key = hex(op);
        let s = self.sends.get(&key).ok_or(CoreError::NotFound)?;
        if s.armed.is_some() || s.cancelled || s.locked || !s.late || inputs.is_empty() {
            return Err(CoreError::Refused("operation cannot be armed"));
        }
        let mut total = 0u64;
        for (n, c) in inputs.iter().enumerate() {
            let o = self.outputs.get(&hex(c)).ok_or(CoreError::Corrupt)?;
            if o.spent.is_some()
                || self.reserved_by(c).is_some()
                || inputs.iter().take(n).any(|d| d == c)
            {
                return Err(CoreError::Refused("input not available"));
            }
            total = total.checked_add(o.value).ok_or(CoreError::Corrupt)?;
        }
        // the frame must balance exactly against the S1 already sent
        let out = s
            .amount
            .checked_add(s.fee)
            .and_then(|x| x.checked_add(change.as_ref().map(|c| c.1).unwrap_or(0)));
        if out != Some(total) {
            return Err(CoreError::Corrupt);
        }
        note_path(&mut self.branch, *branch, *index)?;
        let s = self.sends.get_mut(&key).ok_or(CoreError::NotFound)?;
        s.inputs = inputs.clone();
        s.change = change.clone();
        s.branch = *branch;
        s.index = *index;
        s.armed = Some(s2.clone());
        s.armed_sel = sel.clone();
        Ok(())
    }

    pub(super) fn apply_final(
        &mut self,
        op: &OpId,
        tx: &Vec<u8>,
        excess: &Vec<u8>,
        s3: &Vec<u8>,
        proof: &Option<crate::slates::PaymentProof>,
    ) -> Result<(), CoreError> {
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        if s.armed.is_none() || s.fin.is_some() || s.cancelled {
            return Err(CoreError::Corrupt);
        }
        s.fin = Some(FinalRec {
            tx: tx.clone(),
            excess: excess.clone(),
            s3: s3.clone(),
            proof: proof.clone(),
        });
        Ok(())
    }

    pub(super) fn apply_broadcast(&mut self, op: &OpId, outcome: &u8) -> Result<(), CoreError> {
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        if s.fin.is_none() {
            return Err(CoreError::Refused("nothing to broadcast"));
        }
        let slot = match outcome {
            0 => &mut s.broadcasts.0,
            1 => &mut s.broadcasts.1,
            _ => &mut s.broadcasts.2,
        };
        *slot = slot.saturating_add(1);
        Ok(())
    }

    pub(super) fn apply_invoice_paid(&mut self, rec: &Box<SendRec>) -> Result<(), CoreError> {
        let key = hex(&rec.op);
        if self.sends.contains_key(&key)
            || !rec.invoice
            || rec.invoice_return
            || rec.armed.is_none()
            || rec.fin.is_none()
        {
            return Err(CoreError::Corrupt);
        }
        if self.sends.values().any(|s| s.slate_id == rec.slate_id) {
            return Err(CoreError::Conflict);
        }
        for c in &rec.inputs {
            let o = self.outputs.get(&hex(c)).ok_or(CoreError::Corrupt)?;
            if o.spent.is_some() || self.reserved_by(c).is_some() {
                return Err(CoreError::Refused("input not available"));
            }
        }
        note_path(&mut self.branch, rec.branch, rec.index)?;
        self.sends.insert(key, (**rec).clone());
        Ok(())
    }

    pub(super) fn apply_receipt_seen(&mut self, op: &OpId) -> Result<(), CoreError> {
        let rec = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        if rec.intent_digest.is_none() { return Err(CoreError::Corrupt); }
        rec.receipt_seen = true;
        Ok(())
    }

    pub(super) fn apply_direct(&mut self, op: &OpId) -> Result<(), CoreError> {
        // only for a payment that is signed and in no block
        if self.send_status(op).ok_or(CoreError::NotFound)? != SendStatus::Finalized {
            return Err(CoreError::Refused("only a signed payment that is in no block takes the direct way"));
        }
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        s.direct = true;
        Ok(())
    }

    pub(super) fn apply_send_again(&mut self, op: &OpId) -> Result<(), CoreError> {
        if self.stopped_send(op).is_none() {
            return Err(CoreError::Refused("only a stopped payment is sent again at the owner's word"));
        }
        let at = self.tip.as_ref().map(|(height, _)| *height);
        let s = self.sends.get_mut(&hex(op)).ok_or(CoreError::NotFound)?;
        s.stopped = false;
        s.again = at;
        Ok(())
    }
}
