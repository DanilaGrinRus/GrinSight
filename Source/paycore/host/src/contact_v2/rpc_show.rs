use super::*;

/// Compare only the relay subset the user chose, in configured order.
pub(super) fn ordered(selected: &[String], available: &[&str]) -> bool {
    let mut it = available.iter();
    !selected.is_empty() && selected.iter().all(|url| it.any(|s| *s == url))
}

fn current(
    read: impl Fn(&str) -> Result<Value>,
    glaux: &(String, String),
    saved: &Channels,
    allowed: &[&str],
) -> Result<bool> {
    if !ordered(&saved.relays, allowed)
        || hex::encode(saved.signing) != glaux.0
        || recipient(&glaux.1)? != saved.encryption
    {
        return Ok(false);
    }
    let nostr = read("paycore.identity.get")?;
    if nostr.get("public").is_some_and(Value::is_null) || key_hex(&nostr, "public")? != saved.nostr
    {
        return Ok(false);
    }
    if let Some(address) = saved.grin {
        if address != key_hex(&read("paycore.address")?, "address")? {
            return Ok(false);
        }
    }
    if let Some(address) = saved.i2p {
        if address != destination(&read("host.glaux.status")?)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn show(
    host: &Host,
    wallet: &OpenWallet,
    personal: bool,
    rotate: Option<&str>,
) -> Result<Value> {
    if !personal && rotate.is_some() {
        return Err("no public invitations");
    }
    let locked = wallet
        .contact_display
        .lock()
        .map_err(|_| "display unavailable")?;
    let upgrade = crate::profile::contact_upgrade_required(&host.places.profile)
        .map_err(|_| "profile error")?;
    let requests = invoke(wallet, "host.chat_requests", json!({"action":"status"}))?;
    let mode = requests
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("request mode")?;
    let mut out = json!({
        "state": "missing", "mode": mode, "upgrade_required": upgrade,
        "has_invitation": false, "unlimited": false, "previous_invalid": false, "handle": ""
    });
    let Some(display) = locked.as_ref() else {
        return Ok(out);
    };
    if upgrade {
        return Err("profile changed");
    }
    let mut draft = display.read(&wallet.lease)?;
    let Some(card) =
        draft
            .cards
            .get(personal, wallet.network, draft.book.owner, draft.last_issue)?
    else {
        return Ok(out);
    };
    let c = card.channels();
    let fields = out.as_object_mut().ok_or("presentation")?;
    fields.insert("name".into(), json!(c.name));
    fields.insert("serial".into(), json!(card.serial().to_string()));
    fields.insert("include_grin".into(), json!(c.grin.is_some()));
    fields.insert("include_i2p".into(), json!(c.i2p.is_some()));
    fields.insert("relays".into(), json!(c.relays));
    // It was signed before the words were written down: the owner wants the
    // address in it, and once the words are written it goes in.
    if personal && c.grin.is_none() && requests.get("address_due").and_then(Value::as_bool) == Some(true) {
        fields.insert("include_grin".into(), json!(true));
        fields.insert("address_waits".into(), json!(true));
        if !wallet.words_due.load(std::sync::atomic::Ordering::SeqCst) {
            fields.insert("state".into(), json!("changed"));
            return Ok(out);
        }
    }
    match relays(host).and_then(|r| current(|method| query(wallet, method), &display.glaux, c, &r))
    {
        Ok(true) => (),
        Ok(false) => {
            fields.insert("state".into(), json!("changed"));
            return Ok(out);
        }
        Err(_) => {
            // all but the I2P address is as the card says; that one cannot be read now
            let mut rest = c.clone();
            let asleep = rest.i2p.take().is_some()
                && relays(host).and_then(|r| current(|method| query(wallet, method), &display.glaux, &rest, &r)) == Ok(true);
            fields.insert("only_i2p_unknown".into(), json!(asleep));
            fields.insert("state".into(), json!("unavailable"));
            return Ok(out);
        }
    }
    let mut code = None;
    if personal {
        let reply = invoke(
            wallet,
            "host.contact_mail",
            json!({
                "action":"presentation","operation":display.operation(&card),
                "nostr":hex::encode(c.nostr),"pair":draft.cards.invitation,"expected_handle":rotate
            }),
        )?;
        let mode = reply
            .get("mode")
            .and_then(Value::as_str)
            .ok_or("request mode")?;
        fields.insert("mode".into(), json!(mode));
        let state = reply
            .get("state")
            .and_then(Value::as_str)
            .ok_or("unknown presentation")?;
        let pair: Option<Permit> = match reply.get("pair") {
            None | Some(Value::Null) => None,
            Some(value) => Some(serde_json::from_value(value.clone()).map_err(|_| "invitation")?),
        };
        if state == "ready" && (mode == "card") != pair.is_some() {
            return Err("invalid invitation state");
        }
        if let Some(p) = &pair {
            fields.insert("handle".into(), json!(p.handle));
            fields.insert("unlimited".into(), json!(true));
            let invalid = reply.get("previous_invalid").and_then(Value::as_bool) == Some(true);
            fields.insert("previous_invalid".into(), json!(invalid));
            let mut raw = [0; 16];
            hex::decode_to_slice(&p.code, &mut raw).map_err(|_| "invalid invitation")?;
            code = Some(raw);
        }
        if draft.cards.invitation != pair {
            draft.cards.invitation = pair;
            display.persist(&wallet.lease, draft)?;
        }
        if state != "ready" {
            fields.insert("state".into(), json!(state));
            return Ok(out);
        }
    }
    let (link, qr) = card.present(code)?;
    fields.insert("state".into(), json!("ready"));
    fields.insert("link".into(), json!(link));
    fields.insert("has_invitation".into(), json!(code.is_some()));
    fields.insert("qr_modules".into(), json!(qr.size()));
    Ok(out)
}

/// What stands between the owner and a card to give.
pub(super) enum Mine {
    Ready(Card),
    /// "name": nobody has said yet how to sign it. "time": the wallet does not
    /// know the time yet. Or a state of `show`.
    Not(String),
}

/// The card the owner gives to a person. An outdated one is signed anew with
/// what it said; the first one takes the name given here. The address in I2P
/// goes in only where the owner has put it: it tells when they are online.
pub(super) fn mine(host: &Host, wallet: &OpenWallet, name: Option<&str>) -> Result<Mine> {
    let shown = show(host, wallet, true, None)?;
    let state = shown.get("state").and_then(Value::as_str).ok_or("presentation")?;
    let said = |field: &str| shown.get(field).and_then(Value::as_bool) == Some(true);
    let (name, grin, i2p) = match state {
        "ready" => return saved(wallet).map(Mine::Ready),
        "unavailable" if said("only_i2p_unknown") => return saved(wallet).map(Mine::Ready),
        "changed" => (shown.get("name").and_then(Value::as_str).ok_or("presentation")?, said("include_grin"), said("include_i2p")),
        "missing" => match name {
            Some(name) => (name, true, false),
            None => return Ok(Mine::Not("name".into())),
        },
        other => return Ok(Mine::Not(other.into())),
    };
    if instant_ms(&query(wallet, "paycore.wallet.chain_status")?).is_err() {
        return Ok(Mine::Not("time".into()));
    }
    let i2p = i2p && query(wallet, "host.glaux.status").and_then(|status| destination(&status)).is_ok();
    let relays = relays(host)?.into_iter().take(3).map(str::to_owned).collect();
    issue(host, wallet, Issue {
        password: None, name: name.to_owned(), relays, audience: Visibility::Personal,
        include_i2p: i2p, include_grin: grin, confirm_upgrade: false,
    })?;
    saved(wallet).map(Mine::Ready)
}

fn saved(wallet: &OpenWallet) -> Result<Card> {
    let locked = wallet.contact_display.lock().map_err(|_| "display unavailable")?;
    let draft = locked.as_ref().ok_or(super::super::vault::CLOSED)?.read(&wallet.lease)?;
    draft.cards.get(true, wallet.network, draft.book.owner, draft.last_issue)?.ok_or("presentation")
}

/// The owner's card with a new code for one person. Each call is another
/// person: the same link given to two would make each doubt the other.
pub(super) fn share(host: &Host, wallet: &OpenWallet, purpose: super::super::Mark, name: Option<&str>) -> Result<Value> {
    let requests = invoke(wallet, "host.chat_requests", json!({"action":"status"}))?;
    // Without a message key nothing is off: there is nobody to answer yet.
    if requests.get("ready").and_then(Value::as_bool) != Some(true) {
        return Ok(json!({"state":"nostr"}));
    }
    if requests.get("mode").and_then(Value::as_str) == Some("off") {
        return Ok(json!({"state":"off"}));
    }
    let card = match mine(host, wallet, name)? {
        Mine::Ready(card) => card,
        Mine::Not(state) => return Ok(json!({"state":state})),
    };
    let answer = invoke(wallet, "host.chat_requests", json!({"action":"share","purpose":purpose}))?;
    let issued = answer.get("issued").ok_or("no code")?;
    let mut code = [0; 16];
    hex::decode_to_slice(issued.get("code").and_then(Value::as_str).ok_or("no code")?, &mut code).map_err(|_| "code")?;
    let (link, qr) = card.present(Some(code))?;
    Ok(json!({"state":"ready","name":card.channels().name,"link":link,"qr_modules":qr.size(),
        "id":issued.get("id"),"until":issued.get("until"),"lasts":issued.get("lasts")}))
}

#[test]
fn check_exact_enabled_channels_and_distinguish_unavailable_i2p() -> Result<()> {
    let live = crate::contact_v2::tests::channels()?;
    let glaux = (
        hex::encode(live.signing),
        bech32::encode("age", live.encryption.to_base32(), Variant::Bech32).map_err(|_| "age")?,
    );
    let read = |method: &str| match method {
        "paycore.identity.get" => Ok(json!({"public":hex::encode(live.nostr)})),
        "paycore.address" => Ok(json!({"address":hex::encode(live.grin.ok_or("grin")?)})),
        "host.glaux.status" => Ok(json!({"i2p_state":"ready","i2p":format!("{}.b32.i2p",
            data_encoding::BASE32_NOPAD.encode(&live.i2p.ok_or("i2p")?).to_ascii_lowercase())})),
        _ => Err("wrong method"),
    };
    let allowed = ["wss://relay.test"];
    assert!(current(read, &glaux, &live, &allowed)?);
    for field in 0..5 {
        let mut edited = live.clone();
        match field {
            0 => edited.signing = [3; 32],
            1 => edited.encryption = [3; 32],
            2 => edited.grin = Some([3; 32]),
            3 => edited.i2p = Some([3; 32]),
            _ => edited.nostr = [3; 32],
        }
        assert!(!current(read, &glaux, &edited, &allowed)?);
    }
    let offline = |method: &str| {
        if method == "host.glaux.status" {
            Ok(json!({"i2p_state":"connecting"}))
        } else {
            read(method)
        }
    };
    assert!(current(offline, &glaux, &live, &allowed).is_err());
    let mut public = live.clone();
    public.i2p = None;
    public.grin = None;
    assert!(current(
        |method| if method == "paycore.identity.get" {
            read(method)
        } else {
            Err("unused field")
        },
        &glaux,
        &public,
        &allowed
    )?);
    Ok(())
}

#[test]
fn relay_order_and_exact_urls_are_checked_before_showing_a_card() {
    let selected = ["wss://a".to_owned(), "wss://c".to_owned()];
    assert!(ordered(&selected, &["wss://a", "wss://b", "wss://c"]));
    assert!(!ordered(&selected, &["wss://c", "wss://a"]));
    assert!(!ordered(&selected, &["wss://a", "wss://c.test"]));
}
