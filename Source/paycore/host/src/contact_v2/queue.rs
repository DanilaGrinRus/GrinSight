use super::*;
use serde::{Deserialize, Serialize};

/// All changes are made to a candidate and published as a unit by the store.
pub struct Draft {
    pub(super) cards: present::Cards,
    pub(super) book: Book,
    pub(super) queue: Vec<Exchange>,
    pub(super) last_issue: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    peer: Key,
    id: [u8; 16],
    inbound: Option<String>,
    outbound: Option<String>,
    relay_key: Key,
    delivered: bool,
    rejected: bool,
    initiated: bool,
}

impl Draft {
    /// Working copy of the contact book. An error from the transaction discards all changes.
    pub fn book(&mut self) -> &mut Book {
        &mut self.book
    }

    /// Reserve the next issue before the transaction releases the signed card.
    pub fn issue(
        &mut self,
        identity: &Identity,
        channels: Channels,
        audience: Audience,
        verified_ms: u64,
    ) -> Result<Card> {
        if identity.id() != self.book.owner || identity.network != self.book.network {
            return Err("wrong identity");
        }
        identity.issue(channels, audience, verified_ms, self.last_issue, |serial| {
            self.last_issue = serial;
            Ok(())
        })
    }

    /// Queue an owner-approved introduction. Retry an unanswered request by its existing ID.
    pub fn request(&mut self, own: Card, peer: &Card) -> Result<[u8; 16]> {
        if own.id() != self.book.owner
            || own.network != self.book.network
            || peer.network != self.book.network
        {
            return Err("wrong sender");
        }
        if let Some(q) = self
            .queue
            .iter_mut()
            .find(|q| q.initiated && q.peer == peer.id() && q.inbound.is_none())
        {
            if q.relay_key != peer.channels.nostr {
                return Err("request destination changed");
            }
            q.check_disclosure(&own)?;
            q.delivered = false;
            return Ok(q.id);
        }
        let request = Introduction::request(own, peer)?;
        self.queue.push(Exchange {
            peer: peer.id(),
            id: request.request_id(),
            inbound: None,
            outbound: Some(URL_SAFE_NO_PAD.encode(request.encode()?)),
            relay_key: peer.channels.nostr,
            delivered: false,
            rejected: false,
            initiated: true,
        });
        Ok(request.request_id())
    }

    /// Called after owner approval for replies. Authentication precedes the
    /// replay check. Only a newly pending request returns true.
    pub fn receive(
        &mut self,
        owner: &Identity,
        raw: &[u8],
        signer: Key,
        legacy: &[Legacy],
    ) -> Result<bool> {
        self.receive_with_merge(owner, raw, signer, legacy, false)
    }

    pub(super) fn receive_with_merge(
        &mut self,
        owner: &Identity,
        raw: &[u8],
        signer: Key,
        legacy: &[Legacy],
        merge: bool,
    ) -> Result<bool> {
        if owner.id() != self.book.owner || owner.network != self.book.network {
            return Err("wrong recipient");
        }
        let mut r = Reader(raw);
        r.header(b"GSQ\x02", owner.network)?;
        let kind = r.byte()?;
        let id = r.fixed()?;
        let peer = r.fixed()?;
        let entry = self
            .queue
            .iter_mut()
            .find(|q| q.id == id && q.peer == peer && q.initiated == (kind == 2));
        let pending = match &entry {
            Some(q) if q.initiated => Some(Introduction::stored_request(
                q.outbound.as_deref().ok_or("missing request")?,
                owner,
            )?),
            _ => None,
        };
        let received = Introduction::received(raw, owner, signer, pending.as_ref())?;
        let wire = URL_SAFE_NO_PAD.encode(raw);
        if let Some(existing) = entry {
            if existing.relay_key != signer {
                return Err("wrong Nostr signer");
            }
            if let Some(known) = &existing.inbound {
                if known != &wire {
                    return Err("conflicting introduction");
                }
                return Ok(false);
            }
            if !received.is_reply() {
                return Err("missing received request");
            }
            self.book
                .accept(received.sender(), Evidence::Nostr(&received), legacy, merge)?;
            existing.inbound = Some(wire);
            existing.delivered = true;
            return Ok(false);
        }
        if received.is_reply() {
            return Err("unknown request");
        }
        self.queue.push(Exchange {
            peer,
            id,
            inbound: Some(wire),
            outbound: None,
            relay_key: signer,
            delivered: false,
            rejected: false,
            initiated: false,
        });
        Ok(true)
    }

    /// Reconstruct prompts after a restart. Dismissed and answered requests stay closed.
    pub fn pending(&self, owner: &Identity) -> Result<Vec<Introduction>> {
        self.queue
            .iter()
            .filter(|q| !q.initiated && !q.rejected && q.outbound.is_none())
            .map(|q| q.request(owner))
            .collect()
    }

    /// Persist the decision and signed reply together. None means silent rejection.
    pub fn decide(
        &mut self,
        owner: &Identity,
        peer: Key,
        id: [u8; 16],
        reply: Option<Card>,
        legacy: &[Legacy],
        merge: bool,
    ) -> Result<()> {
        if owner.id() != self.book.owner || owner.network != self.book.network {
            return Err("wrong recipient");
        }
        let q = self
            .queue
            .iter_mut()
            .find(|q| !q.initiated && q.peer == peer && q.id == id)
            .ok_or("unknown request")?;
        if q.rejected || q.outbound.is_some() {
            if let Some(approved) = &reply {
                q.check_disclosure(approved)?;
            }
            return if q.rejected == reply.is_none() {
                Ok(())
            } else {
                Err("decision already saved")
            };
        }
        let Some(own) = reply else {
            q.rejected = true;
            return Ok(());
        };
        let incoming = q.request(owner)?;
        let wire = URL_SAFE_NO_PAD.encode(incoming.accept(own)?.encode()?);
        self.book
            .accept(incoming.sender(), Evidence::Nostr(&incoming), legacy, merge)?;
        q.outbound = Some(wire);
        Ok(())
    }

    /// Only send messages obtained from an already committed transaction.
    pub fn outgoing(&self) -> Result<Vec<Outbound>> {
        let mut messages = Vec::new();
        for q in &self.queue {
            if q.delivered {
                continue;
            }
            if let Some(text) = &q.outbound {
                if self
                    .book
                    .lookup(q.peer)?
                    .is_some_and(|p| p.card.id() != q.peer || p.card.channels.nostr != q.relay_key)
                {
                    continue;
                }
                messages.push(Outbound {
                    peer: q.peer,
                    id: q.id,
                    nostr: q.relay_key,
                    bytes: URL_SAFE_NO_PAD.decode(text).map_err(|_| "damaged queue")?,
                });
            }
        }
        Ok(messages)
    }

    /// Called on authenticated delivery, never when simply reading the queue.
    pub fn delivered(&mut self, item: &Outbound) -> Result<()> {
        let wire = URL_SAFE_NO_PAD.encode(&item.bytes);
        let q = self
            .queue
            .iter_mut()
            .find(|q| {
                q.peer == item.peer
                    && q.id == item.id
                    && q.relay_key == item.nostr
                    && q.outbound.as_ref() == Some(&wire)
            })
            .ok_or("unknown delivery")?;
        q.delivered = true;
        Ok(())
    }
}

/// A persisted message for the encrypted Nostr transport.
pub struct Outbound {
    /// Remote identity.
    pub peer: Key,
    /// Correlation ID.
    pub id: [u8; 16],
    /// Recipient of the encrypted event.
    pub nostr: Key,
    /// Never publish this plaintext directly.
    pub bytes: Vec<u8>,
}

impl Exchange {
    // Retry the exact signed bytes only when they disclose the same fields
    // approved now. A fresh serial alone does not change the disclosure.
    fn check_disclosure(&self, approved: &Card) -> Result<()> {
        let raw = URL_SAFE_NO_PAD
            .decode(self.outbound.as_deref().ok_or("missing outgoing record")?)
            .map_err(|_| "outgoing record encoding")?;
        let record = Introduction::envelope(&raw, approved.network, approved.channels.nostr)?;
        if record.sender().id() != approved.id()
            || record.sender().channels() != approved.channels()
            || record.request_id() != self.id
            || record.recipient() != self.peer
            || record.is_reply() == self.initiated
        {
            return Err("pending introduction has different channels");
        }
        Ok(())
    }

    fn request(&self, owner: &Identity) -> Result<Introduction> {
        let raw = URL_SAFE_NO_PAD
            .decode(self.inbound.as_deref().ok_or("missing request")?)
            .map_err(|_| "damaged request")?;
        let req = Introduction::received(&raw, owner, self.relay_key, None)?;
        if req.request_id() != self.id || req.sender().id() != self.peer {
            return Err("request index");
        }
        Ok(req)
    }
}
