//! A board conversation may pass a contact card only as an explicit message.
use crate::board::{contact_names, hash_bytes, never_drawn, module_error, tag_room, taken_by_another, through_bridge};
use crate::profile::Network;
use crate::session::HostBridge;
use crate::{bad_params, HostFail};
use bech32::{FromBase32, ToBase32, Variant};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const PREFIX: &str = "grinsight:contact?";
/// The window shows this much of any contact name; what follows can be cut off.
const NAME_SHOWN: usize = 31;

/// A letter or digit as the Latin one it is easily taken for. Both cases of a
/// letter fold together, so the pairs follow whichever case looks alike.
fn look_alike(c: char) -> char {
    match c {
        '\u{0430}' | '\u{03b1}' => 'a',
        '\u{0432}' | '\u{03b2}' => 'b',
        '\u{0441}' => 'c',
        '\u{0501}' => 'd',
        '\u{0435}' | '\u{0451}' | '\u{03b5}' => 'e',
        '\u{043d}' | '\u{04bb}' | '\u{03b7}' => 'h',
        '1' | 'l' | '\u{0456}' | '\u{04cf}' | '\u{03b9}' => 'i',
        '\u{0458}' => 'j',
        '\u{043a}' | '\u{03ba}' => 'k',
        '\u{043c}' | '\u{03bc}' => 'm',
        '\u{03bd}' => 'n',
        '0' | '\u{043e}' | '\u{03bf}' => 'o',
        '\u{0440}' | '\u{03c1}' => 'p',
        '\u{0455}' => 's',
        '\u{0442}' | '\u{03c4}' => 't',
        '\u{0445}' | '\u{03c7}' => 'x',
        '\u{0443}' | '\u{03c5}' => 'y',
        '\u{03b6}' => 'z',
        c => c,
    }
}

/// What the window never draws, from its own list: a name that differs from
/// another only by such a character is the same name on the screen.
const UNDRAWN: &[(u32, u32)] = include!("../../../ui/safe-display/src/invisible_table.rs");

fn drawn(c: char) -> bool {
    let code = u32::from(c);
    !never_drawn(c) && !UNDRAWN.iter().any(|&(first, last)| (first..=last).contains(&code))
}

/// A name as a person reads it in the list: only the part shown, without
/// case, spaces, accents, simple punctuation and the difference of look-alike
/// letters. For comparing only, never for display.
pub(super) fn name_as_read(name: &str) -> String {
    // the blank braille cell is drawn as a space; accents are no difference to rely on
    let plain: String = name
        .chars()
        .filter(|&c| drawn(c) && !is_combining_mark(c))
        .map(|c| if c == '\u{2800}' { ' ' } else { c })
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown: String = line.chars().take(NAME_SHOWN).collect();
    let shown: String = shown.nfkd().filter(|&c| drawn(c) && !is_combining_mark(c)).collect::<String>().to_lowercase();
    let read: String = shown
        .chars()
        .filter(|&c| !c.is_whitespace() && !c.is_ascii_punctuation() && c != '\u{b7}')
        .map(look_alike)
        .collect();
    if read.is_empty() { shown } else { read }
}

/// The name to save for a contact that named itself, on every way in. `own`
/// are the keys of the same person, whose name may repeat. A failure keeps the
/// given name: the owner has approved the contact already.
pub(super) fn name_to_save(
    call: &mut dyn FnMut(&str, Value) -> Result<Value, HostFail>,
    key: &str,
    own: &[String],
    name: &str,
) -> String {
    let Ok(list) = call("paycore.contacts.list", json!({})) else { return name.to_owned() };
    let mut names = contact_names(&list);
    names.retain(|other, _| !own.contains(other));
    distinct_name(&names, key, name).unwrap_or_else(|_| name.to_owned())
}

/// The name under which a contact that someone else named is saved. If it reads
/// as another contact's name, the end of the new contact's key is added: the
/// owner pays from a list of names, and two alike there can take a payment to
/// a stranger.
pub(super) fn distinct_name(
    names: &BTreeMap<String, (String, Option<String>)>,
    key: &str,
    name: &str,
) -> Result<String, HostFail> {
    // The book counts bytes: a Cyrillic name of 40 letters has to be cut. It is
    // compared whole first, and what is left of it once more.
    if !taken_by_another(names, key, name) {
        let fits = name.get(..name.floor_char_boundary(fly_paycore_wallet::MAX_CONTACT_NAME)).unwrap_or_default().trim_end();
        if fits.len() == name.len() || !taken_by_another(names, key, fits) {
            return Ok(fits.to_owned());
        }
    }
    let bytes = hash_bytes(key).ok_or_else(|| bad_params("card key"))?;
    let npub = fly_paycore_wallet::npub_encode(&bytes).map_err(|_| bad_params("card key"))?;
    for length in [6_usize, 12, 18] {
        let tail = npub.len().checked_sub(length).and_then(|at| npub.get(at..)).unwrap_or(&npub);
        let mark = format!(" \u{b7} {tail}");
        // the mark must stay on the screen and the whole name must fit the book
        let mut bytes_left = fly_paycore_wallet::MAX_CONTACT_NAME.saturating_sub(mark.len());
        let base: String = name
            .chars()
            .take(NAME_SHOWN.saturating_sub(mark.chars().count()))
            .take_while(|c| match bytes_left.checked_sub(c.len_utf8()) {
                Some(left) => { bytes_left = left; true }
                None => false,
            })
            .collect();
        let marked = format!("{}{mark}", base.trim_end());
        if !taken_by_another(names, key, &marked) {
            return Ok(marked);
        }
    }
    Err(bad_params("card name"))
}

fn address_hrp(network: Network) -> &'static str {
    if network == Network::Main {
        "grin"
    } else {
        "tgrin"
    }
}

fn name(raw: &str) -> Option<String> {
    let name: String = tag_room(raw)
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

pub(super) fn make_card(
    bridge: &mut HostBridge,
    params: &Value,
    network: Network,
) -> Result<String, HostFail> {
    let identity = through_bridge(bridge, "paycore.identity.get", json!({}))?;
    let key = identity
        .get("npub")
        .and_then(Value::as_str)
        .ok_or_else(|| module_error("board_no_key"))?;
    let address = through_bridge(bridge, "paycore.address", json!({}))?;
    let address = address
        .get("address")
        .and_then(Value::as_str)
        .and_then(hash_bytes)
        .ok_or_else(|| bad_params("address"))?;
    let address = bech32::encode(address_hrp(network), address.to_base32(), Variant::Bech32)
        .map_err(|_| bad_params("address"))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .and_then(name)
        .unwrap_or_else(|| "GrinSight".into());
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("v", "1")
        .append_pair("n", &name)
        .append_pair("k", key)
        .append_pair("a", &address)
        .finish();
    Ok(format!("{PREFIX}{query}"))
}

fn parse(raw: &str, network: Network) -> Result<(String, [u8; 32], [u8; 32]), HostFail> {
    let query = raw.strip_prefix(PREFIX).ok_or_else(|| bad_params("card"))?;
    if query.len() > 1024 || !query.bytes().all(|b| b.is_ascii_graphic() && b != b'#') {
        return Err(bad_params("card"));
    }
    let (mut card_name, mut card_key, mut address, mut version) = (None, None, None, None);
    for (field, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let target = match &*field {
            "v" => &mut version,
            "n" => &mut card_name,
            "k" => &mut card_key,
            "a" => &mut address,
            _ => return Err(bad_params("card")),
        };
        if target.replace(value).is_some() {
            return Err(bad_params("card"));
        }
    }
    if version.as_deref() != Some("1") {
        return Err(bad_params("card version"));
    }
    let name = card_name
        .as_deref()
        .and_then(name)
        .ok_or_else(|| bad_params("card name"))?;
    let key =
        fly_paycore_wallet::npub_decode(card_key.as_deref().ok_or_else(|| bad_params("card key"))?)
            .map_err(|_| bad_params("card key"))?;
    let (hrp, data, variant) = bech32::decode(
        address
            .as_deref()
            .ok_or_else(|| bad_params("card address"))?,
    )
    .map_err(|_| bad_params("card address"))?;
    if hrp != address_hrp(network) || variant != Variant::Bech32 {
        return Err(bad_params("card network"));
    }
    let data = Vec::<u8>::from_base32(&data).map_err(|_| bad_params("card address"))?;
    let address = <[u8; 32]>::try_from(data).map_err(|_| bad_params("card address"))?;
    Ok((name, key, address))
}

/// The name a card gives itself, if it is a card of this network.
pub(super) fn card_name(raw: &str, network: Network) -> Option<String> {
    parse(raw, network).ok().map(|(name, ..)| name)
}

pub(super) fn accept_card(
    bridge: &mut HostBridge,
    raw: &str,
    network: Network,
) -> Result<Value, HostFail> {
    accept_with(&mut |method, params| through_bridge(bridge, method, params), raw, network)
}

fn accept_with(
    wallet: &mut dyn FnMut(&str, Value) -> Result<Value, HostFail>,
    raw: &str,
    network: Network,
) -> Result<Value, HostFail> {
    let (name, key, address) = parse(raw, network)?;
    let key = hex::encode(key);
    let address = hex::encode(address);
    let own = wallet("paycore.identity.get", json!({}))?;
    if own.get("public").and_then(Value::as_str) == Some(key.as_str()) {
        return Err(bad_params("own card"));
    }
    let list = wallet("paycore.contacts.list", json!({}))?;
    if let Some(existing) = list
        .get("contacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|contact| contact.get("key").and_then(Value::as_str) == Some(key.as_str()))
    {
        if existing.get("address").and_then(Value::as_str) != Some(address.as_str()) {
            return Err(bad_params(
                "edit the existing contact to change its address",
            ));
        }
        return Ok(json!({"accepted":true,"key":key,"added":false}));
    }
    let saved_as = distinct_name(&contact_names(&list), &key, &name)?;
    let result = wallet(
        "paycore.contacts.add",
        json!({"key":key,"address":address,"name":saved_as}),
    )?;
    let added = result.get("added").and_then(Value::as_bool) == Some(true);
    let mut reply = json!({"accepted":true,"key":key,"added":added});
    if added && saved_as != name {
        tell_saved_as(&mut reply, &saved_as);
    }
    Ok(reply)
}

/// The window tells the owner that the contact got another name than the card's.
pub(super) fn tell_saved_as(reply: &mut Value, name: &str) {
    if let Some(fields) = reply.as_object_mut() {
        fields.insert("saved_as".into(), name.into());
    }
}

#[cfg(test)]
mod same_name_tests {
    use super::*;
    use crate::checked::{Checked, TestFailure, TestResult};

    fn success<T>(result: Result<T, HostFail>) -> TestResult<T> {
        result.map_err(|error| TestFailure::new(error.kind))
    }

    /// Accepts a card of the key 07…07 and returns the reply and the name put in the book.
    fn accept(card_name: &str, book: &[(&str, &str)]) -> TestResult<(Value, String)> {
        let npub = fly_paycore_wallet::npub_encode(&[7; 32]).ok().checked()?;
        let address = bech32::encode("tgrin", [9_u8; 32].to_base32(), Variant::Bech32).ok().checked()?;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("v", "1").append_pair("n", card_name)
            .append_pair("k", &npub).append_pair("a", &address).finish();
        let contacts: Vec<Value> = book.iter().map(|(key, name)| json!({"key":key,"name":name,"address":null})).collect();
        let mut saved = String::new();
        let reply = success(accept_with(&mut |method, params| Ok(match method {
            "paycore.identity.get" => json!({"public":"01".repeat(32)}),
            "paycore.contacts.list" => json!({"contacts":contacts}),
            "paycore.contacts.add" => {
                saved = params.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                json!({"added":true})
            }
            _ => return Err(bad_params("unexpected call")),
        }), &format!("{PREFIX}{query}"), Network::Test))?;
        Ok((reply, saved))
    }

    #[test]
    fn a_card_named_like_an_existing_contact_is_saved_under_a_distinct_name() -> TestResult {
        let other = "02".repeat(32);
        let npub = fly_paycore_wallet::npub_encode(&[7; 32]).ok().checked()?;
        let tail = npub.get(npub.len().saturating_sub(6)..).checked()?;
        for (card, known) in [
            ("Alice", "Alice"),
            ("aLICE", "Alice"),
            ("Al  ice.", "Alice"),
            ("\u{0410}lice", "Alice"),
            ("A1ice", "Alice"),
            ("\u{ff21}lice", "Alice"),
            ("\u{0410}\u{043d}\u{043d}\u{0430}", "\u{0430}\u{043d}\u{043d}\u{0430}"),
            ("Alice\u{fffc}", "Alice"),
            ("Alice\u{e0100}", "Alice"),
            ("Alice \u{301}", "Alice"),
            ("Alic\u{e9}", "Alice"),
            ("\u{1f600}", "\u{1f600}"),
        ] {
            let (reply, saved) = accept(card, &[(other.as_str(), known)])?;
            assert!(saved.starts_with(card) && saved.ends_with(tail), "{card:?} was saved as {saved:?}");
            assert_ne!(name_as_read(&saved), name_as_read(known));
            assert_eq!(reply.get("saved_as").and_then(Value::as_str), Some(saved.as_str()));
        }
        Ok(())
    }

    #[test]
    fn a_name_of_nobody_else_is_kept_as_it_is() -> TestResult {
        let other = "02".repeat(32);
        for (card, known) in [("Alice", "Bob"), ("Alice", "Alice Smith"), ("\u{1f600}", "\u{1f680}")] {
            let (reply, saved) = accept(card, &[(other.as_str(), known)])?;
            assert_eq!(saved, card);
            assert_eq!(reply.get("saved_as"), None);
        }
        Ok(())
    }

    #[test]
    fn a_long_name_keeps_its_mark_on_the_screen_and_fits_the_book() -> TestResult {
        let other = "02".repeat(32);
        // names that differ only after the part shown look the same
        for letter in ["a", "\u{0436}", "\u{1f600}"] {
            let same = letter.repeat(39);
            let (_, saved) = accept(&format!("{same}x"), &[(other.as_str(), format!("{same}y").as_str())])?;
            assert!(saved.contains(" \u{b7} "));
            assert!(saved.chars().count() <= NAME_SHOWN && saved.len() <= fly_paycore_wallet::MAX_CONTACT_NAME);
        }
        Ok(())
    }

    #[test]
    fn a_long_cyrillic_name_of_nobody_else_is_cut_to_fit_the_book() -> TestResult {
        let other = "02".repeat(32);
        let (_, saved) = accept(&"\u{0436}".repeat(40), &[(other.as_str(), "Bob")])?;
        assert_eq!(saved, "\u{0436}".repeat(32));
        // cut, it would read as another contact: it is marked
        let (_, saved) = accept(&"\u{0436}".repeat(40), &[(other.as_str(), "\u{0436}".repeat(32).as_str())])?;
        assert!(saved.contains(" \u{b7} ") && saved.len() <= fly_paycore_wallet::MAX_CONTACT_NAME);
        Ok(())
    }

    #[test]
    fn a_marked_name_that_is_taken_too_gets_a_longer_mark() -> TestResult {
        let (other, third) = ("02".repeat(32), "03".repeat(32));
        let (_, first) = accept("Alice", &[(other.as_str(), "Alice")])?;
        let (_, second) = accept("Alice", &[(other.as_str(), "Alice"), (third.as_str(), first.as_str())])?;
        assert_ne!(name_as_read(&second), name_as_read(&first));
        assert!(second.len() > first.len());
        Ok(())
    }

    #[test]
    fn an_approved_contact_never_takes_the_name_of_another_person() {
        let (known, own, new) = ("02".repeat(32), "03".repeat(32), "07".repeat(32));
        let mut list = |_: &str, _: Value| Ok(json!({"contacts":[{"key":"02".repeat(32),"name":"Alice"},{"key":"03".repeat(32),"name":"Bob"}]}));
        assert_ne!(name_to_save(&mut list, &new, &[], "alice"), "alice");
        assert_eq!(name_to_save(&mut list, &known, &[], "alice"), "alice", "its own record");
        assert_eq!(name_to_save(&mut list, &new, &[own], "Bob"), "Bob", "another channel of the same person");
        assert_eq!(name_to_save(&mut |_, _| Err(bad_params("busy")), &new, &[], "Alice"), "Alice");
    }

    #[test]
    fn a_name_offered_from_the_board_is_compared_the_same_way() {
        let (owner, stranger) = ("02".repeat(32), "07".repeat(32));
        let names = BTreeMap::from([(owner.clone(), ("Alice".to_owned(), None)), (stranger.clone(), ("Bob".to_owned(), None))]);
        assert!(taken_by_another(&names, &stranger, "\u{0410}lice"));
        assert!(!taken_by_another(&names, &owner, "alice"));
        assert!(!taken_by_another(&names, &stranger, "Carol"));
    }
}

#[cfg(test)]
mod name_tests {
    // The list of `fly-safe-display` and the line and paragraph separators.
    const NEVER_DRAWN: [(u32, u32); 15] = [
        (0x00AD, 0x00AD), (0x034F, 0x034F), (0x061C, 0x061C), (0x115F, 0x1160), (0x17B4, 0x17B5), (0x180B, 0x180F),
        (0x200B, 0x200F), (0x2028, 0x202E), (0x2060, 0x206F), (0x3164, 0x3164), (0xFEFF, 0xFEFF), (0xFFA0, 0xFFA0),
        (0xFFF9, 0xFFFB), (0x1D173, 0x1D17A), (0xE0000, 0xE007F),
    ];

    #[test]
    fn card_name_holds_no_character_that_is_never_drawn() {
        let never_drawn = || NEVER_DRAWN.into_iter().flat_map(|(first, last)| first..=last).filter_map(char::from_u32);
        for c in never_drawn() {
            assert_eq!(super::name(&format!("pay{c}pal")).as_deref(), Some("paypal"), "U+{:04X}", u32::from(c));
            assert_eq!(super::name(&c.to_string()), None, "U+{:04X}", u32::from(c));
        }
        assert_eq!(super::name("\u{2060}\u{2063}\u{3164}"), None);
        assert_eq!(super::name(&never_drawn().collect::<String>()), None);
        assert_eq!(super::name(" \u{3164}\u{200b} \n\u{feff}"), None);
        for text in ["Алиса Ёлкина", "山田太郎", "김철수", "Zoe\u{308} \u{1f600}\u{fe0f}", "أحمد"] {
            assert_eq!(super::name(text).as_deref(), Some(text));
        }
    }
}
