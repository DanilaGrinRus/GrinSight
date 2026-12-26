use super::*;

mod routes;
pub(crate) use routes::{Person, Routes};

fn key(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn clear(app: &App) {
    routes::clear(app);
    with(|f| {
        f.card_v2_words = None;
        f.card_v2_move = None;
    });
    app.set_contact_v2_words(model(Vec::new()));
    app.set_contact_v2_match(0);
    app.set_contact_v2_from(SharedString::new());
    app.set_contact_v2_to(SharedString::new());
    app.set_contact_v2_note(SharedString::new());
    app.set_contact_v2_output(SharedString::new());
}

fn words(v: Value) -> Option<Zeroizing<Vec<String>>> {
    let Value::Array(items) = v.get("words")? else { return None };
    if items.len() != 6 { return None; }
    let mut list = Zeroizing::new(Vec::new());
    for item in items {
        let s = item.as_str()?;
        if !(1..=16).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_lowercase()) { return None; }
        list.push(s.to_owned());
    }
    Some(list)
}

fn invalid(app: &App) {
    sheet_error(app, tr("Check the password, identity and signed data.", "Проверьте пароль, идентификатор и подписанные данные."));
}

fn compare(app: &App, id: &str, password: &str, choice: i32) {
    let Some(ticket) = issue::ticket(app, 2) else { return };
    if !key(id) || !routes::matches_review(app, id) || !(1..=1024).contains(&password.len()) { return invalid(app); }
    let Some(client) = client() else { return };
    let data = with(|f| f.card_v2_words.clone());
    let password = Zeroizing::new(password.to_owned());
    let id = id.to_owned();
    app.set_sheet_error(SharedString::new());
    if choice == 0 && data.is_none() {
        let target = id.clone();
        app.set_sheet_busy(true);
        spawn(app, move || client.call_secret("host.contact_v2.words", json!({"id":target}), "password", &password, SLOW).ok().and_then(words),
            move |app, list| {
                if !issue::current_tool(app, 2, &ticket) { return; }
                app.set_sheet_busy(false);
                let Some(list) = list else { return invalid(app) };
                app.set_contact_v2_words(model(list.iter().map(|w| SharedString::from(w.as_str())).collect()));
                with(|f| f.card_v2_words = Some((id, list)));
                app.set_contact_v2_match(0);
            });
        return;
    }
    let Some((stored, list)) = data else { return };
    if stored != id || !matches!(choice, 1 | -1) { return; }
    let yes = choice == 1;
    app.set_sheet_busy(true);
    spawn(app, move || {client.call_secret("host.contact_v2.compare",
        json!({"id":id, "words":list.as_slice(), "confirmed":yes}), "password", &password, SLOW)
        .is_ok_and(|r| r.get("checked").and_then(Value::as_bool) == Some(yes))
        .then(||routes::reload(&client,&id,&password))}, move |app, outcome| {
            if !issue::current_tool(app, 2, &ticket) { return; }
            app.set_sheet_busy(false);
            let Some(route) = outcome else { return invalid(app); };
            with(|f| f.card_v2_words = None);
            app.set_contact_v2_words(model(Vec::new()));
            routes::updated(app, route.filter(|r|r.checked==yes));
            app.set_contact_v2_match(choice);
        });
}

// Bind each consent to the exact material inspected by this opening of the sheet.
#[derive(Clone)]
pub(crate) struct Pending {
    kind: i32,
    from: String,
    to: String,
    link: Zeroizing<String>,
    record: Zeroizing<String>,
    note: String,
    /// False only for a move of someone who is no contact here.
    known: bool,
}

fn endpoints(value: &Value) -> Option<(String, String, String)> {
    let from = value.get("from")?.as_str()?;
    let to = value.get("to")?.as_str()?;
    let time = value.get("time")?.as_u64()?;
    if from == to || !key(from) || !key(to) || time == 0 { return None; }
    Some((from.to_owned(), to.to_owned(), format!("Unix · {time}")))
}

/// The saved contact a move is about: its name and whether the words were
/// compared. An inner `None`: no contact of this wallet has the old identity.
fn mover(movement: &Value) -> Option<Option<(String, bool)>> {
    let known = movement.get("known")?;
    if known.is_null() { return Some(None); }
    let name = foreign_line(known.get("name")?.as_str()?, 64);
    if name.changed || name.cut || name.text.is_empty() { return None; }
    Some(Some((name.text, known.get("checked")?.as_bool()?)))
}

fn inspect(client: &Client, testnet: bool, kind: i32, link: Zeroizing<String>, record: Zeroizing<String>, password: Zeroizing<String>) -> Option<Pending> {
    let mut known = true;
    let (from, to, note) = if kind == 3 {
        if !link.starts_with(PREFIX) || link.len() > contact_card::LINK_MAX || record.len() != 274 { return None; }
        let mut v = client.call_secrets("host.contact_v2.preview", json!({}),
            &[("link",link.as_str()),("record",record.as_str())],SLOW).ok()?;
        let movement = v.as_object_mut()?.remove("move")?;
        let (from,to,stamp) = endpoints(&movement)?;
        let person = mover(&movement)?;
        known = person.is_some();
        let (person, compared) = person.unwrap_or_default();
        let card = read(&v, testnet)?;
        if card.id != to || card.merge.is_some() || card.upgrade { return None; }
        let mut lines = vec![
            fill(tr("This moves your saved contact “{}”.", "Переезжает ваш сохранённый контакт «{}»."), &[&person]),
            fill(tr("The name in the new card: {}.", "Имя в новой визитке: {}."), &[&card.name]),
        ];
        if compared {
            lines.push(tr("You compared the six words with this contact. After the move compare them again.",
                "Шесть слов с этим контактом сверены. После переезда сверьте их заново.").to_string());
        }
        (from,to, format!("{}\n{}\n{}", lines.join("\n"), stamp, card.details))
    } else {
        if !(1..=1024).contains(&password.len()) { return None; }
        let v = client.call_secret("host.contact_v2.identity", json!({}), "password", &password, SLOW).ok()?;
        let me = v.get("id")?.as_str()?;
        if !key(me) || v.get("network")?.as_str()? != (if testnet { "test" } else { "main" }) { return None; }
        match kind {
            0 => (String::new(), me.to_owned(), String::new()),
            1 if key(&link) && me != link.as_str() => (me.to_owned(), link.to_string(), String::new()),
            2 if record.len() == 188 => {
                let offer = client.call_secret("host.contact_v2.inspect_move", json!({}), "offer", &record, QUICK).ok()?;
                let pair = endpoints(&offer)?;
                if pair.1 != me { return None; }
                pair
            }
            _ => return None,
        }
    };
    Some(Pending {kind,from,to,link,record,note,known})
}

/// `Err(true)`: whether the contact has moved is not known.
fn sign(client: &Client, p: Pending, password: Zeroizing<String>) -> Result<String, bool> {
    let params = json!({"from":p.from, "to":p.to, "confirm_identity_only":true});
    let (v, field, size) = match p.kind {
        1 => (client.call_secret("host.contact_v2.propose_move", params, "password", &password, SLOW).map_err(|_| false)?, "offer",188),
        2 => (client.call_secrets("host.contact_v2.countersign_move", params, &[("offer",p.record.as_str()),("password",password.as_str())], SLOW).map_err(|_| false)?, "record",274),
        3 => {
            let v = client.call_secrets("host.contact_v2.apply_move", json!({"confirm_move":true}),
                &[("link",p.link.as_str()),("record",p.record.as_str()),("password",password.as_str())], SLOW)
                .map_err(|e| matches!(e, CallError::Timeout | CallError::Gone))?;
            return (v.get("id").and_then(Value::as_str) == Some(p.to.as_str())
                && v.get("moved").and_then(Value::as_bool) == Some(true)
                && v.get("checked").and_then(Value::as_bool) == Some(false)).then(String::new).ok_or(true);
        }
        _ => return Err(false),
    };
    let out = v.get(field).and_then(Value::as_str).ok_or(false)?;
    (out.len() == size && out.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'-'|b'_'))).then(|| out.to_owned()).ok_or(false)
}

fn relocate(app: &App, kind: i32, link: &str, record: &str, password: &str, consent: bool) {
    let Some(ticket) = issue::ticket(app, 3) else { return };
    let Some(client) = client() else { return };
    let Some(net) = with(|f| f.testnet) else { return };
    if link.len() > contact_card::LINK_MAX || record.len() > 274 || password.len() > 1024 { return invalid(app); }
    let password = Zeroizing::new(password.to_owned());
    app.set_sheet_error(SharedString::new());
    if let Some(p) = with(|f| f.card_v2_move.clone()) {
        if !consent || p.kind != kind || kind == 0 || password.is_empty()
            || app.get_contact_v2_from().as_str() != p.from || app.get_contact_v2_to().as_str() != p.to { return; }
        app.set_sheet_busy(true);
        spawn(app, move || sign(&client,p,password), move |app, result| {
            if !issue::current_tool(app, 3, &ticket) { return; }
            app.set_sheet_busy(false);
            let out = match result {
                Ok(out) => out,
                Err(false) => return invalid(app),
                // the move may have been saved before the answer was lost
                Err(true) => return sheet_error(app, tr("Saving was not confirmed. Check the address book before retrying.", "Сохранение не подтверждено. Перед повтором проверьте адресную книгу.")),
            };
            with(|f| f.card_v2_move = None);
            app.set_contact_v2_output(out.into());
            app.set_contact_v2_match(1);
        });
    } else if !consent && app.get_contact_v2_to().is_empty() {
        let link = Zeroizing::new(link.to_owned());
        let record = Zeroizing::new(record.to_owned());
        app.set_sheet_busy(true);
        spawn(app, move || inspect(&client,net,kind,link,record,password), move |app, result| {
            if !issue::current_tool(app, 3, &ticket) { return; }
            app.set_sheet_busy(false);
            let Some(p) = result else { return invalid(app) };
            if !p.known {
                return sheet_error(app, tr("No contact of this wallet has the old ID, or this contact has moved already. Nothing was changed.",
                    "Контакта с прежним ID в этом кошельке нет, или он уже переехал. Ничего не изменено."));
            }
            app.set_contact_v2_from(p.from.as_str().into());
            app.set_contact_v2_to(p.to.as_str().into());
            app.set_contact_v2_note(p.note.as_str().into());
            with(|f| f.card_v2_move = Some(p));
        });
    }
}

pub(super) fn wire(app: &App) {
    routes::wire(app);
    let weak = app.as_weak();
    app.on_contact_v2_compare(move |id, pw, choice| {
        if let Some(app) = weak.upgrade() { compare(&app, id.trim(), &pw, choice); }
    });
    let weak = app.as_weak();
    app.on_contact_v2_relocate(move |kind, link, record, pw, consent| {
        if let Some(app) = weak.upgrade() { relocate(&app, kind, link.trim(), record.trim(), &pw, consent); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_six_plain_words_and_distinct_full_identities() {
        assert!(words(json!({"words":["a","b","c","d","e","f"]})).is_some());
        assert!(words(json!({"words":["a","b","c","d","e"]})).is_none());
        assert!(words(json!({"words":["a","b","c","d","e","f\n"]})).is_none());
        let mut v = json!({"from":"a".repeat(64),"to":"b".repeat(64),"time":1});
        assert!(endpoints(&v).is_some());
        v["to"] = v["from"].clone();
        assert!(endpoints(&v).is_none());
    }

    #[test]
    fn a_move_must_say_whose_record_it_changes() {
        assert_eq!(mover(&json!({"known":{"name":"Ana","checked":true}})), Some(Some(("Ana".into(), true))));
        assert_eq!(mover(&json!({"known":null})), Some(None));
        for unclear in [json!({}), json!({"known":{"name":"","checked":true}}), json!({"known":{"name":"Ana"}}), json!({"known":{"name":"a\u{202e}b","checked":true}})] {
            assert_eq!(mover(&unclear), None, "{unclear}");
        }
    }
}
