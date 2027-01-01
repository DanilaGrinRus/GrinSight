//! The second way of a payment to a contact (ADR-097). GlauxMail needs both
//! wallets on line; a request it has not delivered in a minute is also left
//! at the relays. It is the same request, with the same number: a second
//! payment is never made here. Nothing of this is kept, so after a restart the
//! same request may be left there once more.

use super::*;
use delivery::PublishWait;

/// How long GlauxMail alone is tried.
const ALONE: Duration = Duration::from_secs(60);
/// Answered requests that are remembered, for the same one coming the other way.
const REMEMBERED: usize = 64;

pub(super) struct Reserve {
    since: Instant,
    envelope: Option<Envelope>,
    wait: Option<PublishWait>,
    accepted: bool,
    over: bool,
}

impl Reserve {
    fn new(at: Instant) -> Self { Self { since: at, envelope: None, wait: None, accepted: false, over: false } }
    fn rests(&self, at: Instant) -> bool {
        self.accepted || self.over || at.saturating_duration_since(self.since) < ALONE
    }
    /// Offers the letter to the relays when its turn has come.
    fn offer(&mut self, mailboxes: &mut mailbox_route::Mailboxes, chat: bool, confirmed: Option<u64>, at: Instant, retry: (Duration, Duration)) {
        let Some(envelope) = self.envelope.clone() else { return };
        let wait = self.wait.get_or_insert_with(|| PublishWait::new(at, &envelope));
        if !wait.is_due(at) { return; }
        match wait.publish(mailboxes, &envelope, chat, confirmed, at, retry) {
            Published::Accepted => self.accepted = true,
            Published::Expired => self.over = true,
            _ => {}
        }
    }
}

/// An answer on its second way.
pub(super) struct Answer {
    fingerprint: [u8; 32],
    to: [u8; 32],
    text: String,
    way: Reserve,
}

/// What this wallet already said to a request.
pub(super) struct Given {
    fingerprint: [u8; 32],
    to: [u8; 32],
    /// `None`: the owner declined it.
    reply: Option<String>,
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// The other key of the same person: named by one signed card, or joined by
    /// the owner. Two cards or two addresses that differ are two people.
    pub(super) fn other_way(&self, key: &[u8; 32]) -> Option<[u8; 32]> {
        let people = &self.mailboxes.people;
        people.other_way(key).or_else(|| {
            let other = self.core.contact_linked_key(key)?;
            let glaux = self.mailboxes.glaux_keys.contains(key);
            let apart = matches!((people.get(key), people.get(&other)), (Some(a), Some(b)) if a.id != b.id || a.moved || b.moved);
            let address = |of: &[u8; 32]| self.core.contacts().into_iter().find(|c| c.key == *of).and_then(|c| c.address);
            let differ = matches!((address(key), address(&other)), (Some(a), Some(b)) if a != b);
            (!apart && !differ && glaux != self.mailboxes.glaux_keys.contains(&other)
                && people.permits(key, glaux) && people.permits(&other, !glaux)).then_some(other)
        }).filter(|other| self.core.has_contact(other))
    }

    /// Whether the relay is busy with the reserve letter of a payment that still waits.
    pub(super) fn is_reserve(&self, id: &[u8; 32]) -> bool {
        self.reserves.values().chain(self.letter_reserves.values()).chain(self.answer_reserves.values().map(|a| &a.way)).any(|r| r.envelope.as_ref().is_some_and(|e| e.event_id == *id) && !r.over)
    }

    /// Where a request is and until when it may still arrive, both ways counted
    /// in. While the relays hold it or may still take it, it is not over: an
    /// owner told otherwise would pay again, and the first one would go through.
    pub(crate) fn delivery_told(&self, op: &[u8; 16]) -> (Option<&'static str>, Option<u64>) {
        let first = self.core.delivery_status(op);
        let told = (first.map(delivery_name), self.core.delivery_deadline(op));
        if first == Some(DeliveryStatus::RelayAccepted) || self.core.send_status(op) != Some(SendStatus::Prepared) { return told; }
        let Some(way) = self.reserves.get(op).filter(|way| !way.over) else { return told };
        let until = way.envelope.as_ref().map(|e| e.expires_at);
        if way.accepted { return (Some("relay_accepted"), until); }
        if way.envelope.is_none() && self.mailboxes.nostr.is_none() { return told; }
        (Some(if first == Some(DeliveryStatus::Expired) { "waiting_relay" } else { told.0.unwrap_or("queued") }), until)
    }

    pub(super) fn reserve_pump(&mut self, at: Instant) -> Result<(), Fail> {
        self.answers_pump(at);
        let open = self.core.undelivered();
        self.reserves.retain(|op, _| open.contains(op));
        for op in open {
            let Some(to) = self.core.delivery_contact(&op) else { continue };
            // the relays are the reserve of GlauxMail, never the other way round
            if !self.mailboxes.glaux_keys.contains(&to) { continue; }
            // not one person any more: what was on its way there is taken back
            let Some(other) = self.other_way(&to) else { self.drop_reserve(&op); continue };
            let entry = self.reserves.entry(op).or_insert_with(|| Reserve::new(at));
            if entry.rests(at) { continue; }
            if entry.envelope.is_none() {
                if self.mailboxes.nostr.is_none() || self.mailboxes.nostr_waiting(&other) { continue; }
                let Ok(s1) = self.core.prepared_s1(&op) else { continue };
                let addresses = self.delivery_addresses(&to)?;
                let Ok(text) = delivery_text(self.ports.codec.as_mut(), &s1, self.slatepack, addresses) else { continue };
                let Ok(envelope) = self.mailboxes.seal(&other, &text) else { continue };
                if let Some(entry) = self.reserves.get_mut(&op) { entry.envelope = Some(envelope); }
            }
            let confirmed = self.ports.clock.confirmed_time();
            let Some(entry) = self.reserves.get_mut(&op) else { continue };
            entry.offer(&mut self.mailboxes, false, confirmed, at, self.publish_retry);
        }
        Ok(())
    }

    /// The same for a letter. Once the relays hold it, it is sent. Returns
    /// whether the second way may still take it, so that it is not given up.
    pub(super) fn letter_reserve(&mut self, id: &[u8; 32], at: Instant) -> bool {
        let Some((to, text)) = self.core.message_undelivered(id) else { return false };
        if !self.mailboxes.glaux_keys.contains(&to) { return false; }
        let Some(other) = self.other_way(&to) else { return false };
        let entry = self.letter_reserves.entry(*id).or_insert_with(|| Reserve::new(at));
        if entry.accepted || entry.over { return false; }
        if entry.rests(at) { return true; }
        if entry.envelope.is_none() {
            if self.mailboxes.nostr.is_none() || self.mailboxes.nostr_waiting(&other) { return self.mailboxes.nostr.is_some(); }
            let Ok(envelope) = self.mailboxes.seal(&other, &fly_paycore_mailbox::letter_copy(id, &text)) else { return false };
            if let Some(entry) = self.letter_reserves.get_mut(id) { entry.envelope = Some(envelope); }
        }
        let confirmed = self.ports.clock.confirmed_time();
        let Some(entry) = self.letter_reserves.get_mut(id) else { return false };
        entry.offer(&mut self.mailboxes, true, confirmed, at, self.publish_retry);
        !entry.over
    }

    pub(super) fn letter_left(&self, id: &[u8; 32]) -> bool {
        self.letter_reserves.get(id).is_some_and(|r| r.accepted)
    }

    pub(super) fn keep_letter_reserves(&mut self, waiting: &[[u8; 32]]) {
        self.letter_reserves.retain(|id, _| waiting.contains(id));
    }

    /// The conversation words belong to: one for a person, whichever way they came.
    pub(super) fn conversation_of(&self, from: &[u8; 32]) -> [u8; 32] {
        if self.mailboxes.glaux_keys.contains(from) { return *from; }
        self.other_way(from).unwrap_or(*from)
    }

    /// What became of an answer over GlauxMail, its second way counted in. The
    /// one who asked may be away by now, and only the relays wait for them.
    pub(super) fn answer_second_way(&mut self, id: &[u8; 32], from: &[u8; 32], fingerprint: &[u8; 32], outcome: Published, at: Instant) -> Published {
        if outcome == Published::Accepted {
            self.answer_reserves.remove(id);
            return outcome;
        }
        if let Some(answer) = self.answer_reserves.get(id) {
            let (accepted, over) = (answer.way.accepted, answer.way.over);
            if accepted || over { self.answer_reserves.remove(id); }
            // its first way is over, the second is not
            return if accepted { Published::Accepted }
                else if outcome == Published::Expired && !over && self.mailboxes.nostr.is_some() { Published::Busy }
                else { outcome };
        }
        let said = self.given.iter().find(|g| g.fingerprint == *fingerprint && g.to == *from).and_then(|g| g.reply.clone());
        let other = self.other_way(from);
        if let (Some(text), Some(to)) = (said, other) {
            if self.answer_reserves.len() >= REMEMBERED { self.answer_reserves.pop_first(); }
            self.answer_reserves.insert(*id, Answer { fingerprint: *fingerprint, to, text, way: Reserve::new(at) });
        }
        outcome
    }

    fn answers_pump(&mut self, at: Instant) {
        let core = &self.core;
        self.answer_reserves.retain(|_, a| !core.reply_withdrawn(&a.fingerprint));
        let confirmed = self.ports.clock.confirmed_time();
        for id in self.answer_reserves.keys().copied().collect::<Vec<_>>() {
            let Some(answer) = self.answer_reserves.get(&id).filter(|a| !a.way.rests(at)) else { continue };
            if answer.way.envelope.is_none() {
                let (to, text) = (answer.to, answer.text.clone());
                if self.mailboxes.nostr.is_none() || self.mailboxes.nostr_waiting(&to) || !self.core.has_contact(&to) { continue; }
                let Ok(envelope) = self.mailboxes.seal(&to, &text) else { continue };
                if let Some(answer) = self.answer_reserves.get_mut(&id) { answer.way.envelope = Some(envelope); }
            }
            if let Some(answer) = self.answer_reserves.get_mut(&id) {
                answer.way.offer(&mut self.mailboxes, false, confirmed, at, self.publish_retry);
            }
        }
    }

    /// A cancelled payment leaves by neither way, not even one pump later.
    pub(super) fn drop_reserve(&mut self, op: &[u8; 16]) {
        let Some(id) = self.reserves.remove(op).and_then(|r| r.envelope).map(|e| e.event_id) else { return };
        if let Some(mailbox) = self.mailboxes.nostr.as_mut() {
            if mailbox.publishing_payment() == Some(id) { mailbox.stop_payment(&id); }
        }
    }

    /// The key a reply counts for: the person paid through GlauxMail may
    /// answer at the relays, with the other key of the same signed card.
    pub(super) fn reply_counts_for(&self, from: &[u8; 32]) -> Option<[u8; 32]> {
        self.other_way(from)
    }

    pub(super) fn remember_given(&mut self, fingerprint: [u8; 32], to: [u8; 32], reply: Option<String>) {
        self.given.retain(|g| g.fingerprint != fingerprint);
        if self.given.len() >= REMEMBERED { self.given.pop_front(); }
        self.given.push_back(Given { fingerprint, to, reply });
    }

    /// What the same person was told to the same request on the other way.
    pub(super) fn given_the_other_way(&self, fingerprint: &[u8; 32], from: &[u8; 32]) -> Option<&Option<String>> {
        let other = self.other_way(from)?;
        self.given.iter().find(|g| g.fingerprint == *fingerprint && g.to == other).map(|g| &g.reply)
    }

    /// The same request of the same person already waits for the owner. When
    /// the way it came is switched off, the owner is asked about this one.
    pub(super) fn asked_the_other_way(&mut self, fingerprint: &[u8; 32], from: &[u8; 32]) -> bool {
        let Some(other) = self.other_way(from) else { return false };
        let Some(id) = self.approvals.iter().find(|a| a.fingerprint == *fingerprint && a.from == other).map(|a| a.id) else { return false };
        if self.mailboxes.for_reply(&id).is_ok() { return true; }
        self.approvals.retain(|a| a.id != id);
        false
    }
}
