//! Encrypted Nostr backup of the owner's contact cards, recoverable from the seed.
//!
//! Two keys come from the seed through a hardened path that no output and
//! no account uses (`m/0x47534231'/0x424B5550'`, depth 2) and HKDF with a
//! label of its own: one signs the copy (its x-only key is the author of the
//! copy), one seals it with XChaCha20-Poly1305. A third piece is the `d` tag.
//! The raw child secret is never a key itself and never leaves this process.
//!
//! The sealed text has one fixed size, so that its length says nothing of
//! how many contacts there are: a version byte, a 24-byte nonce and the
//! sealed 32 KiB (length, JSON, zeros). The version, the network, the author
//! and the `d` tag are bound in as associated data.
//!
//! The signing key goes to the board process, as the keys of the board do:
//! it signs the copy there and nothing else; the sealing key stays here.
//! A copy is joined with the book, never put in its place: a contact removed
//! from the book stays in the copy, and a later look offers it again.
//! Fields and cards a later version adds are passed over, not refused.
use crate::profile::{hex, is_lower_hex, Network};
use base64::engine::general_purpose::{GeneralPurpose, PAD};
use base64::{alphabet, Engine as _};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use grin_util::secp::key::{PublicKey, SecretKey};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

/// The size of the sealed text, whatever the number of cards.
pub(crate) const PLAIN_SIZE: usize = 32 * 1024;
const VERSION: u8 = 1;
const LABEL: &[u8] = b"GrinSight contact book backup v1";
const AAD: &[u8] = b"grinsight-book-backup";
const HARDENED: u32 = 0x8000_0000;
/// The most characters of a name in a card.
const MAX_NAME: usize = 40;

/// The keys of the copy. Dropped, they are wiped.
pub(crate) struct Keys {
    pub(crate) sign: Zeroizing<[u8; 32]>,
    seal: Zeroizing<[u8; 32]>,
    /// x-only public key of `sign`: the author of the copy.
    pub(crate) author: [u8; 32],
    /// The `d` tag of the copy, 32 hex characters.
    pub(crate) d: String,
    network: u8,
}

/// One contact of the copy: name, transport key, grin address (hex).
/// Fields a later version adds are passed over, not refused.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Card {
    pub(crate) n: String,
    pub(crate) k: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) a: String,
}

/// What a copy holds: its number in the owner's sequence, when it was
/// written (by the writer's clock, shown to the owner) and the cards.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Plain {
    pub(crate) v: u8,
    pub(crate) seq: u64,
    pub(crate) at: u64,
    pub(crate) cards: Vec<Card>,
}

fn network_byte(network: Network) -> u8 {
    u8::from(network != Network::Main)
}

fn source(seed: &[u8], network: Network) -> Option<(ExtKeychain, Hkdf<Sha256>)> {
    let keychain = ExtKeychain::from_seed(seed, network != Network::Main).ok()?;
    let id = ExtKeychain::derive_key_id(2, HARDENED | 0x4753_4231, HARDENED | 0x424B_5550, 0, 0);
    let mut child = keychain.derive_key(0, &id, SwitchCommitmentType::None).ok()?;
    let ikm = Zeroizing::new(child.0);
    child.0.zeroize();
    let hk = Hkdf::<Sha256>::new(Some(LABEL), ikm.as_ref());
    Some((keychain, hk))
}

/// The key a wallet signs its published contact with, always the same: the
/// words bring it back, and a contact published anew replaces the former one.
pub(crate) fn contact_secret(seed: &[u8], network: Network) -> Option<Zeroizing<[u8; 32]>> {
    fly_paycore_wallet::on_a_stack_of_its_own(|| contact_secret_here(seed, network)).flatten()
}

fn contact_secret_here(seed: &[u8], network: Network) -> Option<Zeroizing<[u8; 32]>> {
    let (keychain, hk) = source(seed, network)?;
    (0u8..8).find_map(|round| {
        let mut key = Zeroizing::new([0u8; 32]);
        hk.expand_multi_info(&[b"published contact".as_slice(), &[network_byte(network)], &[round]], key.as_mut()).ok()?;
        let mut valid = SecretKey::from_slice(keychain.secp(), key.as_ref()).ok()?;
        valid.0.zeroize();
        Some(key)
    })
}

/// The keys of the copy for this seed and network.
pub(crate) fn derive(seed: &[u8], network: Network) -> Option<Keys> {
    fly_paycore_wallet::on_a_stack_of_its_own(|| derive_here(seed, network)).flatten()
}

fn derive_here(seed: &[u8], network: Network) -> Option<Keys> {
    let (keychain, hk) = source(seed, network)?;
    let network = network_byte(network);
    let secp = keychain.secp();
    for round in 0u8..8 {
        let mut okm = Zeroizing::new([0u8; 80]);
        hk.expand_multi_info(&[b"keys".as_slice(), &[network], &[round]], okm.as_mut()).ok()?;
        let mut sign = Zeroizing::new([0u8; 32]);
        let mut seal = Zeroizing::new([0u8; 32]);
        sign.copy_from_slice(okm.get(..32)?);
        seal.copy_from_slice(okm.get(32..64)?);
        let Ok(secret) = SecretKey::from_slice(secp, sign.as_ref()) else { continue };
        let public = PublicKey::from_secret_key(secp, &secret).ok()?.serialize_vec(secp, true);
        let author = <[u8; 32]>::try_from(public.get(1..33)?).ok()?;
        let d = hex(okm.get(64..80)?);
        return Some(Keys { sign, seal, author, d, network });
    }
    None
}

fn aad(keys: &Keys) -> Vec<u8> {
    let mut aad = AAD.to_vec();
    aad.push(VERSION);
    aad.push(keys.network);
    aad.extend_from_slice(&keys.author);
    aad.extend_from_slice(keys.d.as_bytes());
    aad
}

/// The content of the copy: base64 of version, nonce and the sealed text.
/// `None` when the cards do not fit the fixed size.
pub(crate) fn seal(keys: &Keys, plain: &Plain) -> Option<String> {
    let json = Zeroizing::new(serde_json::to_vec(plain).ok()?);
    seal_text(keys, &json)
}

fn seal_text(keys: &Keys, json: &[u8]) -> Option<String> {
    let length = u32::try_from(json.len()).ok()?;
    if json.len().checked_add(4)? > PLAIN_SIZE {
        return None;
    }
    let mut text = Zeroizing::new(vec![0u8; PLAIN_SIZE]);
    text.get_mut(..4)?.copy_from_slice(&length.to_le_bytes());
    text.get_mut(4..json.len().checked_add(4)?)?.copy_from_slice(json);
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut nonce).ok()?;
    let cipher = XChaCha20Poly1305::new_from_slice(keys.seal.as_ref()).ok()?;
    let aad = aad(keys);
    let sealed = cipher.encrypt((&nonce).into(), Payload { msg: text.as_ref(), aad: &aad }).ok()?;
    let mut out = Vec::with_capacity(sealed.len().saturating_add(25));
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Some(base64_encode(&out))
}

/// The cards of a copy, if it is ours, whole and well formed.
pub(crate) fn open(keys: &Keys, content: &str) -> Option<Plain> {
    let raw = base64_decode(content)?;
    // one spelling only: a copy that is not written as we write it is not ours
    if base64_encode(&raw) != content {
        return None;
    }
    let (&version, rest) = raw.split_first()?;
    if version != VERSION || rest.len() != PLAIN_SIZE.checked_add(40)? {
        return None;
    }
    let (nonce, sealed) = rest.split_first_chunk::<24>()?;
    let cipher = XChaCha20Poly1305::new_from_slice(keys.seal.as_ref()).ok()?;
    let aad = aad(keys);
    let text = Zeroizing::new(cipher.decrypt(nonce.into(), Payload { msg: sealed, aad: &aad }).ok()?);
    let length = usize::try_from(u32::from_le_bytes(text.get(..4)?.try_into().ok()?)).ok()?;
    let json = text.get(4..length.checked_add(4)?)?;
    let mut plain: Plain = serde_json::from_slice(json).ok()?;
    // a card this build does not take is left out, not the whole copy
    plain.cards.retain(valid_card);
    (plain.v == VERSION).then_some(plain)
}

/// A card of the copy: a short printable name, a key, an address or none.
pub(crate) fn valid_card(card: &Card) -> bool {
    let name = card.n.trim();
    !name.is_empty() && name.chars().count() <= MAX_NAME && !name.chars().any(char::is_control)
        && is_lower_hex(&card.k, 64) && (card.a.is_empty() || is_lower_hex(&card.a, 64))
}

/// The local cards with those only the remote copy has: what is written
/// back, so that a fresh book never takes away what the copy holds. The
/// local name and address win for a key both have. The second number is
/// how many came from the copy.
pub(crate) fn merge(local: &[Card], remote: &[Card]) -> (Vec<Card>, usize) {
    let mut all: Vec<Card> = local.iter().filter(|card| valid_card(card)).cloned().collect();
    let mut added = 0usize;
    for card in remote.iter().filter(|card| valid_card(card)) {
        if !all.iter().any(|known| known.k == card.k) {
            all.push(card.clone());
            added = added.saturating_add(1);
        }
    }
    all.sort_by(|a, b| a.k.cmp(&b.k));
    (all, added)
}

// Keep the original padded codec. Only open() accepts backups, and it
// rejects noncanonical trailing bits by checking the exact encoding.
const COPY_CODEC: GeneralPurpose =
    GeneralPurpose::new(&alphabet::STANDARD, PAD.with_decode_allow_trailing_bits(true));

fn base64_encode(bytes: &[u8]) -> String {
    COPY_CODEC.encode(bytes)
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    COPY_CODEC.decode(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(byte: u8) -> Vec<u8> { vec![byte; 32] }

    fn card(name: &str, key: u8) -> Card {
        Card { n: name.into(), k: format!("{key:02x}").repeat(32), a: String::new() }
    }

    #[test]
    fn the_same_words_give_the_same_copy_keys_and_other_words_do_not() -> Result<(), String> {
        let a = derive(&seed(7), Network::Main).ok_or("derive")?;
        let again = derive(&seed(7), Network::Main).ok_or("derive")?;
        let other = derive(&seed(8), Network::Main).ok_or("derive")?;
        let test = derive(&seed(7), Network::Test).ok_or("derive")?;
        assert_eq!((a.author, &a.d), (again.author, &again.d));
        assert_ne!(a.author, other.author);
        assert_ne!(a.author, test.author);
        assert_eq!(a.d.len(), 32);
        assert_ne!(a.sign.as_ref(), a.seal.as_ref());
        Ok(())
    }

    #[test]
    fn the_copy_key_is_not_a_key_of_money() -> Result<(), String> {
        let id = ExtKeychain::derive_key_id(2, HARDENED | 0x4753_4231, HARDENED | 0x424B_5550, 0, 0);
        assert!(fly_paycore_keys::path::classify(&id).is_none());
        Ok(())
    }

    #[test]
    fn a_copy_opens_with_its_keys_only_and_has_one_size() -> Result<(), String> {
        let keys = derive(&seed(1), Network::Main).ok_or("derive")?;
        let other = derive(&seed(2), Network::Main).ok_or("derive")?;
        let small = Plain { v: 1, seq: 3, at: 1_700_000_000, cards: vec![card("Anna", 1)] };
        let large = Plain { v: 1, seq: 4, at: 1_700_000_000, cards: (0..100).map(|i| card("Somebody with a name", i)).collect() };
        let a = seal(&keys, &small).ok_or("seal")?;
        let b = seal(&keys, &large).ok_or("seal")?;
        assert_eq!(a.len(), b.len());
        assert!(a.len() < 48_000);
        assert_eq!(open(&keys, &a), Some(small));
        assert_eq!(open(&keys, &b), Some(large));
        assert_eq!(open(&other, &a), None);
        // a changed byte, a cut copy, another version
        let mut raw = base64_decode(&a).ok_or("b64")?;
        if let Some(byte) = raw.get_mut(40) { *byte ^= 1; }
        assert_eq!(open(&keys, &base64_encode(&raw)), None);
        assert_eq!(open(&keys, a.get(..a.len().saturating_sub(8)).ok_or("cut")?), None);
        let mut versioned = base64_decode(&a).ok_or("b64")?;
        if let Some(byte) = versioned.first_mut() { *byte = 2; }
        assert_eq!(open(&keys, &base64_encode(&versioned)), None);
        Ok(())
    }

    #[test]
    fn a_later_copy_opens_and_a_bad_card_is_left_out_not_the_copy() -> Result<(), String> {
        let keys = derive(&seed(5), Network::Main).ok_or("derive")?;
        let good = card("Anna", 1).k;
        let json = format!(r#"{{"v":1,"seq":9,"at":5,"new":true,"cards":[{{"n":"Anna","k":"{good}","x":1}},{{"n":"","k":"{good}"}},{{"n":"Bad","k":"zz"}}]}}"#);
        let copy = seal_text(&keys, json.as_bytes()).ok_or("seal")?;
        let plain = open(&keys, &copy).ok_or("open")?;
        assert_eq!((plain.seq, plain.cards.len()), (9, 1));
        assert_eq!(plain.cards.first().map(|c| c.n.as_str()), Some("Anna"));
        Ok(())
    }

    #[test]
    fn too_many_cards_are_refused_not_cut() -> Result<(), String> {
        let keys = derive(&seed(3), Network::Main).ok_or("derive")?;
        let cards = (0..400u32).map(|i| Card { n: format!("Contact number {i}"), k: format!("{i:064x}"), a: format!("{i:064x}") }).collect();
        assert!(seal(&keys, &Plain { v: 1, seq: 1, at: 0, cards }).is_none());
        Ok(())
    }

    #[test]
    fn a_fresh_book_never_takes_away_what_the_copy_holds() {
        let local = vec![Card { n: "Anna K.".into(), ..card("Anna", 1) }, card("Boris", 2)];
        let remote = vec![card("Anna", 1), card("Vera", 3), Card { n: "\u{7}bad".into(), ..card("x", 4) }];
        let (all, added) = merge(&local, &remote);
        assert_eq!(added, 1);
        assert_eq!(all.len(), 3);
        assert!(all.iter().any(|c| c.n == "Anna K."));
        assert!(all.iter().any(|c| c.n == "Vera"));
        let (empty_first, added) = merge(&[], &remote);
        assert_eq!((empty_first.len(), added), (2, 2));
    }

    #[test]
    fn base64_round_trips_and_refuses_junk() {
        for len in 0..10usize {
            let data: Vec<u8> = (0..len).map(|i| u8::try_from(i).unwrap_or(0).wrapping_mul(37)).collect();
            assert_eq!(base64_decode(&base64_encode(&data)), Some(data));
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(&[0xfb, 0xff]), "+/8=");
        assert_eq!(base64_decode("+/8"), None);
        assert_eq!(base64_decode("TWFu===="), None);
        assert_eq!(base64_decode("TWE="), Some(b"Ma".to_vec()));
        assert_eq!(base64_decode("TW=E"), None);
        assert_eq!(base64_decode("TWF"), None);
        assert_eq!(base64_decode("T!Fu"), None);
        // bits under the padding are not zero: decodes, but is not the one spelling
        let loose = "TWF=";
        assert!(base64_decode(loose).is_some_and(|raw| base64_encode(&raw) != loose));
    }
}
