//! Explicitly project the settings of this profile. No directory walk, command
//! line, absolute path, raw journal, storage MAC or peer cache goes into a GST.
use crate::{connection, own_point::OwnPoint, relay_preferences, HostFail, RelayPreferences};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, io::Read, path::Path};

const UI: &[&str] = &[
    "lang",
    "theme",
    "direct",
    "delivery",
    "tor",
    "nostr",
    "received",
    "history-hidden",
    "ip-notice",
    "gather",
    "requisites",
    "problems",
    "tor_blocked",
    "inactive_relays",
    "auto-finalize-contacts",
    "connection_way",
    "connection_checked",
    "direct_consent",
    "direct_no_ask",
    "direct_launches",
    "other-coins",
    "look",
    "tint",
    "screenshots",
    "first-steps",
    "welcome",
    "interface",
    "first-start",
    "card-name",
    "card-name-ask",
    "board-default",
    "exchange-default",
    "compare-new",
    "notices",
    "view",
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    window: Vec<String>,
    #[serde(with = "route")]
    route: Option<connection::Route>,
    #[serde(deserialize_with = "super::present")]
    relays: Option<Relays>,
    nodes: Vec<String>,
    #[serde(deserialize_with = "super::present")]
    own_point: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Relays {
    relay: String,
    chat_relay: String,
    direct_chat: bool,
    socks_proxy: String,
    payments_without_tor: bool,
}

// The on-disk route uses byte arrays. GST v1 always uses lower-case hex.
// Convert only the two binary fields, retaining the route's original meaning.
mod route {
    use super::*;
    use serde_json::Value;

    const HASHES: [&str; 2] = ["/checked/endpoints", "/verified_relays/inputs"];

    pub(super) fn serialize<S: serde::Serializer>(
        route: &Option<connection::Route>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut value = serde_json::to_value(route).map_err(S::Error::custom)?;
        for key in HASHES {
            if let Some(field) = value.pointer_mut(key) {
                let raw: [u8; 32] =
                    serde_json::from_value(field.take()).map_err(S::Error::custom)?;
                *field = Value::String(hex::encode(raw));
            }
        }
        value.sort_all_objects();
        value.serialize(s)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<connection::Route>, D::Error> {
        use serde::de::Error;
        let mut value = Value::deserialize(d)?;
        for key in HASHES {
            if let Some(field) = value.pointer_mut(key) {
                let mut raw = [0u8; 32];
                let text = field
                    .as_str()
                    .ok_or_else(|| D::Error::custom("route hash"))?;
                hex::decode_to_slice(text, &mut raw).map_err(D::Error::custom)?;
                *field = serde_json::json!(raw);
            }
        }
        serde_json::from_value(value).map_err(D::Error::custom)
    }
}

impl Settings {
    /// The window's own lines. The window decides which of them it takes;
    /// the route, relays, nodes and point stay in the file.
    pub(super) fn into_window(self) -> Vec<String> {
        self.window
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let invalid = "invalid:settings";
        if !window_valid(&self.window)
            || self.nodes.len() > 4
            || self.nodes.iter().any(|node| {
                node.len() > 200
                    || !node.starts_with("https://")
                    || node.len() <= 8
                    || node.chars().any(|c| c.is_whitespace() || c.is_control())
            })
            || self.route.as_ref().is_some_and(|r| !r.valid() || r.board_choice.is_some() || r.exchange_choice.is_some())
            || self.own_point.as_ref().is_some_and(|p| {
                p.is_empty() || p.len() > fly_paycore_bridge::chain_port::MAX_POINT_LEN
            })
        {
            return Err(invalid.into());
        }
        if let Some(r) = &self.relays {
            RelayPreferences::with_lists(
                r.direct_chat,
                &r.relay,
                &r.chat_relay,
                &r.socks_proxy,
                r.payments_without_tor,
            )
            .map_err(|_| invalid)?;
        }
        Ok(())
    }
}

/// The lines of the window: each known, none twice.
pub(super) fn window_valid(window: &[String]) -> bool {
    let mut seen = HashSet::new();
    window.len() <= UI.len()
        && window.iter().all(|line| {
            line.len() <= 8192
                && !line.chars().any(char::is_control)
                && line.split_once('=').is_some_and(|(name, _)| UI.contains(&name) && seen.insert(name))
        })
}

/// Where the settings of the program lie that all its wallets share: beside
/// the folder of the profile, whatever that is named. Only the route is kept
/// inside the folder of a second wallet (`connection::path`).
fn shared(profile: &Path) -> Result<&Path, HostFail> {
    profile.parent().ok_or_else(super::invalid)
}

/// The lines of the window a copy takes along. `own`: the open wallet's own file.
pub(super) fn window(profile: &Path, own: Option<&Path>) -> Result<Vec<String>, HostFail> {
    let dir = shared(profile)?;
    let mut window = lines(read_text(&dir.join("ui.txt"), 65536)?, |name| UI.contains(&name) && !OWN.contains(&name));
    // Up to 0.6.5 a file with a line it does not know is refused whole: the view stays on the device.
    window.retain(|line| !line.starts_with("view="));
    if let Some(own) = own {
        window.extend(lines(read_text(own, 65536)?, |name| OWN.contains(&name)));
    }
    Ok(window)
}

fn read_text(path: &Path, limit: u64) -> Result<Option<String>, HostFail> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() && m.len() <= limit => {}
        _ => return Err(super::invalid()),
    }
    let mut text = String::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit.saturating_add(1)).read_to_string(&mut text))
        .map_err(|_| super::invalid())?;
    if u64::try_from(text.len()).map_err(|_| super::invalid())? > limit {
        return Err(super::invalid());
    }
    Ok(Some(text))
}

/// Kept by the window for each wallet apart. A name left in the common file
/// by an old version belongs to nobody in particular and is not taken.
const OWN: &[&str] = &["card-name", "card-name-ask"];

fn lines(text: Option<String>, wanted: impl Fn(&str) -> bool) -> Vec<String> {
    text.unwrap_or_default().lines()
        .filter(|line| line.split_once('=').is_some_and(|(name, _)| wanted(name)))
        .map(str::to_owned).collect()
}

/// `own`: the open wallet's own file of the window.
pub(super) fn read(profile: &Path, own: Option<&Path>, point: Option<&OwnPoint>) -> Result<Settings, HostFail> {
    let path = connection::path(profile).ok_or_else(super::invalid)?;
    let dir = shared(profile)?;
    let route = read_text(&path, 360_512)?
        .map(|text| serde_json::from_str::<connection::Route>(&text))
        .transpose()
        .map_err(|_| super::invalid())?;
    // Preserve the 0.5.5 transfer schema. Device witnesses are never portable.
    let route = route.map(|mut r| {
        r.board_choice = None;
        r.exchange_choice = None;
        r
    });
    let relays = read_text(&dir.join(relay_preferences::FILE_NAME), 8192)?
        .map(|text| -> Result<Relays, HostFail> {
            let value = serde_json::from_str(&text).map_err(|_| super::invalid())?;
            let r = RelayPreferences::from_value(&value).map_err(|_| super::invalid())?;
            Ok(Relays {
                relay: r.relay,
                chat_relay: r.chat_relay,
                direct_chat: r.direct_chat,
                socks_proxy: r.socks_proxy,
                payments_without_tor: r.payments_without_tor,
            })
        })
        .transpose()?;
    let window = window(profile, own)?;
    let nodes = read_text(&dir.join("own-nodes.txt"), 4096)?
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let own_point = point
        .map(OwnPoint::authenticated_record)
        .transpose()
        .map_err(|_| super::invalid())?
        .flatten()
        .map(|(_, record)| record);
    Ok(Settings {
        window,
        route,
        relays,
        nodes,
        own_point,
    })
}

#[cfg(test)]
#[test]
fn a_second_wallet_takes_the_shared_settings_and_its_own_route() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("ui.txt"), "lang=ru\n")?;
    std::fs::write(dir.path().join("own-nodes.txt"), "https://node.invalid\n")?;
    let route = |revision| connection::Route::tor(connection::Way::Tor, String::new(), revision, None).ok_or("route");
    for (name, revision) in [("profile", 2), ("profile-2", 3)] {
        let profile = dir.path().join(name);
        std::fs::create_dir_all(&profile)?;
        connection::save(&connection::path(&profile).ok_or("path")?, &route(revision)?)?;
        let read = read(&profile, None, None).map_err(|e| e.kind)?;
        assert_eq!((read.window, read.nodes), (vec!["lang=ru".to_owned()], vec!["https://node.invalid".to_owned()]), "{name}");
        assert_eq!(read.route.map(|r| r.revision), Some(revision), "{name}");
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn transfer_route_keeps_bridge_and_network_evidence_as_hex(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    let checked = connection::Checked {
        at: 123,
        network: "test".into(),
        endpoints: [0xab; 32],
    };
    let mut route = connection::Route::tor(connection::Way::Tor, String::new(), 2, Some(checked))
        .ok_or("route")?;
    let url = "wss://relay.example";
    route.verified_relays =
        Some(connection::RelaySelection::new(vec![url.into()], url, url).ok_or("selection")?);
    std::fs::write(
        dir.path().join("connection-route.json"),
        serde_json::to_vec(&{
            let mut local = route.clone();
            local.board_choice = Some(connection::ServiceChoice::Direct([3; 16]));
            local.exchange_choice = Some(connection::ServiceChoice::Off);
            local
        })?,
    )?;
    let own = dir.path().join("main.txt");
    std::fs::write(dir.path().join("ui.txt"), "lang=ru\ncard-name=Earlier\nunknown=1\nview=simple\n")?;
    std::fs::write(&own, "card-name=Bob\nhistory-hidden=9\n")?;
    let settings = read(&profile, Some(&own), None).map_err(|_| "read")?;
    assert_eq!(settings.window, ["lang=ru", "card-name=Bob"]);
    std::fs::write(dir.path().join("ui.txt"), "lang=ru\nview=detailed\n")?;
    let detailed = read(&profile, Some(&own), None).map_err(|_| "read")?;
    assert_eq!(detailed.window, ["lang=ru", "card-name=Bob"], "0.6.5 must be able to open the file");
    // a file that carries the word is still read
    Settings { window: vec!["view=detailed".into()], ..detailed }.validate()?;
    let text = serde_json::to_string(&settings)?;
    assert!(text.contains(&"ab".repeat(32)));
    let restored: Settings = serde_json::from_str(&text)?;
    restored.validate()?;
    assert!(restored.route.as_ref() == Some(&route));
    assert!(serde_json::from_str::<Settings>(&text.replace(&"ab".repeat(32), "ff")).is_err());
    Ok(())
}
