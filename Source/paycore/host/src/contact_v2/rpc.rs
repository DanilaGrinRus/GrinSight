//! Opt-in host boundary. Card previews never accept, publish or start network
//! operations. Channel evidence comes exclusively from the unlocked host.
#[path = "rpc_actions.rs"]
mod actions;
#[path = "rpc_connect.rs"]
mod connect;
#[path = "rpc_show.rs"]
mod display;
#[path = "rpc_legacy.rs"]
mod legacy;
#[path = "rpc_mail.rs"]
mod mail;
#[cfg(test)]
pub(super) use mail::only_the_address_is_new;
pub(crate) use mail::{add_the_address, by_itself, tell_the_address, NOT_ONLY_THE_ADDRESS};
#[path = "rpc_routes.rs"]
mod routes;
#[path = "rpc_saved.rs"]
mod saved;
use super::*;
use crate::{bad_params, fail, Host, HostFail, OpenWallet, Secret};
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
    #[serde(default)]
    password: Option<Secret>,
    confirm_mutual: bool,
    confirm_upgrade: bool,
    #[serde(default)]
    merge_token: String,
}

pub(super) fn recipient(text: &str) -> Result<Key> {
    let (hrp, words, variant) = bech32::decode(text).map_err(|_| "GlauxMail recipient")?;
    if hrp != "age" || variant != Variant::Bech32 {
        return Err("GlauxMail recipient format");
    }
    Vec::<u8>::from_base32(&words)
        .map_err(|_| "recipient key")?
        .try_into()
        .map_err(|_| "recipient length")
}
/// Whether a working contact of this person still has another address than the
/// card: it keeps its own until the owner changes it.
fn address_behind(draft: &mut Draft, card: &Card, bridge: &crate::HostBridge) -> Result<bool> {
    let saved = draft.book().lookup(card.id())?.ok_or("contact unavailable")?;
    let c = card.channels();
    Ok(c.grin.is_some() && bridge.core().contacts().iter()
        .any(|known| saved.references.contains(&known.key) && known.address.is_some() && known.address != c.grin))
}
fn accept_qr(host: &Host, wallet: &OpenWallet, p: AcceptQr) -> Result<Value> {
    if !p.confirm_mutual {
        return Err("mutual QR confirmation required");
    }
    let card = Card::parse(&p.link, wallet.network)?;
    super::slot::change(
        host,
        wallet,
        p.password.as_ref(),
        p.confirm_upgrade,
        move |keys, draft, bridge| {
            let own = connect::known(draft, &card)?;
            let old = legacy::approved(bridge, &card, keys, &p.merge_token, &own)?;
            draft
                .book()
                .accept(&card, Evidence::MutualQr, &old, !p.merge_token.is_empty())?;
            let checked = draft
                .book()
                .lookup(card.id())?
                .ok_or("contact unavailable")?
                .checked;
            let behind = address_behind(draft, &card, bridge)?;
            let open = connect::reserve(draft, &card, bridge);
            Ok((json!({"id":hex::encode(card.id()), "checked":checked,"accepted":true,"address_behind":behind}), open.then_some(card)))
        },
    )
    .and_then(|(answer, card)| connect::finish(wallet, answer, card))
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

fn key_id(text: &str) -> Result<Key> {
    let mut id = [0; 32];
    hex::decode_to_slice(text, &mut id).map_err(|_| "identity format")?;
    if hex::encode(id) != text {
        return Err("identity format");
    }
    Ok(id)
}

fn propose(p: Proposal, identity: &Identity, time: u64) -> Result<Value> {
    if !p.confirm_identity_only || p.from != hex::encode(identity.id()) {
        return Err("confirm move source");
    }
    let to = key_id(&p.to).map_err(|_| "move target format")?;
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
    #[serde(default)]
    password: Option<Secret>,
    name: String,
    relays: Vec<String>,
    audience: Visibility,
    include_i2p: bool,
    include_grin: bool,
    confirm_upgrade: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Share {
    purpose: super::Mark,
    /// How the owner is to be called, where no card says it yet.
    name: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Show {
    audience: Visibility,
    #[serde(default)]
    new_invitation: bool,
    expected_handle: Option<String>,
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

/// Whether the window may act for the owner with no password.
fn opened(wallet: &OpenWallet) -> Result<()> {
    let display = wallet.contact_display.lock().map_err(|_| "display unavailable")?;
    display.as_ref().map(|_| ()).ok_or(super::vault::CLOSED)
}

fn active_book(host: &Host, wallet: &OpenWallet, password: Option<&Secret>) -> Result<Option<Book>> {
    let Some(password) = password else {
        let display = wallet.contact_display.lock().map_err(|_| "display unavailable")?;
        return display.as_ref().map(|open| open.read(&wallet.lease).map(|draft| draft.book)).transpose();
    };
    let opened = host
        .opened_for_session(password.0.as_bytes())
        .map_err(|_| "profile authentication")?;
    opened
        .contact_generation()
        .map(|generation| super::vault::read_active(&wallet.lease, &opened.secrets, generation))
        .transpose()
}

const ENCODED_MOVE_LEN: usize = 274;

fn move_to_card(encoded: &str, network: Network, card: &Card) -> Result<Move> {
    if encoded.len() != ENCODED_MOVE_LEN {
        return Err("move length");
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| "move encoding")?;
    let movement = Move::decode(&bytes, network)?;
    if !movement.matches(card) {
        return Err("move destination mismatch");
    }
    Ok(movement)
}

fn preview(data: Preview, network: Network) -> Result<(Card, Value)> {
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
        let (from, to, time) = move_to_card(&encoded, network, &card)?.details();
        let object = result.as_object_mut().ok_or("preview")?;
        object.insert(
            "move".into(),
            json!({"from":hex::encode(from),"to":hex::encode(to),"time":time}),
        );
    }
    Ok((card, result))
}

fn relays(host: &Host) -> Result<Vec<&str>> {
    let nostr = host
        .places
        .nostr
        .as_ref()
        .filter(|n| !n.launcher.invalid_preferences)
        .ok_or("relay settings unavailable")?;
    // the tests have a folder in place of a relay, and a card cannot name one
    #[cfg(feature = "test-chain")]
    if nostr.launcher.relay.starts_with("dir:") {
        return Ok(vec!["wss://relay.test"]);
    }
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
    if !display::ordered(&p.relays, &allowed) {
        return Err("select a configured relay");
    }
    let session = (wallet.network, wallet.instance);
    let words_due = wallet.words_due.load(std::sync::atomic::Ordering::SeqCst);
    let address = p.include_grin;
    let sign = |keys: &Keys, draft: &mut Draft| {
            let (identity, glaux) = (&keys.identity, &keys.glaux);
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
            // No address is given away before the words are written down.
            let grin = if p.include_grin && !words_due {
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
            draft.cards.put(&card, audience);
            Ok(())
    };
    match &p.password {
        Some(password) => super::vault::with_display(
            &wallet.lease, password.0.as_bytes(), host.setup.kdf_min_log_n, session,
            p.confirm_upgrade, Some(&wallet.contact_display), sign),
        None => super::vault::unlocked(&wallet.lease, &wallet.contact_display, session, sign),
    }?;
    if audience == Audience::Personal && (words_due || !address) {
        // The next card gets what this one had to go without, and those who
        // have this one are told. The worker takes the mark off when it does,
        // and a card the owner wants without the address takes it off at once.
        invoke(wallet, "host.chat_requests", json!({"action":"address_due","on":address}))?;
    }
    display::show(host, wallet, audience == Audience::Personal, None)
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
        "add" => connect::add(host, wallet, line),
        "request" => mail::send(host, wallet, line).map_err(bad_params),
        "inbox" => mail::inbox(wallet).map_err(bad_params),
        "decide" => mail::decide(host, wallet, line).map_err(bad_params),
        "relays" => Ok(json!({"relays":relays(host).map_err(bad_params)?})),
        "preview" => {
            let input: Preview = request(line).map_err(bad_params)?;
            let (card, mut response) = preview(input, wallet.network).map_err(bad_params)?;
            legacy::preview(wallet, &card, &mut response).map_err(bad_params)?;
            let upgrade = crate::profile::contact_upgrade_required(&host.places.profile)?;
            if !upgrade {
                saved::preview(wallet, &card, &mut response).map_err(bad_params)?;
                saved::mover(wallet, &mut response).map_err(bad_params)?;
            }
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
        "show" => {
            let p: Show = request(line).map_err(bad_params)?;
            display::show(
                host,
                wallet,
                matches!(p.audience, Visibility::Personal),
                match (p.new_invitation, p.expected_handle.as_deref()) {
                    (false, None | Some("")) => None,
                    (true, Some(handle)) if handle.len() == 32 => Some(handle),
                    _ => return Err(bad_params("confirm the personal code to replace")),
                },
            )
            .map_err(bad_params)
        }
        "share" => {
            let p: Share = request(line).map_err(bad_params)?;
            display::share(host, wallet, p.purpose, p.name.as_deref()).map_err(bad_params)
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
    fn preview_keeps_the_invitation_outside_the_signed_move_target() -> Result<()> {
        use crate::contact_v2::tests::{card, profile};
        let old = Identity::from_profile(&profile(7))?;
        let new = Identity::from_profile(&profile(8))?;
        let movement = new.countersign(&old.propose(new.id(), 10)?)?;
        let input = |link| Preview {
            link,
            record: Some(URL_SAFE_NO_PAD.encode(movement.bytes())),
        };
        let target = card(8)?;
        let (link, _) = target.present(Some([3; 16]))?;
        let (parsed, response) = preview(input(link), Network::Test)?;
        assert_eq!(parsed.link(), target.link());
        assert_eq!(response.get("has_invitation"), Some(&json!(true)));
        assert_eq!(
            response.pointer("/move/to"),
            Some(&json!(hex::encode(target.id())))
        );
        assert_eq!(
            preview(input(card(7)?.link()), Network::Test).err(),
            Some("move destination mismatch")
        );
        Ok(())
    }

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
        let input = json!({"method":"host.contact_v2.issue","params":{"password":"fixture","name":"A","relays":["wss://relay.test"],"audience":"public","include_i2p":false,"include_grin":false,"confirm_upgrade":true}});
        assert!(request::<Issue>(&input.to_string()).is_ok());
        let mut bad = input;
        if let Some(p) = bad.get_mut("params").and_then(Value::as_object_mut) {
            p.insert("nostr".into(), json!("other"));
        }
        assert!(request::<Issue>(&bad.to_string()).is_err());
    }
}
