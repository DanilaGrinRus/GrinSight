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
        self.reserves.values().any(|r| r.envelope.as_ref().is_some_and(|e| e.event_id == *id) && !r.over)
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
            let entry = self.reserves.entry(op).or_insert_with(|| Reserve { since: at, envelope: None, wait: None, accepted: false, over: false });
            if entry.accepted || entry.over || at.saturating_duration_since(entry.since) < ALONE { continue; }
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
            let Some(envelope) = entry.envelope.clone() else { continue };
            let wait = entry.wait.get_or_insert_with(|| PublishWait::new(at, &envelope));
            if !wait.is_due(at) { continue; }
            match wait.publish(&mut self.mailboxes, &envelope, false, confirmed, at, self.publish_retry) {
                Published::Accepted => entry.accepted = true,
                Published::Expired => entry.over = true,
                _ => {}
            }
        }
        Ok(())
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
