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
    password: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    id: String,
    password: Secret,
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
        &p.password,
        false,
        move |_, draft, secrets, bridge| {
            let old = legacy::approved(bridge, &card, secrets, "")?;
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
    let book = active_book(host, wallet, &p.password)?.ok_or("no active contacts")?;
    let words = book.words(id)?;
    let person = book.lookup(id)?.ok_or("unknown contact")?;
    Ok(json!({"words":words,"moved":person.moved,"checked":person.checked}))
}

pub(super) fn compare(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Compare = request(line)?;
    let id = key_id(&p.id)?;
    super::super::slot::change(host, wallet, &p.password, false, move |_, draft, _, _| {
        if draft.book().words(id)?.as_slice() != p.words.as_slice() {
            return Err("check words changed");
        }
        draft.book().compared(id, p.confirmed)?;
        Ok(json!({"checked":p.confirmed}))
    })
}
