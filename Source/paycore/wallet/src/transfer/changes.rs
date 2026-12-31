//! Compare an earlier copy with the live core. Unlike a new snapshot this
//! refuses nothing: unfinished payments are exactly what a copy can lack.
use super::{Changes, WalletSnapshot};
use crate::state::hex;
use crate::{Core, Dir, Guard, Keychain, SendStatus};
use std::collections::{BTreeMap, BTreeSet};

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// `None` when the copy is of another wallet. Reads only.
    pub fn transfer_changes(&self, copy: &WalletSnapshot) -> Option<Changes> {
        if hex(&self.receive_address().ok()?) != copy.address {
            return None;
        }
        let mut found = Changes {
            receiving: copy.auto_receive_off != (self.st.auto_receive_chosen && self.st.auto_receive.is_none()),
            ..Changes::default()
        };

        let contacts: BTreeMap<&str, _> =
            copy.contacts.iter().map(|c| (c.key.as_str(), c)).collect();
        for (key, now) in &self.st.contacts {
            match contacts.get(key.as_str()) {
                None => found.contacts = found.contacts.saturating_add(1),
                Some(was)
                    if was.name != now.name
                        || was.address != now.address.as_deref().map(hex)
                        || was.glaux_invite != now.glaux_invite
                        || was.chat_only != now.chat_only
                        || was.checked != now.checked =>
                {
                    found.edited = found.edited.saturating_add(1);
                }
                Some(_) => {}
            }
        }
        let gone = contacts
            .keys()
            .filter(|key| !self.st.contacts.contains_key(**key))
            .count();

        // An id belongs to its conversation, not to the whole wallet.
        let copied: BTreeSet<(&str, &str)> = copy
            .messages
            .iter()
            .map(|m| (m.contact.as_str(), m.id.as_str()))
            .collect();
        let mut kept: usize = 0;
        for (contact, list) in self.st.conversations.0.iter() {
            for message in list {
                if copied.contains(&(contact.as_str(), hex(&message.id).as_str())) {
                    kept = kept.saturating_add(1);
                } else {
                    found.messages = found.messages.saturating_add(1);
                }
            }
        }
        found.removed = gone.saturating_add(copied.len().saturating_sub(kept));

        // A payment to oneself is in the copy twice, once each way.
        let paid: BTreeSet<(bool, &str)> = copy
            .payments
            .iter()
            .map(|p| (p.incoming, p.slate_id.as_str()))
            .collect();
        let sent = self.st.sends.values().filter(|send| {
            (send.kernel_height.is_some()
                || !matches!(
                    self.st.effective_status(send),
                    SendStatus::Cancelled | SendStatus::Dead
                ))
                && !paid.contains(&(false, hex(&send.slate_id).as_str()))
        });
        let received = self.st.drafts.values().filter(|draft| {
            (draft.kernel_height.is_some() || !draft.abandoned || self.st.receipt_found_by(draft).is_some())
                && !paid.contains(&(true, hex(&draft.slate_id).as_str()))
        });
        let past = self.st.past_payments.iter()
            .filter(|p| !paid.contains(&(p.incoming, p.slate_id.as_str())));
        found.payments = sent.count().saturating_add(received.count()).saturating_add(past.count());

        let groups: BTreeMap<(&str, &str), _> = copy
            .groups
            .iter()
            .map(|g| ((g.owner.as_str(), g.group.as_str()), g))
            .collect();
        for (key, now) in &self.st.group_choices {
            match key.split_once(':').and_then(|key| groups.get(&key)) {
                None => found.groups = found.groups.saturating_add(1),
                Some(was)
                    if was.name != now.name || was.members != now.members || was.left != now.left =>
                {
                    found.edited = found.edited.saturating_add(1);
                }
                Some(_) => {}
            }
        }

        found.messenger = self.st.identity.as_ref().map(|i| hex(&i.public))
            != copy.nostr.as_ref().map(|n| n.public.clone());
        Some(found)
    }
}
