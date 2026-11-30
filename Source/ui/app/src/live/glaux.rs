use super::{client, foreign_line, json, refresh, say, spawn, tr, App, ComponentHandle, ContactRec, Value, QUICK, SIGN};
use crate::ui::{Glaux, Settings};
use std::net::SocketAddr;

fn signed_invite(text: &str) -> bool {
    text.starts_with("glaux2:") && text.len() > "glaux2:".len() && text.len() <= 1024
        && text.bytes().all(|b| b.is_ascii_graphic())
}

fn invitation_fields(invite: &str, expected_key: &str) -> serde_json::Map<String, Value> {
    let mut params = serde_json::Map::new();
    params.insert("invite".into(), invite.into());
    if !expected_key.is_empty() {
        params.insert("expected_key".into(), expected_key.into());
    }
    params
}

fn invitation_params(invite: &str, expected_key: &str) -> Value {
    Value::Object(invitation_fields(invite, expected_key))
}

fn save_params(invite: &str, expected_key: &str, name: &str, endpoint: &str) -> Value {
    let mut params = invitation_fields(invite, expected_key);
    params.insert("name".into(), name.into());
    params.insert("endpoint".into(), endpoint.into());
    Value::Object(params)
}

struct Review<'a> {
    key: &'a str,
    code: &'a str,
    endpoint: &'a str,
    previous: Option<&'a str>,
}

impl<'a> Review<'a> {
    fn read(reply: &'a Value, expected_key: &str) -> Option<Self> {
        let key = reply.get("key")?.as_str()?;
        super::hex32(key)?;
        if !expected_key.is_empty() && expected_key != key {
            return None;
        }
        let code = reply.get("check_code")?.as_str()?;
        if code.is_empty() || code.len() > 256 || !code.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
            return None;
        }
        let endpoint = reply.get("endpoint")?.as_str()?;
        endpoint.parse::<SocketAddr>().ok()?;
        let previous = match reply.get("previous_endpoint")? {
            Value::Null => None,
            value => {
                let address = value.as_str()?;
                address.parse::<SocketAddr>().ok()?;
                Some(address)
            }
        };
        Some(Self { key, code, endpoint, previous })
    }
}

pub(super) struct Status {
    enabled: bool,
    listen: String,
    advertise: String,
    invite: String,
    problem: String,
    inbox_issue: String,
    damaged_inbox: bool,
}

impl Status {
    pub(super) fn read(reply: Value) -> Option<Self> {
        let enabled = reply.get("enabled")?.as_bool()?;
        let listen = reply.get("listen").and_then(Value::as_str).unwrap_or_default();
        if (enabled || !listen.is_empty()) && listen.parse::<SocketAddr>().is_err() {
            return None;
        }
        let advertised = reply.get("advertise").and_then(Value::as_str).unwrap_or_default();
        if !advertised.is_empty() && advertised.parse::<SocketAddr>().is_err() {
            return None;
        }
        let invite = reply.get("invite").and_then(Value::as_str).unwrap_or_default();
        if !invite.is_empty() && !signed_invite(invite) {
            return None;
        }
        Some(Self {
            enabled,
            listen: listen.to_owned(),
            advertise: advertised.to_owned(),
            invite: invite.to_owned(),
            problem: foreign_line(reply.get("problem").and_then(Value::as_str).unwrap_or_default(), 160).text,
            inbox_issue: reply.get("inbox_issue").and_then(Value::as_str)
                .filter(|issue| matches!(*issue, "damaged_inbox" | "inbox_read_retry"))
                .unwrap_or_default().to_owned(),
            damaged_inbox: reply.get("damaged_inbox").and_then(Value::as_bool) == Some(true),
        })
    }
}

pub(super) fn show(app: &App, status: Option<&Status>) {
    let g = app.global::<Glaux>();
    g.set_known(status.is_some());
    g.set_enabled(status.is_some_and(|s| s.enabled));
    if let Some(status) = status {
        g.set_listen(status.listen.as_str().into());
        g.set_advertise(status.advertise.as_str().into());
    }
    g.set_invite(status.map_or("", |s| s.invite.as_str()).into());
    g.set_problem(status.map_or("", |s| s.problem.as_str()).into());
    g.set_inbox_issue(status.map_or("", |s| s.inbox_issue.as_str()).into());
    g.set_damaged_inbox(status.is_some_and(|s| s.damaged_inbox));
}

pub(super) fn clear(app: &App) {
    show(app, None);
    let g = app.global::<Glaux>();
    g.set_initial_name("".into());
    g.set_reply_window_expired(false);
    g.set_expected_key("".into());
    g.set_listen("".into());
    g.set_advertise("".into());
    g.set_busy(false);
    clear_review(app);
    g.set_feedback("".into());
}

pub(super) fn can_deliver(app: &App, c: &ContactRec) -> bool {
    if c.glaux {
        !c.needs_signed_invite && !app.global::<Settings>().get_by_hand() && app.global::<Glaux>().get_enabled()
    } else {
        app.get_contact_delivery()
    }
}

pub(super) fn can_chat(app: &App, c: &ContactRec) -> bool {
    if c.glaux {
        !c.needs_signed_invite && app.global::<Glaux>().get_enabled()
    } else {
        app.get_identity_made()
    }
}

pub(super) fn renew_note() -> &'static str {
    tr("Edit this contact to replace its old GlauxMail invitation.",
       "Откройте «Изменить контакт» и замените старое приглашение GlauxMail.")
}

fn configure_params(enabled: bool, listen: &str, advertise: &str) -> Option<Value> {
    let listen = listen.trim();
    if !enabled {
        return Some(json!({"enabled": false, "listen": listen, "advertise": advertise.trim()}));
    }
    let bind: SocketAddr = listen.parse().ok()?;
    let advertised = advertise.trim();
    if bind.port() == 0 || (bind.ip().is_unspecified() && advertised.is_empty()) {
        return None;
    }
    if !advertised.is_empty() {
        let addr: SocketAddr = advertised.parse().ok()?;
        if addr.port() == 0 || addr.ip().is_unspecified() {
            return None;
        }
        return Some(json!({"enabled": true, "listen": bind.to_string(), "advertise": addr.to_string()}));
    }
    Some(json!({"enabled": true, "listen": bind.to_string()}))
}

fn error_message(error: &super::CallError) -> String {
    if let super::CallError::Rpc { message, .. } = error {
        let detail = match message.as_str() {
            "Invalid GlauxMail invitation" => {
                tr("Invitation could not be verified.", "Приглашение не удалось проверить.")
            }
            "GlauxMail invitation uses a different contact key" => tr(
                "This invitation belongs to a different contact.",
                "Это приглашение принадлежит другому контакту.",
            ),
            "Edit the existing GlauxMail contact to update its invitation" => tr(
                "Open the saved contact and choose Edit to update its invitation.",
                "Чтобы обновить приглашение, откройте сохранённый контакт и выберите «Изменить».",
            ),
            "The GlauxMail contact uses another Grin network" => tr(
                "This invitation is for another Grin network.",
                "Эта сеть Grin не совпадает с сетью приглашения.",
            ),
            "This is your own GlauxMail invitation" => {
                tr("This is your own invitation.", "Это ваше собственное приглашение.")
            }
            "The contact's GlauxMail encryption key changed" => tr(
                "This contact’s encryption key changed. The wallet kept the saved key.",
                "Ключ шифрования контакта изменился. Кошелёк сохранил прежний ключ.",
            ),
            _ => return say(error),
        };
        return detail.into();
    }
    say(error)
}

fn clear_review(app: &App) {
    let g = app.global::<Glaux>();
    g.set_reviewed_invite("".into());
    g.set_reviewed_key("".into());
    g.set_check_code("".into());
    g.set_reviewed_endpoint("".into());
    g.set_previous_endpoint("".into());
}

pub(super) fn open(app: &App, contact: Option<&ContactRec>) {
    if cfg!(windows) && matches!(app.get_page(), 1 | 4) {
        let g = app.global::<Glaux>();
        clear_review(app);
        g.set_feedback("".into());
        g.set_initial_name(contact.map_or("", |c| c.raw_name.as_str()).into());
        g.set_expected_key(contact.map_or("", |c| c.key.as_str()).into());
        app.set_sheet(18);
        refresh(app);
    }
}

pub(super) fn wire(app: &App) {
    let g = app.global::<Glaux>();
    clear(app);
    g.set_available(cfg!(windows));
    let weak = app.as_weak();
    g.on_open(move || {
        let Some(app) = weak.upgrade() else { return };
        open(&app, None);
    });
    let weak = app.as_weak();
    g.on_archive_damaged(move || {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if g.get_busy() || !g.get_damaged_inbox() || app.get_sheet() != 18 {
            return;
        }
        let Some(c) = client() else { return };
        g.set_busy(true);
        g.set_feedback("".into());
        spawn(
            &app,
            move || c.call("host.glaux.archive_damaged", json!({}), SIGN),
            |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                match result {
                    Ok(reply) => show(&app, reply.get("status").cloned().and_then(Status::read).as_ref()),
                    Err(error) => g.set_feedback(error_message(&error).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    g.on_configure(move |enabled, listen, advertised| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if !g.get_available() || g.get_busy() || !matches!(app.get_page(), 1 | 4) || app.get_sheet() != 18 {
            return;
        }
        if enabled && !g.get_known() {
            return;
        }
        let Some(params) = configure_params(enabled, &listen, &advertised) else {
            g.set_feedback(
                tr(
                    "Enter numeric IP:port addresses. A wildcard listener needs a reachable invitation address.",
                    "Введите числовые IP и порт. Для прослушивания всех интерфейсов нужен доступный адрес приглашения.",
                )
                .into(),
            );
            return;
        };
        let Some(c) = client() else { return };
        g.set_busy(true);
        g.set_feedback("".into());
        spawn(
            &app,
            move || c.call("host.glaux.configure", params, QUICK),
            |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                if let Err(e) = result {
                    g.set_feedback(error_message(&e).into());
                }
                refresh(app);
            },
        );
    });
    let weak = app.as_weak();
    g.on_preview(move |invite| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if !g.get_available() || g.get_busy() || !matches!(app.get_page(), 1 | 4) || app.get_sheet() != 18 {
            return;
        }
        clear_review(&app);
        let raw = invite.to_string();
        let value = raw.trim();
        if !signed_invite(value) {
            g.set_feedback(
                tr(
                    "Ask your contact for a new signed GlauxMail invitation (glaux2).",
                    "Попросите у контакта новое подписанное приглашение GlauxMail (glaux2).",
                )
                .into(),
            );
            return;
        }
        let Some(c) = client() else { return };
        let expected = g.get_expected_key().to_string();
        let params = invitation_params(value, &expected);
        g.set_busy(true);
        g.set_feedback("".into());
        spawn(
            &app,
            move || c.call("host.glaux.preview", params, QUICK),
            move |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                if app.get_sheet() != 18 || g.get_expected_key().as_str() != expected.as_str() {
                    return;
                }
                match result {
                    Ok(reply) => {
                        if let Some(review) = Review::read(&reply, &expected) {
                            g.set_reviewed_invite(raw.into());
                            g.set_reviewed_key(review.key.into());
                            g.set_check_code(review.code.into());
                            g.set_reviewed_endpoint(review.endpoint.into());
                            g.set_previous_endpoint(review.previous.unwrap_or_default().into());
                            return;
                        }
                        g.set_feedback(
                            tr("Invitation could not be verified.", "Приглашение не удалось проверить.").into(),
                        );
                    }
                    Err(e) => g.set_feedback(error_message(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    g.on_add(move |invite, name| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if !g.get_available() || g.get_busy() || !matches!(app.get_page(), 1 | 4) || app.get_sheet() != 18 {
            return;
        }
        let key = g.get_reviewed_key().to_string();
        let expected = g.get_expected_key();
        let endpoint = g.get_reviewed_endpoint();
        if invite != g.get_reviewed_invite() || g.get_check_code().is_empty() || key.is_empty()
            || endpoint.is_empty() || (!expected.is_empty() && expected.as_str() != key.as_str()) {
            return;
        }
        let (invite, name) = (invite.trim(), name.trim());
        if !signed_invite(invite) || name.is_empty() || name.chars().count() > super::NAME_CHARS {
            g.set_feedback(
                tr(
                    "Enter a contact name and paste a complete invitation.",
                    "Введите имя контакта и вставьте приглашение целиком.",
                )
                .into(),
            );
            return;
        }
        let Some(c) = client() else { return };
        let params = save_params(invite, &expected, name, &endpoint);
        g.set_busy(true);
        g.set_feedback("".into());
        spawn(
            &app,
            move || c.call("host.glaux.add", params, QUICK),
            move |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                match result {
                    Ok(value) if value.get("key").and_then(Value::as_str) == Some(key.as_str()) => {
                        g.set_feedback(tr("Contact saved", "Контакт сохранён").into());
                        clear_review(app);
                        g.set_added(g.get_added().wrapping_add(1));
                    }
                    Ok(_) => g.set_feedback(
                        tr(
                            "Contact save could not be confirmed",
                            "Сохранение контакта не подтверждено",
                        )
                        .into(),
                    ),
                    Err(e) => g.set_feedback(error_message(&e).into()),
                }
                refresh(app);
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn edit_pins_the_selected_identity_in_preview_and_save_and_uses_the_reviewed_address() -> TestResult {
        let key = "01".repeat(32);
        let other_key = "02".repeat(32);
        let invite = "glaux2:signed-card";
        let mut response = json!({"key": key, "check_code": "abcd-0123-4567",
            "previous_endpoint": "[::1]:1000", "endpoint": "127.0.0.1:2000"});
        let review = Review::read(&response, &key).checked()?;
        assert_eq!(review.previous, Some("[::1]:1000"));
        assert_eq!(invitation_params(invite, &key).get("expected_key").and_then(Value::as_str), Some(key.as_str()));
        let save = save_params(invite, &key, "Ada", review.endpoint);
        assert_eq!(save, json!({"invite":invite,"expected_key":key,"name":"Ada","endpoint":"127.0.0.1:2000"}));
        assert!(Review::read(&response, &other_key).is_none());
        assert!(invitation_params(invite, "").get("expected_key").is_none());
        assert!(save_params(invite, "", "Ada", review.endpoint).get("expected_key").is_none());
        *response.get_mut("previous_endpoint").checked()? = Value::Null;
        assert!(Review::read(&response, "").checked()?.previous.is_none());
        *response.get_mut("endpoint").checked()? = "unparsed-host:2000".into();
        assert!(Review::read(&response, &key).is_none());
        Ok(())
    }

    #[test]
    fn only_signed_invitation_format_can_advance_to_host_verification() {
        assert!(signed_invite("glaux2:signed-card"));
        assert!(!signed_invite("glaux1:unsigned-card"));
        assert!(!signed_invite("glaux2:"));
        assert!(!signed_invite(&format!("glaux2:{}", "a".repeat(1024))));
        assert!(Status::read(json!({"enabled":false,"invite":"glaux1:unsigned-card"})).is_none());
    }

    #[test]
    fn payment_delivery_is_rechecked_for_the_contact_at_the_send_boundary() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        let make = |glaux, needs_signed_invite| ContactRec {
            key: "contact".into(),
            npub: String::new(),
            raw_name: "Ada".into(),
            shown: "Ada".into(),
            address: None,
            checked: false, phrase: super::super::contact_phrase::Phrase::Idle,
            glaux,
            needs_signed_invite,
        };
        let nostr = make(false, false);
        let glaux = make(true, false);
        let needs_invite = make(true, true);
        let preferences = app.global::<Settings>();
        let mailbox = app.global::<Glaux>();
        app.set_tor_on(true);
        app.set_nostr_on(true);
        assert!(can_deliver(&app, &nostr));
        assert!(!can_deliver(&app, &glaux));
        mailbox.set_enabled(true);
        assert!(can_deliver(&app, &glaux));
        assert!(!can_deliver(&app, &needs_invite));
        app.set_nostr_on(false);
        assert!(!can_deliver(&app, &nostr));
        assert!(can_deliver(&app, &glaux));
        app.set_nostr_on(true);
        preferences.set_by_hand(true);
        assert!(!can_deliver(&app, &nostr));
        assert!(!can_deliver(&app, &glaux));
        Ok(())
    }

    #[test]
    fn chat_and_transport_receipts_follow_each_contact_independently_of_nostr() {
        let raw = json!({"contacts":[{"key":"a", "name":"Ada", "transport":"glaux","needs_signed_invite":false},
            {"key":"b","name":"Before"}, {"key":"c","name":"Mira","transport":"nostr"},
            {"key":"d","name":"Needs update","transport":"glaux","needs_signed_invite":true},
            {"key":"e","name":"Unknown card version","transport":"glaux"},
            {"key":"x","name":"Unknown","transport":"unsupported"}]});
        let view = super::super::gather_from(None, None, |method, _| match method {
            "paycore.contacts.list" => Ok(raw.clone()),
            _ => Err(super::super::CallError::Timeout),
        });
        assert_eq!(
            view.contacts
                .iter()
                .map(|c| (c.key.as_str(), c.glaux, c.needs_signed_invite))
                .collect::<Vec<_>>(),
            [("a", true, false), ("b", false, false), ("c", false, false),
             ("d", true, true), ("e", true, true)]
        );
        let receipt = super::super::chat_line(true, 1, "hi", "relay_accepted", 1, true);
        assert_eq!(
            receipt.state.as_str(),
            tr(
                "Contact’s wallet accepted the message",
                "Кошелёк контакта принял сообщение"
            )
        );
        assert!(!receipt.warn);
    }
    #[test]
    fn listener_addresses_are_numeric_and_wildcards_need_an_advertised_destination() {
        assert_eq!(
            configure_params(true, "127.0.0.1:3418", ""),
            Some(json!({"enabled":true,"listen":"127.0.0.1:3418"}))
        );
        assert!(configure_params(true, "[::]:3418", "[::1]:3419").is_some());
        for (listen, advert) in [
            ("relay.test:765", ""),
            ("0.0.0.0:3418", ""),
            ("127.0.0.1:3418", "0.0.0.0:8"),
            ("127.0.0.1:0", ""),
        ] {
            assert!(configure_params(true, listen, advert).is_none());
        }
        assert_eq!(
            configure_params(false, "0.0.0.0:9", "127.0.0.1:19"),
            Some(json!({
                "enabled":false, "listen":"0.0.0.0:9", "advertise":"127.0.0.1:19"
            }))
        );
        assert!(Status::read(json!({"enabled":true,"listen":"invalid"})).is_none());
        assert!(Status::read(json!({"enabled":true,"listen":"127.0.0.1:3418","invite":"abc\ndef"})).is_none());
    }
}
