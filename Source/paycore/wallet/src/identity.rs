//! The wallet's identity on the transport, and the contact book.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    pub(crate) fn identity_set(&mut self, secret: &[u8; 32], imported: bool, replace: bool) -> Result<[u8; 32], CoreError> {
        let public = self.transport_public(secret)?;
        if self.st.identity.is_some() && !replace {
            return Err(CoreError::Refused("the wallet already has a transport identity"));
        }
        self.commit_plain(Event::IdentitySet {
            secret: state::Secret(secret.to_vec()),
            public: public.to_vec(),
            imported,
        })?;
        Ok(public)
    }

    /// Make a new transport identity: a random key that has nothing to do
    /// with the wallet seed. The seed cannot bring it back; its backup is
    /// [`Core::identity_secret`]. With `replace`, an existing identity is
    /// retired (its public key is remembered); without, it is an error to
    /// have one already. Refused while a delivered payment waits for its
    /// reply.
    pub fn identity_create(&mut self, replace: bool) -> Result<[u8; 32], CoreError> {
        let mut secret = Zeroizing::new([0u8; 32]);
        // a random 32-byte string is a valid key except with negligible odds
        for _ in 0..8 {
            getrandom::getrandom(secret.as_mut()).map_err(|_| CoreError::Rng)?;
            if self.transport_public(&secret).is_ok() {
                return self.identity_set(&secret, false, replace);
            }
        }
        Err(CoreError::Rng)
    }

    /// Take a transport identity the user brought (a backup, or one used in
    /// another wallet). Same rules as [`Core::identity_create`].
    pub fn identity_import(&mut self, secret: &[u8; 32], replace: bool) -> Result<[u8; 32], CoreError> {
        self.identity_set(secret, true, replace)
    }

    /// The transport identity, without its secret.
    pub fn identity(&self) -> Option<TransportIdentity> {
        let i = self.st.identity.as_ref()?;
        Some(TransportIdentity {
            public: <[u8; 32]>::try_from(i.public.as_slice()).ok()?,
            imported: i.imported,
            previous: i
                .previous
                .iter()
                .filter_map(|p| <[u8; 32]>::try_from(p.as_slice()).ok())
                .collect(),
        })
    }

    /// The secret of the transport identity: for the transport process, and
    /// for the user's backup. Whoever has it can read and send messages as
    /// this wallet; it moves no money.
    pub fn identity_secret(&self) -> Option<Zeroizing<[u8; 32]>> {
        let i = self.st.identity.as_ref()?;
        <[u8; 32]>::try_from(i.secret.0.as_slice()).ok().map(Zeroizing::new)
    }

    /// Key under which the transport keeps its own files. Follows the
    /// identity: a new identity cannot read what the old one stored.
    pub fn transport_store_key(&self) -> Option<Zeroizing<[u8; 32]>> {
        use sha2::{Digest, Sha256};
        let secret = self.identity_secret()?;
        let mut h = Sha256::new();
        h.update(b"GrinSight Fly transport store key v1");
        h.update(secret.as_ref());
        Some(Zeroizing::new(h.finalize().into()))
    }

    /// Add a Nostr contact or change its name and address.
    pub fn contact_set(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>) -> Result<(), CoreError> {
        if !self.transport_key_valid(&key) {
            return Err(CoreError::Refused("contact is not usable"));
        }
        self.write_contact(key, name, address, None, false)
    }

    /// Accepting a chat request cannot change an existing contact or grant payment privileges.
    pub fn contact_add_from_request(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>) -> Result<(), CoreError> {
        if !self.transport_key_valid(&key) || self.has_contact(&key) {
            return Err(CoreError::Refused("contact is not usable"));
        }
        self.write_contact(key, name, address, None, true)
    }

    /// Preserve the origin restriction in a contact book, independently of today's check mark.
    pub fn contact_from_request(&self, key: &[u8; 32]) -> bool {
        self.st.contacts.get(&state::hex(key)).is_some_and(|c| c.chat_only)
    }

    /// A chat-only introduction requires a separate comparison before automatic replies.
    pub fn contact_allows_auto_receive(&self, key: &[u8; 32]) -> bool {
        self.st.contacts.get(&state::hex(key)).is_some_and(|c| !c.chat_only || c.checked)
    }

    /// Save a Glaux invitation authenticated for this Ed25519 key by the transport.
    /// An invitation without a Slatepack address preserves the existing address on refresh.
    pub fn contact_set_glaux(
        &mut self,
        key: [u8; 32],
        name: &str,
        invite: &str,
        address: Option<[u8; 32]>,
    ) -> Result<(), CoreError> {
        if !usable_glaux_invite(invite) {
            return Err(CoreError::Refused("contact is not usable"));
        }
        let address = match address {
            Some(a) => Some(a),
            None => self.st.contacts.get(&state::hex(&key)).and_then(|c| c.address.as_deref())
                .map(<[u8; 32]>::try_from).transpose().map_err(|_| CoreError::Corrupt)?,
        };
        self.write_contact(key, name, address, Some(invite.to_owned()), false)
    }

    /// Edit an existing Glaux contact's local details, preserving the invitation.
    pub fn contact_edit_glaux(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>) -> Result<(), CoreError> {
        let contact = self.st.contacts.get(&state::hex(&key)).ok_or(CoreError::NotFound)?;
        let invite = contact.glaux_invite.clone().ok_or(CoreError::Refused("contact uses another transport"))?;
        self.write_contact(key, name, address, Some(invite), false)
    }

    fn write_contact(&mut self, key: [u8; 32], name: &str, address: Option<[u8; 32]>, glaux_invite: Option<String>, chat_only: bool) -> Result<(), CoreError> {
        if let Some(a) = &address {
            if ed25519_dalek::VerifyingKey::from_bytes(a).is_err() {
                return Err(CoreError::Refused("contact is not usable"));
            }
        }
        let address = address.map(|a| a.to_vec());
        let breaks_link = self.contact_linked_key(&key).is_some()
            && self.st.contacts.get(&state::hex(&key)).is_some_and(|c| c.address != address);
        let change = Event::ContactSet {
            key: key.to_vec(),
            name: name.to_string(),
            address,
            glaux_invite,
            chat_only,
        };
        if breaks_link {
            self.commit_sealed(change).map(|_| ())
        } else {
            self.commit_plain(change)
        }
    }

    /// The other transport explicitly grouped with this key, for the contact picker only.
    pub fn contact_linked_key(&self, key: &[u8; 32]) -> Option<[u8; 32]> {
        self.st.contact_links.iter().find_map(|pair| pair.other(key))
    }

    /// Group two independently authenticated routes without changing either one.
    /// Both optional addresses are the exact values the owner reviewed, including absence.
    pub fn contact_link(
        &mut self,
        nostr: [u8; 32],
        glaux: [u8; 32],
        nostr_address: Option<[u8; 32]>,
        glaux_address: Option<[u8; 32]>,
        linked: bool,
    ) -> Result<(), CoreError> {
        let pair = state::ContactPair { nostr, glaux };
        let (n, g) = self.st.contact_pair(pair)?;
        if n.address.as_deref() != nostr_address.as_ref().map(|a| a.as_slice())
            || g.address.as_deref() != glaux_address.as_ref().map(|a| a.as_slice())
        {
            return Err(CoreError::Refused("the contact details changed"));
        }
        if linked && self.st.contact_links.contains(&pair) {
            return Ok(());
        }
        // A rollback must not silently restore a link the owner removed.
        self.commit_sealed(Event::ContactLink { pair, linked }).map(|_| ())
    }

    /// Full digest of the two Nostr public keys and their Grin receive
    /// addresses, used to bind a contact comparison to saved details.
    /// The digest is public and does not record the owner's trust mark.
    pub fn contact_phrase_binding(&self, key: &[u8; 32]) -> Result<[u8; 32], CoreError> {
        use sha2::Digest;
        let own = self.st.identity.as_ref().ok_or(CoreError::Refused("the wallet has no transport identity"))?;
        let c = self.st.contacts.get(&state::hex(key)).ok_or(CoreError::NotFound)?;
        if c.glaux_invite.is_some() {
            return Err(CoreError::Refused("the contact check code requires a Nostr contact"));
        }
        let theirs = c.address.as_ref().ok_or(CoreError::Refused("the contact has no address to check"))?;
        let mine = self.receive_address()?;
        // each side: its message key, then its address; the two sides in
        // one order whoever computes, so that both get the same words
        let mut sides = [[own.public.as_slice(), mine.as_slice()].concat(), [c.key.as_slice(), theirs.as_slice()].concat()];
        sides.sort();
        let mut hash = sha2::Sha256::new();
        hash.update(b"GrinSight contact check v1");
        for side in &sides {
            hash.update(side);
        }
        Ok(hash.finalize().into())
    }

    /// K199: the six words agree when each wallet has the other's message
    /// key and address right. They come from public keys. The owner can
    /// compare them over a channel of their own before marking a contact.
    pub fn contact_code(&self, key: &[u8; 32]) -> Result<Vec<String>, CoreError> {
        let digest = self.contact_phrase_binding(key)?;
        // six words of eleven bits each, from the first 66 bits
        let mut bits = digest.iter().flat_map(|byte| (0..8u32).rev().map(move |bit| (byte >> bit) & 1));
        let mut words = Vec::with_capacity(CHECK_WORDS);
        for _ in 0..CHECK_WORDS {
            let mut index = 0usize;
            for _ in 0..11 {
                index = (index << 1) | usize::from(bits.next().ok_or(CoreError::Build)?);
            }
            words.push(grin_keychain::mnemonic::WORDS.get(index).ok_or(CoreError::Build)?.clone());
        }
        Ok(words)
    }

    /// K199: set or take off the owner's mark that the check code of a
    /// contact was compared and was the same. Durable. It is taken off by
    /// the wallet itself when the contact's address is changed.
    pub fn contact_check(&mut self, key: &[u8; 32], on: bool) -> Result<(), CoreError> {
        let now = self.st.contacts.get(&state::hex(key)).ok_or(CoreError::NotFound)?.checked;
        if now == on {
            return Ok(());
        }
        // 0.5.2B-ref: under the tail guard, so that an older copy of the journal
        // cannot bring an unchecked contact back as checked, or take the mark off.
        self.commit_sealed(Event::ContactChecked { key: key.to_vec(), on }).map(|_| ())
    }

    /// Remove a contact. Refused while a payment delivered to it waits for
    /// its reply.
    pub fn contact_remove(&mut self, key: &[u8; 32]) -> Result<(), CoreError> {
        let change = Event::ContactRemoved { key: key.to_vec() };
        if self.contact_linked_key(key).is_some() {
            self.commit_sealed(change)?;
        } else {
            self.commit_plain(change)?;
        }
        self.received_in_session.remove(key);
        Ok(())
    }

    /// Whether the transport key still belongs to a saved contact.
    pub fn has_contact(&self, key: &[u8; 32]) -> bool {
        self.st.contacts.contains_key(&state::hex(key))
    }

    /// The contacts, by name.
    pub fn contacts(&self) -> Vec<Contact> {
        let mut out: Vec<Contact> = self
            .st
            .contacts
            .values()
            .filter_map(|c| {
                Some(Contact {
                    key: <[u8; 32]>::try_from(c.key.as_slice()).ok()?,
                    name: c.name.clone(),
                    glaux_invite: c.glaux_invite.clone(),
                    address: match &c.address {
                        None => None,
                        Some(a) => Some(<[u8; 32]>::try_from(a.as_slice()).ok()?),
                    },
                    checked: c.checked,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.key.cmp(&b.key)));
        out
    }
}
