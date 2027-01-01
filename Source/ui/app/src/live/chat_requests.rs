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

// The host validates UTF-8 byte length, including for a name filled in from a card.
fn valid_sender(text: &str) -> bool {
    let name = text.trim();
    !name.is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}

pub(super) fn apply_poll(app: &App, status: Option<Value>) {
    match status {
        Some(value) => {
            with(|f| f.introductions = super::card_ui::introductions(&value));
            super::meet::apply(app, &value);
            apply(app, value);
        }
        None => {
            // Keep the invitation identity and the one-issue latch, but suspend
            // the QR and all exports of this code until its quota is known.
            app.global::<ChatRequests>().set_quota_unavailable(true);
        }
    }
}

fn parse_limit(text: &str) -> Option<i32> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n > 0)
}

fn token(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn quota(status: &Value) -> (i32, u64, i32) {
    let remaining = field(status, "remaining").as_u64().and_then(|n| i32::try_from(n).ok());
    let (limit, used) = match (status.get("limit"), field(status, "used").as_u64()) {
        (Some(Value::String(s)), Some(n)) if s == "unlimited" => return (-1, n, 0),
        (Some(amount), Some(n)) => (amount.as_u64().and_then(|a| i32::try_from(a).ok()).unwrap_or(0), n),
        _ => return (0, 0, 0),
    };
    let left = remaining.filter(|&r| r as u64 == (limit as u64).saturating_sub(used)).unwrap_or(0);
    (limit, used, left)
}

// A press is identified by the host's stable id or full key. Never use a
// row index: another request can arrive between refreshes.
pub(super) fn apply(app: &App, status: Value) {
    let ui = app.global::<ChatRequests>();
    if ui.get_busy() {
        return;
    }
    ui.set_quota_unavailable(false);
    let mode = string(&status, "mode");
    ui.set_ready(field(&status, "ready").as_bool().unwrap_or_default());
    ui.set_mode(mode.into());
    let epoch = string(&status, "epoch");
    let valid = ui.get_ready() && mode == "card" && token(epoch) && field(&status, "cards").is_array();
    if !valid || epoch != ui.get_epoch().as_str() {
        ui.invoke_reset_card();
    }
    ui.set_epoch(if valid { epoch.into() } else { SharedString::new() });
    ui.set_cards_full(field(&status, "cards_full").as_bool() == Some(true));
    let id = ui.get_card_id();
    if !id.is_empty() {
        let card = list(&status, "cards").find(|c| string(c, "id") == id.as_str());
        // Missing or invalid status must not enable export.
        let (cap, spent, left) = quota(card.unwrap_or(&Value::Null));
        ui.set_limit(cap);
        ui.set_used(spent.to_string().into());
        ui.set_remaining(left);
    }
    // Preserve focus and in-progress clicks across unchanged periodic polls.
    let arrivals: Vec<_> = list(&status, "incoming").filter_map(incoming).collect();
    let sent: Vec<_> = list(&status, "outgoing").filter_map(outgoing).collect();
    super::notices::grouped::requests(app, &arrivals, &sent);
    if !ui.get_incoming().iter().eq(arrivals.iter().cloned()) {
        ui.set_incoming(model(arrivals));
    }
    if !ui.get_outgoing().iter().eq(sent.iter().cloned()) {
        ui.set_outgoing(model(sent));
    }
    let contacts: Vec<SharedString> = list(&status, "blocked_contacts")
        .filter_map(Value::as_str)
        .filter(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(SharedString::from).collect();
    if !ui.get_blocked_contacts().iter().eq(contacts.iter().cloned()) {
        let routes = app.global::<crate::ui::ContactRoutes>();
        let mut rows: Vec<_> = routes.get_rows().iter().collect();
        for row in &mut rows { row.blocked = contacts.contains(&row.key); }
        routes.set_rows(model(rows));
        ui.set_blocked_contacts(model(contacts));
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
    ui.set_edit_epoch(SharedString::new());
    ui.set_composing(false);
    ui.set_busy(false);
    ui.set_failed(false);
    forget_card(app);
    ui.invoke_close_card();
    apply(app, Value::Null);
}

// Only a successful save can attach a code to the open card.
// Polls, toggling, copying and exporting never mint invitations.
fn select_card(app: &App, status: &Value) -> bool {
    let ui = app.global::<ChatRequests>();
    let epoch = string(status, "epoch");
    if !ui.get_editing_limit() || epoch != ui.get_edit_epoch().as_str() || !token(epoch)
        || !matches!(app.get_sheet(), 23 | 27)
    {
        return false;
    }
    let issued = &status["issued"];
    let old = ui.get_card_id();
    let id = if old.is_empty() { string(issued, "id") } else { old.as_str() };
    if !token(id) || !list(status, "cards").any(|c| string(c, "id") == id && quota(c).0 != 0) {
        return false;
    }
    if old.is_empty() {
        let code = string(issued, "code");
        if !token(code) || code == epoch {
            return false;
        }
        ui.set_card_code(code.into());
        ui.set_card_id(id.into());
    }
    ui.set_include_invite(true);
    true
}

fn dispatch(app: &App, params: Value, code: Option<Zeroizing<String>>) {
    let ui = app.global::<ChatRequests>();
    // an answer is given in the list of people as well, without the window of requests
    let answer = matches!(string(&params, "action"), "accept" | "decline" | "block");
    if !(ui.get_open() || answer) || !ui.get_ready() || ui.get_busy() {
        return;
    }
    let Some(client) = client() else {
        return ui.set_failed(true);
    };
    ui.set_busy(true);
    ui.set_failed(false);
    if answer { app.set_wait_note(SharedString::new()); }
    let accepting = string(&params, "action") == "accept";
    let decided = matches!(string(&params, "action"), "accept" | "decline" | "block").then(|| {
        let id = string(&params, "id").to_owned();
        ui.get_incoming().iter().find(|row| row.token == id.as_str()).map(|row| row.name)
    }).flatten();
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
                    if let Some(who) = &decided { super::notices::decided(app, accepting, who, tr("chat request", "запрос на переписку")); }
                    if let Some(key) = status.get("added_key").and_then(Value::as_str) {
                        if accepting { super::notices::grouped::accepted(key); }
                        super::contact_phrase::after_add(app, key.to_owned());
                    }
                    let saved = !ui.get_editing_limit() || select_card(app, &status);
                    apply(app, status);
                    if !saved {
                        ui.set_failed(true);
                    } else if ui.get_editing_limit() {
                        ui.invoke_dismiss();
                    }
                }
                Err(err) => {
                    ui.set_failed(true);
                    if answer { app.set_wait_note(super::say(&err).into()); }
                }
            }
            // Invalidates any refresh that started before this answer.
            refresh(app);
        },
    );
}

// Only an explicitly displayed own card is eligible. Keep the latch
// across polls, an exhausted quota and a failed issue (a reply may be lost).
fn start_default(app: &App) -> Option<(i32, SharedString)> {
    let ui = app.global::<ChatRequests>();
    let epoch = ui.get_epoch();
    if app.get_page() != 1 || !matches!(app.get_sheet(), 23 | 27)
        || !app.get_identity_made() || app.get_phrase().is_empty()
        || ui.get_quota_unavailable() || ui.get_attempted() || ui.get_busy() || ui.get_open()
        || ui.get_mode() != "card" || !ui.get_ready() || !token(&epoch)
        || !ui.get_card_id().is_empty()
    {
        return None;
    }
    ui.set_attempted(true);
    ui.set_include_invite(true);
    if ui.get_cards_full() { return None; }
    ui.set_busy(true);
    Some((ui.get_card_generation(), epoch))
}

fn finish_default(app: &App, generation: i32, epoch: &str, status: &Value) {
    let ui = app.global::<ChatRequests>();
    ui.set_busy(false);
    if generation != ui.get_card_generation() || app.get_page() != 1
        || !matches!(app.get_sheet(), 23 | 27) || !ui.get_include_invite()
        || ui.get_epoch().as_str() != epoch || string(status, "epoch") != epoch
        || string(status, "mode") != "card" || status["ready"] != true
    {
        return;
    }
    let issued = &status["issued"];
    let id = string(issued, "id");
    let code = string(issued, "code");
    if token(id) && token(code) && code != epoch && list(status, "cards")
        .any(|c| string(c, "id") == id && quota(c) == (1, 0, 1))
    {
        ui.set_card_code(code.into());
        ui.set_card_id(id.into());
        apply(app, status.clone());
    }
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.global::<ChatRequests>().on_prepare_card(move || {
        let (Some(app), Some(client)) = (weak.upgrade(), client()) else { return };
        let Some((generation, epoch)) = start_default(&app) else { return };
        let params = json!({"action":"issue", "limit":1, "epoch":epoch.as_str()});
        spawn(&app, move || client.call("host.chat_requests", params, QUICK), move |app, result| {
            finish_default(app, generation, &epoch, &result.unwrap_or(Value::Null));
            refresh(app);
        });
    });
    let ui = app.global::<ChatRequests>();
    let weak = app.as_weak();
    ui.on_dismiss(move || {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<ChatRequests>();
        if !ui.get_open() || ui.get_busy() {
            return;
        }
        if ui.get_editing_limit() {
            ui.set_edit_epoch(SharedString::new());
            ui.set_failed(false);
        }
        ui.set_open(false);
        if ui.get_composing() && !ui.get_card_state().is_empty() && app.get_sheet() == 6 {
            close_sheet(&app);
        }
        ui.set_composing(false);
        address_book::return_to_book(&app);
    });
    ui.on_valid_sender(|name| valid_sender(&name));
    ui.on_valid_limit(|s| parse_limit(&s).is_some());
    let weak = app.as_weak();
    ui.on_save_limit(move |text, unlimited| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<ChatRequests>();
        let epoch = ui.get_edit_epoch();
        if ui.get_quota_unavailable() || epoch.is_empty() || ui.get_mode() != "card" || epoch != ui.get_epoch() {
            return ui.set_failed(true);
        }
        let limit = if unlimited {
            json!("unlimited")
        } else if let Some(n) = parse_limit(&text) {
            json!(n)
        } else {
            return ui.set_failed(true);
        };
        if !matches!(app.get_sheet(), 23 | 27) {
            return ui.set_failed(true);
        }
        let code = ui.get_card_code();
        if code.is_empty() {
            dispatch(&app, json!({"action":"issue","limit":limit,"epoch":epoch.as_str()}), None);
        } else {
            let params = json!({"action":"limit","limit":limit});
            dispatch(&app, params, Some(Zeroizing::new(code.to_string())));
        }
    });
    let weak = app.as_weak();
    ui.on_act(move |action, value| {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<ChatRequests>().get_composing() || app.global::<ChatRequests>().get_editing_limit() {
            return;
        }
        let params = match action.as_str() {
            "mode" => json!({"action":"mode","mode":value.as_str()}),
            "confirm-mode" => {
                let incoming = app.global::<ChatRequests>().get_incoming();
                let tokens: Vec<_> = incoming.iter().map(|row| json!(row.token.as_str())).collect();
                json!({"action":"mode","mode":value.as_str(),"confirmed_incoming":tokens})
            }
            "rotate" => json!({"action":"rotate"}),
            "accept" | "decline" | "block" => json!({"action":action.as_str(),"id":value.as_str()}),
            "block-contact" | "unblock-contact" => {
                let rows = app.global::<crate::ui::ContactRoutes>().get_rows();
                let peer = rows.iter().find(|r| r.key == value)
                    .and_then(|r| usize::try_from(r.peer).ok())
                    .and_then(|i| rows.row_data(i))
                    .map(|r| r.key.to_string()).unwrap_or_default();
                json!({"action": action.as_str(), "key": value.as_str(), "peer":peer})
            }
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
            || !ui.get_card_state().is_empty() || message.chars().count() > 200 || !valid_sender(&name) {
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

    #[test]
    fn sender_name_respects_the_wire_byte_limit() {
        assert!(valid_sender(&"я".repeat(32)));
        assert!(!valid_sender(&"я".repeat(33)));
        assert!(valid_sender(&"a".repeat(64)));
        assert!(!valid_sender("   "));
    }

    /// The list of people gives the answer itself. Without a host it fails, and
    /// that is seen: a press that did nothing said nothing.
    #[test]
    fn a_request_is_answered_without_its_window() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::chat_requests::tests::a_request_is_answered_without_its_window");
        crate::keys_tests::window()?;
        let app = App::new()?;
        app.set_page(1);
        wire(&app);
        let ui = app.global::<ChatRequests>();
        ui.set_ready(true);
        for (action, reaches) in [("rotate", false), ("accept", true), ("decline", true), ("block", true)] {
            ui.set_failed(false);
            assert!(!ui.get_open());
            ui.invoke_act(action.into(), "deadbeef".into());
            assert_eq!(ui.get_failed(), reaches, "{action}");
        }
        Ok(())
    }

    const OTHER: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    const CODE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn chat_requests_stay_bound_to_one_card_and_one_unlock(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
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
                "mode":"card","epoch":CODE,"ready":true,"cards":[],
                "incoming":[
                    {"id":"deadbeef","npub":OTHER,"name":"A\u{202e}B","text":"Hi","address":""},
                    {"id":"abc","npub":"not-a-key","name":"Invalid"}
                ],
                "outgoing":[{"npub":OTHER,"state":"sent"}],
                "blocked":[OTHER]
            }),
        );
        assert_eq!(ui.get_epoch(), CODE);
        assert_eq!(ui.get_remaining(), 1);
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
        assert!(ui.get_epoch().is_empty() && ui.get_card_state().is_empty());
        ui.invoke_show(true);
        app.set_contact_edit_npub("changed".into());
        ui.invoke_send("Sender".into(), "Message".into(), false);
        assert!(ui.get_failed() && !ui.get_busy());
        remember_card(&app, OTHER, Some(CODE.to_string()));
        apply(
            &app,
            json!({"mode":"card","code":CODE,"ready":true,"remaining":9,"blocked":[OTHER]}),
        );
        // Earlier hosts expose only a shared code. Do not use it.
        assert!(ui.get_epoch().is_empty() && ui.get_card_code().is_empty());
        ui.invoke_dismiss();
        apply(&app, json!({"mode":"card","epoch":CODE,"ready":true,"cards":[]}));
        assert_eq!(ui.get_remaining(), 1);
        app.set_sheet(23);
        ui.invoke_edit_limit();
        let id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let private = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut saved = json!({"mode":"card","epoch":CODE,"ready":true,
            "issued":{"id":id,"code":private},
            "cards":[{"id":id,"used":0,"limit":1,"remaining":1}]});
        assert!(start_default(&app).is_none()); // manual editor is open
        ui.invoke_dismiss();
        assert!(start_default(&app).is_none()); // no message key
        app.set_identity_made(true);
        app.set_phrase(OTHER.into());
        let (generation, epoch) = start_default(&app).ok_or("new invitation")?;
        assert!(ui.get_busy() && ui.get_include_invite());
        assert!(start_default(&app).is_none());
        finish_default(&app, generation, &epoch, &saved);
        assert_eq!(ui.get_card_code(), private);
        assert_eq!((ui.get_limit(), ui.get_remaining()), (1, 1));
        apply_poll(&app, None);
        assert!(ui.get_quota_unavailable() && ui.get_include_invite());
        assert!(start_default(&app).is_none());
        apply_poll(&app, Some(saved.clone()));
        assert!(!ui.get_quota_unavailable());
        assert_eq!(ui.get_card_code(), private);
        ui.set_include_invite(false);
        apply(&app, saved.clone());
        assert!(!ui.get_include_invite() && start_default(&app).is_none());
        ui.invoke_close_card();
        let (generation, epoch) = start_default(&app).ok_or("second card")?;
        ui.invoke_close_card();
        finish_default(&app, generation, &epoch, &saved);
        assert!(ui.get_card_code().is_empty() && !ui.get_include_invite());
        app.set_sheet(27);
        let (generation, epoch) = start_default(&app).ok_or("My")?;
        finish_default(&app, generation, &epoch, &Value::Null);
        assert!(start_default(&app).is_none() && ui.get_card_code().is_empty());
        ui.invoke_close_card();
        ui.set_cards_full(true);
        assert!(start_default(&app).is_none() && !ui.get_busy());
        ui.invoke_close_card();
        ui.set_cards_full(false);
        app.set_sheet(23);
        ui.invoke_edit_limit();
        assert!(select_card(&app, &saved));
        apply(&app, saved.clone());
        ui.invoke_dismiss();
        assert_eq!(ui.get_card_code(), private);
        assert!(ui.get_include_invite() && !ui.get_exhausted());
        saved["issued"] = Value::Null;
        saved["cards"][0]["used"] = json!(1);
        saved["cards"][0]["remaining"] = json!(0);
        apply(&app, saved.clone());
        assert!(ui.get_exhausted());
        ui.invoke_edit_limit();
        saved["cards"][0] = json!({"id":id,"used":1,"limit":"unlimited","remaining":null});
        assert!(select_card(&app, &saved));
        apply(&app, saved);
        assert_eq!(ui.get_card_code(), private);
        assert!(ui.get_unlimited() && !ui.get_exhausted());
        assert_eq!(ui.get_used(), "1");
        assert_eq!(ui.get_edit_epoch(), CODE);
        end_session(Some(&app));
        assert!(ui.get_edit_epoch().is_empty() && ui.get_card_code().is_empty());
        assert!(!ui.get_open() && !ui.get_ready() && !ui.get_invited());
        assert!(ui.get_epoch().is_empty() && ui.get_card_key().is_empty());
        assert_eq!(ui.get_blocked().row_count(), 0);
        assert_eq!(ui.get_remaining(), 1);
        assert!(with(|f| f.card_invite.is_none()));
        Ok(())
    }
}
