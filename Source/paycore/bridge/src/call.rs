//! `Bridge::call` and what it leans on: the signing tip, held replies, automatic finalizing, slates in and out, the balance.
//! Methods of `Bridge`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Handle one JSON-RPC 2.0 request and return the response text. Never
    /// panics on any input. A request without `id` (a notification) is
    /// executed and answered with an empty string. Batches are not supported.
    pub fn call(&mut self, request: &str) -> String {
        if request.len() > MAX_REQUEST_LEN {
            return respond(
                Value::Null,
                Err(fail(-32600, "invalid_request", "too large")),
            );
        }
        let parsed: Value = match serde_json::from_str(request) {
            Ok(v) => v,
            Err(_) => return respond(Value::Null, Err(fail(-32700, "parse_error", ""))),
        };
        let Some(obj) = parsed.as_object() else {
            return respond(Value::Null, Err(fail(-32600, "invalid_request", "")));
        };
        let id = obj.get("id").cloned();
        let valid_id = matches!(
            id,
            None | Some(Value::Null) | Some(Value::Number(_)) | Some(Value::String(_))
        );
        let method = obj.get("method").and_then(Value::as_str);
        let (Some(method), true, Some("2.0")) =
            (method, valid_id, obj.get("jsonrpc").and_then(Value::as_str))
        else {
            return respond(Value::Null, Err(fail(-32600, "invalid_request", "")));
        };
        let empty = Map::new();
        let params = match obj.get("params") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(m)) => m,
            Some(_) => {
                return respond(
                    id.unwrap_or(Value::Null),
                    Err(bad_params("params must be an object")),
                )
            }
        };
        let clock = self.ports.local.clone();
        let started = clock.now();
        let result = self.dispatch(method, &Params(params));
        // the debug log (`GRINSIGHT_LOG=bridge=...`): the method, the time
        // and the error's kind; never the parameters or the reason
        let ms = clock.since(started).as_millis();
        match &result {
            Ok(_) => fly_debug_log::dlog!(Bridge, Trace, "{method} ok {ms} ms"),
            // a part that is not running answers every round the same way: a state, not news
            Err(failed) if matches!(failed.kind, "no_onion" | "no_mailbox" | "no_chain") => {
                fly_debug_log::dlog!(Bridge, Trace, "{method} failed {} ({}) {ms} ms", failed.kind, failed.code)
            }
            Err(failed) => fly_debug_log::dlog!(Bridge, Debug, "{method} failed {} ({}) {ms} ms", failed.kind, failed.code),
        }
        match id {
            Some(id) => respond(id, result),
            None => String::new(),
        }
    }

    pub(crate) fn wallet_basis(&self) -> ports::PaymentBasis {
        let basis = self.ports.chain.payment_basis();
        let state = match basis.state {
            fly_paycore_wallet::ChainState::AtTip
                if basis.selected.is_none() || basis.selected != self.core.tip() =>
            {
                fly_paycore_wallet::ChainState::Behind
            }
            state => state,
        };
        // how many confirmations make an incoming payment "received" is the
        // owner's to say (K190); the chain layer's number stands until they do
        ports::PaymentBasis { state, k_conf: self.k_conf_owner.unwrap_or(basis.k_conf).max(1), ..basis }
    }

    pub(crate) fn with_signing_chain<T>(
        &mut self,
        sign: impl FnOnce(&mut Core<D, G, K>, Option<(u64, [u8; 32])>, &mut dyn FnMut() -> bool) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let selected = self.wallet_basis().signing_tip();
        let chain = &self.ports.chain;
        let mut still_current = || selected.is_some() && chain.payment_basis().signing_tip() == selected;
        sign(&mut self.core, selected, &mut still_current)
    }

    pub(crate) fn finalize_held(&mut self, op: &[u8; 16]) -> Result<Finalized, CoreError> {
        self.with_signing_chain(|core, selected, check| core.send_finalize_held_if_current(op, selected, check))
    }

    pub(crate) fn wait_for_user_signature(&mut self, op: &[u8; 16]) {
        if self.core.send_held(op).is_some() || self.core.send_waiting_for_chain(op) {
            self.auto_finalize.remove(op);
            self.manual_finalize.insert(*op);
        }
    }

    pub(crate) fn auto_finalize_held(&mut self, op: &[u8; 16]) -> Result<(), CoreError> {
        if self.manual_finalize.contains(op) {
            return Err(CoreError::Refused("the held reply waits for the owner's signature"));
        }
        self.finalize_held(op)?;
        Ok(())
    }

    pub(crate) fn reply_needs_signature(&self, op: &[u8; 16]) -> bool {
        self.core.send_held(op).is_some()
            && (self.manual_finalize.contains(op) || (!self.auto_sign && !self.auto_finalize.contains_key(op)))
    }

    /// A window can attach again while the wallet process is still open.
    pub(crate) fn auto_finalizing_seconds(&self, op: &[u8; 16], status: SendStatus) -> Option<u64> {
        if !matches!(status, SendStatus::Prepared | SendStatus::Finalized) && !self.core.send_waiting_for_chain(op) {
            return None;
        }
        let started = *self.auto_finalize.get(op)?;
        Some(self.ports.local.since(started).as_secs())
    }

    pub(crate) fn require_signing_tip(&self) -> Result<(), CoreError> {
        self.wallet_basis().signing_tip()
            .map(|_| ())
            .ok_or(CoreError::Refused("waiting for a verified chain before signing"))
    }

    pub(crate) fn automatic_reply_with_output(&self, slate: &[u8], minimum: u64) -> Result<(Vec<u8>, [u8; 33]), CoreError> {
        if !self.ports.chain.unattended_receive_allowed() {
            return Err(CoreError::Refused(AUTO_RECEIVE_CHAIN));
        }
        let reply = self.core.receive_stateless_with_output(slate, minimum)?;
        // An unpublished stateless reply can be discarded if policy changed
        // during signing. A saved transport envelope follows its own retry rules.
        if !self.ports.chain.unattended_receive_allowed() {
            return Err(CoreError::Refused(AUTO_RECEIVE_CHAIN));
        }
        Ok(reply)
    }

    pub(crate) fn outgoing_state(&self, op: &[u8; 16], status: SendStatus) -> &'static str {
        if status == SendStatus::Unknown && self.core.send_waiting_for_chain(op) {
            "awaiting_chain"
        } else if status == SendStatus::Dead && self.core.send_death_inferred(op) && !self.kernel_history.ruled_out(op) {
            // Nobody saw it fail: it may be in a block the wallet missed.
            status_name(SendStatus::Contested)
        } else if self.core.send_stopped(op) {
            "stopped"
        } else {
            status_name(status)
        }
    }

    pub(crate) fn slate_in(&mut self, p: &Params<'_>) -> Result<Vec<u8>, Fail> {
        let text = p.text("slate")?;
        self.decode_text(text)
            .map_err(|e| if self.core.money_locked() { CoreError::MoneyLocked.into() } else { fail(-32030, "codec", &e) })
    }

    pub(crate) fn slate_out(&mut self, slate: &[u8]) -> Result<Value, Fail> {
        encode_text(self.slatepack, self.ports.codec.as_mut(), slate)
            .map(Value::String)
            .map_err(|e| fail(-32030, "codec", &e))
    }

    pub(crate) fn finalized(&mut self, fin: &Finalized) -> Result<Value, Fail> {
        let summary = fly_paycore_wallet::slate_summary(&fin.s3)?;
        let proof = match &fin.payment_proof {
            None => Value::Null,
            Some(p) => json!({
                "amount": p.amount.to_string(),
                "excess": hex(&p.excess),
                "sender_address": hex(&p.sender_address),
                "receiver_address": hex(&p.receiver_address),
                "signature": hex(&p.signature),
            }),
        };
        Ok(json!({
            "tx": hex(&fin.tx),
            "slate": self.slate_out(&fin.s3)?,
            "excess": hex(&fin.excess),
            "amount": (summary.amount > 0).then(|| summary.amount.to_string()),
            "fee": (summary.fee > 0).then(|| summary.fee.to_string()),
            "payment_proof": proof,
        }))
    }

    pub(crate) fn balance_json(&self, basis: &ports::PaymentBasis) -> Value {
        let b = self.core.balance();
        // While the search for old outputs is under way the sums
        // are what the wallet knows, not all the seed holds: an
        // output may yet be found, and one may yet prove spent.
        // The sums are given as they are, with that said.
        let incomplete = self.core.old_search().is_some_and(|search| search.next.is_some());
        json!({
            "current": !incomplete && basis.signing_tip().is_some(),
            "spendable": b.spendable.to_string(),
            "reserved": b.reserved.to_string(),
            "immature": b.immature.to_string(),
            // K195: unspent and marked "not to be spent" by the owner
            "kept": b.kept.to_string(),
            "incomplete": incomplete,
        })
    }
}
