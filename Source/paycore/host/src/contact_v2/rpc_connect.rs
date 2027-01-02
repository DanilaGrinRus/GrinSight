//! ADR-071: a person the owner added can be written to and paid at once.
//! The six words stay the only source of the mark, and until they are compared
//! nothing this contact sends is accepted by itself (`chat_only`).
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    link: String,
    confirm_add: bool,
    /// The owner's own signed card; empty: tell the person nothing.
    #[serde(default)]
    own_link: String,
    /// The same with the card the wallet keeps, which the window need not hold.
    #[serde(default)]
    introduce: bool,
    /// How the owner is to be called, where no card says it yet.
    name: Option<String>,
    #[serde(default)]
    code: String,
    #[serde(default)]
    password: Option<Secret>,
}

fn call(bridge: &mut crate::session::HostBridge, method: &str, params: Value) -> Result<Value> {
    let command = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    let mut answer: Value = serde_json::from_str(&bridge.call(&command.to_string())).map_err(|_| "contact save")?;
    answer.get_mut("result").map(Value::take).ok_or("contact not saved")
}

/// A question to the wallet from its own worker.
pub(super) fn ask(bridge: &mut crate::session::HostBridge, method: &str) -> Result<Value> {
    call(bridge, method, json!({})).map_err(|_| "wallet status")
}

/// The name to save for a key of this card. Only the contacts the book has
/// linked with this very person may share it: the other keys in a card are the
/// word of its sender and can be those of somebody else's contact.
pub(super) fn name_for(bridge: &mut crate::session::HostBridge, card: &Card, key: &Key, name: &str) -> String {
    let person = hex::encode(card.id());
    let own: Vec<String> = crate::board::through_bridge(bridge, "paycore.contacts.list", json!({})).ok()
        .and_then(|list| list.get("contacts").and_then(Value::as_array).map(|rows| rows.iter()
            .filter(|row| row.get("person_id").and_then(Value::as_str) == Some(person.as_str()))
            .filter_map(|row| row.get("key").and_then(Value::as_str).map(str::to_owned)).collect()))
        .unwrap_or_default();
    crate::board_contact::name_to_save(
        &mut |method, params| crate::board::through_bridge(bridge, method, params), &hex::encode(key), &own, name)
}

fn create(bridge: &mut crate::session::HostBridge, card: &Card, address: Option<Key>) -> Result<bool> {
    let c = card.channels();
    if bridge.core().identity().is_some_and(|own| own.public == c.nostr) {
        return Err("this is your own card");
    }
    if c.name.trim() != c.name {
        return Err("invalid display name");
    }
    if bridge.core().has_contact(&c.nostr) {
        return Ok(false);
    }
    let name = name_for(bridge, card, &c.nostr, &c.name);
    let mut params = json!({"key":hex::encode(c.nostr),"name":name,"chat_only":true});
    if let (Some(address), Some(fields)) = (address, params.as_object_mut()) {
        fields.insert("address".into(), json!(hex::encode(address)));
    }
    let answer = call(bridge, "paycore.contacts.add", params)?;
    if answer.get("added").and_then(Value::as_bool) != Some(true) {
        return Err("contact not added");
    }
    Ok(true)
}

/// The saved contact of this key that nobody has proven yet: added by a link, a
/// card or a request, with no signed reply and no comparison since.
fn unproven(bridge: &mut crate::session::HostBridge, key: &Key) -> Result<bool> {
    let list = ask(bridge, "paycore.contacts.list")?;
    let key = hex::encode(key);
    Ok(list.get("contacts").and_then(Value::as_array).into_iter().flatten()
        .find(|row| row.get("key").and_then(Value::as_str) == Some(key.as_str()))
        .is_some_and(|row| {
            let is = |name: &str| row.get(name).and_then(Value::as_bool) == Some(true);
            is("chat_only") && !is("checked") && row.get("proof").is_none_or(Value::is_null)
        }))
}

fn set_address(bridge: &mut crate::session::HostBridge, card: &Card, row: &fly_paycore_wallet::Contact, address: Key) -> Result<()> {
    // from now on it can be paid by its name: no other contact may read the same
    let name = name_for(bridge, card, &row.key, &row.name);
    call(bridge, "paycore.contacts.set", json!({"key":hex::encode(row.key),"name":name,"address":hex::encode(address)}))?;
    Ok(())
}

fn saved(bridge: &crate::session::HostBridge, card: &Card) -> Option<fly_paycore_wallet::Contact> {
    bridge.core().contacts().into_iter().find(|row| row.key == card.channels().nostr)
}

/// Add the person of a link with everything the link names. It does not prove
/// that its Nostr key and its Grin address belong together: the chat could be
/// with the real person and the money go to somebody else. So the address is
/// told as claimed until the signed reply, and is not paid by itself.
pub(super) fn add(host: &Host, wallet: &OpenWallet, line: &str) -> std::result::Result<Value, HostFail> {
    let p: Add = request(line).map_err(bad_params)?;
    if !p.confirm_add {
        return Err(bad_params("confirm adding the contact"));
    }
    let card = Card::parse(&p.link, wallet.network).map_err(bad_params)?;
    let own_link = if p.introduce && p.own_link.is_empty() {
        match display::mine(host, wallet, p.name.as_deref()).map_err(bad_params)? {
            display::Mine::Ready(card) => card.link(),
            // the owner is asked first: nothing is added yet
            display::Mine::Not(state) if state == "name" => return Ok(json!({"added":false,"state":state})),
            // without a card to send the person is added all the same
            display::Mine::Not(_) => String::new(),
        }
    } else {
        p.own_link
    };
    let introduce = !own_link.is_empty();
    if introduce {
        // a wrong password, or a closed book, must leave nothing behind
        match &p.password {
            Some(password) => { host.profile_for_session(password.0.as_bytes())?; }
            None => opened(wallet).map_err(bad_params)?,
        }
    }
    let added = super::super::slot::Slot::execute(wallet, move |bridge| {
        let added = create(bridge, &card, card.channels().grin)?;
        if !added {
            // an earlier version left the address out; a contact that is proven, or that
            // the owner typed in, takes nothing from a mere link
            if let (Some(row), Some(address)) = (saved(bridge, &card), card.channels().grin) {
                if row.address.is_none() && unproven(bridge, &row.key)? { set_address(bridge, &card, &row, address)?; }
            }
        }
        Ok(added)
    }).map_err(bad_params)?;
    let queued = introduce
        && mail::introduce(host, wallet, &p.link, &own_link, p.code, p.password.as_ref()).is_ok();
    Ok(json!({"added":true,"new":added,"queued":queued}))
}

/// The contacts that already belong to the person of this card: they are not
/// strangers to merge with, so meeting the person again asks nothing.
pub(super) fn known(draft: &mut Draft, card: &Card) -> Result<Vec<Key>> {
    Ok(draft.book().lookup(card.id())?.map(|person| person.references.to_vec()).unwrap_or_default())
}

/// Inside the transaction that accepted a card with a proven channel. `false`
/// leaves the card saved without a working contact, as before.
pub(super) fn reserve(draft: &mut Draft, card: &Card, bridge: &crate::session::HostBridge) -> bool {
    !bridge.core().identity().is_some_and(|own| own.public == card.channels().nostr)
        && draft.book().reserve_nostr(card.id(), card.serial()).is_ok()
}

/// The working contact of an accepted card. `true` where an address that only a
/// link had named gave way to the one the person has signed.
pub(super) fn link(bridge: &mut crate::session::HostBridge, card: &Card) -> Result<bool> {
    let c = card.channels();
    if create(bridge, card, c.grin)? {
        return Ok(false);
    }
    // The address of a proven contact is changed by its owner alone.
    if let (Some(row), Some(address)) = (saved(bridge, card), c.grin) {
        let other = row.address.is_some_and(|had| had != address);
        if row.address.is_none() || other && unproven(bridge, &row.key)? {
            set_address(bridge, card, &row, address)?;
            return Ok(other);
        }
    }
    Ok(false)
}

/// After the transaction: the durable reference came first, so a failure here
/// opens no channel and accepting the card again repeats this step.
pub(super) fn finish(wallet: &OpenWallet, mut answer: Value, card: Option<Card>) -> Result<Value> {
    let linked = card.map(|card| super::super::slot::Slot::execute(wallet, move |bridge| link(bridge, &card)));
    let fields = answer.as_object_mut().ok_or("contact answer")?;
    fields.insert("connected".into(), json!(matches!(linked, Some(Ok(_)))));
    if matches!(linked, Some(Ok(true))) {
        // the saved address is the signed one now: nothing is left to warn about
        fields.insert("address_behind".into(), json!(false));
    }
    Ok(answer)
}
