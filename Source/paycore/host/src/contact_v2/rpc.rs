//! Opt-in host boundary. Card previews never accept, publish or start network
//! operations. Channel evidence comes exclusively from the unlocked host.
#[path = "rpc_actions.rs"]
mod actions;
#[path = "rpc_legacy.rs"]
mod legacy;
#[path = "rpc_mail.rs"]
mod mail;
#[path = "rpc_routes.rs"]
mod routes;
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
struct AcceptQr {
    link: String,
    password: Secret,
    confirm_mutual: bool,
    confirm_upgrade: bool,
    #[serde(default)]
    merge_token: String,
}

fn recipient(text: &str) -> Result<Key> {
    let (hrp, words, variant) = bech32::decode(text).map_err(|_| "GlauxMail recipient")?;
    if hrp != "age" || variant != Variant::Bech32 {
        return Err("GlauxMail recipient format");
    }
    Vec::<u8>::from_base32(&words)
        .map_err(|_| "recipient key")?
        .try_into()
        .map_err(|_| "recipient length")
}
fn accept_qr(host: &Host, wallet: &OpenWallet, p: AcceptQr) -> Result<Value> {
    if !p.confirm_mutual {
        return Err("mutual QR confirmation required");
    }
    let card = Card::parse(&p.link, wallet.network)?;
    super::slot::change(
        host,
        wallet,
        &p.password,
        p.confirm_upgrade,
        move |_, draft, s, bridge| {
            let old = legacy::approved(bridge, &card, s, &p.merge_token)?;
            draft
                .book()
                .accept(&card, Evidence::MutualQr, &old, !p.merge_token.is_empty())?;
            let saved = draft
                .book()
                .lookup(card.id())?
                .ok_or("contact unavailable")?;
            Ok(json!({"id":hex::encode(card.id()), "checked":saved.checked,"accepted":true}))
        },
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authorize {
    password: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    password: Secret,
    from: String,
    to: String,
    confirm_identity_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    offer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Countersign {
    password: Secret,
    offer: String,
    from: String,
    to: String,
    confirm_identity_only: bool,
}

fn offer(encoded: &str, network: Network) -> Result<MoveOffer> {
    if encoded.len() != 188 {
        return Err("offer length");
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| "offer encoding")?;
    MoveOffer::decode(&bytes, network)
}

fn propose(p: Proposal, identity: &Identity, time: u64) -> Result<Value> {
    if !p.confirm_identity_only || p.from != hex::encode(identity.id()) {
        return Err("confirm move source");
    }
    let mut to = [0; 32];
    hex::decode_to_slice(&p.to, &mut to).map_err(|_| "move target format")?;
    if hex::encode(to) != p.to {
        return Err("move target format");
    }
    let signed = identity.propose(to, time)?;
    Ok(json!({"offer":URL_SAFE_NO_PAD.encode(signed.bytes())}))
}

fn countersign(p: Countersign, identity: &Identity) -> Result<Value> {
    let proposal = offer(&p.offer, identity.network)?;
    let (from, to, _) = proposal.details();
    if !p.confirm_identity_only || p.from != hex::encode(from) || p.to != hex::encode(to) {
        return Err("confirm move endpoints");
    }
    let record = identity.countersign(&proposal)?;
    Ok(json!({"record":URL_SAFE_NO_PAD.encode(record.bytes())}))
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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invitation {
    password: Secret,
    link: String,
    confirm_issue: bool,
}

fn request<T: serde::de::DeserializeOwned>(line: &str) -> Result<T> {
    serde_json::from_str::<Rpc<T>>(line)
        .map(|r| r.params)
        .map_err(|_| "invalid contact parameters")
}

fn query(wallet: &OpenWallet, method: &str) -> Result<Value> {
    invoke(wallet, method, json!({}))
}
fn invoke(wallet: &OpenWallet, method: &str, params: Value) -> Result<Value> {
    let command = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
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
    let (card, invitation) = Card::parse_invitation(&data.link, network)?;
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
        "address":address,"signature_valid":true,"verified":false,"has_invitation":invitation.is_some(),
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

fn relays(host: &Host) -> Result<Vec<&str>> {
    let nostr = host
        .places
        .nostr
        .as_ref()
        .filter(|n| !n.launcher.invalid_preferences)
        .ok_or("relay settings unavailable")?;
    Ok(crate::connection::RelaySelection::candidates(
        &nostr.launcher.relay,
        &nostr.launcher.chat_relay,
    ))
}
fn issue(host: &Host, wallet: &OpenWallet, p: Issue) -> Result<Value> {
    let audience = match p.audience {
        Visibility::Public => Audience::Public,
        Visibility::Personal => Audience::Personal,
    };
    if p.include_i2p && audience == Audience::Public {
        return Err("public cards cannot include I2P");
    }
    let allowed = relays(host)?;
    if p.relays.iter().any(|r| !allowed.contains(&r.as_str())) {
        return Err("select a configured relay");
    }
    let card = super::vault::with_lease(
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
            let encryption = recipient(&glaux.recipient())?;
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
            draft.issue(identity, fields, audience, ms)
        },
    )?;
    presentation(wallet, &card, audience == Audience::Personal, false)
}

fn invitation(host: &Host, wallet: &OpenWallet, p: Invitation) -> Result<Value> {
    if !p.confirm_issue {
        return Err("confirm invitation");
    }
    let card = Card::parse(&p.link, wallet.network)?;
    let secrets = host
        .profile_for_session(p.password.0.as_bytes())
        .map_err(|_| "profile authentication")?;
    if card.id() != Identity::from_profile(&secrets)?.id()
        || card.channels().nostr != key_hex(&query(wallet, "paycore.identity.get")?, "public")?
    {
        return Err("not a current owner card");
    }
    presentation(wallet, &card, true, true)
}

fn presentation(wallet: &OpenWallet, card: &Card, personal: bool, required: bool) -> Result<Value> {
    let mut code = None;
    if personal {
        let status = invoke(wallet, "host.chat_requests", json!({"action":"status"}))?;
        if status.get("mode").and_then(Value::as_str) == Some("card") {
            let issued = invoke(
                wallet,
                "host.chat_requests",
                json!({
                    "action":"issue","epoch":status.get("epoch"),"limit":1
                }),
            )?;
            let token = issued
                .pointer("/issued/code")
                .and_then(Value::as_str)
                .ok_or("invitation unavailable")?;
            let mut raw = [0; 16];
            hex::decode_to_slice(token, &mut raw).map_err(|_| "invalid invitation")?;
            code = Some(raw);
        } else if required {
            return Err("invitation mode disabled");
        }
    }
    let (link, qr) = card.present(code)?;
    Ok(
        json!({"link":link,"serial":card.serial().to_string(),"qr_modules":qr.size(),"has_invitation":code.is_some()}),
    )
}

pub(crate) fn call(host: &Host, op: &str, line: &str) -> std::result::Result<Value, HostFail> {
    let wallet = host
        .runner
        .as_ref()
        .filter(|_| !host.window_suspended)
        .ok_or_else(|| fail(-32040, "locked", ""))?;
    match op {
        "list" => routes::list(host, wallet, line).map_err(bad_params),
        "routes" => routes::routes(host, wallet, line).map_err(bad_params),
        "enable_nostr" => routes::enable(host, wallet, line).map_err(bad_params),
        "enable_glaux" => routes::enable_glaux(host, wallet, line).map_err(bad_params),
        "apply_move" => actions::apply_move(host, wallet, line).map_err(bad_params),
        "words" => actions::words(host, wallet, line).map_err(bad_params),
        "compare" => actions::compare(host, wallet, line).map_err(bad_params),
        "request" => mail::send(host, wallet, line).map_err(bad_params),
        "inbox" => mail::inbox(wallet).map_err(bad_params),
        "decide" => mail::decide(host, wallet, line).map_err(bad_params),
        "relays" => Ok(json!({"relays":relays(host).map_err(bad_params)?})),
        "preview" => {
            let input: Preview = request(line).map_err(bad_params)?;
            let card = Card::parse(&input.link, wallet.network).map_err(bad_params)?;
            let mut response = preview(input, wallet.network).map_err(bad_params)?;
            legacy::preview(wallet, &card, &mut response).map_err(bad_params)?;
            let upgrade = crate::profile::contact_upgrade_required(&host.places.profile)?;
            response
                .as_object_mut()
                .ok_or_else(|| bad_params("preview"))?
                .insert("upgrade_required".into(), json!(upgrade));
            Ok(response)
        }
        "accept_qr" => {
            accept_qr(host, wallet, request(line).map_err(bad_params)?).map_err(bad_params)
        }
        "identity" => {
            let p: Authorize = request(line).map_err(bad_params)?;
            let s = host.profile_for_session(p.password.0.as_bytes())?;
            let identity = Identity::from_profile(&s).map_err(bad_params)?;
            Ok(json!({"network":s.network.name(),"id":hex::encode(identity.id())}))
        }
        "issue" => issue(host, wallet, request(line).map_err(bad_params)?).map_err(bad_params),
        "invitation" => {
            invitation(host, wallet, request(line).map_err(bad_params)?).map_err(bad_params)
        }
        "propose_move" => {
            let p: Proposal = request(line).map_err(bad_params)?;
            let s = host.profile_for_session(p.password.0.as_bytes())?;
            let identity = Identity::from_profile(&s).map_err(bad_params)?;
            let time = query(wallet, "paycore.wallet.chain_status")
                .and_then(|v| seconds(&v))
                .map_err(bad_params)?;
            propose(p, &identity, time).map_err(bad_params)
        }
        "inspect_move" => {
            let p: Inspect = request(line).map_err(bad_params)?;
            let (from, to, time) = offer(&p.offer, wallet.network)
                .map_err(bad_params)?
                .details();
            Ok(json!({"from":hex::encode(from),"to":hex::encode(to),"time":time}))
        }
        "countersign_move" => {
            let p: Countersign = request(line).map_err(bad_params)?;
            let s = host.profile_for_session(p.password.0.as_bytes())?;
            let identity = Identity::from_profile(&s).map_err(bad_params)?;
            countersign(p, &identity).map_err(bad_params)
        }
        _ => Err(fail(-32601, "method_not_found", "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn move_signing_requires_explicit_consent_matching_both_wallets() -> Result<()> {
        let identity = |n| Identity {
            signer: SigningKey::from_bytes(&[n; 32]),
            network: Network::Test,
        };
        let (old, new) = (identity(7), identity(8));
        let proposal = |ok| Proposal {
            password: Secret(Zeroizing::new("fixture".into())),
            from: hex::encode(old.id()),
            to: hex::encode(new.id()),
            confirm_identity_only: ok,
        };
        assert!(propose(proposal(false), &old, 10).is_err());
        assert!(propose(proposal(true), &new, 10).is_err());
        let response = propose(proposal(true), &old, 10)?;
        let encoded = response
            .get("offer")
            .and_then(Value::as_str)
            .ok_or("offer")?;
        assert_eq!(
            offer(encoded, Network::Test)?.details(),
            (old.id(), new.id(), 10)
        );
        let accept = |from, ok| Countersign {
            password: Secret(Zeroizing::new("fixture".into())),
            offer: encoded.into(),
            from: hex::encode(from),
            to: hex::encode(new.id()),
            confirm_identity_only: ok,
        };
        assert!(countersign(accept(old.id(), false), &new).is_err());
        assert!(countersign(accept(new.id(), true), &new).is_err());
        assert!(countersign(accept(old.id(), true), &old).is_err());
        let response = countersign(accept(old.id(), true), &new)?;
        let record = response
            .get("record")
            .and_then(Value::as_str)
            .ok_or("record")?;
        assert_eq!(record.len(), 274);
        let raw = URL_SAFE_NO_PAD.decode(record).map_err(|_| "decode")?;
        assert_eq!(
            Move::decode(&raw, Network::Test)?.details(),
            (old.id(), new.id(), 10)
        );
        Ok(())
    }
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
