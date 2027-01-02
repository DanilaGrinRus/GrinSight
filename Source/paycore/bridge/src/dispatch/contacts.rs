//! `Bridge::dispatch`, the transport identity, contacts and their messages.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn rpc_identity_create(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let before = self.core.identity().map(|i| i.public);
        self.core.identity_create(p.flag("replace")?)?;
        if before != self.core.identity().map(|i| i.public) {
            self.phrases = contact_phrase::Phrases::default();
            self.restart_transport();
        }
        self.identity_json()
    }

    pub(super) fn rpc_identity_import(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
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

    pub(super) fn rpc_identity_export(&mut self) -> Result<Value, Fail> {
        // the backup of the identity; whoever reads it can speak as
        // this wallet on the transport, though not spend from it
        let secret = self.core.identity_secret().ok_or(CoreError::NotFound)?;
        let nsec = fly_paycore_wallet::nsec_encode(&secret)?;
        Ok(json!({ "nsec": nsec.as_str() }))
    }

    pub(super) fn rpc_contacts_list(&mut self) -> Result<Value, Fail> {
        let now = self.ports.local.now();
        let list = self
            .core
            .contacts()
            .iter()
            .map(|c| {
                let mut record = json!({
                    "key": hex(&c.key),
                    "linked_key": self.core.contact_linked_key(&c.key).map(|k| hex(&k)),
                    "npub": if c.glaux_invite.is_none() { Some(fly_paycore_wallet::npub_encode(&c.key)?) } else { None },
                    "transport": if c.glaux_invite.is_some() { "glaux" } else { "nostr" },
                    "glaux_route": c.glaux_invite.as_deref().map(|wire| {
                        if wire == crate::PERSON_I2P { return "i2p"; }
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
                let (mut active, mut checked) = (true, c.checked);
                if let Some(person) = self.mailboxes.people.get(&c.key) {
                    if let Some(fields) = record.as_object_mut() {
                        fields.insert("person_id".into(), hex(&person.id).into());
                        let local_route = c.glaux_invite.as_deref() == Some(crate::PERSON_I2P);
                        active = person.i2p_only == local_route
                            && self.mailboxes.people.permits(&c.key, c.glaux_invite.is_some());
                        fields.insert("channel_active".into(), active.into());
                        fields.insert("person_i2p".into(), local_route.into());
                        // The comparison of the cards covers the address of the card, not
                        // one typed or pasted later. The owner's own check of the working
                        // contact counts too, until the person moves to another identity.
                        checked = active && (person.vouches_for(c.address) || c.checked && !person.moved);
                        fields.insert("checked".into(), checked.into());
                        if let Some(proof) = self.contact_proof(c) {
                            fields.insert("proof".into(), proof.name().into());
                        }
                    }
                }
                if let Some(fields) = record.as_object_mut() {
                    fields.insert("level".into(), self.trust(c, checked, active).into());
                    fields.insert("automatic".into(), self.answers_by_itself(&c.key).into());
                }
                if self.left_address(c) {
                    if let Some(fields) = record.as_object_mut() {
                        fields.insert("left_address".into(), Value::Bool(true));
                    }
                }
                if self.core.contact_from_request(&c.key) {
                    if let Some(fields) = record.as_object_mut() {
                        fields.insert("chat_only".into(), Value::Bool(true));
                        // ADR-071: only the link says that this address belongs to
                        // this key. The wallet does not pay to it by itself.
                        if c.address.is_some() && !checked && self.contact_proof(c).is_none() {
                            fields.insert("address_claimed".into(), Value::Bool(true));
                        }
                    }
                }
                Ok(record)
            })
            .collect::<Result<Vec<Value>, Fail>>()?;
        Ok(json!({ "contacts": list }))
    }

    pub(super) fn rpc_contacts_link(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let linked = p.0.get("linked").and_then(Value::as_bool).ok_or_else(|| bad_params("linked"))?;
        // Missing is not the same as an explicit review of an empty address.
        for field in ["nostr_address", "glaux_address"] {
            if !p.0.contains_key(field) {
                return Err(bad_params(field));
            }
        }
        self.core.contact_link(
            p.bytes("nostr")?,
            p.bytes("glaux")?,
            p.bytes_opt("nostr_address")?,
            p.bytes_opt("glaux_address")?,
            linked,
        )?;
        Ok(json!({ "linked": linked }))
    }

    // K199: the six words both wallets show when each has the
    // other's key and address right; and the owner's mark that
    // they were compared
    pub(super) fn rpc_contacts_code(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let key = p.bytes::<32>("key")?;
        Ok(json!({ "words": self.core.contact_code(&key)? }))
    }

    pub(super) fn rpc_contacts_compare(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let key = p.bytes::<32>("key")?;
        if let Some(expected) = p.bytes_opt::<32>("expected_address")? {
            if !self.core.contacts().iter().any(|c| c.key == key && c.address == Some(expected)) {
                return Err(CoreError::Refused("the contact details changed").into());
            }
        }
        self.start_contact_phrase(key)
    }

    pub(super) fn rpc_contacts_check(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let key = p.bytes::<32>("key")?;
        let on = match p.0.get("on") {
            Some(Value::Bool(on)) => *on,
            _ => return Err(bad_params("on")),
        };
        self.set_contact_checked(key, on)?;
        // The mark of the signed card is kept in the signed book: only the
        // password takes it off, and saying it is off here would be untrue.
        if !on && self.core.contacts().iter().find(|c| c.key == key).is_some_and(|c|
            self.mailboxes.people.get(&key).is_some_and(|person| person.active && person.vouches_for(c.address)))
        {
            return Err(CoreError::Refused("the mark belongs to the signed card").into());
        }
        Ok(json!({ "checked": on }))
    }

    pub(super) fn rpc_contacts_add_or_set(&mut self, method: &str, p: &Params<'_>) -> Result<Value, Fail> {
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

    pub(super) fn rpc_messages_send(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let to = p.bytes::<32>("key")?;
        let text = p.text("text")?.to_string();
        if fly_paycore_mailbox::reserved_invitation(&text) {
            return Err(CoreError::Refused("reserved conversation request").into());
        }
        if text.starts_with(contact_phrase::PREFIX) {
            return Err(CoreError::Refused("reserved contact comparison message").into());
        }
        let at = self.ports.local.unix();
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

    // Messages of an earlier conversation, from the owner's
    // contact book: kept and shown as from the archive, never sent
    pub(super) fn rpc_messages_archive(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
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

    pub(super) fn rpc_messages_clear(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let key = p.bytes::<32>("key")?;
        self.core.conversation_clear(key)?;
        Ok(json!({}))
    }

    pub(super) fn rpc_messages_list(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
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

    pub(super) fn rpc_messages_summary(&mut self) -> Result<Value, Fail> {
        let list: Vec<Value> = self
            .core
            .conversations()
            .into_iter()
            .map(|(key, count, at, _)| {
                json!({
                    "key": hex(&key), "count": count, "last_at": at,
                    "received_in_session": self.core.received_in_session(&key),
                    "revision": self.core.conversation_revision(&key),
                })
            })
            .collect();
        Ok(json!({ "conversations": list, "group_choices": self.core.group_choices() }))
    }

    pub(super) fn rpc_contacts_remove(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let key = p.bytes::<32>("key")?;
        let before = self.contact_keys();
        self.core.contact_remove(&key)?;
        self.invalidate_contact_phrase(&key);
        // Its open requests can no longer be answered; they must not hold
        // back a transfer file or a change of contacts.
        self.approvals.retain(|item| item.from != key);
        self.update_glaux_contacts();
        self.update_nostr_contacts(before);
        Ok(json!({}))
    }
}
