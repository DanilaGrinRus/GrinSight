use super::*;
mod presentation;

pub(super) fn clear(app: &App) {
    with(|f| {
        f.card_v2_relays.clear();
        f.card_v2_tool = None;
    });
    app.set_contact_v2_tool(0);
    app.set_contact_v2_public(false);
    app.set_contact_v2_copied(false);
    app.set_contact_v2_handle(SharedString::new());
    app.set_contact_v2_previous_invalid(false);
    app.set_contact_v2_card_mask(0);
    app.set_contact_v2_card_mode(SharedString::new());
    app.set_contact_v2_card_state("loading".into());
    app.set_contact_v2_relays(model(Vec::new()));
    app.set_contact_v2_issued(SharedString::new());
    app.set_contact_v2_invite(false);
}

pub(super) fn current_tool(app: &App, tool: i32, ticket: &Arc<()>) -> bool {
    (active(app) || owner(app)) && app.get_contact_v2_tool() == tool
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

fn url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

fn issued(v: &Value) -> Option<&str> {
    let link = v.get("link")?.as_str()?;
    let modules = usize::try_from(v.get("qr_modules")?.as_u64()?).ok()?;
    let invited = v.get("has_invitation")?.as_bool()?;
    let payload = link.strip_prefix(PREFIX)?;
    let body = if invited {
        let (body, code) = payload.split_once("&i=")?;
        if code.len() != 22 || !code.bytes().all(url_byte) { return None; }
        body
    } else { payload };
    if body.is_empty() || body.len() > 555 || !body.bytes().all(url_byte) || link.len() > 604 || modules > 93
        || crate::qr::grid(link)?.side() != modules.checked_add(8)?
    {
        return None;
    }
    Some(link)
}

fn issue(app: &App, name: SharedString, password: SharedString, mask: i32, i2p: bool, grin: bool, consent: bool) {
    let public = app.get_contact_v2_public();
    if app.get_contact_v2_concealed() || consent != app.get_contact_v2_upgrade()
        || !matches!(app.get_contact_v2_card_state().as_str(), "missing" | "changed" | "edit") { return; }
    let Some(ticket) = ticket(app, 1) else { return };
    if (public && i2p) || !app.get_contact_v2_issued().is_empty() || (consent && !(1..=1024).contains(&password.len())) { return; }
    let shown = foreign_line(&name, 64);
    if !(1..=64).contains(&name.len()) || shown.changed || shown.cut || name.trim().is_empty() {
        return sheet_error(app, tr("Choose a shorter name without control characters.", "Укажите более короткое имя без управляющих знаков."));
    }
    let Some(relays) = with(|f| select(&f.card_v2_relays, mask)) else { return };
    let Some(client) = client() else { return };
    let password = Zeroizing::new(password.to_string());
    app.set_sheet_busy(true);
    app.set_sheet_error(SharedString::new());
    spawn(app, move || {
        let params = json!({
            "confirm_upgrade":consent, "name":name.as_str(), "relays":relays, "include_i2p":i2p, "include_grin":grin, "audience":if public { "public" } else { "personal" }
        });
        if consent { client.call_secret("host.contact_v2.issue", params, "password", &password, SLOW) }
        else { client.call("host.contact_v2.issue", params, SLOW) }
    }, move |app, response| {
        if !current_tool(app, 1, &ticket) { return; }
        app.set_sheet_busy(false);
        if app.get_contact_v2_concealed() || app.get_contact_v2_public() != public { return; }
        if let Ok(value) = response {
            presentation::render(app, &value, "issue");
        } else {
            sheet_error(app, tr("Could not issue the card. Check the verified time and selected channels. Try a shorter name or fewer relays.",
                "Не удалось выпустить визитку. Проверьте время и выбранные каналы. Сократите имя или число релеев."));
        }
    });
}

pub(super) fn owner(app: &App) -> bool {
    app.get_live() && app.get_page() == 1 && app.get_sheet() == 23 && app.get_contact_v2_tool() == 1
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_contact_v2_show_tool(move |tool| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_sheet() == 23 && app.get_page() == 1 && app.get_live() && !app.get_sheet_busy() {
            if tool == 0 {
                clear_v2(&app);
            } else if tool == 1 && client().is_some() {
                clear_v2(&app);
                with(|f| f.card_v2_tool = Some(Arc::new(())));
                app.set_contact_v2_available(true);
                app.set_contact_v2_tool(1);
                presentation::request(&app, "open");
            }
            return;
        }
        if !active(&app) || app.get_contact_v2_open() || app.get_contact_v2_tool() != 0
            || app.get_sheet_busy() || !app.get_contact_v2_available() || !matches!(tool, 1..=3) { return; }
        with(|f| f.card_v2_tool = Some(Arc::new(())));
        app.set_sheet_error(SharedString::new());
        app.set_contact_v2_tool(tool);
        if tool == 1 { presentation::request(&app, "open"); }
    });
    let weak = app.as_weak();
    app.on_contact_v2_issue(move |name, password, mask, i2p, grin, consent| {
        if let Some(app) = weak.upgrade() { issue(&app, name, password, mask, i2p, grin, consent); }
    });
    let weak = app.as_weak();
    app.on_contact_v2_present(move |action| {
        if let Some(app) = weak.upgrade() { presentation::request(&app, action.as_str()); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_card_with_invitation_fits_a_single_qr() -> Result<(),String> {
        let full = format!("{PREFIX}{}&i={}", "A".repeat(555), "B".repeat(22));
        assert_eq!(full.len(),604);
        let side = crate::qr::grid(&full).ok_or("QR capacity")?.side();
        let mut response = json!({"link":full,"qr_modules":side.checked_sub(8),"has_invitation":true});
        assert_eq!(issued(&response),Some(full.as_str()));
        response["has_invitation"] = json!(false);
        assert!(issued(&response).is_none());
        response["has_invitation"] = json!(true);
        for suffix in ["&i=short", "&i=AAAAAAAAAA&i=AAAAAAAAA", "&unsupported=x"] {
            response["link"]=json!(format!("{PREFIX}abc{suffix}"));
            assert!(issued(&response).is_none());
        }
        Ok(())
    }

    #[test]
    fn selection_must_reference_only_visible_relays() {
        let relays = ["a".into(), "b".into()];
        assert_eq!(select(&relays, 3), Some(relays.to_vec()));
        for mask in [-1, 0, 4, 5, 8] { assert!(select(&relays, mask).is_none()); }
    }
}
