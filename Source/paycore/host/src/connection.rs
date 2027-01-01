//! Unified route and the local consent that allows clearnet connections.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "../../../tor-bridges/src/wallet_file.rs"]
mod wallet_file;

const FILE: &str = "connection-route.json";
const VERSION: u8 = 1;
const LIMIT: u64 = 360_512;
const LEGACY_UI_LIMIT: u64 = 16_384;
pub(crate) const DEFAULT_RELAYS: &str = "wss://relay.floonet.dev\nwss://relay.damus.io\nwss://nos.lol";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Way {
    #[default]
    Pending,
    Tor,
    Obfs4,
    Snowflake,
    Meek,
    WebTunnel,
    Own,
    Direct,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Migration {
    PreviousDirect,
    UnreadableBridges,
}

impl Way {
    pub(crate) const fn uses_tor(self) -> bool {
        matches!(self, Self::Tor | Self::Obfs4 | Self::Snowflake | Self::Meek | Self::WebTunnel | Self::Own)
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Tor => "tor",
            Self::Obfs4 => "obfs4",
            Self::Snowflake => "snowflake",
            Self::Meek => "meek",
            Self::WebTunnel => "webtunnel",
            Self::Own => "own",
            Self::Direct => "direct",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct CustomRoutes {
    sync_over_tor: bool,
    nostr_direct: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RouteProfile {
    #[default]
    Custom = 0,
    AllTor = 1,
    Address = 2,
}

// Direct temporarily replaces the Tor profile. Keep its Nostr approval at the
// original timestamp. Chain and custom service choices stay on Route, and
// board, exchange and GlauxMail permissions stay in the modules' own stores.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct TorReturn {
    profile: RouteProfile,
    nostr_direct_at: Option<u64>,
}

// Individual edits must not restore dormant direct grants on other services.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Services {
    board: RouteProfile,
    exchange: RouteProfile,
    glaux_paused: bool,
}

impl RouteProfile {
    fn is_custom(&self) -> bool { *self == Self::Custom }

    fn matches(self, sync_over_tor: bool, nostr_direct_at: Option<u64>) -> bool {
        match self {
            Self::Custom => true,
            Self::AllTor => sync_over_tor && nostr_direct_at.is_none(),
            Self::Address => !sync_over_tor && nostr_direct_at.is_some(),
        }
    }

    pub(crate) fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Custom),
            1 => Some(Self::AllTor),
            2 => Some(Self::Address),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ServiceRoute { Off, Tor, Direct }

/// This is the persisted choice. Direct requires the independent, encrypted
/// witness of this service on this device. Never expose the witness in RPC.
#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ServiceChoice { Off, Tor, Direct([u8; 16]) }

impl std::fmt::Debug for ServiceChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self { Self::Off => "Off", Self::Tor => "Tor", Self::Direct(_) => "Direct" })
    }
}

impl ServiceChoice {
    pub(crate) fn effective(self, witness: Option<[u8; 16]>) -> ServiceRoute {
        match self {
            Self::Direct(id) if witness == Some(id) => ServiceRoute::Direct,
            Self::Tor => ServiceRoute::Tor,
            _ => ServiceRoute::Off,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Route {
    version: u8,
    pub(crate) way: Way,
    pub(crate) bridges: String,
    pub(crate) checked: Option<Checked>,
    direct_consent: Option<u64>,
    pub(crate) revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) migration: Option<Migration>,
    #[serde(default, skip_serializing_if = "is_false")]
    asked: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    declined_automatic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) verified_relays: Option<RelaySelection>,
    /// The owner wants the Grin chain synchronised through Tor as well.
    /// Otherwise headers, state and blocks come directly and only
    /// transactions and messages use Tor, as before 0.4.8C.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) sync_over_tor: bool,
    // Independent, explicitly approved exception for BOTH Nostr channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) nostr_direct_at: Option<u64>,
    #[serde(default, skip_serializing_if = "RouteProfile::is_custom")]
    pub(crate) route_profile: RouteProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom: Option<CustomRoutes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    services: Option<Services>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) board_choice: Option<ServiceChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exchange_choice: Option<ServiceChoice>,
    // A legacy AllTor/Custom setting could have suspended an enabled
    // listener. Preserve that choice independently of subsequent presets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    glaux_hold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tor_return: Option<TorReturn>,
}

fn is_false(value: &bool) -> bool { !value }

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RelaySelection {
    inputs: [u8; 32],
    pub(crate) relays: Vec<String>,
}

impl RelaySelection {
    pub(crate) fn candidates<'a>(payment: &'a str, chat: &'a str) -> Vec<&'a str> {
        let mut candidates = Vec::new();
        for relay in payment.lines().chain(chat.lines()) {
            if !candidates.contains(&relay) { candidates.push(relay); }
        }
        candidates
    }

    fn inputs(payment: &str, chat: &str) -> [u8; 32] {
        Sha256::digest(json!([payment, chat]).to_string()).into()
    }

    pub(crate) fn new(relays: Vec<String>, payment: &str, chat: &str) -> Option<Self> {
        let selection = Self { inputs: Self::inputs(payment, chat), relays };
        let candidates = Self::candidates(payment, chat);
        (selection.valid() && selection.relays.iter().all(|relay| candidates.contains(&relay.as_str())))
            .then_some(selection)
    }

    fn valid(&self) -> bool {
        let unique: std::collections::BTreeSet<_> = self.relays.iter().collect();
        self.relays.len() <= 10 && unique.len() == self.relays.len()
            && self.relays.iter().all(|relay| relay.lines().count() == 1 &&
                crate::RelayPreferences::with_lists(false, relay, "", "", false)
                    .is_ok_and(|parsed| parsed.relay == *relay))
    }

    pub(crate) fn matches(&self, payment: &str, chat: &str) -> bool {
        self.inputs == Self::inputs(payment, chat)
    }

    pub(crate) fn effective(&self, payment: &str, chat: &str) -> (String, String) {
        let Some(first) = self.relays.first() else { return (DEFAULT_RELAYS.into(), DEFAULT_RELAYS.into()) };
        let selected = |role: &str| {
            let mut active = role.lines().filter(|candidate| self.relays.iter().any(|relay| relay == candidate)).peekable();
            if active.peek().is_none() { first.clone() } else { active.collect::<Vec<_>>().join("\n") }
        };
        (selected(payment), selected(chat))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checked {
    pub(crate) at: u64,
    pub(crate) network: String,
    pub(crate) endpoints: [u8; 32],
}

impl Default for Route {
    fn default() -> Self {
        Self {
            version: VERSION, way: Way::Pending, bridges: String::new(), checked: None, direct_consent: None,
            revision: 0, migration: None, asked: false, declined_automatic: false, verified_relays: None,
            sync_over_tor: false, nostr_direct_at: None, route_profile: RouteProfile::Custom, custom: None, services: None, board_choice: None, exchange_choice: None,
            tor_return: None, glaux_hold: None,
        }
    }
}

impl Route {
    pub(crate) fn pending(revision: u64) -> Self {
        Self { revision, ..Self::default() }
    }

    pub(crate) fn pending_answered(revision: u64) -> Self {
        Self { asked: true, ..Self::pending(revision) }
    }

    pub(crate) fn view(&self) -> Value {
        json!({
            "way": self.way.name(),
            "bridges": self.bridges,
            "checked": self.checked.as_ref().map(|check| check.at),
            "direct_consent": self.direct_consent,
            "revision": self.revision,
            "migration": self.migration,
            "asked": self.asked || self.way != Way::Pending,
            "declined_automatic": self.declined_automatic,
            "sync_over_tor": self.sync_over_tor,
            "route_profile": self.route_profile as u8,
            "board_wants_direct": self.board_direct(),
            "exchange_wants_direct": self.exchange_direct(),
            "board_forced_tor": self.board_forced_tor(),
            "exchange_forced_tor": self.exchange_forced_tor(),
            "glaux_paused": self.glaux_paused(),
            "nostr_direct": self.nostr_direct_at.is_some(),
        })
    }

    fn services(&self) -> Services {
        match self.route_profile {
            RouteProfile::Custom => self.services.unwrap_or_default(),
            preset => Services { board: preset, exchange: preset, glaux_paused: self.glaux_paused() },
        }
    }

    /// The owner asked for everything over Tor, also while Tor is set aside for now.
    pub(crate) fn all_over_tor(&self) -> bool {
        self.tor_return.map_or(self.route_profile, |saved| saved.profile) == RouteProfile::AllTor
    }

    fn legacy_glaux_pause(&self) -> bool {
        match self.tor_return.map_or(self.route_profile, |saved| saved.profile) {
            RouteProfile::AllTor => true,
            RouteProfile::Custom => self.services.is_some_and(|saved| saved.glaux_paused),
            RouteProfile::Address => false,
        }
    }

    pub(crate) fn glaux_paused(&self) -> bool {
        self.glaux_hold.unwrap_or_else(|| self.legacy_glaux_pause())
    }

    fn keep_glaux_pause(&mut self, paused: bool) {
        self.glaux_hold = (self.legacy_glaux_pause() != paused).then_some(paused);
    }

    pub(crate) fn apply_profile(&mut self, profile: RouteProfile) {
        let paused = self.glaux_paused();
        self.route_profile = profile;
        if profile == RouteProfile::AllTor {
            for choice in [&mut self.board_choice, &mut self.exchange_choice] {
                if matches!(choice, Some(ServiceChoice::Direct(_))) { *choice = Some(ServiceChoice::Tor); }
            }
        }
        self.keep_glaux_pause(paused);
    }

    pub(crate) fn board_forced_tor(&self) -> bool {
        match self.board_choice {
            Some(ServiceChoice::Tor) => true,
            Some(_) => self.route_profile == RouteProfile::AllTor,
            None => self.way.uses_tor() && self.services().board == RouteProfile::AllTor,
        }
    }
    pub(crate) fn exchange_forced_tor(&self) -> bool {
        match self.exchange_choice {
            Some(ServiceChoice::Tor) => true,
            Some(_) => self.route_profile == RouteProfile::AllTor,
            None => self.way.uses_tor() && self.services().exchange == RouteProfile::AllTor,
        }
    }

    pub(crate) fn board_direct(&self) -> bool {
        if let Some(choice) = self.board_choice {
            return self.way != Way::Pending && matches!(choice, ServiceChoice::Direct(_)) && !self.board_forced_tor();
        }
        self.way == Way::Direct || (self.way.uses_tor() && self.services().board == RouteProfile::Address)
    }

    pub(crate) fn exchange_direct(&self) -> bool {
        if let Some(choice) = self.exchange_choice {
            return self.way != Way::Pending && matches!(choice, ServiceChoice::Direct(_)) && !self.exchange_forced_tor();
        }
        self.way == Way::Direct || (self.way.uses_tor() && self.services().exchange == RouteProfile::Address)
    }

    pub(crate) fn individual(mut self, revision: u64) -> Self {
        if self.route_profile != RouteProfile::Custom {
            self.services = Some(self.services());
            self.apply_profile(RouteProfile::Custom);
        }
        self.revision = revision;
        self
    }

    /// A route as versions before the separate service choices saved it.
    #[cfg(test)]
    pub(crate) fn with_module_route(self, revision: u64, board: bool, direct: bool) -> Self {
        let mut next = self.individual(revision);
        let services = next.services.get_or_insert_with(Services::default);
        let mode = if direct { RouteProfile::Address } else { RouteProfile::AllTor };
        if board { services.board = mode; } else { services.exchange = mode; }
        next
    }

    /// Only an explicit, separate choice resumes a legacy pause. It must
    /// never restore a previously saved direct route for another service.
    pub(crate) fn resume_glaux(mut self, revision: u64) -> Option<Self> {
        if self.way == Way::Pending || !self.glaux_paused() {
            return None;
        }
        self.revision = revision;
        if let Some(services) = &mut self.services { services.glaux_paused = false; }
        self.keep_glaux_pause(false);
        self.valid().then_some(self)
    }

    fn current_routes(&self) -> CustomRoutes {
        CustomRoutes { sync_over_tor: self.sync_over_tor, nostr_direct: self.nostr_direct_at.is_some() }
    }

    // Bridge changes and failed checks must not erase a saved custom choice.
    pub(crate) fn inherit_profile(&mut self, previous: &Self) {
        self.sync_over_tor = previous.sync_over_tor;
        self.services = previous.services;
        self.board_choice = previous.board_choice;
        self.exchange_choice = previous.exchange_choice;
        self.custom = previous.custom.clone();
        let saved = previous.tor_return.unwrap_or(TorReturn {
            profile: previous.route_profile,
            nostr_direct_at: previous.nostr_direct_at,
        });
        if self.way == Way::Direct {
            // A first-time Direct user has no previous Tor exceptions. Keep
            // the old file shape unless there really is a choice to restore.
            self.tor_return = (!saved.profile.is_custom() || saved.nostr_direct_at.is_some()).then_some(saved);
        } else if self.way.uses_tor() || self.asked || saved.profile == RouteProfile::AllTor {
            // Repeating setup persists an unanswered Pending before any helper
            // starts. Keep AllTor across a crash here. Unlike Address, AllTor
            // carries no direct Nostr consent into the unanswered state.
            self.route_profile = saved.profile;
            self.nostr_direct_at = saved.nostr_direct_at;
        } else if previous.way.uses_tor() && previous.route_profile == RouteProfile::Custom {
            self.custom = Some(previous.current_routes());
        }
        if self.route_profile == RouteProfile::AllTor {
            self.apply_profile(RouteProfile::AllTor);
        }
        self.keep_glaux_pause(previous.glaux_paused());
    }

    pub(crate) fn profile_matches(&self) -> bool {
        self.route_profile.matches(self.sync_over_tor, self.nostr_direct_at)
    }

    pub(crate) fn select_profile(&self, profile: RouteProfile, revision: u64, now: u64) -> Option<Self> {
        if !self.way.uses_tor() { return None; }
        let mut next = self.clone();
        if self.route_profile == RouteProfile::Custom {
            next.custom = Some(self.current_routes());
        }
        next.revision = revision;
        next.apply_profile(profile);
        let (sync, nostr) = match profile {
            RouteProfile::AllTor => (true, false),
            RouteProfile::Address => (false, true),
            RouteProfile::Custom => next.custom.as_ref().map_or(
                (self.sync_over_tor, self.nostr_direct_at.is_some()),
                |saved| (saved.sync_over_tor, saved.nostr_direct),
            ),
        };
        next.sync_over_tor = sync;
        next.nostr_direct_at = nostr.then_some(now);
        next.valid().then_some(next)
    }

    pub(crate) fn nostr_direct(&self) -> bool {
        self.way == Way::Direct || (self.way.uses_tor() && self.nostr_direct_at.is_some())
    }

    /// Whether the chain process syncs through Tor on this route.
    pub(crate) fn chain_sync_over_tor(&self) -> bool {
        self.sync_over_tor && self.way.uses_tor()
    }

    /// The same route under a new revision with the owner's sync choice.
    pub(crate) fn with_sync_over_tor(&self, revision: u64, on: bool) -> Self {
        Self { sync_over_tor: on, ..self.clone().individual(revision) }
    }

    /// Only the evidence of a successful Tor check and its revision may change.
    /// Compare the full remainder so new route or consent fields default to a restart.
    pub(crate) fn refreshes_check_of(&self, current: &Self) -> bool {
        let Some(check) = &self.checked else { return false };
        self.way.uses_tor()
            && current.checked.as_ref().is_none_or(|previous|
                previous.network == check.network && previous.endpoints == check.endpoints)
            && *self == (Self { checked: Some(check.clone()), revision: self.revision, ..current.clone() })
    }

    pub(crate) fn direct(revision: u64, now: u64, declined_automatic: bool) -> Option<Self> {
        let route = Self { way: Way::Direct, direct_consent: Some(now), revision, declined_automatic, ..Self::default() };
        route.valid().then_some(route)
    }

    pub(crate) fn tor(way: Way, bridges: String, revision: u64, checked: Option<Checked>) -> Option<Self> {
        if !way.uses_tor() { return None; }
        let route = Self { way, bridges, checked, revision, ..Self::default() };
        route.valid().then_some(route)
    }

    pub(crate) fn valid(&self) -> bool {
        if !self.profile_matches() || self.nostr_direct_at.is_some_and(|at| at == 0 || self.way == Way::Direct || (self.way == Way::Pending && !self.asked))
            || self.tor_return.is_some_and(|saved| self.way != Way::Direct || !self.route_profile.is_custom()
                || saved.nostr_direct_at == Some(0) || !saved.profile.matches(self.sync_over_tor, saved.nostr_direct_at))
            || self.version != VERSION || self.bridges.len() > crate::tor_bridges::MAX_FILE
            || self.bridges.contains('\0')
            || self.checked.as_ref().is_some_and(|check| check.at == 0 || !matches!(check.network.as_str(), "main" | "test"))
            || (self.migration == Some(Migration::PreviousDirect) && self.way != Way::Pending)
            || (self.migration == Some(Migration::UnreadableBridges) && self.way != Way::Pending)
            || (self.declined_automatic && self.way != Way::Direct)
            || self.verified_relays.as_ref().is_some_and(|selection|
                !self.way.uses_tor() || self.checked.is_none() || !selection.valid())
        {
            return false;
        }
        match self.way {
            Way::Pending => self.bridges.is_empty() && self.checked.is_none() && self.direct_consent.is_none(),
            Way::Direct => self.bridges.is_empty() && self.checked.is_none() && self.direct_consent.is_some_and(|time| time > 0),
            Way::Tor => self.bridges.is_empty() && self.direct_consent.is_none(),
            Way::Obfs4 | Way::Snowflake | Way::Meek | Way::WebTunnel | Way::Own =>
                self.direct_consent.is_none() && valid_bridge_set(self.way, &self.bridges),
        }
    }
}

fn valid_bridge_set(way: Way, text: &str) -> bool {
    // the program for bridges calls its meek transport meek_lite
    let transport = if way == Way::Meek { "meek_lite" } else { way.name() };
    let mut lines = wallet_file::bridge_lines(text).peekable();
    lines.peek().is_some() && lines.enumerate().all(|(index, line)| {
        index < wallet_file::MAX_LINES && line.len() <= wallet_file::MAX_LINE
            && if way == Way::WebTunnel {
                wallet_file::is_webtunnel_bridge(line)
            } else {
                wallet_file::looks_like_a_bridge(line)
                    && (way == Way::Own || wallet_file::transport_name(line) == Some(transport))
            }
    })
}

pub(crate) fn bridge_start_seconds(text: &str, ordinary: u32) -> u32 {
    if wallet_file::starts_slowly(text) {
        ordinary.max(300)
    } else {
        ordinary
    }
}

/// The calendar time of this device, for what is written down or shown.
#[allow(clippy::disallowed_methods, reason = "the one place of the host that asks for the calendar")]
pub(crate) fn timestamp() -> Option<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|elapsed| elapsed.as_secs()).filter(|now| *now > 0)
}

/// Local wall time for service metadata. Zero means unavailable.
/// Payment decisions use the chain's confirmed clock.
pub(crate) fn local_seconds() -> u64 {
    timestamp().unwrap_or_default()
}

fn uses_app_layout(profile: &Path) -> bool {
    profile.file_name().is_some_and(|name| name == "profile")
}

pub(crate) fn path(profile: &Path) -> Option<PathBuf> {
    // Packaged applications give each wallet its own data directory with
    // one `profile` child. A named CLI wallet can share a parent with other
    // wallets and must neither read nor overwrite their adjacent settings.
    let directory = if uses_app_layout(profile) { profile.parent()? } else { profile };
    Some(directory.join(FILE))
}

fn absent(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// Install legacy settings only when the route demonstrably does not exist.
/// A missed try-lock is retried by status or immediately before unlocking.
pub(crate) fn open(profile: &Path) -> Route {
    let Some(path) = path(profile) else { return Route::default() };
    if !absent(&path) || !crate::profile::exists(profile) { return load(&path); }
    let Ok(lease) = crate::profile::Lease::acquire(profile) else { return load(&path) };
    open_locked(profile, &lease)
}

pub(crate) fn open_locked(profile: &Path, _lease: &crate::profile::Lease) -> Route {
    let Some(path) = path(profile) else { return Route::default() };
    if !absent(&path) || !crate::profile::exists(profile) { return load(&path); }
    let Some(directory) = path.parent() else { return Route::default() };
    let route = if uses_app_layout(profile) { migrate(directory) } else { Route::default() };
    let _ = save_inner(&path, &route, false);
    // An unsuccessful write never grants the in-memory route. A concurrent
    // writer wins even when its different profile shares this directory.
    load(&path)
}

/// Record fresh creation before publishing a vault. On restart a new wallet
/// left pending must not be mistaken for an older installation or inherit a
/// connection preference from a previously deleted wallet.
pub(crate) fn initialize_new(profile: &Path, _lease: &crate::profile::Lease) -> io::Result<()> {
    let Some(path) = path(profile) else { return Ok(()) };
    save(&path, &Route::default())
}

fn migrate(directory: &Path) -> Route {
    let mut route = Route::pending(1);
    match legacy_tor_off(&directory.join("ui.txt")) {
        Ok(true) => {
            route.migration = Some(Migration::PreviousDirect);
            return route;
        }
        Ok(false) => route.way = Way::Tor,
        Err(_) => return route,
    }
    match legacy_bridges(directory) {
        Ok((way, bridges)) => {
            route.way = way;
            route.bridges = bridges;
        }
        Err(()) => {
            route.way = Way::Pending;
            route.migration = Some(Migration::UnreadableBridges);
        }
    }
    route
}

fn legacy_tor_off(path: &Path) -> io::Result<bool> {
    if absent(path) { return Ok(false); }
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid legacy UI settings");
    if !std::fs::symlink_metadata(path)?.is_file() { return Err(invalid()); }
    let mut text = String::new();
    std::fs::File::open(path)?.take(LEGACY_UI_LIMIT.saturating_add(1)).read_to_string(&mut text)?;
    if u64::try_from(text.len()).map_or(true, |len| len > LEGACY_UI_LIMIT) || text.contains('\0') {
        return Err(invalid());
    }
    // Match 0.4.8B's parser. In that version `direct=on` only allowed a
    // fallback for posting, and the Nostr file only chose the relay route.
    // Neither can stand for the wallet-wide Tor switch.
    Ok(text.lines().take(16).filter_map(|line| line.trim().split_once('='))
        .filter(|(key, _)| *key == "tor").last().is_some_and(|(_, value)| value == "off"))
}

fn legacy_bridges(directory: &Path) -> Result<(Way, String), ()> {
    let file = crate::tor_bridges::legacy_path(directory);
    if absent(&file) { return Ok((Way::Tor, String::new())); }
    if !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file()) { return Err(()); }
    let text = crate::tor_bridges::read(&file);
    let lines: Vec<_> = wallet_file::bridge_lines(&text).collect();
    if lines.len() > wallet_file::MAX_LINES
        || lines.iter().any(|line| line.len() > wallet_file::MAX_LINE || !wallet_file::looks_like_a_bridge(line))
    {
        return Err(());
    }
    let label = text.lines().next().and_then(|line| line.trim().strip_prefix(wallet_file::HEAD));
    if lines.is_empty() {
        return if label.is_some() { Err(()) } else { Ok((Way::Tor, String::new())) };
    }
    let way = match label {
        Some("obfs4") if wallet_file::is_ours("obfs4", &text, &lines) => Way::Obfs4,
        Some("snowflake") if wallet_file::is_ours("snowflake", &text, &lines) => Way::Snowflake,
        Some("meek") if wallet_file::is_ours("meek", &text, &lines) => Way::Meek,
        Some("webtunnel") if lines.iter().all(|line| wallet_file::is_webtunnel_bridge(line)) => Way::WebTunnel,
        Some("webtunnel") => return Err(()),
        _ => Way::Own,
    };
    Ok((way, text))
}

pub(crate) fn load(path: &Path) -> Route {
    fn read(path: &Path) -> Option<Route> {
        if !std::fs::symlink_metadata(path).ok()?.is_file() { return None; }
        let mut data = Vec::new();
        std::fs::File::open(path).ok()?.take(LIMIT.saturating_add(1)).read_to_end(&mut data).ok()?;
        if u64::try_from(data.len()).ok()? > LIMIT { return None; }
        let mut route: Route = serde_json::from_slice(&data).ok()?;
        if route.way == Way::Tor && route.migration == Some(Migration::UnreadableBridges) {
            route = Route::pending(route.revision);
            route.migration = Some(Migration::UnreadableBridges);
        }
        route.valid().then_some(route)
    }
    read(path).unwrap_or_default()
}

pub(crate) fn save(path: &Path, route: &Route) -> io::Result<()> {
    save_inner(path, route, true)
}

/// The new route could not be written, and the owner has turned away from
/// something the old one shows to others. That must not come back with the next
/// start: the file is emptied, which needs no room on the disk, and the program
/// asks for a route again. It is not removed: a wallet without this file is
/// taken for one of an old version, and its settings would be moved over.
pub(crate) fn withdraw(path: &Path, next: &Route) {
    let shown = |route: &Route| [
        route.way != Way::Pending,
        route.way == Way::Direct,
        route.way == Way::Tor,
        route.way != Way::Pending && !route.chain_sync_over_tor(),
        route.nostr_direct(),
        route.board_direct(),
        route.exchange_direct(),
    ];
    if shown(&load(path)).into_iter().zip(shown(next)).any(|(old, new)| old && !new) {
        let _ = std::fs::OpenOptions::new().write(true).truncate(true).open(path);
    }
}

fn save_inner(path: &Path, route: &Route, replace: bool) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no connection settings directory"))?;
    let file_name = path.file_name().ok_or_else(|| io::Error::other("no connection settings filename"))?;
    // Use the same absolute spelling for both sides of the rename, including Windows UNC paths.
    let dir = dir.canonicalize()?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut temp, route)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    let target = dir.join(file_name);
    if replace {
        temp.persist(target).map_err(|error| error.error)?;
    } else {
        temp.persist_noclobber(target).map_err(|error| error.error)?;
    }
    #[cfg(unix)]
    std::fs::File::open(&dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tor_check_refresh_preserves_only_an_identical_live_configuration() -> io::Result<()> {
        let bridges = wallet_file::built_in("obfs4").join("\n");
        let check = Checked { at: 10, network: "test".into(), endpoints: [1; 32] };
        let active = Route::tor(Way::Obfs4, bridges, 1, Some(check.clone()))
            .ok_or_else(|| io::Error::other("obfs4 route"))?;
        let gate = crate::chain::TorSet::managed(active.clone(), fly_paycore_clock::LocalClock::system());
        let turn = crate::chain::bridges_turn(&gate);
        let refreshed = Route { revision: 2, checked: Some(Checked { at: 20, ..check.clone() }), ..active.clone() };
        gate.replace_route(refreshed.clone());
        assert_eq!(gate.route(), Some(refreshed.clone()));
        assert_eq!(crate::chain::bridges_turn(&gate), turn);
        for changed in [
            Route { bridges: format!("{}\n# edited", active.bridges), ..refreshed.clone() },
            Route { verified_relays: RelaySelection::new(vec![], "", ""), ..refreshed.clone() },
            Route { checked: Some(Checked { endpoints: [2; 32], ..check.clone() }), ..refreshed.clone() },
            Route { checked: Some(Checked { network: "main".into(), ..check }), ..refreshed.clone() },
            refreshed.with_sync_over_tor(3, true),
            Route::direct(3, 20, false).ok_or_else(|| io::Error::other("direct consent"))?,
            Route::pending(3),
        ] {
            assert!(!changed.refreshes_check_of(&refreshed));
        }
        gate.replace_route(Route::pending(3));
        assert!(!gate.onion_allowed());
        assert_ne!(crate::chain::bridges_turn(&gate), turn);
        Ok(())
    }

    #[test]
    fn a_route_turned_away_from_does_not_come_back_and_starts_no_migration() -> io::Result<()> {
        let missing = || io::Error::other("route");
        let tor = |way: Way| Route::tor(way, if way == Way::Tor { String::new() } else { wallet_file::built_in("obfs4").join("\n") }, 1, None);
        let direct = Route::direct(1, 20, false).ok_or_else(missing)?;
        let plain = tor(Way::Tor).ok_or_else(missing)?;
        let bridges = tor(Way::Obfs4).ok_or_else(missing)?;
        let hidden = plain.with_sync_over_tor(1, true);
        for (old, next, comes_back) in [
            (&direct, &plain, false), (&direct, &Route::pending(2), false), (&plain, &Route::pending(2), false),
            (&plain, &bridges, false), (&plain, &hidden, false),
            (&hidden, &plain, true), (&bridges, &plain, true), (&plain, &plain, true),
        ] {
            // the first wallet of a program, with a wallet in it
            let home = tempfile::tempdir()?;
            let profile = home.path().join("profile");
            std::fs::create_dir(&profile)?;
            std::fs::write(profile.join(crate::profile::FILE), b"{}")?;
            assert!(crate::profile::exists(&profile) && uses_app_layout(&profile));
            let path = path(&profile).ok_or_else(missing)?;
            save(&path, old)?;
            withdraw(&path, next);
            let after = open(&profile);
            if comes_back { assert_eq!(&after, old); } else { assert_eq!(after.way, Way::Pending, "{old:?} -> {next:?}"); }
        }
        Ok(())
    }

    #[test]
    fn pending_is_the_default_and_direct_needs_versioned_dated_consent() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(FILE);
        assert_eq!(load(&path).way, Way::Pending);
        std::fs::write(&path, r#"{"version":1,"way":"direct","bridges":"","checked":null,"direct_consent":null,"revision":17}"#)?;
        assert_eq!(load(&path).way, Way::Pending);
        let approved = Route::direct(1, 12345, false).ok_or_else(|| io::Error::other("expected route"))?;
        save(&path, &approved)?;
        assert_eq!(load(&path), approved);
        let check = Checked { at: 12346, network: "test".into(), endpoints: [1; 32] };
        let obfs4 = wallet_file::built_in("obfs4").join("\n");
        let fallback = Route::tor(Way::Obfs4, obfs4.clone(), 2, Some(check))
            .ok_or_else(|| io::Error::other("expected route"))?;
        save(&path, &fallback)?;
        assert_eq!(load(&path), fallback);
        assert!(Route::tor(Way::Tor, "Bridge obfs4 test".into(), 2, None).is_none());
        assert!(Route::tor(Way::Snowflake, String::new(), 2, None).is_none());
        assert!(Route::tor(Way::Snowflake, obfs4, 2, None).is_none());
        assert!(Route::tor(Way::Own, "# comments only\n".into(), 2, None).is_none());
        assert_eq!(bridge_start_seconds(&wallet_file::built_in("snowflake").join("\n"), 180), 300);
        let meek = wallet_file::built_in("meek").join("\n");
        assert_eq!(bridge_start_seconds(&meek, 180), 300);
        assert!(valid_bridge_set(Way::Meek, &meek) && !valid_bridge_set(Way::Snowflake, &meek));
        std::fs::write(&path, r#"{"version":1,"way":"tor","bridges":"","checked":null,"direct_consent":null,"revision":3,"migration":"unreadable_bridges"}"#)?;
        assert_eq!(load(&path).way, Way::Pending);
        assert_eq!(load(&path).revision, 3);
        Ok(())
    }

    #[test]
    fn direct_round_trip_keeps_tor_policy_and_original_nostr_consent() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let mut custom = Route::tor(Way::Tor, String::new(), 1, None)
            .ok_or_else(|| io::Error::other("tor"))?.with_module_route(2, true, true);
        custom.nostr_direct_at = Some(17);
        for profile in [RouteProfile::Custom, RouteProfile::Address, RouteProfile::AllTor] {
            let before = custom.select_profile(profile, 3, 23).ok_or_else(|| io::Error::other("profile"))?;
            let mut saved = before.clone();
            for rev in [4, 5] {
                let mut direct = Route::direct(rev, 49, false).ok_or_else(|| io::Error::other("direct"))?;
                direct.inherit_profile(&saved);
                assert!(direct.nostr_direct_at.is_none() && !direct.chain_sync_over_tor());
                save(&path, &direct)?;
                saved = load(&path);
                assert_eq!(saved, direct);
            }
            let mut tor = Route::tor(Way::Tor, String::new(), 6, None).ok_or_else(|| io::Error::other("tor"))?;
            tor.inherit_profile(&saved);
            save(&path, &tor)?;
            assert_eq!(load(&path), Route { revision: 6, ..before });
        }
        Ok(())
    }

    #[test]
    fn all_tor_survives_unanswered_setup_restart_and_direct_detour() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let old = Route::tor(Way::Tor, String::new(), 1, None)
            .ok_or_else(|| io::Error::other("tor"))?.with_module_route(2, true, true);
        let private = old.select_profile(RouteProfile::AllTor, 3, 23)
            .ok_or_else(|| io::Error::other("all tor"))?;
        let mut direct = Route::direct(4, 49, false).ok_or_else(|| io::Error::other("direct"))?;
        direct.inherit_profile(&private);
        assert!(direct.valid() && direct.nostr_direct() && !direct.chain_sync_over_tor());
        for before in [&private, &direct] {
            let mut pending = Route::pending(5);
            pending.inherit_profile(before);
            save(&path, &pending)?;
            let saved = load(&path);
            assert_eq!(saved, pending);
            assert_eq!(saved.route_profile, RouteProfile::AllTor);
            assert!(!saved.asked && saved.sync_over_tor && !saved.nostr_direct());
            let mut checked = Route::pending_answered(6);
            checked.inherit_profile(&saved);
            assert!(checked.valid());
            let mut resumed = Route::tor(Way::Tor, String::new(), 7, None)
                .ok_or_else(|| io::Error::other("tor"))?;
            resumed.inherit_profile(&checked);
            assert!(resumed.valid() && resumed.chain_sync_over_tor() && !resumed.nostr_direct());
            assert!(resumed.board_forced_tor() && resumed.exchange_forced_tor() && !resumed.glaux_paused());
        }
        let address = old.select_profile(RouteProfile::Address, 8, 50)
            .ok_or_else(|| io::Error::other("address"))?;
        let mut pending = Route::pending(9);
        pending.inherit_profile(&address);
        assert!(pending.valid() && pending.nostr_direct_at.is_none());
        Ok(())
    }

    #[test]
    fn invalid_tor_return_cannot_restore_direct_exceptions() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let direct = Route::direct(2, 123, false).ok_or_else(|| io::Error::other("direct"))?;
        let tor = Route::tor(Way::Tor, String::new(), 3, None).ok_or_else(|| io::Error::other("tor"))?;
        for (route, profile, nostr_direct_at) in [
            (direct.clone(), RouteProfile::Custom, Some(0)),
            (direct.clone(), RouteProfile::Address, None),
            (direct, RouteProfile::AllTor, Some(99)),
            (tor, RouteProfile::Custom, Some(99)),
        ] {
            let invalid = Route { tor_return: Some(TorReturn { profile, nostr_direct_at }), ..route };
            std::fs::write(&path, serde_json::to_vec(&invalid)?)?;
            assert_eq!(load(&path), Route::default());
        }
        Ok(())
    }

    #[test]
    fn legacy_pause_survives_route_changes_until_the_owner_resumes_mail() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let tor = Route::tor(Way::Tor, String::new(), 1, None).ok_or_else(|| io::Error::other("tor"))?;
        let all = Route { route_profile: RouteProfile::AllTor, sync_over_tor: true, ..tor };
        save(&path, &all)?;
        let all = load(&path);
        assert!(all.glaux_paused());
        let mail = all.clone().resume_glaux(3).ok_or_else(|| io::Error::other("resume from all"))?;
        assert_eq!(mail.route_profile, RouteProfile::AllTor);
        assert!(mail.sync_over_tor && !mail.nostr_direct());
        assert!(mail.board_forced_tor() && mail.exchange_forced_tor());
        assert!(!mail.glaux_paused());
        assert!(mail.select_profile(RouteProfile::AllTor, 4, 9).is_some_and(|r| !r.glaux_paused()));
        save(&path, &mail)?;
        assert_eq!(load(&path), mail);
        assert!(Route::pending(3).resume_glaux(4).is_none());
        let address = all.select_profile(RouteProfile::Address, 4, 9).ok_or_else(|| io::Error::other("address"))?;
        save(&path, &address)?;
        let address = load(&path);
        assert!(address.glaux_paused());
        let mut direct = Route::direct(5, 10, false).ok_or_else(|| io::Error::other("direct"))?;
        direct.inherit_profile(&address);
        assert!(direct.glaux_paused());
        assert!(direct.resume_glaux(6).is_some_and(|r| !r.glaux_paused()));
        let custom = all.with_module_route(3, true, true);
        assert!(custom.glaux_paused());
        save(&path, &custom)?;
        let resumed = load(&path).resume_glaux(4).ok_or_else(|| io::Error::other("resume"))?;
        assert_eq!(resumed.route_profile, RouteProfile::Custom);
        assert!(resumed.board_direct() && resumed.exchange_forced_tor());
        assert!(resumed.sync_over_tor && !resumed.nostr_direct());
        save(&path, &resumed)?;
        assert!(!load(&path).glaux_paused());
        assert!(resumed.resume_glaux(5).is_none());
        Ok(())
    }

    #[test]
    fn individual_edits_keep_other_routes_after_restart() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FILE);
        let tor = Route::tor(Way::Tor, String::new(), 1, None).ok_or_else(|| io::Error::other("tor"))?;
        for profile in [RouteProfile::Address, RouteProfile::AllTor] {
            let preset = tor.select_profile(profile, 2, 8).ok_or_else(|| io::Error::other("preset"))?;
            let direct = profile == RouteProfile::Address;
            let sync = preset.clone().individual(3).with_sync_over_tor(3, direct);
            assert_eq!(sync.nostr_direct(), direct);
            assert_eq!(sync.board_direct(), direct);
            assert_eq!(sync.exchange_direct(), direct);
            assert!(!sync.glaux_paused());
            let edited = preset.clone().with_module_route(4, true, !direct);
            save(&path, &edited)?;
            let saved = load(&path);
            assert_eq!(saved, edited);
            assert_eq!(saved.route_profile, RouteProfile::Custom);
            assert_eq!(saved.board_forced_tor(), direct);
            assert_eq!(saved.board_direct(), !direct);
            assert_eq!(saved.exchange_direct(), direct);
            assert_eq!(saved.exchange_forced_tor(), !direct);
            assert_eq!(saved.nostr_direct(), direct);
            assert_eq!(saved.chain_sync_over_tor(), !direct);
            assert!(!saved.glaux_paused());
        }
        Ok(())
    }

    #[test]
    fn route_profiles_keep_custom_across_reset_restart_and_bridge_refresh() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(FILE);
        let custom = Route::tor(Way::Tor, String::new(), 1, None)
            .ok_or_else(|| io::Error::other("missing tor"))?;
        assert_eq!(custom.route_profile, RouteProfile::Custom);
        let address = custom.select_profile(RouteProfile::Address, 2, 10)
            .ok_or_else(|| io::Error::other("missing address"))?;
        assert!(address.board_direct() && address.nostr_direct() && !address.chain_sync_over_tor());
        assert!(address.way.uses_tor());
        let private = address.select_profile(RouteProfile::AllTor, 3, 11)
            .ok_or_else(|| io::Error::other("missing all tor"))?;
        assert!(!private.board_direct() && !private.nostr_direct() && private.chain_sync_over_tor());
        let reset = private.select_profile(RouteProfile::Address, 4, 12)
            .ok_or_else(|| io::Error::other("missing reset"))?;
        save(&path, &reset)?;
        let saved = load(&path);
        assert_eq!(saved, reset);
        let mut refreshed = custom.clone();
        refreshed.nostr_direct_at = saved.nostr_direct_at;
        refreshed.inherit_profile(&saved);
        assert_eq!(refreshed.route_profile, RouteProfile::Address);
        let restored = refreshed.select_profile(RouteProfile::Custom, 5, 13)
            .ok_or_else(|| io::Error::other("missing custom"))?;
        assert!(!restored.chain_sync_over_tor() && !restored.nostr_direct() && !restored.board_direct());
        assert!(Route::pending(6).select_profile(RouteProfile::Address, 7, 14).is_none());
        assert!(RouteProfile::from_id(3).is_none());
        assert!(!Route { nostr_direct_at: Some(1), ..private }.valid());
        Ok(())
    }

    #[test]
    fn the_chain_syncs_directly_unless_the_owner_chose_tor_for_it() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(FILE);
        // a route saved before 0.4.9A has no such field: the chain syncs directly
        std::fs::write(&path, r#"{"version":1,"way":"tor","bridges":"","checked":null,"direct_consent":null,"revision":3}"#)?;
        let old = load(&path);
        assert_eq!(old.way, Way::Tor);
        assert!(!old.chain_sync_over_tor());
        let synced = old.with_sync_over_tor(4, true);
        assert!(synced.chain_sync_over_tor());
        assert_eq!(synced.revision, 4);
        save(&path, &synced)?;
        assert_eq!(load(&path), synced);
        assert_eq!(synced.view().get("sync_over_tor"), Some(&json!(true)));
        // without Tor there is nothing to sync through
        let direct = Route::direct(5, 12345, false).ok_or_else(|| io::Error::other("expected route"))?;
        assert!(!direct.with_sync_over_tor(6, true).chain_sync_over_tor());
        assert!(!Route::pending(7).with_sync_over_tor(8, true).chain_sync_over_tor());
        Ok(())
    }
}
