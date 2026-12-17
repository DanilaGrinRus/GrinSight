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
