//! Fill the journal of a profile that is being created from a copy. Only an
//! empty wallet of the same words takes one, in one snapshot or not at all.
use super::{validate::binary, MessageState, Payment, Restored, WalletSnapshot};
use crate::state::{groups::Choice, hex, ContactPair, Event, MessageRec, Secret, ARCHIVED};
use crate::{Core, CoreError, Dir, Guard, Keychain, SlateId};
use zeroize::Zeroizing;

fn bytes<const N: usize>(text: &str) -> Result<Vec<u8>, CoreError> {
    binary::<N>(text).map(|b| b.to_vec()).map_err(|_| CoreError::Corrupt)
}

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Nothing here is sent, signed or spent. The caller publishes the
    /// profile only after this returned.
    pub fn transfer_restore(&mut self, copy: &WalletSnapshot) -> Result<Restored, CoreError> {
        copy.validate().map_err(|_| CoreError::Corrupt)?;
        if hex(&self.receive_address()?) != copy.address {
            return Err(CoreError::Refused("the copy is of another wallet"));
        }
        let st = &self.st;
        if st.identity.is_some()
            || st.tip.is_some()
            || !(st.contacts.is_empty()
                && st.sends.is_empty()
                && st.drafts.is_empty()
                && st.outputs.is_empty()
                && st.kept.is_empty()
                && st.group_choices.is_empty()
                && st.past_payments.is_empty())
        {
            return Err(CoreError::Refused("a copy goes only into a new wallet"));
        }

        // First: a restore cut short later leaves only numbers nobody uses.
        self.restore_automatic_blocks(&copy.automatic_blocks)?;
        let mut next = st.clone();
        if let Some(own) = &copy.nostr {
            let secret = Zeroizing::new(binary::<32>(&own.secret.0).map_err(|_| CoreError::Corrupt)?);
            next.apply(&Event::IdentitySet {
                secret: Secret(secret.to_vec()),
                public: bytes::<32>(&own.public)?,
                imported: true,
            })?;
        }
        for c in &copy.contacts {
            let key = bytes::<32>(&c.key)?;
            next.apply(&Event::ContactSet {
                key: key.clone(),
                name: c.name.clone(),
                address: c.address.as_deref().map(bytes::<32>).transpose()?,
                glaux_invite: c.glaux_invite.clone(),
                chat_only: c.chat_only,
            })?;
            if c.checked {
                next.apply(&Event::ContactChecked { key, on: true })?;
            }
        }
        for link in &copy.contact_links {
            let key = |text: &str| binary::<32>(text).map_err(|_| CoreError::Corrupt);
            let pair = ContactPair { nostr: key(&link.nostr)?, glaux: key(&link.glaux)? };
            next.apply(&Event::ContactLink { pair, linked: true })?;
        }
        let mut done = Restored {
            contacts: copy.contacts.len(),
            groups: copy.groups.len(),
            payments: copy.payments.len(),
            ..Restored::default()
        };
        for m in &copy.messages {
            let state = match m.state {
                MessageState::Received => 0,
                MessageState::RelayAccepted => 1,
                MessageState::Expired => 2,
                MessageState::Waiting => {
                    done.unsent = done.unsent.saturating_add(1);
                    ARCHIVED
                }
                MessageState::Archived => ARCHIVED,
            };
            next.message_push(
                &bytes::<32>(&m.contact)?,
                MessageRec {
                    id: bytes::<32>(&m.id)?,
                    out: m.out,
                    at: m.at,
                    text: m.text.clone(),
                    envelope: None,
                    expires_at: 0,
                    state,
                },
            )?;
        }
        // a full conversation lets its oldest go when unsent ones join it
        done.messages = next.conversations.0.values().map(Vec::len).fold(0, usize::saturating_add);
        for g in &copy.groups {
            next.group_choices.insert(
                format!("{}:{}", g.owner, g.group),
                Choice {
                    name: g.name.clone(),
                    members: g.members.clone(),
                    left: g.left,
                    told: g.told.iter().cloned().collect(),
                    at: g.at,
                    id: g.id.clone(),
                    pending: None,
                },
            );
        }
        next.kept.extend(copy.kept.iter().cloned());
        next.past_payments.clone_from(&copy.payments);
        for coin in &copy.spent_before {
            next.remember_spent(bytes::<33>(&coin.commit)?, bytes::<17>(&coin.key)?, coin.amount, coin.pos, coin.returned);
        }
        if copy.auto_receive_off {
            next.apply(&Event::AutoReceive { on: false })?;
        }

        let body = Zeroizing::new(next.encode()?);
        self.store.checkpoint(&body)?;
        self.st = next;
        Ok(done)
    }

    /// Payments taken from a copy when this profile was restored.
    pub fn past_payments(&self) -> &[Payment] {
        &self.st.past_payments
    }

    /// An invoice paid before the copy is not paid again: its signed answer
    /// stayed on the old device.
    pub(crate) fn invoice_paid_before_restore(&self, id: &SlateId) -> bool {
        !self.st.past_payments.is_empty() && {
            let id = hex(id);
            self.st.past_payments.iter().any(|p| !p.incoming && p.invoice && p.slate_id == id)
        }
    }

    /// The sender may deliver an old request again to the restored key.
    pub(crate) fn received_before_restore(&self, id: &SlateId) -> bool {
        !self.st.past_payments.is_empty() && {
            let id = hex(id);
            self.st.past_payments.iter().any(|p| p.incoming && p.slate_id == id)
        }
    }
}
