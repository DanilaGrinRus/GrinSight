//! A board conversation may pass a contact card only as an explicit message.
use crate::board::{hash_bytes, tag_room, through_bridge};
use crate::profile::Network;
use crate::session::HostBridge;
use crate::{bad_params, HostFail};
use bech32::{FromBase32, ToBase32, Variant};
use serde_json::{json, Value};

const PREFIX: &str = "grinsight:contact?";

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
        .ok_or_else(|| bad_params("create a messaging key first"))?;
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

pub(super) fn accept_card(
    bridge: &mut HostBridge,
    raw: &str,
    network: Network,
) -> Result<Value, HostFail> {
    let (name, key, address) = parse(raw, network)?;
    let key: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    let address: String = address.iter().map(|byte| format!("{byte:02x}")).collect();
    let own = through_bridge(bridge, "paycore.identity.get", json!({}))?;
    if own.get("public").and_then(Value::as_str) == Some(key.as_str()) {
        return Err(bad_params("own card"));
    }
    let list = through_bridge(bridge, "paycore.contacts.list", json!({}))?;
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
    let result = through_bridge(
        bridge,
        "paycore.contacts.add",
        json!({"key":key,"address":address,"name":name}),
    )?;
    Ok(json!({"accepted":true,"key":key,"added":result["added"] == true}))
}

#[cfg(test)]
mod sec_probe_tests {
    const SEC_PROBE_CHARS: &[(u32, &str)] = &[
    (0x2028, "line separator"), (0x2029, "paragraph separator"),
    (0x2060, "word joiner"), (0x2061, "function application"), (0x2062, "invisible times"), (0x2063, "invisible separator"),
    (0x2064, "invisible plus"), (0x2065, "unassigned format"),
    (0x202A, "LRE"), (0x202B, "RLE"), (0x202C, "PDF"), (0x202D, "LRO"), (0x202E, "RLO"),
    (0x2066, "LRI"), (0x2067, "RLI"), (0x2068, "FSI"), (0x2069, "PDI"),
    (0x200B, "zero width space"), (0x200E, "LRM"), (0x061C, "arabic letter mark"), (0xFEFF, "BOM"),
    (0x206A, "inhibit symmetric swapping"), (0x206F, "nominal digit shapes"),
    (0x00AD, "soft hyphen"), (0x034F, "combining grapheme joiner"), (0x115F, "hangul filler"), (0x180E, "mongolian vowel separator"),
    (0x3164, "hangul filler 3164"), (0xFFA0, "halfwidth hangul filler"), (0xFFF9, "interlinear anchor"),
    (0x1D173, "musical begin beam"), (0xE0001, "language tag"), (0xE0041, "tag latin A"),
    (0x0085, "NEL (Cc)"), (0x001B, "ESC (Cc)"), (0x000A, "LF (Cc)"),
];

    // SECURITY PROBE (audit 16.12.2026): report-cross 1.3 — the name of a board contact card
    // (`name`: `tag_room` + control characters + 40 characters).
    #[test]
    fn sec_probe_board_contact_name_invisible_characters() {
        let mut passed = Vec::new();
        for (code, label) in SEC_PROBE_CHARS {
            let Some(c) = char::from_u32(*code) else { continue };
            let out = super::name(&format!("pay{c}pal"));
            let through = out.as_deref().is_some_and(|name| name.contains(c));
            println!("PROBE filter board_contact::name U+{code:04X} {label}: {}", if through { "PASSES" } else { "removed" });
            if through { passed.push(format!("U+{code:04X}")) }
        }
        println!("PROBE filter board_contact::name passes=[{}]", passed.join(" "));
        println!("PROBE filter board_contact::name only_invisible_name={:?}", super::name("\u{2060}\u{2063}\u{3164}"));
    }
}
