//! Opt-in host boundary. No accepting contacts, posting to relays or signing
//! payments through this RPC. All channel keys come from the unlocked host.
use super::*;
use crate::{bad_params, fail, glaux_transport::GlauxIdentity, Host, HostFail, OpenWallet, Secret};
use bech32::{FromBase32, ToBase32, Variant};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpc<T> {
    #[serde(default, rename = "id")]
    _id: Option<Value>,
    #[serde(default, rename = "jsonrpc")]
    _version: Option<String>,
    #[serde(rename = "method")]
    _method: String,
    params: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    link: String,
    record: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authorize {
    password: Secret,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    Personal,
    Public,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    password: Secret,
    name: String,
    relays: Vec<String>,
    audience: Visibility,
    include_i2p: bool,
    include_grin: bool,
}

fn request<T: serde::de::DeserializeOwned>(line: &str) -> Result<T> {
    serde_json::from_str::<Rpc<T>>(line)
        .map(|r| r.params)
        .map_err(|_| "invalid contact parameters")
}

fn query(wallet: &OpenWallet, method: &str) -> Result<Value> {
    let command = json!({"jsonrpc":"2.0","id":1,"method":method,"params":{}});
    let response = wallet
        .runner
        .call(&command.to_string())
        .map_err(|_| "wallet busy")?;
    let mut body: Value = serde_json::from_str(&response).map_err(|_| "invalid wallet response")?;
    body.get_mut("result")
        .map(Value::take)
        .ok_or("wallet query failed")
}

fn seconds(status: &Value) -> Result<u64> {
    status
        .get("confirmed_time")
        .and_then(Value::as_u64)
        .filter(|time| *time > 0)
        .ok_or("verified time required")
}

fn instant_ms(status: &Value) -> Result<u64> {
    seconds(status)?
        .checked_mul(1000)
        .ok_or("time out of range")
}

fn key_hex(data: &Value, field: &str) -> Result<Key> {
    let text = data
        .get(field)
        .and_then(Value::as_str)
        .ok_or("wallet key unavailable")?;
    let mut key = [0; 32];
    hex::decode_to_slice(text, &mut key).map_err(|_| "wallet key format")?;
    Ok(key)
}

fn destination(status: &Value) -> Result<Key> {
    if status.get("i2p_state").and_then(Value::as_str) != Some("ready") {
        return Err("I2P is not ready");
    }
    let addr = status
        .get("i2p")
        .and_then(Value::as_str)
        .and_then(|v| v.strip_suffix(".b32.i2p"))
        .filter(|v| v.len() == 52)
        .ok_or("invalid I2P address")?;
    data_encoding::BASE32_NOPAD
        .decode(addr.to_ascii_uppercase().as_bytes())
        .map_err(|_| "invalid I2P destination")?
        .try_into()
        .map_err(|_| "I2P destination size")
}

fn preview(data: Preview, network: Network) -> Result<Value> {
    let card = Card::parse(&data.link, network)?;
    let fields = card.channels();
    let hrp = if network == Network::Main {
        "grin"
    } else {
        "tgrin"
    };
    let address = fields
        .grin
        .map(|v| bech32::encode(hrp, v.to_base32(), Variant::Bech32))
        .transpose()
        .map_err(|_| "Grin address format")?;
    let mut result = json!({
        "version":2,"network":network.name(),"id":hex::encode(card.id()),"serial":card.serial().to_string(),
        "name":fields.name,"npub":fly_paycore_wallet::npub_encode(&fields.nostr).map_err(|_|"nostr")?,
        "relays":fields.relays,"glaux":hex::encode(fields.signing),"i2p":fields.i2p.is_some(),
        "address":address,"signature_valid":true,"verified":false,
    });
    if let Some(encoded) = data.record {
        if encoded.len() != 274 {
            return Err("move length");
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "move encoding")?;
        let movement = Move::decode(&bytes, network)?;
        if !movement.matches(&card) {
            return Err("move destination mismatch");
        }
        let (from, to, time) = movement.details();
        let object = result.as_object_mut().ok_or("preview")?;
        object.insert(
            "move".into(),
            json!({"from":hex::encode(from),"to":hex::encode(to),"time":time}),
        );
    }
    Ok(result)
}

fn issue(host: &Host, wallet: &OpenWallet, p: Issue) -> Result<Value> {
    let audience = match p.audience {
        Visibility::Public => Audience::Public,
        Visibility::Personal => Audience::Personal,
    };
    if p.include_i2p && audience == Audience::Public {
        return Err("public cards cannot include I2P");
    }
    let nostr = host
        .places
        .nostr
        .as_ref()
        .filter(|n| !n.launcher.invalid_preferences)
        .ok_or("relay settings unavailable")?;
    let allowed = crate::connection::RelaySelection::candidates(
        &nostr.launcher.relay,
        &nostr.launcher.chat_relay,
    );
    if p.relays.iter().any(|r| !allowed.contains(&r.as_str())) {
        return Err("select a configured relay");
    }
    super::vault::with_lease(
        &wallet.lease,
        p.password.0.as_bytes(),
        host.setup.kdf_min_log_n,
        (wallet.network, wallet.instance),
        false,
        |identity, draft, secrets| {
            let glaux = GlauxIdentity::from_profile_root(&secrets.root)
                .map_err(|_| "GlauxMail identity")?;
            let signing = hex::decode(glaux.public())
                .map_err(|_| "GlauxMail key")?
                .try_into()
                .map_err(|_| "GlauxMail key")?;
            let (hrp, words, variant) =
                bech32::decode(&glaux.recipient()).map_err(|_| "GlauxMail recipient")?;
            if hrp != "age" || variant != Variant::Bech32 {
                return Err("GlauxMail recipient format");
            }
            let encryption = Vec::<u8>::from_base32(&words)
                .map_err(|_| "recipient key")?
                .try_into()
                .map_err(|_| "recipient length")?;
            let nostr = key_hex(&query(wallet, "paycore.identity.get")?, "public")?;
            let i2p = if p.include_i2p {
                Some(destination(&query(wallet, "host.glaux.status")?)?)
            } else {
                None
            };
            let grin = if p.include_grin {
                Some(key_hex(&query(wallet, "paycore.address")?, "address")?)
            } else {
                None
            };
            let fields = Channels {
                name: p.name,
                relays: p.relays,
                nostr,
                signing,
                encryption,
                i2p,
                grin,
            };
            // Read one fresh status from the wallet worker instead of the UI cache.
            let ms = instant_ms(&query(wallet, "paycore.wallet.chain_status")?)?;
            let card = draft.issue(identity, fields, audience, ms)?;
            Ok(
                json!({"link":card.link(),"serial":card.serial().to_string(),"qr_modules":card.qr()?.size()}),
            )
        },
    )
}

pub(crate) fn call(host: &Host, op: &str, line: &str) -> std::result::Result<Value, HostFail> {
    let wallet = host
        .runner
        .as_ref()
        .filter(|_| !host.window_suspended)
        .ok_or_else(|| fail(-32040, "locked", ""))?;
    match op {
        "preview" => request(line)
            .and_then(|p| preview(p, wallet.network))
            .map_err(bad_params),
        "identity" => {
            let p: Authorize = request(line).map_err(bad_params)?;
            let s = host.profile_for_session(p.password.0.as_bytes())?;
            let identity = Identity::from_profile(&s).map_err(bad_params)?;
            Ok(json!({"network":s.network.name(),"id":hex::encode(identity.id())}))
        }
        "issue" => issue(host, wallet, request(line).map_err(bad_params)?).map_err(bad_params),
        _ => Err(fail(-32601, "method_not_found", "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_is_required_and_ui_cannot_supply_channel_keys() {
        assert_eq!(instant_ms(&json!({"confirmed_time":123})), Ok(123000));
        for value in [json!(null), json!(0), json!(u64::MAX), json!("clock")] {
            assert!(instant_ms(&json!({"confirmed_time":value})).is_err());
        }
        let input = json!({"method":"host.contact_v2.issue","params":{"password":"fixture","name":"A","relays":["wss://relay.test"],"audience":"public","include_i2p":false,"include_grin":false}});
        assert!(request::<Issue>(&input.to_string()).is_ok());
        let mut bad = input;
        if let Some(p) = bad.get_mut("params").and_then(Value::as_object_mut) {
            p.insert("nostr".into(), json!("other"));
        }
        assert!(request::<Issue>(&bad.to_string()).is_err());
    }
}
