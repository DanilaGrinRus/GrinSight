//! Public contact cards. Opening one only fills an editor.
//!
//! 0.5.0: a card is passed as the app's own text `grinsight:contact?…` - as
//! text, a file of the wallet's folder or a QR code - without the website.
//! Links of the website made by older versions are still read.

use fly_safe_display::{address, foreign_line, key_of_address};
use url::form_urlencoded;

pub(crate) const WEB: &str = "https://danilagrinrus.github.io/GrinSight/c/#";
pub(crate) const APP: &str = "grinsight:contact?";
const ANDROID_AUTHORITY: &str = "grinsight://contact?";
const NAME_MAX: usize = 40;
// Local aliases have a byte limit in the wallet journal. Public links keep
// their own, shorter character limit, including those opened by Android.
const ALIAS_BYTES: usize = 64;
enum Purpose { Public, Book }
pub(crate) const LINK_MAX: usize = 1024;
const PASTE_MAX: usize = 16 * 1024;
const BECH32_CHARS: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

#[cfg_attr(test, derive(Debug))]
#[derive(PartialEq, Eq)]
pub(crate) struct Card {
    pub name: Option<String>,
    pub invite: Option<String>,
    pub key: String,
    pub address: Option<String>,
}

impl Card {
    pub(crate) fn public_key(&self) -> Option<[u8; 32]> {
        nostr_public_key(&self.key).map(|(_, key)| key)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Invalid,
    OtherNetwork,
}

/// 0.5.0: the card as the app's own text, the same fields as the website's
/// links of 0.4.9.
pub(crate) fn card_text(name: &str, key: &str, grin: &str, testnet: bool) -> Option<String> {
    Some(format!("{APP}{}", fields(name, key, grin, testnet, Purpose::Public)?))
}

pub(crate) fn book_card_text(name: &str, key: &str, grin: &str, testnet: bool) -> Option<String> {
    Some(format!("{APP}{}", fields(name, key, grin, testnet, Purpose::Book)?))
}

pub(crate) fn book_card(text: &str, testnet: bool) -> Result<Card, Error> {
    match text.strip_prefix(APP) {
        Some(query) => link(query, testnet, Purpose::Book),
        None => paste(text, testnet),
    }
}

/// The website's link of 0.4.9, for the tests that a pasted one is read.
#[cfg(test)]
pub(crate) fn web_link(name: &str, key: &str, grin: &str, testnet: bool) -> Option<String> {
    Some(format!("{WEB}{}", fields(name, key, grin, testnet, Purpose::Public)?))
}

fn fields(name: &str, key: &str, grin: &str, testnet: bool, purpose: Purpose) -> Option<String> {
    let name = card_name(name, purpose).ok()?;
    let (key, _) = nostr_public_key(key)?;
    let mut fields = form_urlencoded::Serializer::new(String::new());
    fields.append_pair("v", "1").append_pair("n", &name).append_pair("k", &key);
    if !grin.is_empty() {
        fields.append_pair("a", &wallet_address(grin, testnet).ok()?);
    }
    let text = fields.finish();
    (APP.len().saturating_add(text.len()) <= LINK_MAX).then_some(text)
}

pub(crate) fn app_link(text: &str, testnet: bool) -> Result<Card, Error> {
    let query = text.strip_prefix(APP).or_else(|| text.strip_prefix(ANDROID_AUTHORITY)).ok_or(Error::Invalid)?;
    link(query, testnet, Purpose::Public)
}

pub(crate) fn paste(text: &str, testnet: bool) -> Result<Card, Error> {
    if text.len() > PASTE_MAX {
        return Err(Error::Invalid);
    }
    let text = text.trim();
    if text.starts_with("grinsight:") {
        return app_link(text, testnet);
    }
    if let Some(query) = text.strip_prefix(WEB) {
        return link(query, testnet, Purpose::Public);
    }
    let mut key = None;
    let mut grin = None;
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()) {
        // Prefix checks also count invalid candidates. A second broken
        // address must not silently turn an ambiguous paste into a card.
        let lower = word.to_ascii_lowercase();
        if lower.starts_with("npub1") {
            if key.is_some() {
                return Err(Error::Invalid);
            }
            key = Some(nostr_public_key(word).ok_or(Error::Invalid)?.0);
        }
        if lower.starts_with("grin1") || lower.starts_with("tgrin1") {
            if grin.is_some() {
                return Err(Error::Invalid);
            }
            grin = Some(wallet_address(word, testnet)?);
        }
    }
    Ok(Card { invite: None, name: None, key: key.ok_or(Error::Invalid)?, address: grin })
}

fn link(query: &str, testnet: bool, purpose: Purpose) -> Result<Card, Error> {
    if query.len() > LINK_MAX || !query.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'#') {
        return Err(Error::Invalid);
    }
    let (mut version, mut name, mut key, mut grin) = (None, None, None, None);
    let mut invite = None;
    for pair in query.split('&') {
        let (field, value) = pair.split_once('=').ok_or(Error::Invalid)?;
        let slot = match field {
            "v" => &mut version,
            "n" => &mut name,
            "k" => &mut key,
            "a" => &mut grin,
            "invite" if matches!(purpose, Purpose::Public)
                && value.len() == 32
                && value.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')) => &mut invite,
            _ => return Err(Error::Invalid),
        };
        if slot.is_some() {
            return Err(Error::Invalid);
        }
        *slot = Some(decode(value)?);
    }
    if version.as_deref() != Some("1") {
        return Err(Error::Invalid);
    }
    Ok(Card {
        invite,
        name: Some(card_name(name.as_deref().ok_or(Error::Invalid)?, purpose)?),
        key: key.as_deref().and_then(nostr_public_key).ok_or(Error::Invalid)?.0,
        address: grin.as_deref().map(|address| wallet_address(address, testnet)).transpose()?,
    })
}

fn decode(encoded: &str) -> Result<String, Error> {
    let mut output = Vec::with_capacity(encoded.len());
    let mut input = encoded.bytes();
    while let Some(byte) = input.next() {
        output.push(match byte {
            b'+' => b' ',
            b'%' => {
                let hex_digit = |b| char::from(b).to_digit(16).and_then(|value| u8::try_from(value).ok());
                let hi = input.next().and_then(hex_digit).ok_or(Error::Invalid)?;
                let lo = input.next().and_then(hex_digit).ok_or(Error::Invalid)?;
                (hi << 4) | lo
            }
            _ => byte,
        });
    }
    String::from_utf8(output).map_err(|_| Error::Invalid)
}

fn card_name(input: &str, purpose: Purpose) -> Result<String, Error> {
    let limit = match purpose {
        Purpose::Public => NAME_MAX,
        Purpose::Book if input.len() <= ALIAS_BYTES => ALIAS_BYTES,
        Purpose::Book => return Err(Error::Invalid),
    };
    if input.chars().count() > limit || input.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(Error::Invalid);
    }
    let name = foreign_line(input, limit).text;
    if name.is_empty() { Err(Error::Invalid) } else { Ok(name) }
}

fn wallet_address(input: &str, testnet: bool) -> Result<String, Error> {
    let grin = address(input).map_err(|_| Error::Invalid)?;
    key_of_address(&grin).ok_or(Error::Invalid)?;
    if grin.testnet != testnet {
        return Err(Error::OtherNetwork);
    }
    Ok(grin.full)
}

/// Decode the original Bech32 checksum and 32-byte payload used by NIP-19.
pub(crate) fn nostr_public_key(input: &str) -> Option<(String, [u8; 32])> {
    const PREFIX: &str = "npub";
    const PAYLOAD_GROUPS: usize = 52;
    const LENGTH: usize = 63;
    if input.len() != LENGTH || !input.is_ascii() {
        return None;
    }
    let lower = input.to_ascii_lowercase();
    if lower != input && input.to_ascii_uppercase() != input {
        return None;
    }
    let (_, data) = lower.split_once('1').filter(|(prefix, _)| *prefix == PREFIX)?;
    let groups = data.bytes().map(|ch| {
        BECH32_CHARS.iter().position(|value| *value == ch).and_then(|value| u8::try_from(value).ok())
    }).collect::<Option<Vec<_>>>()?;
    let expanded_prefix = PREFIX.bytes().map(|b| b >> 5)
        .chain(std::iter::once(0)).chain(PREFIX.bytes().map(|b| b & 31));
    if expanded_prefix.chain(groups.iter().copied()).fold(1, checksum_step) != 1 {
        return None;
    }

    let mut key = [0u8; 32];
    let mut out = key.iter_mut();
    let (mut bits, mut buffer) = (0u32, 0u32);
    for group in groups.into_iter().take(PAYLOAD_GROUPS) {
        bits = bits.saturating_add(5);
        buffer = (buffer << 5) | u32::from(group);
        if bits >= 8 {
            bits = bits.saturating_sub(8);
            *out.next()? = u8::try_from(buffer >> bits).ok()?;
            buffer &= (1u32 << bits).wrapping_sub(1);
        }
    }
    // Four padding bits remain after reading 32 bytes and must be zero.
    (out.next().is_none() && buffer == 0).then_some((lower, key))
}

fn checksum_step(check: u32, value: u8) -> u32 {
    const GENERATORS: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let top = check >> 25;
    let mut next = ((check & 0x1ff_ffff) << 5) ^ u32::from(value);
    for (i, generator) in GENERATORS.into_iter().enumerate() {
        if (top >> i) & 1 == 1 {
            next ^= generator;
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    // A public key chosen for the fixture, not a user key.
    const KEY: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";

    #[test]
    fn links_round_trip_the_name_and_address_without_changing_network() -> Result<(), &'static str> {
        let grin = fly_safe_display::address_of_key(&[1; 32], true);
        let url = web_link("Миша & 李+", KEY, &grin, true).ok_or("contact card link")?;
        assert!(url.starts_with(WEB));
        assert!(url.contains("%26"));
        assert!(!url.contains(' '));
        let expected = Card { invite: None, name: Some("Миша & 李+".into()), key: KEY.into(), address: Some(grin) };
        assert_eq!(paste(&url, true), Ok(expected));
        assert_eq!(paste(&url, false), Err(Error::OtherNetwork));
        let app = url.replacen(WEB, APP, 1);
        assert_eq!(app_link(&app, true), paste(&url, true));
        // 0.5.0: the card's own text carries the same fields, no website
        let text = card_text("Миша & 李+", KEY, &fly_safe_display::address_of_key(&[1; 32], true), true).ok_or("card text")?;
        assert_eq!(text, app);
        assert_eq!(paste(&format!("  {text}\n"), true), paste(&url, true));
        Ok(())
    }

    #[test]
    fn strips_invisible_characters_and_rejects_bad_or_ambiguous_fields() {
        assert_eq!(paste(&format!("{APP}v=1&n=A%E2%80%AEB&k={KEY}"), false).ok().and_then(|card| card.name), Some("AB".into()));
        for fields in [
            format!("v=1&n=A%0AB&k={KEY}"),
            format!("v=1&n=A%FG&k={KEY}"),
            format!("v=1&n=%FF&k={KEY}"),
            format!("v=1&n={}&k={KEY}", "a".repeat(41)),
            format!("v=2&n=A&k={KEY}"),
            format!("v=1&n=A&k={KEY}&k={KEY}"),
            format!("v=1&n=A&k={KEY}&x=1"),
            format!("v=1&n=A&k={KEY}&a="),
            format!("v=1&n=A&k={KEY}#extra"),
            format!("v=1&k={KEY}"),
            format!("v=1&n=&k={KEY}"),
            format!("v=1&n=%E2%80%AE&k={KEY}"),
            "v=1&n=A&k=npub1nope".into(),
        ] {
            assert_eq!(paste(&format!("{APP}{fields}"), false), Err(Error::Invalid));
        }
        assert!(card_text(" ", KEY, "", false).is_none());
        assert!(card_text("\u{202E}", KEY, "", false).is_none());
    }

    // Task 0.5.4A, item 18: the name of a card is held to the list of
    // characters that are never drawn of `fly-safe-display`: none of them is
    // left in a name taken from a card, and the line separators refuse it.
    #[test]
    fn no_character_that_is_never_drawn_is_left_in_the_name_of_a_card() {
        const TABLE: &[(u32, u32)] = include!("../../safe-display/src/invisible_table.rs");
        for c in TABLE.iter().flat_map(|&(first, last)| first..=last).filter_map(char::from_u32) {
            let purposes: [fn() -> Purpose; 2] = [|| Purpose::Public, || Purpose::Book];
            for purpose in purposes {
                assert_eq!(card_name(&format!("Па{c}вел"), purpose()).as_deref(), Ok("Павел"), "U+{:04X}", u32::from(c));
                assert_eq!(card_name(&c.to_string(), purpose()), Err(Error::Invalid), "U+{:04X}", u32::from(c));
            }
            let mut bytes = [0u8; 4];
            let coded: String = c.encode_utf8(&mut bytes).bytes().map(|b| format!("%{b:02X}")).collect();
            let card = paste(&format!("{APP}v=1&n=A{coded}B&k={KEY}"), false);
            assert_eq!(card.ok().and_then(|card| card.name).as_deref(), Some("AB"), "U+{:04X}", u32::from(c));
        }
        for c in ['\u{2028}', '\u{2029}', '\u{85}', '\u{9b}'] {
            assert_eq!(card_name(&format!("Па{c}вел"), Purpose::Public), Err(Error::Invalid), "U+{:04X}", u32::from(c));
        }
        // a name as people write it stays as written
        for name in ["Миша & 李+", "José Ñoño", "한국어", "مرحبا", "A\u{2764}\u{FE0F}"] {
            assert_eq!(card_name(name, Purpose::Public).as_deref(), Ok(name));
        }
    }

    #[test]
    fn plain_paste_requires_exactly_one_public_key_and_at_most_one_address() {
        let grin = fly_safe_display::address_of_key(&[2; 32], false);
        assert_eq!(paste(&format!("Message key: ({KEY})\nGrin: {grin}."), false), Ok(Card { invite: None, name: None, key: KEY.into(), address: Some(grin.clone()) }));
        assert_eq!(paste(KEY, false), Ok(Card { invite: None, name: None, key: KEY.into(), address: None }));
        assert_eq!(paste(&format!("{KEY} npub1bad"), false), Err(Error::Invalid));
        assert_eq!(paste(&format!("{KEY} {grin} {grin}"), false), Err(Error::Invalid));
        assert_eq!(paste(&format!("{KEY} tgrin1bad"), false), Err(Error::Invalid));
        assert_eq!(app_link("grinsight:wallet?v=1", false), Err(Error::Invalid));
    }

    #[test]
    fn nostr_key_uses_the_original_checksum_and_canonical_case() {
        let mut damaged = KEY.to_string();
        damaged.pop();
        damaged.push('q');
        assert!(nostr_public_key(&damaged).is_none());
        assert!(nostr_public_key(&KEY.replacen("npub", "Npub", 1)).is_none());
        assert_eq!(nostr_public_key(&KEY.to_ascii_uppercase()), nostr_public_key(KEY));
    }

    #[test]
    fn invitation_is_explicit_and_never_reexported_in_a_book() -> Result<(), &'static str> {
        let plain = card_text("Test", KEY, "", false).ok_or("card")?;
        let code = "0123456789abcdef0123456789abcdef";
        let invited = format!("{plain}&invite={code}");
        let card = paste(&invited, false).map_err(|_| "invitation")?;
        assert_eq!(card.invite.as_deref(), Some(code));
        assert_eq!(book_card_text(card.name.as_deref().ok_or("name")?, &card.key, "", false), Some(plain.clone()));
        assert!(book_card(&invited, false).is_err());
        assert!(paste(&format!("{invited}&invite={code}"), false).is_err());
        for bad in ["", "ff", "0123456789abcdef0123456789abcdeA", "0123456789abcdef0123456789abcdez"] {
            assert!(paste(&format!("{plain}&invite={bad}"), false).is_err());
        }
        Ok(())
    }
}
