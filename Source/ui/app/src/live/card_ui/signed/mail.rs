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

fn editing(app: &App) -> bool {
    active(app) && !app.get_sheet_busy() && app.get_contact_v2_open()
        && !app.get_contact_v2_saved() && !app.get_secret_covered()
}

fn prepare(app: &App, own: SharedString) {
    if !editing(app) { return; }
    let Some((link, testnet)) = with(|f| {
        f.card_v2_own = None;
        f.card_v2.clone().zip(f.testnet)
    }) else { return };
    app.set_contact_v2_own(SharedString::new());
    if !own.starts_with(PREFIX) || own.len() > contact_card::LINK_MAX || own.as_str() == link.as_str() {
        return invalid(app);
    }
    let Some(client) = client() else { return };
    let card = Zeroizing::new(own.trim().to_owned());
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(app, move || {
        let result = client.call_secret("host.contact_v2.preview", json!({}), "link", card.as_str(), QUICK);
        (card, result)
    }, move |app, (card, response)| {
        if !current(app, &link) { return; }
        app.set_sheet_busy(false);
        let Some(v) = response.as_ref().ok() else { return invalid(app) };
        let Some(preview) = read(v, testnet) else { return invalid(app) };
        if v.get("npub").and_then(Value::as_str) != Some(app.get_phrase().as_str()) { return invalid(app); }
        with(|f| f.card_v2_own = Some(card));
        app.set_contact_v2_own(format!("{}\nID · {}\n{}", preview.name, preview.id, preview.details).into());
    });
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Action { Request, Accept, Reply, Decline }

fn action(incoming: Option<bool>, decline: bool, upgrade: bool, consent: bool) -> Option<Action> {
    match (incoming, decline) {
        (None, false) => Some(Action::Request),
        (None, true) => None,
        (Some(_), true) => Some(Action::Decline),
        (Some(_), false) if upgrade && !consent => None,
        (Some(true), false) => Some(Action::Reply),
        (Some(false), false) => Some(Action::Accept),
    }
}

fn valid_code(code: &str) -> bool {
    code.is_empty() || (code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

fn send(app: &App, password: SharedString, invitation: SharedString, confirmed: bool, consent: bool, decline: bool, merge: bool) {
    if !editing(app) || !confirmed || !(1..=1024).contains(&password.len()) { return; }
    let Some(((link, (id, upgrade)), selected)) = with(|f| {
        f.card_v2.clone().zip(f.card_v2_review.clone()).map(|v| (v, f.card_v2_selected.clone()))
    }) else { return };
    if app.get_contact_v2_id().as_str() != id || app.get_contact_v2_upgrade() != upgrade { return; }
    let Some(action) = action(selected.as_ref().map(|(_, reply)| *reply), decline, upgrade, consent) else { return };
    let own = if matches!(action, Action::Request | Action::Accept) {
        let Some(own) = with(|f| f.card_v2_own.clone()) else { return };
        own
    } else { Zeroizing::new(String::new()) };
    if matches!(action, Action::Request | Action::Accept) && !app.get_nostr_on() {
        return sheet_error(app, tr("Nostr is off. Exchange QR codes in person.", "Nostr выключен. Обменяйтесь QR-кодами лично."));
    }
    if action == Action::Request && (!valid_code(&invitation) || (app.get_contact_v2_invite() && !invitation.is_empty())) {
        return sheet_error(app, tr("Check the 32-character invitation code.", "Проверьте код приглашения из 32 знаков."));
    }
    let token = if matches!(action, Action::Accept | Action::Reply) {
        let Some(token) = merge_token(merge) else { return };
        token
    } else { Zeroizing::new(String::new()) };
    let Some(client) = client() else { return };
    let password = Zeroizing::new(password.to_string());
    let code = Zeroizing::new(invitation.to_string());
    let request = link.clone();
    app.set_sheet_error(SharedString::new());
    app.set_sheet_busy(true);
    spawn(app, move || {
        let values = [("link", request.as_str()), ("own_link", own.as_str()), ("password", password.as_str())];
        if let Some((mail_id, _)) = selected {
            let mut fields = values.to_vec();
            fields.push(("merge_token", token.as_str()));
            client.call_secrets("host.contact_v2.decide", json!({
                "id": mail_id, "confirm_upgrade": !decline && upgrade && consent, "accept": !decline,
            }), &fields, SLOW)
        } else {
            let mut fields = values.to_vec();
            fields.push(("code", code.as_str()));
            client.call_secrets("host.contact_v2.request", json!({"confirm_send": confirmed}), &fields, SLOW)
        }
    }, move |app, result| {
        if !current(app, &link) { return; }
        app.set_sheet_busy(false);
        let behind = result.as_ref().is_ok_and(|v| v.get("address_behind").and_then(Value::as_bool) == Some(true));
        let success = result.is_ok_and(|v| if action == Action::Request {
            v.get("queued").and_then(Value::as_bool) == Some(true)
        } else { v.get("accepted").and_then(Value::as_bool) == Some(!decline) });
        if !success {
            return sheet_error(app, tr("Action not confirmed. Check your requests before retrying.", "Действие не подтверждено. Перед повтором проверьте запросы."));
        }
        with(|f| {
            f.card_v2 = None;
            f.card_v2_own = None;
            f.card_v2_review = None;
            f.card_v2_selected = None;
            f.card_v2_merge = None;
            f.card_v2_mail.clear();
        });
        let note = match action {
            Action::Decline => tr("Request declined.", "Запрос отклонён."),
            Action::Request => tr("Request queued. The contact has not been added yet.", "Запрос в очереди. Контакт пока не добавлен."),
            _ if behind => address_behind(),
            _ => tr("Contact saved. Compare the six words separately.", "Контакт сохранён. Сверьте шесть слов отдельно."),
        };
        app.set_contact_v2_own(SharedString::new());
        app.set_contact_v2_result(note.into());
        app.set_contact_v2_saved(true);
    });
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_contact_v2_read(move |i| { if let Some(app) = weak.upgrade() { inbox(&app, i); } });
    let weak = app.as_weak();
    app.on_contact_v2_prepare(move |link| { if let Some(app) = weak.upgrade() { prepare(&app, link); } });
    let weak = app.as_weak();
    app.on_contact_v2_mail(move |pw, code, confirmed, upgrade, decline, merge| {
        if let Some(app) = weak.upgrade() { send(&app, pw, code, confirmed, upgrade, decline, merge); }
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
        assert!(action(None, false, true, false) == Some(Action::Request));
        assert!(valid_code("") && valid_code(&"ef".repeat(16)));
        assert!(!valid_code(&"EF".repeat(16)) && !valid_code(&"ab".repeat(17)));
    }
}
