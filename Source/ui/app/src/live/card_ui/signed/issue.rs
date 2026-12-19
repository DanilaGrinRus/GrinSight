use super::*;

pub(super) fn clear(app: &App) {
    with(|f| {
        f.card_v2_relays.clear();
        f.card_v2_tool = None;
    });
    app.set_contact_v2_tool(0);
    app.set_contact_v2_relays(model(Vec::new()));
    app.set_contact_v2_issued(SharedString::new());
    app.set_contact_v2_invite(SharedString::new());
}

pub(super) fn current_tool(app: &App, tool: i32, ticket: &Arc<()>) -> bool {
    active(app) && app.get_contact_v2_tool() == tool
        && with(|f| f.card_v2_tool.as_ref().is_some_and(|t| Arc::ptr_eq(t, ticket)))
}

pub(super) fn ticket(app: &App, tool: i32) -> Option<Arc<()>> {
    let ticket = with(|f| f.card_v2_tool.clone())?;
    (current_tool(app, tool, &ticket) && !app.get_sheet_busy() && !app.get_secret_covered()).then_some(ticket)
}

fn select(relays: &[String], mask: i32) -> Option<Vec<String>> {
    let bits = u32::try_from(mask).ok()?;
    if bits == 0 || bits > 7 { return None; }
    let selected: Vec<_> = relays.iter().zip([1u32, 2, 4]).filter(|(_, flag)| bits & *flag != 0)
        .map(|(url, _)| url.clone()).collect();
    (usize::try_from(bits.count_ones()).ok()? == selected.len()).then_some(selected)
}

fn issued(v: &Value) -> Option<&str> {
    let link = v.get("link")?.as_str()?;
    let modules = usize::try_from(v.get("qr_modules")?.as_u64()?).ok()?;
    if !link.starts_with(PREFIX) || link.len() > contact_card::LINK_MAX || modules > 93
        || crate::qr::grid(link)?.side() != modules.checked_add(8)?
    {
        return None;
    }
    Some(link)
}

fn issue(app: &App, name: SharedString, password: SharedString, mask: i32, i2p: bool, grin: bool) {
    let Some(ticket) = ticket(app, 1) else { return };
    if !app.get_contact_v2_issued().is_empty() || !(1..=1024).contains(&password.len()) { return; }
    let shown = foreign_line(&name, 64);
    if !(1..=64).contains(&name.len()) || shown.changed || shown.cut || name.trim().is_empty() {
        return sheet_error(app, tr("Choose a shorter name without control characters.", "Укажите более короткое имя без управляющих знаков."));
    }
    let Some(relays) = with(|f| select(&f.card_v2_relays, mask)) else { return };
    let Some(client) = client() else { return };
    let password = Zeroizing::new(password.to_string());
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(app, move || client.call_secret("host.contact_v2.issue", json!({
        "name":name.as_str(), "relays":relays, "include_i2p":i2p, "include_grin":grin, "audience":"personal"
    }), "password", &password, SLOW), move |app, response| {
        if !current_tool(app, 1, &ticket) { return; }
        app.set_sheet_busy(false);
        if let Some(link) = response.as_ref().ok().and_then(issued) {
            app.set_contact_v2_issued(link.into());
        } else {
            sheet_error(app, tr("Could not issue the card. Check the password, verified time and selected channels. Try a shorter name or fewer relays.",
                "Не удалось выпустить визитку. Проверьте пароль, время и выбранные каналы. Сократите имя или число реле."));
        }
    });
}

fn invite(app: &App) {
    let Some(ticket) = ticket(app, 1) else { return };
    if app.get_contact_v2_issued().is_empty() || !app.get_contact_v2_invite().is_empty() { return; }
    let Some(client) = client() else { return };
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(app, move || {
        let status = client.call("host.chat_requests", json!({"action":"status"}), QUICK).ok()?;
        if status["mode"] != "card" || status["ready"] != true { return None; }
        let epoch = status.get("epoch")?.as_str()?;
        let mut answer = client.call_secret("host.chat_requests", json!({"action":"issue","limit":1}),
            "epoch", epoch, QUICK).ok()?;
        if answer.get("epoch")?.as_str()? != epoch { return None; }
        let Value::String(code) = answer.get_mut("issued")?.get_mut("code")?.take() else { return None };
        let code = Zeroizing::new(code);
        (code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())).then_some(code)
    }, move |app, code| {
        if !current_tool(app, 1, &ticket) { return; }
        app.set_sheet_busy(false);
        match code {
            Some(code) => {
                app.set_contact_v2_invite(code.as_str().into());
                let weak = app.as_weak();
                slint::Timer::single_shot(std::time::Duration::from_secs(60), move || {
                    if let Some(app) = weak.upgrade() {
                        if current_tool(&app, 1, &ticket) { app.set_contact_v2_invite(SharedString::new()); }
                    }
                });
            }
            None => sheet_error(app, tr("Code unavailable. Check the invitation settings.", "Код недоступен. Проверьте настройки приглашений.")),
        }
    });
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_contact_v2_show_tool(move |tool| {
        let Some(app) = weak.upgrade() else { return };
        if !active(&app) || app.get_contact_v2_open() || app.get_contact_v2_tool() != 0
            || app.get_sheet_busy() || !app.get_contact_v2_available() || !matches!(tool, 1..=3) { return; }
        with(|f| f.card_v2_tool = Some(Arc::new(())));
        app.set_sheet_error(SharedString::new());
        app.set_contact_v2_tool(tool);
    });
    let weak = app.as_weak();
    app.on_contact_v2_issue(move |name, password, mask, i2p, grin| {
        if let Some(app) = weak.upgrade() { issue(&app, name, password, mask, i2p, grin); }
    });
    let weak = app.as_weak();
    app.on_contact_v2_make_code(move || { if let Some(app) = weak.upgrade() { invite(&app); } });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_must_reference_only_visible_relays() {
        let relays = ["a".into(), "b".into()];
        assert_eq!(select(&relays, 3), Some(relays.to_vec()));
        for mask in [-1, 0, 4, 5, 8] { assert!(select(&relays, mask).is_none()); }
    }
}
