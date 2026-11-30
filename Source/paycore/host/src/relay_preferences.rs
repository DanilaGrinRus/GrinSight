use std::io::{self, Read};
use std::path::Path;

pub const FILE_NAME: &str = "nostr-route.json";

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct RelayPreferences {
    pub direct_chat: bool,
    pub relay: String,
    pub chat_relay: String,
    pub socks_proxy: String,
    pub payments_without_tor: bool,
}

impl RelayPreferences {
    #[cfg(test)]
    pub fn new(direct_chat: bool, relay: &str) -> io::Result<Self> {
        Self::with_proxy(direct_chat, relay, "")
    }

    #[cfg(test)]
    pub fn with_proxy(direct_chat: bool, relays: &str, socks_proxy: &str) -> io::Result<Self> {
        Self::with_payments(direct_chat, relays, socks_proxy, false)
    }

    #[cfg(test)]
    pub fn with_payments(direct_chat: bool, relays: &str, socks_proxy: &str, payments_without_tor: bool) -> io::Result<Self> {
        Self::with_lists(direct_chat, relays, relays, socks_proxy, payments_without_tor)
    }

    pub fn with_lists(direct_chat: bool, payment: &str, chat: &str, socks_proxy: &str, payments_without_tor: bool) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid relay address or SOCKS5 route");
        if !socks_proxy.is_empty() && (direct_chat || socks_proxy.parse::<std::net::SocketAddr>().ok().is_none_or(|addr| addr.port() == 0 || addr.ip().is_unspecified())) {
            return Err(invalid());
        }
        if payments_without_tor && !direct_chat && socks_proxy.is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            direct_chat,
            relay: Self::relay_list(payment)?,
            chat_relay: Self::relay_list(chat)?,
            socks_proxy: socks_proxy.to_string(),
            payments_without_tor,
        })
    }

    fn relay_list(relays: &str) -> io::Result<String> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid relay address");
        let mut names = std::collections::BTreeSet::new();
        let mut list = Vec::new();
        if relays.len() > 3000 || relays.contains('\r') || relays.contains('\t') { return Err(invalid()); }
        for relay in relays.split([',', '\n']).map(str::trim).filter(|s| !s.is_empty()) {
            if relay.len() > 512 || !relay.starts_with("wss://")
                || relay.bytes().any(|b| b.is_ascii_control() || b == b' ' || b == b'\\')
                || relay["wss://".len()..].split('/').next().unwrap_or("").contains('@')
            {
                return Err(invalid());
            }
            let url = url::Url::parse(relay).map_err(|_| invalid())?;
            if !matches!(url.host(), Some(url::Host::Domain(host)) if host.len() <= 253 && host != "localhost")
                || url.port_or_known_default().unwrap_or(0) == 0
                || url.password().is_some() || !url.username().is_empty()
                || url.fragment().is_some() || url.query().is_some() {
                return Err(invalid());
            }
            if list.len() == 5 || !names.insert(url.to_string()) { return Err(invalid()); }
            list.push(relay);
        }
        Ok(list.join("\n"))
    }

    pub fn load(directory: &Path) -> io::Result<Self> {
        let file = match std::fs::File::open(directory.join(FILE_NAME)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut data = Vec::new();
        file.take(8193).read_to_end(&mut data)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid relay preferences");
        if data.len() > 8192 { return Err(invalid()); }
        let value: serde_json::Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
        Self::from_value(&value)
    }

    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "relay": self.relay,
            "chat_relay": self.chat_relay,
            "direct_chat": self.direct_chat,
            "socks_proxy": self.socks_proxy,
            "payments_without_tor": self.payments_without_tor,
        })
    }

    pub fn from_value(value: &serde_json::Value) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid relay preferences");
        let payment = value.get("relay").and_then(|v| v.as_str()).ok_or_else(invalid)?;
        Self::with_lists(
            value.get("direct_chat").and_then(|v| v.as_bool()).ok_or_else(invalid)?,
            payment,
            match value.get("chat_relay") { Some(v) => v.as_str().ok_or_else(invalid)?, None => payment },
            match value.get("socks_proxy") { Some(v) => v.as_str().ok_or_else(invalid)?, None => "" },
            match value.get("payments_without_tor") { Some(v) => v.as_bool().ok_or_else(invalid)?, None => false },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_legacy_relay_list_is_used_for_both_until_edited() -> io::Result<()> {
        let old = serde_json::json!({"direct_chat": false, "relay": "wss://old.example"});
        let prefs = RelayPreferences::from_value(&old)?;
        assert_eq!(prefs.relay, prefs.chat_relay);
        let edited = RelayPreferences::with_lists(false, &prefs.relay, "", "", false)?;
        assert_eq!(edited.relay, "wss://old.example");
        assert!(edited.chat_relay.is_empty());
        assert_eq!(RelayPreferences::from_value(&edited.to_value())?, edited);
        Ok(())
    }

    #[test]
    fn routes_are_explicit_and_relay_lists_are_bounded_and_unique() -> io::Result<()> {
        let a = RelayPreferences::with_proxy(false, "wss://first.example, wss://second.example", "127.0.0.1:9050")?;
        assert_eq!(a.relay, "wss://first.example\nwss://second.example");
        for proxy in [" ", "localhost:9050", "127.0.0.1:0", "user@127.0.0.1:9050"] {
            assert!(RelayPreferences::with_proxy(false, "", proxy).is_err());
        }
        assert!(RelayPreferences::with_proxy(true, "", "127.0.0.1:9050").is_err());
        assert!(RelayPreferences::new(false, "wss://ONE.example, wss://one.example/").is_err());
        let too_many = (0..6).map(|i| format!("wss://r{i}.example")).collect::<Vec<_>>().join(",");
        assert!(RelayPreferences::new(false, &too_many).is_err());
        Ok(())
    }
    #[test]
    fn encrypted_domain_or_default_is_required_for_both_routes() {
        for direct in [false, true] {
            for good in ["", "wss://relay.example", "wss://relay.example:8443/path"] {
                assert!(RelayPreferences::new(direct, good).is_ok());
            }
            for bad in ["ws://relay.example", "wss://127.0.0.1", "wss://[::1]", "wss://relay.example:0",
                        "wss://user@relay.example", "wss://@relay.example", "wss://relay.example/?token=abc",
                        "wss://relay.example/#foo", "wss://relay.example\\path"] {
                assert!(RelayPreferences::new(direct, bad).is_err(), "{bad}");
            }
        }
    }
}
