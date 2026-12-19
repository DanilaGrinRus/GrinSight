use super::*;

/// Compare only the relay subset the user chose, in configured order.
pub(super) fn ordered(selected: &[String], available: &[&str]) -> bool {
    let mut it = available.iter();
    !selected.is_empty() && selected.iter().all(|url| it.any(|s| *s == url))
}

fn current(
    wallet: &OpenWallet,
    display: &Display,
    saved: &Channels,
    allowed: &[&str],
) -> Result<bool> {
    if !ordered(&saved.relays, allowed)
        || hex::encode(saved.signing) != display.glaux.0
        || recipient(&display.glaux.1)? != saved.encryption
    {
        return Ok(false);
    }
    let nostr = query(wallet, "paycore.identity.get")?;
    if nostr.get("public").is_some_and(Value::is_null) || key_hex(&nostr, "public")? != saved.nostr
    {
        return Ok(false);
    }
    if let Some(address) = saved.grin {
        if address != key_hex(&query(wallet, "paycore.address")?, "address")? {
            return Ok(false);
        }
    }
    if let Some(address) = saved.i2p {
        if address != destination(&query(wallet, "host.glaux.status")?)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn show(host: &Host, wallet: &OpenWallet, personal: bool, renew: bool) -> Result<Value> {
    if !personal && renew {
        return Err("no public invitations");
    }
    let locked = wallet
        .contact_display
        .lock()
        .map_err(|_| "display unavailable")?;
    let upgrade = crate::profile::contact_upgrade_required(&host.places.profile)
        .map_err(|_| "profile error")?;
    let mode = invoke(wallet, "host.chat_requests", json!({"action":"status"}))?;
    let mode = mode
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("request mode")?;
    let mut out =
        json!({"state":"missing","mode":mode,"upgrade_required":upgrade,"has_invitation":false});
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
    out["name"] = json!(c.name);
    out["serial"] = json!(card.serial().to_string());
    out["include_grin"] = json!(c.grin.is_some());
    out["include_i2p"] = json!(c.i2p.is_some());
    out["relays"] = json!(c.relays);
    match relays(host).and_then(|r| current(wallet, display, c, &r)) {
        Ok(true) => (),
        Ok(false) => {
            out["state"] = json!("changed");
            return Ok(out);
        }
        Err(_) => {
            out["state"] = json!("unavailable");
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
                "nostr":hex::encode(c.nostr),"pair":draft.cards.invitation,"renew":renew
            }),
        )?;
        let mode = reply
            .get("mode")
            .and_then(Value::as_str)
            .ok_or("request mode")?;
        out["mode"] = json!(mode);
        let state = reply
            .get("state")
            .and_then(Value::as_str)
            .ok_or("unknown presentation")?;
        let pair: Option<Permit> =
            serde_json::from_value(reply["pair"].clone()).map_err(|_| "invitation")?;
        if state == "ready" && (mode == "card") != pair.is_some() {
            return Err("invalid invitation state");
        }
        if let Some(p) = &pair {
            let mut raw = [0; 16];
            hex::decode_to_slice(&p.code, &mut raw).map_err(|_| "invalid invitation")?;
            code = Some(raw);
        }
        if draft.cards.invitation != pair {
            draft.cards.invitation = pair;
            display.persist(&wallet.lease, draft)?;
        }
        if state != "ready" {
            out["state"] = json!(state);
            return Ok(out);
        }
    }
    let (link, qr) = card.present(code)?;
    out["state"] = json!("ready");
    out["link"] = json!(link);
    out["has_invitation"] = json!(code.is_some());
    out["qr_modules"] = json!(qr.size());
    Ok(out)
}

#[test]
fn relay_order_and_exact_urls_are_checked_before_showing_a_card() {
    let selected = ["wss://a".to_owned(), "wss://c".to_owned()];
    assert!(ordered(&selected, &["wss://a", "wss://b", "wss://c"]));
    assert!(!ordered(&selected, &["wss://c", "wss://a"]));
    assert!(!ordered(&selected, &["wss://a", "wss://c.test"]));
}
