use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyMove {
    link: String,
    record: String,
    password: Secret,
    confirm_move: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Words {
    id: String,
    #[serde(default)]
    password: Option<Secret>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    id: String,
    #[serde(default)]
    password: Option<Secret>,
    words: [String; 6],
    confirmed: bool,
}

pub(super) fn apply_move(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: ApplyMove = request(line)?;
    if !p.confirm_move || p.record.len() != ENCODED_MOVE_LEN {
        return Err("confirm verified relocation");
    }
    let card = Card::parse(&p.link, wallet.network)?;
    let movement = move_to_card(&p.record, wallet.network, &card)?;
    super::super::slot::change(
        host,
        wallet,
        Some(&p.password),
        false,
        move |keys, draft, bridge| {
            let (source, ..) = movement.details();
            let own = draft.book().lookup(source)?.map(|person| person.references.to_vec()).unwrap_or_default();
            let old = legacy::approved(bridge, &card, keys, "", &own)?;
            draft.book().relocate(&movement, &card, &old)?;
            let row = draft.book().lookup(card.id())?.ok_or("missing target")?;
            if row.card.id() != card.id() {
                return Err("superseded move");
            }
            Ok(json!({"id":hex::encode(card.id()),"moved":row.moved,"checked":row.checked}))
        },
    )
}

pub(super) fn words(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Words = request(line)?;
    let id = key_id(&p.id)?;
    let book = active_book(host, wallet, p.password.as_ref())?.ok_or("no active contacts")?;
    let words = book.words(id)?;
    let person = book.lookup(id)?.ok_or("unknown contact")?;
    Ok(json!({"words":words,"moved":person.moved,"checked":person.checked}))
}

pub(super) fn compare(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Compare = request(line)?;
    let id = key_id(&p.id)?;
    let confirmed = p.confirmed;
    let mut answer = super::super::slot::change(host, wallet, p.password.as_ref(), false, move |_, draft, bridge| {
        if draft.book().words(id)?.as_slice() != p.words.as_slice() {
            return Err("check words changed");
        }
        draft.book().compared(id, p.confirmed)?;
        let person = draft.book().lookup(id)?.ok_or("unknown contact")?;
        let marked: Vec<String> = bridge.core().contacts().iter()
            .filter(|c| c.checked && person.references.contains(&c.key)).map(|c| hex::encode(c.key)).collect();
        Ok(json!({"checked":p.confirmed,"marked":marked}))
    })?;
    let marked = answer.as_object_mut().and_then(|fields| fields.remove("marked"));
    if confirmed {
        // The mark is saved and counts. At worst an earlier "differ" stays beside it.
        let _ = invoke(wallet, "host.chat_requests", json!({"action":"agreed","person":hex::encode(id)}));
    } else {
        // Said first: whatever fails after it, nothing is accepted by itself.
        invoke(wallet, "host.chat_requests", json!({"action":"unproved","person":hex::encode(id)}))?;
        // The words differ: the owner's earlier check of the working contact
        // does not keep the mark alive.
        for key in marked.iter().filter_map(Value::as_array).flatten() {
            invoke(wallet, "paycore.contacts.check", json!({"key":key,"on":false}))?;
        }
    }
    Ok(answer)
}
