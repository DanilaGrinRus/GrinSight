//! A displayed link is a preview, never the source for the clipboard or Android.
use super::*;

fn clear_link(app: &App) {
    app.set_contact_v2_issued(SharedString::new());
    app.set_contact_v2_invite(false);
    app.set_contact_v2_handle(SharedString::new());
    app.set_contact_v2_previous_invalid(false);
    app.set_contact_v2_copied(false);
}

fn unavailable(app: &App) {
    clear_link(app);
    app.set_contact_v2_card_state("unavailable".into());
    sheet_error(
        app,
        tr(
            "Could not verify the card. Check your channels and try again.",
            "Не удалось проверить визитку. Проверьте каналы связи и повторите попытку.",
        ),
    );
}

fn permitted(action: &str, state: &str, public: bool) -> bool {
    match action {
        "new" => state == "ready" && !public,
        "retry" => matches!(state, "unavailable" | "full"),
        "copy" | "share" | "edit" => state == "ready",
        "cancel" => state == "edit",
        "open" | "resume" | "switch" | "rotate" | "hide" => true,
        _ => false,
    }
}

fn export_link<'a>(action: &str, displayed: &str, fresh: &'a str) -> Option<&'a str> {
    (matches!(action, "copy" | "share") && !fresh.is_empty() && displayed == fresh).then_some(fresh)
}

fn valid_handle(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn valid(v: &Value, public: bool) -> Option<&str> {
    let mode = v["mode"].as_str()?;
    if !matches!(mode, "any" | "card" | "off")
        || v["upgrade_required"].as_bool()?
        || v["has_invitation"].as_bool()? != (!public && mode == "card")
        || v["state"] != "ready"
        || (public && v["include_i2p"].as_bool()?)
    {
        return None;
    }
    if !public
        && mode == "card"
        && (v["unlimited"] != true
            || !valid_handle(v["handle"].as_str()?)
            || !v["previous_invalid"].is_boolean())
    {
        return None;
    }
    issued(v)
}

pub(super) fn render(app: &App, v: &Value, action: &str) {
    let public = app.get_contact_v2_public();
    let state = v["state"].as_str().unwrap_or_default();
    let mode = v["mode"].as_str().unwrap_or_default();
    let Some(upgrade) = v["upgrade_required"].as_bool() else {
        return unavailable(app);
    };
    if !matches!(mode, "any" | "off" | "card") {
        return unavailable(app);
    }
    app.set_contact_v2_card_mode(mode.into());
    app.set_contact_v2_upgrade(upgrade);
    if state != "ready" {
        clear_link(app);
    }
    if matches!(state, "missing" | "full" | "revoked") {
        app.set_contact_v2_card_state(state.into());
        return;
    }
    if !matches!(state, "ready" | "changed") {
        return unavailable(app);
    }
    let name = foreign_line(v["name"].as_str().unwrap_or_default(), 64);
    let (Some(i2p), Some(grin), Some(relays)) = (
        v["include_i2p"].as_bool(),
        v["include_grin"].as_bool(),
        v["relays"].as_array(),
    ) else {
        return unavailable(app);
    };
    if name.changed
        || name.cut
        || name.text.is_empty()
        || (public && i2p)
        || !(1..=3).contains(&relays.len())
        || !relays.iter().all(Value::is_string)
    {
        return unavailable(app);
    }
    let mask = with(|f| {
        f.card_v2_relays
            .iter()
            .zip([1, 2, 4])
            .fold(0, |mask, (url, flag)| {
                if relays.iter().any(|r| r.as_str() == Some(url.as_str())) {
                    mask | flag
                } else {
                    mask
                }
            })
    });
    app.set_contact_v2_card_mask(mask);
    app.set_contact_v2_count(i32::try_from(relays.len()).unwrap_or(0));
    app.set_contact_v2_grin(if v["address_waits"].as_bool() == Some(true) {
        tr("Added once the words are written down", "Добавится, когда слова будут записаны").into()
    } else if grin {
        tr("Included", "Включён").into()
    } else {
        SharedString::new()
    });
    app.set_contact_v2_i2p(i2p);
    app.set_contact_v2_name(name.text.into());
    if state == "changed" {
        app.set_contact_v2_card_state("changed".into());
        return;
    }
    let Some(link) = valid(v, public) else {
        return unavailable(app);
    };
    let invited = link.contains("&i=");
    app.set_contact_v2_handle(if invited {
        v["handle"].as_str().unwrap_or_default().into()
    } else {
        SharedString::new()
    });
    app.set_contact_v2_previous_invalid(invited && v["previous_invalid"] == true);
    let displayed = app.get_contact_v2_issued();
    if displayed.as_str() != link {
        app.set_contact_v2_copied(false);
        app.set_contact_v2_issued(link.into());
        app.set_contact_v2_invite(link.contains("&i="));
    }
    app.set_contact_v2_card_state("ready".into());
    if let Some(fresh) = export_link(action, displayed.as_str(), link) {
        if action == "copy" {
            app.invoke_contact_v2_copy_fresh(fresh.into());
            app.set_contact_v2_copied(true);
        } else {
            #[cfg(target_os = "android")]
            if !crate::contact_card_android::share(fresh) {
                sheet_error(
                    app,
                    tr(
                        "Could not open Android sharing. You can copy the link.",
                        "Не удалось открыть меню Android. Ссылку можно скопировать.",
                    ),
                );
            }
        }
    } else if matches!(action, "copy" | "share") {
        sheet_error(
            app,
            tr(
                "The QR code changed. Review the card and try again.",
                "QR-код изменился. Проверьте визитку и повторите действие.",
            ),
        );
    }
}

pub(super) fn request(app: &App, action: &str) {
    let public = app.get_contact_v2_public();
    if app.get_contact_v2_tool() != 1
        || !(active(app) || owner(app))
        || !permitted(action, app.get_contact_v2_card_state().as_str(), public)
    {
        return;
    }
    if action != "hide" && app.get_sheet_busy() {
        return;
    }
    let handle = app.get_contact_v2_handle();
    if action == "new" && (!app.get_contact_v2_invite() || !valid_handle(&handle)) {
        return;
    }
    let Some(client) = client() else { return };
    let token = Arc::new(());
    with(|f| f.card_v2_tool = Some(token.clone()));
    if action == "hide" || app.get_contact_v2_concealed() {
        clear_link(app);
        app.set_sheet_busy(false);
        if app.get_contact_v2_card_state() != "revoked" {
            app.set_contact_v2_card_state("loading".into());
        }
        return;
    }
    if action == "resume" && app.get_contact_v2_card_state() == "revoked" {
        return;
    }
    app.set_sheet_error(SharedString::new());
    if action == "edit" {
        clear_link(app);
        app.set_contact_v2_card_state("edit".into());
        return;
    }
    let export = matches!(action, "copy" | "share");
    if !export {
        clear_link(app);
        app.set_contact_v2_card_state("loading".into());
        app.set_contact_v2_card_mode(SharedString::new());
        app.set_contact_v2_name(SharedString::new());
        app.set_contact_v2_count(0);
        app.set_contact_v2_grin(SharedString::new());
        app.set_contact_v2_i2p(false);
    }
    if export || matches!(action, "new" | "rotate") {
        app.set_sheet_busy(true);
    }
    let action = action.to_owned();
    let renew = action == "new";
    let rotate = action == "rotate";
    let audience = if public { "public" } else { "personal" };
    let params = if renew {
        json!({"audience":audience,"new_invitation":true,"expected_handle":handle.as_str()})
    } else {
        json!({"audience":audience,"new_invitation":false})
    };
    spawn(
        app,
        move || {
            if rotate {
                let status = client
                    .call("host.chat_requests", json!({"action":"rotate"}), QUICK)
                    .ok()?;
                return Some((status, None));
            }
            let response = client.call("host.contact_v2.show", params, QUICK).ok()?;
            let relays = if !export || field(&response, "state") == "changed" {
                let v = client
                    .call("host.contact_v2.relays", json!({}), QUICK)
                    .ok()?;
                Some(
                    v.get("relays")?
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|url| {
                            url.starts_with("wss://") && url.bytes().all(|b| b.is_ascii_graphic())
                        })
                        .take(3)
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            Some((response, relays))
        },
        move |app, result| {
            if !current_tool(app, 1, &token)
                || public != app.get_contact_v2_public()
                || app.get_contact_v2_concealed()
            {
                return;
            }
            app.set_sheet_busy(false);
            let Some((response, relays)) = result else {
                return unavailable(app);
            };
            if rotate {
                app.global::<crate::ui::ChatRequests>().invoke_close_card();
                app.set_contact_v2_card_state("revoked".into());
                return;
            }
            if let Some(relays) = relays {
                app.set_contact_v2_relays(model(
                    relays
                        .iter()
                        .map(|s| SharedString::from(s.as_str()))
                        .collect(),
                ));
                with(|f| f.card_v2_relays = relays);
            }
            render(app, &response, &action);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displayed_link_is_never_exported_after_rotation_or_channel_change() -> Result<(), String> {
        let first = format!("{PREFIX}abc&i={}", "a".repeat(22));
        let next = format!("{PREFIX}abc&i={}", "b".repeat(22));
        let size = crate::qr::grid(&next).ok_or("QR")?.side().checked_sub(8);
        let mut status = json!({"state":"ready","mode":"card","upgrade_required":false,"include_i2p":false,
            "unlimited":true,"previous_invalid":true,"handle":"a".repeat(32),"link":next,"has_invitation":true,"qr_modules":size});
        let fresh = valid(&status, false).ok_or("fresh")?;
        assert_eq!(fresh, next);
        for action in ["share", "copy"] {
            assert_eq!(export_link(action, &first, fresh), None);
            assert_eq!(export_link(action, &next, fresh), Some(next.as_str()));
        }
        assert_eq!(export_link("poll", &next, fresh), None);
        assert_eq!(valid(&status, true), None);
        for state in ["missing", "changed", "unavailable", "revoked", "full"] {
            status["state"] = json!(state);
            assert_eq!(valid(&status, false), None);
            assert!(!permitted("copy", state, false) && !permitted("share", state, false));
        }
        status["state"] = json!("ready");
        for (key, bad) in [
            ("unlimited", json!(false)),
            ("handle", json!("wrong")),
            ("previous_invalid", Value::Null),
        ] {
            let mut invalid = status.clone();
            invalid[key] = bad;
            assert!(valid(&invalid, false).is_none());
        }
        status["mode"] = json!("off");
        assert_eq!(valid(&status, false), None);
        Ok(())
    }

    #[test]
    fn manual_rotation_only_for_active_personal_card_and_no_background_polling() {
        for state in [
            "ready",
            "edit",
            "loading",
            "missing",
            "changed",
            "full",
            "revoked",
            "unavailable",
        ] {
            assert_eq!(permitted("new", state, false), state == "ready");
            assert!(!permitted("new", state, true));
            assert!(!permitted("poll", state, false));
        }
        assert!(!permitted("retry", "revoked", false));
        assert!(!permitted("poll", "edit", false));
    }
}
