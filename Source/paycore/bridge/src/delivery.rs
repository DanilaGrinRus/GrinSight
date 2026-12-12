//! Delivering payments: the send pump, GlauxMail dials, publishing, the delivery pump, receiving and incoming messages.
//! Methods of `Bridge`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Where the search for old outputs stands.
    /// Hand one finished transaction that is not in the chain yet to the
    /// chain layer: the one that was handed over longest ago, if that was
    /// [`BROADCAST_EVERY`] ago or more. One at a time, because the answer
    /// is waited for and requests of the interface wait meanwhile.
    ///
    /// Only a wallet that has every block the chain layer has does this:
    /// a transaction whose block the wallet has not read yet is not in the
    /// chain as far as the wallet knows, and the chain layer - which
    /// forgets what it sent when it is restarted - would find its inputs
    /// spent and call it refused.
    ///
    /// The same stored bytes every time; nothing is signed here. The
    /// outcome is written to the journal only when it is not the one this
    /// handler got for that transaction last time, so that asking again
    /// and again does not fill the journal.
    pub(crate) fn send_pump(&mut self) -> Result<Value, Fail> {
        let nothing = || Ok(json!({ "broadcast": [] }));
        if !self.at_tip {
            return nothing();
        }
        let waiting: Vec<[u8; 16]> = self
            .core
            .sends()
            .into_iter()
            .filter(|(_, status, _, _)| *status == SendStatus::Finalized)
            .map(|(op, _, _, _)| op)
            .filter(|op| self.kernel_history.evidence(op).is_none())
            // K197: what the owner is taking back is not handed over again
            // while the payment that takes it back is under way
            .filter(|op| self.core.send_replaced_by(op).is_none())
            .collect();
        // Invoices this wallet issued and completed: the transaction is
        // here and nowhere else - the payer signed first and never had it.
        let invoices = self.core.invoices_to_broadcast();
        self.posted.retain(|op, _| waiting.contains(op));
        self.posted_invoices.retain(|slate, _| invoices.iter().any(|(id, _)| id == slate));
        let now = Instant::now();
        let ready = |last: Option<&(Instant, Broadcast)>| last.is_none_or(|(at, _)| now.saturating_duration_since(*at) >= self.broadcast_every);
        // one transaction a call: the one handed over longest ago, of
        // either kind; one never handed over comes first
        let due_send = waiting
            .iter()
            .filter(|op| ready(self.posted.get(*op)))
            .min_by_key(|op| self.posted.get(*op).map(|(at, _)| *at))
            .copied();
        let due_invoice = invoices
            .iter()
            .filter(|(slate, _)| ready(self.posted_invoices.get(slate)))
            .min_by_key(|(slate, _)| self.posted_invoices.get(slate).map(|(at, _)| *at));
        let last_send = due_send.map(|op| self.posted.get(&op).map(|(at, _)| *at));
        let last_invoice = due_invoice.map(|(slate, _)| self.posted_invoices.get(slate).map(|(at, _)| *at));
        let invoice_first = match (last_send, last_invoice) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(send), Some(invoice)) => invoice < send,
        };
        if invoice_first {
            let Some((slate, tx)) = due_invoice else {
                return nothing();
            };
            let before = self.posted_invoices.get(slate).map(|(_, outcome)| *outcome);
            let outcome = self.ports.broadcaster.post_tx(tx);
            self.posted_invoices.insert(*slate, (now, outcome));
            if before == Some(outcome) {
                return nothing();
            }
            // nothing of this is written: the invoice's record changes
            // when its kernel is in a block, not when it was handed over
            return Ok(json!({ "broadcast": [{ "invoice": hex(slate), "outcome": outcome_name(outcome) }] }));
        }
        let Some(op) = due_send else {
            return nothing();
        };
        let fin = self.core.send_result(&op).ok_or(CoreError::NotFound)?;
        let before = self.posted.get(&op).map(|(_, outcome)| *outcome);
        if fin.tx.is_empty() {
            // a paid invoice: the payee has the transaction, not this wallet
            self.posted.insert(op, (now, Broadcast::Unknown));
            return nothing();
        }
        // K198: where the owner agreed to the direct way for this payment,
        // it is said to the chain layer every time - that layer forgets
        let outcome = if self.core.send_direct(&op) { self.ports.broadcaster.post_tx_direct(&fin.tx) } else { self.ports.broadcaster.post_tx(&fin.tx) };
        self.posted.insert(op, (now, outcome));
        if before == Some(outcome) {
            return nothing();
        }
        self.core.send_broadcast_result(&op, outcome)?;
        Ok(json!({ "broadcast": [{ "op": hex(&op), "outcome": outcome_name(outcome) }] }))
    }

    pub(crate) fn search_json(&self) -> Value {
        match self.core.old_search() {
            None => json!({ "state": "none" }),
            Some(s) => {
                let mut view = json!({
                    "state": if s.next.is_some() { "reading" } else { "done" },
                    "next": s.next,
                    "pieces": s.pieces,
                    "found": s.found,
                    "gone": s.gone,
                });
                // a search that began with a block the wallet knew its
                // outputs up to says which: a height, nothing else
                if let (Some((height, _)), Some(map)) = (s.since, view.as_object_mut()) {
                    map.insert("since".to_string(), json!(height));
                }
                view
            }
        }
    }

    /// True only while a bounded Glaux connection worker is preparing a payment socket.
    pub(crate) fn awaiting_glaux_dial(&self) -> bool { !self.glaux_dials.is_empty() }

    /// A completed dial carries no payment data. The profile thread rechecks the
    /// journal and current delivery window immediately before the first wire write.
    pub(crate) fn advance_glaux_dials(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        for (op, event) in self.glaux_dials.clone() {
            let ready = self.mailboxes.glaux.as_ref().and_then(|m| m.payment_dial(&event));
            match ready {
                Some(false) => continue,
                Some(true) => {
                    if let Ok(Some(item)) = self.publish_eligible_operation(&op, Some(&event), Instant::now()) {
                        events.push(item);
                    }
                    if let Some(m) = self.mailboxes.glaux.as_mut() { m.discard_ready_dial(&event); }
                }
                None => {}
            }
            self.glaux_dials.remove(&op);
        }
        events
    }

    pub(crate) fn publish_eligible_operation(&mut self, op: &[u8;16], expected_glaux: Option<&[u8;32]>, at: Instant) -> Result<Option<Value>, Fail> {
        let (first, longest) = self.publish_retry;
        let Some(envelope) = self.core.delivery_envelope(op) else {
            return Ok(None);
        };
        if expected_glaux.is_some_and(|id| *id != envelope.event_id || !envelope.bytes.starts_with(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC)) {
            return Ok(None);
        }
        let note = if self.ports.clock.confirmed_time().is_some_and(|t| t >= envelope.expires_at) {
            DeliveryNote::Expired
        } else {
            match self.mailboxes.publish(&envelope) {
                Published::Accepted => DeliveryNote::RelayAccepted,
                Published::Unknown => DeliveryNote::RelayUnknown,
                Published::Busy => DeliveryNote::QueueBusy,
                Published::Full => DeliveryNote::QueueFull,
                Published::Expired => DeliveryNote::Expired,
            }
        };
        if self.mailboxes.glaux.as_ref().and_then(|m| m.payment_dial(&envelope.event_id)).is_some() {
            self.glaux_dials.insert(*op, envelope.event_id);
        } else {
            self.glaux_dials.remove(op);
        }
        let pause = match note {
            DeliveryNote::RelayAccepted | DeliveryNote::Expired => None,
            // the relay was asked and did not accept: longer each time
            DeliveryNote::RelayUnknown => Some(match self.publish_wait.get(op) {
                Some((_, last)) => last.saturating_mul(2).min(longest),
                None => first,
            }),
            // the transport did not get as far as a relay: soon again
            DeliveryNote::QueueBusy | DeliveryNote::QueueFull => Some(first),
        };
        match pause.and_then(|p| at.checked_add(p).map(|until| (until, p))) {
            Some(wait) => self.publish_wait.insert(*op, wait),
            None => self.publish_wait.remove(op),
        };
        self.core.delivery_note(op, note)?;
        Ok(Some(json!({"op": hex(op), "delivery": self.core.delivery_status(op).map(delivery_name)})))
    }

    /// Publish the envelopes that still wait for a relay. Each envelope is
    /// read from the journal and published byte for byte; what the relay
    /// answers is noted and changes nothing about the payment. An envelope
    /// that was not accepted waits before it is offered again, longer each
    /// time; `now` (the user asked) offers every waiting envelope at once.
    pub(crate) fn delivery_pump(&mut self, now: bool) -> Result<Value, Fail> {
        if !self.mailboxes.running() { return Err(no_mailbox()); }
        let confirmed = self.ports.clock.confirmed_time();
        if let (Some(glaux), Some(time)) = (&mut self.mailboxes.glaux, confirmed) {
            glaux.note_confirmed_time(time);
        }
        let pending = self.core.delivery_pending();
        let at = Instant::now();
        self.publish_wait.retain(|op, _| pending.contains(op));
        let due: Vec<_> = pending
            .iter()
            .filter(|op| now || self.publish_wait.get(*op).is_none_or(|(until, _)| at >= *until))
            .copied()
            .collect();
        let turn = due.len().min(MAX_PUMP);
        let start = self.pump_cursor.checked_rem(due.len()).unwrap_or(0);
        let mut out = Vec::new();
        for op in due.iter().cycle().skip(start).take(turn) {
            if at.elapsed() >= DELIVERY_SLICE { break; }
            if let Some(item) = self.publish_eligible_operation(op, None, at)? { out.push(item); }
        }
        self.pump_cursor = start.wrapping_add(out.len());
        let mailbox = &mut self.mailboxes;
        let (first, longest) = self.publish_retry;
        let mut sent = Vec::new();
        let messages = self.core.message_pending();
        self.message_wait.retain(|id, _| messages.contains(id));
        let due: Vec<[u8; 32]> = messages
            .iter()
            .filter(|id| now || self.message_wait.get(*id).is_none_or(|(until, _)| at >= *until))
            .take(MAX_PUMP)
            .copied()
            .collect();
        for id in &due {
            if !sent.is_empty() && at.elapsed() >= DELIVERY_SLICE { break; }
            let Some(envelope) = self.core.message_envelope(id) else {
                continue;
            };
            let expired = confirmed.is_some_and(|t| t >= envelope.expires_at);
            let outcome = if expired { Published::Expired } else { mailbox.publish_chat(&envelope) };
            let pause = match outcome {
                Published::Accepted | Published::Expired => None,
                Published::Unknown => Some(match self.message_wait.get(id) {
                    Some((_, last)) => last.saturating_mul(2).min(longest),
                    None => first,
                }),
                Published::Busy | Published::Full => Some(first),
            };
            match pause.and_then(|p| at.checked_add(p).map(|until| (until, p))) {
                Some(wait) => self.message_wait.insert(*id, wait),
                None => self.message_wait.remove(id),
            };
            // only what settles the message is written; retries are not
            match outcome {
                Published::Accepted => self.core.message_note(id, true)?,
                Published::Expired => self.core.message_note(id, false)?,
                _ => {}
            }
            sent.push(json!({
                "message": hex(id),
                "state": match outcome {
                    Published::Accepted => "relay_accepted",
                    Published::Expired => "expired",
                    _ => "waiting",
                },
            }));
        }
        let waiting = pending
            .len()
            .saturating_sub(out.len())
            .saturating_add(messages.len().saturating_sub(sent.len()));
        out.extend(sent);
        if at.elapsed() < DELIVERY_SLICE {
            if let Some(event) = self.publish_contact_phrase(Instant::now(), now) {
                out.push(event);
            }
        }
        if !out.is_empty() || waiting > 0 {
            fly_debug_log::dlog!(Bridge, Debug, "delivery: {} published, {} payments and {} messages pending, {} waiting", out.len(), pending.len(), messages.len(), waiting);
        }
        Ok(json!({ "published": out, "waiting": waiting }))
    }

    pub(crate) fn strike(&mut self, from: &[u8; 32]) {
        if let Some(n) = self.strikes.get_mut(from) {
            *n = n.saturating_add(1);
        } else if self.strikes.len() < MAX_TRACKED_SENDERS {
            self.strikes.insert(*from, 1);
        }
    }

    pub(crate) fn try_default_auto_receive(&mut self) {
        // 0.5.1: unattended receive is on by default. A profile whose owner
        // never chose gets it as soon as the chain can authenticate range
        // proofs; the owner can switch it off, and that choice stays.
        if self.auto_receive_default
            && !self.core.auto_receive_chosen()
            && self.core.auto_receive_since().is_none()
            && self.ports.chain.rangeproofs_authenticated()
        {
            const RETRY: Duration = Duration::from_secs(30);
            if self.auto_receive_failure.as_ref().is_some_and(|(at, _)| at.elapsed() < RETRY) {
                return;
            }
            if let Err(error) = self.core.set_auto_receive(true, true) {
                let mut failure = Fail::from(error);
                failure.reason = format!("automatic receive setup failed: {}", failure.reason);
                self.auto_receive_failure = Some((Instant::now(), failure));
                self.auto_receive_failure_notice = true;
                return;
            }
        }
        self.auto_receive_failure = None;
        self.auto_receive_failure_notice = false;
    }

    /// Take messages from the transport. Everything here is untrusted input
    /// from the network; see the limits at the top of this file.
    pub(crate) fn delivery_receive(&mut self) -> Result<Value, Fail> {
        self.try_default_auto_receive();
        if let Some(time) = self.ports.clock.confirmed_time() {
            if let Some(glaux) = self.mailboxes.glaux.as_mut() {
                glaux.note_confirmed_time(time);
            }
            if let Some(nostr) = self.mailboxes.nostr.as_mut() {
                nostr.note_reply_expiry_time(time);
            }
        }
        let mut per_sender: BTreeMap<[u8; 32], u32> = BTreeMap::new();
        let mut events = Vec::new();
        // replies kept earlier are signed once the selected tip allows it
        let mut auto_signing_pending = false;
        self.auto_finalize.retain(|op, _| {
            let status = self.core.send_status(op);
            let pending = status == Some(SendStatus::Prepared) || self.core.send_waiting_for_chain(op);
            auto_signing_pending |= pending;
            pending || status == Some(SendStatus::Finalized)
        });
        self.manual_finalize.retain(|op| self.core.send_status(op) == Some(SendStatus::Prepared)
            || self.core.send_waiting_for_chain(op));
        if self.auto_sign || auto_signing_pending {
            for op in self.core.held_ops() {
                if !self.auto_sign && !self.auto_finalize.contains_key(&op) {
                    continue;
                }
                let kind = match self.auto_finalize_held(&op) {
                    Ok(()) => "reply_signed",
                    Err(CoreError::Refused(_)) => continue,
                    Err(CoreError::UnknownOutcome) => "unknown_outcome",
                    Err(e) => return Err(e.into()),
                };
                events.push(json!({ "kind": kind, "op": hex(&op) }));
            }
        }
        if !self.mailboxes.running() {
            return if events.is_empty() { Err(no_mailbox()) } else { Ok(json!({ "events": events })) };
        }
        let started = self.ports.clock.monotonic_now();
        for _ in 0..MAX_RECEIVE {
            if self.ports.clock.monotonic_now().saturating_duration_since(started) >= DELIVERY_SLICE { break; }
            let Some(msg) = self.mailboxes.next_incoming() else {
                break;
            };
            let (kind, ack, extra) = self.handle_incoming(&msg, &mut per_sender)?;
            if ack {
                self.mailboxes.done(&msg.id);
            }
            let mut event = Map::new();
            event.insert("kind".into(), kind.into());
            event.insert("from".into(), hex(&msg.from).into());
            event.insert("id".into(), hex(&msg.id).into());
            for (k, v) in extra {
                event.insert(k.into(), v);
            }
            events.push(Value::Object(event));
        }
        Ok(json!({ "events": events }))
    }

    /// Decide what one incoming message is and act on it. Returns the kind
    /// for the UI, whether the transport may forget the message, and extra
    /// fields. Only a storage failure is an error; it leaves the message
    /// with the transport.
    pub(crate) fn handle_incoming(
        &mut self,
        msg: &Incoming,
        per_sender: &mut BTreeMap<[u8; 32], u32>,
    ) -> Result<Handled, Fail> {
        let dropped = |why: &'static str| Ok(("dropped", true, vec![("reason", why.into())]));
        let known = self.strikes.get(&msg.from).copied();
        if known.is_some_and(|n| n >= MAX_STRIKES) {
            return dropped("sender is muted");
        }
        if known.is_none() && self.strikes.len() >= MAX_TRACKED_SENDERS {
            return dropped("too many senders");
        }
        let seen = per_sender.entry(msg.from).or_insert(0);
        if *seen >= MAX_PER_SENDER {
            return Ok(("deferred", false, vec![]));
        }
        *seen = seen.saturating_add(1);
        if msg.text.len() > MAX_INCOMING_TEXT {
            self.strike(&msg.from);
            return dropped("too large");
        }
        // Requests are never plain chat or a slate, even from a known contact.
        if fly_paycore_mailbox::reserved_invitation(&msg.text) {
            return dropped("conversation request on wrong channel");
        }
        // words for a person: kept, never parsed as a slate (K120)
        if let Some(body) = msg.text.strip_prefix(MESSAGE_PREFIX) {
            if body.starts_with(contact_phrase::PREFIX) {
                return match self.read_contact_phrase(msg, body) {
                    Some(contact_phrase::IncomingPhrase::Check(check)) => Ok(("contact_phrase", true, vec![("check", check.into())])),
                    Some(contact_phrase::IncomingPhrase::PeerChecked { address }) => Ok(("contact_phrase", true, vec![
                        ("check", "peer_checked".into()),
                        ("address", hex(&address).into()),
                    ])),
                    Some(contact_phrase::IncomingPhrase::Recheck) => dropped("contact comparison needs a fresh check"),
                    None => dropped("contact comparison message did not apply"),
                };
            }
            return match self.core.message_received(msg.from, msg.id, body, unix_now()) {
                Ok(_) => Ok(("message", true, vec![])),
                Err(CoreError::Refused("not a contact")) => dropped("not a contact"),
                Err(CoreError::Refused(r)) => {
                    self.strike(&msg.from);
                    dropped(r)
                }
                Err(e) => Err(e.into()),
            };
        }
        let auto_receive = self.core.auto_receive_since().is_some();
        let slate = match self.decode_text(&msg.text) {
            Ok(s) => s,
            Err(_) => {
                self.strike(&msg.from);
                return dropped("not a slate");
            }
        };
        let stage = match slate_stage(&slate) {
            Ok(s) => s,
            Err(_) => {
                self.strike(&msg.from);
                return dropped("not a slate");
            }
        };
        match stage {
            SlateStage::S2 => {
                let op = match self.core.send_find_for_reply(&slate, &msg.from) {
                    Ok(op) => op,
                    Err(CoreError::BadSlate(_)) | Err(CoreError::NotFound) => {
                        self.strike(&msg.from);
                        return dropped("reply to nothing we sent");
                    }
                    Err(CoreError::Refused(r)) => return dropped(r),
                    Err(CoreError::Conflict) => return dropped("another reply was already chosen"),
                    Err(e) => return Err(e.into()),
                };
                match self.core.send_hold_reply(&op, &slate) {
                    Ok(()) => {}
                    Err(CoreError::BadSlate(_)) => {
                        self.strike(&msg.from);
                        return Ok(("dropped", true, vec![
                            ("reason", "reply does not match what was sent".into()),
                            ("op", hex(&op).into()),
                        ]));
                    }
                    Err(CoreError::Refused(r)) => return dropped(r),
                    Err(CoreError::Conflict) => return dropped("another reply was already chosen"),
                    Err(e) => return Err(e.into()),
                }
                let op_field = ("op", Value::String(hex(&op)));
                if self.auto_sign || self.auto_finalize.contains_key(&op) {
                    match self.auto_finalize_held(&op) {
                        Ok(()) => return Ok(("reply_signed", true, vec![op_field])),
                        Err(CoreError::Refused(_)) => {}
                        Err(CoreError::UnknownOutcome) => {
                            return Ok(("unknown_outcome", true, vec![op_field]))
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(("reply_held", true, vec![op_field]))
            }
            SlateStage::S1 => {
                let glaux = self.mailboxes.is_current_glaux(&msg.id);
                // 0.5.0: which payment the message carries, for whoever keeps a note of its sender
                let about: Vec<(&'static str, Value)> = fly_paycore_wallet::slate_summary(&slate)
                    .map(|sum| vec![
                        ("slate_id", Value::String(hex(&sum.id))),
                        ("amount", Value::String(sum.amount.to_string())),
                    ])
                    .unwrap_or_default();
                // Auto-receive controls creating a reply. An already signed and
                // saved reply keeps its original envelope across mode changes.
                let stored = self.mailboxes.resend_reply(&msg.id);
                let outcome = match stored {
                    Some(o) => o,
                    None if !auto_receive || !self.core.contact_allows_auto_receive(&msg.from) => {
                        let mut fields = vec![("slate", Value::String(msg.text.clone()))];
                        fields.extend(about);
                        return Ok(("needs_approval", false, fields));
                    }
                    None => {
                        if !self.core.has_contact(&msg.from) {
                            return dropped("not a contact");
                        }
                        if !self.auto_reply_budget.take(self.ports.clock.monotonic_now()) {
                            return Ok(("deferred", false, vec![("reason", "auto_receive_busy".into())]));
                        }
                        let addresses = self.delivery_addresses(&msg.from)?;
                        let reply = match self.automatic_reply(&slate, self.min_auto_amount)
                        {
                            Ok(s2) => s2,
                            Err(CoreError::BadSlate(_)) => {
                                self.strike(&msg.from);
                                return dropped("not a payment we can receive");
                            }
                            Err(CoreError::Refused(AUTO_RECEIVE_CHAIN)) =>
                                return Ok(("deferred", false, vec![("reason", "awaiting_chain".into())])),
                            Err(CoreError::Refused(r)) => return dropped(r),
                            Err(e) => return Err(e.into()),
                        };
                        let text = match delivery_text(
                            self.ports.codec.as_mut(),
                            &reply,
                            self.slatepack,
                            addresses,
                        ) {
                            Ok(t) => t,
                            Err(_) => return Ok(("reply_pending", false, vec![])),
                        };
                        self.mailboxes.reply(&msg.id, &text)
                    }
                };
                match outcome {
                    Published::Accepted => Ok(("payment_answered", true, about)),
                    Published::Expired if glaux => Ok(("reply_window_expired", true, vec![])),
                    _ => Ok(("reply_pending", false, vec![])),
                }
            }
            _ => dropped("unsupported message"),
        }
    }
}
