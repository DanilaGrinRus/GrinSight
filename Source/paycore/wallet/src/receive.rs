//! Receiving: drafts, receiving without state, automatic receiving.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Whether receiving waits for the owner to write the words down.
    pub fn close_receiving_while(&mut self, words_due: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.words_due = words_due;
    }

    /// Every way to take money asks here, before anything is signed, written
    /// or shown: an invoice, a payment let in by hand or by itself, a payout,
    /// a request for a payment, and the address.
    pub fn may_receive(&self) -> Result<(), CoreError> {
        if self.words_due.load(std::sync::atomic::Ordering::SeqCst) { Err(CoreError::WordsFirst) } else { Ok(()) }
    }

    /// Fingerprint an incoming S1 and check whether it already has a manual
    /// reply. A different request with the same slate ID cannot use that draft.
    pub fn delivery_request(&self, s1: &[u8]) -> Result<([u8; 32], bool), CoreError> {
        let id = slates::slate_id_of(s1)?;
        let fingerprint = sha(s1);
        if self.received_before_restore(&id) {
            return Err(CoreError::Conflict);
        }
        let Some(draft) = self.st.drafts.get(&state::hex(&id)) else {
            return Ok((fingerprint, false));
        };
        if draft.invoice.is_some() || draft.abandoned || draft.key_reused
            || draft.s1_fp.as_slice() != fingerprint || draft.s2.is_empty()
        {
            return Err(CoreError::Conflict);
        }
        Ok((fingerprint, true))
    }

    /// Only the exact S2 saved for the request offered for approval may
    /// be put in a new envelope. Previously sealed replies use the mailbox.
    pub fn check_delivery_reply(&self, fingerprint: &[u8; 32], s2: &[u8]) -> Result<(), CoreError> {
        let id = slates::slate_id_of(s2)?;
        let draft = self.st.drafts.get(&state::hex(&id)).ok_or(CoreError::NotFound)?;
        if draft.abandoned || draft.key_reused || draft.invoice.is_some() || draft.s1_fp.as_slice() != fingerprint
            || draft.s2.as_slice() != s2
        {
            return Err(CoreError::Conflict);
        }
        Ok(())
    }

    /// Whether the reply to this request may not leave any more: the owner
    /// gave the payment up, or its key turned out to be used. The transport
    /// keeps a sealed reply of its own, so this is asked before that one is
    /// sent again.
    pub fn reply_withdrawn(&self, fingerprint: &[u8; 32]) -> bool {
        self.st.drafts.values()
            .any(|d| d.s1_fp.as_slice() == fingerprint && (d.abandoned || d.key_reused))
    }

    /// Whether this is the reply of a payment that still stands: made here,
    /// not given up, its key not used elsewhere.
    pub fn reply_stands(&self, s2: &[u8]) -> bool {
        slates::slate_id_of(s2).ok()
            .and_then(|id| self.st.drafts.get(&state::hex(&id)))
            .is_some_and(|d| !d.abandoned && !d.key_reused && d.s2 == s2)
    }

    /// Receive with a draft (the user approved this payment): the record,
    /// the height R and a fresh branch path are durable before S2 is returned.
    /// `confirmed_time` is seconds of confirmed time, if the clock is confirmed.
    pub fn receive_draft(
        &mut self,
        s1: &[u8],
        confirmed_time: Option<u64>,
    ) -> Result<Vec<u8>, CoreError> {
        let parsed = slates::parse_s1(s1, self.tip_height())?;
        self.receive_parsed_draft(s1, parsed, confirmed_time, None)
    }

    pub(crate) fn receive_parsed_draft(&mut self, s1: &[u8], parsed: slates::ParsedS1, confirmed_time: Option<u64>, request_id: Option<[u8; 32]>) -> Result<Vec<u8>, CoreError> {
        self.may_receive()?;
        let key = state::hex(&parsed.slate_id);
        if self.received_before_restore(&parsed.slate_id) {
            return Err(CoreError::Conflict);
        }
        if let Some(id) = request_id {
            if self.st.drafts.values().any(|d| d.request_id == Some(id) && d.slate_id != parsed.slate_id) {
                return Err(CoreError::Conflict);
            }
        }
        if let Some(d) = self.st.drafts.get(&key) {
            // same request again: the same bytes, no new signature
            // one given up is not handed out again: its sender starts anew
            return if !d.abandoned && !d.key_reused && d.s1_fp == sha(s1).to_vec() && request_id.is_none_or(|id| d.request_id == Some(id)) {
                Ok(d.s2.clone())
            } else {
                Err(CoreError::Conflict)
            };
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
        self.refuse_known_commitment(&key_id, parsed.amount)?;
        let built = slates::build_s2(self.money.key()?, &self.account_id(), &parsed, &key_id)?;
        let rec = DraftRec {
            slate_id: parsed.slate_id,
            request_id,
            s1_fp: sha(s1).to_vec(),
            s1: s1.to_vec(),
            s2: built.s2.clone(),
            key_id: key_id.to_bytes().to_vec(),
            commit: built.commit.to_vec(),
            value: parsed.amount,
            excess: built.excess.to_vec(),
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
            invoice: None,
            legacy_context: (),
            session_expired: false,
            armed: None,
            fin: None,
        };
        // S2 exists only in memory until this returns
        self.commit_sealed(Event::Draft(Box::new(rec)))?;
        Ok(built.s2)
    }

    /// Abandon a draft. Its path stays used; a payment that still arrives is
    /// found by the scan without automatic binding.
    pub fn draft_abandon(&mut self, slate_id: &SlateId) -> Result<(), CoreError> {
        self.commit_plain(Event::DraftAbandon {
            slate_id: *slate_id,
        })?;
        self.invoice_contexts.remove(slate_id);
        Ok(())
    }

    /// Abandon drafts older than seven days of confirmed time. Without a
    /// confirmed clock nothing expires.
    pub fn drafts_expire(&mut self, confirmed_time: Option<u64>) -> Result<usize, CoreError> {
        let now = match confirmed_time {
            Some(t) => t,
            None => return Ok(0),
        };
        let old = self.st.expired_drafts(now, DRAFT_TTL_SECS);
        for id in &old {
            self.draft_abandon(id)?;
        }
        Ok(old.len())
    }

    /// Receive without state (unattended receive, grin-wallet issue 844).
    /// Writes no record of the payment. Only available while unattended receive is switched on.
    /// Returns the S2 and the commitment of the new output, which a local
    /// delivery service can follow after replying. Only the S2 goes to the
    /// sender. No draft is created for this path.
    pub fn receive_stateless_with_output(&self, s1: &[u8], min_amount: u64) -> Result<(Vec<u8>, [u8; 33]), CoreError> {
        if self.st.auto_receive.is_none() {
            return Err(CoreError::Refused("unattended receive is off"));
        }
        self.build_stateless(s1, min_amount)
    }

    /// The same for a payment that came to the wallet's address through Tor
    /// (ADR-068). The switch of the contacts neither permits nor forbids it:
    /// the caller holds the owner's own permission, which ends with the
    /// session and is never written down.
    pub fn receive_payout(&self, s1: &[u8], min_amount: u64) -> Result<(Vec<u8>, [u8; 33]), CoreError> {
        self.build_stateless(s1, min_amount)
    }

    /// The reply this wallet already gave to exactly this request, while it
    /// still stands. `None`: the payment is new here. An error: its number is
    /// known, but the reply was given up, has run out, is paid already, its
    /// key is used, or the number belongs to something else.
    pub fn standing_reply(&self, s1: &[u8], confirmed_time: Option<u64>) -> Result<Option<Vec<u8>>, CoreError> {
        let id = slates::slate_id_of(s1)?;
        if self.received_before_restore(&id) {
            return Err(CoreError::Conflict);
        }
        let Some(d) = self.st.drafts.get(&state::hex(&id)) else {
            return Ok(None);
        };
        let ran_out = confirmed_time.zip(d.created)
            .is_some_and(|(now, made)| now.saturating_sub(made) >= DRAFT_TTL_SECS);
        // After a new anchor a paid draft is not bound: its kernel or its
        // output on the chain says the same.
        let paid = d.bound || d.kernel_height.is_some() || self.st.known_output(&d.commit).is_some();
        if d.invoice.is_some() || d.abandoned || d.key_reused || paid || ran_out
            || d.s2.is_empty() || d.s1_fp.as_slice() != sha(s1)
        {
            return Err(CoreError::Conflict);
        }
        Ok(Some(d.s2.clone()))
    }

    fn build_stateless(&self, s1: &[u8], min_amount: u64) -> Result<(Vec<u8>, [u8; 33]), CoreError> {
        self.may_receive()?;
        let parsed = slates::parse_s1(s1, self.st.tip.as_ref().map(|t| t.0))?;
        if parsed.amount < min_amount {
            return Err(CoreError::Refused("amount below the configured minimum"));
        }
        let path = self.new_automatic_key()?;
        self.refuse_known_commitment(&path.to_identifier(), parsed.amount)?;
        let built = slates::build_s2(
            self.money.key()?,
            &self.account_id(),
            &parsed,
            &path.to_identifier(),
        )?;
        Ok((built.s2, built.commit))
    }

    /// Switch unattended receive on or off. Switching on records the height
    /// from which wallet completeness rests on scanning (`LocalThenScan`).
    /// `rp_authenticated` must be true: without authenticated range proofs
    /// the outputs could not be found.
    pub fn set_auto_receive(&mut self, on: bool, rp_authenticated: bool) -> Result<(), CoreError> {
        if on && !rp_authenticated {
            return Err(CoreError::Refused(
                "unattended receive needs authenticated range proofs",
            ));
        }
        // 0.5.2B-ref: under the tail guard: an older copy of the journal must not
        // switch unattended receive back on.
        self.commit_sealed(Event::AutoReceive { on }).map(|_| ())
    }

    /// Whether the owner has ever switched unattended receive on or off.
    pub fn auto_receive_chosen(&self) -> bool {
        self.st.auto_receive_chosen
    }

    /// Height from which completeness rests on scanning, if unattended
    /// receive is on.
    pub fn auto_receive_since(&self) -> Option<u64> {
        self.st.auto_receive
    }

    // ----- statuses ------------------------------------------------------
}
