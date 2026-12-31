//! Local delivery observations. Never sign, initiate a request or grant a route.
//! One sample per operation, including retries and late replies.
use fly_paycore_clock::LocalClock;
use super::{HostBridge, Places, Secrets};
use crate::module_file::ModuleFile;
use hex::FromHex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

const KEEP: usize = 512;
const WINDOW: u64 = 30 * 24 * 60 * 60;
const MAX_FILE: usize = 192 * 1024;
const DOMAIN: &[u8] = b"GrinSight contact reachability v1";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Route {
    Nostr,
    NostrRelay,
    Glaux,
    GlauxChat,
    Tor,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    id: String,
    route: Route,
    target: String,
    started: u64,
    #[serde(skip)]
    clock: Option<Instant>,
    #[serde(default)]
    attempted: bool,
    result: Option<Outcome>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Outcome {
    ok: bool,
    at: u64,
    ms: Option<u64>,
}

#[derive(Default, Serialize)]
struct Counts {
    ok: u32,
    failed: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_ok: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_failed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_ms: Option<u64>,
}

impl Counts {
    fn record(&mut self, outcome: Outcome) {
        if outcome.ok {
            self.ok = self.ok.saturating_add(1);
            if self.last_ok.is_none_or(|last| outcome.at >= last) {
                self.last_ok = Some(outcome.at);
                self.last_ms = outcome.ms;
            }
        } else {
            self.failed = self.failed.saturating_add(1);
            self.last_failed = Some(self.last_failed.unwrap_or_default().max(outcome.at));
        }
    }
}

type Samples = VecDeque<Observation>;

fn recent(now: u64, at: u64) -> bool {
    at != 0 && now.checked_sub(at).is_some_and(|age| age <= WINDOW)
}

#[derive(Default)]
pub(super) struct Reach {
    file: Option<Arc<ModuleFile>>,
    loaded: bool,
    dirty: bool,
    writing: Option<JoinHandle<bool>>,
    next_save: Option<Instant>,
    samples: Samples,
    clock: LocalClock,
}

impl Reach {
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        let directory = crate::senders::directory(&places.profile, &secrets.instance).join("reach-v1");
        let mut reach = Self::open(directory, &secrets.root);
        reach.clock = places.clock.clone();
        reach
    }

    fn open(directory: std::path::PathBuf, root: &[u8; 32]) -> Self {
        let file = ModuleFile::new(directory, root, DOMAIN, MAX_FILE).ok().map(Arc::new);
        Self { file, loaded: false, dirty: false, writing: None, next_save: None, samples: Samples::new(), clock: LocalClock::system() }
    }

    fn load(&mut self) {
        if self.loaded { return; }
        self.loaded = true;
        let Some(file) = &self.file else { return };
        match file.load::<Samples>() {
            Ok(samples) if samples.len() <= KEEP => self.samples = samples,
            // Keep a damaged or unreadable file untouched. New observations
            // remain available in this session, but cannot select a route alone.
            _ => self.file = None,
        }
    }

    fn join(&mut self) {
        if let Some(write) = self.writing.take() {
            if !matches!(write.join(), Ok(true)) { self.dirty = true; }
        }
    }

    pub(super) fn poll(&mut self) {
        if self.writing.as_ref().is_some_and(|w| !w.is_finished()) { return; }
        self.join();
        let Some(file) = &self.file else { return };
        if !self.dirty || self.next_save.is_some_and(|next| next > self.clock.now()) { return; }
        let file = Arc::clone(file);
        let data = self.samples.clone();
        self.next_save = self.clock.now().checked_add(Duration::from_secs(2));
        self.writing = std::thread::Builder::new().name("contact-reach".into())
            .spawn(move || file.save(&data).is_ok()).ok();
        self.dirty = self.writing.is_none();
    }

    fn begin(&mut self, id: &str, route: Route, target: [u8; 32], now: u64) {
        if now == 0 { return; }
        self.load();
        let target = hex::encode(target);
        if let Some(row) = self.samples.iter_mut().find(|r| r.id == id) {
            // A repeated 'posted' while the first ticket is active changes
            // nothing. A fresh Tor retry can supersede one failed outcome.
            if row.route == Route::Tor && route == row.route && row.target == target
                && row.clock.is_none() && !row.result.is_some_and(|out| out.ok)
            {
                row.clock = Some(self.clock.now());
                row.started = now;
                self.dirty = true;
            }
            return;
        }
        // A clock correction hides future observations until their time
        // returns. It must not erase the history when a new request begins.
        self.samples.retain(|s| now.saturating_sub(s.result.map_or(s.started, |o| o.at)) <= WINDOW);
        if self.samples.len() >= KEEP { self.samples.pop_front(); }
        self.samples.push_back(Observation {
            id: id.into(), route, target, started: now, clock: Some(self.clock.now()),
            result: None, attempted: false,
        });
        self.dirty = true;
    }

    pub(super) fn event(&mut self, source: &str, event: &Value, now: u64) {
        let field = |key: &str| event.get(key).and_then(Value::as_str);
        let Some(id) = field("op").or_else(|| field("message")) else { return };
        if !matches!(source, "events" | "published" | "onion") { return; }
        self.load();
        let Some(row) = self.samples.iter_mut().find(|r| r.id == id) else { return };
        if !recent(now, row.started) || row.result.is_some_and(|result| result.ok) { return; }
        let reply = matches!(field("kind"), Some("reply_held" | "reply_signed"));
        let ok = match (source, row.route) {
            ("events", Route::Nostr | Route::Glaux) if reply && field("from") == Some(row.target.as_str()) => true,
            ("onion", Route::Tor) if reply => true,
            ("onion", Route::Tor) if field("kind") == Some("tor_failed")
                && event.get("transport_failure").and_then(Value::as_bool) == Some(true) => false,
            ("onion", Route::Tor) if field("kind") == Some("tor_failed") => {
                row.clock = None;
                return;
            }
            // These have separate counters. A Nostr relay does not speak for the peer.
            ("published", Route::GlauxChat | Route::NostrRelay)
                if field("state") == Some("relay_accepted") => true,
            ("published", Route::Nostr | Route::Glaux) => match field("delivery") {
                Some("waiting_relay") if event.get("network_attempt").and_then(Value::as_bool) == Some(true) => {
                    self.dirty |= !row.attempted;
                    row.attempted = true;
                    return;
                }
                Some("expired") if row.attempted => false,
                _ => return,
            },
            _ => return,
        };
        if !ok && row.result.is_some() && row.clock.is_none() { return; }
        // A wall-clock estimate after a restart would include offline time.
        let ms = row.clock.take().and_then(|t| u64::try_from(self.clock.since(t).as_millis()).ok());
        row.result = Some(Outcome { ok, at: now, ms });
        self.dirty = true;
    }

    /// Called only for the corresponding wallet RPC, after its real result.
    /// Never retry a wallet call if decoding a statistic fails.
    pub(super) fn called(&mut self, bridge: &HostBridge, method: &str, params: &str, raw: &str, now: u64) {
        #[derive(Deserialize)]
        struct Reply {
            result: Fields,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Fields {
            id: Option<String>,
            op: Option<String>,
            state: Option<String>,
            delivery: Option<String>,
            events: Vec<Value>,
            published: Vec<Value>,
            onion: Vec<Value>,
        }
        let Ok(Reply { result }) = serde_json::from_str::<Reply>(raw) else { return };
        match method {
            "paycore.send.prepare" | "paycore.onion.send" => {
                let Some(id) = result.op.as_deref() else { return };
                let Ok(op) = <[u8; 16]>::from_hex(id) else { return };
                if method == "paycore.onion.send" && result.state.as_deref() == Some("posted") {
                    if let Some(to) = bridge.core().prepared_slate(&op).ok().and_then(|s| s.receiver) {
                        self.begin(id, Route::Tor, to, now);
                    }
                } else if result.delivery.as_deref() == Some("queued") {
                    let Some(to) = bridge.core().delivery_contact(&op) else { return };
                    let Some(envelope) = bridge.core().delivery_envelope(&op) else { return };
                    let glaux = envelope.bytes.starts_with(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC);
                    self.begin(id, if glaux { Route::Glaux } else { Route::Nostr }, to, now);
                }
            }
            "paycore.messages.send" => {
                let Some(id) = result.id.as_deref() else { return };
                let Ok(message) = <[u8; 32]>::from_hex(id) else { return };
                let Some(envelope) = bridge.core().message_envelope(&message) else { return };
                let glaux = envelope.bytes.starts_with(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC);
                #[derive(Deserialize)]
                struct Recipient<'a> { key: &'a str }
                let Ok(recipient) = serde_json::from_str::<Recipient>(params) else { return };
                if let Ok(to) = <[u8; 32]>::from_hex(recipient.key) {
                    self.begin(id, if glaux { Route::GlauxChat } else { Route::NostrRelay }, to, now);
                }
            }
            // Manual pumps consume exactly the same events as the background worker.
            "paycore.delivery.pump" | "paycore.delivery.receive" | "paycore.onion.pump" => {
                let (list, items) = match method {
                    "paycore.delivery.pump" => ("published", result.published),
                    "paycore.delivery.receive" => ("events", result.events),
                    _ => ("onion", result.onion),
                };
                for event in items { self.event(list, &event, now); }
            }
            _ => {}
        }
    }

    pub(super) fn decorate(&mut self, raw: &str, now: u64) -> Option<String> {
        self.load();
        let mut counts = BTreeMap::<(Route, &str), Counts>::new();
        for row in &self.samples {
            if let Some(out) = row.result.filter(|o| recent(now, o.at)) {
                counts.entry((row.route, &row.target)).or_default().record(out);
            }
        }
        if counts.is_empty() { return None; }
        let mut reply: Value = serde_json::from_str(raw).ok()?;
        for row in reply.pointer_mut("/result/contacts")?.as_array_mut()? {
            let key = row.get("key")?.as_str()?;
            let glaux = row.get("transport")?.as_str()? == "glaux";
            let mut reach = BTreeMap::new();
            for channel in [Route::Nostr, Route::NostrRelay, Route::Glaux, Route::GlauxChat, Route::Tor] {
                let target = match channel {
                    Route::Tor => row.get("address").and_then(Value::as_str),
                    Route::Nostr | Route::NostrRelay if !glaux => Some(key),
                    Route::Glaux | Route::GlauxChat if glaux => Some(key),
                    _ => None,
                };
                if let Some(stat) = target.and_then(|target| counts.get(&(channel, target))) {
                    reach.insert(channel, stat);
                }
            }
            if !reach.is_empty() {
                let reach = serde_json::to_value(reach).ok()?;
                row.as_object_mut()?.insert("reach".into(), reach);
            }
        }
        Some(reply.to_string())
    }
}

impl Drop for Reach {
    fn drop(&mut self) {
        // Finish before releasing the profile lease, so an older writer
        // cannot overwrite the next unlocked session or retain its key.
        self.join();
        if self.dirty {
            if let Some(file) = &self.file { let _ = file.save(&self.samples); }
        }
    }
}

#[cfg(test)]
mod tests;
