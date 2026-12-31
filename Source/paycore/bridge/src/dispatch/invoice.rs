//! `Bridge::dispatch`, payment requests and invoices: `paycore.request.*`, `paycore.invoice.*`.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn rpc_invoice_return(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        let plan = p.flag("plan")?;
        if !plan { self.require_signing_tip()?; }
        if self.kernel_history.evidence(&op).is_some() {
            return Err(fail(-32011, "refused", "the original payment was found"));
        }
        let (inputs, amount, fee) = self.core.invoice_return_plan(&op)?;
        let mut quote = self_payment_quote(&inputs, amount, fee, false);
        if let Some(quote) = quote.as_object_mut() { quote.insert("replaces".into(), json!(hex(&op))); }
        if plan { return Ok(quote); }
        require_self_payment_quote(p, &quote)?;
        let (replacement, fin) = self.with_signing_chain(|core, selected, current| {
            core.invoice_return_if_current(&op, (amount, fee), selected, current)
        })?;
        Ok(json!({ "op": hex(&replacement), "amount": amount.to_string(),
            "fee": fee.to_string(), "inputs": inputs.len(), "tx": hex(&fin.tx) }))
    }

    pub(super) fn rpc_invoice_close_interrupted(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        self.core.invoice_close_interrupted(&id)?;
        Ok(json!({}))
    }

    pub(super) fn rpc_request_issue(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let (text, id) = self.core.request_issue(p.amount("amount")?, p.text("payer")?)?;
        Ok(json!({"request": text, "request_id": hex(&id)}))
    }

    pub(super) fn rpc_request_review(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let review = self.core.request_review(p.text("request")?)?;
        let state = review.paid_op.and_then(|op| self.core.send_status(&op).map(|status| {
            if status == SendStatus::Prepared && self.core.send_session_expired(&op) {
                "session_expired"
            } else {
                self.outgoing_state(&op, status)
            }
        }));
        Ok(json!({"request_id": hex(&review.id), "amount": review.amount.to_string(),
            "fee": review.fee.to_string(), "address": review.address,
            "paid_op": review.paid_op.map(|op| hex(&op)), "state": state}))
    }

    pub(super) fn rpc_request_pay(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let request = p.text("request")?;
        let amount = p.amount("max_amount")?;
        let fee = p.amount("max_fee")?;
        if let Some(existing) = p.bytes_opt::<16>("existing_op")? {
            if self.core.request_review(request)?.paid_op != Some(existing)
                || self.core.send_status(&existing) != Some(SendStatus::Prepared)
                || self.core.send_session_expired(&existing)
                || self.core.send_locked(&existing) {
                return Err(CoreError::Conflict.into());
            }
        }
        let (op, slate, id) = self.with_signing_chain(|core, tip, current| {
            core.request_pay(request, amount, fee, tip, current)
        })?;
        Ok(json!({"op": hex(&op), "slate": slate, "request_id": hex(&id)}))
    }

    pub(super) fn rpc_request_receive(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let now = self.ports.clock.confirmed_time();
        let (s2, id) = self.core.request_receive(p.text("slate")?, now)?;
        Ok(json!({"slate": self.slate_out(&s2)?, "request_id": hex(&id)}))
    }

    pub(super) fn rpc_invoice_issue(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let amount = p.amount("amount")?;
        let now = self.ports.clock.confirmed_time();
        let (id, i1) = self.core.invoice_issue(amount, now)?;
        Ok(json!({ "slate_id": hex(&id), "slate": self.slate_out(&i1)?, "rechecked": self.core.old_search_running() }))
    }

    pub(super) fn rpc_invoice_text(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        let i1 = self.core.issued_invoice(&id).ok_or(CoreError::NotFound)?;
        Ok(json!({ "slate": self.slate_out(&i1)? }))
    }

    pub(super) fn rpc_invoice_finalize(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<16>("slate_id")?;
        let i2 = self.slate_in(p)?;
        let fin = self.core.invoice_finalize(&id, &i2)?;
        self.finalized(&fin)
    }

    pub(super) fn rpc_invoice_review(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        // the wallet's own numbers for the screen; reads only
        let i1 = self.slate_in(p)?;
        let review = self.core.invoice_review(&i1)?;
        Ok(json!({
            "slate_id": hex(&review.id),
            "amount": review.amount.to_string(),
            "fee": review.fee.to_string(),
            "ttl_cutoff_height": review.ttl_cutoff_height,
            "paid_op": review.paid.map(|op| hex(&op)),
        }))
    }

    pub(super) fn rpc_invoice_pay(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        // Both ceilings are part of the user's confirmation.
        let max = p.amount("max_amount")?;
        let max_fee = p.amount("max_fee")?;
        let i1 = self.slate_in(p)?;
        let (op, i2) = self.with_signing_chain(|core, selected, check| {
            core.invoice_pay_agreed_if_current(&i1, max, max_fee, selected, check)
        })?;
        Ok(json!({ "op": hex(&op), "slate": self.slate_out(&i2)? }))
    }
}
