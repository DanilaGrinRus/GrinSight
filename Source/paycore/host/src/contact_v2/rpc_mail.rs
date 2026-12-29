use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    link: String,
    own_link: String,
    code: String,
    #[serde(default)]
    password: Option<Secret>,
    confirm_send: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    id: String,
    link: String,
    #[serde(default)]
    password: Option<Secret>,
    own_link: String,
    confirm_upgrade: bool,
    #[serde(default)]
    merge_token: String,
    accept: bool,
}

fn require_nostr(host: &Host) -> Result<()> {
    let status = host.transport_status();
    if !status
        .get("chat_relay_count")
        .and_then(Value::as_u64)
        .is_some_and(|n| n > 0)
    {
        return Err("Nostr unavailable; use mutual QR");
    }
    Ok(())
}

fn check_own_nostr(wallet: &OpenWallet, card: &Card) -> Result<()> {
    if card.channels().nostr != key_hex(&query(wallet, "paycore.identity.get")?, "public")? {
        return Err("stale Nostr identity");
    }
    Ok(())
}

fn outgoing(draft: &Draft, id: [u8; 16], peer: Key) -> Result<Option<Outbound>> {
    Ok(draft
        .outgoing()?
        .into_iter()
        .find(|q| q.id == id && q.peer == peer))
}

fn submit(wallet: &OpenWallet, item: Outbound, code: &str, id: &str) -> Result<()> {
    let npub = fly_paycore_wallet::npub_encode(&item.nostr).map_err(|_| "recipient")?;
    invoke(
        wallet,
        "host.contact_mail",
        json!({"action":"submit","npub":npub,"code":code,"id":id,"body":URL_SAFE_NO_PAD.encode(item.bytes)}),
    )?;
    Ok(())
}

pub(super) fn send(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Send = request(line)?;
    if !p.confirm_send {
        return Err("confirm introduction and code");
    }
    introduce(host, wallet, &p.link, &p.own_link, p.code, p.password.as_ref())?;
    Ok(json!({"queued":true}))
}

/// Queue the owner's card for the person of `link`. The caller has the owner's word.
pub(super) fn introduce(host: &Host, wallet: &OpenWallet, link: &str, own_link: &str, code: String, password: Option<&Secret>) -> Result<()> {
    require_nostr(host)?;
    if !code.is_empty() && !crate::chat_requests::valid_id(&code) {
        return Err("confirm introduction and code");
    }
    let own = Card::parse(own_link, wallet.network)?;
    let (peer, invitation) = Card::parse_invitation(link, wallet.network)?;
    let code = match invitation {
        Some(_) if !code.is_empty() => return Err("duplicate invitation code"),
        Some(raw) => hex::encode(raw),
        None => code,
    };
    check_own_nostr(wallet, &own)?;
    let session = (wallet.network, wallet.instance);
    let ask = |_: &Keys, draft: &mut Draft| {
        let id = draft.request(own, &peer)?;
        outgoing(draft, id, peer.id())?.ok_or("outgoing request")
    };
    let item = match password {
        Some(password) => super::super::vault::with_lease(
            &wallet.lease, password.0.as_bytes(), host.setup.kdf_min_log_n, session, false, ask),
        None => super::super::vault::unlocked(&wallet.lease, &wallet.contact_display, session, ask),
    }?;
    submit(wallet, item, &code, "")
}

pub(super) fn inbox(wallet: &OpenWallet) -> Result<Value> {
    let raw = invoke(wallet, "host.contact_mail", json!({"action":"inbox"}))?;
    let rows = raw
        .get("incoming")
        .and_then(Value::as_array)
        .ok_or("mail unavailable")?;
    let mut incoming = Vec::new();
    for row in rows {
        incoming.push(json!({"id":row.get("id"),"reply":row.get("reply"),"link":row.get("link")}));
    }
    Ok(json!({"incoming":incoming}))
}

pub(super) fn decide(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Decision = request(line)?;
    let raw = invoke(wallet, "host.contact_mail", json!({"action":"inbox"}))?;
    let row = raw
        .get("incoming")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter().find(|v| {
                v.get("id").and_then(Value::as_str) == Some(&p.id)
                    && v.get("link").and_then(Value::as_str) == Some(&p.link)
            })
        })
        .ok_or("request changed")?;
    let close = || {
        invoke(
            wallet,
            "host.contact_mail",
            json!({"action":"close","id":p.id}),
        )
    };
    if !p.accept {
        match &p.password {
            Some(password) => {
                host.profile_for_session(password.0.as_bytes()).map_err(|_| "profile authentication")?;
            }
            None => opened(wallet)?,
        }
        close()?;
        return Ok(json!({"accepted":false}));
    }
    let sender = key_hex(row, "sender")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(row.get("body").and_then(Value::as_str).ok_or("packet")?)
        .map_err(|_| "packet encoding")?;
    let event = Introduction::envelope(&bytes, wallet.network, sender)?;
    if event.sender().link() != p.link {
        return Err("contact changed");
    }
    let own = if event.is_reply() {
        None
    } else {
        require_nostr(host)?;
        let card = Card::parse(&p.own_link, wallet.network)?;
        check_own_nostr(wallet, &card)?;
        Some(card)
    };
    let sender_card = Card::parse(&p.link, wallet.network)?;
    let result = super::super::slot::change(
        host,
        wallet,
        p.password.as_ref(),
        p.confirm_upgrade,
        move |keys, draft, bridge| {
            let identity = &keys.identity;
            let known = connect::known(draft, event.sender())?;
            let old = legacy::approved(bridge, event.sender(), keys, &p.merge_token, &known)?;
            let merge = !p.merge_token.is_empty();
            draft.receive_with_merge(identity, &bytes, sender, &old, merge)?;
            if event.is_reply() {
                let behind = address_behind(draft, event.sender(), bridge)?;
                return Ok((None, behind, connect::reserve(draft, event.sender(), bridge)));
            }
            let peer = event.sender().id();
            let id = event.request_id();
            draft.decide(identity, peer, id, own, &old, merge)?;
            let response = outgoing(draft, id, peer)?.ok_or("missing response")?;
            let behind = address_behind(draft, event.sender(), bridge)?;
            Ok((Some(response), behind, connect::reserve(draft, event.sender(), bridge)))
        },
    )?;
    let (response, behind, open) = result;
    if let Some(response) = response {
        submit(wallet, response, "", &p.id)?;
    } else {
        close()?;
    }
    connect::finish(wallet, json!({"accepted":true,"address_behind":behind}), open.then_some(sender_card))
}
