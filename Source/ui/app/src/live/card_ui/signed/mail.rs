//! No polling, publication or automatic responses when inspecting a card.
use super::*;

pub(crate) fn check_v2(app: &App) {
    if !active(app) || app.get_contact_v2_open() || app.get_contact_v2_tool()!=0 { return; }
    let Some(client) = client() else { return };
    // This call reads local configuration only. Older hosts do not expose v2.
    spawn(app, move || client.call("host.contact_v2.relays", json!({}), QUICK), move |app, result| {
        if active(app) && !app.get_contact_v2_open() && app.get_contact_v2_tool()==0 {
            let available = matches!(&result, Err(CallError::Rpc { name, .. }) if name == "bad_params");
            let relays = result.as_ref().ok().and_then(|v| v.get("relays")?.as_array());
            app.set_contact_v2_available(available || relays.is_some());
            let selected: Vec<String> = relays.into_iter().flatten().filter_map(Value::as_str)
                .filter(|s| s.starts_with("wss://") && s.bytes().all(|b| b.is_ascii_graphic()))
                .take(3).map(str::to_owned).collect();
            app.set_contact_v2_relays(model(selected.iter().map(|s| SharedString::from(s.as_str())).collect()));
            with(|f| f.card_v2_relays = selected);
        }
    });
}

fn inbox(app: &App, index: i32) {
    if !active(app) || !app.get_contact_v2_available() || app.get_contact_v2_open() || app.get_contact_v2_tool() != 0 || app.get_sheet_busy() { return; }
    if let Ok(index) = usize::try_from(index) {
        let Some(((id, link, reply), network)) = with(|f| f.card_v2_mail.get(index).cloned().zip(f.testnet)) else { return };
        begin(app, &link, network, Some((id, reply)));
        return;
    }
    let Some(client) = client() else { return };
    app.set_sheet_error(SharedString::new());
    app.set_sheet_busy(true);
    app.set_contact_v2_inbox(model(Vec::new()));
    with(|f| f.card_v2_mail.clear());
    spawn(app, move || client.call("host.contact_v2.inbox", json!({}), QUICK), |app, result| {
        if !active(app) || app.get_contact_v2_open() || !app.get_contact_v2_available() { return; }
        app.set_sheet_busy(false);
        let Some(rows) = result.as_ref().ok().and_then(|v| v.get("incoming")?.as_array()) else {
            return sheet_error(app, tr("Cannot read signed requests.", "Не удалось прочитать подписанные запросы."));
        };
        let mut inbox = Vec::new();
        let mut captions = Vec::new();
        for row in rows {
            let (Some(id), Some(link), Some(reply)) = (row["id"].as_str(), row["link"].as_str(), row["reply"].as_bool()) else { continue };
            if id.is_empty() || !link.starts_with(PREFIX) || link.len() > contact_card::LINK_MAX { continue; }
            let title = if reply { tr("Review reply", "Проверить ответ") } else { tr("Review request", "Проверить запрос") };
            inbox.push((id.to_owned(), Zeroizing::new(link.to_owned()), reply));
            captions.push(SharedString::from(format!("{title} · {}", inbox.len())));
        }
        if inbox.is_empty() {
            return sheet_error(app, tr("No signed requests to review.", "Нет подписанных запросов для проверки."));
        }
        with(|f| f.card_v2_mail = inbox);
        app.set_contact_v2_inbox(model(captions));
    });
}

/// The answer to «Ждут вас»: the card or the reply that came, by its stable id.
pub(crate) fn open_introduction(app: &App, id: String) {
    let Some(client) = client() else { return };
    if app.get_sheet() != 0 || app.get_sheet_busy() { return; }
    clear_v2(app);
    app.set_contact_editing(false);
    app.set_sheet(6);
    if !active(app) { return; }
    app.set_sheet_busy(true);
    spawn(app, move || client.call("host.contact_v2.inbox", json!({}), QUICK), move |app, result| {
        if !active(app) || app.get_contact_v2_open() { return; }
        app.set_sheet_busy(false);
        let found = result.as_ref().ok().and_then(|v| v.get("incoming")?.as_array()).into_iter().flatten()
            .find(|row| row["id"].as_str() == Some(id.as_str()))
            .and_then(|row| Some((row["link"].as_str()?.to_owned(), row["reply"].as_bool()?)));
        match found.zip(with(|f| f.testnet)) {
            Some(((link, reply), testnet)) => begin(app, &link, testnet, Some((id, reply))),
            None => sheet_error(app, tr("No signed requests to review.", "Нет подписанных запросов для проверки.")),
        }
    });
}

/// Names of the introductions that wait, as the host's status gives them.
pub(crate) fn introductions(status: &Value) -> Vec<(String, bool, String)> {
    status.get("introductions").and_then(Value::as_array).into_iter().flatten().take(16).filter_map(|row| {
        let id = row["id"].as_str().filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let name = foreign_line(row["name"].as_str()?, 64).text;
        (!name.is_empty()).then(|| (id.to_owned(), row["reply"].as_bool() == Some(true), name))
    }).collect()
}

pub(super) fn connected(answer: &Value) -> bool {
    answer.get("connected").and_then(Value::as_bool) == Some(true)
}

pub(super) fn ready_words() -> &'static str {
    tr("Done: you can write and pay each other.", "Готово: можно писать и платить друг другу.")
}

/// The owner's name is asked in the same window, and once: the wallet signs
/// the card with it and keeps it.
fn ask_name(app: &App, answer: &Value) -> bool {
    let asked = answer.get("state").and_then(Value::as_str) == Some("name");
    if asked { app.set_contact_v2_ask_name(true); }
    asked
}

fn named(app: &App, name: &SharedString) -> Option<Option<String>> {
    if !app.get_contact_v2_ask_name() { return Some(None); }
    let shown = foreign_line(name.trim(), 64);
    if shown.changed || shown.cut || shown.text.is_empty() || name.trim().len() > 64 {
        sheet_error(app, tr("Choose a shorter name without control characters.", "Укажите более короткое имя без управляющих знаков."));
        return None;
    }
    Some(Some(shown.text))
}

fn add(app: &App, name: SharedString, invitation: SharedString, share: bool) {
    if !editing(app) || with(|f| f.card_v2_selected.is_some()) || app.get_contact_v2_refused() { return; }
    let Some((link, (id, _))) = with(|f| f.card_v2.clone().zip(f.card_v2_review.clone())) else { return };
    if app.get_contact_v2_id().as_str() != id { return; }
    let Some(name) = named(app, &name) else { return };
    if share && (!valid_code(&invitation) || (app.get_contact_v2_invite() && !invitation.is_empty())) {
        return sheet_error(app, tr("Check the 32-character invitation code.", "Проверьте код приглашения из 32 знаков."));
    }
    let Some(client) = client() else { return };
    let code = Zeroizing::new(invitation.to_string());
    let request = link.clone();
    app.set_sheet_error(SharedString::new());
    app.set_sheet_busy(true);
    spawn(app, move || {
        let mut fields = vec![("link", request.as_str())];
        if share && !code.is_empty() { fields.push(("code", code.as_str())); }
        client.call_secrets("host.contact_v2.add", json!({"confirm_add":true,"introduce":share,"name":name}), &fields, SLOW)
    }, move |app, result| {
        if !current(app, &link) { return; }
        app.set_sheet_busy(false);
        let queued = match &result {
            Ok(v) if v["added"].as_bool() == Some(true) => v["queued"].as_bool() == Some(true),
            Ok(v) if ask_name(app, v) => return,
            Err(CallError::Timeout | CallError::Gone) => return sheet_error(app, tr("The wallet did not answer in time. Look in the address book: the contact may be there already.", "Кошелёк не ответил вовремя. Посмотрите в адресной книге: контакт мог уже добавиться.")),
            Err(CallError::Rpc { message, .. }) if message.contains("this is your own card") => return sheet_error(app, tr("This is your own card.", "Это ваша собственная визитка.")),
            _ => return sheet_error(app, tr("The contact was not added. Check the card and try again.", "Контакт не добавлен. Проверьте визитку и повторите.")),
        };
        with(|f| { f.card_v2 = None; f.card_v2_review = None; f.card_v2_merge = None; });
        app.set_contact_v2_result(match (share, queued) {
            (true, true) => tr("Contact added. As soon as this person is online, you can pay each other. You have nothing more to do.",
                "Контакт добавлен. Как только человек появится в сети, можно будет платить друг другу. Больше ничего делать не нужно."),
            (true, false) => tr("Contact added, but your card was not sent. Check Nostr and open the card again.",
                "Контакт добавлен, но ваша визитка не отправлена. Проверьте Nostr и откройте визитку ещё раз."),
            _ => tr("Contact added. This person does not know about you until you send your card.",
                "Контакт добавлен. Этот человек не узнает о вас, пока вы не отправите свою визитку."),
        }.into());
        app.set_contact_v2_saved(true);
        refresh(app);
    });
}

fn editing(app: &App) -> bool {
    active(app) && !app.get_sheet_busy() && app.get_contact_v2_open()
        && !app.get_contact_v2_saved() && !app.get_secret_covered()
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Action { Accept, Reply, Decline }

fn action(incoming: Option<bool>, decline: bool, upgrade: bool, consent: bool) -> Option<Action> {
    match (incoming, decline) {
        (None, _) => None,
        (Some(_), true) => Some(Action::Decline),
        (Some(_), false) if upgrade && !consent => None,
        (Some(true), false) => Some(Action::Reply),
        (Some(false), false) => Some(Action::Accept),
    }
}

fn valid_code(code: &str) -> bool {
    code.is_empty() || (code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

fn send(app: &App, password: SharedString, name: SharedString, confirmed: bool, consent: bool, decline: bool, merge: bool) {
    if !editing(app) || !confirmed { return; }
    let Some(((link, (id, upgrade)), selected)) = with(|f| {
        f.card_v2.clone().zip(f.card_v2_review.clone()).map(|v| (v, f.card_v2_selected.clone()))
    }) else { return };
    if app.get_contact_v2_id().as_str() != id || app.get_contact_v2_upgrade() != upgrade { return; }
    let Some(action) = action(selected.as_ref().map(|(_, reply)| *reply), decline, upgrade, consent) else { return };
    if upgrade && !decline && !(1..=1024).contains(&password.len()) { return; }
    let Some(name) = (if action == Action::Accept { named(app, &name) } else { Some(None) }) else { return };
    if action == Action::Accept && !app.get_nostr_on() {
        return sheet_error(app, tr("Nostr is off. Exchange QR codes in person.", "Nostr выключен. Обменяйтесь QR-кодами лично."));
    }
    let token = if matches!(action, Action::Accept | Action::Reply) {
        let Some(token) = merge_token(merge) else { return };
        token
    } else { Zeroizing::new(String::new()) };
    let Some(client) = client() else { return };
    let password = Zeroizing::new(password.to_string());
    let request = link.clone();
    let Some((mail_id, _)) = selected.clone() else { return };
    let done = selected;
    app.set_sheet_error(SharedString::new());
    app.set_sheet_busy(true);
    spawn(app, move || {
        let mut fields = vec![("link", request.as_str()), ("merge_token", token.as_str())];
        if upgrade && !decline { fields.push(("password", password.as_str())); }
        client.call_secrets("host.contact_v2.decide", json!({
            "id": mail_id, "confirm_upgrade": !decline && upgrade && consent, "accept": !decline, "name": name,
        }), &fields, SLOW)
    }, move |app, result| {
        if !current(app, &link) { return; }
        app.set_sheet_busy(false);
        let open = result.as_ref().is_ok_and(connected);
        let behind = result.as_ref().is_ok_and(|v| v.get("address_behind").and_then(Value::as_bool) == Some(true));
        if result.as_ref().is_ok_and(|v| ask_name(app, v)) { return; }
        let success = result.is_ok_and(|v| v.get("accepted").and_then(Value::as_bool) == Some(!decline));
        if !success {
            return sheet_error(app, tr("Action not confirmed. Check your requests before retrying.", "Действие не подтверждено. Перед повтором проверьте запросы."));
        }
        with(|f| {
            f.card_v2 = None;
            f.card_v2_review = None;
            f.card_v2_selected = None;
            f.card_v2_merge = None;
            f.card_v2_mail.clear();
        });
        let note = match action {
            Action::Decline => tr("Request declined.", "Запрос отклонён."),
            _ if behind => address_behind(),
            _ if open => ready_words(),
            _ => tr("Contact saved.", "Контакт сохранён."),
        };
        app.set_contact_v2_result(note.into());
        app.set_contact_v2_saved(true);
        if done.is_some() { notices::decided(app, action != Action::Decline, &app.get_contact_v2_name(), tr("contact card", "визитка")); }
        with(|f| if let Some((id, _)) = &done { f.introductions.retain(|(known, ..)| known != id); });
        refresh(app);
    });
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_contact_v2_read(move |i| { if let Some(app) = weak.upgrade() { inbox(&app, i); } });
    let weak = app.as_weak();
    app.on_contact_v2_add(move |name, code, share| {
        if let Some(app) = weak.upgrade() { add(&app, name, code, share); }
    });
    let weak = app.as_weak();
    app.on_contact_v2_mail(move |pw, name, confirmed, upgrade, decline, merge| {
        if let Some(app) = weak.upgrade() { send(&app, pw, name, confirmed, upgrade, decline, merge); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_incoming_acceptance_requires_upgrade_before_a_first_write() {
        for reply in [false, true] {
            assert!(action(Some(reply), false, true, false).is_none());
            assert!(action(Some(reply), false, true, true).is_some());
            assert!(action(Some(reply), true, true, false) == Some(Action::Decline));
        }
        assert!(action(None, true, true, true).is_none());
        assert!(action(None, false, true, true).is_none(), "a link is added, not answered");
        assert!(valid_code("") && valid_code(&"ef".repeat(16)));
        assert!(!valid_code(&"EF".repeat(16)) && !valid_code(&"ab".repeat(17)));
    }
}
