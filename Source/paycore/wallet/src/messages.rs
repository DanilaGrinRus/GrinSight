//! Messages and conversations, the receive address and Slatepack text.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Send a text message to a contact (K121): the text is sealed for the
    /// contact without the network and written to the journal with its
    /// envelope in one frame; the delivery round publishes it. Returns the
    /// message id. `at` is the sender's clock, for showing only.
    pub fn message_send(
        &mut self,
        to: [u8; 32],
        text: &str,
        at: u64,
        seal: &mut dyn FnMut(&str) -> Result<Envelope, String>,
    ) -> Result<[u8; 32], CoreError> {
        self.st.outbound_contact(&to, "not a contact")?;
        if text.is_empty() || text.len() > MAX_MESSAGE_LEN {
            return Err(CoreError::Refused("message is not usable"));
        }
        let waiting = self
            .st
            .conversations
            .0
            .get(&state::hex(&to))
            .map_or(0, |list| list.iter().filter(|m| m.waiting()).count());
        if waiting >= MAX_WAITING_MESSAGES {
            return Err(CoreError::Refused("too many messages are waiting for this contact"));
        }
        let wire = format!("{MESSAGE_PREFIX}{text}");
        let envelope = seal(&wire).map_err(|_| CoreError::Refused("the transport cannot seal now"))?;
        self.commit_plain(Event::MessageOut {
            id: envelope.event_id.to_vec(),
            to: to.to_vec(),
            at,
            text: text.to_string(),
            envelope: envelope.bytes,
            expires_at: envelope.expires_at,
        })?;
        Ok(envelope.event_id)
    }

    /// Keep a text message that came from a contact (K120). `text` is the
    /// message without [`MESSAGE_PREFIX`]. `Ok(false)`: it is kept already
    /// (the transport offered it again). Written before the transport may
    /// forget it.
    pub fn message_received(&mut self, from: [u8; 32], id: [u8; 32], text: &str, at: u64) -> Result<bool, CoreError> {
        match self.commit_plain(Event::MessageIn {
            id: id.to_vec(),
            from: from.to_vec(),
            at,
            text: text.to_string(),
        }) {
            Ok(()) => {
                let count = self.received_in_session.entry(from).or_default();
                *count = count.saturating_add(1);
                Ok(true)
            }
            Err(CoreError::Conflict) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 0.5.2: keep a message of an earlier conversation, brought back from the
    /// owner's contact book. `Ok(false)`: a message with this id is kept
    /// already. It is never sent and never counted as received now.
    pub fn message_archive(&mut self, with: [u8; 32], id: [u8; 32], out: bool, text: &str, at: u64) -> Result<bool, CoreError> {
        match self.commit_plain(Event::MessageArchived { with: with.to_vec(), id: id.to_vec(), out, at, text: text.to_string() }) {
            Ok(()) => Ok(true),
            Err(CoreError::Conflict) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 0.5.2: forget the conversation with a contact on this device. Messages
    /// still waiting for a relay go with it and are not sent.
    pub fn conversation_clear(&mut self, key: [u8; 32]) -> Result<(), CoreError> {
        self.commit_plain(Event::ConversationCleared { key: key.to_vec() })?;
        self.received_in_session.remove(&key);
        Ok(())
    }

    /// Outgoing messages whose envelope still waits for a relay.
    pub fn message_pending(&self) -> Vec<[u8; 32]> {
        self.st
            .conversations
            .0
            .values()
            .flatten()
            .filter(|m| m.out && m.state == 0 && m.envelope.is_some())
            .filter_map(|m| <[u8; 32]>::try_from(m.id.as_slice()).ok())
            .collect()
    }

    /// The stored envelope of an outgoing message, to publish byte for byte.
    pub fn message_envelope(&self, id: &[u8; 32]) -> Option<Envelope> {
        let (_, m) = self.st.conversations.find(id)?;
        Some(Envelope {
            event_id: *id,
            bytes: m.envelope.clone()?,
            expires_at: m.expires_at,
        })
    }

    /// A relay accepted the message (`accepted`), or its window closed.
    /// Written once; the envelope is dropped.
    pub fn message_note(&mut self, id: &[u8; 32], accepted: bool) -> Result<(), CoreError> {
        self.commit_plain(Event::MessageNote {
            id: id.to_vec(),
            what: if accepted { 1 } else { 2 },
        })
    }

    /// The conversation with a contact, oldest first.
    pub fn messages(&self, with: &[u8; 32]) -> Vec<Message> {
        self.st
            .conversations
            .0
            .get(&state::hex(with))
            .map(|list| {
                list.iter()
                    .filter_map(|m| {
                        Some(Message {
                            id: <[u8; 32]>::try_from(m.id.as_slice()).ok()?,
                            out: m.out,
                            at: m.at,
                            text: m.text.clone(),
                            state: match (m.out, m.state) {
                                (_, state::ARCHIVED) => MessageState::Archived,
                                (false, _) => MessageState::Received,
                                (true, 1) => MessageState::RelayAccepted,
                                (true, 2) => MessageState::Expired,
                                (true, _) => MessageState::Waiting,
                            },
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// For each contact with a conversation: how many messages and the newest one's time and direction.
    pub fn conversations(&self) -> Vec<([u8; 32], usize, u64, bool)> {
        self.st
            .conversations
            .0
            .iter()
            .filter_map(|(k, list)| {
                let key = <[u8; 32]>::try_from(self.st.contacts.get(k)?.key.as_slice()).ok()?;
                let last = list.last()?;
                Some((key, list.len(), last.at, last.out))
            })
            .collect()
    }

    /// Incoming messages committed since opening, regardless of history trimming.
    pub fn received_in_session(&self, contact: &[u8; 32]) -> u64 {
        self.received_in_session.get(contact).copied().unwrap_or_default()
    }

    /// The secret behind the receive address. Lives only for one call.
    pub(crate) fn address_secret(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, CoreError> {
        let sec = grin_wallet_libwallet::address::address_from_derivation_path(
            &self.keychain,
            &self.account_id(),
            0,
        )
        .map_err(|_| CoreError::Build)?;
        Ok(zeroize::Zeroizing::new(sec.0))
    }

    /// Secret key of the receive address, for the one process that runs the
    /// onion service of that address: Tor announces a service only with
    /// the key that names it. Whoever holds it can also read Slatepack text
    /// encrypted for the address and sign as the address in a payment
    /// proof; it cannot spend. The host passes it to that process and
    /// nowhere else.
    pub fn address_secret_for_onion(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, CoreError> {
        self.address_secret()
    }

    /// Slatepack text as slate JSON. Plain packs and packs encrypted for
    /// this wallet's address are read; anything else is refused. Signs
    /// nothing and writes nothing.
    pub fn slatepack_decode(&self, text: &str) -> Result<Vec<u8>, CoreError> {
        if text.len() > MAX_SLATEPACK_LEN.saturating_mul(2) {
            return Err(CoreError::BadSlate("too large"));
        }
        let secret = self.address_secret()?;
        let key = ed25519_dalek::SigningKey::from_bytes(&secret);
        slates::slatepack_decode(text, Some(&key))
    }

    /// Slate JSON as Slatepack text encrypted for `address`, naming this
    /// wallet's address as the sender.
    pub fn slatepack_encode_for(
        &self,
        slate: &[u8],
        address: [u8; 32],
    ) -> Result<String, CoreError> {
        slates::slatepack_encode(slate, Some(self.receive_address()?), Some(address))
    }

    /// Public key of the account's receive address (index 0), as used in
    /// Slatepack addresses and payment proofs.
    pub fn receive_address(&self) -> Result<[u8; 32], CoreError> {
        let sec = grin_wallet_libwallet::address::address_from_derivation_path(
            &self.keychain,
            &self.account_id(),
            0,
        )
        .map_err(|_| CoreError::Build)?;
        Ok(ed25519_dalek::SigningKey::from_bytes(&sec.0)
            .verifying_key()
            .to_bytes())
    }
}
