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

/// How long a letter may take to come the other way as well.
const HEARD_FOR: Duration = Duration::from_secs(60 * 60);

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

/// Words that came, to know them again when they come the other way.
pub(super) struct Heard {
    from: [u8; 32],
    text: String,
    glaux: bool,
    at: Instant,
}

/// What this wallet already said to a request.
pub(super) struct Given {
    fingerprint: [u8; 32],
    to: [u8; 32],
    /// `None`: the owner declined it.
    reply: Option<String>,
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    /// Whether the relay is busy with the reserve letter of a payment that still waits.
    pub(super) fn is_reserve(&self, id: &[u8; 32]) -> bool {
        self.reserves.values().chain(self.letter_reserves.values()).any(|r| r.envelope.as_ref().is_some_and(|e| e.event_id == *id) && !r.over)
    }

    /// Until when the relays keep the request, once one of them took it.
    pub(crate) fn reserve_until(&self, op: &[u8; 16]) -> Option<u64> {
        self.reserves.get(op).filter(|r| r.accepted).and_then(|r| r.envelope.as_ref()).map(|e| e.expires_at)
    }

    pub(super) fn reserve_pump(&mut self, at: Instant) -> Result<(), Fail> {
        let open = self.core.undelivered();
        self.reserves.retain(|op, _| open.contains(op));
        for op in open {
            let Some(to) = self.core.delivery_contact(&op) else { continue };
            // the relays are the reserve of GlauxMail, never the other way round
            if !self.mailboxes.glaux_keys.contains(&to) { continue; }
            let Some(other) = self.mailboxes.people.other_way(&to).filter(|key| self.core.has_contact(key)) else { continue };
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
        let Some(other) = self.mailboxes.people.other_way(&to).filter(|key| self.core.has_contact(key)) else { return false };
        let entry = self.letter_reserves.entry(*id).or_insert_with(|| Reserve::new(at));
        if entry.accepted || entry.over { return false; }
        if entry.rests(at) { return true; }
        if entry.envelope.is_none() {
            if self.mailboxes.nostr.is_none() || self.mailboxes.nostr_waiting(&other) { return self.mailboxes.nostr.is_some(); }
            let Ok(envelope) = self.mailboxes.seal(&other, &format!("{MESSAGE_PREFIX}{text}")) else { return false };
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
        self.mailboxes.people.other_way(from).filter(|key| self.core.has_contact(key)).unwrap_or(*from)
    }

    /// The same words of the same person that already came the other way. Each
    /// is matched once: a person who says "yes" twice is heard twice.
    pub(super) fn heard_already(&mut self, from: &[u8; 32], text: &str) -> bool {
        let (whose, glaux, at) = (self.conversation_of(from), self.mailboxes.glaux_keys.contains(from), self.ports.local.now());
        self.heard.retain(|h| at.saturating_duration_since(h.at) < HEARD_FOR);
        if let Some(i) = self.heard.iter().position(|h| h.from == whose && h.glaux != glaux && h.text == text) {
            self.heard.remove(i);
            return true;
        }
        if self.mailboxes.people.other_way(from).is_some() {
            if self.heard.len() >= REMEMBERED { self.heard.pop_front(); }
            self.heard.push_back(Heard { from: whose, text: text.to_owned(), glaux, at });
        }
        false
    }

    /// The key a reply counts for: the person paid through GlauxMail may
    /// answer at the relays, with the other key of the same signed card.
    pub(super) fn reply_counts_for(&self, from: &[u8; 32]) -> Option<[u8; 32]> {
        self.mailboxes.people.other_way(from)
    }

    pub(super) fn remember_given(&mut self, fingerprint: [u8; 32], to: [u8; 32], reply: Option<String>) {
        self.given.retain(|g| g.fingerprint != fingerprint);
        if self.given.len() >= REMEMBERED { self.given.pop_front(); }
        self.given.push_back(Given { fingerprint, to, reply });
    }

    /// What the same person was told to the same request on the other way.
    pub(super) fn given_the_other_way(&self, fingerprint: &[u8; 32], from: &[u8; 32]) -> Option<&Option<String>> {
        let other = self.mailboxes.people.other_way(from)?;
        self.given.iter().find(|g| g.fingerprint == *fingerprint && g.to == other).map(|g| &g.reply)
    }

    /// The same request of the same person already waits for the owner.
    pub(super) fn asked_the_other_way(&self, fingerprint: &[u8; 32], from: &[u8; 32]) -> bool {
        self.mailboxes.people.other_way(from)
            .is_some_and(|other| self.approvals.iter().any(|a| a.fingerprint == *fingerprint && a.from == other))
    }
}
