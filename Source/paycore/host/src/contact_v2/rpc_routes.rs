use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    password: Secret,
    id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enable {
    password: Secret,
    id: String,
    serial: String,
    confirm_enable: bool,
}

fn activation(line: &str) -> Result<(Secret, Key, u64)> {
    let p: Enable = request(line)?;
    if !p.confirm_enable {
        return Err("confirm contact activation");
    }
    let id = key_id(&p.id)?;
    let serial = p.serial.parse::<u64>().map_err(|_| "invalid issue")?;
    Ok((p.password, id, serial))
}

pub(super) fn list(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Authorize = request(line)?;
    let Some(book) = active_book(host, wallet, &p.password)? else {
        return Ok(json!({"contacts":[],"truncated":false}));
    };
    let rows = book.summaries(512)?;
    Ok(json!({"contacts":rows,"truncated":book.rows.len()>512}))
}

pub(super) fn routes(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Inspect = request(line)?;
    let id = key_id(&p.id)?;
    let book = active_book(host, wallet, &p.password)?.ok_or("no contacts")?;
    let person = book.lookup(id)?.ok_or("unknown person")?;
    if person.card.id() != id {
        return Err("retired person");
    }
    let c = person.card.channels();
    let key = hex::encode(c.nostr);
    let signing = hex::encode(c.signing);
    let mut conflict = false;
    let mut nostr = false;
    let mut glaux = false;
    let current = query(wallet, "paycore.contacts.list")?;
    for contact in current
        .get("contacts")
        .and_then(Value::as_array)
        .ok_or("contacts unavailable")?
    {
        let reference = contact
            .get("key")
            .and_then(Value::as_str)
            .ok_or("contact key")?;
        if reference != key && reference != signing {
            continue;
        }
        if contact.get("person_id").and_then(Value::as_str) != Some(p.id.as_str()) {
            conflict = true;
            continue;
        }
        if contact.get("channel_active").and_then(Value::as_bool) != Some(true) {
            if reference != signing
                || contact.get("person_i2p").and_then(Value::as_bool) != Some(true)
            {
                conflict = true;
            }
            continue;
        }
        match contact.get("transport").and_then(Value::as_str) {
            Some("nostr") if reference == key => nostr = true,
            Some("glaux") if reference == signing => glaux = true,
            _ => conflict = true,
        }
    }
    let can_enable_glaux = !conflict && !glaux && book.can_enable_glaux(id)?;
    Ok(
        json!({"id":p.id,"name":c.name,"serial":person.card.serial().to_string(),"moved":person.moved,
        "can_enable_glaux":can_enable_glaux,
        "checked":person.checked,"nostr":key,"glaux":signing,"active_nostr":nostr,"active_glaux":glaux,"conflict":conflict}),
    )
}

pub(super) fn enable_glaux(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let (password, id, serial) = activation(line)?;
    let (card, renewed) = super::super::slot::change(
        host,
        wallet,
        &password,
        false,
        move |_, draft, secrets, bridge| {
            let prior = draft.book().lookup(id)?.ok_or("unknown identity")?;
            let key = prior.card.channels().signing;
            let linked = prior.references.contains(&key);
            let already_enabled = draft
                .book()
                .routes()?
                .get(&key)
                .is_some_and(|route| route.i2p_only);
            let existing = bridge
                .core()
                .contacts()
                .into_iter()
                .find(|row| row.key == key);
            let renewed = existing.as_ref().is_some_and(|row| {
                row.glaux_invite.as_deref() == Some(fly_paycore_bridge::PERSON_I2P)
                    && linked
                    && !already_enabled
            });
            let card = draft.book().reserve_glaux(id, serial)?;
            let c = card.channels();
            if existing.is_some() && !renewed || c.name.trim() != c.name {
                return Err("contact already exists or invalid name");
            }
            let identity = GlauxIdentity::from_profile_root(&secrets.root)
                .map_err(|_| "GlauxMail unavailable")?;
            identity.set_person_routes(&draft.book().routes()?);
            identity
                .person_i2p(&c.signing)
                .ok_or("invalid private route")?;
            Ok((card, renewed))
        },
    )?;
    if renewed {
        return Ok(json!({"enabled":true}));
    }
    Slot::execute(wallet, move |bridge| {
        let c = card.channels();
        let own = [hex::encode(c.nostr), hex::encode(c.signing)];
        let name = crate::board_contact::name_to_save(
            &mut |method, params| crate::board::through_bridge(bridge, method, params), &hex::encode(c.signing), &own, &c.name);
        if !bridge.enable_person_i2p(c.signing, &name, c.grin) {
            return Err("contact not added");
        }
        Ok(json!({"enabled":true}))
    })
}

pub(super) fn enable(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let (password, id, serial) = activation(line)?;
    let card = super::super::slot::change(
        host,
        wallet,
        &password,
        false,
        move |_, draft, _, bridge| {
            let card = draft.book().reserve_nostr(id, serial)?;
            let c = card.channels();
            if bridge.core().has_contact(&c.nostr)
                || bridge
                    .core()
                    .identity()
                    .is_some_and(|v| v.public == c.nostr)
            {
                return Err("contact already exists");
            }
            if c.name.trim() != c.name {
                return Err("invalid display name");
            }
            Ok(card)
        },
    )?;
    // The durable reference comes first. If adding to the working address
    // book fails, no channel is active; the owner can explicitly retry.
    Slot::execute(wallet, move |bridge| {
        let c = card.channels();
        if bridge.core().has_contact(&c.nostr) {
            return Err("contact already exists");
        }
        let own = [hex::encode(c.nostr), hex::encode(c.signing)];
        let name = crate::board_contact::name_to_save(
            &mut |method, params| crate::board::through_bridge(bridge, method, params), &hex::encode(c.nostr), &own, &c.name);
        let mut params = json!({"key":hex::encode(c.nostr),"name":name,"chat_only":true});
        if let Some(address) = c.grin {
            params
                .as_object_mut()
                .ok_or("contact fields")?
                .insert("address".into(), json!(hex::encode(address)));
        }
        let command =
            json!({"jsonrpc":"2.0","id":1,"method":"paycore.contacts.add","params":params});
        let raw = bridge.call(&command.to_string());
        let value: Value = serde_json::from_str(&raw).map_err(|_| "contact save")?;
        if value.pointer("/result/added").and_then(Value::as_bool) != Some(true) {
            return Err("contact not added");
        }
        Ok(json!({"enabled":true}))
    })
}
