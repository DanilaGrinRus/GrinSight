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

fn key_id(text: &str) -> Result<Key> {
    let mut id = [0; 32];
    hex::decode_to_slice(text, &mut id).map_err(|_| "identity format")?;
    if hex::encode(id) != text {
        return Err("identity format");
    }
    Ok(id)
}

pub(super) fn apply_move(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: ApplyMove = request(line)?;
    if !p.confirm_move || p.record.len() != 274 {
        return Err("confirm verified relocation");
    }
    let card = Card::parse(&p.link, wallet.network)?;
    let raw = URL_SAFE_NO_PAD
        .decode(&p.record)
        .map_err(|_| "move encoding")?;
    let movement = Move::decode(&raw, wallet.network)?;
    if !movement.matches(&card) {
        return Err("move destination mismatch");
    }
    super::super::vault::with_lease(
        &wallet.lease,
        p.password.0.as_bytes(),
        host.setup.kdf_min_log_n,
        (wallet.network, wallet.instance),
        false,
        |_, draft, secrets| {
            let old = legacy::approved(wallet, &card, secrets, "")?;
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
    let profile = host
        .opened_for_session(p.password.0.as_bytes())
        .map_err(|_| "profile authentication")?;
    let generation = profile.contact_generation().ok_or("no active contacts")?;
    let book = super::super::vault::read_active(&wallet.lease, &profile.secrets, generation)?;
    let words = book.words(id)?;
    let person = book.lookup(id)?.ok_or("unknown contact")?;
    Ok(json!({"words":words,"moved":person.moved,"checked":person.checked}))
}

pub(super) fn compare(host: &Host, wallet: &OpenWallet, line: &str) -> Result<Value> {
    let p: Compare = request(line)?;
    let id = key_id(&p.id)?;
    super::super::vault::with_lease(
        &wallet.lease,
        p.password.0.as_bytes(),
        host.setup.kdf_min_log_n,
        (wallet.network, wallet.instance),
        false,
        |_, draft, _| {
            if draft.book().words(id)?.as_slice() != p.words.as_slice() {
                return Err("check words changed");
            }
            draft.book().compared(id, p.confirmed)?;
            Ok(json!({"checked":p.confirmed}))
        },
    )
}
