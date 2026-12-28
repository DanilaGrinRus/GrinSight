//! Reader-side checks on the standalone archive. No live core or journal required.
use super::*;
use crate::{
    usable_glaux_invite, PaymentProof, MAX_CONTACTS, MAX_CONTACT_NAME, MAX_MESSAGES_PER_CONTACT,
    MAX_MESSAGE_LEN, MAX_WAITING_MESSAGES,
};
use ed25519_dalek::VerifyingKey;
use grin_util::secp::{
    key::{PublicKey, SecretKey},
    Secp256k1,
};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

fn require(ok: bool) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(INVALID.into())
    }
}

fn decode(text: &str, bytes: &mut [u8]) -> Result<(), String> {
    require(
        text.len() == bytes.len().saturating_mul(2)
            && text
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
    )?;
    for (out, pair) in bytes.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        let s = std::str::from_utf8(pair).map_err(|_| INVALID)?;
        *out = u8::from_str_radix(s, 16).map_err(|_| INVALID)?;
    }
    Ok(())
}

pub(super) fn binary<const N: usize>(text: &str) -> Result<[u8; N], String> {
    let mut result = [0; N];
    decode(text, &mut result)?;
    Ok(result)
}

fn address(text: &str) -> Result<VerifyingKey, String> {
    // A weak key is refused where a payment would use it: one bad contact must
    // not keep the whole copy from being written or read.
    VerifyingKey::from_bytes(&binary::<32>(text)?).map_err(|_| INVALID.into())
}

fn identity(secp: &Secp256k1, identity: &Nostr) -> Result<(), String> {
    let mut secret = Zeroizing::new([0u8; 32]);
    decode(&identity.secret.0, secret.as_mut())?;
    let mut key = SecretKey::from_slice(secp, secret.as_ref()).map_err(|_| INVALID)?;
    let public = PublicKey::from_secret_key(secp, &key);
    key.0.zeroize();
    let compressed = public.map_err(|_| INVALID)?.serialize_vec(secp, true);
    require(compressed.get(1..) == Some(binary::<32>(&identity.public)?.as_slice()))
}

impl WalletSnapshot {
    /// Reject malformed or inconsistent records. This does not authenticate a chain tip.
    pub fn validate(&self) -> Result<(), String> {
        address(&self.address)?;
        require(fly_paycore_keys::automatic::AutomaticKeys::record_of(&self.automatic_blocks).is_some())?;
        let secp = Secp256k1::new();
        if let Some(id) = &self.nostr {
            identity(&secp, id)?;
        }
        require(self.contacts.len() <= MAX_CONTACTS)?;
        let mut contacts = BTreeMap::new();
        for c in &self.contacts {
            require(
                contacts.insert(c.key.as_str(), c).is_none()
                    && !self.nostr.as_ref().is_some_and(|id| id.public == c.key)
                    && !c.name.is_empty()
                    && c.name.len() <= MAX_CONTACT_NAME
                    && c.name.trim() == c.name
                    && !c.name.chars().any(char::is_control),
            )?;
            if let Some(value) = &c.address {
                address(value)?;
            }
            if let Some(invite) = &c.glaux_invite {
                require(
                    !c.checked
                        && !c.chat_only
                        && usable_glaux_invite(invite)
                        && !address(&c.key)?.is_weak(),
                )?;
            } else {
                let mut compressed = [2; 33];
                decode(&c.key, compressed.get_mut(1..).ok_or(INVALID)?)?;
                require(
                    PublicKey::from_slice(&secp, &compressed).is_ok()
                        && (!c.checked || (self.nostr.is_some() && c.address.is_some())),
                )?;
            }
        }
        let mut linked = BTreeSet::new();
        for link in &self.contact_links {
            let n = contacts.get(link.nostr.as_str()).ok_or(INVALID)?;
            let g = contacts.get(link.glaux.as_str()).ok_or(INVALID)?;
            require(
                n.glaux_invite.is_none()
                    && g.glaux_invite.is_some()
                    && (n.address.is_none() || g.address.is_none() || n.address == g.address)
                    && linked.insert(&link.nostr)
                    && linked.insert(&link.glaux),
            )?;
        }
        self.check_messages(&contacts)?;
        self.check_groups()?;
        self.check_payments()?;
        let mut found = BTreeSet::new();
        for output in &self.unrecorded {
            binary::<33>(&output.commit)?;
            require(found.insert(&output.commit))?;
        }
        require(self.spent_before.len() <= MAX_SPENT_COINS)?;
        let mut spent = BTreeSet::new();
        for coin in &self.spent_before {
            binary::<33>(&coin.commit)?;
            binary::<17>(&coin.key)?;
            require(spent.insert(&coin.commit))?;
        }
        let mut kept = BTreeSet::new();
        for key in &self.kept {
            binary::<33>(key)?;
            require(kept.insert(key))?;
        }
        Ok(())
    }

    fn check_messages(&self, contacts: &BTreeMap<&str, &Contact>) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        let mut counts = BTreeMap::new();
        for msg in &self.messages {
            let peer = contacts.get(msg.contact.as_str()).ok_or(INVALID)?;
            let waiting = msg.state == MessageState::Waiting;
            binary::<32>(&msg.id)?;
            require(
                ids.insert(&msg.id)
                    && !msg.text.is_empty()
                    && msg.text.len() <= MAX_MESSAGE_LEN
                    && (msg.state == MessageState::Archived
                        || msg.out != (msg.state == MessageState::Received))
                    && (!waiting || peer.glaux_invite.is_none()),
            )?;
            let count = counts.entry((&msg.contact, waiting)).or_insert(0usize);
            *count = count.saturating_add(1);
            require(
                *count
                    <= if waiting {
                        MAX_WAITING_MESSAGES
                    } else {
                        MAX_MESSAGES_PER_CONTACT
                    },
            )?;
        }
        Ok(())
    }

    fn check_groups(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        require(self.groups.len() <= 256)?;
        for g in &self.groups {
            binary::<32>(&g.owner)?;
            binary::<16>(&g.group)?;
            binary::<16>(&g.id)?;
            require(
                ids.insert((&g.owner, &g.group))
                    && g.name.chars().count() <= 40
                    && g.members.len() <= 12
                    && g.members.contains(&g.owner)
                    && g.told.len() <= 12,
            )?;
            for list in [&g.members, &g.told] {
                let mut keys = BTreeSet::new();
                for key in list {
                    binary::<32>(key)?;
                    require(keys.insert(key))?;
                }
            }
        }
        Ok(())
    }

    fn check_payments(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for p in &self.payments {
            binary::<16>(&p.slate_id)?;
            binary::<33>(&p.excess)?;
            if let Some(op) = &p.op {
                binary::<16>(op)?;
            }
            if let Some(contact) = &p.contact {
                // An old correspondent can have been removed from today's book.
                binary::<32>(contact)?;
            }
            if let Some(key) = &p.recipient {
                address(key)?;
            }
            require(
                ids.insert((p.incoming, p.op.as_ref().unwrap_or(&p.slate_id)))
                    && p.amount > 0
                    && p.incoming == p.op.is_none()
                    && p.incoming == p.output_bound.is_some()
                    && (!p.incoming || !p.historical)
                    && (!p.height_bound || p.output_bound != Some(true))
                    && (p.incoming || p.fee.is_some()),
            )?;
            if let Some(proof) = &p.proof {
                let local = if p.incoming {
                    &proof.receiver
                } else {
                    &proof.sender
                };
                require(*local == self.address && p.recipient.as_ref() == Some(&proof.receiver))?;
                let claim = PaymentProof {
                    amount: p.amount,
                    excess: binary::<33>(&p.excess)?.to_vec(),
                    sender_address: binary::<32>(&proof.sender)?.to_vec(),
                    receiver_address: binary::<32>(&proof.receiver)?.to_vec(),
                    signature: binary::<64>(&proof.signature)?.to_vec(),
                };
                // taken by the version that made the payment: one weak proof
                // must not keep the whole copy from being written or read
                require(claim.was_accepted())?;
            }
        }
        Ok(())
    }
}
