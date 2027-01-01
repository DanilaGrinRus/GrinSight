//! GlauxMail as its helper tells it: the route, the state of reception, and
//! what a signed invitation holds. An address is shown only when it is one, and
//! an invitation leaves the wallet only on the route the owner chose.
#![allow(missing_docs)]

use fly_safe_display::{foreign_line, NAME_CHARS};
use serde_json::{json, Value};
use std::net::SocketAddr;

/// The refusal that means "this contact is saved already".
pub const EXISTING: &str = "Edit the existing GlauxMail contact to update its invitation";

fn hex_id(text: &str) -> bool { text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) }

pub fn signed_invite(text: &str) -> bool {
    (text.starts_with("glaux2:") || text.starts_with("glaux3:") || text.starts_with("glaux4:") || text.starts_with("glaux5:"))
        && text.len() > "glaux2:".len() && text.len() <= 1024
        && text.bytes().all(|b| b.is_ascii_graphic())
}

pub fn invitation_fields(invite: &str, expected_key: &str) -> serde_json::Map<String, Value> {
    let mut params = serde_json::Map::new();
    params.insert("invite".into(), invite.into());
    if !expected_key.is_empty() {
        params.insert("expected_key".into(), expected_key.into());
    }
    params
}

pub fn invitation_params(invite: &str, expected_key: &str) -> Value {
    Value::Object(invitation_fields(invite, expected_key))
}

pub fn save_params(invite: &str, expected_key: &str, name: &str, endpoint: &str, direct: &str) -> Value {
    let mut params = invitation_fields(invite, expected_key);
    params.insert("name".into(), name.into());
    params.insert("endpoint".into(), endpoint.into());
    if !direct.is_empty() {
        params.insert("direct_endpoint".into(), direct.into());
    }
    Value::Object(params)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Direct,
    I2p,
    Auto,
}

impl Route {
    pub fn read(route: Option<&Value>) -> Option<Self> {
        match route {
            None => Some(Self::Direct), // legacy IP contacts and hosts
            Some(value) => Self::parse(value.as_str()?),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "direct" => Some(Self::Direct),
            "i2p" => Some(Self::I2p),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::I2p => "i2p",
            Self::Auto => "auto",
        }
    }

    pub fn supports(self, peer: Self, ready: bool) -> bool {
        (ready && self != Self::Direct && peer != Self::Direct)
            || (self != Self::I2p && peer != Self::I2p)
    }
}

pub fn is_b32(address: &str) -> bool {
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

pub struct Review<'a> {
    pub key: &'a str,
    pub code: &'a str,
    pub endpoint: &'a str,
    pub direct: Option<&'a str>,
    pub previous: Option<&'a str>,
    pub previous_direct: Option<&'a str>,
    pub without_expiry: bool,
}

impl<'a> Review<'a> {
    pub fn read(reply: &'a Value, expected_key: &str) -> Option<Self> {
        let key = reply.get("key")?.as_str()?;
        if !hex_id(key) { return None; }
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

pub struct Status {
    pub route: Route,
    pub i2p: String,
    pub i2p_state: String,
    pub enabled: bool,
    pub configured_enabled: bool,
    /// The owner, or the wallet at its first start, has already switched it on or off.
    pub chosen: bool,
    pub auto: bool,
    pub reach: String,
    pub carrier_nat: bool,
    pub also: String,
    pub punch: String,
    pub outside_udp: String,
    pub stun: String,
    pub listen: String,
    pub advertise: String,
    pub invite: String,
    pub expires: Option<u64>,
    pub problem: String,
    pub inbox_issue: String,
    pub damaged_inbox: bool,
    /// Two contacts name one encryption key: one of them is not reached.
    pub shared_key: bool,
    pub tor_route: bool,
    pub beside_tor: bool,
}

impl Status {
    pub fn read(reply: Value) -> Option<Self> {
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
            chosen: reply.get("chosen").and_then(Value::as_bool).unwrap_or(true),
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
            shared_key: reply.get("shared_key").and_then(Value::as_bool) == Some(true),
            tor_route: reply.get("tor_route").and_then(Value::as_bool) == Some(true),
            beside_tor: reply.get("beside_tor").and_then(Value::as_bool) == Some(true),
        })
    }
}

pub fn configure_route(route: &str, enabled: bool, listen: &str, advertise: &str) -> Option<Value> {
    let selected = Route::parse(route)?;
    let mut params = if selected == Route::I2p {
        configure_params(enabled, "", "")?
    } else {
        configure_params(enabled, listen, advertise)?
    };
    params.as_object_mut()?.insert("route".into(), selected.name().into());
    Some(params)
}

/// GlauxMail over I2P is on for everybody who has not chosen otherwise. The
/// helper looks once more: a choice made meanwhile is never undone.
pub fn first_start(status: &Status) -> Option<Value> {
    if status.chosen || status.configured_enabled || status.enabled { return None; }
    let mut params = configure_route("i2p", true, "", "")?;
    params.as_object_mut()?.insert("first".into(), true.into());
    Some(params)
}

pub fn configure_params(enabled: bool, listen: &str, advertise: &str) -> Option<Value> {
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

/// The name a direct contact is saved under beside the Nostr contact it came from.
pub fn direct_name(name: &str) -> String {
    const MARK: &str = " · GlauxMail";
    let room = NAME_CHARS.saturating_sub(MARK.chars().count());
    let mut out: String = name.trim().chars().take(room).collect();
    out.push_str(MARK);
    out
}

/// Parse only the destination fields needed for local display and route checks.
/// An incoming board offer remains unverified until the host checks its signature.
pub fn glaux5_destinations(card: &str) -> Option<(String, Option<SocketAddr>)> {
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
pub fn card_destinations(card: &str) -> Option<String> {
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
pub fn issued_for(card: &str, route: &str) -> bool {
    if card.starts_with("glaux5:") {
        return glaux5_destinations(card).is_some_and(|(_, ip)| {
            route == "auto" || (route == "i2p" && ip.is_none())
        });
    }
    matches!(route, "direct" | "auto") && signed_invite(card)
        && (card.starts_with("glaux3:") || card.starts_with("glaux4:"))
}

/// Why the wallet refused, as a code; empty for a reason it has not given
/// before, whose own words are then shown.
pub fn refusal(message: &str) -> &'static str {
    match message {
        "The GlauxMail invitation journal is full of active invitations. Wait for one to expire." => "journal_full",
        "Invalid GlauxMail invitation" => "invalid",
        "The GlauxMail invitation has expired; ask for a new one" => "expired",
        "GlauxMail invitation uses a different contact key" => "other_key",
        EXISTING => "existing",
        "The GlauxMail contact uses another Grin network" => "other_network",
        "Give up to three STUN servers as host:port" => "stun",
        "GlauxMail is still looking for an address your contact can reach" => "looking",
        "This is your own GlauxMail invitation" => "own",
        "The contact's GlauxMail encryption key changed" => "key_changed",
        "Enable the GlauxMail listener and set an invitation address" => "reception_off",
        "Set a listener address and a reachable invitation address" => "addresses",
        "GlauxMail needs permission to use a direct connection" => "permission",
        "The GlauxMail encryption key is already used by another contact" => "key_used",
        "Ask the contact for a new signed GlauxMail invitation" => "unsigned",
        "Choose an invitation lifetime of 1, 7 or 30 days" => "lifetime",
        "Could not save GlauxMail settings" | "Could not open GlauxMail settings" | "Invalid GlauxMail settings" => "settings",
        _ => "",
    }
}

/// Whether an invitation of this wallet can be made now.
pub fn can_invite(status: &Status) -> bool {
    status.enabled && ((status.route != Route::Direct && status.i2p_state == "ready" && !status.i2p.is_empty()) || (status.route != Route::I2p && !status.advertise.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reception_needs_an_address_or_a_ready_router() {
        let read = |more: Value| {
            let mut base = json!({"enabled": true, "route": "auto", "i2p_state": "starting", "listen": "0.0.0.0:3418"});
            if let (Some(base), Some(more)) = (base.as_object_mut(), more.as_object()) { base.extend(more.clone()); }
            Status::read(base)
        };
        assert_eq!(read(json!({})).as_ref().map(can_invite), Some(false));
        assert_eq!(read(json!({"advertise": "203.0.113.5:3418"})).as_ref().map(can_invite), Some(true));
        assert_eq!(read(json!({"i2p_state": "ready"})).map(|_| ()), None, "a ready router has an address");
        assert_eq!(read(json!({"i2p_state": "ready", "i2p": format!("{}a.b32.i2p", "b".repeat(51))})).as_ref().map(can_invite), Some(true));
        assert!(read(json!({"advertise": "nowhere"})).is_none() && read(json!({"route": "tomorrow"})).is_none());
    }

    #[test]
    fn an_unknown_refusal_has_no_code() {
        assert_eq!((refusal(EXISTING), refusal("Something else")), ("existing", ""));
    }
}
