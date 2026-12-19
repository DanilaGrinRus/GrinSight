//! `State::apply`, the transport identity, contacts and messages.
//! Arms of the one `match` in apply.rs, moved unchanged (0.5.4A).

use super::*;

impl State {
    pub(super) fn apply_identity_set(
        &mut self,
        secret: &Secret,
        public: &Vec<u8>,
        imported: &bool,
    ) -> Result<(), CoreError> {
        if secret.0.len() != 32 || public.len() != 32 {
            return Err(CoreError::Corrupt);
        }
        // replies to what is on its way are addressed to the present
        // identity; changing it now would leave them unanswered
        if self.sends.values().any(|s| self.delivery_open(s)) {
            return Err(CoreError::Refused(
                "a delivered payment still waits for its reply",
            ));
        }
        if self.contacts.contains_key(&hex(public)) {
            return Err(CoreError::Refused("that key belongs to a contact"));
        }
        let mut previous = Vec::new();
        if let Some(old) = &self.identity {
            if old.public == *public {
                return Err(CoreError::Conflict);
            }
            previous.clone_from(&old.previous);
            previous.push(old.public.clone());
            if previous.len() > crate::MAX_PREVIOUS_IDENTITIES {
                previous.remove(0);
            }
        }
        self.identity = Some(IdentityRec {
            secret: secret.clone(),
            public: public.clone(),
            imported: *imported,
            previous,
        });
        // 0.5.0: the check code is made of both keys; with another key
        // of one's own every code is another, and no mark holds
        for contact in self.contacts.values_mut() {
            contact.checked = false;
        }
        Ok(())
    }

    pub(super) fn apply_contact_set(
        &mut self,
        key: &Vec<u8>,
        name: &String,
        address: &Option<Vec<u8>>,
        glaux_invite: &Option<String>,
        chat_only: &bool,
    ) -> Result<(), CoreError> {
        let name_ok = !name.is_empty()
            && name.len() <= crate::MAX_CONTACT_NAME
            && !name.chars().any(char::is_control)
            && name.trim() == name;
        if key.len() != 32 || !name_ok || address.as_ref().is_some_and(|a| a.len() != 32) {
            return Err(CoreError::Refused("contact is not usable"));
        }
        if self.identity.as_ref().is_some_and(|i| i.public == *key) {
            return Err(CoreError::Refused("that is this wallet's own key"));
        }
        let k = hex(key);
        let previous = self.contacts.get(&k);
        if previous.is_some_and(|c| c.glaux_invite.is_some() != glaux_invite.is_some()) {
            return Err(CoreError::Refused("contact uses another transport"));
        }
        if let Some(invite) = glaux_invite {
            let bytes = <&[u8; 32]>::try_from(key.as_slice()).map_err(|_| CoreError::Refused("contact is not usable"))?;
            if !crate::usable_glaux_invite(invite) || !ed25519_dalek::VerifyingKey::from_bytes(bytes).is_ok_and(|k| !k.is_weak()) {
                return Err(CoreError::Refused("contact is not usable"));
            }
        }
        if previous.is_none() && self.contacts.len() >= crate::MAX_CONTACTS {
            return Err(CoreError::Refused("too many contacts"));
        }
        // K199: the mark was for this key with this address; a name is the owner's own
        let checked = previous.is_some_and(|c| c.checked && c.address == *address);
        if previous.is_some_and(|c| c.address != *address) {
            self.contact_links.retain(|pair| pair.other(key).is_none());
        }
        self.contacts.insert(
            k,
            ContactRec {
                key: key.clone(),
                name: name.clone(),
                address: address.clone(),
                glaux_invite: glaux_invite.clone(),
                chat_only: *chat_only || previous.is_some_and(|c| c.chat_only),
                checked,
            },
        );
        Ok(())
    }

    pub(super) fn apply_contact_link(&mut self, pair: ContactPair, linked: bool) -> Result<(), CoreError> {
        self.contact_pair(pair)?;
        if linked {
            if self.contact_links.iter().any(|p| p.other(&pair.nostr).is_some() || p.other(&pair.glaux).is_some()) {
                return Err(CoreError::Conflict);
            }
            self.contact_links.insert(pair);
        } else if !self.contact_links.remove(&pair) {
            return Err(CoreError::Conflict);
        }
        Ok(())
    }

    pub(super) fn apply_contact_checked(&mut self, key: &Vec<u8>, on: &bool) -> Result<(), CoreError> {
        let own = self.identity.is_some();
        let c = self.contacts.get_mut(&hex(key)).ok_or(CoreError::NotFound)?;
        if *on && c.glaux_invite.is_some() {
            return Err(CoreError::Refused("the contact check code requires a Nostr contact"));
        }
        if *on && c.address.is_none() {
            return Err(CoreError::Refused("the contact has no address to check"));
        }
        if *on && !own {
            return Err(CoreError::Refused("the wallet has no transport identity"));
        }
        c.checked = *on;
        Ok(())
    }

    pub(super) fn apply_contact_removed(&mut self, key: &Vec<u8>) -> Result<(), CoreError> {
        let k = hex(key);
        if !self.contacts.contains_key(&k) {
            return Err(CoreError::NotFound);
        }
        let waiting = self.sends.values().any(|s| {
            self.delivery_open(s) && s.delivery.as_ref().is_some_and(|d| d.contact == *key)
        });
        if waiting {
            return Err(CoreError::Refused(
                "a payment to this contact still waits for its reply",
            ));
        }
        self.contacts.remove(&k);
        self.contact_links.retain(|pair| pair.other(key).is_none());
        // the conversation goes with the contact (K122)
        if self.conversations.0.contains_key(&k) {
            std::sync::Arc::make_mut(&mut self.conversations.0).remove(&k);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_message_out(
        &mut self,
        id: &Vec<u8>,
        to: &Vec<u8>,
        at: &u64,
        text: &String,
        group_choice: &bool,
        group_targets: &Vec<String>,
        envelope: &Vec<u8>,
        expires_at: &u64,
    ) -> Result<(), CoreError> {
        self.outbound_contact(to, "not a contact")?;
        if id.len() != 32 || envelope.is_empty() || envelope.len() > crate::MAX_ENVELOPE_LEN {
            return Err(CoreError::Refused("message is not usable"));
        }
        self.message_push(to, MessageRec {
            id: id.clone(),
            out: true,
            at: *at,
            text: text.clone(),
            envelope: Some(envelope.clone()),
            expires_at: *expires_at,
            state: 0,
        })?;
        if *group_choice {
            self.record_group_choice(text, to, *at, false)?;
        }
        if !group_targets.is_empty() { self.record_copy(text, to, group_targets)?; }
        Ok(())
    }

    pub(super) fn apply_message_in(
        &mut self,
        id: &Vec<u8>,
        from: &Vec<u8>,
        at: &u64,
        text: &String,
    ) -> Result<(), CoreError> {
        if id.len() != 32 {
            return Err(CoreError::Refused("message is not usable"));
        }
        self.message_push(from, MessageRec {
            id: id.clone(),
            out: false,
            at: *at,
            text: text.clone(),
            envelope: None,
            expires_at: 0,
            state: 0,
        })?;
        self.group_departure(text, from);
        Ok(())
    }

    pub(super) fn apply_message_archived(
        &mut self,
        with: &Vec<u8>,
        id: &Vec<u8>,
        out: &bool,
        at: &u64,
        text: &String,
        local_exit: &bool,
    ) -> Result<(), CoreError> {
        if id.len() != 32 {
            return Err(CoreError::Refused("message is not usable"));
        }
        self.message_push(with, MessageRec {
            id: id.clone(),
            out: *out,
            at: *at,
            text: text.clone(),
            envelope: None,
            expires_at: 0,
            state: ARCHIVED,
        })?;
        // it takes its place by its time among what is kept
        let k = hex(with);
        if let Some(list) = std::sync::Arc::make_mut(&mut self.conversations.0).get_mut(&k) {
            list.sort_by_key(|m| m.at);
        }
        // The last participant can record a local exit with no envelope.
        // Imported transcripts can never establish a roster.
        if *out && *local_exit {
            self.record_group_choice(text, with, *at, true)?;
        }
        Ok(())
    }

    pub(super) fn apply_conversation_cleared(&mut self, key: &Vec<u8>) -> Result<(), CoreError> {
        let k = hex(key);
        if key.len() != 32 || !self.contacts.contains_key(&k) {
            return Err(CoreError::Refused("not a contact"));
        }
        if self.conversations.0.contains_key(&k) {
            std::sync::Arc::make_mut(&mut self.conversations.0).remove(&k);
        }
        Ok(())
    }

    pub(super) fn apply_message_note(&mut self, id: &Vec<u8>, what: &u8) -> Result<(), CoreError> {
        if !matches!(*what, 1 | 2) {
            return Err(CoreError::Corrupt);
        }
        let key = match self.conversations.find(id) {
            Some((k, m)) if m.out && m.state == 0 => k.clone(),
            Some(_) => return Err(CoreError::Conflict),
            None => return Err(CoreError::NotFound),
        };
        let list = std::sync::Arc::make_mut(&mut self.conversations.0)
            .get_mut(&key)
            .ok_or(CoreError::NotFound)?;
        if let Some(m) = list.iter_mut().find(|m| m.id == *id) {
            m.state = *what;
            m.envelope = None;
        }
        trim_conversation(list);
        Ok(())
    }
}
