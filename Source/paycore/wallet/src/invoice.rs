//! Invoices: issuing, finalizing, reviewing and paying one.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Issue an invoice for `amount`: our output on a fresh branch path, the
    /// output path and height R are durable before I1 is returned.
    pub fn invoice_issue(
        &mut self,
        amount: u64,
        confirmed_time: Option<u64>,
    ) -> Result<(SlateId, Vec<u8>), CoreError> {
        self.may_receive()?;
        if amount == 0 {
            return Err(CoreError::Refused("amount must be positive"));
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        if self.st.open_drafts() >= MAX_OPEN_DRAFTS {
            return Err(CoreError::Refused("too many open drafts"));
        }
        let (branch, index, path) = self.next_key_path()?;
        let key_id = path.to_identifier();
        self.refuse_known_commitment(&key_id, amount)?;
        let built = slates::build_i1(self.money.key()?, &self.account_id(), amount, &key_id, tip)?;
        let rec = DraftRec {
            slate_id: built.slate_id,
            request_id: None,
            s1_fp: sha(&built.i1).to_vec(),
            s1: Vec::new(),
            s2: Vec::new(),
            key_id: key_id.to_bytes().to_vec(),
            commit: built.commit.to_vec(),
            value: amount,
            excess: Vec::new(),
            r_height: tip,
            binding_interrupted: false,
            seen_at: None,
            created: confirmed_time,
            branch,
            index,
            abandoned: false,
            key_reused: false,
            kernel_height: None,
            bound: false,
            bound_spent: None,
            invoice: Some(built.i1.clone()),
            legacy_context: (),
            session_expired: false,
            armed: None,
            fin: None,
        };
        self.commit_sealed(Event::Draft(Box::new(rec)))?;
        self.invoice_contexts.insert(built.slate_id, built.context);
        Ok((built.slate_id, built.i1))
    }

    /// A previously issued invoice which can no longer sign a new answer.
    pub fn invoice_session_expired(&self, slate_id: &SlateId) -> bool {
        self.st.drafts.get(&state::hex(slate_id)).is_some_and(|d| d.session_expired && !d.abandoned)
    }

    /// An invoice whose signing attempt did not record a result.
    pub fn invoice_signature_unknown(&self, slate_id: &SlateId) -> bool {
        self.st.drafts.get(&state::hex(slate_id)).is_some_and(|d| {
            d.invoice.is_some() && d.armed.is_some() && d.fin.is_none() && !d.abandoned
        })
    }

    /// An interrupted issuer has no spendable inputs to release. Closing is
    /// safe only when the journal proves that no result escaped this wallet.
    pub fn invoice_can_close_interrupted(&self, slate_id: &SlateId) -> bool {
        let interrupted = Interrupted::Invoice(*slate_id);
        self.reopened_arms.contains(&interrupted) && !self.invoice_contexts.contains_key(slate_id)
            && self.st.can_close_interrupted(interrupted)
    }

    /// Retire the old invoice and its path. A retry must issue a new I1.
    pub fn invoice_close_interrupted(&mut self, slate_id: &SlateId) -> Result<(), CoreError> {
        if !self.invoice_can_close_interrupted(slate_id) {
            return Err(CoreError::Refused("this signing attempt cannot be closed"));
        }
        let interrupted = Interrupted::Invoice(*slate_id);
        self.commit_sealed(Event::InterruptedClosed(interrupted))?;
        self.reopened_arms.remove(&interrupted);
        Ok(())
    }

    /// Complete an invoice we issued with the payer's I2: check it, sign once,
    /// return the transaction. Repeats and conflicts behave as in
    /// a regular payment.
    pub fn invoice_finalize(
        &mut self,
        slate_id: &SlateId,
        i2: &[u8],
    ) -> Result<Finalized, CoreError> {
        if i2.len() > MAX_SLATE_LEN {
            return Err(CoreError::BadSlate("too large"));
        }
        let rec = self
            .st
            .drafts
            .get(&state::hex(slate_id))
            .ok_or(CoreError::NotFound)?
            .clone();
        let i1 = rec.invoice.clone().ok_or(CoreError::NotFound)?;
        if rec.abandoned {
            return Err(CoreError::Refused("invoice was abandoned"));
        }
        if let Some(chosen) = &rec.armed {
            if sha(chosen) != sha(i2) {
                return Err(CoreError::Conflict);
            }
            return match &rec.fin {
                Some(f) => Ok(Finalized {
                    tx: f.tx.clone(),
                    s3: f.s3.clone(),
                    excess: state::arr33(&f.excess)?,
                    payment_proof: None,
                }),
                None => Err(CoreError::UnknownOutcome),
            };
        }
        if rec.session_expired {
            return Err(CoreError::Refused(SESSION_ENDED));
        }
        slates::check_i2(self.money.key()?, &i1, i2, self.tip_height())?;
        let sealed = self.commit_sealed(Event::InvoiceArmed {
            slate_id: *slate_id,
            i2: i2.to_vec(),
        })?;
        let context = self.invoice_contexts.remove(slate_id).ok_or(CoreError::UnknownOutcome)?;
        let fin = self.sign_invoice(&sealed, &rec, context, i2)?;
        self.commit_sealed(Event::InvoiceFinal {
            slate_id: *slate_id,
            tx: fin.tx.clone(),
            excess: fin.excess.to_vec(),
            s3: fin.s3.clone(),
        })?;
        Ok(fin)
    }

    /// The only place a payee signature for an invoice is made; needs the
    /// receipt of the durable, guarded `InvoiceArmed` event.
    pub(crate) fn sign_invoice(
        &mut self,
        _armed: &Sealed,
        rec: &DraftRec,
        ctx: slates::SigningContext,
        i2: &[u8],
    ) -> Result<Finalized, CoreError> {
        self.signs = self.signs.saturating_add(1);
        slates::finalize_i2(self.money.key()?, ctx, (&rec.key_id, rec.value), i2)
    }

    /// What paying the invoice `i1` would take, by this wallet's own
    /// count: the amount it asks for and the fee of the inputs that would
    /// be spent now. Reads only: nothing is reserved, nothing is signed,
    /// nothing is written. It checks the amounts and inputs that payment
    /// would use. For an invoice this wallet has paid already
    /// it gives the stored numbers and the operation.
    pub fn invoice_review(&self, i1: &[u8]) -> Result<InvoiceReview, CoreError> {
        let parsed = slates::parse_i1(i1)?;
        if let Some(s) = self
            .st
            .sends
            .values()
            .find(|s| s.slate_id == parsed.slate_id)
        {
            return match &s.armed {
                Some(seen) if s.invoice && s.fin.is_some() && sha(seen) == sha(i1) => {
                    Ok(InvoiceReview {
                        id: parsed.slate_id,
                        amount: s.amount,
                        fee: s.fee,
                        ttl_cutoff_height: parsed.slate.ttl_cutoff_height,
                        paid: Some(s.op),
                    })
                }
                _ => Err(CoreError::Conflict),
            };
        }
        if self.invoice_paid_before_restore(&parsed.slate_id) {
            return Err(CoreError::Conflict);
        }
        slates::check_ttl(parsed.slate.ttl_cutoff_height, self.tip_height())?;
        self.require_complete_for_spend()?;
        if self.contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        if self.st.tip.is_none() {
            return Err(CoreError::Refused("chain state unknown"));
        }
        let picked = self.st.select_inputs(parsed.amount, self.maturity)?;
        if !slates::paid_invoice_fits(picked.inputs.len()) {
            return Err(CoreError::Refused(slates::TOO_MANY_INPUTS));
        }
        Ok(InvoiceReview {
            id: parsed.slate_id,
            amount: parsed.amount,
            fee: picked.fee,
            ttl_cutoff_height: parsed.slate.ttl_cutoff_height,
            paid: None,
        })
    }

    /// Pay an invoice: reserve inputs, sign, and make everything durable
    /// before I2 is returned. Paying is the payer's one signature, so the
    /// same I1 again returns the stored I2 and never a second payment.
    /// `max_amount` and `max_fee` are the limits the user agreed to. The
    /// inputs are chosen at the moment of paying, and if their fee has
    /// become higher than `max_fee` since the numbers were shown, nothing
    /// is signed.
    pub fn invoice_pay_agreed_if_current(
        &mut self,
        i1: &[u8],
        max_amount: u64,
        max_fee: u64,
        selected: Option<(u64, [u8; 32])>,
        mut still_current: impl FnMut() -> bool,
    ) -> Result<(OpId, Vec<u8>), CoreError> {
        let parsed = slates::parse_i1(i1)?;
        if let Some(s) = self
            .st
            .sends
            .values()
            .find(|s| s.slate_id == parsed.slate_id)
        {
            return match (&s.armed, &s.fin) {
                (Some(seen), Some(f)) if s.invoice && sha(seen) == sha(i1) => {
                    Ok((s.op, f.s3.clone()))
                }
                _ => Err(CoreError::Conflict),
            };
        }
        if self.invoice_paid_before_restore(&parsed.slate_id) {
            return Err(CoreError::Conflict);
        }
        self.require_signing_tip(selected)?;
        slates::check_ttl(parsed.slate.ttl_cutoff_height, self.tip_height())?;
        self.require_complete_for_spend()?;
        if parsed.amount > max_amount {
            return Err(CoreError::Refused("invoice asks for more than agreed"));
        }
        if self.contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        let (branch, index, change_path) = self.next_key_path()?;
        let change_id = change_path.to_identifier();
        let picked = self.st.select_inputs(parsed.amount, self.maturity)?;
        if picked.fee > max_fee {
            return Err(CoreError::Refused("the fee is higher than agreed"));
        }
        if !slates::paid_invoice_fits(picked.inputs.len()) {
            return Err(CoreError::Refused(slates::TOO_MANY_INPUTS));
        }
        self.require_signable_inputs(picked.inputs.iter().map(|input| &input.commit))?;
        if picked.change > 0 {
            self.refuse_known_commitment(&change_id, picked.change)?;
        }
        Self::require_current(&mut still_current)?;
        let built = slates::build_i2(
            self.money.key()?,
            &self.account_id(),
            &parsed,
            &picked,
            &change_id,
            || Self::require_current(still_current),
        )?;
        self.signs = self.signs.saturating_add(1);
        let op = random16()?;
        let rec = SendRec {
            request: None,
            intent_digest: None,
            receipt_seen: false,
            op,
            slate_id: parsed.slate_id,
            s1: Vec::new(),
            legacy_context: (),
            session_expired: false,
            ended_unsigned: false,
            inputs: picked.inputs.iter().map(|i| i.commit.clone()).collect(),
            change: built.change,
            amount: parsed.amount,
            fee: picked.fee,
            r_height: tip,
            binding_interrupted: false,
            seen_at: None,
            replaces: None,
            invoice_return: false,
            branch,
            index,
            locked: false,
            cancelled: false,
            armed: Some(i1.to_vec()),
            fin: Some(state::FinalRec {
                tx: Vec::new(),
                excess: built.excess.to_vec(),
                s3: built.i2.clone(),
                proof: None,
            }),
            kernel_height: None,
            conflict_height: None,
            conflict_from_archive: false,
            dead: false,
            broadcasts: (0, 0, 0),
            invoice: true,
            late: false,
            delivery: None,
            armed_sel: None,
            held: None,
            by_search: false,
            released: false,
            direct: false,
            stopped: false,
            again: None,
        };
        // the signed I2 exists only in memory until this returns
        self.commit_sealed(Event::InvoicePaid(Box::new(rec)))?;
        Ok((op, built.i2))
    }
}
