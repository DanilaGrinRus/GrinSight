use super::{client, foreign_line, json, refresh, say, spawn, tr, with, App, ComponentHandle, ContactRec, Value, NAME_CHARS, QUICK, SIGN};
use crate::ui::{ConnectionCheck, Glaux, Settings};
use std::net::SocketAddr;

pub(super) fn signed_invite(text: &str) -> bool {
    (text.starts_with("glaux2:") || text.starts_with("glaux3:") || text.starts_with("glaux4:") || text.starts_with("glaux5:"))
        && text.len() > "glaux2:".len() && text.len() <= 1024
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

fn save_params(invite: &str, expected_key: &str, name: &str, endpoint: &str, direct: &str) -> Value {
    let mut params = invitation_fields(invite, expected_key);
    params.insert("name".into(), name.into());
    params.insert("endpoint".into(), endpoint.into());
    if !direct.is_empty() {
        params.insert("direct_endpoint".into(), direct.into());
    }
    Value::Object(params)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Route {
    #[default]
    Direct,
    I2p,
    Auto,
}

impl Route {
    pub(super) fn read(route: Option<&Value>) -> Option<Self> {
        match route {
            None => Some(Self::Direct), // legacy IP contacts and hosts
            Some(value) => Self::parse(value.as_str()?),
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "direct" => Some(Self::Direct),
            "i2p" => Some(Self::I2p),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::I2p => "i2p",
            Self::Auto => "auto",
        }
    }

    fn supports(self, peer: Self, ready: bool) -> bool {
        (ready && self != Self::Direct && peer != Self::Direct)
            || (self != Self::I2p && peer != Self::I2p)
    }
}

fn is_b32(address: &str) -> bool {
    address.strip_suffix(".b32.i2p").is_some_and(|label| {
        label.len() == 52 && (label.ends_with('a') || label.ends_with('q'))
            && label.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    })
}

fn endpoint_pair<'a>(reply: &'a Value, primary: &str, extra: &str) -> Option<(Option<&'a str>, Option<&'a str>)> {
    let endpoint = match reply.get(primary)? {
        Value::Null => None,
        v => Some(v.as_str()?),
    };
    let direct = match reply.get(extra) {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_str()?),
    };
    if !endpoint.is_some_and(is_b32) {
        if direct.is_some() { return None; }
        endpoint.map(str::parse::<SocketAddr>).transpose().ok()?;
    }
    direct.map(str::parse::<SocketAddr>).transpose().ok()?;
    Some((endpoint, direct))
}

struct Review<'a> {
    key: &'a str,
    code: &'a str,
    endpoint: &'a str,
    direct: Option<&'a str>,
    previous: Option<&'a str>,
    previous_direct: Option<&'a str>,
    without_expiry: bool,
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
        let (endpoint, direct) = endpoint_pair(reply, "endpoint", "direct_endpoint")?;
        let endpoint = endpoint?;
        let (previous, previous_direct) = endpoint_pair(reply, "previous_endpoint", "previous_direct_endpoint")?;
        let without_expiry = reply.get("without_expiry").and_then(Value::as_bool).unwrap_or(false);
        Some(Self { key, code, endpoint, direct, previous, previous_direct, without_expiry })
    }
}

pub(super) struct Status {
    route: Route,
    i2p: String,
    i2p_state: String,
    enabled: bool,
    configured_enabled: bool,
    auto: bool,
    reach: String,
    carrier_nat: bool,
    also: String,
    punch: String,
    outside_udp: String,
    stun: String,
    listen: String,
    advertise: String,
    invite: String,
    expires: Option<u64>,
    problem: String,
    inbox_issue: String,
    damaged_inbox: bool,
    tor_route: bool,
    beside_tor: bool,
}

impl Status {
    pub(super) fn read(reply: Value) -> Option<Self> {
        let enabled = reply.get("enabled")?.as_bool()?;
        let listen = reply.get("listen").and_then(Value::as_str).unwrap_or_default();
        let route = Route::read(reply.get("route"))?;
        let i2p = reply.get("i2p").and_then(Value::as_str).unwrap_or_default();
        let i2p_state = reply.get("i2p_state").and_then(Value::as_str).unwrap_or("off");
        if (!i2p.is_empty() && !is_b32(i2p)) || (i2p_state == "ready" && i2p.is_empty())
            || !matches!(i2p_state, "off" | "starting" | "ready" | "unavailable" | "error" | "key_error") {
            return None;
        }
        if ((enabled && route != Route::I2p) || !listen.is_empty()) && listen.parse::<SocketAddr>().is_err() {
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
            route, i2p: i2p.to_owned(), i2p_state: i2p_state.to_owned(),
            enabled,
            configured_enabled: reply.get("configured_enabled").and_then(Value::as_bool).unwrap_or(enabled),
            auto: reply.get("auto").and_then(Value::as_bool) == Some(true),
            reach: reply.get("reach").and_then(Value::as_str)
                .filter(|way| matches!(*way, "off" | "searching" | "public" | "router" | "ipv6" | "local" | "none"))
                .unwrap_or_default().to_owned(),
            carrier_nat: reply.get("carrier_nat").and_then(Value::as_bool) == Some(true),
            also: reply.get("also").and_then(Value::as_array).map(|list| {
                list.iter().filter_map(Value::as_str).filter(|a| a.parse::<SocketAddr>().is_ok())
                    .take(3).collect::<Vec<_>>().join(", ")
            }).unwrap_or_default(),
            punch: reply.get("punch").and_then(Value::as_str)
                .filter(|state| matches!(*state, "off" | "unavailable" | "no_stun" | "no_contacts" | "no_signal" | "ready"))
                .unwrap_or_default().to_owned(),
            outside_udp: reply.get("outside_udp").and_then(Value::as_str)
                .filter(|a| a.parse::<SocketAddr>().is_ok()).unwrap_or_default().to_owned(),
            stun: foreign_line(reply.get("stun").and_then(Value::as_str).unwrap_or_default(), 320).text,
            listen: listen.to_owned(),
            advertise: advertised.to_owned(),
            invite: invite.to_owned(),
            expires: reply.get("expires").and_then(Value::as_u64),
            problem: foreign_line(reply.get("problem").and_then(Value::as_str).unwrap_or_default(), 160).text,
            inbox_issue: reply.get("inbox_issue").and_then(Value::as_str)
                .filter(|issue| matches!(*issue, "damaged_inbox" | "inbox_read_retry"))
                .unwrap_or_default().to_owned(),
            damaged_inbox: reply.get("damaged_inbox").and_then(Value::as_bool) == Some(true),
            tor_route: reply.get("tor_route").and_then(Value::as_bool) == Some(true),
            beside_tor: reply.get("beside_tor").and_then(Value::as_bool) == Some(true),
        })
    }
}

pub(super) fn show(app: &App, status: Option<&Status>) {
    let g = app.global::<Glaux>();
    g.set_known(status.is_some());
    let route = status.map_or("direct", |s| s.route.name());
    if g.get_route() != route {
        g.set_allow_beside_tor(false);
        g.set_offer_reply(false);
    }
    g.set_route(route.into());
    g.set_i2p(status.map_or("", |s| s.i2p.as_str()).into());
    g.set_i2p_state(status.map_or("off", |s| s.i2p_state.as_str()).into());
    g.set_configured_enabled(status.is_some_and(|s| s.configured_enabled));
    g.set_enabled(status.is_some_and(|s| s.enabled));
    g.set_auto(status.is_some_and(|s| s.auto));
    g.set_reach(status.map_or("", |s| s.reach.as_str()).into());
    g.set_carrier_nat(status.is_some_and(|s| s.carrier_nat));
    g.set_also(status.map_or("", |s| s.also.as_str()).into());
    g.set_punch(status.map_or("", |s| s.punch.as_str()).into());
    g.set_outside_udp(status.map_or("", |s| s.outside_udp.as_str()).into());
    if let Some(status) = status {
        g.set_stun(status.stun.as_str().into());
    }
    if let Some(status) = status {
        g.set_listen(status.listen.as_str().into());
        g.set_advertise(status.advertise.as_str().into());
    }
    let invite = status.filter(|s| s.enabled && !paused(app) && issued_for(&s.invite, route))
        .map_or("", |s| s.invite.as_str());
    // The issue receipt contains the exact expiry. An older host may omit
    // it from status, so keep the receipt only while showing that same card.
    if let Some(expires) = status.and_then(|s| s.expires) {
        g.set_invite_expiry(invitation_time(expires).into());
    } else if invite != g.get_invite().as_str() {
        g.set_invite_expiry("".into());
    }
    g.set_invite_destinations(card_destinations(invite).unwrap_or_default().into());
    g.set_invite(invite.into());
    g.set_problem(status.map_or("", |s| s.problem.as_str()).into());
    g.set_inbox_issue(status.map_or("", |s| s.inbox_issue.as_str()).into());
    g.set_damaged_inbox(status.is_some_and(|s| s.damaged_inbox));
    g.set_tor_route(status.is_some_and(|s| s.tor_route));
    g.set_beside_tor(status.is_some_and(|s| s.beside_tor));
}

pub(super) fn clear(app: &App) {
    show(app, None);
    let g = app.global::<Glaux>();
    g.set_allow_beside_tor(false);
    g.set_initial_name("".into());
    g.set_reply_window_expired(false);
    g.set_expected_key("".into());
    g.set_listen("".into());
    g.set_advertise("".into());
    g.set_blocked(crate::model(Vec::new()));
    g.set_busy(false);
    g.set_invitations(crate::model(Vec::new()));
    g.set_invite_expiry("".into());
    clear_review(app);
    g.set_feedback("".into());
    g.set_channel_ask(false);
    g.set_channel_note("".into());
    clear_offer(app);
}

pub(super) fn can_deliver(app: &App, c: &ContactRec) -> bool {
    if !c.channel_active { return false; }
    if c.glaux {
        can_chat(app, c) && !app.global::<Settings>().get_by_hand()
    } else {
        app.get_contact_delivery()
    }
}

fn paused(app: &App) -> bool {
    let check = app.global::<ConnectionCheck>();
    check.get_pending() || check.get_glaux_paused()
}

pub(super) fn can_chat(app: &App, c: &ContactRec) -> bool {
    if !c.channel_active { return false; }
    if c.glaux {
        let g = app.global::<Glaux>();
        !c.needs_signed_invite && g.get_enabled() && !paused(app)
            && Route::parse(&g.get_route()).is_some_and(|local| local.supports(c.glaux_route, g.get_i2p_ready()))
    } else {
        app.get_nostr_on() && app.get_identity_made()
    }
}

pub(super) fn renew_note() -> &'static str {
    tr("Edit this contact to replace its old GlauxMail invitation.",
       "Откройте «Изменить контакт» и замените старое приглашение GlauxMail.")
}

fn configure_route(route: &str, enabled: bool, listen: &str, advertise: &str) -> Option<Value> {
    let selected = Route::parse(route)?;
    let mut params = if selected == Route::I2p {
        configure_params(enabled, "", "")?
    } else {
        configure_params(enabled, listen, advertise)?
    };
    params.as_object_mut()?.insert("route".into(), selected.name().into());
    Some(params)
}

fn configure_params(enabled: bool, listen: &str, advertise: &str) -> Option<Value> {
    let listen = listen.trim();
    if !enabled {
        return Some(json!({"enabled": false, "listen": listen, "advertise": advertise.trim()}));
    }
    // Nothing typed: the wallet finds an address by itself.
    if listen.is_empty() && advertise.trim().is_empty() {
        return Some(json!({"enabled": true, "listen": "", "advertise": ""}));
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
            "The GlauxMail invitation journal is full of active invitations. Wait for one to expire." => tr(
                "The invitation journal is full. Try again after an active invitation expires.",
                "Журнал приглашений заполнен. Попробуйте снова, когда истечёт одно из действующих приглашений.",
            ),
            "Invalid GlauxMail invitation" => {
                tr("Invitation could not be verified.", "Приглашение не удалось проверить.")
            }
            "The GlauxMail invitation has expired; ask for a new one" =>
                tr("The invitation has expired, ask for a new one", "Приглашение истекло, попросите новое"),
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
            "Give up to three STUN servers as host:port" => tr(
                "Give up to three STUN servers as host:port.",
                "Укажите до трёх STUN-серверов в виде host:port.",
            ),
            "GlauxMail is still looking for an address your contact can reach" => tr(
                "The wallet is still looking for an address your contact can reach. Try again in a few seconds.",
                "Кошелёк ещё ищет адрес, по которому до вас дозвонится контакт. Попробуйте через несколько секунд.",
            ),
            "This is your own GlauxMail invitation" => {
                tr("This is your own invitation.", "Это ваше собственное приглашение.")
            }
            "The contact's GlauxMail encryption key changed" => tr(
                "This contact’s encryption key changed. The wallet kept the saved key.",
                "Ключ шифрования контакта изменился. Кошелёк сохранил прежний ключ.",
            ),
            // 0.5.2: every refusal of GlauxMail says why
            "Enable the GlauxMail listener and set an invitation address" => tr(
                "Turn on GlauxMail reception first: an invitation holds the address at which your wallet answers.",
                "Сначала включите приём GlauxMail: в приглашении указан адрес, по которому отвечает ваш кошелёк.",
            ),
            "Set a listener address and a reachable invitation address" => tr(
                "Give the listen address as IP:port and an invitation address your contact can reach.",
                "Укажите адрес приёма в виде IP:порт и адрес для приглашения, до которого дозвонится контакт.",
            ),
            "GlauxMail needs permission to use a direct connection" => tr(
                "GlauxMail needs your permission for a direct connection: turn on reception in the GlauxMail window.",
                "GlauxMail нужно ваше разрешение на прямое соединение: включите приём в окне GlauxMail.",
            ),
            "Could not save GlauxMail settings" | "Could not open GlauxMail settings" | "Invalid GlauxMail settings" => tr(
                "The GlauxMail settings file could not be read or saved. Check that the wallet’s folder can be written to.",
                "Файл настроек GlauxMail не удалось прочитать или сохранить. Проверьте, что в папку кошелька можно писать.",
            ),
            "The GlauxMail encryption key is already used by another contact" => tr(
                "This invitation’s encryption key already belongs to another of your contacts.",
                "Ключ шифрования из этого приглашения уже принадлежит другому вашему контакту.",
            ),
            "Ask the contact for a new signed GlauxMail invitation" => tr(
                "Ask your contact for a new signed GlauxMail invitation (glaux3).",
                "Попросите у контакта новое подписанное приглашение GlauxMail (glaux3).",
            ),
            "Choose an invitation lifetime of 1, 7 or 30 days" => tr(
                "Choose an invitation lifetime of 1, 7 or 30 days.",
                "Выберите срок приглашения: 1, 7 или 30 дней.",
            ),
            _ => {
                let said = say(error);
                let shown = foreign_line(message, 160);
                if said == tr("The wallet refused", "Кошелёк отказал") && !shown.text.is_empty() {
                    return crate::fill(tr("GlauxMail refused: {}", "GlauxMail отказал: {}"), &[&shown.text]);
                }
                return said;
            }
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
    g.set_reviewed_direct_endpoint("".into());
    g.set_previous_direct_endpoint("".into());
    g.set_previous_endpoint("".into());
    g.set_reviewed_without_expiry(false);
}

pub(super) fn open(app: &App, contact: Option<&ContactRec>) {
    if app.global::<Glaux>().get_available() && matches!(app.get_page(), 1 | 4) {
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
    g.set_available(true);
    wire_channel(app);
    let weak = app.as_weak();
    g.on_open(move || {
        let Some(app) = weak.upgrade() else { return };
        open(&app, None);
    });
    let weak = app.as_weak();
    g.on_issue(move |days| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if paused(&app) || !g.get_can_invite() || g.get_busy() || app.get_sheet() != 18 || !matches!(days, 1 | 7 | 30) {
            return;
        }
        let Some(c) = client() else { return };
        g.set_busy(true);
        g.set_feedback("".into());
        let route = g.get_route().to_string();
        spawn(&app, move || c.call("host.glaux.issue", json!({ "days": days, "expected_route": route }), QUICK), |app, result| {
            let g = app.global::<Glaux>();
            g.set_busy(false);
            if app.get_sheet() != 18 { return; }
            match result {
                Ok(reply) => {
                    if let (Some(card), Some(expires)) = (reply.get("invite").and_then(Value::as_str), reply.get("expires").and_then(Value::as_u64)) {
                        if !paused(app) && g.get_enabled() && issued_for(card, &g.get_route()) && expires > super::unix_now() {
                            g.set_invite_destinations(card_destinations(card).unwrap_or_default().into());
                            g.set_invite(card.into());
                            g.set_invite_expiry(invitation_time(expires).into());
                            g.set_invitations(crate::model(Vec::new()));
                            g.invoke_list_invitations();
                            return;
                        }
                    }
                    g.set_feedback(tr("Invitation could not be verified.", "Приглашение не удалось проверить.").into());
                }
                Err(e) => g.set_feedback(error_message(&e).into()),
            }
        });
    });
    let weak = app.as_weak();
    g.on_list_invitations(move || {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if g.get_busy() || app.get_sheet() != 18 { return; }
        let Some(c) = client() else { return };
        g.set_busy(true);
        spawn(&app, move || c.call("host.glaux.invitations", json!({}), QUICK), |app, result| {
            let g = app.global::<Glaux>();
            g.set_busy(false);
            if app.get_sheet() != 18 { return; }
            match result {
                Ok(reply) => {
                    let items = reply.get("invitations").and_then(Value::as_array).into_iter()
                        .flatten().take(200).filter_map(invitation_line).collect();
                    g.set_invitations(crate::model(items));
                }
                Err(e) => g.set_feedback(error_message(&e).into()),
            }
        });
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
                    Ok(reply) => show(app, reply.get("status").cloned().and_then(Status::read).as_ref()),
                    Err(error) => g.set_feedback(error_message(&error).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    g.on_configure(move |enabled, listen, advertised, route| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        // Network settings may only stop the current listener. Starting or
        // changing its route still belongs to the full GlauxMail dialog.
        let stopping = app.get_sheet() == 16 && !enabled && g.get_known() && route == g.get_route()
            && (g.get_configured_enabled() || g.get_enabled());
        if !g.get_available() || g.get_busy() || !matches!(app.get_page(), 1 | 4)
            || (app.get_sheet() != 18 && !stopping) {
            return;
        }
        if enabled && (!g.get_known() || paused(&app)) {
            return;
        }
        let Some(mut params) = configure_route(&route, enabled, &listen, &advertised) else {
            g.set_feedback(
                tr(
                    "Enter numeric IP:port addresses. A wildcard listener needs a reachable invitation address.",
                    "Введите числовые IP и порт. Для прослушивания всех интерфейсов нужен доступный адрес приглашения.",
                )
                .into(),
            );
            return;
        };
        // Allow opting in before Tor is turned on. Direct alone never grants this.
        if enabled && route != "i2p" && !g.get_beside_tor() && (g.get_tor_route() || g.get_allow_beside_tor()) {
            if !g.get_allow_beside_tor() {
                return;
            }
            if let Some(object) = params.as_object_mut() {
                object.insert("beside_tor".into(), true.into());
                g.set_allow_beside_tor(false);
            }
        }
        let Some(c) = client() else { return };
        g.set_busy(true);
        g.set_feedback("".into());
        spawn(
            &app,
            move || c.call("host.glaux.configure", params, QUICK),
            |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                match result {
                    Ok(reply) => show(app, Status::read(reply).as_ref()),
                    Err(e) => g.set_feedback(error_message(&e).into()),
                }
                refresh(app);
            },
        );
    });
    let weak = app.as_weak();
    g.on_save_stun(move |servers| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if !g.get_available() || g.get_busy() || !g.get_known() {
            return;
        }
        let Some(c) = client() else { return };
        g.set_busy(true);
        g.set_feedback("".into());
        let params = json!({"servers": servers.trim()});
        spawn(
            &app,
            move || c.call("host.glaux.stun", params, QUICK),
            |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                match result {
                    Ok(reply) => show(app, Status::read(reply).as_ref()),
                    Err(e) => g.set_feedback(error_message(&e).into()),
                }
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
                    "Ask your contact for a new signed GlauxMail invitation (glaux3).",
                    "Попросите у контакта новое подписанное приглашение GlauxMail (glaux3).",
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
                            g.set_reviewed_direct_endpoint(review.direct.unwrap_or_default().into());
                            g.set_previous_direct_endpoint(review.previous_direct.unwrap_or_default().into());
                            g.set_previous_endpoint(review.previous.unwrap_or_default().into());
                            g.set_reviewed_without_expiry(review.without_expiry);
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
        let params = save_params(invite, &expected, name, &endpoint, &g.get_reviewed_direct_endpoint());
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

const EXISTING: &str = "Edit the existing GlauxMail contact to update its invitation";

fn clear_offer(app: &App) {
    let g = app.global::<Glaux>();
    g.set_offer_invite("".into());
    g.set_offer_name("".into());
    g.set_offer_key("".into());
    g.set_offer_endpoint("".into());
    g.set_offer_direct_endpoint("".into());
    g.set_offer_known(false);
    g.set_offer_save_name("".into());
    g.set_offer_reply(false);
    g.set_offer_note("".into());
}

/// The name a direct contact is saved under beside the Nostr contact it came from.
fn direct_name(name: &str) -> String {
    const MARK: &str = " · GlauxMail";
    let room = NAME_CHARS.saturating_sub(MARK.chars().count());
    let mut out: String = name.trim().chars().take(room).collect();
    out.push_str(MARK);
    out
}

/// Parse only the destination fields needed for local display and route checks.
/// An incoming board offer remains unverified until the host checks its signature.
pub(super) fn glaux5_destinations(card: &str) -> Option<(String, Option<SocketAddr>)> {
    if !signed_invite(card) { return None; }
    let body = serde_json::from_str::<Value>(card.strip_prefix("glaux5:")?).ok()?;
    let invite = body.get("invite")?;
    let contact = invite.get("contact")?;
    let i2p = contact.get("i2p")?.as_str()?;
    if !is_b32(i2p) || invite.get("also").is_some() || invite.get("signal").is_some() {
        return None;
    }
    let ip = match contact.get("endpoint") {
        None => None,
        Some(value) => {
            let address = value.as_str()?.parse::<SocketAddr>().ok()?;
            if address.port() == 0 || address.ip().is_unspecified() { return None; }
            Some(address)
        }
    };
    Some((i2p.to_owned(), ip))
}

// Display what was actually signed, independently of the current router state.
// An Auto invitation issued before I2P starts can contain only IP addresses.
fn card_destinations(card: &str) -> Option<String> {
    if card.starts_with("glaux5:") {
        let (b32, ip) = glaux5_destinations(card)?;
        return Some(match ip {
            Some(ip) => format!("I2P · {b32}\nIP · {ip}"),
            None => format!("I2P · {b32}"),
        });
    }
    let wire = card.strip_prefix("glaux3:").or_else(|| card.strip_prefix("glaux4:"))?;
    let data = serde_json::from_str::<Value>(wire).ok()?;
    let ip = data.pointer("/invite/contact/endpoint")?.as_str()?.parse::<SocketAddr>().ok()?;
    let mut addresses = vec![ip.to_string()];
    if let Some(extra) = data.pointer("/invite/also") {
        for value in extra.as_array()? {
            addresses.push(value.as_str()?.parse::<SocketAddr>().ok()?.to_string());
        }
    }
    Some(format!("IP · {}", addresses.join(", ")))
}

// The host signs cards. Before displaying or sending its reply, also ensure
// that a mixed card cannot leave a wallet which requested I2P only.
fn issued_for(card: &str, route: &str) -> bool {
    if card.starts_with("glaux5:") {
        return glaux5_destinations(card).is_some_and(|(_, ip)| {
            route == "auto" || (route == "i2p" && ip.is_none())
        });
    }
    matches!(route, "direct" | "auto") && signed_invite(card)
        && (card.starts_with("glaux3:") || card.starts_with("glaux4:"))
}

fn fresh_invite(c: &super::Client, route: &str) -> Result<String, super::CallError> {
    let reply = c.call("host.glaux.issue", json!({ "days": 7, "expected_route": route }), QUICK)?;
    match reply.get("invite").and_then(Value::as_str) {
        Some(card) if issued_for(card, route) => Ok(card.to_owned()),
        _ => Err(super::CallError::Gone),
    }
}

/// 0.5.2: a direct channel through a conversation. The owner's invitation
/// goes as an ordinary message; one that came so is checked by the wallet
/// and saved on the owner's word, and can be answered with the owner's own.
fn wire_channel(app: &App) {
    let g = app.global::<Glaux>();
    let weak = app.as_weak();
    g.on_channel_open(move || {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if !g.get_available() { return; }
        let Some(contact) = with(|f| f.chat.clone().and_then(|key| f.contacts.iter().find(|c| c.key == key).cloned())) else { return };
        if contact.glaux {
            // already a direct contact: its invitation is renewed in the GlauxMail window
            open(&app, Some(&contact));
            return;
        }
        g.set_channel_name(contact.shown.as_str().into());
        g.set_channel_note("".into());
        g.set_channel_ask(true);
        refresh(&app);
    });
    let weak = app.as_weak();
    g.on_channel_send(move || {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        if paused(&app) || !g.get_can_invite() || g.get_busy() || !g.get_channel_ask() { return; }
        let route = g.get_route().to_string();
        let Some(key) = with(|f| f.chat.clone()) else { return };
        let Some(c) = client() else { return };
        g.set_busy(true);
        g.set_channel_note("".into());
        spawn(
            &app,
            move || {
                let card = fresh_invite(&c, &route)?;
                c.call("paycore.messages.send", json!({ "key": key, "text": card }), QUICK)
            },
            |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                match result {
                    Ok(_) => g.set_channel_ask(false),
                    Err(super::CallError::Gone) => g.set_channel_note(tr("Invitation could not be verified.", "Приглашение не удалось проверить.").into()),
                    Err(e) => g.set_channel_note(error_message(&e).into()),
                }
                refresh(app);
            },
        );
    });
    let weak = app.as_weak();
    g.on_offer_seen(move |invite| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        let invite = invite.trim().to_owned();
        if !g.get_available() || g.get_busy() || !signed_invite(&invite) { return; }
        let Some((shown, raw, direct)) = with(|f| {
            let key = f.chat.clone()?;
            let c = f.contacts.iter().find(|c| c.key == key)?;
            let direct: Vec<(String, String)> = f.contacts.iter().filter(|c| c.glaux).map(|c| (c.key.clone(), c.raw_name.clone())).collect();
            Some((c.shown.clone(), c.raw_name.clone(), direct))
        }) else { return };
        let Some(c) = client() else { return };
        // the owner's invitation already went into this conversation: no second one by itself
        let answered = slint::Model::iter(&app.get_chat_lines()).any(|l| l.kind == 3 && l.mine);
        clear_offer(&app);
        g.set_offer_invite(invite.as_str().into());
        g.set_offer_name(shown.as_str().into());
        // A reply may reveal an IP in direct and mixed modes. Ask the owner first.
        g.set_offer_reply(!answered && g.get_route() == "i2p");
        g.set_busy(true);
        let asked = invite.clone();
        spawn(
            &app,
            move || {
                let first = c.call("host.glaux.preview", invitation_params(&invite, ""), QUICK);
                if matches!(&first, Err(super::CallError::Rpc { message, .. }) if message == EXISTING) {
                    for (key, name) in direct {
                        if let Ok(reply) = c.call("host.glaux.preview", invitation_params(&invite, &key), QUICK) {
                            return Ok((reply, key, name));
                        }
                    }
                }
                first.map(|reply| (reply, String::new(), direct_name(&raw)))
            },
            move |app, result| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                if g.get_offer_invite().as_str() != asked.as_str() { return; }
                match result {
                    Ok((reply, expected, name)) => match Review::read(&reply, &expected) {
                        Some(review) => {
                            g.set_offer_key(review.key.into());
                            g.set_offer_endpoint(review.endpoint.into());
                            g.set_offer_direct_endpoint(review.direct.unwrap_or_default().into());
                            g.set_offer_known(!expected.is_empty());
                            g.set_offer_save_name(foreign_line(&name, NAME_CHARS).text.into());
                        }
                        None => g.set_offer_note(tr("Invitation could not be verified.", "Приглашение не удалось проверить.").into()),
                    },
                    Err(e) => g.set_offer_note(error_message(&e).into()),
                }
            },
        );
    });
    let weak = app.as_weak();
    g.on_offer_accept(move |reply| {
        let Some(app) = weak.upgrade() else { return };
        let g = app.global::<Glaux>();
        let (invite, key, endpoint) = (g.get_offer_invite().to_string(), g.get_offer_key().to_string(), g.get_offer_endpoint().to_string());
        if g.get_busy() || !signed_invite(&invite) || key.is_empty() || endpoint.is_empty() { return; }
        let known = g.get_offer_known();
        let Some((chat, name)) = with(|f| {
            let chat = f.chat.clone()?;
            let name = if known {
                f.contacts.iter().find(|c| c.key == key)?.raw_name.clone()
            } else {
                direct_name(&f.contacts.iter().find(|c| c.key == chat)?.raw_name)
            };
            Some((chat, name))
        }) else { return };
        let Some(c) = client() else { return };
        let reply = reply && !paused(&app) && g.get_can_invite();
        let route = g.get_route().to_string();
        let params = save_params(&invite, if known { key.as_str() } else { "" }, &name, &endpoint, &g.get_offer_direct_endpoint());
        g.set_busy(true);
        g.set_offer_note("".into());
        spawn(
            &app,
            move || {
                // saved first: what failed after it is said apart
                c.call("host.glaux.add", params, QUICK).map_err(|e| (false, e))?;
                if reply {
                    let card = fresh_invite(&c, &route).map_err(|e| (true, e))?;
                    c.call("paycore.messages.send", json!({ "key": chat, "text": card }), QUICK).map_err(|e| (true, e))?;
                }
                Ok(())
            },
            move |app, result: Result<(), (bool, super::CallError)>| {
                let g = app.global::<Glaux>();
                g.set_busy(false);
                match result {
                    Ok(()) => {
                        clear_offer(app);
                        g.set_added(g.get_added().wrapping_add(1));
                    }
                    Err((true, e)) => {
                        g.set_offer_endpoint("".into());
                        g.set_offer_direct_endpoint("".into());
                        g.set_offer_note(crate::fill(
                            tr("The contact is saved, but your invitation was not sent back: {}", "Контакт сохранён, но ваше приглашение в ответ не отправлено: {}"),
                            &[&error_message(&e)],
                        ).into());
                    }
                    Err((false, e)) => g.set_offer_note(error_message(&e).into()),
                }
                refresh(app);
            },
        );
    });
}

fn invitation_line(value: &Value) -> Option<slint::SharedString> {
    let issued = value.get("issued_at")?.as_u64()?;
    let expires = value.get("expires")?.as_u64()?;
    if expires <= issued { return None; }
    let source = match value.get("source")?.as_str()? {
        "manual" => tr("Manual invitation", "Ручное приглашение"),
        "board" => tr("Listing conversation", "Переписка по объявлению"),
        _ => return None,
    };
    let issued = invitation_time(issued);
    let expires = invitation_time(expires);
    let listing = value.get("listing").and_then(Value::as_str)
        .filter(|id| super::hex32(id).is_some()).and_then(|id| id.get(..12))
        .map_or_else(String::new, |hint| format!(" #{hint}"));
    Some(format!("{issued} → {expires} UTC · {source}{listing}").into())
}

fn invitation_time(seconds: u64) -> String {
    let day = super::civil_date(seconds);
    let minutes = seconds.checked_div(60).unwrap_or(0);
    let hours = minutes.checked_div(60).unwrap_or(0).checked_rem(24).unwrap_or(0);
    let minutes = minutes.checked_rem(60).unwrap_or(0);
    format!("{day} {hours:02}:{minutes:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[cfg(feature = "layout-audit")]
    #[test]
    fn delivery_opens_glaux_before_enabling_it_on_desktop_and_phone() -> Result<(), Box<dyn std::error::Error>> {
        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let case = "live::glaux::tests::delivery_opens_glaux_before_enabling_it_on_desktop_and_phone";
        if !crate::package01_tests::in_layout_test_process(case)? { return Ok(()); }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
        for (phone, width) in [(false, 1280), (true, 360)] {
            let app = App::new()?;
            crate::set_language(&app, "en");
            app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
            app.global::<crate::ui::Device>().set_phone(phone);
            app.set_page(1);
            app.set_live(true);
            app.global::<Settings>().set_by_hand(true);
            wire(&app);
            app.show()?;
            window.set_size(slint::PhysicalSize::new(width, 800));
            ElementHandle::find_by_element_id(&app, if phone { "PhoneBalance::my-details" } else { "Dashboard::flow-details" }).next().checked()?.invoke_accessible_default_action();
            slint::platform::update_timers_and_animations();
            let action = ElementHandle::find_by_accessible_label(&app, "GlauxMail")
                .find(|e| e.accessible_role() == Some(AccessibleRole::Button)).checked()?;
            action.invoke_accessible_default_action();
            assert_eq!(app.get_sheet(), 18);
            assert!(!app.global::<Glaux>().get_enabled());
            assert!(app.global::<Settings>().get_by_hand());
            app.hide()?;
        }
        Ok(())
    }

    #[test]
    fn glaux5_reviews_and_saves_both_signed_endpoints() -> TestResult {
        let key = "01".repeat(32);
        let b32 = format!("{}.b32.i2p", "a".repeat(52));
        let invite = format!("glaux5:{}", "z".repeat(1017));
        assert!(signed_invite(&invite));
        assert!(!signed_invite(&format!("{invite}x")));
        assert!(!issued_for(&invite, "i2p"));
        let strict = format!("glaux5:{}", json!({"invite":{"contact":{"i2p":b32}}}));
        let mixed = format!("glaux5:{}", json!({"invite":{"contact":{"i2p":b32,"endpoint":"127.0.0.1:2000"}}}));
        assert!(issued_for(&strict, "i2p") && issued_for(&strict, "auto"));
        assert!(!issued_for(&strict, "direct"));
        assert!(!issued_for(&mixed, "i2p") && issued_for(&mixed, "auto"));
        assert!(!issued_for(&format!("glaux5:{}", json!({"invite":{"contact":{"i2p":"bad.b32.i2p"}}})), "i2p"));
        assert!(!issued_for(&format!("glaux5:{}", json!({"invite":{"contact":{"i2p":b32},"also":["127.0.0.1:2000"]}})), "i2p"));
        assert!(!issued_for("glaux4:legacy-ip", "i2p"));
        assert!(issued_for("glaux4:legacy-ip", "auto"));
        assert_eq!(card_destinations(&strict).checked()?, format!("I2P · {b32}"));
        assert_eq!(card_destinations(&mixed).checked()?, format!("I2P · {b32}\nIP · 127.0.0.1:2000"));
        let legacy = json!({"invite":{"contact":{"endpoint":"127.0.0.1:2000"}}});
        let multiple = json!({"invite":{"contact":{"endpoint":"127.0.0.1:2000"},"also":["[::1]:2000"]}});
        assert_eq!(card_destinations(&format!("glaux3:{legacy}")).checked()?, "IP · 127.0.0.1:2000");
        assert_eq!(card_destinations(&format!("glaux4:{multiple}")).checked()?, "IP · 127.0.0.1:2000, [::1]:2000");
        let mut response = json!({"key": key, "check_code":"abcd-0123", "endpoint":b32,
            "previous_endpoint":b32, "previous_direct_endpoint":"[::1]:1000", "direct_endpoint":"127.0.0.1:2000"});
        let review = Review::read(&response, &key).checked()?;
        assert_eq!(review.previous_direct, Some("[::1]:1000"));
        let save = save_params(&invite, &key, "Ada", review.endpoint, review.direct.checked()?);
        assert_eq!(save.get("endpoint").and_then(Value::as_str), Some(b32.as_str()));
        assert_eq!(save.get("direct_endpoint").and_then(Value::as_str), Some("127.0.0.1:2000"));
        *response.get_mut("direct_endpoint").checked()? = "not-an-ip:1234".into();
        assert!(Review::read(&response, &key).is_none());
        *response.get_mut("direct_endpoint").checked()? = Value::Null;
        assert!(Review::read(&response, &key).checked()?.direct.is_none());
        for bad in ["host.b32.i2p".to_owned(), format!("{b32}:7656"), format!("{b32}.example"),
                    format!("{}b.b32.i2p", "a".repeat(51))] {
            *response.get_mut("endpoint").checked()? = bad.into();
            assert!(Review::read(&response, &key).is_none());
        }
        Ok(())
    }

    #[test]
    fn strict_i2p_discards_ip_settings_and_never_falls_back() -> TestResult {
        let config = configure_route("i2p", true, "0.0.0.0:1234", "127.0.0.1:2345").checked()?;
        assert_eq!(config, json!({"enabled":true,"route":"i2p","listen":"","advertise":""}));
        assert!(configure_route("unknown", true, "", "").is_none());
        assert!(configure_route("auto", true, "bad-ip", "127.0.0.1:2345").is_none());
        let offline = Status::read(json!({"enabled":true,"route":"i2p","i2p_state":"unavailable"})).checked()?;
        assert_eq!(offline.route, Route::I2p);
        assert!(offline.configured_enabled);
        let broken = Status::read(json!({"enabled":false,"configured_enabled":true,
            "route":"i2p","i2p_state":"key_error"})).checked()?;
        assert!(broken.configured_enabled && !broken.enabled);
        assert!(Status::read(json!({"enabled":true,"route":"i2p","i2p_state":"ready","i2p":"localhost"})).is_none());
        let old = Status::read(json!({"enabled":true,"listen":"127.0.0.1:2000"})).checked()?;
        assert_eq!(old.route, Route::Direct);
        for peer in [Route::I2p, Route::Direct, Route::Auto] {
            assert!(!Route::I2p.supports(peer, false));
            assert_eq!(Route::Auto.supports(peer, false), peer != Route::I2p);
            assert_eq!(Route::Direct.supports(peer, true), peer != Route::I2p);
            assert_eq!(Route::I2p.supports(peer, true), peer != Route::Direct);
            assert!(Route::Auto.supports(peer, true));
        }
        Ok(())
    }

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
        let save = save_params(invite, &key, "Ada", review.endpoint, "");
        assert_eq!(save, json!({"invite":invite,"expected_key":key,"name":"Ada","endpoint":"127.0.0.1:2000"}));
        assert!(Review::read(&response, &other_key).is_none());
        assert!(invitation_params(invite, "").get("expected_key").is_none());
        assert!(save_params(invite, "", "Ada", review.endpoint, "").get("expected_key").is_none());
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
        assert!(signed_invite("glaux4:signed-card"));
        assert!(!signed_invite(&format!("glaux2:{}", "a".repeat(1024))));
        assert!(Status::read(json!({"enabled":false,"invite":"glaux1:unsigned-card"})).is_none());
    }

    #[test]
    fn payment_delivery_is_rechecked_for_the_contact_at_the_send_boundary() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        let make = |glaux, needs_signed_invite| ContactRec {
            key: "contact".into(),
            npub: String::new(),
            raw_name: "Ada".into(),
            shown: "Ada".into(),
            address: None,
            checked: false, phrase: super::super::contact_phrase::Phrase::Idle,
            glaux,
            channel_active: true, needs_signed_invite,
            glaux_route: Default::default(),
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
        let mut peer = make(true, false);
        peer.glaux_route = Route::I2p;
        mailbox.set_route("i2p".into());
        mailbox.set_known(true);
        mailbox.set_i2p_state("unavailable".into());
        assert!(!can_deliver(&app, &glaux));
        assert!(!can_deliver(&app, &peer));
        assert!(!mailbox.get_can_invite());
        mailbox.set_i2p(format!("{}.b32.i2p", "a".repeat(52)).into());
        mailbox.set_i2p_state("ready".into());
        assert!(mailbox.get_can_invite());
        assert!(can_deliver(&app, &peer));
        assert!(!can_deliver(&app, &glaux));
        for (problem, note) in [
            ("GlauxMail: could not connect to the contact", "The connection is unavailable."),
            ("GlauxMail: no authenticated receipt from the contact", "Waiting for delivery confirmation. Check the connection."),
            ("", ""),
        ] {
            let status = Status::read(json!({
                "enabled":true, "route":"i2p", "i2p_state":"ready",
                "i2p":format!("{}.b32.i2p", "a".repeat(52)), "problem":problem
            })).ok_or("valid GlauxMail status")?;
            show(&app, Some(&status));
            assert_eq!(mailbox.get_problem_note(), note);
            assert_eq!(mailbox.get_i2p_status(), if problem.is_empty() { "Listening" } else { "Check status" });
            assert!(mailbox.get_can_invite());
            assert!(can_chat(&app, &peer));
            assert!(can_deliver(&app, &peer));
        }
        app.global::<ConnectionCheck>().set_glaux_paused(true);
        assert!(!can_deliver(&app, &peer));
        app.global::<ConnectionCheck>().set_glaux_paused(false);
        mailbox.set_route("direct".into());
        app.set_identity_made(true);
        app.set_nostr_on(false);
        assert!(!can_chat(&app, &nostr));
        assert!(can_chat(&app, &glaux));
        assert!(!can_deliver(&app, &nostr));
        assert!(can_deliver(&app, &glaux));
        app.set_nostr_on(true);
        assert!(can_chat(&app, &nostr));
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
        let view = super::super::gather_from(None, None, false, |method, _| match method {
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
        assert_eq!(configure_params(true, " ", ""), Some(json!({"enabled":true,"listen":"","advertise":""})));
        let found = Status::read(json!({"enabled":true,"auto":true,"reach":"router","carrier_nat":false,
            "listen":"0.0.0.0:41000","advertise":"203.0.113.7:41000"}));
        assert!(found.is_some_and(|found| found.auto && found.reach == "router"));
        let more = Status::read(json!({"enabled":true,"auto":true,"reach":"router","listen":"0.0.0.0:41000",
            "advertise":"203.0.113.7:41000","also":["[2a01:4f8::7]:41000","<i>"]}));
        assert!(more.is_some_and(|more| more.also == "[2a01:4f8::7]:41000"));
        let punched = Status::read(json!({"enabled":true,"auto":true,"reach":"local","listen":"0.0.0.0:41000",
            "punch":"ready","outside_udp":"203.0.113.9:52011","stun":"stun.example.org:3478"}));
        assert!(punched.is_some_and(|p| p.punch == "ready" && p.outside_udp == "203.0.113.9:52011" && p.stun == "stun.example.org:3478"));
        let odd = Status::read(json!({"enabled":true,"listen":"0.0.0.0:41000","punch":"x","outside_udp":"nope"}));
        assert!(odd.is_some_and(|p| p.punch.is_empty() && p.outside_udp.is_empty()));
        let odd = Status::read(json!({"enabled":true,"auto":true,"reach":"<b>","listen":"0.0.0.0:41000"}));
        assert!(odd.is_some_and(|odd| odd.reach.is_empty()));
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

    #[test]
    fn an_invitation_in_a_conversation_is_a_card_and_a_direct_contact_has_a_name_of_its_own() {
        let invite = format!("glaux4:{}", "A".repeat(80));
        let line = super::super::chat_line(false, 1, &format!(" {invite}\n"), "", 1, false);
        assert_eq!(line.kind, 3);
        assert_eq!(line.text.as_str(), invite);
        assert_eq!(super::super::chat_line(false, 1, "glaux4: come over", "", 1, false).kind, 0);
        assert_eq!(super::super::chat_line(false, 1, "glaux5:signed", "", 1, false).kind, 3);
        let name = direct_name(&"я".repeat(200));
        assert!(name.ends_with(" · GlauxMail"));
        assert_eq!(name.chars().count(), NAME_CHARS);
        assert_eq!(direct_name(" Anna "), "Anna · GlauxMail");
    }
}
