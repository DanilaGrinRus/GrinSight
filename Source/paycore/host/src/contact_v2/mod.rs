//! Typed contact protocol. The UI receives only signed records and public fields.
//! No raw signing operation, URL handler, relay lookup or automatic migration.
use crate::profile::{Network, Secrets};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

mod book;
mod card;
mod exchange;
mod movement;
mod present;
pub(crate) use present::Permit;
mod queue;
mod slot;
pub(super) use slot::{Access, Slot};
mod personal;
pub(crate) use personal::{marked, Mark};
pub(super) mod rpc;
#[cfg(test)]
pub(crate) mod tests;
mod vault;
pub use book::{Book, Evidence, Legacy, Person};
pub use card::{Audience, Card, Channels};
pub use exchange::{GlauxData, Introduction};
pub use movement::{Move, MoveOffer};
pub use queue::{Draft, Outbound};
pub use vault::transaction;
pub(crate) use vault::{check_active, prepare, Display, Keys, ACTIVE, SECOND, STAGING};

/// The name on a link made for one person, if it is one of this network. It
/// carries every key of its owner and lets the first who uses it in.
pub(crate) fn one_time(link: &str, network: Network) -> Option<String> {
    match Card::parse_invitation(link, network) {
        Ok((card, Some(_))) => Some(card.channels().name.clone()),
        _ => None,
    }
}

/// Public identity, channel key or address.
pub type Key = [u8; 32];
/// Errors contain no input bytes, passwords or channel addresses.
pub type Result<T> = std::result::Result<T, &'static str>;

fn net(network: Network) -> Result<u8> {
    match network {
        Network::Main => Ok(0),
        Network::Test => Ok(1),
        // the network of automated tests, in the program built for them alone
        #[cfg(feature = "test-chain")]
        Network::Automated => Ok(1),
        #[cfg(not(feature = "test-chain"))]
        Network::Automated => Err("unsupported contact network"),
    }
}

fn canonical_field(bytes: &Key) -> bool {
    let mut encoded = *bytes;
    let [.., high] = &mut encoded;
    *high &= 127;
    let mut limit = [255; 32];
    let [first, .., last] = &mut limit;
    *first = 237;
    *last = 127;
    encoded.iter().rev().cmp(limit.iter().rev()).is_lt()
}

fn key(bytes: &Key) -> Result<VerifyingKey> {
    let point = VerifyingKey::from_bytes(bytes).map_err(|_| "invalid public key")?;
    if point.is_weak() || !canonical_field(bytes) {
        return Err("weak public key");
    }
    Ok(point)
}

fn tagged(domain: &[u8], body: &[u8]) -> Vec<u8> {
    [domain, &[0], body].concat()
}

fn verify(id: &Key, domain: &[u8], body: &[u8], signature: &[u8]) -> Result<()> {
    let sig = Signature::from_slice(signature).map_err(|_| "signature length")?;
    key(id)?
        .verify_strict(&tagged(domain, body), &sig)
        .map_err(|_| "bad signature")
}

/// Ephemeral signing capability of the unlocked wallet. Never serialized.
pub struct Identity {
    signer: SigningKey,
    network: Network,
}

impl Identity {
    /// Restore the signing capability from a decrypted profile, never from UI input.
    pub fn from_profile(profile: &Secrets) -> Result<Self> {
        if !matches!(profile.seed.len(), 16 | 20 | 24 | 28 | 32) {
            return Err("profile unavailable");
        }
        let mut seed = Zeroizing::new([0u8; 32]);
        let mut info = b"ed25519\0".to_vec();
        info.push(net(profile.network)?);
        info.extend_from_slice(&profile.account.to_be_bytes());
        Hkdf::<Sha256>::new(Some(b"GrinSight/identity/v2"), &profile.seed)
            .expand(&info, seed.as_mut())
            .map_err(|_| "identity derivation")?;
        Ok(Self {
            signer: SigningKey::from_bytes(&seed),
            network: profile.network,
        })
    }

    /// Public identity derived from the seed, account number and network.
    pub fn id(&self) -> Key {
        self.signer.verifying_key().to_bytes()
    }

    fn sign(&self, domain: &[u8], body: &[u8]) -> [u8; 64] {
        self.signer.sign(&tagged(domain, body)).to_bytes()
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (field, rest) = self.0.split_at_checked(size).ok_or("short record")?;
        self.0 = rest;
        Ok(field)
    }
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| "wrong field size")
    }
    fn byte(&mut self) -> Result<u8> {
        let [value] = self.fixed()?;
        Ok(value)
    }
    fn text(&mut self) -> Result<String> {
        let len = usize::from(self.byte()?);
        std::str::from_utf8(self.take(len)?)
            .map(str::to_owned)
            .map_err(|_| "invalid UTF-8")
    }
    fn header(&mut self, magic: &[u8; 4], network: Network) -> Result<()> {
        if self.take(4)? != magic || self.byte()? != net(network)? {
            return Err("wrong record type or network");
        }
        Ok(())
    }
    fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err("trailing bytes")
        }
    }
}
