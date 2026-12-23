//! GSQ is carried only by an authenticated, encrypted Nostr event.
//! GSE is the inner data of the existing encrypted, deadline-bound GlauxMail frame.
use super::*;
use crate::glaux_transport::GlauxIdentity;

const REQUEST: u8 = 1;
const ACCEPT: u8 = 2;
const GLAUX: &[u8] = b"GrinSight/glaux/v2";

/// A verified introduction, including a correlation ID and both endpoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Introduction {
    authenticated: bool,
    kind: u8,
    id: [u8; 16],
    recipient: Key,
    sender: Card,
}

impl Introduction {
    pub(super) fn stored_request(encoded: &str, owner: &Identity) -> Result<Self> {
        let raw = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "damaged request")?;
        let mut reader = Reader(&raw);
        reader.header(b"GSQ\x02", owner.network)?;
        if reader.byte()? != REQUEST {
            return Err("not a request");
        }
        let id = reader.fixed()?;
        let source = reader.fixed()?;
        let recipient = reader.fixed()?;
        let length = usize::from(u16::from_be_bytes(reader.fixed()?));
        let sender = Card::decode(reader.take(length)?, owner.network)?;
        reader.finish()?;
        if source != owner.id() || sender.id() != source || recipient == source {
            return Err("wrong request owner");
        }
        Ok(Self {
            authenticated: false,
            kind: REQUEST,
            id,
            recipient,
            sender,
        })
    }
    /// Prepare an outgoing request for an explicitly selected card.
    pub fn request(sender: Card, recipient: &Card) -> Result<Self> {
        if recipient.id() == sender.id() || sender.network != recipient.network {
            return Err("invalid introduction recipient");
        }
        let mut id = [0; 16];
        getrandom::getrandom(&mut id).map_err(|_| "request entropy")?;
        Ok(Self {
            authenticated: false,
            kind: REQUEST,
            id,
            recipient: recipient.id(),
            sender,
        })
    }
    /// Called after explicit approval, never as a side effect of decoding a link.
    pub fn accept(&self, own: Card) -> Result<Self> {
        if self.kind != REQUEST || self.recipient != own.id() || own.network != self.sender.network
        {
            return Err("wrong introduction recipient");
        }
        Ok(Self {
            authenticated: false,
            kind: ACCEPT,
            id: self.id,
            recipient: self.sender.id(),
            sender: own,
        })
    }
    /// Exact plaintext for the inside of the Nostr private event.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = b"GSQ\x02".to_vec();
        out.push(net(self.sender.network)?);
        out.push(self.kind);
        out.extend_from_slice(&self.id);
        out.extend_from_slice(&self.sender.id());
        out.extend_from_slice(&self.recipient);
        let len = u16::try_from(self.sender.bytes().len()).map_err(|_| "card length")?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(self.sender.bytes());
        Ok(out)
    }
    /// Pass the verified inner event signer, never a key supplied by an outer wrapper.
    /// A response must be paired with its previously persisted request.
    pub fn received(
        raw: &[u8],
        owner: &Identity,
        verified_nostr: Key,
        pending: Option<&Self>,
    ) -> Result<Self> {
        let mut event = Self::envelope(raw, owner.network, verified_nostr)?;
        if event.recipient != owner.id() {
            return Err("wrong introduction address");
        }
        match (event.kind, pending) {
            (REQUEST, None) => {}
            (ACCEPT, Some(req))
                if req.kind == REQUEST
                    && req.id == event.id
                    && req.recipient == event.sender.id()
                    && req.sender.id() == event.recipient
                    && req.sender.network == owner.network => {}
            _ => return Err("unmatched introduction"),
        }
        event.authenticated = true;
        Ok(event)
    }
    pub(super) fn authenticated(&self) -> bool {
        self.authenticated
    }
    pub(crate) fn envelope(raw: &[u8], network: Network, verified_nostr: Key) -> Result<Self> {
        let mut r = Reader(raw);
        r.header(b"GSQ\x02", network)?;
        let kind = r.byte()?;
        let id = r.fixed()?;
        let source = r.fixed()?;
        let recipient = r.fixed()?;
        if !matches!(kind, REQUEST | ACCEPT) || source == recipient {
            return Err("wrong introduction address");
        }
        let len = usize::from(u16::from_be_bytes(r.fixed()?));
        let card = r.take(len)?;
        r.finish()?;
        let sender = Card::decode(card, network)?;
        if sender.id() != source || verified_nostr != sender.channels.nostr {
            return Err("wrong introduction signer");
        }
        Ok(Self {
            authenticated: false,
            kind,
            id,
            recipient,
            sender,
        })
    }
    /// Idempotency key, scoped to the two identities.
    pub fn request_id(&self) -> [u8; 16] {
        self.id
    }
    /// Sender with a proven Nostr channel when decoded by received().
    pub fn sender(&self) -> &Card {
        &self.sender
    }
    /// Destination public identity.
    pub fn recipient(&self) -> Key {
        self.recipient
    }
    /// True for a correlated acceptance.
    pub fn is_reply(&self) -> bool {
        self.kind == ACCEPT
    }
}

/// Signed GlauxMail data. Encrypt and deliver via the existing envelope only.
pub struct GlauxData;
impl GlauxData {
    /// Construct an inner message, binding both identities and the stable message ID.
    pub fn encode(
        profile: &Secrets,
        recipient: &Card,
        id: [u8; 16],
        payload: &[u8],
    ) -> Result<Vec<u8>> {
        let me = Identity::from_profile(profile)?;
        if me.network != recipient.network {
            return Err("wrong network");
        }
        let channel =
            GlauxIdentity::from_profile_root(&profile.root).map_err(|_| "GlauxMail unavailable")?;
        Self::seal(
            &channel,
            net(me.network)?,
            me.id(),
            recipient.id(),
            id,
            payload,
        )
    }

    pub(crate) fn seal(
        channel: &GlauxIdentity,
        network: u8,
        from: Key,
        to: Key,
        id: [u8; 16],
        payload: &[u8],
    ) -> Result<Vec<u8>> {
        if network > 1
            || from == to
            || payload.is_empty()
            || payload.len() > fly_paycore_bridge::MAX_INCOMING_TEXT.saturating_sub(153)
        {
            return Err("invalid GlauxMail payload or recipient");
        }
        let mut body = b"GSE\x02".to_vec();
        body.push(network);
        body.extend_from_slice(&from);
        body.extend_from_slice(&to);
        body.extend_from_slice(&id);
        body.extend_from_slice(
            &u32::try_from(payload.len())
                .map_err(|_| "payload length")?
                .to_be_bytes(),
        );
        body.extend_from_slice(payload);
        let signature = channel.sign_invite(&tagged(GLAUX, &body));
        body.extend_from_slice(&signature);
        Ok(body)
    }
    /// Verify after the outer envelope is authenticated and its channel resolved
    /// to an already accepted contact. Failure must never produce a receipt.
    pub fn open<'a>(
        raw: &'a [u8],
        owner: &Identity,
        accepted: &Card,
        outer_signer: Key,
    ) -> Result<([u8; 16], &'a [u8])> {
        if accepted.network != owner.network
            || accepted.id() == owner.id()
            || raw.len() > fly_paycore_bridge::MAX_INCOMING_TEXT
            || outer_signer != accepted.channels.signing
        {
            return Err("unrecognized channel");
        }
        Self::authenticate(
            raw,
            net(owner.network)?,
            accepted.id(),
            owner.id(),
            outer_signer,
        )
    }

    pub(crate) fn authenticate(
        raw: &[u8],
        network: u8,
        from: Key,
        to: Key,
        outer_signer: Key,
    ) -> Result<([u8; 16], &[u8])> {
        if from == to || raw.len() > fly_paycore_bridge::MAX_INCOMING_TEXT {
            return Err("unrecognized channel");
        }
        let network = match network {
            0 => Network::Main,
            1 => Network::Test,
            _ => return Err("unsupported network"),
        };
        let (body, sig) = raw
            .split_last_chunk::<64>()
            .ok_or("short GlauxMail signature")?;
        let mut r = Reader(body);
        r.header(b"GSE\x02", network)?;
        if r.fixed::<32>()? != from || r.fixed::<32>()? != to {
            return Err("wrong GlauxMail identity");
        }
        let id = r.fixed()?;
        let len = usize::try_from(u32::from_be_bytes(r.fixed()?)).map_err(|_| "payload length")?;
        let payload = r.take(len)?;
        r.finish()?;
        if payload.is_empty() {
            return Err("empty message");
        }
        verify(&outer_signer, GLAUX, body, sig)?;
        Ok((id, payload))
    }

    /// Recheck a message that was matched to its contact on admission. The
    /// contact may have moved since, so both identities are read from the
    /// signed body itself. Never use this for a new frame.
    pub(crate) fn admitted(raw: &[u8], outer_signer: Key) -> Result<&[u8]> {
        let mut r = Reader(raw);
        r.take(4)?;
        let network = r.byte()?;
        let from = r.fixed()?;
        let to = r.fixed()?;
        Self::authenticate(raw, network, from, to, outer_signer).map(|(_, payload)| payload)
    }
}
