//! `Bridge::dispatch`, the wallet at a glance: its outputs, its history, a slate read, the owner's settings.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn rpc_info(&mut self) -> Result<Value, Fail> {
        Ok(json!({
            "api_version": API_VERSION,
            "max_request_len": MAX_REQUEST_LEN,
            "max_slate_len": fly_paycore_wallet::MAX_SLATE_LEN,
            "max_open_drafts": fly_paycore_wallet::MAX_OPEN_DRAFTS,
            "draft_ttl_secs": fly_paycore_wallet::DRAFT_TTL_SECS,
            "r_undo": fly_paycore_wallet::R_UNDO,
            "tip_height": self.core.tip_height(),
            "auto_receive_since": self.core.auto_receive_since(),
            "auto_receive_error": self.auto_receive_failure.as_ref().map(|(_, error)| &error.reason),
            // key branches this journal opened, and whether that is above the risk budget
            "branches": self.core.branches().branches().len(),
            "branch_budget_exceeded": self.core.branch_budget_exceeded(),
            "keys_used_elsewhere": self.core.standard_keys_used_elsewhere(),
            "coin_returned": self.core.coin_returned(),
            "storage_stopped": self.core.storage_stopped(),
            "words_due": self.core.may_receive().is_err(),
        }))
    }

    pub(super) fn rpc_address(&mut self) -> Result<Value, Fail> {
        let (key, address) = self.core.receive_addresses()?;
        Ok(json!({ "address": hex(&key), "slatepack": address }))
    }

    pub(super) fn rpc_outputs_list(&mut self) -> Result<Value, Fail> {
        let list: Vec<Value> = self
            .core
            .outputs()
            .into_iter()
            .map(|o| {
                json!({
                    "commit": hex(&o.commit),
                    "amount": o.value.to_string(),
                    "height": o.height,
                    "by_search": o.old,
                    "coinbase": o.coinbase,
                    "state": if o.reserved { "reserved" } else if o.immature { "immature" } else { "spendable" },
                    "kept": o.kept,
                    "main_account": o.main_account,
                    "key_index": o.key_index,
                    "returned": o.returned,
                })
            })
            .collect();
        // 0.5.2B-ref step 4: new outputs (and a move) take m/0/0/n only once
        // the wallet knows which of those keys its words were given
        Ok(json!({ "outputs": list, "tip_height": self.core.tip_height(), "standard_ready": self.at_tip && self.core.standard_keys_ready() }))
    }

    pub(super) fn rpc_outputs_keep(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let commit = p.bytes::<33>("commit")?;
        let on = match p.0.get("on") {
            Some(Value::Bool(on)) => *on,
            _ => return Err(bad_params("on")),
        };
        self.core.output_keep(&commit, on)?;
        Ok(json!({ "kept": on }))
    }

    // K196: selected outputs into one, by a payment to this wallet
    // itself. Never release an uncertain signature or retry a
    // write through a failed store. The history survives restart.
    pub(super) fn rpc_outputs_collect(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let chosen = p.commits_opt("inputs")?;
        let spend_kept = p.flag("spend_kept")?;
        if spend_kept && chosen.is_none() {
            return Err(bad_params("spend_kept goes with inputs"));
        }
        // asked what it would come to: nothing is made or written
        let plan = p.flag("plan")?;
        if !plan { self.require_signing_tip()?; }
        let (commits, amount, fee) = self.core.collect_plan(chosen.as_deref(), MAX_COLLECT)?;
        let quote = self_payment_quote(&commits, amount, fee, spend_kept);
        if plan { return Ok(quote); }
        require_self_payment_quote(p, &quote)?;
        let (prepared, amount, fee, count) = self.core.collect_prepare(Some(commits), spend_kept, MAX_COLLECT)?;
        let op = prepared.op;
        let result = (|| -> Result<Value, Fail> {
            let slate = self.slate_out(&prepared.s1)?;
            let mut ask = Map::new();
            ask.insert("slate".into(), slate);
            let reply = self.dispatch("paycore.receive.draft", &Params(&ask))?;
            let mut end = Map::new();
            end.insert("op".into(), json!(hex(&op)));
            end.insert("slate".into(), reply.get("slate").cloned().unwrap_or(Value::Null));
            self.dispatch("paycore.send.finalize", &Params(&end))
        })();
        let done = match result {
            Ok(done) => done,
            Err(err) => {
                // S1 never left this call. Only a durable cancellation
                // of an unarmed operation can unlock the inputs.
                if self.core.send_status(&op) == Some(SendStatus::Prepared)
                    && !self.core.send_locked(&op) && self.core.armed_at(&op).is_none()
                    && self.core.send_cancel(&op).is_ok()
                {
                    // The inputs are free either way; a reply left behind only takes a place.
                    let _ = self.core.give_up_own_draft(&op, &prepared.s1);
                    return Err(fail(-32027, "collect_cancelled", &err.reason));
                }
                return Err(err);
            }
        };
        Ok(json!({ "op": hex(&op), "amount": amount.to_string(), "fee": fee.to_string(), "inputs": count, "tx": done.get("tx").cloned().unwrap_or(Value::Null) }))
    }

    pub(super) fn rpc_history(&mut self) -> Result<Value, Fail> {
        let basis = self.wallet_basis();
        let history_is_current = self.history_is_current(basis.state);
        // `settled`, `proved_height` and `uncovered_before` are for showing:
        // what was so when the wallet last stood at the tip. Whoever acts on a
        // payment goes by `status` and `state`, which are of this moment.
        let vouched = self.vouched_height(basis.state);
        let settled_at = |height: u64| vouched.and_then(|by| by.checked_sub(height)).is_some_and(|above| above.saturating_add(1) >= basis.k_conf);
        let outgoing = self.core.sends_with_reservations();
        let replacements = self.core.active_replacements();
        let sends: Vec<Value> = outgoing
            .into_iter()
            .map(|(op, st, amount, fee, reserved)| {
                let observed = self.core.send_kernel_height(&op);
                let excess = self.core.send_kernel_excess(&op);
                let historical = (history_is_current && observed.is_none())
                    .then(|| self.kernel_history.evidence(&op)).flatten();
                let proved = observed.is_none().then(|| self.kernel_history.evidence(&op)).flatten();
                let (accepted, rejected, unknown) = if st == SendStatus::Finalized {
                    self.core.broadcast_attempts(&op).unwrap_or_default()
                } else {
                    (0, 0, 0)
                };
                let seen = self.core.send_seen_at(&op).filter(|_| proved.is_none());
                let mut row = json!({
                    "op": hex(&op),
                    "state": if historical.is_some() { "confirmed" } else { self.outgoing_state(&op, st) },
                    "amount": amount.to_string(),
                    "fee": fee.to_string(),
                    "delivery": self.core.delivery_status(&op).map(delivery_name),
                    "delivery_expires_at": self.core.delivery_deadline(&op),
                    "reply_held": self.core.send_held(&op).is_some() || self.core.send_waiting_for_chain(&op),
                    "reply_needs_signature": self.reply_needs_signature(&op),
                    "auto_finalizing_seconds": historical.is_none().then(|| self.auto_finalizing_seconds(&op, st)).flatten(),
                    "request_id": self.core.send_request_id(&op).map(|id| hex(&id)),
                    "invoice": self.core.send_is_invoice(&op),
                    "can_close_signing": self.core.send_can_close_interrupted(&op),
                    "can_return_interrupted": self.core.send_can_return_interrupted(&op),
                    "locked": self.core.send_locked(&op),
                    "session_expired": self.core.send_session_expired(&op),
                    "deliver_to": self.core.delivery_contact(&op).map(|key| hex(&key)),
                    "kernel_height": observed.or(historical.map(|e| e.height)),
                    "kernel_excess": excess.map(|e| hex(&e)),
                    "kernel_from_history": historical.is_some(),
                    "kernel_height_bound": self.core.send_kernel_height_bound(&op) || historical.is_some_and(|e| !e.exact),
                    "kernel_history_bytes": self.kernel_history.consent(&op),
                    "kernel_history_reading": self.kernel_history.working(&op),
                    "kernel_history_uncovered": history_is_current && observed.is_none() && self.kernel_history.uncovered(&op),
                    "settled": observed.or(proved.map(|e| e.height)).or(seen).is_some_and(settled_at),
                    "seen_height": seen,
                    "proved_height": proved.map(|e| e.height),
                    "proved_bound": proved.is_some_and(|e| !e.exact),
                    "uncovered_before": observed.is_none() && self.kernel_history.uncovered(&op),
                    // the payment's own number: an incoming payment
                    // with the same one is this wallet paying itself (K196)
                    "slate_id": self.core.send_slate_id(&op).map(|id| hex(&id)),
                    // K197: the payment this one replaces, and the
                    // payment under way that replaces this one
                    "direct": self.core.send_direct(&op),
                    "broadcast_accepted": accepted > 0,
                    "broadcast_pending": unknown > 0 && rejected == 0,
                    "replaces": self.core.send_replaces(&op).map(|id| hex(&id)),
                    "replaced_by": replacements.get(&op).map(|id| hex(id)),
                    "made_height": self.core.send_made_height(&op),
                    "signed": excess.is_some(),
                    // no reply to it was chosen for signing here
                    "unsigned": self.core.send_unsigned(&op),
                });
                if let Some(value) = reserved {
                    row["reserved"] = Value::String(value.to_string());
                }
                row
            })
            .collect();
        drop(replacements);
        let drafts = self.core.incomings();
        let incoming: Vec<Value> = drafts.into_iter()
            .map(|(id, value, abandoned)| {
                let evidence = self.core.observe_incoming(&id, basis.state, basis.k_conf);
                let seen = self.core.incoming_seen_at(&id);
                // the block it was read in says more than one by which it was there
                let found_by = self.core.incoming_found_by(&id).filter(|_| seen.is_none());
                let request = self.core.incoming_request(&id);
                let fee = request.as_deref()
                    .and_then(|s1| fly_paycore_wallet::slate_summary(s1).ok())
                    .filter(|s1| s1.stage == SlateStage::S1 && s1.fee > 0)
                    .map(|s1| s1.fee.to_string());
                json!({
                    "status": evidence.as_ref().map(|o| o.status),
                    "status_rule": evidence.as_ref().and_then(|o| o.status_rule).map(|r| format!("{r:?}")),
                    "settled": vouched.is_some_and(|by| self.core.incoming_settled_by(&id, by, basis.k_conf))
                        || seen.is_some_and(settled_at),
                    "seen_height": seen,
                    "slate_id": hex(&id),
                    "request_id": self.core.incoming_request_id(&id).map(|req| hex(&req)),
                    "amount": value.to_string(),
                    "fee": fee,
                    "abandoned": abandoned,
                    // its key is already used on the chain: cancelled, the owner is told
                    "key_reused": self.core.incoming_key_reused(&id),
                    // handed out while the search for old outputs runs: checked again
                    "rechecking": !abandoned && self.core.old_search_running(),
                    "session_expired": self.core.invoice_session_expired(&id),
                    "signature_unknown": self.core.invoice_signature_unknown(&id),
                    "can_close_signing": self.core.invoice_can_close_interrupted(&id),
                    "kernel_height": self.core.incoming_kernel_height(&id),
                    // its block passed while the wallet was away and the search
                    // found the money: in the chain by this block, and whether
                    // that is deep enough for "received"
                    "found_by_height": found_by,
                    "found_settled": found_by.is_some_and(|by| basis.state == fly_paycore_wallet::ChainState::AtTip
                        && self.core.tip_height().and_then(|tip| tip.checked_sub(by))
                            .is_some_and(|above| above.saturating_add(1) >= basis.k_conf))
                        || (basis.state == fly_paycore_wallet::ChainState::AtTip && self.core.incoming_late_settled(&id, basis.k_conf)),
                    "kernel_excess": self.core.incoming_kernel_excess(&id).map(|e| hex(&e)),
                    "made_height": self.core.incoming_made_height(&id),
                    "reply_kept": self.core.incoming_reply(&id).is_some(),
                    // K200: the sender's text is kept and can be shown again
                    "request_kept": request.is_some(),
                    // An invoice issued here, whose text can be shown again
                    "invoice": self.core.issued_invoice(&id).is_some(),
                })
            })
            .collect();
        // K194: money that came with no record of a payment is listed too
        let found: Vec<Value> = self
            .core
            .unrecorded_outputs()
            .into_iter()
            .map(|o| {
                json!({
                    "commit": hex(&o.commit),
                    "amount": o.value.to_string(),
                    "height": o.height,
                    "by_search": o.old,
                    "settled": settled_at(o.height),
                    "coinbase": o.coinbase,
                    "spent_height": o.spent,
                    "automatic": o.automatic,
                })
            })
            .collect();
        // 0.5.2B-ref: what the same words spent elsewhere, by block
        let spent_elsewhere: Vec<Value> = self
            .core
            .spent_elsewhere()
            .into_iter()
            .map(|(height, value, outputs)| json!({ "height": height, "amount": value.to_string(), "outputs": outputs }))
            .collect();
        // payments of a copy this profile was restored from: shown, not counted
        let past: Vec<Value> = self
            .core
            .past_payments()
            .iter()
            .map(|p| {
                json!({
                    "op": p.op,
                    "slate_id": p.slate_id,
                    "incoming": p.incoming,
                    "invoice": p.invoice,
                    "amount": p.amount.to_string(),
                    "fee": p.fee.map(|fee| fee.to_string()),
                    "at": p.at,
                    "contact": p.contact,
                    "recipient": p.recipient,
                    "excess": p.excess,
                    "height": p.height,
                    "height_bound": p.height_bound,
                    "proof": p.proof.is_some(),
                })
            })
            .collect();
        let k_conf = basis.k_conf;
        // Time for sender notes must describe this exact, fully scanned snapshot.
        let receipt_time = self.receipt_time();
        Ok(json!({ "sends": sends, "incoming": incoming, "found": found, "spent_elsewhere": spent_elsewhere, "past": past,
            "at_tip": basis.state == fly_paycore_wallet::ChainState::AtTip, "receipt_time": receipt_time,
            "k_conf": k_conf, "gather": self.core.gathers(), "tip_height": self.core.tip_height() }))
    }

    /// Confirmed network time, only while every block and old output was read.
    pub fn receipt_time(&self) -> Option<u64> {
        let basis = self.wallet_basis();
        if basis.signing_tip().is_some() && !self.core.old_search_running()
            && (self.feed.is_none() || self.at_tip) { basis.confirmed_time } else { None }
    }

    pub(super) fn rpc_history_download_kernel(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let op = p.bytes::<16>("op")?;
        let bytes = p.amount("bytes")?;
        if !self.core.historical_kernel_candidates().any(|(candidate, _, _)| candidate == op)
            || !self.kernel_history.approve(&op, bytes)
        {
            return Err(CoreError::Refused("the kernel history estimate changed").into());
        }
        Ok(json!({}))
    }

    pub(super) fn rpc_slate_read(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let slate = self.slate_in(p)?;
        let sum = fly_paycore_wallet::slate_summary(&slate)?;
        Ok(json!({
            "stage": stage_name(sum.stage),
            "slate_id": hex(&sum.id),
            // a reply in the compact form does not repeat them: null,
            // never a zero a window could show as a real amount
            "amount": (sum.amount > 0).then(|| sum.amount.to_string()),
            "fee": (sum.fee > 0).then(|| sum.fee.to_string()),
            "ttl_cutoff_height": sum.ttl_cutoff_height,
            "sender_address": sum.sender.map(|a| hex(&a)),
            "receiver_address": sum.receiver.map(|a| hex(&a)),
        }))
    }

    // K190: how many confirmations make an incoming payment "received"
    pub(super) fn rpc_settings_confirmations(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let count = p.amount("count")?;
        if !(1..=MAX_K_CONF).contains(&count) {
            return Err(bad_params("count"));
        }
        self.k_conf_owner = Some(count);
        Ok(json!({ "k_conf": count }))
    }

    // K196: the owner's standing word that payments take small
    // outputs along; in memory, said again at every start
    pub(super) fn rpc_settings_gather(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let on = match p.0.get("on") {
            Some(Value::Bool(on)) => *on,
            _ => return Err(bad_params("on")),
        };
        self.core.set_gather(if on { GATHER_MOST } else { 0 });
        Ok(json!({ "gather": on }))
    }
}
