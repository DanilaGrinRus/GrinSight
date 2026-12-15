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
