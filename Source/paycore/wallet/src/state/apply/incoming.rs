//! `State::apply`, incoming payments and issued invoices.
//! Arms of the one `match` in apply.rs, moved unchanged (0.5.4A).

use super::*;

impl State {
    pub(super) fn apply_draft_key_reused(&mut self, slate_id: &SlateId) -> Result<(), CoreError> {
        let d = self.drafts.get_mut(&hex(slate_id)).ok_or(CoreError::NotFound)?;
        d.key_reused = true;
        if !d.bound && d.armed.is_none() && d.kernel_height.is_none() {
            d.abandoned = true;
            d.s1.clear();
        }
        Ok(())
    }

    pub(super) fn apply_invoice_armed(&mut self, slate_id: &SlateId, i2: &Vec<u8>) -> Result<(), CoreError> {
        let d = self
            .drafts
            .get_mut(&hex(slate_id))
            .ok_or(CoreError::NotFound)?;
        if d.invoice.is_none() || d.armed.is_some() || d.abandoned || d.session_expired {
            return Err(CoreError::Refused("invoice cannot be armed"));
        }
        d.armed = Some(i2.clone());
        self.journal_invoice_arms.insert(*slate_id);
        Ok(())
    }

    pub(super) fn apply_invoice_final(
        &mut self,
        slate_id: &SlateId,
        tx: &Vec<u8>,
        excess: &Vec<u8>,
        s3: &Vec<u8>,
    ) -> Result<(), CoreError> {
        let d = self
            .drafts
            .get_mut(&hex(slate_id))
            .ok_or(CoreError::NotFound)?;
        if d.armed.is_none() || d.fin.is_some() || d.abandoned {
            return Err(CoreError::Corrupt);
        }
        self.journal_invoice_arms.remove(slate_id);
        self.checkpoint_invoice_arms.remove(slate_id);
        d.excess = excess.clone();
        d.fin = Some(FinalRec {
            tx: tx.clone(),
            excess: excess.clone(),
            s3: s3.clone(),
            proof: None,
        });
        Ok(())
    }

    pub(super) fn apply_draft(&mut self, rec: &Box<DraftRec>) -> Result<(), CoreError> {
        if rec.request_id.is_some_and(|id| self.drafts.values().any(|d| d.request_id == Some(id))) {
            return Err(CoreError::Conflict);
        }
        let key = hex(&rec.slate_id);
        if self.drafts.contains_key(&key) {
            return Err(CoreError::Conflict);
        }
        note_path(&mut self.branch, rec.branch, rec.index)?;
        self.drafts.insert(key, (**rec).clone());
        Ok(())
    }

    pub(super) fn apply_draft_abandon(&mut self, slate_id: &SlateId) -> Result<(), CoreError> {
        let d = self
            .drafts
            .get_mut(&hex(slate_id))
            .ok_or(CoreError::NotFound)?;
        if d.bound {
            return Err(CoreError::Refused("draft is already bound"));
        }
        if d.armed.is_some() {
            return Err(CoreError::Refused("an I2 was already chosen for signing"));
        }
        d.abandoned = true;
        // K200: what was given up is not kept
        d.s1.clear();
        Ok(())
    }
}
