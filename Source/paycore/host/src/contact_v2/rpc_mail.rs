use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Send {
    link: String,
    own_link: String,
    code: String,
    password: Secret,
    confirm_send: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    id: String,
    link: String,
    password: Secret,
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
    require_nostr(host)?;
    if !p.confirm_send
        || (!p.code.is_empty()
            && (p.code.len() != 32
                || !p
                    .code
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())))
    {
        return Err("confirm introduction and code");
    }
    let own = Card::parse(&p.own_link, wallet.network)?;
    let (peer, invitation) = Card::parse_invitation(&p.link, wallet.network)?;
    let code = match invitation {
        Some(_) if !p.code.is_empty() => return Err("duplicate invitation code"),
        Some(raw) => hex::encode(raw),
        None => p.code,
    };
    if own.channels().nostr != key_hex(&query(wallet, "paycore.identity.get")?, "public")? {
        return Err("stale Nostr identity");
    }
    let item = super::super::vault::with_lease(
        &wallet.lease,
        p.password.0.as_bytes(),
        host.setup.kdf_min_log_n,
        (wallet.network, wallet.instance),
        false,
        |_, draft, _| {
            let id = draft.request(own, &peer)?;
            draft
                .outgoing()?
                .into_iter()
                .find(|q| q.id == id && q.peer == peer.id())
                .ok_or("outgoing request")
        },
    )?;
    submit(wallet, item, &code, "")?;
    Ok(json!({"queued":true}))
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
        host.profile_for_session(p.password.0.as_bytes())
            .map_err(|_| "profile authentication")?;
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
        if card.channels().nostr != key_hex(&query(wallet, "paycore.identity.get")?, "public")? {
            return Err("stale Nostr identity");
        }
        Some(card)
    };
    let result = super::super::slot::change(
        host,
        wallet,
        &p.password,
        p.confirm_upgrade,
        move |identity, draft, secrets, bridge| {
            let old = legacy::approved(bridge, event.sender(), secrets, &p.merge_token)?;
            let merge = !p.merge_token.is_empty();
            draft.receive_with_merge(identity, &bytes, sender, &old, merge)?;
            if event.is_reply() {
                return Ok(None);
            }
            let peer = event.sender().id();
            let id = event.request_id();
            draft.decide(identity, peer, id, own, &old, merge)?;
            let response = draft
                .outgoing()?
                .into_iter()
                .find(|q| q.id == id && q.peer == peer)
                .ok_or("missing response")?;
            Ok(Some(response))
        },
    )?;
    if let Some(response) = result {
        submit(wallet, response, "", &p.id)?;
    } else {
        close()?;
    }
    Ok(json!({"accepted":true}))
}
