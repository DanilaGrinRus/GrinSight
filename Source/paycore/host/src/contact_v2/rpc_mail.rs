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
    /// Empty: the card the wallet keeps.
    #[serde(default)]
    own_link: String,
    name: Option<String>,
    #[serde(default)]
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
        Some(password) => super::super::vault::with_display(
            &wallet.lease, password.0.as_bytes(), host.setup.kdf_min_log_n, session, false, Some(&wallet.contact_display), ask),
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

/// Inside the transaction: the book takes the person and, for a request, keeps
/// the signed reply. The answer: the reply, whether a saved address is behind
/// the card, whether the channel may open.
#[allow(clippy::too_many_arguments)]
fn settle(
    keys: &Keys, draft: &mut Draft, bridge: &crate::session::HostBridge,
    event: &Introduction, bytes: &[u8], sender: Key, own: Option<Card>, merge_token: &str,
) -> Result<(Option<Outbound>, bool, bool)> {
    let known = connect::known(draft, event.sender())?;
    let old = legacy::approved(bridge, event.sender(), keys, merge_token, &known)?;
    let merge = !merge_token.is_empty();
    draft.receive_with_merge(&keys.identity, bytes, sender, &old, merge)?;
    let mut response = None;
    if !event.is_reply() {
        let (peer, id) = (event.sender().id(), event.request_id());
        draft.decide(&keys.identity, peer, id, own, &old, merge)?;
        response = Some(outgoing(draft, id, peer)?.ok_or("missing response")?);
    }
    let behind = address_behind(draft, event.sender(), bridge)?;
    Ok((response, behind, connect::reserve(draft, event.sender(), bridge)))
}

/// The card the owner shares with a person, while it still says the truth.
fn shared_card(draft: &Draft, keys: &Keys, bridge: &crate::session::HostBridge) -> Result<Card> {
    let card = draft.cards.get(true, keys.network, draft.book.owner, draft.last_issue)?.ok_or("no card to answer with")?;
    let c = card.channels();
    let nostr = bridge.core().identity().ok_or("no identity")?.public;
    let address = bridge.core().receive_address().map_err(|_| "no address")?;
    if c.nostr != nostr || c.grin.is_some_and(|own| own != address) || c.signing != keys.glaux.key() {
        return Err("the card has changed");
    }
    Ok(card)
}

/// The card of a known person changed in more than its address: the owner decides.
pub(crate) const NOT_ONLY_THE_ADDRESS: &str = "the card has changed in more than its address";

/// A person of the book whose card had no address and names one now, with the
/// same keys. The card is signed by the same identity as before.
pub(in crate::contact_v2) fn only_the_address_is_new(old: &Channels, new: &Channels) -> bool {
    // the same once more: the wallet was cut off after the book had it
    new.grin.is_some() && (old.grin.is_none() || old.grin == new.grin)
        && (old.nostr, old.signing, old.encryption) == (new.nostr, new.signing, new.encryption)
        && (new.i2p.is_none() || new.i2p == old.i2p)
}

/// The owner's card was shared before the words were written down and has no
/// address. Signs it anew with the address, and says who has the earlier one.
pub(crate) fn add_the_address(access: &super::super::Access, bridge: &mut crate::session::HostBridge) -> Result<Vec<(Key, Key)>> {
    let status = connect::ask(bridge, "paycore.wallet.chain_status")?;
    let ms = instant_ms(&status)?;
    access.change(bridge, None, |keys, draft, bridge| {
        let card = draft.cards.get(true, keys.network, draft.book.owner, draft.last_issue)?.ok_or("no card")?;
        let mut channels = card.channels().clone();
        if channels.grin.is_none() {
            channels.grin = Some(bridge.core().receive_address().map_err(|_| "no address")?);
            let card = draft.issue(&keys.identity, channels, Audience::Personal, ms)?;
            draft.cards.put(&card, Audience::Personal);
        }
        draft.book().people()
    })
}

/// The owner's card for a person who has it without the address already: the
/// body for the transport, or nothing where the person is not there any more.
pub(crate) fn tell_the_address(access: &super::super::Access, bridge: &mut crate::session::HostBridge, person: Key) -> Result<Option<(Key, String)>> {
    access.change(bridge, None, |keys, draft, bridge| {
        let Some(saved) = draft.book().lookup(person)? else { return Ok(None) };
        let peer = saved.card.clone();
        if !bridge.core().has_contact(&peer.channels().nostr) { return Ok(None); }
        let own = shared_card(draft, keys, bridge)?;
        let id = draft.request(own, &peer)?;
        let item = outgoing(draft, id, peer.id())?.ok_or("outgoing request")?;
        Ok(Some((item.nostr, URL_SAFE_NO_PAD.encode(item.bytes))))
    })
}

/// Take a person with no word of the owner: the one who answered a one-time
/// code first, or the reply to the owner's own request. Runs on the worker, and
/// only while the window is open. The same again after a crash does no harm:
/// the book knows the request by its number. The reply, if one is due.
pub(crate) fn by_itself(
    access: &super::super::Access, bridge: &mut crate::session::HostBridge, bytes: &[u8], sender: Key, friend: bool,
) -> Result<Option<String>> {
    let event = Introduction::envelope(bytes, access.session.0, sender)?;
    let contacts = bridge.core().contacts();
    if contacts.len() >= fly_paycore_wallet::MAX_CONTACTS && !contacts.iter().any(|c| c.key == event.sender().channels().nostr) {
        return Err("the address book is full");
    }
    let (response, _, open) = access.change(bridge, None, |keys, draft, bridge| {
        if friend && !draft.book().lookup(event.sender().id())?
            .is_some_and(|saved| only_the_address_is_new(saved.card.channels(), event.sender().channels()))
        {
            return Err(NOT_ONLY_THE_ADDRESS);
        }
        let own = if event.is_reply() { None } else { Some(shared_card(draft, keys, bridge)?) };
        let known = connect::known(draft, event.sender())?;
        let token = legacy::same_key(bridge, event.sender(), &known)?;
        settle(keys, draft, bridge, &event, bytes, sender, own, &token)
    })?;
    if !open {
        return Err("the channel is not open");
    }
    connect::link(bridge, event.sender())?;
    Ok(response.map(|item| URL_SAFE_NO_PAD.encode(item.bytes)))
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
        let card = if p.own_link.is_empty() {
            match display::mine(host, wallet, p.name.as_deref())? {
                display::Mine::Ready(card) => card,
                display::Mine::Not(state) => return Ok(json!({"accepted":false,"state":state})),
            }
        } else {
            Card::parse(&p.own_link, wallet.network)?
        };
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
            settle(keys, draft, bridge, &event, &bytes, sender, own, &p.merge_token)
        },
    )?;
    let (response, behind, open) = result;
    if let Some(response) = response {
        submit(wallet, response, "", &p.id)?;
    } else {
        close()?;
    }
    let link = sender_card.link();
    let answer = connect::finish(wallet, json!({"accepted":true,"address_behind":behind}), open.then_some(sender_card))?;
    if answer.get("connected").and_then(Value::as_bool) == Some(true) {
        // Without it the person is a contact like any other: no reason to say it failed.
        let _ = invoke(wallet, "host.contact_mail", json!({"action":"proved","id":p.id,"link":link}));
    }
    Ok(answer)
}
