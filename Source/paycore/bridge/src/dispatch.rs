//! `Bridge::dispatch`: one arm for each `paycore.*` method.
//! Moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(crate) fn dispatch(&mut self, method: &str, p: &Params<'_>) -> Result<Value, Fail> {
        match method {
            "paycore.info" => Ok(json!({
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
            })),
            "paycore.balance" => Ok(self.balance_json(&self.wallet_basis())),
            "paycore.address" => {
                let (key, address) = self.core.receive_addresses()?;
                Ok(json!({ "address": hex(&key), "slatepack": address }))
            }
            // ----- the wallet's outputs and the owner's marks (K195)
            "paycore.outputs.list" => {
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
                        })
                    })
                    .collect();
                // 0.5.2B-ref step 4: new outputs (and a move) take m/0/0/n only once
                // the wallet knows which of those keys its words were given
                Ok(json!({ "outputs": list, "tip_height": self.core.tip_height(), "standard_ready": self.core.standard_keys_ready() }))
            }
            "paycore.outputs.keep" => {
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
            "paycore.outputs.collect" => {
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
                            return Err(fail(-32026, "collect_cancelled", "unsigned collection cancelled"));
                        }
                        return Err(err);
                    }
                };
                Ok(json!({ "op": hex(&op), "amount": amount.to_string(), "fee": fee.to_string(), "inputs": count, "tx": done.get("tx").cloned().unwrap_or(Value::Null) }))
            }
            "paycore.invoice.return" => {
                let op = p.bytes::<16>("op")?;
                let plan = p.flag("plan")?;
                if !plan { self.require_signing_tip()?; }
                if self.kernel_history.evidence(&op).is_some() {
                    return Err(fail(-32011, "refused", "the original payment was found"));
                }
                let (inputs, amount, fee) = self.core.invoice_return_plan(&op)?;
                let mut quote = self_payment_quote(&inputs, amount, fee, false);
                quote["replaces"] = json!(hex(&op));
                if plan { return Ok(quote); }
                require_self_payment_quote(p, &quote)?;
                let (replacement, fin) = self.with_signing_chain(|core, selected, current| {
                    core.invoice_return_if_current(&op, (amount, fee), selected, current)
                })?;
                Ok(json!({ "op": hex(&replacement), "amount": amount.to_string(),
                    "fee": fee.to_string(), "inputs": inputs.len(), "tx": hex(&fin.tx) }))
            }
            "paycore.history" => {
                let basis = self.wallet_basis();
                let history_is_current = self.at_tip
                    && basis.state == fly_paycore_wallet::ChainState::AtTip
                    && self.core.old_search().is_none_or(|search| search.next.is_none());
                let sends: Vec<Value> = self
                    .core
                    .sends()
                    .into_iter()
                    .map(|(op, st, amount, fee)| {
                        let observed = self.core.send_kernel_height(&op);
                        let excess = self.core.send_kernel_excess(&op);
                        let historical = (history_is_current && observed.is_none())
                            .then(|| self.kernel_history.evidence(&op)).flatten();
                        let (accepted, rejected, unknown) = if st == SendStatus::Finalized {
                            self.core.broadcast_attempts(&op).unwrap_or_default()
                        } else {
                            (0, 0, 0)
                        };
                        json!({
                            "op": hex(&op),
                            "state": if historical.is_some() { "confirmed" } else { self.outgoing_state(&op, st) },
                            "amount": amount.to_string(),
                            "fee": fee.to_string(),
                            "delivery": self.core.delivery_status(&op).map(delivery_name),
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
                            // the payment's own number: an incoming payment
                            // with the same one is this wallet paying itself (K196)
                            "slate_id": self.core.send_slate_id(&op).map(|id| hex(&id)),
                            // K197: the payment this one replaces, and the
                            // payment under way that replaces this one
                            "direct": self.core.send_direct(&op),
                            "broadcast_accepted": accepted > 0,
                            "broadcast_pending": unknown > 0 && rejected == 0,
                            "replaces": self.core.send_replaces(&op).map(|id| hex(&id)),
                            "replaced_by": self.core.send_replaced_by(&op).map(|id| hex(&id)),
                            "made_height": self.core.send_made_height(&op),
                            "signed": excess.is_some(),
                        })
                    })
                    .collect();
                let drafts = self.core.incomings();
                let incoming: Vec<Value> = drafts.into_iter()
                    .map(|(id, value, abandoned)| {
                        let evidence = self.core.observe_incoming(&id, basis.state, basis.k_conf);
                        let request = self.core.incoming_request(&id);
                        let fee = request.as_deref()
                            .and_then(|s1| fly_paycore_wallet::slate_summary(s1).ok())
                            .filter(|s1| s1.stage == SlateStage::S1 && s1.fee > 0)
                            .map(|s1| s1.fee.to_string());
                        json!({
                            "status": evidence.as_ref().map(|o| o.status),
                            "status_rule": evidence.as_ref().and_then(|o| o.status_rule).map(|r| format!("{r:?}")),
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
                            "kernel_excess": self.core.incoming_kernel_excess(&id).map(|e| hex(&e)),
                            "made_height": self.core.incoming_made_height(&id),
                            "reply_kept": self.core.incoming_reply(&id).is_some(),
                            // K200: the sender's text is kept and can be shown again
                            "request_kept": request.is_some(),
                            // 0.5.2B: an invoice issued here, whose text can be shown again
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
                            "coinbase": o.coinbase,
                            "spent_height": o.spent,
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
                let k_conf = basis.k_conf;
                // Time for sender notes must describe this exact, fully scanned snapshot.
                let receipt_time = if basis.signing_tip().is_some() && !self.core.old_search_running()
                    && (self.feed.is_none() || self.at_tip) { basis.confirmed_time } else { None };
                Ok(json!({ "sends": sends, "incoming": incoming, "found": found, "spent_elsewhere": spent_elsewhere,
                    "at_tip": basis.state == fly_paycore_wallet::ChainState::AtTip, "receipt_time": receipt_time,
                    "k_conf": k_conf, "gather": self.core.gathers(), "tip_height": self.core.tip_height() }))
            }
            "paycore.history.download_kernel" => {
                let op = p.bytes::<16>("op")?;
                let bytes = p.amount("bytes")?;
                if !self.core.historical_kernel_candidates().any(|(candidate, _, _)| candidate == op)
                    || !self.kernel_history.approve(&op, bytes)
                {
                    return Err(CoreError::Refused("the kernel history estimate changed").into());
                }
                Ok(json!({}))
            }

            // ----- reading a slate before deciding (K119)
            "paycore.slate.read" => {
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

            // ----- sending
            "paycore.send.intent" => {
                if let Some(op) = self.core.pending_send_receipt() {
                    return Ok(json!({"pending": hex(&op)}));
                }
                let mut id = [0u8; 16];
                getrandom::getrandom(&mut id).map_err(|_| CoreError::Rng)?;
                Ok(json!({"intent_id": hex(&id)}))
            }
            "paycore.send.ack" => {
                self.core.acknowledge_send_receipt(&p.bytes::<16>("op")?)?;
                Ok(json!({}))
            }
            "paycore.send.quote" => {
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
            "paycore.send.prepare" => {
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
            "paycore.send.finalize" => {
                let op = p.bytes::<16>("op")?;
                let s2 = self.slate_in(p)?;
                self.core.send_hold_reply(&op, &s2)?;
                self.forget_onion_send(&op);
                self.wait_for_user_signature(&op);
                let fin = self.finalize_held(&op)?;
                self.finalized(&fin)
            }
            "paycore.send.close_interrupted" => {
                let op = p.bytes::<16>("op")?;
                self.core.send_close_interrupted(&op)?;
                self.forget_onion_send(&op);
                self.auto_finalize.remove(&op);
                self.manual_finalize.remove(&op);
                Ok(json!({}))
            }
            "paycore.invoice.close_interrupted" => {
                let id = p.bytes::<16>("slate_id")?;
                self.core.invoice_close_interrupted(&id)?;
                Ok(json!({}))
            }
            "paycore.send.cancel" => {
                // `release_locked`: the user was told that a payment locked
                // after a rollback may have been signed, and gives it up
                let op = p.bytes::<16>("op")?;
                if p.flag("release_locked")? {
                    self.core.send_release_locked(&op)?;
                } else {
                    self.core.send_cancel(&op)?;
                }
                self.forget_onion_send(&op);
                Ok(json!({}))
            }
            "paycore.send.status" => {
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
            "paycore.send.hold_reply" => {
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
            "paycore.send.finalize_held" => {
                // the user looked at the payment and confirmed it
                let op = p.bytes::<16>("op")?;
                self.wait_for_user_signature(&op);
                let fin = self.finalize_held(&op)?;
                self.finalized(&fin)
            }

            // ----- transport identity and contacts
            "paycore.identity.get" => self.identity_json(),
            "paycore.identity.create" => {
                let before = self.core.identity().map(|i| i.public);
                self.core.identity_create(p.flag("replace")?)?;
                if before != self.core.identity().map(|i| i.public) {
                    self.phrases = contact_phrase::Phrases::default();
                    self.restart_transport();
                }
                self.identity_json()
            }
            "paycore.identity.import" => {
                use subtle::ConstantTimeEq;

                let before = self.core.identity().map(|i| i.public);
                let secret = fly_paycore_wallet::nsec_decode(p.text("nsec")?)
                    .map_err(|_| bad_params("nsec"))?;
                let replace = p.flag("replace")?;
                match self.core.identity_import(&secret, replace) {
                    Ok(_) => {}
                    // An authorised retry of a backup must not rotate the identity.
                    // Equal x-only public keys alone do not imply equal store keys.
                    Err(CoreError::Conflict) if replace && self.core.identity_secret()
                        .is_some_and(|active| bool::from(active.as_slice().ct_eq(secret.as_slice()))) => {
                        return self.identity_json();
                    }
                    Err(e) => return Err(e.into()),
                }
                if before != self.core.identity().map(|i| i.public) {
                    self.phrases = contact_phrase::Phrases::default();
                    self.restart_transport();
                }
                self.identity_json()
            }
            "paycore.identity.export" => {
                // the backup of the identity; whoever reads it can speak as
                // this wallet on the transport, though not spend from it
                let secret = self.core.identity_secret().ok_or(CoreError::NotFound)?;
                let nsec = fly_paycore_wallet::nsec_encode(&secret)?;
                Ok(json!({ "nsec": nsec.as_str() }))
            }
            "paycore.contacts.list" => {
                let now = Instant::now();
                let list = self
                    .core
                    .contacts()
                    .iter()
                    .map(|c| {
                        let mut record = json!({
                            "key": hex(&c.key),
                            "npub": if c.glaux_invite.is_none() { Some(fly_paycore_wallet::npub_encode(&c.key)?) } else { None },
                            "transport": if c.glaux_invite.is_some() { "glaux" } else { "nostr" },
                            "glaux_route": c.glaux_invite.as_deref().map(|wire| {
                                let Some(body) = wire.strip_prefix("glaux5:") else { return "direct" };
                                if serde_json::from_str::<Value>(body).ok()
                                    .is_some_and(|v| v.pointer("/invite/contact/endpoint").is_some_and(Value::is_string))
                                { "auto" } else { "i2p" }
                            }),
                            "needs_signed_invite": c.glaux_invite.as_deref().is_some_and(|invite| invite.starts_with("glaux1:")),
                            "name": c.name,
                            "address": c.address.as_ref().map(|a| hex(a)),
                            "phrase": self.contact_phrase_state(&c.key, c.address.is_some(), c.glaux_invite.is_none(), now),
                            // K199: the owner compared the check code with this contact
                            "checked": c.checked,
                        });
                        if self.core.contact_from_request(&c.key) {
                            if let Some(fields) = record.as_object_mut() {
                                fields.insert("chat_only".into(), Value::Bool(true));
                            }
                        }
                        Ok(record)
                    })
                    .collect::<Result<Vec<Value>, Fail>>()?;
                Ok(json!({ "contacts": list }))
            }
            // K199: the six words both wallets show when each has the
            // other's key and address right; and the owner's mark that
            // they were compared
            "paycore.contacts.code" => {
                let key = p.bytes::<32>("key")?;
                Ok(json!({ "words": self.core.contact_code(&key)? }))
            }
            "paycore.contacts.compare" => {
                let key = p.bytes::<32>("key")?;
                if let Some(expected) = p.bytes_opt::<32>("expected_address")? {
                    if !self.core.contacts().iter().any(|c| c.key == key && c.address == Some(expected)) {
                        return Err(CoreError::Refused("the contact details changed").into());
                    }
                }
                self.start_contact_phrase(key)
            }
            "paycore.contacts.check" => {
                let key = p.bytes::<32>("key")?;
                let on = match p.0.get("on") {
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(bad_params("on")),
                };
                self.set_contact_checked(key, on)?;
                Ok(json!({ "checked": on }))
            }
            "paycore.contacts.add" | "paycore.contacts.set" => {
                let key = match p.bytes_opt::<32>("key")? {
                    Some(k) => k,
                    None => fly_paycore_wallet::npub_decode(p.text("npub")?)
                        .map_err(|_| bad_params("npub"))?,
                };
                let name = p.text("name")?;
                let address = p.bytes_opt::<32>("address")?;
                let adding = method == "paycore.contacts.add";
                if adding && self.core.has_contact(&key) {
                    return Ok(json!({"added": false}));
                }
                let before = self.contact_keys();
                if adding && p.flag("chat_only")? {
                    self.core.contact_add_from_request(key, name, address)?;
                } else if self.mailboxes.glaux_keys.contains(&key) {
                    self.core.contact_edit_glaux(key, name, address)?;
                } else {
                    self.core.contact_set(key, name, address)?;
                }
                self.invalidate_contact_phrase(&key);
                self.update_nostr_contacts(before);
                Ok(if adding { json!({"added": true}) } else { json!({}) })
            }
            // ----- text messages to contacts (K120–K122)
            "paycore.messages.send" => {
                let to = p.bytes::<32>("key")?;
                let text = p.text("text")?.to_string();
                if fly_paycore_mailbox::reserved_invitation(&text) {
                    return Err(CoreError::Refused("reserved conversation request").into());
                }
                if text.starts_with(contact_phrase::PREFIX) {
                    return Err(CoreError::Refused("reserved contact comparison message").into());
                }
                let at = unix_now();
                if !self.mailboxes.running() { return Err(no_mailbox()); }
                let mailbox = &mut self.mailboxes;
                let mut seal = |wire: &str| mailbox.seal(&to, wire);
                let targets: Vec<String> = match p.0.get("group_targets") {
                    None => Vec::new(),
                    Some(v) if v.as_array().is_some_and(|a| a.len() <= 11) =>
                        serde_json::from_value(v.clone()).map_err(|_| bad_params("group_targets"))?,
                    _ => return Err(bad_params("group_targets")),
                };
                let id = self.core.send_group_copy(to, &text, at, p.flag("group_choice")?, targets, &mut seal)?;
                Ok(json!({ "id": hex(&id), "state": "waiting" }))
            }
            // 0.5.2: messages of an earlier conversation, from the owner's
            // contact book: kept and shown as from the archive, never sent
            "paycore.messages.archive" => {
                let with = p.bytes::<32>("key")?;
                let items = p.0.get("items").and_then(Value::as_array).ok_or_else(|| bad_params("items"))?;
                if items.len() > 200 {
                    return Err(bad_params("items"));
                }
                let (mut added, mut kept) = (0u64, 0u64);
                for item in items {
                    let id = item.get("id").and_then(Value::as_str).and_then(unhex).and_then(|v| <[u8; 32]>::try_from(v).ok()).ok_or_else(|| bad_params("id"))?;
                    let text = item.get("text").and_then(Value::as_str).ok_or_else(|| bad_params("text"))?;
                    let at = item.get("at").and_then(Value::as_u64).ok_or_else(|| bad_params("at"))?;
                    let out = match item.get("dir").and_then(Value::as_str) {
                        Some("out") => true,
                        Some("in") => false,
                        _ => return Err(bad_params("dir")),
                    };
                    if text.starts_with(contact_phrase::PREFIX) || fly_paycore_mailbox::reserved_invitation(text) {
                        continue;
                    }
                    if self.core.archive_with_exit(with, id, out, text, at, p.flag("local_exit")?)? { added = added.saturating_add(1); } else { kept = kept.saturating_add(1); }
                }
                Ok(json!({ "added": added, "kept": kept }))
            }
            "paycore.messages.clear" => {
                let key = p.bytes::<32>("key")?;
                self.core.conversation_clear(key)?;
                Ok(json!({}))
            }
            "paycore.messages.list" => {
                let with = p.bytes::<32>("key")?;
                let list: Vec<Value> = self
                    .core
                    .messages(&with)
                    .into_iter()
                    .map(|m| {
                        json!({
                            "id": hex(&m.id),
                            "dir": if m.out { "out" } else { "in" },
                            "at": m.at,
                            "text": m.text,
                            "state": message_state_name(m.state),
                            "group_arrival": !m.out && self.core.group_arrival(&with, &m.id),
                        })
                    })
                    .collect();
                Ok(json!({
                    "messages": list,
                    "received_in_session": self.core.received_in_session(&with),
                }))
            }
            "paycore.messages.summary" => {
                let list: Vec<Value> = self
                    .core
                    .conversations()
                    .into_iter()
                    .map(|(key, count, at, out)| {
                        json!({
                            "key": hex(&key), "count": count, "last_at": at,
                            "last_dir": if out { "out" } else { "in" },
                            "received_in_session": self.core.received_in_session(&key),
                            "revision": self.core.conversation_revision(&key),
                        })
                    })
                    .collect();
                Ok(json!({ "conversations": list, "group_choices": self.core.group_choices() }))
            }
            "paycore.contacts.remove" => {
                let key = p.bytes::<32>("key")?;
                let before = self.contact_keys();
                self.core.contact_remove(&key)?;
                self.invalidate_contact_phrase(&key);
                self.update_glaux_contacts();
                self.update_nostr_contacts(before);
                Ok(json!({}))
            }
            "paycore.transport.status" => Ok(json!({
                "identity": self.core.identity().is_some(),
                "running": self.mailboxes.running(),
                "error": self.transport_error,
            })),
            "paycore.transport.restart" => {
                self.restart_transport();
                Ok(json!({
                    "running": self.mailboxes.running(),
                    "error": self.transport_error,
                }))
            }

            "host.glaux.status" => Ok(self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?.status()),
            "host.glaux.discovery_active" => Ok(json!(self.mailboxes.glaux.as_ref().is_some_and(|m| m.discovering_nearby()))),
            "host.glaux.issue" => {
                let days = match p.0.get("days") {
                    Some(value) => value.as_u64().ok_or_else(|| bad_params("days"))?,
                    None => 7,
                };
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                if p.0.contains_key("expected_route") && mailbox.status()["route"] != p.text("expected_route")? {
                    return Err(bad_params("GlauxMail route changed"));
                }
                mailbox.issue_invite(days)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))
            }
            "host.glaux.invitations" => self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?
                .issued_invitations().map_err(|why| fail(-32035, "glaux_refused", &why)),
            "host.glaux.archive_damaged" => {
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                let archived = mailbox.archive_damaged()
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                Ok(json!({ "archived": archived, "status": mailbox.status() }))
            }
            "host.glaux.stun" => {
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                mailbox.set_stun(p.text("servers")?)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                Ok(mailbox.status())
            }
            "host.glaux.configure" => {
                let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
                if !p.0.contains_key("enabled") { return Err(bad_params("enabled")); }
                let advertise = if p.0.contains_key("advertise") { p.text("advertise")? } else { "" };
                // 0.5.2: the owner's consent to run beside Tor comes with the request that needs it
                let beside = p.0.contains_key("beside_tor").then(|| p.flag("beside_tor")).transpose()?;
                let route = p.0.contains_key("route").then(|| p.text("route")).transpose()?;
                mailbox.configure_route(p.flag("enabled")?, p.text("listen")?, advertise, beside, route)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                Ok(mailbox.status())
            }
            "host.glaux.add" | "host.glaux.preview" => {
                let invite = p.text("invite")?.trim();
                let expected = p.bytes_opt::<32>("expected_key")?;
                let mailbox = self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?;
                let (key, address, code) = mailbox.inspect_invite(invite)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                let previous = self.core.contacts().into_iter().find(|contact| contact.key == key);
                let stored = match (expected, previous.as_ref()) {
                    (Some(expected), Some(contact)) if expected == key && contact.glaux_invite.is_some() => {
                        contact.glaux_invite.as_deref()
                    }
                    (None, None) => None,
                    (None, Some(_)) => return Err(fail(-32035, "glaux_refused", "Edit the existing GlauxMail contact to update its invitation")),
                    (Some(_), _) => return Err(fail(-32035, "glaux_refused", "GlauxMail invitation uses a different contact key")),
                };
                let (endpoint, previous_endpoint) = mailbox.invite_addresses(invite, stored, &key)
                    .map_err(|why| fail(-32035, "glaux_refused", &why))?;
                if method == "host.glaux.add" {
                    if p.text("endpoint")? != endpoint.endpoint
                        || endpoint.direct.is_some_and(|addr| p.text("direct_endpoint").ok() != Some(addr.to_string().as_str()))
                    {
                        return Err(bad_params("confirm the address from the checked invitation"));
                    }
                    self.core.contact_set_glaux(key, p.text("name")?, invite, address)?;
                    self.update_glaux_contacts();
                }
                Ok(json!({
                    "key": hex(&key), "check_code": code, "endpoint": endpoint.endpoint,
                    "direct_endpoint": endpoint.direct,
                    "previous_direct_endpoint": previous_endpoint.as_ref().and_then(|addr| addr.direct),
                    "previous_endpoint": previous_endpoint.map(|addr| addr.endpoint),
                    "without_expiry": invite.starts_with("glaux2:"),
                }))
            }

            // ----- delivery through the message transport
            "paycore.chain.sync" => self.chain_sync(),
            // what the core's decisions are made against, asked now
            "paycore.wallet.chain_status" => {
                let basis = self.wallet_basis();
                let balance = self.balance_json(&basis);
                let signing_wait = basis.signing_wait().or_else(|| {
                    self.core.old_search().is_some_and(|search| search.next.is_some())
                        .then_some(ports::SigningWait::Recovery)
                });
                // The display takes selection, time and confirmation policy from
                // the same chain reply. A selected tip without valid time cannot
                // certify the wallet, even if the provider reports it at the tip.
                Ok(json!({
                    "balance": balance,
                    "verified_cursor": basis.signing_tip(),
                    "state": match basis.state {
                        fly_paycore_wallet::ChainState::AtTip if basis.confirmed_time.is_none() => "behind",
                        fly_paycore_wallet::ChainState::AtTip => "at_tip",
                        fly_paycore_wallet::ChainState::Behind => "behind",
                        fly_paycore_wallet::ChainState::Unknown => "unknown",
                    },
                    "selected_height": basis.confirmed_time.and(basis.selected).map(|(height, _)| height),
                    "confirmed_time": basis.confirmed_time,
                    "k_conf": basis.k_conf,
                    "tip_height": self.core.tip_height(),
                    "signing_wait": signing_wait.map(ports::SigningWait::code),
                }))
            }
            "paycore.chain.status" => Ok(json!({
                "state": match self.ports.chain.chain_state() {
                    fly_paycore_wallet::ChainState::AtTip => "at_tip",
                    fly_paycore_wallet::ChainState::Behind => "behind",
                    fly_paycore_wallet::ChainState::Unknown => "unknown",
                },
                "k_conf": self.ports.chain.k_conf(),
                "rangeproofs_authenticated": self.ports.chain.rangeproofs_authenticated(),
                "selected_height": self.ports.chain.selected_tip().map(|(height, _)| height),
                "confirmed_time": self.ports.clock.confirmed_time(),
                "tip_height": self.core.tip_height(),
            })),
            // K188: a starting point made by the chain layer from the chain
            // it verified; the reason there is none is the layer's own
            "paycore.chain.point" => {
                let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                match feed.point().map(String::from_utf8) {
                    Ok(Ok(point)) if !point.is_empty() => Ok(json!({ "point": point })),
                    Ok(_) => Err(fail(-32033, "no_point", "the starting point made is not text")),
                    Err(why) => Err(fail(-32033, "no_point", &why)),
                }
            }
            "paycore.chain.checkpoint_control" => {
                let request = p.0.get("request").filter(|v| v.is_object()).ok_or_else(|| bad_params("request"))?;
                if request.get("action").and_then(Value::as_str) == Some("tx_observation") {
                    let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                    return tx_observation::read(request, |line| feed.checkpoint_control(line));
                }
                if request.get("action").and_then(Value::as_str) == Some("old_search_committed") {
                    return Err(bad_params("reserved for the wallet journal"));
                }
                // Only the wallet journal can say that old-output recovery is
                // complete. Ignore caller-supplied cursors, including on restart.
                let status;
                let request = if request.get("action").and_then(Value::as_str) == Some("status") {
                    let finished = self.core.old_search().is_none_or(|search| search.next.is_none());
                    let mut report = json!({"action":"status","wallet_ready_at":self.core.tip().filter(|_| finished)});
                    if request.get("peer_addresses") == Some(&Value::Bool(true)) {
                        report["peer_addresses"] = Value::Bool(true);
                    }
                    status = report;
                    &status
                } else { request };
                let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                let receipt = feed.checkpoint_control(&request.to_string()).map_err(|why| fail(-32033, "checkpoint_refused", &why))?;
                serde_json::from_str(&receipt).map_err(|_| fail(-32033, "checkpoint_refused", "invalid chain receipt"))
            }
            "paycore.chain.bootstrap_genesis" => {
                let feed = self.feed.as_mut().ok_or_else(no_chain)?;
                feed.schedule_genesis().map_err(|why| fail(-32033, "bootstrap_refused", &why))?;
                Ok(json!({ "scheduled": true }))
            }
            // the search for outputs older than the wallet's blocks
            "paycore.search.start" => {
                self.core.old_search_start()?;
                Ok(self.search_json())
            }
            "paycore.search.status" => Ok(self.search_json()),
            // Where the time of following the chain went since the profile
            // was opened: a measurement for whoever tunes the program, with
            // nothing of the wallet's contents in it. Milliseconds.
            "paycore.chain.timing" => {
                let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
                let wallet = self.core.timing();
                Ok(json!({
                    "rounds": self.asked.rounds,
                    "blocks": { "asked": self.asked.steps, "ask_ms": ms(self.asked.steps_took) },
                    "pieces": { "read": self.asked.pieces, "not_ready": self.asked.not_ready, "ask_ms": ms(self.asked.pieces_took) },
                    "wallet": {
                        "events": wallet.events,
                        "keys_ms": ms(wallet.keys),
                        "check_ms": ms(wallet.check),
                        "write_ms": ms(wallet.write),
                        "apply_ms": ms(wallet.apply),
                    },
                }))
            }
            "paycore.delivery.pump" => self.delivery_pump(p.flag("now")?),
            "paycore.delivery.receive" => self.delivery_receive(),
            "paycore.delivery.reply" => {
                // the user approved an incoming payment by hand; the reply
                // goes back the way the payment came
                let id = p.bytes::<32>("id")?;
                let text = p.text("slate")?;
                if fly_paycore_mailbox::reserved_invitation(text) {
                    return Err(bad_params("slate"));
                }
                if !self.mailboxes.running() { return Err(no_mailbox()); }
                let unavailable = |reason: String| fail(-32035, "incoming_unavailable", &reason);
                let approval = self.approvals.iter().find(|item| item.id == id);
                let stored_reply = if approval.is_some_and(|item| item.relay_accepted) {
                    Some(Published::Accepted)
                } else {
                    self.mailboxes.for_reply(&id).map_err(unavailable)?.resend_reply(&id)
                };
                let outcome = match stored_reply {
                    Some(o) => o,
                    None => {
                        let fingerprint = approval.ok_or_else(|| unavailable("Payment needs a fresh approval".into()))?.fingerprint;
                        let s2 = self.slate_in(p)?;
                        self.core.check_delivery_reply(&fingerprint, &s2)?;
                        self.mailboxes.for_reply(&id).map_err(unavailable)?.reply(&id, text)
                    }
                };
                let sent = outcome == Published::Accepted;
                // A transport timeout does not say whether the envelope made it
                // to disk. Read that independently, without publishing again.
                let stored = if sent {
                    Some(true)
                } else {
                    self.mailboxes.for_reply(&id).and_then(|m| m.incoming_info(&id)).ok().map(|(saved, _)| saved)
                };
                if sent {
                    self.finish_payment(&id)?;
                }
                Ok(json!({ "sent": sent, "stored": stored, "expired": outcome == Published::Expired }))
            }
            "paycore.delivery.ack" => {
                let id = p.bytes::<32>("id")?;
                if !self.mailboxes.running() { return Err(no_mailbox()); }
                self.mailboxes.decline_incoming(&id)
                    .map_err(|reason| fail(-32035, "incoming_unavailable", &reason))?;
                self.approvals.retain(|item| item.id != id);
                Ok(json!({}))
            }
            "paycore.send.review" => {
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
                    "slate_id": hex(&review.id), "slate": slate }))
            }
            "paycore.send.result" => {
                let op = p.bytes::<16>("op")?;
                let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
                self.finalized(&fin)
            }
            "paycore.send.broadcast" => {
                let op = p.bytes::<16>("op")?;
                if self.kernel_history.evidence(&op).is_some() {
                    return Err(CoreError::Refused("this payment has already been proved in the chain").into());
                }
                if self.core.send_status(&op).is_none() {
                    return Err(CoreError::NotFound.into());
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
                if p.flag("direct")? {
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
            "paycore.send.pump" => self.send_pump(),

            // ----- payments to and from an address through Tor (K151-K158)
            "paycore.onion.status" => Ok(self.onion_status()),
            "paycore.onion.send" => self.onion_send(&p.bytes::<16>("op")?),
            "paycore.onion.pump" => self.onion_pump(),
            "paycore.onion.accept" => self.onion_accept(p.amount("id")?, &p.bytes::<16>("slate_id")?),
            "paycore.onion.decline" => {
                self.onion_decline(p.amount("id")?);
                Ok(json!({}))
            }

            // ----- receiving
            "paycore.receive.draft" => {
                let s1 = self.slate_in(p)?;
                let now = self.ports.clock.confirmed_time();
                let s2 = self.core.receive_draft(&s1, now)?;
                Ok(json!({ "slate": self.slate_out(&s2)? }))
            }
            "paycore.receive.auto" => {
                let s1 = self.slate_in(p)?;
                let min = p.amount_or("min_amount", 0)?;
                let s2 = self.automatic_reply(&s1, min)?;
                Ok(json!({ "slate": self.slate_out(&s2)? }))
            }
            "paycore.receive.set_auto" => {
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
            "paycore.receive.status" => {
                let id = p.bytes::<16>("slate_id")?;
                let ports::PaymentBasis { state, k_conf, .. } = self.wallet_basis();
                let obs = self
                    .core
                    .observe_incoming(&id, state, k_conf)
                    .ok_or(CoreError::NotFound)?;
                Ok(obs.to_json())
            }
            // K191: the reply made to an incoming payment, again, as it is kept
            "paycore.receive.reply" => {
                let id = p.bytes::<16>("slate_id")?;
                let s2 = self.core.incoming_reply(&id).ok_or(CoreError::NotFound)?;
                Ok(json!({ "slate": self.slate_out(&s2)? }))
            }
            // K200: the sender's request of an incoming payment, again, as it came
            "paycore.receive.request" => {
                let id = p.bytes::<16>("slate_id")?;
                let s1 = self.core.incoming_request(&id).ok_or(CoreError::NotFound)?;
                Ok(json!({ "slate": self.slate_out(&s1)? }))
            }
            // K190: how many confirmations make an incoming payment "received"
            "paycore.settings.confirmations" => {
                let count = p.amount("count")?;
                if !(1..=MAX_K_CONF).contains(&count) {
                    return Err(bad_params("count"));
                }
                self.k_conf_owner = Some(count);
                Ok(json!({ "k_conf": count }))
            }
            // K196: the owner's standing word that payments take small
            // outputs along; in memory, said again at every start
            "paycore.settings.gather" => {
                let on = match p.0.get("on") {
                    Some(Value::Bool(on)) => *on,
                    _ => return Err(bad_params("on")),
                };
                self.core.set_gather(if on { GATHER_MOST } else { 0 });
                Ok(json!({ "gather": on }))
            }
            "paycore.receive.abandon" => {
                self.core.draft_abandon(&p.bytes::<16>("slate_id")?)?;
                Ok(json!({}))
            }
            "paycore.receive.expire" => {
                let now = self.ports.clock.confirmed_time();
                let closed = self.core.drafts_expire(now)?;
                Ok(json!({ "closed": closed }))
            }

            // ----- invoices
            "paycore.request.issue" => {
                let (text, id) = self.core.request_issue(p.amount("amount")?, p.text("payer")?)?;
                Ok(json!({"request": text, "request_id": hex(&id)}))
            }
            "paycore.request.review" => {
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
            "paycore.request.pay" => {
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
            "paycore.request.receive" => {
                let now = self.ports.clock.confirmed_time();
                let (s2, id) = self.core.request_receive(p.text("slate")?, now)?;
                Ok(json!({"slate": self.slate_out(&s2)?, "request_id": hex(&id)}))
            }
            "paycore.invoice.issue" => {
                let amount = p.amount("amount")?;
                let now = self.ports.clock.confirmed_time();
                let (id, i1) = self.core.invoice_issue(amount, now)?;
                Ok(json!({ "slate_id": hex(&id), "slate": self.slate_out(&i1)?, "rechecked": self.core.old_search_running() }))
            }
            "paycore.invoice.text" => {
                let id = p.bytes::<16>("slate_id")?;
                let i1 = self.core.issued_invoice(&id).ok_or(CoreError::NotFound)?;
                Ok(json!({ "slate": self.slate_out(&i1)? }))
            }
            "paycore.invoice.finalize" => {
                let id = p.bytes::<16>("slate_id")?;
                let i2 = self.slate_in(p)?;
                let fin = self.core.invoice_finalize(&id, &i2)?;
                self.finalized(&fin)
            }
            "paycore.invoice.review" => {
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
            "paycore.invoice.pay" => {
                // Both ceilings are part of the user's confirmation.
                let max = p.amount("max_amount")?;
                let max_fee = p.amount("max_fee")?;
                let i1 = self.slate_in(p)?;
                let (op, i2) = self.with_signing_chain(|core, selected, check| {
                    core.invoice_pay_agreed_if_current(&i1, max, max_fee, selected, check)
                })?;
                Ok(json!({ "op": hex(&op), "slate": self.slate_out(&i2)? }))
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }
}
