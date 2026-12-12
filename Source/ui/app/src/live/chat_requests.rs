//! Consent to one-to-one conversations. Neither importing a card nor
//! sending a request calls contacts.set. Only the host may apply acceptance.
use super::*;
use crate::contact_card::nostr_public_key;
use crate::ui::{ChatRequestRow, ChatRequests};

fn hint(npub: &str) -> SharedString {
    // Only called with canonical NIP-19 keys.
    let head = npub.get(..12).unwrap_or_default();
    let tail = npub.get(npub.len().saturating_sub(8)..).unwrap_or_default();
    format!("{head}…{tail}").into()
}

fn row(npub: &str) -> Option<ChatRequestRow> {
    let (npub, _) = nostr_public_key(npub)?;
    Some(ChatRequestRow {
        key: hint(&npub),
        npub: npub.into(),
        ..Default::default()
    })
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    field(v, key).as_str().unwrap_or_default()
}

fn incoming(v: &Value) -> Option<ChatRequestRow> {
    let mut r = row(string(v, "npub"))?;
    let id = string(v, "id");
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    r.token = id.into();
    r.name = foreign_line(string(v, "name"), 40).text.into();
    r.message = foreign_line(string(v, "text"), 200).text.into();
    let grin = string(v, "address");
    if !grin.is_empty() {
        r.address = address(grin).ok()?.full.into();
    }
    Some(r)
}

fn outgoing(v: &Value) -> Option<ChatRequestRow> {
    let mut r = row(string(v, "npub"))?;
    let state = string(v, "state");
    if !matches!(state, "queued" | "sent" | "accepted") {
        return None;
    }
    r.status = state.into();
    Some(r)
}

fn list<'a>(v: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    field(v, name).as_array().into_iter().flatten()
}

fn parse_limit(text: &str) -> Option<i32> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n > 0)
}

// A press is identified by the host's stable id or full key. Never use a
// row index: another request can arrive between refreshes.
pub(super) fn apply(app: &App, status: Value) {
    let ui = app.global::<ChatRequests>();
    if ui.get_busy() {
        return;
    }
    let mode = string(&status, "mode");
    ui.set_ready(field(&status, "ready").as_bool().unwrap_or_default());
    ui.set_mode(mode.into());
    let code = string(&status, "code");
    let valid = ui.get_ready()
        && mode == "card"
        && code.len() == 32
        && code
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
    let remaining = field(&status, "remaining").as_u64().and_then(|n| i32::try_from(n).ok());
    let (limit, used) = match (status.get("limit"), field(&status, "used").as_u64()) {
        (Some(Value::String(s)), Some(n)) if s == "unlimited" => (-1, n),
        (Some(amount), Some(n)) => (amount.as_u64().and_then(|a| i32::try_from(a).ok()).unwrap_or(0), n),
        // A host predating configurable limits reports only the remainder.
        (None, None) if matches!(remaining, Some(0..=10)) => (10, 10 - remaining.unwrap_or(0) as u64),
        _ => (0, 0),
    };
    let valid = valid && limit != 0;
    ui.set_limit(if valid { limit } else { 0 });
    ui.set_used(if valid { used.to_string().into() } else { SharedString::new() });
    ui.set_remaining(if valid && limit > 0 {
        remaining.filter(|&r| r as u64 == (limit as u64).saturating_sub(used)).unwrap_or(0)
    } else { 0 });
    ui.set_code(if valid {
        code.into()
    } else {
        SharedString::new()
    });
    // Preserve focus and in-progress clicks across unchanged periodic polls.
    let arrivals: Vec<_> = list(&status, "incoming").filter_map(incoming).collect();
    if !ui.get_incoming().iter().eq(arrivals.iter().cloned()) {
        ui.set_incoming(model(arrivals));
    }
    let sent: Vec<_> = list(&status, "outgoing").filter_map(outgoing).collect();
    if !ui.get_outgoing().iter().eq(sent.iter().cloned()) {
        ui.set_outgoing(model(sent));
    }
    let blocked: Vec<_> = list(&status, "blocked")
        .filter_map(|s| row(s.as_str()?))
        .collect();
    if !ui.get_blocked().iter().eq(blocked.iter().cloned()) {
        ui.set_blocked(model(blocked));
    }
    show_card_state(app);
}

fn show_card_state(app: &App) {
    let ui = app.global::<ChatRequests>();
    let key = ui.get_card_key();
    ui.set_card_state(
        ui.get_outgoing()
            .iter()
            .find(|r| r.npub == key)
            .map(|r| r.status)
            .unwrap_or_default(),
    );
}

pub(super) fn remember_card(app: &App, key: &str, code: Option<String>) {
    let ui = app.global::<ChatRequests>();
    ui.set_card_key(key.into());
    ui.set_card_hint(hint(key));
    ui.set_invited(code.is_some());
    with(|f| f.card_invite = code.map(Zeroizing::new));
    show_card_state(app);
}

pub(super) fn forget_card(app: &App) {
    let ui = app.global::<ChatRequests>();
    ui.set_card_key(SharedString::new());
    ui.set_card_hint(SharedString::new());
    ui.set_card_state(SharedString::new());
    ui.set_invited(false);
    with(|f| f.card_invite = None);
}

pub(super) fn forget(app: &App) {
    let ui = app.global::<ChatRequests>();
    ui.set_open(false);
    ui.set_limit_code(SharedString::new());
    ui.set_return_to_requests(false);
    ui.set_composing(false);
    ui.set_busy(false);
    ui.set_failed(false);
    forget_card(app);
    apply(app, Value::Null);
}

fn dispatch(app: &App, params: Value, code: Option<Zeroizing<String>>) {
    let ui = app.global::<ChatRequests>();
    if !ui.get_open() || !ui.get_ready() || ui.get_busy() {
        return;
    }
    let Some(client) = client() else {
        return ui.set_failed(true);
    };
    ui.set_busy(true);
    ui.set_failed(false);
    spawn(
        app,
        move || match code {
            Some(code) => client.call_secret("host.chat_requests", params, "code", &code, QUICK),
            None => client.call("host.chat_requests", params, QUICK),
        },
        move |app, result| {
            let ui = app.global::<ChatRequests>();
            ui.set_busy(false);
            match result {
                Ok(status) => {
                    apply(app, status);
                    if ui.get_editing_limit() {
                        ui.invoke_dismiss();
                    }
                }
                Err(_) => ui.set_failed(true),
            }
            // Invalidates any refresh that started before this answer.
            refresh(app);
        },
    );
}

pub(super) fn wire(app: &App) {
    let ui = app.global::<ChatRequests>();
    let weak = app.as_weak();
    ui.on_dismiss(move || {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<ChatRequests>();
        if !ui.get_open() || ui.get_busy() {
            return;
        }
        if ui.get_editing_limit() {
            let back = ui.get_return_to_requests();
            ui.set_limit_code(SharedString::new());
            ui.set_return_to_requests(false);
            ui.set_failed(false);
            if back {
                return;
            }
        }
        ui.set_open(false);
        if ui.get_composing() && !ui.get_card_state().is_empty() && app.get_sheet() == 6 {
            close_sheet(&app);
        }
        ui.set_composing(false);
        address_book::return_from_groups();
    });
    ui.on_valid_limit(|s| parse_limit(&s).is_some());
    let weak = app.as_weak();
    ui.on_save_limit(move |text, unlimited| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<ChatRequests>();
        let code = ui.get_limit_code();
        if code.is_empty() || ui.get_mode() != "card" || code != ui.get_code() {
            return ui.set_failed(true);
        }
        let limit = if unlimited {
            json!("unlimited")
        } else if let Some(n) = parse_limit(&text) {
            json!(n)
        } else {
            return ui.set_failed(true);
        };
        dispatch(&app, json!({"action":"limit","limit":limit}), Some(Zeroizing::new(code.to_string())));
    });
    let weak = app.as_weak();
    ui.on_act(move |action, value| {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<ChatRequests>().get_composing() || app.global::<ChatRequests>().get_editing_limit() {
            return;
        }
        let params = match action.as_str() {
            "mode" => json!({"action":"mode","mode":value.as_str()}),
            "rotate" => json!({"action":"rotate"}),
            "accept" | "decline" | "block" => json!({"action":action.as_str(),"id":value.as_str()}),
            "unblock" => json!({"action":"unblock","npub":value.as_str()}),
            _ => return,
        };
        dispatch(&app, params, None);
    });
    ui.on_shorten(|s| s.chars().take(200).collect::<String>().into());
    let weak = app.as_weak();
    ui.on_send(move |name, message, share_address| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<ChatRequests>();
        let key = ui.get_card_key();
        if !ui.get_composing() || app.get_sheet() != 6 || !app.get_contact_card_filled()
            || key.is_empty() || key != app.get_contact_edit_npub() || key == app.get_phrase()
            || !ui.get_card_state().is_empty() || message.chars().count() > 200 || name.trim().is_empty() {
            return ui.set_failed(true);
        }
        // The invitation stays with the imported key, never with an edited
        // recipient, a stored contact, a backup or a request to the board.
        let code = with(|f| f.card_invite.clone()).unwrap_or_default();
        let params = json!({
            "action":"send", "npub":key.as_str(), "name":name.trim(),
            "text":message.trim(), "share_address":share_address,
            "alias":app.get_contact_edit_name().trim(), "address":app.get_contact_edit_address().trim(),
        });
        dispatch(&app, params, Some(code));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_positive_whole_numbers_can_set_a_limit() {
        for input in ["", "-1", "0", " 2", "+3", "unlimited", "1.5", "2147483648"] {
            assert_eq!(parse_limit(input), None);
        }
        assert_eq!(parse_limit("1"), Some(1));
        assert_eq!(parse_limit("2147483647"), Some(i32::MAX));
    }

    const OTHER: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    const CODE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn chat_requests_stay_bound_to_one_card_and_one_unlock(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        app.set_page(1);
        app.set_sheet(6);
        wire(&app);
        card_ui::wire_import(&app);
        with(|f| f.testnet = Some(false));
        let ui = app.global::<ChatRequests>();
        let link = crate::contact_card::card_text("Other", OTHER, "", false).ok_or("card")?;
        app.invoke_contact_paste_card(format!("{link}&invite={CODE}").into());
        assert!(ui.get_invited() && app.get_contact_card_filled());
        assert_eq!(ui.get_card_key(), OTHER);
        assert_eq!(with(|f| f.contacts.len()), 0);
        apply(
            &app,
            json!({
                "mode":"card","code":CODE,"ready":true,"remaining":9,
                "incoming":[
                    {"id":"deadbeef","npub":OTHER,"name":"A\u{202e}B","text":"Hi","address":""},
                    {"id":"abc","npub":"not-a-key","name":"Invalid"}
                ],
                "outgoing":[{"npub":OTHER,"state":"sent"}],
                "blocked":[OTHER]
            }),
        );
        assert_eq!(ui.get_code(), CODE);
        assert_eq!(ui.get_remaining(), 9);
        assert_eq!(ui.get_card_state(), "sent");
        assert_eq!(ui.get_incoming().row_count(), 1);
        let item = ui.get_incoming().row_data(0).ok_or("request")?;
        assert_eq!(item.name, "AB");
        assert_eq!(item.message, "Hi");
        assert_eq!(item.token, "deadbeef");
        assert_eq!(item.npub, OTHER);
        assert_eq!(ui.get_blocked().row_count(), 1);
        app.invoke_contact_paste_card(link.into());
        assert!(!ui.get_invited() && with(|f| f.card_invite.is_none()));
        apply(&app, json!({"mode":"off","code":CODE,"ready":true}));
        assert!(ui.get_code().is_empty() && ui.get_card_state().is_empty());
        ui.invoke_show(true);
        app.set_contact_edit_npub("changed".into());
        ui.invoke_send("Sender".into(), "Message".into(), false);
        assert!(ui.get_failed() && !ui.get_busy());
        remember_card(&app, OTHER, Some(CODE.to_string()));
        apply(
            &app,
            json!({"mode":"card","code":CODE,"ready":true,"remaining":9,"blocked":[OTHER]}),
        );
        assert_eq!(ui.get_limit(), 10);
        ui.invoke_dismiss();
        apply(&app, json!({"mode":"card","code":CODE,"ready":true,"used":31,"limit":50,"remaining":19}));
        assert_eq!(ui.get_remaining(), 19);
        ui.invoke_show(false);
        ui.invoke_edit_limit();
        ui.invoke_dismiss();
        assert!(ui.get_open() && !ui.get_editing_limit());
        apply(&app, json!({"mode":"card","code":CODE,"ready":true,"used":31,"limit":"unlimited","remaining":null}));
        assert!(ui.get_unlimited() && !ui.get_exhausted());
        assert_eq!(ui.get_used(), "31");
        ui.invoke_edit_limit();
        assert_eq!(ui.get_limit_code(), CODE);
        end_session(Some(&app));
        assert!(ui.get_limit_code().is_empty() && ui.get_used().is_empty());
        assert!(!ui.get_open() && !ui.get_ready() && !ui.get_invited());
        assert!(ui.get_code().is_empty() && ui.get_card_key().is_empty());
        assert_eq!(ui.get_blocked().row_count(), 0);
        assert_eq!(ui.get_remaining(), 0);
        assert!(with(|f| f.card_invite.is_none()));
        Ok(())
    }
}
