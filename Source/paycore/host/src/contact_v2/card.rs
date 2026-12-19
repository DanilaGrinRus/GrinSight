use super::*;
use qrcodegen::{QrCode, QrCodeEcc};
use std::collections::BTreeSet;
use unicode_normalization::is_nfc;
use url::Url;

const MAX: usize = 416;
const PREFIX: &str = "grinsight:contact?v=2&d=";
const DOMAIN: &[u8] = b"GrinSight/card/v2";

/// Board and personal issuances have different address-disclosure rules.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// Never includes an I2P address.
    Public,
    /// Owner is showing this to a particular person.
    Personal,
}

/// Public channels. They are claims until checked by the appropriate channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channels {
    /// Display name in NFC.
    pub name: String,
    /// X-only Nostr key.
    pub nostr: Key,
    /// Ordered, distinct WSS relay addresses.
    pub relays: Vec<String>,
    /// GlauxMail signing key.
    pub signing: Key,
    /// GlauxMail encryption recipient.
    pub encryption: Key,
    /// Raw bytes of the personal I2P destination hash.
    pub i2p: Option<Key>,
    /// Decoded Grin recipient of the wallet network.
    pub grin: Option<Key>,
}

/// A fully validated immutable card. Stored bytes remain exactly as signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub(super) network: Network,
    pub(super) identity: Key,
    pub(super) serial: u64,
    pub(super) channels: Channels,
    raw: Vec<u8>,
}

fn put_text(out: &mut Vec<u8>, value: &str) -> Result<()> {
    out.push(u8::try_from(value.len()).map_err(|_| "field too large")?);
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

impl Channels {
    fn validate(&self) -> Result<()> {
        let name = &self.name;
        if !(1..=64).contains(&name.len())
            || name.trim().is_empty()
            || !is_nfc(name)
            || name.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err("invalid contact name");
        }
        if !(1..=3).contains(&self.relays.len()) {
            return Err("invalid relay count");
        }
        let mut seen = BTreeSet::new();
        for relay in &self.relays {
            if relay.len() > 255
                || !relay.starts_with("wss://")
                || relay.contains(['\\', '#', '@'])
                || relay.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err("invalid relay");
            }
            let url = Url::parse(relay).map_err(|_| "invalid relay")?;
            if !url.has_host()
                || url.port() == Some(0)
                || !url.username().is_empty()
                || url.password().is_some()
                || !seen.insert(url.to_string())
            {
                return Err("invalid or repeated relay");
            }
        }
        if self.nostr == self.signing {
            return Err("ambiguous contact key");
        }
        let mut compressed = vec![2];
        compressed.extend_from_slice(&self.nostr);
        bip32::secp256k1::PublicKey::from_sec1_bytes(&compressed)
            .map_err(|_| "invalid Nostr key")?;
        key(&self.signing)?;
        let Some(&top) = self.encryption.last() else {
            return Err("missing encryption key");
        };
        if top >= 128
            || !canonical_field(&self.encryption)
            || x25519_dalek::x25519([42; 32], self.encryption) == [0; 32]
        {
            return Err("invalid encryption key");
        }
        if self.i2p == Some([0; 32]) {
            return Err("empty I2P address");
        }
        if let Some(grin) = self.grin {
            key(&grin)?;
        }
        Ok(())
    }
}

impl Identity {
    /// Sign only after durable reservation. Supply verified milliseconds, never the local clock.
    pub fn issue(
        &self,
        mut channels: Channels,
        audience: Audience,
        verified_ms: u64,
        previous: u64,
        reserve: impl FnOnce(u64) -> Result<()>,
    ) -> Result<Card> {
        if audience == Audience::Public {
            channels.i2p = None;
        }
        channels.validate()?;
        if verified_ms == 0 {
            return Err("verified time required");
        }
        let serial = verified_ms.max(previous.checked_add(1).ok_or("serial exhausted")?);
        let mut body = b"GSC\x02".to_vec();
        body.push(net(self.network)?);
        body.push(u8::from(channels.i2p.is_some()) | (u8::from(channels.grin.is_some()) << 1));
        body.extend_from_slice(&self.id());
        body.extend_from_slice(&serial.to_be_bytes());
        put_text(&mut body, &channels.name)?;
        body.extend_from_slice(&channels.nostr);
        body.push(u8::try_from(channels.relays.len()).map_err(|_| "relay count")?);
        for relay in &channels.relays {
            put_text(&mut body, relay)?;
        }
        body.extend_from_slice(&channels.signing);
        body.extend_from_slice(&channels.encryption);
        for field in [channels.i2p, channels.grin].into_iter().flatten() {
            body.extend_from_slice(&field);
        }
        if body.len() > 352 {
            return Err("shorten name or relay list");
        }
        reserve(serial)?;
        let sig = self.sign(DOMAIN, &body);
        body.extend_from_slice(&sig);
        Ok(Card {
            network: self.network,
            identity: self.id(),
            serial,
            channels,
            raw: body,
        })
    }
}

impl Card {
    /// Verify a binary record with the expected local network.
    pub fn decode(raw: &[u8], network: Network) -> Result<Self> {
        if raw.len() > MAX {
            return Err("card too large");
        }
        let (body, signature) = raw.split_last_chunk::<64>().ok_or("short signature")?;
        let mut r = Reader(body);
        r.header(b"GSC\x02", network)?;
        let flags = r.byte()?;
        if flags > 3 {
            return Err("unknown flag");
        }
        let identity = r.fixed()?;
        let serial = u64::from_be_bytes(r.fixed()?);
        if serial == 0 {
            return Err("invalid serial");
        }
        let name = r.text()?;
        let nostr = r.fixed()?;
        let count = r.byte()?;
        if !(1..=3).contains(&count) {
            return Err("invalid relay count");
        }
        let relays = (0..count).map(|_| r.text()).collect::<Result<Vec<_>>>()?;
        let channels = Channels {
            name,
            nostr,
            relays,
            signing: r.fixed()?,
            encryption: r.fixed()?,
            i2p: if flags & 1 != 0 {
                Some(r.fixed()?)
            } else {
                None
            },
            grin: if flags & 2 != 0 {
                Some(r.fixed()?)
            } else {
                None
            },
        };
        r.finish()?;
        verify(&identity, DOMAIN, body, signature)?;
        channels.validate()?;
        Ok(Self {
            network,
            identity,
            serial,
            channels,
            raw: raw.to_vec(),
        })
    }

    /// Strict preview only. Does not contact any service or alter the address book.
    pub fn parse(link: &str, network: Network) -> Result<Self> {
        Self::parse_invitation(link, network).map(|(card, _)| card)
    }

    /// The optional invitation is deliberately external to the signed record.
    /// Never retain the code in the address book or forward it inside GSQ.
    pub(super) fn parse_invitation(
        link: &str,
        network: Network,
    ) -> Result<(Self, Option<[u8; 16]>)> {
        if link.len() > 604 {
            return Err("contact link too large");
        }
        let (signed, code) = match link.split_once("&i=") {
            Some((signed, encoded)) if encoded.len() == 22 => {
                let raw = URL_SAFE_NO_PAD
                    .decode(encoded)
                    .map_err(|_| "invalid invitation")?;
                if URL_SAFE_NO_PAD.encode(&raw) != encoded {
                    return Err("noncanonical invitation");
                }
                let code = raw.try_into().map_err(|_| "invitation length")?;
                (signed, Some(code))
            }
            Some(_) => return Err("invitation length"),
            None => (link, None),
        };
        let encoded = signed.strip_prefix(PREFIX).ok_or("wrong contact link")?;
        if encoded.len() > 555 {
            return Err("card too large");
        }
        let raw = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "invalid base64url")?;
        if URL_SAFE_NO_PAD.encode(&raw) != encoded {
            return Err("noncanonical base64url");
        }
        Ok((Self::decode(&raw, network)?, code))
    }
    /// The exact signed encoding for a private request or reply.
    pub fn bytes(&self) -> &[u8] {
        &self.raw
    }
    /// Owner of these signed claims.
    pub fn id(&self) -> Key {
        self.identity
    }
    /// Monotonic issue number.
    pub fn serial(&self) -> u64 {
        self.serial
    }
    /// Validated, but not necessarily proven, channels.
    pub fn channels(&self) -> &Channels {
        &self.channels
    }
    /// Link for direct presentation.
    pub fn link(&self) -> String {
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(&self.raw))
    }
    /// Never republish a personal destination accidentally.
    pub fn board_link(&self) -> Result<String> {
        if self.channels.i2p.is_some() {
            return Err("personal address on public board");
        }
        Ok(self.link())
    }
    /// Full URI in byte mode. The viewer must add four white modules on every edge.
    pub fn qr(&self) -> Result<QrCode> {
        Ok(self.present(None)?.1)
    }

    pub(super) fn present(&self, invitation: Option<[u8; 16]>) -> Result<(String, QrCode)> {
        let mut link = self.link();
        if let Some(code) = invitation {
            link.push_str("&i=");
            link.push_str(&URL_SAFE_NO_PAD.encode(code));
        }
        let code =
            QrCode::encode_binary(link.as_bytes(), QrCodeEcc::Medium).map_err(|_| "QR capacity")?;
        if code.size() > 93 {
            return Err("QR too large");
        }
        Ok((link, code))
    }
}
