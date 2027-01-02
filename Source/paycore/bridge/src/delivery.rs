//! Delivering payments: the send pump, GlauxMail dials, publishing, the delivery pump, receiving and incoming messages.
//! Methods of `Bridge`, moved out of lib.rs unchanged (0.5.3).

use super::*;
use mailbox_route::Route;

pub(super) struct Approval {
    pub id: [u8; 32],
    pub from: [u8; 32],
    pub fingerprint: [u8; 32],
    pub relay_accepted: bool,
}

// Allow one final frame budget for an in-flight Glaux receipt, even when
// the receipt worker never finishes. No new frame is authorised in this state.
const RECEIPT_GRACE: Duration = Duration::from_secs(45);

pub(super) struct PublishWait {
    route: Route,
    event: [u8; 32],
    due: Instant,
    refusal_delay: Option<Duration>,
    draining_since: Option<Instant>,
}

impl PublishWait {
    pub(super) fn is_due(&self, at: Instant) -> bool { at >= self.due }

    pub(super) fn new(at: Instant, envelope: &Envelope) -> Self {
        Self {
            route: Route::of(envelope), event: envelope.event_id,
            due: at, refusal_delay: None, draining_since: None,
        }
    }

    pub(super) fn is_relay_offer(&self, id: &[u8; 32]) -> bool {
        self.route == Route::Nostr && self.event == *id
    }

    pub(super) fn publish(
        &mut self,
        mailboxes: &mut mailbox_route::Mailboxes,
        envelope: &Envelope,
        chat: bool,
        confirmed: Option<u64>,
        at: Instant,
        (first, longest): (Duration, Duration),
    ) -> Published {
        let outcome = if self.draining_since.is_some() || confirmed.is_some_and(|t| t >= envelope.expires_at) {
            if self.route != Route::Glaux {
                if !chat && mailboxes.nostr.as_mut().and_then(|m| m.stop_payment(&envelope.event_id)) == Some(Published::Accepted) {
                    return Published::Accepted;
                }
                return Published::Expired;
            }
            // A receipt verified before expiry can be waiting for the next poll.
            // Losing the confirmed clock or forcing a pump must not reopen a send.
            let since = *self.draining_since.get_or_insert(at);
            match mailboxes.glaux.as_mut().and_then(|m| m.poll_receipt(&envelope.event_id)) {
                Some(Published::Accepted) => Published::Accepted,
                Some(Published::Busy) if at.saturating_duration_since(since) < RECEIPT_GRACE => Published::Busy,
                _ => Published::Expired,
            }
        } else if chat {
            mailboxes.publish_chat(envelope)
        } else {
            mailboxes.publish(envelope)
        };
        let pause = match outcome {
            Published::Accepted | Published::Expired => return outcome,
            Published::Unknown => {
                let delay = self.refusal_delay.map_or(first, |last| last.saturating_mul(2).min(longest));
                self.refusal_delay = Some(delay);
                delay
            }
            // Poll a running worker promptly without forgetting earlier failures.
            Published::Busy | Published::Full => first,
        };
        self.due = at.checked_add(pause).unwrap_or(at);
        outcome
    }
}

fn retain_pending<K: Ord, V>(scheduled: &mut BTreeMap<K, V>, pending: &[K]) {
    if scheduled.is_empty() { return; }
    if pending.len() <= 8 {
        scheduled.retain(|id, _| pending.contains(id));
    } else {
        let active: BTreeSet<_> = pending.iter().collect();
        scheduled.retain(|id, _| active.contains(id));
    }
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Wake only the envelopes using the replaced transport. A receipt
    /// drain survives even a restart of its own route to forbid new writes.
    pub(super) fn reset_retries(&mut self, route: Route) {
        let keep = |wait: &PublishWait| wait.route != route || wait.draining_since.is_some();
        self.publish_wait.retain(|_, wait| keep(wait));
        self.message_wait.retain(|_, wait| keep(wait));
        if route == Route::Nostr { self.reply_wait.clear(); }
    }

    /// A current header alone does not settle inputs after a gap in the chain.
    pub(crate) fn require_publication_tip(&self) -> Result<(), CoreError> {
        if (self.feed.is_some() && !self.at_tip) || self.core.old_search_running() {
            return Err(CoreError::Refused("waiting for the wallet to catch up"));
        }
        self.require_signing_tip()
    }

    /// What is signed already goes out with the money locked too: it needs no
    /// key. The wallet then reads no blocks, so only the chain layer's own tip
    /// is asked for, and its refusal is not believed: see `take_outcome`.
    fn may_hand_over(&self) -> Result<(), CoreError> {
        if !self.core.money_locked() {
            return self.require_publication_tip();
        }
        if self.core.old_search_running() {
            return Err(CoreError::Refused("waiting for the wallet to catch up"));
        }
        self.ports.chain.payment_basis().signing_tip().map(|_| ())
            .ok_or(CoreError::Refused("waiting for a verified chain before signing"))
    }

    /// Write down what became of handing a payment over. With the money locked
    /// a refusal can mean that the payment is in a block the wallet has not
    /// read: nothing is written then, and it is not offered again until the
    /// wallet knows.
    pub(super) fn take_outcome(&mut self, op: &[u8; 16], outcome: Broadcast) -> Result<Broadcast, CoreError> {
        if self.core.money_locked() && outcome == Broadcast::Rejected {
            return Ok(Broadcast::Unknown);
        }
        self.core.send_broadcast_result(op, outcome)?;
        Ok(outcome)
    }

    pub(super) fn hand_over(&mut self, op: &[u8; 16], tx: &[u8]) -> Result<Broadcast, Fail> {
        self.may_hand_over()?;
        let outcome = self.ports.broadcaster.post_tx(tx);
        self.posted.insert(*op, (self.ports.local.now(), outcome));
        Ok(self.take_outcome(op, outcome)?)
    }

    /// Both publication paths must also wait for any applicable kernel proof.
    pub(crate) fn publication_candidates<'a>(
        core: &'a Core<D, G, K>,
        history: &historical_kernel::History,
    ) -> BTreeMap<[u8; 16], &'a [u8]> {
        let mut waiting = core.pending_transactions();
        waiting.retain(|op, _| history.evidence(op).is_none());
        if !waiting.is_empty() {
            for (op, _, _) in core.historical_kernel_candidates() {
                if !history.ruled_out(&op) {
                    waiting.remove(&op);
                }
            }
        }
        waiting
    }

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
        let locked = self.core.money_locked();
        if !self.at_tip && !locked {
            return nothing();
        }
        let waiting = Self::publication_candidates(&self.core, &self.kernel_history);
        let invoices = self.core.pending_invoice_transactions();
        self.posted.retain(|op, _| waiting.contains_key(op));
        self.posted_invoices.retain(|slate, _| invoices.contains_key(slate));
        let now = self.ports.local.now();
        let ready = |last: Option<&(Instant, Broadcast)>| last.is_none_or(|(at, outcome)| now.saturating_duration_since(*at) >= self.broadcast_every
            && !(locked && *outcome == Broadcast::Rejected));
        // one transaction a call: the one handed over longest ago, of
        // either kind; one never handed over comes first
        let due_send = waiting
            .keys()
            .filter(|op| ready(self.posted.get(*op)))
            .min_by_key(|op| self.posted.get(*op).map(|(at, _)| *at))
            .copied();
        let due_invoice = invoices
            .iter()
            .filter(|(slate, _)| ready(self.posted_invoices.get(*slate)))
            .min_by_key(|(slate, _)| self.posted_invoices.get(*slate).map(|(at, _)| *at));
        let last_send = due_send.map(|op| self.posted.get(&op).map(|(at, _)| *at));
        let last_invoice = due_invoice.map(|(slate, _)| self.posted_invoices.get(slate).map(|(at, _)| *at));
        let invoice_first = match (last_send, last_invoice) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(send), Some(invoice)) => invoice < send,
        };
        if (due_send.is_some() || due_invoice.is_some()) && self.may_hand_over().is_err() {
            return nothing();
        }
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
            if locked && outcome == Broadcast::Rejected { return nothing(); }
            // nothing of this is written: the invoice's record changes
            // when its kernel is in a block, not when it was handed over
            return Ok(json!({ "broadcast": [{ "invoice": hex(slate), "outcome": outcome_name(outcome) }] }));
        }
        let Some(op) = due_send else {
            return nothing();
        };
        let tx = waiting.get(&op).ok_or(CoreError::NotFound)?;
        let before = self.posted.get(&op).map(|(_, outcome)| *outcome);
        let outcome = self.ports.broadcaster.post_tx(tx);
        self.posted.insert(op, (now, outcome));
        if before == Some(outcome) {
            return nothing();
        }
        if locked && outcome == Broadcast::Rejected { return nothing(); }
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
                // What is older was never looked for: the month the owner's
                // date led to, as 202503.
                if let (Some((month, _)), Some(map)) = (self.core.searched_from(), view.as_object_mut()) {
                    map.insert("from_month".to_string(), json!(month));
                    // no coin and no payment was ever met: the date may be wrong
                    map.insert("empty".to_string(), json!(self.core.never_had_money()));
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
                    if let Ok(Some(item)) = self.publish_eligible_operation(&op, Some(&event), self.ports.local.now()) {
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
        let Some(envelope) = self.core.delivery_envelope(op) else {
            return Ok(None);
        };
        if expected_glaux.is_some_and(|id| *id != envelope.event_id || Route::of(&envelope) != Route::Glaux) {
            return Ok(None);
        }
        // An unknown outcome alone can mean the local worker is unavailable
        // or a recipient has been removed. Only mark an actual pending
        // publication or a completed dial for this exact envelope.
        let settling = match Route::of(&envelope) {
            Route::Nostr => self.mailboxes.nostr.as_ref().and_then(|m| m.publishing_payment())
                == Some(envelope.event_id),
            Route::Glaux => self.mailboxes.glaux.as_ref().and_then(|m| m.payment_dial(&envelope.event_id))
                == Some(true),
        };
        let wait = self.publish_wait.entry(*op).or_insert_with(|| PublishWait::new(at, &envelope));
        let outcome = wait.publish(
            &mut self.mailboxes, &envelope, false, self.ports.clock.confirmed_time(), at, self.publish_retry,
        );
        let note = match outcome {
            Published::Accepted => DeliveryNote::RelayAccepted,
            Published::Unknown => DeliveryNote::RelayUnknown,
            Published::Busy => DeliveryNote::QueueBusy,
            Published::Full => DeliveryNote::QueueFull,
            Published::Expired => DeliveryNote::Expired,
        };
        if self.mailboxes.glaux.as_ref().and_then(|m| m.payment_dial(&envelope.event_id)).is_some() {
            self.glaux_dials.insert(*op, envelope.event_id);
        } else {
            self.glaux_dials.remove(op);
        }
        if matches!(outcome, Published::Accepted | Published::Expired) {
            self.publish_wait.remove(op);
        }
        // Polling a pending attempt is not a change of delivery status.
        let polling_retry = outcome == Published::Busy
            && (Route::of(&envelope) == Route::Glaux
                || self.mailboxes.nostr.as_ref().and_then(|m| m.publishing_payment()) == Some(envelope.event_id))
            && self.core.delivery_status(op) == Some(DeliveryStatus::WaitingRelay);
        if !polling_retry {
            self.core.delivery_note(op, note)?;
        }
        let mut item = json!({"op": hex(op), "delivery": self.delivery_told(op).0});
        if settling && outcome == Published::Unknown {
            if let Some(fields) = item.as_object_mut() {
                fields.insert("network_attempt".into(), Value::Bool(true));
            }
        }
        Ok(Some(item))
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
        // A relay result must be consumed even when the caller never asks
        // again for the operation, or it could block the next incoming S2.
        let mut in_flight = None;
        let mut stray = None;
        if let Some(mailbox) = self.mailboxes.nostr.as_mut() {
            if let Some(id) = mailbox.publishing_payment() {
                in_flight = pending.iter().find(|op| {
                    self.publish_wait.get(*op).is_some_and(|wait| wait.is_relay_offer(&id))
                }).copied();
                stray = in_flight.is_none().then_some(id);
            }
        }
        if let Some(id) = stray.filter(|id| !self.is_reserve(id)) {
            if let Some(mailbox) = self.mailboxes.nostr.as_mut() { mailbox.stop_payment(&id); }
        }
        let started = self.ports.local.now();
        let at = self.ports.local.now();
        retain_pending(&mut self.publish_wait, &pending);
        let due: Vec<_> = pending
            .iter()
            .filter(|op| now || in_flight.as_ref() == Some(*op)
                || self.publish_wait.get(*op).is_none_or(|wait| at >= wait.due))
            .copied()
            .collect();
        let turn = due.len().min(MAX_PUMP);
        let start = self.pump_cursor.checked_rem(due.len()).unwrap_or(0);
        let mut out = Vec::new();
        for op in due.iter().cycle().skip(start).take(turn) {
            if self.ports.local.since(started) >= DELIVERY_SLICE { break; }
            if let Some(item) = self.publish_eligible_operation(op, None, at)? { out.push(item); }
        }
        self.pump_cursor = start.wrapping_add(out.len());
        if self.ports.local.since(started) < DELIVERY_SLICE { self.reserve_pump(at)?; }
        let mut sent = Vec::new();
        let mut messages = self.core.message_pending();
        retain_pending(&mut self.message_wait, &messages);
        self.keep_letter_reserves(&messages);
        // The first contact alone can have more than MAX_PUMP queued. Rotate
        // after an unsettled attempt so a busy route cannot block all others.
        if let Some(last) = self.last_message_attempt {
            if let Some(index) = messages.iter().position(|id| *id == last) {
                messages.rotate_left(index.saturating_add(1));
            }
        }
        let due: Vec<[u8; 32]> = messages
            .iter()
            .filter(|id| now || self.message_wait.get(*id).is_none_or(|wait| at >= wait.due))
            .take(MAX_PUMP)
            .copied()
            .collect();
        for id in &due {
            if !sent.is_empty() && self.ports.local.since(started) >= DELIVERY_SLICE { break; }
            let Some(envelope) = self.core.message_envelope(id) else {
                continue;
            };
            let wait = self.message_wait.entry(*id).or_insert_with(|| PublishWait::new(at, &envelope));
            let mut outcome = wait.publish(&mut self.mailboxes, &envelope, true, confirmed, at, self.publish_retry);
            if outcome != Published::Accepted {
                let open = self.letter_reserve(id, at);
                if self.letter_left(id) { outcome = Published::Accepted; }
                // its first way is over, the second is not
                else if outcome == Published::Expired && open { outcome = Published::Busy; }
            }
            self.last_message_attempt = Some(*id);
            if matches!(outcome, Published::Accepted | Published::Expired) {
                self.message_wait.remove(id);
            }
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
        if self.ports.local.since(started) < DELIVERY_SLICE {
            if let Some(event) = self.publish_contact_phrase(self.ports.local.now(), now) {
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
        // Unattended receive is on by default. A profile whose owner
        // never chose gets it as soon as the chain can authenticate range
        // proofs; the owner can switch it off, and that choice stays.
        if self.auto_receive_default
            && !self.core.auto_receive_chosen()
            && self.core.auto_receive_since().is_none()
            && self.ports.chain.rangeproofs_authenticated()
        {
            const RETRY: Duration = Duration::from_secs(30);
            if self.auto_receive_failure.as_ref().is_some_and(|(at, _)| self.ports.local.since(*at) < RETRY) {
                return;
            }
            if let Err(error) = self.core.set_auto_receive(true, true) {
                let mut failure = Fail::from(error);
                failure.reason = format!("automatic receive setup failed: {}", failure.reason);
                self.auto_receive_failure = Some((self.ports.local.now(), failure));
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
        let started = self.ports.local.now();
        for _ in 0..MAX_RECEIVE {
            if self.ports.local.since(started) >= DELIVERY_SLICE { break; }
            let Some(msg) = self.mailboxes.next_incoming() else {
                break;
            };
            let (mut kind, ack, mut extra) = match self.handle_incoming(&msg, &mut per_sender) {
                Ok(handled) => handled,
                // What this round has done already is told first; the message
                // stays with its transport and fails again in the next round.
                Err(_) if !events.is_empty() => break,
                Err(e) => return Err(e),
            };
            if ack { self.read_requests.retain(|(id, _)| *id != msg.id); }
            if ack && kind == "payment_answered" {
                if self.finish_payment(&msg.id).is_err() {
                    // Keep the local output link for the saved envelope.
                    kind = "reply_pending";
                    extra.push(("stored", true.into()));
                }
            } else if ack {
                self.mailboxes.done(&msg.id);
                self.approvals.retain(|item| item.id != msg.id);
                self.resending.retain(|(id, _)| *id != msg.id);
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

    /// A payment that waits for the password. Its first time is told as what it
    /// is, so that the owner can be called once; later rounds say nothing new.
    fn hold_back(&mut self, id: [u8; 32]) -> Handled {
        let first = self.held_back.len() < MAX_TRACKED_SENDERS && self.held_back.insert(id);
        (if first { "waits_for_password" } else { "deferred" }, false, vec![("reason", "money_locked".into())])
    }

    fn remember_read(&mut self, id: [u8; 32], slate: &[u8]) {
        if self.read_requests.iter().any(|(known, _)| *known == id) { return; }
        if self.read_requests.len() >= crate::MAX_READ_REQUESTS { self.read_requests.pop_front(); }
        self.read_requests.push_back((id, slate.to_vec()));
    }

    /// The owner gave this receipt up: a reply that is on its way to a relay
    /// is stopped. The next round lets the request itself go.
    pub(super) fn stop_replies_to(&mut self, fingerprint: &[u8; 32]) {
        let mut held: Vec<[u8; 32]> = self.approvals.iter()
            .filter(|item| item.fingerprint == *fingerprint && !item.relay_accepted).map(|item| item.id).collect();
        held.extend(self.resending.iter().filter(|(_, of)| of == fingerprint).map(|(id, _)| *id));
        held.sort_unstable();
        held.dedup();
        self.resending.retain(|(_, of)| of != fingerprint);
        for id in held {
            // Both are told: whose it is may not be answered just now, and
            // neither knows an id of the other.
            if let Some(mailbox) = self.mailboxes.nostr.as_mut() { mailbox.stop_reply(&id); }
            if let Some(mailbox) = self.mailboxes.glaux.as_mut() { mailbox.stop_reply(&id); }
        }
    }

    /// A failed local completion does not undo the relay's receipt. Retry
    /// only the local step for this approval while the session is open.
    pub(super) fn finish_payment(&mut self, id: &[u8; 32]) -> Result<(), Fail> {
        if let Some(item) = self.approvals.iter_mut().find(|item| item.id == *id) {
            item.relay_accepted = true;
        }
        self.mailboxes.finish_incoming(id)
            .map_err(|reason| fail(-32035, "incoming_unavailable", &reason))?;
        self.approvals.retain(|item| item.id != *id);
        self.resending.retain(|(waiting, _)| waiting != id);
        Ok(())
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
        if !self.mailboxes.permits_incoming(&msg.id, &msg.from) {
            return Ok(("deferred", false, vec![("reason", "contact_channel_changed".into())]));
        }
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
        if let Some((copy, body)) = fly_paycore_mailbox::read_letter(&msg.text) {
            if fly_paycore_mailbox::reserved_invitation(body) { return dropped("conversation request on wrong channel"); }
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
            if self.blocked_chat.contains(&msg.from) {
                return dropped("blocked chat");
            }
            // The members of a group are named by their relay keys.
            let conversation = if fly_paycore_wallet::is_group(body) { msg.from } else { self.conversation_of(&msg.from) };
            if self.blocked_chat.contains(&conversation) { return dropped("blocked chat"); }
            // Both copies of a letter have one number, so it is kept and shown once.
            return match self.core.letter_received(conversation, msg.id, copy, body, self.ports.local.unix()) {
                Ok(false) if self.other_way(&msg.from).is_some() => dropped("came the other way"),
                Ok(_) => Ok(("message", true, vec![])),
                Err(CoreError::Refused("not a contact")) => dropped("not a contact"),
                Err(CoreError::Refused(r)) => {
                    self.strike(&msg.from);
                    dropped(r)
                }
                Err(e) => Err(e.into()),
            };
        }
        let read = if self.core.money_locked() {
            // No payment is answered now. What was not read before may be
            // encrypted for the address. It stays with its transport and is
            // read after the password. Not counted against its sender: letters
            // behind it still come in.
            if let Some(seen) = per_sender.get_mut(&msg.from) { *seen = seen.saturating_sub(1); }
            match self.read_requests.iter().find(|(id, _)| *id == msg.id) {
                Some((_, slate)) => Some(slate.clone()),
                // Plain text is read without the key: its reply may have been
                // stored before the wallet was opened. Tried once.
                None if self.held_back.contains(&msg.id) || msg.text.len() > MAX_INCOMING_SLATEPACK => return Ok(self.hold_back(msg.id)),
                None => match self.decode_text(&msg.text) {
                    Ok(slate) if matches!(slate_stage(&slate), Ok(SlateStage::S1)) => Some(slate),
                    _ => return Ok(self.hold_back(msg.id)),
                },
            }
        } else { None };
        let auto_receive = self.core.auto_receive_since().is_some();
        // Reading the text takes the square of its length, and a payment that
        // waits for the owner is read again at every round.
        if msg.text.trim_start().starts_with("BEGINSLATEPACK.") && msg.text.len() > MAX_INCOMING_SLATEPACK {
            self.strike(&msg.from);
            return dropped("too large");
        }
        let slate = match read.map_or_else(|| self.decode_text(&msg.text), Ok) {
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
                let found = match (self.core.send_find_for_reply(&slate, &msg.from), self.reply_counts_for(&msg.from)) {
                    (Err(CoreError::Refused(_)), Some(other)) => self.core.send_find_for_reply(&slate, &other),
                    (found, _) => found,
                };
                let op = match found {
                    Ok(op) => op,
                    // No fault of the sender: this copy of the wallet may be older
                    // than the payment, and a relay repeats a reply for days.
                    Err(CoreError::NotFound) => return dropped("reply to nothing we sent"),
                    Err(CoreError::BadSlate(_)) => {
                        self.strike(&msg.from);
                        return dropped("reply to nothing we sent");
                    }
                    Err(CoreError::Refused(r)) => return dropped(r),
                    Err(CoreError::Conflict) => return dropped("another reply was already chosen"),
                    Err(e) => return Err(e.into()),
                };
                // The lookup also matches an exact replay of the chosen S2.
                // A relay can redeliver it after restart or confirmation. Ack
                // it without announcing a new signature or a request to sign.
                match self.core.send_status(&op) {
                    Some(SendStatus::Finalized | SendStatus::Confirmed | SendStatus::Contested | SendStatus::Dead) => {
                        return dropped("reply already processed");
                    }
                    Some(SendStatus::Unknown) if !self.core.send_waiting_for_chain(&op) => {
                        return Ok(("unknown_outcome", true, vec![("op", hex(&op).into())]));
                    }
                    _ => {}
                }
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
                self.remember_read(msg.id, &slate);
                let glaux = self.mailboxes.is_current_glaux(&msg.id);
                // Which payment the message carries, for whoever keeps a note of its sender
                let mut about: Vec<(&'static str, Value)> = fly_paycore_wallet::slate_summary(&slate)
                    .map(|sum| vec![
                        ("slate_id", Value::String(hex(&sum.id))),
                        ("amount", Value::String(sum.amount.to_string())),
                    ])
                    .unwrap_or_default();
                // Auto-receive controls creating a reply. An already signed and
                // saved reply keeps its original envelope across mode changes.
                let (fingerprint, manual) = match self.core.delivery_request(&slate) {
                    Ok(info) => info,
                    Err(CoreError::Conflict) => return dropped("request does not match the saved draft"),
                    Err(e) => return Err(e.into()),
                };
                let at = self.ports.local.now();
                let accepted = self.approvals.iter().any(|item| item.id == msg.id
                    && item.fingerprint == fingerprint && item.relay_accepted);
                if manual && !accepted && !self.resending.iter().any(|(id, _)| *id == msg.id) {
                    if self.resending.len() >= MAX_TRACKED_SENDERS { self.resending.pop_front(); }
                    self.resending.push_back((msg.id, fingerprint));
                }
                let stored = if accepted { Some(Published::Accepted) } else if self.reply_wait.get(&msg.id).is_some_and(|(due, _)| at < *due) {
                    // refused a moment ago: the same question every round keeps a relay refusing
                    Some(Published::Busy)
                } else { self.mailboxes.resend_reply(&msg.id) };
                // Its sender was told how long it waits. Signing it later would
                // only make a reply that nobody takes.
                let run_out = stored.is_none() && !manual && self.ports.clock.confirmed_time().is_some_and(|now| {
                    self.mailboxes.for_reply(&msg.id).ok().and_then(|m| m.incoming_info(&msg.id).ok())
                        .and_then(|(_, until)| until).is_some_and(|until| until <= now)
                });
                if run_out { return dropped("the request has run out"); }
                // The same request came the other way: the same answer, or none.
                let given = if stored.is_none() { self.given_the_other_way(&fingerprint, &msg.from).cloned() } else { None };
                if given == Some(None) { return dropped("declined the other way"); }
                if given.is_none() && stored.is_none() && self.asked_the_other_way(&fingerprint, &msg.from) {
                    return Ok(("deferred", false, vec![("reason", "asked_the_other_way".into())]));
                }
                if given.is_some() && self.core.reply_withdrawn(&fingerprint) { return dropped("the reply was given up"); }
                // With the money locked only a reply that is made already goes on.
                if self.core.money_locked() && stored.is_none() && given.is_none() { return Ok(self.hold_back(msg.id)); }
                let outcome = match stored {
                    Some(o) => o,
                    None if given.is_some() => {
                        let text = given.flatten().unwrap_or_default();
                        self.mailboxes.reply(&msg.id, &text)
                    }
                    // Before the words are written down it waits like one that
                    // needs a word of the owner: it is not lost, and not taken.
                    None if manual || !auto_receive || self.core.may_receive().is_err() || !self.answers_by_itself(&msg.from) => {
                        // No durable association between a draft and a contact:
                        // let the owner choose even if auto receive is now on.
                        self.approvals.retain(|item| item.id != msg.id);
                        if self.approvals.len() >= MAX_TRACKED_SENDERS {
                            self.approvals.pop_front();
                        }
                        self.approvals.push_back(Approval { id: msg.id, from: msg.from, fingerprint, relay_accepted: false });
                        let mut fields = vec![("slate", Value::String(msg.text.clone()))];
                        if let Some(deadline) = self.mailboxes.for_reply(&msg.id).ok()
                            .and_then(|m| m.incoming_info(&msg.id).ok()).and_then(|(_, deadline)| deadline)
                        {
                            fields.push(("expires_at", deadline.into()));
                        }
                        fields.extend(about);
                        return Ok(("needs_approval", false, fields));
                    }
                    None => {
                        if !self.core.has_contact(&msg.from) {
                            return dropped("not a contact");
                        }
                        if !self.auto_reply_budget.take(self.ports.local.now()) {
                            return Ok(("deferred", false, vec![("reason", "auto_receive_busy".into())]));
                        }
                        let addresses = self.delivery_addresses(&msg.from)?;
                        let (reply, output) = match self.automatic_reply_with_output(&slate, 0)
                        {
                            Ok(s2) => s2,
                            Err(CoreError::BadSlate(_)) => {
                                self.strike(&msg.from);
                                return dropped("not a payment we can receive");
                            }
                            Err(CoreError::Refused(AUTO_RECEIVE_CHAIN)) =>
                                return Ok(("deferred", false, vec![("reason", "awaiting_chain".into())])),
                            // the disk may take it later; the request stays
                            Err(CoreError::Refused(fly_paycore_wallet::NO_KEY_RECORD)) =>
                                return Ok(("deferred", false, vec![("reason", "key_record".into())])),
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
                        // This is local event metadata, never part of the envelope.
                        about.push(("auto_output", hex(&output).into()));
                        self.remember_given(fingerprint, msg.from, Some(text.clone()));
                        self.mailboxes.reply(&msg.id, &text)
                    }
                };
                let outcome = if glaux { self.answer_second_way(&msg.id, &msg.from, &fingerprint, outcome, at) } else { outcome };
                match outcome {
                    Published::Unknown if !glaux => {
                        let pause = self.reply_wait.get(&msg.id).map_or(self.publish_retry.0, |(_, last)| last.saturating_mul(2).min(self.publish_retry.1));
                        if self.reply_wait.len() >= MAX_TRACKED_SENDERS && !self.reply_wait.contains_key(&msg.id) { self.reply_wait.pop_first(); }
                        self.reply_wait.insert(msg.id, (at.checked_add(pause).unwrap_or(at), pause));
                    }
                    Published::Busy | Published::Full => {}
                    _ => { self.reply_wait.remove(&msg.id); }
                }
                match outcome {
                    Published::Accepted => {
                        about.push(("auto", (!manual).into()));
                        if !manual {
                            about.push(("reply_time", self.ports.clock.confirmed_time().into()));
                        }
                        Ok(("payment_answered", true, about))
                    }
                    Published::Expired if glaux => Ok(("reply_window_expired", true, vec![])),
                    _ => {
                        let saved = self.mailboxes.for_reply(&msg.id).ok()
                            .and_then(|m| m.incoming_info(&msg.id).ok()).map(|(saved, _)| saved);
                        if saved != Some(true) || manual {
                            about.clear();
                        }
                        about.push(("stored", saved.into()));
                        Ok(("reply_pending", false, about))
                    }
                }
            }
            _ => dropped("unsupported message"),
        }
    }
}
