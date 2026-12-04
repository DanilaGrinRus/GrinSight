//! Classifieds profile state. Wallet keys never enter the classifieds pipe.
use crate::board_identity;
use crate::connection::{Way, DEFAULT_RELAYS};
use crate::module_file::ModuleFile;
use crate::profile::Secrets;
use crate::session::{HostBridge, Places};
use crate::{bad_params, fail, HostFail};
use fly_paycore_board_pipe::{
    listing_body_limit, Config, Delivery, Draft, Edit, ErrorCode, Key, Listing, Message, MessageKind, PipeBoard,
    Request, Response, Route, Starting, MAX_FEED, PAGE_SIZE,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_ACTIVE: usize = 20;
const MAX_ARCHIVE: usize = 100;
const MAX_FAVORITES: usize = 100;
const MAX_HIDDEN: usize = 1000;
const MAX_MESSAGES: usize = 100;
const MAX_THREADS: usize = 50;
const MAX_STORE: usize = 16 * 1024 * 1024;
const INBOX_POLL: Duration = Duration::from_secs(8);
const FEED_POLL: Duration = Duration::from_secs(45);
const RESTART: Duration = Duration::from_secs(10);
const DOMAIN: &[u8] = b"GrinSight classifieds v1";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    enabled: bool,
    direct_allowed: bool,
    own: BTreeMap<String, Own>,
    favorites: BTreeMap<String, Favorite>,
    hidden: BTreeSet<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Own {
    draft: Draft,
    view: Listing,
    key: Key,
    locale: String,
    published_at: u64,
    archived: bool,
    notifications: bool,
    threads: BTreeMap<String, Vec<Chat>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Favorite {
    view: Listing,
    key: Key,
    messages: Vec<Chat>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    id: String,
    kind: MessageKind,
    text: String,
    incoming: bool,
    created_at: u64,
    delivery: Option<Delivery>,
    #[serde(default)]
    reviewed: bool,
    /// 0.5.0: an incoming message the owner has not had on screen yet. Not
    /// written while false, so a file with every message seen reads as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unseen: bool,
}

/// 0.5.0: incoming messages not yet on screen.
fn unseen(messages: &[Chat]) -> usize {
    messages.iter().filter(|message| message.incoming && message.unseen).count()
}

impl Own {
    /// Counted only where the owner wants to hear of replies.
    fn unseen(&self) -> usize {
        if !self.notifications { return 0; }
        self.threads.values().map(|messages| unseen(messages)).sum()
    }
}

impl Saved {
    fn unseen(&self) -> usize {
        let own: usize = self.own.values().map(Own::unseen).sum();
        let favorites: usize = self.favorites.values().map(|item| unseen(&item.messages)).sum();
        own.saturating_add(favorites)
    }
}

#[derive(Clone, Serialize)]
struct Activity {
    id: String,
    action: &'static str,
    state: &'static str,
}

enum Job {
    Feed { others: bool, first: bool },
    Edit { id: String, edit: Edit },
    Reply { id: String, thread: String, message: Message },
    Inbox { id: String },
    Done,
}

enum Process {
    Off,
    Starting(Starting),
    Ready(PipeBoard),
    Failed(Instant),
}

pub(super) struct Service {
    tor: crate::chain::TorSwitch,
    network: crate::profile::Network,
    program: Option<PathBuf>,
    profile: PathBuf,
    relays: Vec<String>,
    file: Option<ModuleFile>,
    saved: Saved,
    damaged: bool,
    process: Process,
    active_config: Option<Config>,
    in_flight: Option<Job>,
    queued: Option<(Job, Request)>,
    pending_done: VecDeque<String>,
    activity: Option<Activity>,
    feed: [Vec<Listing>; 2],
    next_feed: [Instant; 2],
    wanted_feed: [bool; 2],
    page: Option<(bool, usize)>,
    selected_scope: bool,
    inbox_cursor: usize,
    next_inbox: Instant,
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("board-{}", hex(instance)))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |duration| duration.as_secs())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn hash_bytes(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 { return None; }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        let [high, low] = pair else { return None; };
        let high = char::from(*high).to_digit(16)?;
        let low = char::from(*low).to_digit(16)?;
        *byte = u8::try_from(high.checked_mul(16)?.checked_add(low)?).ok()?;
    }
    Some(bytes)
}

fn module_error(name: &'static str) -> HostFail { fail(-32055, name, "") }

fn text<'a>(p: &'a Value, name: &str) -> Result<&'a str, HostFail> {
    p.get(name).and_then(Value::as_str).ok_or_else(|| bad_params(name))
}

fn flag(p: &Value, name: &str) -> bool {
    p.get(name).and_then(Value::as_bool) == Some(true)
}

fn field(p: &Value, name: &str) -> Option<bool> { p.get(name).and_then(Value::as_bool) }

fn route_name(config: &Option<Config>) -> &'static str {
    match config.as_ref().map(|config| &config.route) {
        Some(Route::Tor { .. }) => "tor",
        Some(Route::Direct) => "direct",
        None => "offline",
    }
}

pub(super) fn tag_room(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() || c == '\n')
        .filter(|&c| !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .collect()
}

fn public_reference(raw: &str) -> bool {
    let raw = raw.to_ascii_lowercase();
    ["grin1", "npub1", "glaux2:", "glaux3:", "glaux4:", "grinsight:contact?", "nsec1"]
        .into_iter().any(|text| raw.contains(text))
}

fn secret_key() -> Result<(Key, String), HostFail> {
    use grin_util::secp::{key::{PublicKey, SecretKey}, Secp256k1};
    let bytes = crate::random::<32>()?;
    let secp = Secp256k1::new();
    let mut secret = SecretKey::from_slice(&secp, bytes.as_ref()).map_err(|_| module_error("board_key"))?;
    let public = PublicKey::from_secret_key(&secp, &secret);
    // The legacy secp library exposes its key buffer and does not wipe it.
    use zeroize::Zeroize;
    secret.0.zeroize();
    let public = public.map_err(|_| module_error("board_key"))?;
    let public = public.serialize_vec(&secp, true);
    let x = public.get(1..33).ok_or_else(|| module_error("board_key"))?;
    Ok((Key(*bytes), hex(x)))
}

fn listing_id(public: &str, identifier: &str) -> Result<String, HostFail> {
    let wire = serde_json::to_vec(&[public, identifier]).map_err(|_| module_error("board_key"))?;
    Ok(hex(&Sha256::digest(wire)))
}

fn helper() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    ["fly-board", "grinsight-board", "libfly_board.so"].into_iter()
        .map(|name| directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file())
}

pub(super) fn through_bridge(bridge: &mut HostBridge, method: &str, params: Value) -> Result<Value, HostFail> {
    let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let result: Value = serde_json::from_str(&bridge.call(&request)).map_err(|_| module_error("board_wallet"))?;
    result.get("result").cloned().ok_or_else(|| module_error("board_wallet"))
}

fn own_reference(bridge: &mut HostBridge, fields: &[&str]) -> Result<bool, HostFail> {
    if fields.iter().any(|field| public_reference(&tag_room(field))) { return Ok(true); }
    let identity = through_bridge(bridge, "paycore.identity.get", json!({}))?;
    let address = through_bridge(bridge, "paycore.address", json!({}))?;
    let own: Vec<_> = [identity.get("public"), address.get("address")]
        .into_iter().flatten().filter_map(Value::as_str).collect();
    Ok(fields.iter().any(|field| {
        let field = tag_room(field).to_ascii_lowercase();
        own.iter().any(|value| field.contains(value))
    }))
}

impl Service {
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        let file = ModuleFile::new(directory(&places.profile, &secrets.instance), &secrets.root, DOMAIN, MAX_STORE).ok();
        let loaded = file.as_ref().and_then(|file| file.load::<Saved>().ok());
        let damaged = loaded.is_none();
        let time = Instant::now();
        let relays: BTreeSet<String> = match &places.nostr {
            Some(nostr) => nostr.launcher.chat_relay.lines().chain(nostr.launcher.relay.lines())
                .chain(DEFAULT_RELAYS.lines()).map(str::to_owned).collect(),
            None => DEFAULT_RELAYS.lines().map(str::to_owned).collect(),
        };
        Self {
            tor: places.tor.clone(), network: secrets.network, program: helper(), profile: places.profile.clone(),
            relays: relays.into_iter().collect(), file,
            saved: loaded.unwrap_or_default(), damaged, process: Process::Off, active_config: None,
            in_flight: None, queued: None, pending_done: VecDeque::new(), activity: None,
            feed: [Vec::new(), Vec::new()], next_feed: [time; 2], wanted_feed: [false; 2],
            page: None, selected_scope: false, inbox_cursor: 0, next_inbox: time,
        }
    }

    fn store(&mut self, saved: Saved) -> Result<(), HostFail> {
        if self.damaged { return Err(module_error("board_storage")); }
        self.file.as_ref().ok_or_else(|| module_error("board_storage"))?.save(&saved)
            .map_err(|_| module_error("board_storage"))?;
        self.saved = saved;
        Ok(())
    }

    fn config(&self) -> Option<Config> {
        if self.damaged || !self.saved.enabled || self.program.is_none() { return None; }
        let route = self.tor.route()?;
        let route = match route.way {
            way if way.uses_tor() => Route::Tor { bridges: route.bridges },
            Way::Direct if self.saved.direct_allowed => Route::Direct,
            _ => return None,
        };
        let direct_relays = board_identity::direct_relays();
        if route == Route::Direct && direct_relays.is_empty() { return None; }
        let chat: BTreeSet<String> = match crate::saved_relay_preferences(&self.profile) {
            Some(preferences) => preferences.relay.lines().chain(preferences.chat_relay.lines())
                .chain(DEFAULT_RELAYS.lines()).map(str::to_owned).collect(),
            None => self.relays.iter().cloned().collect(),
        };
        let data_dir = self.file.as_ref()?.directory().join("network");
        let data_dir = std::path::absolute(data_dir).ok()?.to_str()?.to_owned();
        Some(Config {
            route, identity: board_identity::identity()?, tor_relays: DEFAULT_RELAYS.lines().map(str::to_owned).collect(),
            chat_relays: chat.into_iter().collect(), direct_relays, data_dir,
        })
    }

    pub(super) fn pause(&mut self) {
        self.process = Process::Off;
        self.in_flight = None;
        self.queued = None;
        self.pending_done.clear();
        self.page = None;
        self.feed = [Vec::new(), Vec::new()];
        self.next_feed = [Instant::now(); 2];
        self.active_config = None;
        if let Some(activity) = &mut self.activity {
            if activity.state == "working" { activity.state = "unknown"; }
        }
    }

    fn advance_connection(&mut self) {
        let config = self.config();
        if config != self.active_config {
            self.pause();
            self.active_config = config;
        }
        let (Some(config), Some(program)) = (&self.active_config, &self.program) else { return; };
        match &mut self.process {
            Process::Ready(link) if !link.alive() => {
                self.process = Process::Failed(Instant::now());
            }
            Process::Starting(starting) => match starting.poll() {
                Some(Ok(link)) => self.process = Process::Ready(link),
                Some(Err(_)) => self.process = Process::Failed(Instant::now()),
                None => {}
            },
            Process::Off | Process::Failed(_) => {
                if matches!(self.process, Process::Failed(at) if at.elapsed() < RESTART) { return; }
                self.process = if crate::private_dir(Path::new(&config.data_dir)).is_ok() {
                    PipeBoard::spawn_begin(program, config).map(Process::Starting)
                        .unwrap_or_else(|_| Process::Failed(Instant::now()))
                } else {
                    Process::Failed(Instant::now())
                };
            }
            Process::Ready(_) => {}
        }
    }

    fn status(&mut self) -> Value {
        self.advance_connection();
        let effective_way = self.tor.route().map_or(Way::Pending, |route| route.way);
        let (phase, reason) = match (&self.process, self.saved.enabled) {
            (_, false) if self.damaged => ("unavailable", "board_storage"),
            (_, false) => ("off", ""),
            (Process::Ready(_), _) => ("ready", ""),
            (Process::Starting(_), _) => ("starting", ""),
            (Process::Failed(_), _) => ("unavailable", "board_transport"),
            (Process::Off, _) if effective_way == Way::Direct && !self.saved.direct_allowed => ("consent", "board_direct_consent"),
            (Process::Off, _) if effective_way == Way::Direct && board_identity::direct_relays().is_empty() =>
                ("unavailable", "board_direct_relays"),
            (Process::Off, _) => ("unavailable", "board_route"),
        };
        json!({
            "available":self.program.is_some() && board_identity::identity().is_some() && !self.damaged,
            "enabled": self.saved.enabled, "direct_allowed":self.saved.direct_allowed,
            "route": if effective_way == Way::Direct { "direct" } else { route_name(&self.active_config) },
            "phase":phase, "reason":reason, "activity":self.activity,
            "unseen": self.saved.unseen(),
        })
    }

    fn ready_for_action(&mut self, params: &Value) -> Result<bool, HostFail> {
        self.advance_connection();
        if !matches!(self.process, Process::Ready(_)) { return Err(module_error("board_offline")); }
        if self.queued.is_some() || self.activity.as_ref().is_some_and(|work| work.state == "working") {
            return Err(module_error("board_busy"));
        }
        let confirmed = flag(params, "direct_confirmed");
        if matches!(self.active_config.as_ref().map(|config| &config.route), Some(Route::Direct)) && !confirmed {
            return Err(module_error("board_direct_consent"));
        }
        Ok(confirmed)
    }

    fn queue(&mut self, id: String, action: &'static str, job: Job, request: Request) -> Value {
        self.activity = Some(Activity { id: id.clone(), action, state:"working" });
        self.queued = Some((job, request));
        self.start_job();
        json!({"id":id,"activity":self.activity})
    }

    fn configure(&mut self, params: &Value) -> Result<Value, HostFail> {
        let mut saved = self.saved.clone();
        if let Some(enabled) = field(params, "enabled") {
            if enabled && !flag(params, "confirmed") {
                return Err(module_error("board_notice_required"));
            }
            saved.enabled = enabled;
            if !enabled { saved.direct_allowed = false; }
        }
        if let Some(direct) = field(params, "direct_allowed") {
            if direct && (!saved.enabled || !flag(params, "confirmed")) {
                return Err(module_error("board_direct_consent"));
            }
            saved.direct_allowed = direct;
        }
        self.store(saved)?;
        Ok(self.status())
    }

    fn feed(&mut self, params: &Value) -> Result<Value, HostFail> {
        let others = flag(params, "others");
        let view = params.get("view").and_then(Value::as_str).unwrap_or("public");
        let offset = params.get("offset").and_then(Value::as_u64)
            .and_then(|offset| usize::try_from(offset).ok()).unwrap_or_default().min(MAX_FEED);
        let index = usize::from(others);
        match view {
            "public" => {
                if self.selected_scope != others {
                    if let Some(previous) = self.feed.get_mut(usize::from(self.selected_scope)) { previous.clear(); }
                    if let Some(next) = self.next_feed.get_mut(index) { *next = Instant::now(); }
                }
                self.selected_scope = others;
                if let Some(wanted) = self.wanted_feed.get_mut(index) { *wanted = true; }
                self.advance_connection();
                self.start_job();
                let time = now();
                let mut found = self.feed.get(index).into_iter().flatten().filter(|listing| {
                    listing.expires_at > time && !self.saved.hidden.contains(&listing.author) && !self.saved.own.contains_key(&listing.id)
                }).skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).collect();
                Ok(json!({"listings":page, "next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            "mine" => {
                let mut own: Vec<_> = self.saved.own.values().collect();
                own.sort_by_key(|entry| std::cmp::Reverse(entry.view.created_at));
                let mut found = own.into_iter().skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).filter_map(|entry| {
                    let mut view = serde_json::to_value(&entry.view).ok()?;
                    let fields = view.as_object_mut()?;
                    fields.insert("own".into(), Value::Bool(true));
                    fields.insert("archived".into(), Value::Bool(entry.archived));
                    fields.insert("notifications".into(), Value::Bool(entry.notifications));
                    fields.insert("unseen".into(), Value::from(entry.unseen()));
                    Some(view)
                }).collect();
                Ok(json!({"my_listings":page,"next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            "favorites" => {
                let mut found = self.saved.favorites.values().skip(offset);
                let page: Vec<_> = found.by_ref().take(PAGE_SIZE).filter_map(|entry| {
                    let mut view = serde_json::to_value(&entry.view).ok()?;
                    view.as_object_mut()?.insert("unseen".into(), Value::from(unseen(&entry.messages)));
                    Some(view)
                }).collect();
                Ok(json!({"favorites":page,"next_offset":found.next().map(|_| offset.saturating_add(page.len()))}))
            }
            _ => Err(bad_params("view")),
        }
    }

    fn publish(&mut self, bridge: &mut HostBridge, params: &Value) -> Result<Value, HostFail> {
        let direct_confirmed = self.ready_for_action(params)?;
        if self.saved.own.values().filter(|entry| !entry.archived).count() >= MAX_ACTIVE {
            return Err(module_error("board_listings_full"));
        }
        let mut fields = params.as_object().ok_or_else(|| bad_params("params"))?.clone();
        let locale = fields.remove("locale").and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_else(|| "en".into());
        let notifications = match fields.remove("notifications") {
            Some(value) => value.as_bool().ok_or_else(|| bad_params("notifications"))?,
            None => true,
        };
        fields.remove("direct_confirmed");
        let draft: Draft = serde_json::from_value(Value::Object(fields)).map_err(|_| bad_params("listing"))?;
        let mut reference = vec![draft.title.as_str(), draft.text.as_str()];
        reference.extend(draft.tags.iter().map(String::as_str));
        reference.extend(draft.location.as_deref());
        if own_reference(bridge, &reference)? { return Err(module_error("board_private_reference")); }
        if draft.title.chars().count() > 120 || draft.text.chars().count() > listing_body_limit(&locale) || draft.tags.len() > 5 {
            return Err(bad_params("listing"));
        }
        let (key, author) = secret_key()?;
        let identifier = hex(crate::random::<16>()?.as_ref());
        let id = listing_id(&author, &identifier)?;
        let created_at = now();
        let view = Listing {
            id:id.clone(), event_id:String::new(), author, identifier:identifier.clone(),
            title:tag_room(&draft.title), text:tag_room(&draft.text), category:Some(draft.category),
            price:draft.price.clone(), location:draft.location.clone(), tags:draft.tags.clone(),
            created_at, expires_at:created_at.saturating_add(fly_paycore_board_pipe::LISTING_SECS),
            others:false,sold:false,
        };
        let new = Own {
            draft:draft.clone(), view, key:key.clone(), locale:locale.clone(), published_at:created_at,
            archived:false, notifications, threads:BTreeMap::new(),
        };
        let mut saved = self.saved.clone();
        saved.own.insert(id.clone(), new);
        self.store(saved)?;
        let request = Request::Publish {
            edit:Edit::Publish,key,identifier,draft,locale,published_at:Some(created_at),
            previous_created_at:None,direct_confirmed,
        };
        Ok(self.queue(id.clone(), "publish", Job::Edit { id, edit:Edit::Publish }, request))
    }

    fn edit(&mut self, method: &str, params: &Value) -> Result<Value, HostFail> {
        let direct_confirmed = self.ready_for_action(params)?;
        let id = text(params, "id")?.to_owned();
        let entry = self.saved.own.get(&id).filter(|entry| !entry.archived)
            .ok_or_else(|| bad_params("listing"))?;
        let edit = if method == "extend" && entry.view.event_id.is_empty() { Edit::Publish }
            else if method == "extend" { Edit::Extend } else { Edit::Withdraw };
        let request = Request::Publish {
            edit, key:entry.key.clone(), identifier:entry.view.identifier.clone(), draft:entry.draft.clone(),
            locale:entry.locale.clone(), published_at:Some(entry.published_at),
            previous_created_at:(edit != Edit::Publish).then_some(entry.view.created_at), direct_confirmed,
        };
        let action = if method == "extend" { "extend" } else { "withdraw" };
        Ok(self.queue(id.clone(), action, Job::Edit { id, edit }, request))
    }

    fn lookup(&self, id: &str) -> Option<&Listing> {
        self.saved.own.get(id).map(|item| &item.view)
            .or_else(|| self.saved.favorites.get(id).map(|item| &item.view))
            .or_else(|| self.feed.iter().flatten().find(|item| item.id == id))
    }

    fn thread(&self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let selected = params.get("thread").and_then(Value::as_str);
        let before = params.get("before").and_then(Value::as_u64).and_then(|count| usize::try_from(count).ok());
        let all: Vec<(&str, &[Chat])> = if let Some(own) = self.saved.own.get(id) {
            own.threads.iter().map(|(key, messages)| (key.as_str(), messages.as_slice())).collect()
        } else if let Some(favorite) = self.saved.favorites.get(id) {
            vec![(favorite.view.author.as_str(), favorite.messages.as_slice())]
        } else {
            Vec::new()
        };
        let selected = selected.or_else(|| all.first().map(|(key,_)| *key));
        let threads: Vec<_> = all.into_iter().map(|(key, messages)| {
            if Some(key) != selected { return json!({"id":key,"messages":[]}); }
            let end = before.unwrap_or(messages.len()).min(messages.len());
            let start = end.saturating_sub(40);
            let page = messages.get(start..end).unwrap_or_default();
            json!({"id":key,"messages":page,"before":(start > 0).then_some(start),"has_older":start > 0})
        }).collect();
        Ok(json!({"threads":threads,"selected":selected}))
    }

    /// 0.5.0: the conversation on screen: its incoming messages are seen.
    /// Without `thread`, the one conversation of a saved listing.
    fn seen(&mut self, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let thread = params.get("thread").and_then(Value::as_str);
        let mut saved = self.saved.clone();
        let messages = if let Some(own) = saved.own.get_mut(id) {
            own.threads.get_mut(thread.ok_or_else(|| bad_params("thread"))?)
        } else {
            saved.favorites.get_mut(id).filter(|item| thread.is_none_or(|key| key == item.view.author))
                .map(|item| &mut item.messages)
        }.ok_or_else(|| bad_params("thread"))?;
        let mut changed = false;
        for message in messages.iter_mut().filter(|message| message.unseen) {
            message.unseen = false;
            changed = true;
        }
        if changed { self.store(saved)?; }
        Ok(json!({"unseen": self.saved.unseen()}))
    }

    fn peer_for(&mut self, id: &str, thread: Option<&str>) -> Result<(Key, String), HostFail> {
        if let Some(own) = self.saved.own.get(id) {
            let recipient = match thread {
                Some(key) if own.threads.contains_key(key) => Some(key),
                None if own.threads.len() == 1 => own.threads.keys().next().map(String::as_str),
                _ => None,
            };
            return recipient.map(|key| (own.key.clone(), key.to_owned())).ok_or_else(|| bad_params("thread"));
        }
        if let Some(favorite) = self.saved.favorites.get(id) {
            return Ok((favorite.key.clone(), favorite.view.author.clone()));
        }
        let view = self.lookup(id).filter(|view| view.expires_at > now() && !self.saved.hidden.contains(&view.author))
            .cloned().ok_or_else(|| bad_params("listing"))?;
        if self.saved.favorites.len() >= MAX_FAVORITES { return Err(module_error("board_favorites_full")); }
        let (key, _) = secret_key()?;
        let author = view.author.clone();
        let mut saved = self.saved.clone();
        saved.favorites.insert(id.into(), Favorite { view, key:key.clone(), messages:Vec::new() });
        self.store(saved)?;
        Ok((key, author))
    }

    fn reply(&mut self, bridge: &mut HostBridge, method: &str, params: &Value) -> Result<Value, HostFail> {
        let direct_confirmed = self.ready_for_action(params)?;
        let id = text(params, "id")?.to_owned();
        let thread = params.get("thread").and_then(Value::as_str);
        if method != "reply" && !self.saved.own.contains_key(&id) && !self.saved.favorites.contains_key(&id) {
            return Err(bad_params("private thread"));
        }
        if method == "glaux_offer" && !flag(params, "ip_confirmed") {
            return Err(module_error("board_glaux_consent"));
        }
        let (key, recipient) = self.peer_for(&id, thread)?;
        let message = match method {
            "reply" => {
                let text = text(params, "text")?;
                if text.len() > 3000 || text.trim().is_empty() || own_reference(bridge, &[text])? {
                    return Err(module_error("board_private_reference"));
                }
                Message { kind:MessageKind::Text, text:tag_room(text) }
            }
            "contact_card" => Message {
                kind:MessageKind::ContactCard, text:crate::board_contact::make_card(bridge, params, self.network)?,
            },
            "glaux_offer" => {
                let bytes = hash_bytes(&id).ok_or_else(|| bad_params("listing"))?;
                let card = bridge.issue_board_glaux_invite(bytes).map_err(|_| module_error("board_glaux_settings"))?;
                Message { kind:MessageKind::GlauxOffer,text:card }
            }
            _ => return Err(bad_params("method")),
        };
        let request = Request::Reply {
            key, recipient:recipient.clone(), listing:id.clone(), message:message.clone(), direct_confirmed,
        };
        Ok(self.queue(id.clone(), "reply", Job::Reply { id, thread:recipient,message }, request))
    }

    fn review(&mut self, bridge: &mut HostBridge, method: &str, params: &Value) -> Result<Value, HostFail> {
        let id = text(params, "id")?;
        let message_id = text(params, "message_id")?;
        let thread = params.get("thread").and_then(Value::as_str);
        let kind = match method {
            "accept_card" => Some(MessageKind::ContactCard),
            "accept_glaux" => Some(MessageKind::GlauxOffer),
            _ => None,
        };
        let selectable = |message: &&mut Chat| message.incoming && message.id == message_id
            && message.kind != MessageKind::Text && kind.is_none_or(|kind| message.kind == kind);
        let mut saved = self.saved.clone();
        let message = if let Some(own) = saved.own.get_mut(id) {
            own.threads.iter_mut().filter(|(key, _)| thread.is_none_or(|thread| thread == *key))
                .find_map(|(_, messages)| messages.iter_mut().find(selectable))
        } else {
            saved.favorites.get_mut(id).filter(|item| thread.is_none_or(|thread| thread == item.view.author))
                .and_then(|entry| entry.messages.iter_mut().find(selectable))
        }.ok_or_else(|| bad_params("offer"))?;
        if message.reviewed { return Err(bad_params("offer reviewed")); }
        let result = if kind == Some(MessageKind::ContactCard) {
            crate::board_contact::accept_card(bridge, &message.text, self.network)
        } else if kind == Some(MessageKind::GlauxOffer) {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("GlauxMail");
            let preview = through_bridge(bridge, "host.glaux.preview", json!({"invite":message.text}))?;
            let endpoint = preview.get("endpoint").and_then(Value::as_str).ok_or_else(|| bad_params("offer"))?;
            through_bridge(bridge, "host.glaux.add", json!({"invite":message.text,"name":name,"endpoint":endpoint}))
        } else { Ok(json!({})) }?;
        message.reviewed = true;
        self.store(saved)?;
        Ok(result)
    }

    pub(super) fn call(&mut self, bridge: &mut HostBridge, method: &str, params: Value) -> Result<Value, HostFail> {
        match method {
            "status" => Ok(self.status()),
            "configure" => self.configure(&params),
            "feed" if self.saved.enabled => self.feed(&params),
            "thread" if self.saved.enabled => self.thread(&params),
            "seen" if self.saved.enabled => self.seen(&params),
            "publish" => self.publish(bridge, &params),
            "cancel" => {
                let requested = params.get("id").and_then(Value::as_str);
                if self.activity.as_ref().is_some_and(|work| work.state == "working" && requested.is_none_or(|id| id == work.id)) {
                    self.pause();
                }
                Ok(self.status())
            }
            "extend" | "withdraw" => self.edit(method, &params),
            "reply" | "contact_card" | "glaux_offer" => self.reply(bridge, method, &params),
            "accept_card" | "accept_glaux" | "done" if self.saved.enabled => self.review(bridge, method, &params),
            "hide" if self.saved.enabled => {
                let listing = self.lookup(text(&params, "id")?).ok_or_else(|| bad_params("listing"))?;
                let mut saved = self.saved.clone();
                if saved.hidden.len() >= MAX_HIDDEN && !saved.hidden.contains(&listing.author) {
                    return Err(module_error("board_hidden_full"));
                }
                saved.hidden.insert(listing.author.clone());
                self.store(saved)?;
                Ok(json!({}))
            }
            "notifications" if self.saved.enabled => {
                let mut saved = self.saved.clone();
                let own = saved.own.get_mut(text(&params, "id")?).ok_or_else(|| bad_params("listing"))?;
                own.notifications = field(&params, "enabled").ok_or_else(|| bad_params("enabled"))?;
                self.store(saved)?;
                Ok(json!({}))
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    fn next_job(&mut self) -> Option<(Job, Request)> {
        if let Some(user) = self.queued.take() { return Some(user); }
        if let Some(id) = self.pending_done.pop_front() { return Some((Job::Done, Request::Done { id })); }
        if let Some((others, offset)) = self.page.take() {
            return Some((Job::Feed { others, first:false }, Request::Feed { others,offset:Some(offset) }));
        }
        let index = usize::from(self.selected_scope);
        let time = Instant::now();
        if self.wanted_feed.get(index) == Some(&true) && self.next_feed.get(index).is_some_and(|at| time >= *at) {
            if let Some(at) = self.next_feed.get_mut(index) { *at = time.checked_add(FEED_POLL).unwrap_or(time); }
            return Some((Job::Feed { others:self.selected_scope,first:true }, Request::Feed { others:self.selected_scope,offset:None }));
        }
        if time >= self.next_inbox {
            self.next_inbox = time.checked_add(INBOX_POLL).unwrap_or(time);
            let entries = self.saved.own.iter().map(|(id, item)| (id, &item.key))
                .chain(self.saved.favorites.iter().map(|(id, item)| (id, &item.key)));
            let count = self.saved.own.len().saturating_add(self.saved.favorites.len());
            let index = self.inbox_cursor.checked_rem(count)?;
            self.inbox_cursor = index.saturating_add(1);
            if let Some((id,key)) = entries.into_iter().nth(index) {
                return Some((Job::Inbox { id:id.clone() }, Request::NextIncoming { key:key.clone(),listing:id.clone(),since:0 }));
            }
        }
        None
    }

    fn start_job(&mut self) {
        if self.in_flight.is_some() || !matches!(self.process, Process::Ready(_)) { return; }
        let Some((job, request)) = self.next_job() else { return; };
        if let Process::Ready(link) = &mut self.process {
            if link.begin(&request) { self.in_flight = Some(job); }
            else if matches!(job, Job::Edit { .. } | Job::Reply { .. }) { self.finish("unknown"); }
        }
    }

    fn finish(&mut self, state: &'static str) {
        if let Some(activity) = &mut self.activity { activity.state = state; }
    }

    fn published(&mut self, id: &str, edit: Edit, listing: Listing, status: Delivery, deletion: Option<Delivery>) {
        let mut saved = self.saved.clone();
        let Some(own) = saved.own.get_mut(id) else { self.finish("unknown"); return; };
        if listing.id != id || listing.author != own.view.author || listing.identifier != own.view.identifier {
            self.finish("unknown");
            return;
        }
        own.view = listing;
        let accepted = status == Delivery::Accepted && (edit != Edit::Withdraw || deletion == Some(Delivery::Accepted));
        own.archived = edit == Edit::Withdraw && accepted;
        if own.archived {
            let mut archives: Vec<_> = saved.own.iter().filter(|(_, item)| item.archived)
                .map(|(id,item)| (item.view.created_at,id.clone())).collect();
            archives.sort_unstable();
            let excess = archives.len().saturating_sub(MAX_ARCHIVE);
            for (_,id) in archives.into_iter().take(excess) { saved.own.remove(&id); }
        }
        if self.store(saved).is_err() { self.finish("unknown"); return; }
        self.next_feed = [Instant::now(); 2];
        self.finish(if accepted { "accepted" } else { "unknown" });
    }

    fn append(&mut self, listing: &str, thread: &str, message: Chat) -> Result<bool, HostFail> {
        let mut saved = self.saved.clone();
        let (messages, notify) = if let Some(own) = saved.own.get_mut(listing) {
            if own.threads.len() >= MAX_THREADS && !own.threads.contains_key(thread) {
                return Ok(false);
            }
            (own.threads.entry(thread.to_owned()).or_default(), own.notifications)
        } else {
            let favorite = saved.favorites.get_mut(listing).filter(|item| item.view.author == thread)
                .ok_or_else(|| bad_params("reply"))?;
            (&mut favorite.messages, true)
        };
        if messages.iter().any(|existing| existing.id == message.id) { return Ok(false); }
        if messages.len() >= MAX_MESSAGES && !messages.is_empty() { messages.remove(0); }
        let incoming = message.incoming;
        messages.push(message);
        messages.sort_by_key(|message| message.created_at);
        self.store(saved)?;
        Ok(notify && incoming)
    }

    fn response(&mut self, job: Job, response: Response) -> Option<String> {
        match (job, response) {
            (Job::Feed { others,first }, Response::Feed { listings,next }) if self.selected_scope == others => {
                let index = usize::from(others);
                if let Some(feed) = self.feed.get_mut(index) {
                    if first { feed.clear(); }
                    if listings.len() <= PAGE_SIZE {
                        let remaining = MAX_FEED.saturating_sub(feed.len());
                        feed.extend(listings.into_iter().take(remaining));
                        self.page = next.filter(|offset| *offset == feed.len() && *offset < MAX_FEED)
                            .map(|offset| (others,offset));
                    }
                }
            }
            (Job::Edit { id,edit }, Response::Published { status,deletion,listing }) =>
                self.published(&id,edit,listing,status,deletion),
            (Job::Edit { id,edit:Edit::Publish }, Response::Error { code:ErrorCode::BadRequest }) => {
                let mut saved = self.saved.clone();
                saved.own.remove(&id);
                let state = if self.store(saved).is_ok() { "refused" } else { "unknown" };
                self.finish(state);
            }
            (Job::Reply { id,thread,message }, Response::Sent { status,id:message_id }) => {
                let stored = self.append(&id, &thread, Chat {
                    id:message_id,kind:message.kind,text:message.text,incoming:false,created_at:now(),delivery:Some(status),reviewed:false,unseen:false,
                }).is_ok();
                self.finish(if stored && status == Delivery::Accepted { "accepted" } else { "unknown" });
            }
            (Job::Inbox { id }, Response::Incoming { id:message_id, outer_id, sender, listing, created_at, message }) => {
                hash_bytes(&outer_id)?;
                if id != listing || hash_bytes(&sender).is_none() || hash_bytes(&message_id).is_none() {
                    self.pending_done.push_back(outer_id);
                    return None;
                }
                if self.saved.favorites.get(&listing).is_some_and(|item| item.view.author != sender) {
                    self.pending_done.push_back(outer_id);
                    return None;
                }
                let stored = self.append(&listing, &sender, Chat {
                    id:message_id,kind:message.kind,text:tag_room(&message.text),incoming:true,created_at,delivery:None,reviewed:false,unseen:true,
                });
                if let Ok(notify) = stored {
                    self.pending_done.push_back(outer_id);
                    if notify {
                        return Some(json!({"jsonrpc":"2.0","method":"paycore.event","params":{
                            "source":"board","event":{"listing":listing}
                        }}).to_string());
                    }
                }
            }
            (Job::Edit { .. } | Job::Reply { .. }, Response::Error { .. }) => self.finish("refused"),
            (Job::Edit { .. } | Job::Reply { .. }, _) => self.finish("unknown"),
            _ => {}
        }
        None
    }

    pub(super) fn poll(&mut self) -> Vec<String> {
        self.advance_connection();
        let result = match (&mut self.process, &self.in_flight) {
            (Process::Ready(link), Some(_)) => link.poll(),
            _ => None,
        };
        let event = match (result, self.in_flight.take()) {
            (Some(Ok(response)), Some(job)) => self.response(job,response),
            (Some(Err(_)), Some(job)) => {
                self.process = Process::Failed(Instant::now());
                if matches!(job, Job::Edit { .. } | Job::Reply { .. }) { self.finish("unknown"); }
                None
            }
            (None, job) => { self.in_flight = job; None }
            _ => None,
        };
        self.start_job();
        event.into_iter().collect()
    }
}

#[cfg(test)]
mod tests;
