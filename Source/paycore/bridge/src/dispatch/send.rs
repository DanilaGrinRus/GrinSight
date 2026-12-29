//! `Bridge::dispatch`, sending: `paycore.send.*`.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn rpc_send_intent(&mut self) -> Result<Value, Fail> {
        if let Some(op) = self.core.pending_send_receipt() {
            return Ok(json!({"pending": hex(&op)}));
        }
        let mut id = [0u8; 16];
        getrandom::getrandom(&mut id).map_err(|_| CoreError::Rng)?;
        Ok(json!({"intent_id": hex(&id)}))
    }

    pub(super) fn rpc_send_ack(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        self.core.acknowledge_send_receipt(&p.bytes::<16>("op")?)?;
        Ok(json!({}))
    }

    pub(super) fn rpc_send_quote(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let terms = p.send_terms()?;
        let expired = p.bytes_opt::<16>("expired_contact_op")?;
        let quote = self.core.send_quote_after_cancel(&terms, expired.as_ref())?;
        Ok(json!({
            "entered": quote.entered.to_string(),
            "amount": quote.amount.to_string(),
            "fee": quote.fee.to_string(),
            "debit": quote.debit.to_string(),
        }))
    }

    pub(super) fn rpc_send_prepare(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let terms = p.send_terms()?;
        // This includes manual, contact, late and selected-input drafts.
        if !self.ports.chain.draft_allowed() {
            return Err(CoreError::Refused("waiting for verified chain history before reserving inputs").into());
        }
        let ttl = p.amount_or("ttl_cutoff_height", 0)?;
        let proof_to = p.bytes_opt::<32>("proof_to")?;
        let replaces = p.bytes_opt::<16>("replaces")?;
        let late = p.flag("late")?;
        let not_a_repeat = p.flag("not_a_repeat")?;
        let deliver_to = p.bytes_opt::<32>("deliver_to")?;
        let auto_finalize = p.flag("auto_finalize")?;
        if auto_finalize && deliver_to.is_none() {
            return Err(bad_params("auto_finalize needs a delivery contact"));
        }
        let priced = ["amount_includes_fee", "auto_fee", "expected_amount", "expected_fee"]
            .iter()
            .any(|key| p.0.contains_key(*key));
        let expected = if priced {
            Some((p.amount("expected_amount")?, p.amount("expected_fee")?))
        } else {
            None
        };
        if (terms.chosen.is_some() || priced) && (late || replaces.is_some() || not_a_repeat) {
            return Err(bad_params("inputs and send quotes are for ordinary payments only"));
        }
        let intent = if let Some(id) = p.bytes_opt::<16>("intent_id")? {
            if expected.is_none() { return Err(bad_params("intent_id requires quoted terms")); }
            let canonical: BTreeMap<_, _> = p.0.iter().collect();
            let bytes = serde_json::to_vec(&canonical).map_err(|_| bad_params("invalid intent"))?;
            let digest = fly_paycore_wallet::send_intent_digest(&bytes);
            if self.core.send_intent_replay(&id, &digest)? {
                return Ok(json!({"op":hex(&id), "replayed":true}));
            }
            Some((id, digest))
        } else { None };
        if let Some(to) = deliver_to {
            if replaces.is_some() || not_a_repeat {
                return Err(bad_params(
                    "deliver_to cannot be combined with replaces or not_a_repeat",
                ));
            }
            let slatepack = self.slatepack;
            let addresses = self.delivery_addresses(&to)?;
            if !self.mailboxes.running() { return Err(no_mailbox()); }
            if self.mailboxes.nostr_waiting(&to) {
                return Err(fail(-32019, "transport_starting", ""));
            }
            let codec = &mut self.ports.codec;
            let mailbox = &mut self.mailboxes;
            let mut seal = |s1: &[u8]| -> Result<Envelope, String> {
                let text = delivery_text(codec.as_mut(), s1, slatepack, addresses)?;
                mailbox.seal(&to, &text)
            };
            let prepared = if let Some(expected) = expected {
                self.core.send_prepare_priced_intent(terms, expected, ttl, proof_to, Some((to, &mut seal)), intent)?
            } else if let Some((inputs, spend_kept)) = terms.chosen {
                self.core.send_prepare_chosen(terms.entered, ttl, inputs, spend_kept, proof_to, Some((to, &mut seal)))?
            } else {
                self.core.send_prepare_delivery(terms.entered, ttl, proof_to, late, to, &mut seal)?
            };
            if auto_finalize {
                self.auto_finalize.insert(prepared.op, self.ports.clock.monotonic_now());
            }
            // a new payment to a contact gives it a clean slate
            self.strikes.remove(&to);
            return Ok(json!({
                "op": hex(&prepared.op),
                "slate": self.slate_out(&prepared.s1)?,
                "delivery": "queued",
            }));
        }
        if let Some(expected) = expected {
            let prepared = self.core.send_prepare_priced_intent(terms, expected, ttl, proof_to, None, intent)?;
            return Ok(json!({ "op": hex(&prepared.op), "slate": self.slate_out(&prepared.s1)? }));
        }
        if let Some((inputs, spend_kept)) = terms.chosen {
            let prepared = self.core.send_prepare_chosen(terms.entered, ttl, inputs, spend_kept, proof_to, None)?;
            return Ok(json!({ "op": hex(&prepared.op), "slate": self.slate_out(&prepared.s1)? }));
        }
        let amount = terms.entered;
        let prepared = match (late, proof_to, replaces) {
            (true, _, None) => self.core.send_prepare_late(amount, ttl, proof_to)?,
            (true, _, Some(_)) => {
                return Err(bad_params("late lock cannot replace an operation"))
            }
            (false, Some(to), None) => {
                if not_a_repeat {
                    return Err(bad_params(
                        "proof_to cannot be combined with not_a_repeat",
                    ));
                }
                self.core.send_prepare_with_proof(amount, ttl, to)?
            }
            (false, Some(_), Some(_)) => {
                return Err(bad_params("proof_to cannot be combined with replaces"))
            }
            (false, None, _) => {
                self.core
                    .send_prepare(amount, ttl, replaces, not_a_repeat)?
            }
        };
        Ok(json!({
            "op": hex(&prepared.op),
            "slate": self.slate_out(&prepared.s1)?,
        }))
    }

    pub(super) fn rpc_send_finalize(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        let s2 = self.slate_in(p)?;
        self.core.send_hold_reply(&op, &s2)?;
        self.forget_onion_send(&op);
        self.wait_for_user_signature(&op);
        let fin = self.finalize_held(&op)?;
        self.finalized(&fin)
    }

    pub(super) fn rpc_send_close_interrupted(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        self.core.send_close_interrupted(&op)?;
        self.forget_onion_send(&op);
        self.auto_finalize.remove(&op);
        self.manual_finalize.remove(&op);
        Ok(json!({}))
    }

    pub(super) fn rpc_send_cancel(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        // `release_locked`: the user was told that a payment locked
        // after a rollback may have been signed, and gives it up
        let op = p.bytes::<16>("op")?;
        let release_locked = p.flag("release_locked")?;
        if let Some(mailbox) = self.mailboxes.nostr.as_mut() {
            if let Some(id) = mailbox.publishing_payment() {
                // Even a rollback-locked operation has to stop its current
                // attempt. Its envelope is no longer eligible for reading.
                if self.publish_wait.get(&op).is_some_and(|wait| wait.is_relay_offer(&id)) {
                    mailbox.stop_payment(&id);
                }
            }
        }
        if release_locked {
            self.core.send_release_locked(&op)?;
        } else {
            self.core.send_cancel(&op)?;
        }
        self.forget_onion_send(&op);
        Ok(json!({}))
    }

    pub(super) fn rpc_send_status(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        let st = self.core.send_status(&op).ok_or(CoreError::NotFound)?;
        let observed = self.core.send_kernel_height(&op);
        let history_is_current = observed.is_none() && self.at_tip
            && self.core.old_search().is_none_or(|search| search.next.is_none())
            && self.wallet_basis().state == fly_paycore_wallet::ChainState::AtTip;
        let historical = self.kernel_history.evidence(&op).filter(|_| history_is_current);
        let (accepted, rejected, unknown) =
            self.core.broadcast_attempts(&op).unwrap_or((0, 0, 0));
        let obs = self.core.observe_send(&op).ok_or(CoreError::NotFound)?;
        Ok(json!({
            "state": if historical.is_some() { "confirmed" } else { self.outgoing_state(&op, st) },
            "kernel_height": observed.or(historical.map(|e| e.height)),
            "kernel_from_history": historical.is_some(),
            "kernel_history_uncovered": history_is_current && self.kernel_history.uncovered(&op),
            "kernel_height_bound": self.core.send_kernel_height_bound(&op) || historical.is_some_and(|e| !e.exact),
            "session_expired": self.core.send_session_expired(&op),
            "proven_unsigned": historical.is_none() && self.core.send_proven_unsigned(&op),
            "reserve": obs.reserve,
            "conflict": obs.conflict,
            "broadcasts": { "accepted": accepted, "rejected": rejected, "unknown": unknown },
            "delivery": self.core.delivery_status(&op).map(delivery_name),
            "reply_held": self.core.send_held(&op).is_some() || self.core.send_waiting_for_chain(&op),
            "reply_needs_signature": self.reply_needs_signature(&op),
            "auto_finalizing_seconds": historical.is_none().then(|| self.auto_finalizing_seconds(&op, st)).flatten(),
        }))
    }

    pub(super) fn rpc_send_hold_reply(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        if p.0.contains_key("slate") {
            let s2 = self.slate_in(p)?;
            self.core.send_hold_reply(&op, &s2)?;
            self.forget_onion_send(&op);
        } else if self.core.send_held(&op).is_none() && !self.core.send_waiting_for_chain(&op) {
            return Err(CoreError::Refused("no reply is held for this operation").into());
        }
        self.wait_for_user_signature(&op);
        Ok(json!({}))
    }

    pub(super) fn rpc_send_finalize_held(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        // the user looked at the payment and confirmed it
        let op = p.bytes::<16>("op")?;
        self.wait_for_user_signature(&op);
        let fin = self.finalize_held(&op)?;
        self.finalized(&fin)
    }

    pub(super) fn rpc_send_review(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        let review = self.core.prepared_slate(&op)?;
        let s1 = self.core.prepared_s1(&op)?;
        let slate = match self.core.request_answer_for_send(&op)? {
            Some(answer) => Value::String(answer),
            None => self.slate_out(&s1)?,
        };
        Ok(json!({ "op": hex(&op), "amount": review.amount.to_string(), "fee": review.fee.to_string(),
            "receiver_address": review.receiver.map(|key| hex(&key)),
            "can_cancel": !self.core.send_waiting_for_chain(&op),
            "request_id": self.core.send_request_id(&op).map(|id| hex(&id)),
            "to_contact": self.core.delivery_contact(&op).is_some(),
            "slate_id": hex(&review.id), "slate": slate }))
    }

    pub(super) fn rpc_send_result(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
        self.finalized(&fin)
    }

    pub(super) fn rpc_send_broadcast(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        if self.kernel_history.evidence(&op).is_some() {
            return Err(CoreError::Refused("this payment has already been proved in the chain").into());
        }
        if self.core.send_status(&op).is_none() {
            return Err(CoreError::NotFound.into());
        }
        let (direct, again) = (p.flag("direct")?, p.flag("again")?);
        if self.core.send_stopped(&op) {
            // It may have been paid already: a plain "send" is not enough.
            if !again {
                return Err(CoreError::Refused("this payment is only sent again when the owner says so").into());
            }
            self.require_publication_tip()?;
            self.core.send_again(&op)?;
        }
        if !Self::publication_candidates(&self.core, &self.kernel_history).contains_key(&op) {
            return Err(CoreError::Refused("payment is not awaiting publication").into());
        }
        self.require_publication_tip()?;
        let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
        // the same stored bytes every time; nothing is signed here.
        // `direct`: the owner agrees that this one payment may go out
        // from this computer's address if Tor fails to send it (K192)
        // K198: the agreement is written with the payment before it
        // is acted on, and holds for every later sending of it
        if direct {
            self.core.send_agree_direct(&op)?;
        }
        let outcome = if self.core.send_direct(&op) {
            self.ports.broadcaster.post_tx_direct(&fin.tx)
        } else {
            self.ports.broadcaster.post_tx(&fin.tx)
        };
        self.core.send_broadcast_result(&op, outcome)?;
        self.posted.insert(op, (Instant::now(), outcome));
        Ok(json!({ "outcome": outcome_name(outcome) }))
    }
}
