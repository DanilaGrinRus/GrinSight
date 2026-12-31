//! `Bridge::dispatch`, receiving: `paycore.receive.*`.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn rpc_receive_draft(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let s1 = self.slate_in(p)?;
        let now = self.ports.clock.confirmed_time();
        let s2 = self.core.receive_draft(&s1, now)?;
        Ok(json!({ "slate": self.slate_out(&s2)? }))
    }

    pub(super) fn rpc_receive_auto(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let s1 = self.slate_in(p)?;
        let min = p.amount_or("min_amount", 0)?;
        let (s2, _) = self.automatic_reply_with_output(&s1, min)?;
        Ok(json!({ "slate": self.slate_out(&s2)? }))
    }

    pub(super) fn rpc_receive_set_auto(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let on = match p.0.get("on") {
            Some(Value::Bool(b)) => *b,
            _ => return Err(bad_params("on")),
        };
        let authenticated = self.ports.chain.rangeproofs_authenticated();
        self.core.set_auto_receive(on, authenticated)?;
        self.auto_receive_failure = None;
        self.auto_receive_failure_notice = false;
        Ok(json!({ "auto_receive_since": self.core.auto_receive_since() }))
    }

    pub(super) fn rpc_receive_status(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        let ports::PaymentBasis { state, k_conf, .. } = self.wallet_basis();
        let obs = self
            .core
            .observe_incoming(&id, state, k_conf)
            .ok_or(CoreError::NotFound)?;
        Ok(obs.to_json())
    }

    // K191: the reply made to an incoming payment, again, as it is kept
    pub(super) fn rpc_receive_reply(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        let s2 = self.core.incoming_reply(&id).ok_or(CoreError::NotFound)?;
        Ok(json!({ "slate": self.slate_out(&s2)? }))
    }

    // K200: the sender's request of an incoming payment, again, as it came
    pub(super) fn rpc_receive_request(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        let s1 = self.core.incoming_request(&id).ok_or(CoreError::NotFound)?;
        Ok(json!({ "slate": self.slate_out(&s1)? }))
    }

    pub(super) fn rpc_receive_abandon(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        let request = self.core.incoming_request(&id).and_then(|s1| self.core.delivery_request(&s1).ok());
        self.core.draft_abandon(&id)?;
        if let Some((fingerprint, _)) = request {
            self.stop_replies_to(&fingerprint);
        }
        Ok(json!({}))
    }

    pub(super) fn rpc_receive_expire(&mut self) -> Result<Value, Fail> {
        let now = self.ports.clock.confirmed_time();
        let closed = self.core.drafts_expire(now)?;
        Ok(json!({ "closed": closed }))
    }
}
