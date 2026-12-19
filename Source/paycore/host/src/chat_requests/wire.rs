//! The sender comes exclusively from the verified seal. The invitation code
//! never travels in clear in a request, even inside the encrypted letter.
use super::*;
use bech32::{FromBase32, ToBase32, Variant};
use sha2::{Digest, Sha256};

pub(super) const TTL: u64 = 7 * 86400;

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Packet {
    pub network: String,
    pub id: String,
    pub at: u64,
    pub accept: bool,
    pub name: String,
    pub address: String,
    pub text: String,
    pub tag: String,
    pub work: u32,
}

pub(super) fn random_id() -> Result<String, HostFail> {
    let mut id = [0; 16];
    getrandom::getrandom(&mut id).map_err(|_| bad_params("randomness"))?;
    Ok(hex::encode(id))
}

fn id_ok(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn clean(s: &str) -> bool {
    !s.contains("BEGINSLATEPACK.") && !s.chars().any(|c| c.is_control() || crate::board::never_drawn(c))
}

pub(super) fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= fly_paycore_wallet::MAX_CONTACT_NAME && clean(s)
}

fn hrp(net: Network) -> &'static str {
    if net == Network::Main {
        "grin"
    } else {
        "tgrin"
    }
}

pub(super) fn decode_address(net: Network, s: &str) -> Option<[u8; 32]> {
    let (prefix, data, variant) = bech32::decode(s).ok()?;
    if prefix != hrp(net) || variant != Variant::Bech32 {
        return None;
    }
    let raw: [u8; 32] = Vec::<u8>::from_base32(&data).ok()?.try_into().ok()?;
    let key = ed25519_dalek::VerifyingKey::from_bytes(&raw).ok()?;
    (!key.is_weak()).then_some(raw)
}

pub(super) fn encode_address(net: Network, raw: [u8; 32]) -> Result<String, HostFail> {
    bech32::encode(hrp(net), raw.to_base32(), Variant::Bech32).map_err(|_| bad_params("address"))
}

pub(super) fn peer_key(npub: &str) -> Result<Key, HostFail> {
    let key = npub_decode(npub).map_err(|_| bad_params("npub"))?;
    let mut compressed = [2u8; 33];
    compressed
        .get_mut(1..)
        .ok_or_else(|| bad_params("npub"))?
        .copy_from_slice(&key);
    grin_util::secp::key::PublicKey::from_slice(
        &grin_util::static_secp_instance().lock(),
        &compressed,
    )
    .map_err(|_| bad_params("npub"))?;
    Ok(key)
}

impl Packet {
    pub(super) fn v2(&self) -> bool {
        self.text.starts_with("GSQ2.") && self.text.chars().count() > 200
    }
    fn tag(&self, code: &str, from: Key, to: Key) -> String {
        if code.is_empty() {
            return String::new();
        }
        hex::encode(
            Sha256::new()
                .chain_update(b"GrinSight invitation v1")
                .chain_update(code)
                .chain_update(from)
                .chain_update(to)
                .chain_update(&self.id)
                .finalize(),
        )
    }

    fn challenge(&self, from: Key, to: Key) -> Result<Sha256, HostFail> {
        let mut unsigned = self.clone();
        unsigned.work = 0;
        let message = serde_json::to_vec(&unsigned).map_err(|_| bad_params("request"))?;
        Ok(Sha256::new()
            .chain_update(b"GrinSight request work v1")
            .chain_update(from)
            .chain_update(to)
            .chain_update(message))
    }

    fn valid_work(base: &Sha256, n: u32) -> bool {
        let digest = base.clone().chain_update(n.to_le_bytes()).finalize();
        matches!(digest.as_slice(),[0,b,..] if *b<16)
    }

    fn content_ok(&self, net: Network) -> bool {
        #[cfg(any(test,feature="contact-v2-preview"))]
        if self.v2() {
            return self.name == "GrinSight" && self.address.is_empty();
        }
        valid_name(&self.name)
            && self.text.chars().count() <= 200
            && clean(&self.text)
            && (self.address.is_empty() || decode_address(net, &self.address).is_some())
    }

    pub fn prepare(
        &mut self,
        net: Network,
        code: &str,
        from: Key,
        to: Key,
    ) -> Result<(), HostFail> {
        if !(code.is_empty() || id_ok(code)) || !self.content_ok(net) {
            return Err(bad_params("request"));
        }
        self.tag = self.tag(code, from, to);
        let challenge = self.challenge(from, to)?;
        self.work = (0..100_000)
            .find(|n| Self::valid_work(&challenge, *n))
            .ok_or_else(|| bad_params("work"))?;
        self.encode().map(|_| ())
    }

    pub fn encode(&self) -> Result<String, HostFail> {
        let body = serde_json::to_string(self).map_err(|_| bad_params("request"))?;
        let text = format!("{INVITATION_PREFIX}{body}");
        if !invitation_frame(&text) {
            return Err(bad_params("request"));
        }
        Ok(text)
    }

    pub fn read(text: &str, net: Network, now: u64) -> Option<Self> {
        if !invitation_frame(text) {
            return None;
        }
        let p: Self = serde_json::from_str(text.strip_prefix(INVITATION_PREFIX)?).ok()?;
        if p.network != net.name()
            || !id_ok(&p.id)
            || p.at > now.saturating_add(300)
            || p.at.saturating_add(TTL) <= now
        {
            return None;
        }
        #[cfg(any(test,feature="contact-v2-preview"))]
        if p.accept && p.v2() && p.work == 0 && p.name.is_empty() && p.address.is_empty() && p.tag.is_empty() {
            return Some(p);
        }
        if p.accept
            && !(p.work == 0
                && p.name.is_empty()
                && p.text.is_empty()
                && p.address.is_empty()
                && p.tag.is_empty())
        {
            return None;
        }
        Some(p)
    }

    pub(super) fn admits(&self, state: &Saved, net: Network, from: Key) -> Option<Admission> {
        if state.mode == Mode::Off
            || !Self::valid_work(&self.challenge(from, state.owner).ok()?, self.work)
            || !self.content_ok(net)
        {
            return None;
        }
        if state.mode == Mode::Any {
            return self.tag.is_empty().then_some(Admission::Open);
        }
        // An invalid packet never triggers a scan of the separate codes.
        let matches = |code: &str| id_ok(code) && self.tag == self.tag(code, from, state.owner);
        state
            .separate
            .iter()
            .position(|c| c.limit.remaining(c.used) != Some(0) && matches(&c.code))
            .map(Admission::Separate)
    }

    pub fn receipt(&self) -> Self {
        Self {
            network: self.network.clone(),
            id: self.id.clone(),
            at: self.at,
            accept: true,
            name: String::new(),
            address: String::new(),
            text: String::new(),
            tag: String::new(),
            work: 0,
        }
    }
}
