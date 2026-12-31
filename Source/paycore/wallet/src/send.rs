//! The balance and preparing a payment: quotes, chosen inputs, collecting, late-lock and proofs.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

/// A second replacement of one payment is refused while the first stands.
const ALREADY_REPLACED: &str = "this payment is already being replaced";

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Balance by category.
    pub fn balance(&self) -> Balance {
        self.st.balance(self.maturity)
    }

    // ----- sending -------------------------------------------------------

    /// Reserve inputs, build S1 and make both durable. `replaces` names a
    /// contested operation this payment repeats; the new transaction then
    /// spends one of its inputs so that at most one of the two can execute.
    /// While a contested operation exists, an unrelated send needs
    /// `not_a_repeat = true` (the user's explicit confirmation).
    pub fn send_prepare(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        replaces: Option<OpId>,
        not_a_repeat: bool,
    ) -> Result<Prepared, CoreError> {
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                replaces,
                not_a_repeat,
                ..How::default()
            },
        )
    }

    /// K195: like [`Core::send_prepare`] for a new payment, paid with
    /// exactly the outputs the owner chose - by hand, or to the contact
    /// `to` when `seal` is given, with a payment proof asked of
    /// `proof_to` if one is named. `spend_kept`: the owner's separate word
    /// that an output marked "not to be spent" among them is spent this once.
    pub fn send_prepare_chosen(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        chosen: Vec<[u8; 33]>,
        spend_kept: bool,
        proof_to: Option<[u8; 32]>,
        delivery: Option<([u8; 32], Seal<'_>)>,
    ) -> Result<Prepared, CoreError> {
        if self.contested() {
            return Err(CoreError::Refused("a contested operation exists: replace it or confirm this is not a repeat"));
        }
        let seal = match delivery {
            Some((contact, seal)) => {
                self.st.outbound_contact(&contact, "the recipient is not a contact")?;
                Some((contact, seal))
            }
            None => None,
        };
        self.prepare(amount, ttl_cutoff_height, How { chosen: Some((chosen, spend_kept)), proof_to, seal, ..How::default() })
    }

    /// K225: select inputs and calculate the payment without reserving
    /// outputs, creating any signing context or writing the journal.
    pub fn send_quote(&self, terms: &SendTerms) -> Result<SendQuote, CoreError> {
        self.send_quote_after_cancel(terms, None)
    }

    /// Preview the price after the owner cancels an expired contact payment.
    /// This only describes the available inputs. Prepare still checks the
    /// actual reservations and reprices after the separate cancellation.
    pub fn send_quote_after_cancel(&self, terms: &SendTerms, expired: Option<&OpId>) -> Result<SendQuote, CoreError> {
        if expired.is_some_and(|op| !self.st.expired_contact(op)) {
            return Err(CoreError::Refused("the expired contact payment is no longer available"));
        }
        self.st.tip.as_ref().ok_or(CoreError::Refused("chain state unknown"))?;
        self.require_complete_for_spend()?;
        if self.contested() {
            return Err(CoreError::Refused("a contested operation exists: replace it or confirm this is not a repeat"));
        }
        self.price_send(terms.entered, &How {
            chosen: terms.chosen.as_ref().map(|(inputs, kept)| (inputs.clone(), *kept)),
            pricing: Some(terms.pricing),
            ..How::default()
        }, expired).map(|(quote, _)| quote)
    }

    /// Prepare an ordinary send only for the recipient amount and fee
    /// the owner saw. Reprice inside the operation that reserves inputs.
    /// `intent` is an optional durable caller receipt.
    pub fn send_prepare_priced_intent(
        &mut self, terms: SendTerms, expected: (u64, u64), ttl: u64,
        proof_to: Option<[u8; 32]>, seal: Option<Sealer<'_>>, intent: Option<(OpId, [u8; 32])>,
    ) -> Result<Prepared, CoreError> {
        if let Some((id, _)) = intent {
            if self.st.sends.contains_key(&state::hex(&id)) || self.pending_send_receipt().is_some() {
                return Err(CoreError::Refused("check the previous payment receipt first"));
            }
        }
        if let Some((contact, _)) = &seal {
            self.st.outbound_contact(contact, "the recipient is not a contact")?;
        }
        self.prepare(terms.entered, ttl, How {
            intent,
            chosen: terms.chosen,
            pricing: Some(terms.pricing),
            expected: Some(expected),
            proof_to,
            seal,
            ..How::default()
        })
    }

    /// A result already committed under the same id, including after a restart.
    pub fn send_intent_replay(&self, id: &OpId, digest: &[u8; 32]) -> Result<bool, CoreError> {
        let Some(record) = self.st.sends.get(&state::hex(id)) else { return Ok(false) };
        if record.intent_digest.as_ref() != Some(digest) {
            return Err(CoreError::Refused("payment intent does not match the previous request"));
        }
        Ok(true)
    }

    /// A submitted payment whose receipt has not yet reached the window.
    pub fn pending_send_receipt(&self) -> Option<OpId> {
        self.st.sends.values().find(|s| s.intent_digest.is_some() && !s.receipt_seen).map(|s| s.op)
    }

    /// The window received the original result or displayed its recovered operation.
    pub fn acknowledge_send_receipt(&mut self, op: &OpId) -> Result<(), CoreError> {
        let record = self.st.sends.get(&state::hex(op)).ok_or(CoreError::NotFound)?;
        if record.intent_digest.is_none() { return Err(CoreError::Refused("no payment receipt for this operation")); }
        if record.receipt_seen { return Ok(()); }
        self.commit_plain(Event::ReceiptSeen { op: *op })
    }

    /// K196: the exact input commitments, output amount and fee. Reads only.
    pub fn collect_plan(&self, chosen: Option<&[[u8; 33]]>, most: usize) -> Result<(Vec<[u8; 33]>, u64, u64), CoreError> {
        self.st.collect_plan(chosen, self.maturity, most)
    }

    /// K196: prepare the payment to this wallet itself that turns several
    /// of its outputs into one: the outputs named, or - with none named -
    /// those the wallet could spend by its own choice, the smallest first,
    /// `most` at most. The amount is all they hold less the fee, so there
    /// is no change. The wallet answers it itself (`receive_draft`) and
    /// signs it as any payment. Gives the prepared payment, its amount,
    /// its fee and how many outputs it spends.
    pub fn collect_prepare(&mut self, chosen: Option<Vec<[u8; 33]>>, spend_kept: bool, most: usize) -> Result<(Prepared, u64, u64, usize), CoreError> {
        if self.contested() {
            return Err(CoreError::Refused("a contested operation exists: replace it or confirm this is not a repeat"));
        }
        let (commits, amount, fee) = self.st.collect_plan(chosen.as_deref(), self.maturity, most)?;
        let count = commits.len();
        let prepared = self.prepare(amount, 0, How { chosen: Some((commits, spend_kept)), ..How::default() })?;
        Ok((prepared, amount, fee, count))
    }

    /// Preview a self-payment spending exactly the inputs of an outstanding
    /// I2 or a recovered arm with a possibly lost signed result.
    pub fn invoice_return_plan(&self, parent: &OpId) -> Result<(Vec<[u8; 33]>, u64, u64), CoreError> {
        self.require_complete_for_spend()?;
        let s = self.st.sends.get(&state::hex(parent)).ok_or(CoreError::NotFound)?;
        let paid = s.invoice && self.st.send_status(parent) == Some(SendStatus::Finalized);
        if !(paid || self.send_can_return_interrupted(parent))
            || self.st.replaced_by(parent).is_some() || s.inputs.is_empty()
        {
            return Err(CoreError::Refused("no outstanding invoice to return"));
        }
        self.require_signable_inputs(s.inputs.iter())?;
        if s.inputs.iter().any(|c| self.st.is_kept(c) || self.st.reserved_by_except(c, Some(parent)).is_some()) {
            return Err(CoreError::Refused("a reserved invoice input is unavailable"));
        }
        let inputs = s.inputs.iter().map(|c| state::arr33(c)).collect::<Result<Vec<_>, _>>()?;
        self.st.collect_plan(Some(&inputs), self.maturity, inputs.len())
    }

    /// Keep both intermediate slates private. No caller can choose an external
    /// recipient, release the parent's inputs, or add unrelated coins.
    pub fn invoice_return_if_current(
        &mut self,
        parent: &OpId,
        expected: (u64, u64),
        selected: Option<(u64, [u8; 32])>,
        mut current: impl FnMut() -> bool,
    ) -> Result<(OpId, Finalized), CoreError> {
        self.require_signing_tip(selected)?;
        let (inputs, amount, fee) = self.invoice_return_plan(parent)?;
        if expected != (amount, fee) {
            return Err(CoreError::SendQuoteChanged);
        }
        Self::require_current(&mut current)?;
        let prepared = self.prepare(amount, 0, How {
            chosen: Some((inputs, false)),
            replaces: Some(*parent),
            invoice_return: true,
            expected: Some(expected),
            ..How::default()
        })?;
        let op = prepared.op;
        let result = self.receive_draft(&prepared.s1, None).and_then(|reply| {
            self.finalize_chosen_if_current(&op, &reply, selected, current)
        });
        if result.is_err() && self.send_status(&op) == Some(SendStatus::Prepared) {
            self.send_cancel(&op)?;
            self.give_up_own_draft(&op, &prepared.s1)?;
        }
        result.map(|fin| (op, fin))
    }

    /// A payment to this wallet itself that was cancelled before signing, as
    /// when the tip changed, leaves the reply it made to itself. Give up this
    /// exact reply as well as the sender side.
    pub fn give_up_own_draft(&mut self, op: &OpId, s1: &[u8]) -> Result<(), CoreError> {
        let id = self.send_slate_id(op).ok_or(CoreError::Corrupt)?;
        if self.st.drafts.get(&state::hex(&id)).is_some_and(|d| d.s1 == s1 && !d.bound && !d.abandoned) {
            self.draft_abandon(&id)?;
        }
        Ok(())
    }

    /// K198: the owner agrees that this one signed payment may go to the
    /// network from this device's own address when Tor fails to send it.
    /// Written with the payment: it outlives a restart. Said again, it
    /// writes nothing.
    pub fn send_agree_direct(&mut self, op: &OpId) -> Result<(), CoreError> {
        if self.send_direct(op) {
            return Ok(());
        }
        self.commit_plain(Event::Direct { op: *op })
    }

    /// Whether this signed payment waits for the owner's word: the wallet
    /// does not send it by itself. It keeps its coins in reserve. One whose
    /// transaction is with somebody else, or that is being replaced, is not.
    pub fn send_stopped(&self, op: &OpId) -> bool {
        self.st.stopped_send(op).is_some()
    }

    /// The owner wants a stopped payment sent after all, knowing that they
    /// may have paid once more. From then on it is an ordinary payment.
    pub fn send_again(&mut self, op: &OpId) -> Result<(), CoreError> {
        self.commit_plain(Event::SendAgain { op: *op })
    }

    /// K198: whether the owner agreed to the direct way for this payment.
    pub fn send_direct(&self, op: &OpId) -> bool {
        self.st.sends.get(&state::hex(op)).is_some_and(|s| s.direct)
    }

    /// K197: the payment under way that replaces this one.
    pub fn send_replaced_by(&self, op: &OpId) -> Option<OpId> {
        self.st.replaced_by(op)
    }

    /// The payment this one replaces.
    pub fn send_replaces(&self, op: &OpId) -> Option<OpId> {
        self.st.sends.get(&state::hex(op))?.replaces
    }

    /// K196: the owner's standing word that a payment takes up to `most`
    /// of the wallet's smallest outputs along (0: none). Not written: the
    /// one who starts the wallet says it again.
    pub fn set_gather(&mut self, most: usize) {
        self.gather = most;
    }

    /// K196: whether payments take small outputs along now.
    pub fn gathers(&self) -> bool {
        self.gather > 0
    }

    /// K195: the wallet's unspent outputs, the largest first. Reads only.
    pub fn outputs(&self) -> Vec<OwnOutput> {
        self.st
            .unspent_outputs(self.maturity)
            .into_iter()
            .map(|(o, reserved, immature, kept)| {
                let path = (o.key_id.len() == IDENTIFIER_SIZE)
                    .then(|| Identifier::from_bytes(&o.key_id))
                    .and_then(|id| fly_paycore_keys::path::classify(&id));
                let main_account = path.map(|path| matches!(path, KeyPath::Legacy { account: 0, .. }));
                let key_index = match path {
                    Some(KeyPath::Legacy { account: 0, index }) => Some(index),
                    _ => None,
                };
                OwnOutput {
                    commit: o.commit.clone(), value: o.value, height: o.height,
                    old: o.old, coinbase: o.coinbase, reserved, immature, kept, main_account, key_index, returned: o.returned,
                }
            })
            .collect()
    }

    /// K195: set or take off the owner's mark "not to be spent" on an
    /// unspent output of this wallet. Durable: it outlives a restart.
    pub fn output_keep(&mut self, commit: &[u8; 33], on: bool) -> Result<(), CoreError> {
        if self.st.is_kept(commit) == on {
            return Ok(());
        }
        // whether the output is there to be marked is decided where the
        // event is applied; a refusal there writes nothing
        // 0.5.2B-ref: under the tail guard: an older copy of the journal must not
        // silently take "not to be spent" off an output.
        self.commit_sealed(Event::Keep { commit: commit.to_vec(), on }).map(|_| ())
    }

    /// Late lock: build S1 without reserving anything. Inputs, change and the
    /// change path are chosen when the reply is finalized and become durable
    /// in the arming frame, before the signature. The fee is fixed now; if it
    /// no longer pays for the transaction then, finalizing is refused and
    /// nothing is signed. Not available while a contested operation exists.
    pub fn send_prepare_late(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        recipient_address: Option<[u8; 32]>,
    ) -> Result<Prepared, CoreError> {
        if self.contested() {
            return Err(CoreError::Refused("a contested operation exists"));
        }
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                proof_to: recipient_address,
                late: true,
                ..How::default()
            },
        )
    }

    /// Like [`Core::send_prepare`], and ask the recipient at `recipient_address`
    /// (ed25519 key of its Slatepack address) for a signed payment proof. The
    /// proof is verified before anything is signed and returned with the result.
    pub fn send_prepare_with_proof(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        recipient_address: [u8; 32],
    ) -> Result<Prepared, CoreError> {
        self.prepare(
            amount,
            ttl_cutoff_height,
            How {
                proof_to: Some(recipient_address),
                ..How::default()
            },
        )
    }

    /// A gap in the wallet search may hide a spend of an otherwise selectable output.
    pub(crate) fn require_complete_for_spend(&self) -> Result<(), CoreError> {
        if self.st.old.as_ref().is_some_and(|search| search.next.is_some()) {
            return Err(CoreError::Refused("the search for old outputs is not over"));
        }
        Ok(())
    }

    pub(crate) fn price_send(&self, entered: u64, how: &How<'_>, expired: Option<&OpId>) -> Result<(SendQuote, state::Picked), CoreError> {
        if entered == 0 {
            return Err(CoreError::Refused("amount must be positive"));
        }
        let target = state::SpendTarget { entered, pricing: how.pricing };
        let (entered, mut picked) = match &how.chosen {
            Some((commits, spend_kept)) => self.st.select_chosen(
                target, commits, *spend_kept, self.maturity, expired,
            )?,
            None => self.st.select_priced_inputs(target, how.replaces.as_ref(), self.maturity, expired)?,
        };
        // K196: only the wallet's own choice for a new, ordinary payment
        // takes small outputs along.
        if how.chosen.is_none() && !how.late && how.replaces.is_none() {
            self.st.gather_small(&mut picked, state::SpendTarget { entered, ..target }, self.maturity, self.gather, expired)?;
        }
        let fee = picked.fee;
        let (amount, debit) = if target.includes_fee() {
            let amount = entered.checked_sub(fee).filter(|&a| a > 0).ok_or(CoreError::FeeConsumesAmount)?;
            (amount, entered)
        } else {
            (entered, entered.checked_add(fee).ok_or(CoreError::Build)?)
        };
        Ok((SendQuote { entered, amount, fee, debit }, picked))
    }

    pub(crate) fn prepare(
        &mut self,
        amount: u64,
        ttl_cutoff_height: u64,
        how: How<'_>,
    ) -> Result<Prepared, CoreError> {
        if amount == 0 {
            return Err(CoreError::Refused("amount must be positive"));
        }
        let (tip, _) = self
            .st
            .tip
            .clone()
            .ok_or(CoreError::Refused("chain state unknown"))?;
        self.require_complete_for_spend()?;
        if ttl_cutoff_height != 0 && tip >= ttl_cutoff_height {
            return Err(CoreError::Refused("time-to-live already passed"));
        }
        match how.replaces {
            Some(_) if how.invoice_return => {}
            Some(old) => {
                if self.st.send_status(&old) != Some(SendStatus::Contested) {
                    return Err(CoreError::Refused(
                        "only a contested operation can be replaced",
                    ));
                }
                // Two replacements need not share an input: both could be
                // mined, and the recipient would be paid twice.
                if self.st.replacement_stands(&old) {
                    return Err(CoreError::Refused(ALREADY_REPLACED));
                }
            }
            None => {
                if self.contested() && !how.not_a_repeat {
                    return Err(CoreError::Refused(
                        "a contested operation exists: replace it or confirm this is not a repeat",
                    ));
                }
            }
        }
        let (branch, index, change_path) = self.next_key_path()?;
        let except = if how.invoice_return { how.replaces.as_ref() } else { None };
        let (quote, mut picked) = self.price_send(amount, &how, except)?;
        if how.expected.is_some_and(|shown| shown != (quote.amount, quote.fee)) {
            return Err(CoreError::SendQuoteChanged);
        }
        if let Some(old) = how.replaces.filter(|_| !how.invoice_return) {
            // What the replaced payment itself replaced may still be mined too.
            if !self.st.excludes_the_replaced(&old, &picked.inputs) {
                return Err(CoreError::Refused(ALREADY_REPLACED));
            }
        }
        let amount = quote.amount;
        let How { replaces, proof_to, late, seal, .. } = how;
        if late {
            // only the fee estimate is kept; nothing is reserved
            picked.inputs.clear();
            picked.change = 0;
        }
        let (branch, index) = if late { (0, 0) } else { (branch, index) };
        let op = match how.intent { Some((id, _)) => id, None => random16()? };
        if picked.change > 0 {
            self.refuse_known_commitment(&change_path.to_identifier(), picked.change)?;
        }
        let built = slates::build_s1(
            &self.keychain,
            &self.account_id(),
            amount,
            ttl_cutoff_height,
            &picked,
            &change_path.to_identifier(),
            tip,
            proof_to,
        )?;
        // the envelope is sealed from the S1 in memory and becomes durable in
        // the same frame as the operation and its reserve
        let delivery = match seal {
            None => None,
            Some((contact, seal)) => {
                let env = seal(&built.s1).map_err(|_| {
                    CoreError::Refused("the transport could not seal the envelope")
                })?;
                if env.bytes.is_empty() || env.bytes.len() > MAX_ENVELOPE_LEN {
                    return Err(CoreError::Refused("envelope size is out of range"));
                }
                Some(state::DeliveryRec {
                    contact: contact.to_vec(),
                    event_id: env.event_id.to_vec(),
                    envelope: env.bytes,
                    expires_at: env.expires_at,
                    unknown: 0,
                    accepted: 0,
                    expired: false,
                    last: 0,
                })
            }
        };
        let rec = SendRec {
            request: how.request.map(|(id, text)| self.bind_request(id, text, &built.s1)).transpose()?,
            intent_digest: how.intent.map(|(_, digest)| digest),
            receipt_seen: false,
            op,
            slate_id: built.slate_id,
            s1: built.s1.clone(),
            legacy_context: (),
            session_expired: false,
            ended_unsigned: false,
            inputs: picked.inputs.iter().map(|i| i.commit.clone()).collect(),
            change: built.change,
            amount,
            fee: picked.fee,
            r_height: tip,
            binding_interrupted: false,
            seen_at: None,
            replaces,
            invoice_return: how.invoice_return,
            branch,
            index,
            locked: false,
            cancelled: false,
            armed: None,
            fin: None,
            kernel_height: None,
            conflict_height: None,
            conflict_from_archive: false,
            dead: false,
            broadcasts: (0, 0, 0),
            invoice: false,
            late,
            delivery,
            armed_sel: None,
            held: None,
            by_search: false,
            released: false,
            direct: false,
            stopped: false,
            again: None,
        };
        let sealed = self.commit_sealed(Event::Prepared(Box::new(rec)))?;
        if how.invoice_return {
            self.local_returns.insert(built.slate_id);
        }
        self.send_contexts.insert(op, built.context);
        Ok(Prepared {
            op,
            s1: built.s1,
            sealed,
        })
    }
}
