//! 0.5.3 (N3, first version): group conversations of the owner's contacts.
//!
//! A group message goes to every member who is the owner's contact as an
//! ordinary message to that contact, its text marked: `grinsight-group 1 `
//! and a short JSON of the group (id, name, members) and of the message
//! (id, text). The wallet keeps and delivers it as any message; this window
//! gathers the marked messages of all conversations into groups and leaves
//! them out of the conversations with one contact. Only text: a group
//! carries no payment and no request for money. A message comes only from a
//! contact, as every message does.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher};

/// The mark at the start of a group message.
pub(crate) const MARK: &str = "grinsight-group 1 ";
/// Most members of a group, the owner included.
pub(crate) const MOST_MEMBERS: usize = 12;
const NAME_CHARS_MOST: usize = 40;
/// The most bytes of a message the wallet takes (`MAX_MESSAGE_LEN`).
const MOST_BYTES: usize = 2000;

/// One message of a group as it travels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wire {
    pub group: String,
    pub name: String,
    /// The members' message keys (hex), the sender's among them.
    pub members: Vec<String>,
    pub id: String,
    pub text: String,
    /// 0.5.3B: "" a message; "left" the sender left the group; "changed" the
    /// sender changed its name or its members (the message carries the new ones)
    pub kind: String,
}

/// 0.5.3B: the kinds of notice a group message can be.
pub(crate) const LEFT: &str = "left";
pub(crate) const CHANGED: &str = "changed";
/// The text a notice carries for wallets that read no kind.
const NOTICE_TEXT: &str = "·";

fn hex_id(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A new id of `bytes` bytes, in hex: different each time; not a secret.
pub(crate) fn new_id(bytes: usize) -> String {
    let mut out = String::with_capacity(bytes.saturating_mul(2));
    let state = std::collections::hash_map::RandomState::new();
    let mut round = 0u64;
    while out.len() < bytes.saturating_mul(2) {
        let mut hasher = state.build_hasher();
        hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        hasher.write_u64(round);
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
        round = round.wrapping_add(1);
    }
    out.truncate(bytes.saturating_mul(2));
    out
}

impl Wire {
    pub(crate) fn text(&self) -> Option<String> {
        let mut body = json!({ "g": self.group, "n": self.name, "m": self.members, "i": self.id, "t": self.text });
        if !self.kind.is_empty() { body.as_object_mut()?.insert("k".into(), json!(self.kind)); }
        Some(format!("{MARK}{}", serde_json::to_string(&body).ok()?))
    }

    /// A message's text as a group message, when it is one and well formed.
    pub(crate) fn read(text: &str) -> Option<Self> {
        let body = text.strip_prefix(MARK)?;
        let value: Value = serde_json::from_str(body).ok()?;
        let group = value.get("g")?.as_str()?.to_owned();
        let id = value.get("i")?.as_str()?.to_owned();
        let name: String = value.get("n")?.as_str()?.chars().take(NAME_CHARS_MOST).collect();
        let text = value.get("t")?.as_str()?.to_owned();
        let kind = value.get("k").and_then(Value::as_str).filter(|k| *k == LEFT || *k == CHANGED).unwrap_or_default().to_owned();
        let mut members: Vec<String> = value.get("m")?.as_array()?.iter().map(|m| m.as_str().map(str::to_owned)).collect::<Option<_>>()?;
        members.sort();
        members.dedup();
        let good = hex_id(&group, 32) && hex_id(&id, 32) && !text.trim().is_empty()
            && (2..=MOST_MEMBERS).contains(&members.len()) && members.iter().all(|m| hex_id(m, 64));
        good.then_some(Self { group, name, members, id, text, kind })
    }
}

/// Whether a message's text is of a group (it is then not shown in the
/// conversation with the one contact).
pub(crate) fn is_group(text: &str) -> bool {
    Wire::read(text).is_some()
}

/// One message of a group, as gathered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    /// The contact it came from; empty for the owner's own.
    pub from: String,
    pub at: u64,
    pub id: String,
    pub text: String,
    /// For the owner's own: the states of its copies, one per member.
    pub states: Vec<String>,
    /// "" a message, or the kind of notice ([`LEFT`], [`CHANGED`]).
    pub kind: String,
}

/// A group, as gathered from the conversations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Group {
    pub id: String,
    pub name: String,
    pub members: Vec<String>,
    pub said: Vec<Said>,
    /// 0.5.3B: the owner's newest word in it was leaving it
    pub left: bool,
    /// Only an explicit local edit can authorise new recipients. A peer
    /// offers a roster for review, even when inviting the owner back.
    proposal: Option<Wire>,
    retry: Option<(Wire, Vec<String>)>,
    /// Keys for which a leave notice is already in the local journal.
    told: BTreeSet<String>,
    /// A real conversation in which a local-only exit can be archived.
    history: String,
    /// A historical copy, even a local one, is never permission to send.
    unconfirmed: bool,
    arrivals: BTreeSet<String>,
}

/// The groups in the given conversations: (contact key, its messages).
#[cfg(test)]
pub(crate) fn gather(conversations: &[(String, Vec<super::Said>)]) -> Vec<Group> {
    gather_with_choices(conversations, &Value::Null)
}

fn gather_with_choices(conversations: &[(String, Vec<super::Said>)], choices: &Value) -> Vec<Group> {
    // what names a group and its members: the owner's newest message, or,
    // before the owner wrote, the first one that came; a later message of a
    // member does not change who is in it
    type NameSource = (bool, u64, bool); // outgoing, timestamp, explicit edit
    let mut groups: BTreeMap<String, (Group, Option<NameSource>)> = BTreeMap::new();
    // A normal text (including one sent before a delayed notice arrived)
    // cannot undo a departure. Only a deliberate local edit can do that.
    let mut departures: BTreeMap<(String, String), u64> = BTreeMap::new();
    let mut edited: BTreeMap<String, u64> = BTreeMap::new();
    let mut exits: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
    let mut offers: BTreeMap<String, Vec<(u64, String, Wire)>> = BTreeMap::new();
    for (contact, lines) in conversations {
        for (out, at, words, state) in lines {
            let Some(wire) = Wire::read(words) else { continue };
            // a contact speaks only for itself, and only in a group it is part of
            if !*out && !wire.members.iter().any(|m| m == contact) {
                continue;
            }
            let entry = groups.entry(wire.group.clone()).or_insert_with(|| (Group {
                id: wire.group.clone(), history: contact.clone(), ..Group::default()
            }, None));
            if *out && state != "archived" && wire.kind.is_empty() {
                if let Some(pending) = choices.get(&wire.group).and_then(|s| s.get("pending")) {
                    if pending["id"].as_str() == Some(wire.id.as_str()) {
                        entry.0.retry = saved_keys(&pending["remaining"]).map(|keys| (wire.clone(), keys));
                    }
                }
            }
            if state == "archived" && !(*out && wire.kind == LEFT) {
                // Existing imports predate the read-only book import guard.
                // Their transcript cannot choose the active group recipients.
                let from = if *out { String::new() } else { contact.clone() };
                // A stored copy must not shadow a live message with the same id.
                let id = format!("archive-{}", wire.id);
                if !entry.0.said.iter().any(|s| s.id == id && s.from == from) {
                    entry.0.said.push(Said { from, at: *at, id, text: wire.text,
                        states: vec![state.clone()], kind: String::new() });
                }
                continue;
            }
            if wire.kind == LEFT {
                if *out {
                    exits.entry(wire.group.clone()).or_default().push((*at, contact.clone()));
                } else {
                    let time = departures.entry((wire.group.clone(), contact.clone())).or_default();
                    *time = (*time).max(*at);
                }
            } else if wire.kind == CHANGED {
                if *out {
                    let time = edited.entry(wire.group.clone()).or_default();
                    *time = (*time).max(*at);
                } else if state != "archived" {
                    offers.entry(wire.group.clone()).or_default().push((*at, contact.clone(), wire.clone()));
                }
            }
            let names = state != "archived" && match entry.1 {
                None => true,
                // Local times have one-second resolution. An edit takes
                // priority over an ordinary copy in another conversation.
                Some((true, kept, edit)) => *out && (*at > kept || (*at == kept && !edit)),
                Some((false, kept, _)) => *out || *at < kept,
            };
            if names {
                entry.1 = Some((*out, *at, wire.kind == CHANGED));
                entry.0.name = wire.name.clone();
                entry.0.members = wire.members.clone();
            }
            let from = if *out { String::new() } else { contact.clone() };
            if let Some(kept) = entry.0.said.iter_mut().find(|s| s.id == wire.id && s.from == from) {
                if *out { kept.states.push(state.clone()); }
                continue;
            }
            entry.0.said.push(Said { from, at: *at, id: wire.id, text: wire.text, states: if *out { vec![state.clone()] } else { Vec::new() }, kind: wire.kind });
        }
    }
    if let Some(saved) = choices.as_object() {
        for id in saved.keys().filter(|id| hex_id(id, 32)) {
            groups.entry(id.clone()).or_insert_with(|| (Group { id: id.clone(), ..Group::default() }, None));
        }
    }
    let mut out: Vec<Group> = groups.into_values().map(|(mut group, _)| {
        group.said.sort_by_key(|s| s.at);
        let changed = edited.get(&group.id).copied();
        group.members.retain(|m| departures.get(&(group.id.clone(), m.clone()))
            .is_none_or(|at| changed.is_some_and(|edit| edit > *at)));
        let mut left = None;
        for (at, contact) in exits.remove(&group.id).unwrap_or_default() {
            if changed.is_none_or(|edit| at >= edit) {
                left = Some(at.max(left.unwrap_or(0)));
                group.told.insert(contact);
            }
        }
        group.left = left.is_some();
        let mut decision = left.or(changed);
        group.unconfirmed = true;
        if let Some(saved) = choices.get(&group.id) {
            if let (Some(name), Some(at), Some(left), Some(members), Some(told)) = (
                saved["name"].as_str(), saved["at"].as_u64(), saved["left"].as_bool(),
                saved_keys(&saved["members"]), saved_keys(&saved["told"]),
            ) {
                if !members.is_empty() {
                    group.members = members;
                    group.name = name.to_owned();
                    group.left = left;
                    group.told = told.into_iter().collect();
                    group.unconfirmed = false;
                    decision = Some(at);
                }
            }
        }
        group.proposal = offers.remove(&group.id).unwrap_or_default().into_iter()
            .filter(|(at, from, _)| decision.is_none_or(|d| *at > d) && group.members.contains(from))
            .max_by_key(|(at, _, _)| *at)
            .map(|(_, _, offer)| offer)
            .filter(|offer| group.left || offer.members != group.members || offer.name != group.name);
        group
    }).collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.said.last().map_or(0, |s| s.at)));
    out
}

fn saved_keys(value: &Value) -> Option<Vec<String>> {
    let keys = value.as_array()?;
    if keys.len() > MOST_MEMBERS { return None; }
    keys.iter().map(|v| v.as_str().filter(|key| hex_id(key, 64)).map(str::to_owned)).collect()
}

thread_local! {
    /// The open group, if any.
    static OPEN: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The groups as last gathered.
    static GROUPS: RefCell<Vec<Group>> = const { RefCell::new(Vec::new()) };
    /// Bind the checkboxes to the keys actually shown, never to fresh indexes.
    static PICKED: RefCell<Picks> = RefCell::new(Picks::default());
    static DISPLAYED: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

#[derive(Default)]
struct Picks {
    keys: Vec<(String, bool)>,
    before: Vec<String>,
    offer: Option<Wire>,
}

impl Picks {
    fn members(&self, contacts: &[ContactRec], group: Option<&Group>) -> Option<Vec<String>> {
        if self.before.as_slice() != group.map_or(&[][..], |g| g.members.as_slice())
            || self.offer.as_ref() != group.and_then(|g| g.proposal.as_ref()) {
            return None;
        }
        let available: BTreeSet<_> = contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty())
            .map(|c| c.key.as_str()).collect();
        if available.len() != self.keys.len() || self.keys.iter().any(|(k, _)| !available.contains(k.as_str())) {
            return None;
        }
        let mut members: Vec<_> = self.keys.iter().filter(|(_, on)| *on).map(|(key, _)| key.clone()).collect();
        if group.is_some_and(|g| g.unconfirmed) { return Some(members); }
        // Keep previously known non-contacts, but never add a new key from
        // a proposal or restore one that the proposal explicitly removed.
        members.extend(self.before.iter().filter(|m| !self.keys.iter().any(|(key, _)| key == *m)
            && self.offer.as_ref().is_none_or(|offer| offer.members.contains(*m))).cloned());
        Some(members)
    }
}

/// The messages of each conversation as last read, by contact, with what the
/// summary said then, so that a conversation is read again only when it changed.
fn preview(lines: &[super::Said]) -> Option<(u64, String)> {
    // The group reader already has these messages. Do not make extra calls
    // per contact or leak structured payment requests into conversation rows.
    lines.iter().rev().find_map(|(_, at, words, _)| {
        if is_group(words) || super::payment_request::read_answer(words).is_some() {
            return None;
        }
        let line = if super::payment_request::read_ask(words).is_some() {
            tr("Payment request", "Запрос платежа").to_owned()
        } else {
            foreign_line(words, 100).text
        };
        Some((*at, line))
    })
}

struct Cached {
    preview: Option<(u64, String)>,
    revision: Option<String>,
    lines: Vec<super::Said>,
    arrivals: Vec<(String, String)>,
}

/// What was read of the conversations of the wallet that is open.
struct Read {
    /// Which opening it is of: [`forget`] begins the next one.
    opening: u64,
    kept: BTreeMap<String, Cached>,
}

impl Read {
    const fn new() -> Self {
        Self { opening: 0, kept: BTreeMap::new() }
    }
}

/// Never held while the wallet is asked: [`forget`] takes it on the window's
/// thread when the wallet is locked, and must not wait for an answer.
static READ: std::sync::Mutex<Read> = std::sync::Mutex::new(Read::new());

/// The opening a background read belongs to; none once a panic spoilt the store.
pub(super) fn opening() -> Option<u64> {
    READ.lock().ok().map(|read| read.opening)
}

/// The wallet will not answer the next question either: it is busy, locked or gone.
fn no_more(error: &CallError) -> bool {
    match error {
        CallError::Timeout | CallError::Gone => true,
        CallError::Rpc { name, .. } => matches!(name.as_str(), "busy" | "locked"),
    }
}

/// In the background refresh: the conversations that changed read again,
/// and the groups gathered from all of them.
pub(super) fn gather_from(opening: Option<u64>, summaries: &mut [super::view::ConversationSummary], choices: &Value, call: &mut dyn FnMut(&str, Value) -> Result<Value, CallError>) -> Vec<Group> {
    gather_into(&READ, opening, summaries, choices, call)
}

fn gather_into(store: &std::sync::Mutex<Read>, opening: Option<u64>, summaries: &mut [super::view::ConversationSummary], choices: &Value, call: &mut dyn FnMut(&str, Value) -> Result<Value, CallError>) -> Vec<Group> {
    let mut changed = Vec::new();
    {
        let Ok(mut read) = store.lock() else { return Vec::new() };
        if opening != Some(read.opening) { return Vec::new(); }
        read.kept.retain(|key, _| summaries.iter().any(|s| s.key == *key));
        for summary in summaries {
            match read.kept.get(&summary.key).filter(|c| summary.revision.is_some() && c.revision == summary.revision) {
                Some(previous) => summary.preview = previous.preview.clone(),
                None => changed.push(summary),
            }
        }
    }
    let mut fresh = Vec::with_capacity(changed.len());
    for summary in changed {
        let response = match call("paycore.messages.list", json!({ "key": summary.key })) {
            Ok(response) => response,
            // What was not read stays as it was until the next refresh.
            Err(error) if no_more(&error) => break,
            Err(_) => continue,
        };
        let Some(list) = apart::MessageList::read(&response) else { continue };
        let arrivals = field(&response, "messages").as_array().into_iter().flatten().filter_map(|m| {
            if !m.get("group_arrival")?.as_bool()? || m.get("dir")?.as_str()? != "in" { return None; }
            let w = Wire::read(m.get("text")?.as_str()?)?;
            if !w.members.contains(&summary.key) { return None; }
            Some((w.group.clone(), format!("{}:{}:{}", w.group, summary.key, w.id)))
        }).collect();
        summary.preview = preview(&list.lines);
        let lines: Vec<super::Said> = list.lines.into_iter().filter(|(_, _, words, _)| is_group(words)).collect();
        fresh.push((summary.key.clone(), Cached { preview: summary.preview.clone(), revision: summary.revision.clone(), lines, arrivals }));
    }
    let Ok(mut read) = store.lock() else { return Vec::new() };
    // The wallet was locked meanwhile: the next one must not find these.
    if opening != Some(read.opening) { return Vec::new(); }
    read.kept.extend(fresh);
    let all: Vec<_> = read.kept.iter().map(|(key, cached)| (key.clone(), cached.lines.clone())).collect();
    let mut groups = gather_with_choices(&all, choices);
    let mut by_id: BTreeMap<_, _> = groups.iter_mut().map(|g| (&g.id, &mut g.arrivals)).collect();
    for (id, token) in read.kept.values().flat_map(|c| &c.arrivals) {
        if let Some(arrivals) = by_id.get_mut(id) { arrivals.insert(token.clone()); }
    }
    groups
}

fn forget_read(store: &std::sync::Mutex<Read>) {
    if let Ok(mut read) = store.lock() {
        read.opening = read.opening.wrapping_add(1);
        read.kept.clear();
    }
}

/// A newly opened wallet starts with nothing read.
pub(super) fn forget(app: &App) {
    forget_read(&READ);
    OPEN.with(|o| o.borrow_mut().take());
    GROUPS.with(|g| g.borrow_mut().clear());
    PICKED.with(|p| *p.borrow_mut() = Picks::default());
    DISPLAYED.with_borrow_mut(BTreeSet::clear);
    let w = app.global::<crate::ui::Groups>();
    w.set_view(0);
    w.set_busy(false);
    w.set_review(false);
    w.set_retry_exit(false);
    w.set_retry_text(false);
    w.set_picked(0);
    w.set_unread(0);
    w.set_list(model(Vec::new()));
    w.set_previews(Default::default());
    w.set_picks(model(Vec::new()));
    w.set_lines(model(Vec::new()));
    w.set_title(SharedString::new());
    w.set_draft(SharedString::new());
    w.set_edit_name(SharedString::new());
    w.set_members(SharedString::new());
    w.set_unknown(model(Vec::new()));
    w.set_error(SharedString::new());
    w.set_note(SharedString::new());
}

fn name_of(key: &str, contacts: &[ContactRec]) -> String {
    contacts.iter().find(|c| c.key == key).map(|c| c.shown.clone())
        .unwrap_or_else(|| format!("{}…", key.chars().take(10).collect::<String>()))
}

fn own_key(app: &App) -> Option<String> {
    crate::contact_card::nostr_public_key(&app.get_phrase()).map(|(_, key)| hex(&key))
}

fn recipients(group: &Group, own: &str, contacts: &[ContactRec], leaving: bool) -> Vec<String> {
    if group.unconfirmed { return Vec::new(); }
    group.members.iter().filter(|m| *m != own && !(leaving && group.told.contains(*m)))
        .filter(|m| contacts.iter().any(|c| c.key == **m && !c.glaux && !c.npub.is_empty()))
        .cloned().collect()
}

fn visible(group: &mut Group, own: &str, contacts: &[ContactRec]) -> bool {
    if !group.members.iter().any(|key| key == own) { group.unconfirmed = true; }
    if group.history.is_empty() {
        group.history = group.members.iter().find(|k| contacts.iter().any(|c| &c.key == *k)).cloned().unwrap_or_default();
    }
    if group.proposal.as_ref().is_some_and(|p| !p.members.iter().any(|m| m == own)) {
        group.proposal = None;
    }
    !group.left || group.proposal.is_some() || !recipients(group, own, contacts, true).is_empty()
}

/// Shows the groups, and the open one, in the window.
pub(super) fn show(app: &App, groups: Vec<Group>) {
    let contacts = with(|f| f.contacts.clone());
    let own = own_key(app).unwrap_or_default();
    let mut groups = groups;
    groups.retain_mut(|g| visible(g, &own, &contacts));
    DISPLAYED.with_borrow_mut(|seen| {
        let present: BTreeSet<_> = groups.iter().flat_map(|g| g.arrivals.iter()).collect();
        seen.retain(|token| present.contains(token));
        for g in &mut groups { g.arrivals.retain(|token| !seen.contains(token)); }
    });
    let now = unix_now();
    let rows: Vec<crate::ui::GroupRow> = groups.iter().map(|g| {
        let others: Vec<String> = g.members.iter().filter(|m| **m != own).map(|m| name_of(m, &contacts)).collect();
        crate::ui::GroupRow {
            unread: i32::try_from(g.arrivals.len()).unwrap_or(i32::MAX),
            name: if g.name.trim().is_empty() { others.join(", ").into() } else { foreign_line(&g.name, NAME_CHARS).text.into() },
            members: others.join(", ").into(),
            when: g.said.last().map(|s| when(s.at, now)).unwrap_or_default().into(),
        }
    }).collect();
    let window = app.global::<crate::ui::Groups>();
    window.set_unread(rows.iter().map(|r| r.unread).fold(0, i32::saturating_add));
    let open = OPEN.with(|o| o.borrow().clone());
    for (group, row) in groups.iter().zip(&rows) {
        let reading = window.get_open() && window.get_view() == 2 && open.as_ref() == Some(&group.id)
            && crate::mobile_visibility::reading_window(app.window()) && !app.get_private_screen();
        super::notices::grouped::group(app, &group.id, &row.name, group.arrivals.len(), reading);
    }
    window.set_previews(model(groups.iter().map(|g| {
        g.said.last().map(|line| foreign_line(&line.text, 100).text.into()).unwrap_or_default()
    }).collect()));
    window.set_list(model(rows));
    if let Some(group) = open.as_ref().and_then(|id| groups.iter().find(|g| &g.id == id)) {
        show_group(app, group, &contacts, &own);
    } else if open.is_some() && !window.get_busy() {
        OPEN.with(|o| o.borrow_mut().take());
        window.set_view(0);
        window.set_draft(SharedString::new());
    }
    GROUPS.with(|g| *g.borrow_mut() = groups);
}

// A group can suggest public keys, never authorise direct messages. Only
// offer members of the current roster, and recheck the full key on click.
fn unknown_members(group: &Group, contacts: &[ContactRec], own: &str) -> Vec<SharedString> {
    if group.left || group.proposal.is_some() || !group.members.iter().any(|m| m == own) {
        return Vec::new();
    }
    group.members.iter().filter(|m| *m != own && !contacts.iter().any(|c| c.key == **m))
        .filter_map(|m| hex32(m))
        .map(|key| fly_safe_display::npub_of_key(&key).into())
        .collect()
}

fn delivery_state(states: &[String]) -> String {
    let expired = states.iter().filter(|s| s.as_str() == "expired").count();
    let waiting = states.iter().filter(|s| !matches!(s.as_str(), "relay_accepted" | "expired")).count();
    let total = states.len().to_string();
    let mut parts = Vec::new();
    if expired != 0 {
        parts.push(fill(tr("expired: {} of {}", "срок истёк: {} из {}"), &[&expired.to_string(), &total]));
    }
    if waiting != 0 {
        parts.push(fill(tr("waiting to be delivered: {} of {}", "ждёт доставки: {} из {}"), &[&waiting.to_string(), &total]));
    }
    if parts.is_empty() { tr("sent", "отправлено").to_string() } else { parts.join(" · ") }
}

fn show_group(app: &App, group: &Group, contacts: &[ContactRec], own: &str) {
    let now = unix_now();
    let window = app.global::<crate::ui::Groups>();
    window.set_title(if group.name.trim().is_empty() { tr("Group", "Группа").into() } else { foreign_line(&group.name, NAME_CHARS).text.into() });
    let others: Vec<&String> = group.members.iter().filter(|m| *m != own).collect();
    let missing: Vec<String> = others.iter().filter(|m| !contacts.iter().any(|c| c.key == ***m)).map(|m| name_of(m, contacts)).collect();
    window.set_members(others.iter().map(|m| name_of(m, contacts)).collect::<Vec<_>>().join(", ").into());
    window.set_unknown(model(unknown_members(group, contacts, own)));
    window.set_retry_text(group.retry.as_ref().is_some_and(|(w, remaining)|
        w.members == group.members && w.name == group.name && !remaining.is_empty()
        && recipients(group, own, contacts, false).iter().any(|m| remaining.contains(m))));
    window.set_retry_exit(group.left && group.proposal.is_none());
    window.set_review(group.unconfirmed || group.proposal.is_some());
    window.set_note(if let Some(offer) = &group.proposal {
        let names = offer.members.iter().filter(|m| *m != own).map(|m| name_of(m, contacts)).collect::<Vec<_>>().join(", ");
        fill(tr("Proposed members: {}. Review and save your recipients before writing.",
            "Предложенный состав: {}. Проверьте и сохраните получателей перед отправкой."), &[&names]).into()
    } else if group.unconfirmed {
        tr("Choose and save the recipients before writing.", "Перед отправкой выберите и сохраните получателей.").into()
    } else if group.left {
        tr("Some members still need the exit notice. Retry to finish leaving.",
            "О выходе сообщено не всем. Повторите попытку, чтобы завершить выход.").into()
    } else if missing.is_empty() { SharedString::new() } else {
        fill(tr("Not in your contacts, so they do not get your messages: {}", "Не в ваших контактах, поэтому не получают ваших сообщений: {}"), &[&missing.join(", ")]).into()
    });
    let lines: Vec<crate::ui::GroupLine> = group.said.iter().map(|s| {
        let id = format!("{}:{}:{}", group.id, s.from, s.id);
        let token = if group.arrivals.contains(&id) { id.into() } else { SharedString::new() };
        // 0.5.3B: a notice is said by the wallet in its own words, not by its text
        if !s.kind.is_empty() {
            let who = if s.from.is_empty() { tr("You", "Вы").to_string() } else { name_of(&s.from, contacts) };
            let words = if s.kind == LEFT { fill(tr("{} left the group", "{} покидает группу"), &[&who]) }
                else { fill(tr("{} changed the name or the members of the group", "{} меняет название или участников группы"), &[&who]) };
            return crate::ui::GroupLine { token, mine: s.from.is_empty(), notice: true, from: SharedString::new(), text: words.into(), when: chat_time(s.at, now).into(), state: SharedString::new() };
        }
        let shown = foreign_text(&s.text, MESSAGE_CHARS);
        let state = if s.states.first().is_some_and(|state| state == "archived") {
            tr("from the archive", "из архива").to_string()
        } else if s.from.is_empty() {
            delivery_state(&s.states)
        } else { String::new() };
        crate::ui::GroupLine {
            token,
            mine: s.from.is_empty(),
            notice: false,
            from: if s.from.is_empty() { SharedString::new() } else { name_of(&s.from, contacts).into() },
            text: shown.text.into(),
            when: chat_time(s.at, now).into(),
            state: state.into(),
        }
    }).collect();
    window.set_lines(model(lines));
}

enum Post<'a> {
    First(&'a str),
    Draft(&'a str),
    Edit,
    Leave,
}

/// Check the actual UTF-8 envelope, including the member keys and JSON escaping.
fn encoded_message(wire: &Wire) -> Option<String> {
    wire.text().filter(|words| words.len() <= MOST_BYTES)
}

/// A group exists once the wallet has accepted at least one copy. A refresh
/// may already have found that copy while the remaining calls were in flight.
fn accept_first(group: Group, accepted: usize) -> Option<Group> {
    if accepted == 0 {
        OPEN.with(|o| o.borrow_mut().take());
        return None;
    }
    GROUPS.with(|groups| {
        let mut groups = groups.borrow_mut();
        if let Some(found) = groups.iter().find(|g| g.id == group.id) {
            return Some(found.clone());
        }
        groups.insert(0, group.clone());
        Some(group)
    })
}

fn clear_submitted_draft(submitted: Option<&str>, current: &str, failed: usize) -> bool {
    failed == 0 && submitted == Some(current)
}

/// Send a message or notice to the owner's contacts and run `done` on full success.
fn send_kind(app: &App, group: &Group, post: Post<'_>, done: impl FnOnce(&App) + Send + 'static) {
    let Some(client) = client() else { return };
    let first = matches!(post, Post::First(_));
    let (kind, text, draft) = match post {
        Post::First(text) => ("", text, None),
        Post::Draft(text) => ("", text.trim(), Some(text.to_owned())),
        Post::Edit => (CHANGED, NOTICE_TEXT, None),
        Post::Leave => (LEFT, NOTICE_TEXT, None),
    };
    if kind.is_empty() && (group.unconfirmed || group.left || group.proposal.is_some()) { return; }
    let Some(own) = own_key(app) else { return };
    let contacts = with(|f| f.contacts.clone());
    let mut to = recipients(group, &own, &contacts, kind == LEFT);
    // The local journal is authoritative after a lost RPC answer or restart.
    // A changed draft is a new message. Never extend the original recipient list.
    let retry = group.retry.as_ref().filter(|(w, _)| draft.is_some() &&
        w.text == text && w.members == group.members && w.name == group.name);
    if let Some((_, remaining)) = retry { to.retain(|key| remaining.contains(key)); }
    if to.is_empty() && kind != LEFT {
        return app.global::<crate::ui::Groups>().set_error(tr("No member of the group is your contact", "Ни один участник группы не у вас в контактах").into());
    }
    let text = text.to_owned();
    // If no peer can be told, persist a local notice in an existing encrypted
    // conversation. An archived entry has no envelope and is never sent.
    let archive = to.is_empty().then(|| group.history.clone());
    let mut members = group.members.clone();
    if archive.is_some() && (group.unconfirmed || members.len() < 2) {
        members = vec![own, group.history.clone()];
    }
    let wire = retry.map(|(wire, _)| wire.clone()).unwrap_or_else(||
        Wire { group: group.id.clone(), name: group.name.clone(), members, id: new_id(16), text, kind: kind.to_owned() });
    let window = app.global::<crate::ui::Groups>();
    let Some(words) = encoded_message(&wire) else {
        return window.set_error(tr("The message is too long for a group: shorten it", "Сообщение слишком длинное для группы: сократите его").into());
    };
    // Keep the creation form, name, picks and first text until a copy is accepted.
    let creating = first.then(|| group.clone());
    if first { OPEN.with(|o| *o.borrow_mut() = Some(group.id.clone())); }
    window.set_busy(true);
    window.set_error(SharedString::new());
    let id = group.id.clone();
    let original = to.clone();
    spawn(app, move || {
        if let Some(key) = archive {
            let saved = client.call("paycore.messages.archive", json!({ "key": key, "local_exit": true, "items": [
                { "dir": "out", "id": new_id(32), "at": unix_now(), "text": words }
            ] }), QUICK).is_ok_and(|reply| field(&reply, "added").as_u64() == Some(1));
            return (usize::from(!saved), 0, Vec::new());
        }
        let mut sent = Vec::new();
        let targets = if kind.is_empty() { to.clone() } else { Vec::new() };
        for key in &to {
            if client.call("paycore.messages.send", json!({ "key": key, "text": words, "group_choice": first || !kind.is_empty(), "group_targets": targets }), QUICK).is_ok() {
                sent.push(key.clone());
            }
        }
        (to.len().saturating_sub(sent.len()), to.len(), sent)
    }, move |app, (failed, all, sent)| {
        let window = app.global::<crate::ui::Groups>();
        window.set_busy(false);
        if !OPEN.with(|o| o.borrow().as_ref() == Some(&id)) {
            super::refresh(app);
            return;
        }
        if let Some(group) = creating {
            if let Some(accepted) = accept_first(group, sent.len()) {
                show_group(app, &accepted, &with(|f| f.contacts.clone()), &own_key(app).unwrap_or_default());
                window.set_view(2);
            }
        }
        // Before the next refresh, don't retry an exit to someone already
        // told or let a quick send go to the roster before an edit.
        if !sent.is_empty() && !wire.kind.is_empty() {
            let updated = GROUPS.with(|groups| {
                let mut groups = groups.borrow_mut();
                let g = groups.iter_mut().find(|g| g.id == id)?;
                g.proposal = None;
                g.unconfirmed = false;
                g.left = wire.kind == LEFT;
                if g.left {
                    g.told.extend(sent.iter().cloned());
                } else {
                    g.told.clear();
                    g.members = wire.members.clone();
                    g.name = wire.name.clone();
                }
                Some(g.clone())
            });
            if let Some(g) = updated {
                show_group(app, &g, &with(|f| f.contacts.clone()), &own_key(app).unwrap_or_default());
            }
        }
        if wire.kind.is_empty() {
            // Cover the interval before refresh, including a lost RPC reply.
            // Reusing the ID lets the wallet recognise an already queued copy.
            let missing: Vec<_> = original.into_iter().filter(|k| !sent.contains(k)).collect();
            GROUPS.with(|groups| {
                if let Some(g) = groups.borrow_mut().iter_mut().find(|g| g.id == id) {
                    let mut saved = wire.clone();
                    saved.members.sort();
                    g.retry = (!missing.is_empty()).then_some((saved, missing));
                }
            });
            window.set_retry_text(failed > 0);
        }
        if clear_submitted_draft(draft.as_deref(), window.get_draft().as_str(), failed) {
            window.set_draft(SharedString::new());
        }
        if failed == 0 {
            done(app);
        } else if all == 0 {
            window.set_error(tr("Could not save the exit in this wallet", "Не удалось сохранить выход в кошельке").into());
        } else {
            window.set_error(fill(tr("Not sent to {} of {} members", "Не отправлено {} из {} участников"), &[&failed.to_string(), &all.to_string()]).into());
        }
        super::refresh(app);
    });
}

pub(super) fn open_notice(app: &App, key: &str) {
    let ui = app.global::<crate::ui::Groups>();
    if !ui.get_draft().is_empty() || ui.get_busy() { return; }
    let at = GROUPS.with_borrow(|list| list.iter().position(|group| group.id == key));
    if let Some(at) = at.and_then(|i| i32::try_from(i).ok()) {
        ui.set_open(true);
        ui.invoke_open_group(at);
    }
}

pub(super) fn wire(app: &App) {
    let window = app.global::<crate::ui::Groups>();
    let weak = app.as_weak();
    window.on_displayed(move |index, token| {
        use slint::Model;
        let Some(app) = weak.upgrade() else { return };
        let window = app.global::<crate::ui::Groups>();
        if app.get_private_screen() || !crate::mobile_visibility::reading_window(app.window())
            || !window.get_open() || window.get_view() != 2
            || !matches!(app.get_sheet(), 0 | 14) || token.is_empty() { return; }
        let Ok(index) = usize::try_from(index) else { return };
        let lines = window.get_lines();
        let Some(mut line) = lines.row_data(index).filter(|line| line.token == token) else { return };
        let Some(id) = OPEN.with_borrow(Clone::clone) else { return };
        let Some(group_index) = GROUPS.with_borrow_mut(|groups| {
            let (i, group) = groups.iter_mut().enumerate().find(|(_, g)| g.id == id)?;
            group.arrivals.remove(token.as_str()).then_some(i)
        }) else { return };
        DISPLAYED.with_borrow_mut(|seen| seen.insert(token.to_string()));
        line.token = SharedString::new();
        lines.set_row_data(index, line);
        let rows = window.get_list();
        if let Some(mut row) = rows.row_data(group_index) {
            row.unread = row.unread.saturating_sub(1).max(0);
            rows.set_row_data(group_index, row);
        }
        window.set_unread(window.get_unread().saturating_sub(1).max(0));
    });
    let weak = app.as_weak();
    window.on_add_member(move |npub| {
        let Some(app) = weak.upgrade() else { return };
        let w = app.global::<crate::ui::Groups>();
        if !matches!(app.get_page(), 1 | 4 | 5) || !matches!(app.get_sheet(), 0 | 14)
            || app.get_sheet_busy() || !w.get_open() || w.get_view() != 4 || w.get_busy() { return; }
        let Some(own) = own_key(&app) else { return };
        let Some(id) = OPEN.with(|o| o.borrow().clone()) else { return };
        let allowed = GROUPS.with_borrow(|groups| groups.iter().find(|g| g.id == id)
            .is_some_and(|g| with(|f| unknown_members(g, &f.contacts, &own).contains(&npub))));
        if !allowed { return; }
        super::card_ui::reset(&app);
        app.set_sheet_error(SharedString::new());
        app.set_sheet(6);
        app.invoke_contact_paste_card(npub);
    });
    let weak = app.as_weak();
    window.on_open_group(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let Some(group) = GROUPS.with(|g| g.borrow().get(index).cloned()) else { return };
        app.global::<crate::ui::Groups>().set_draft(SharedString::new());
        OPEN.with(|o| *o.borrow_mut() = Some(group.id.clone()));
        let contacts = with(|f| f.contacts.clone());
        let own = own_key(&app).unwrap_or_default();
        show_group(&app, &group, &contacts, &own);
        let window = app.global::<crate::ui::Groups>();
        window.set_error(SharedString::new());
        window.set_view(2);
    });
    let weak = app.as_weak();
    window.on_back(move || {
        let Some(app) = weak.upgrade() else { return };
        OPEN.with(|o| o.borrow_mut().take());
        let groups = app.global::<crate::ui::Groups>();
        groups.set_draft(SharedString::new());
        groups.set_view(0);
        if !groups.get_open() { super::address_book::return_to_book(&app); }
    });
    let weak = app.as_weak();
    window.on_retry_message(move || {
        let Some(app) = weak.upgrade() else { return };
        let window = app.global::<crate::ui::Groups>();
        if window.get_busy() { return; }
        let Some(group) = OPEN.with(|o| o.borrow().clone()).and_then(|id|
            GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        if let Some((wire, _)) = &group.retry {
            if wire.members == group.members && wire.name == group.name {
                send_kind(&app, &group, Post::Draft(&wire.text), |_| {});
            }
        }
    });
    let weak = app.as_weak();
    window.on_send(move |text| {
        let Some(app) = weak.upgrade() else { return };
        if text.trim().is_empty() || app.global::<crate::ui::Groups>().get_busy() { return; }
        let open = OPEN.with(|o| o.borrow().clone());
        let Some(group) = open.and_then(|id| GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        send_kind(&app, &group, Post::Draft(text.as_str()), |_| {});
    });
    let weak = app.as_weak();
    window.on_start_new(move || {
        let Some(app) = weak.upgrade() else { return };
        let contacts = with(|f| f.contacts.clone());
        let usable = contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty());
        let rows: Vec<crate::ui::PickRow> = usable.clone()
            .map(|c| crate::ui::PickRow { name: c.shown.clone().into(), picked: false }).collect();
        PICKED.with(|p| *p.borrow_mut() = Picks {
            keys: usable.map(|c| (c.key.clone(), false)).collect(), ..Picks::default()
        });
        let window = app.global::<crate::ui::Groups>();
        window.set_draft(SharedString::new());
        window.set_picks(model(rows));
        window.set_picked(0);
        window.set_error(SharedString::new());
        window.set_view(1);
    });
    let weak = app.as_weak();
    window.on_pick(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let picked = PICKED.with(|p| {
            let mut p = p.borrow_mut();
            if let Some((_, slot)) = p.keys.get_mut(index) { *slot = !*slot; }
            p.keys.iter().filter(|(_, on)| *on).count()
        });
        app.global::<crate::ui::Groups>().set_picked(i32::try_from(picked).unwrap_or(0));
    });
    // 0.5.3B: the members and the name changed: the contacts ticked, the
    // members who are not contacts kept, the owner always in
    let weak = app.as_weak();
    window.on_edit(move || {
        let Some(app) = weak.upgrade() else { return };
        let open = OPEN.with(|o| o.borrow().clone());
        let Some(group) = open.and_then(|id| GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        let contacts = with(|f| f.contacts.clone());
        let usable: Vec<&ContactRec> = contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty()).collect();
        // Proposed additions stay unticked until the owner selects them.
        let picked: Vec<bool> = usable.iter().map(|c| !group.unconfirmed && group.members.contains(&c.key)
            && group.proposal.as_ref().is_none_or(|offer| offer.members.contains(&c.key))).collect();
        let rows: Vec<crate::ui::PickRow> = usable.iter().zip(&picked)
            .map(|(c, on)| crate::ui::PickRow { name: c.shown.clone().into(), picked: *on }).collect();
        let count = picked.iter().filter(|on| **on).count();
        PICKED.with(|p| *p.borrow_mut() = Picks {
            keys: usable.iter().zip(picked).map(|(contact, on)| (contact.key.clone(), on)).collect(),
            before: group.members.clone(),
            offer: group.proposal.clone(),
        });
        let window = app.global::<crate::ui::Groups>();
        window.set_picks(model(rows));
        window.set_picked(i32::try_from(count).unwrap_or(0));
        let name = group.proposal.as_ref().map_or(&group.name, |offer| &offer.name);
        window.set_edit_name(foreign_line(name, NAME_CHARS_MOST).text.into());
        window.set_error(SharedString::new());
        window.set_view(3);
    });
    let weak = app.as_weak();
    window.on_save_edit(move |name| {
        let Some(app) = weak.upgrade() else { return };
        let window = app.global::<crate::ui::Groups>();
        if window.get_busy() { return; }
        let open = OPEN.with(|o| o.borrow().clone());
        let Some(group) = open.and_then(|id| GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        let Some(own) = own_key(&app) else { return };
        let Some(mut members) = with(|f| PICKED.with(|p| p.borrow().members(&f.contacts, Some(&group)))) else {
            return window.set_error(tr("Contacts changed. Open the list again.", "Контакты изменились. Откройте список заново.").into());
        };
        members.push(own);
        members.sort();
        members.dedup();
        if members.len() < 2 { return; }
        if members.len() > MOST_MEMBERS {
            return window.set_error(fill(tr("A group holds at most {} people", "В группе не больше {} человек"), &[&MOST_MEMBERS.to_string()]).into());
        }
        let name: String = name.trim().chars().take(NAME_CHARS_MOST).collect();
        let changed = Group { name, members, unconfirmed: false, ..group };
        send_kind(&app, &changed, Post::Edit, |app| { app.global::<crate::ui::Groups>().set_view(2); });
    });
    let weak = app.as_weak();
    window.on_leave(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<crate::ui::Groups>().get_busy() { return; }
        let open = OPEN.with(|o| o.borrow().clone());
        let Some(group) = open.and_then(|id| GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        let id = group.id.clone();
        send_kind(&app, &group, Post::Leave, move |app| {
            OPEN.with(|o| o.borrow_mut().take());
            GROUPS.with(|g| g.borrow_mut().retain(|g| g.id != id));
            app.global::<crate::ui::Groups>().set_draft(SharedString::new());
            app.global::<crate::ui::Groups>().set_view(0);
        });
    });
    let weak = app.as_weak();
    window.on_create(move |name, text| {
        let Some(app) = weak.upgrade() else { return };
        let window = app.global::<crate::ui::Groups>();
        let text = text.trim().to_string();
        let Some(own) = own_key(&app) else {
            return window.set_error(tr("Create a message key first", "Сначала создайте ключ сообщений").into());
        };
        if window.get_busy() { return; }
        let Some(mut members) = with(|f| PICKED.with(|p| p.borrow().members(&f.contacts, None))) else {
            return window.set_error(tr("Contacts changed. Open the list again.", "Контакты изменились. Откройте список заново.").into());
        };
        members.push(own);
        members.sort();
        members.dedup();
        if members.len() < 3 {
            return window.set_error(tr("Pick at least two contacts", "Выберите хотя бы два контакта").into());
        }
        if members.len() > MOST_MEMBERS {
            return window.set_error(fill(tr("A group holds at most {} people", "В группе не больше {} человек"), &[&MOST_MEMBERS.to_string()]).into());
        }
        if text.is_empty() {
            return window.set_error(tr("Write the first message", "Напишите первое сообщение").into());
        }
        let name: String = name.trim().chars().take(NAME_CHARS_MOST).collect();
        let group = Group { id: new_id(16), name, members, ..Group::default() };
        send_kind(&app, &group, Post::First(&text), |_| {});
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    #[test]
    fn exchange_only_offers_unknown_current_members_and_never_adds_a_recipient() {
        let mut g = Group { members: vec![key(1), key(2), key(3)], ..Default::default() };
        let contacts = [contact(2)];
        let own = key(1);
        let keys = unknown_members(&g, &contacts, &own);
        assert_eq!(keys.len(), 1);
        assert_eq!(crate::contact_card::nostr_public_key(&keys[0]).map(|(_, k)| k), Some([3; 32]));
        assert_eq!(recipients(&g, &own, &contacts, false), vec![key(2)]);
        assert!(unknown_members(&g, &[contact(2), contact(3)], &own).is_empty());
        assert!(unknown_members(&g, &contacts, &key(9)).is_empty());
        g.left = true;
        assert!(unknown_members(&g, &contacts, &own).is_empty());
        g.left = false;
        g.proposal = Wire::read(&line(false, 20, CHANGED, &[1, 2, 4]).2);
        assert!(unknown_members(&g, &contacts, &own).is_empty());
    }

    #[test]
    fn the_first_message_must_fit_with_the_full_group_envelope() -> Result<(), &'static str> {
        let mut wire = Wire {
            group: "ab".repeat(16), id: new_id(16), name: "Друзья".into(), kind: String::new(),
            members: vec![key(1), key(2), key(3)], text: "я".repeat(900),
        };
        assert!(wire.text.len() < MOST_BYTES && encoded_message(&wire).is_none());
        wire.text.clear();
        let overhead = wire.text().ok_or("invalid envelope")?.len();
        wire.text = "a".repeat(MOST_BYTES.checked_sub(overhead).ok_or("envelope too large")?);
        assert_eq!(encoded_message(&wire).map(|w| w.len()), Some(MOST_BYTES));
        wire.text.push('я');
        assert!(encoded_message(&wire).is_none());
        Ok(())
    }

    #[test]
    fn a_failed_first_send_leaves_no_group_and_refresh_cannot_duplicate_it() {
        let group = Group { id: new_id(16), members: vec![key(1), key(2), key(3)], ..Default::default() };
        OPEN.with(|o| *o.borrow_mut() = Some(group.id.clone()));
        assert!(accept_first(group.clone(), 0).is_none());
        OPEN.with(|o| assert!(o.borrow().is_none()));
        GROUPS.with(|groups| assert!(groups.borrow().is_empty()));
        OPEN.with(|o| *o.borrow_mut() = Some(group.id.clone()));
        assert_eq!(accept_first(group.clone(), 1), Some(group.clone()));
        assert_eq!(accept_first(group.clone(), 2), Some(group));
        GROUPS.with(|groups| assert_eq!(groups.take().len(), 1));
        OPEN.with(|o| o.take());
    }

    #[test]
    fn only_an_unchanged_fully_delivered_draft_is_cleared() {
        let submitted = Some(" сообщение ");
        assert!(clear_submitted_draft(submitted, " сообщение ", 0));
        assert!(!clear_submitted_draft(submitted, " сообщение ", 1));
        assert!(!clear_submitted_draft(submitted, "следующее", 0));
        assert!(!clear_submitted_draft(None, "черновик при изменении состава", 0));
    }

    fn contact(n: u8) -> ContactRec {
        ContactRec {
            key: key(n), npub: "contact".into(), shown: n.to_string(), raw_name: n.to_string(),
            glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false, phrase: Default::default(),
        }
    }

    fn line(out: bool, at: u64, kind: &str, members: &[u8]) -> (bool, u64, String, String) {
        let wire = Wire {
            group: "ab".repeat(16), id: new_id(16), name: "Friends".into(), kind: kind.into(),
            members: members.iter().copied().map(key).collect(), text: "hi".into(),
        };
        (out, at, wire.text().unwrap_or_default(), if out { "waiting" } else { "received" }.into())
    }

    #[test]
    fn old_book_copies_are_history_and_keep_their_direction() {
        let mut archived = line(true, 20, CHANGED, &[1, 2, 3]);
        archived.3 = "archived".into();
        let groups = gather(&[(key(2), vec![archived.clone(), line(true, 10, "", &[1, 2])]), (key(3), vec![archived])]);
        assert_eq!(groups[0].members, vec![key(1), key(2)]);
        assert_eq!(groups[0].said.len(), 2);
        let item = &groups[0].said[1];
        assert!(item.from.is_empty() && item.kind.is_empty());
        assert_eq!(item.states, ["archived"]);
    }

    #[test]
    fn a_changed_roster_requires_review_and_only_the_local_choice_counts() {
        let first = line(true, 10, "", &[1, 2, 3]);
        let offer = line(false, 20, CHANGED, &[1, 2, 4]);
        let groups = gather(&[(key(2), vec![first.clone(), offer.clone()])]);
        assert_eq!(groups[0].members, vec![key(1), key(2), key(3)]);
        assert_eq!(groups[0].proposal.as_ref().map(|w| w.members.clone()), Some(vec![key(1), key(2), key(4)]));
        let confirm = line(true, 30, CHANGED, &[1, 2]);
        let groups = gather(&[(key(2), vec![first, offer, confirm]), (key(3), vec![line(true, 30, "", &[1, 2, 3])])]);
        assert!(groups[0].proposal.is_none());
        assert_eq!(groups[0].members, vec![key(1), key(2)]);
    }

    #[test]
    fn erased_edit_copy_never_restores_a_removed_recipient() {
        let history = [(key(3), vec![line(true, 1, "", &[1, 2, 3])])];
        let peers = [contact(2), contact(3)];
        let legacy = gather(&history).remove(0);
        assert!(legacy.unconfirmed);
        assert!(recipients(&legacy, &key(1), &peers, false).is_empty());
        let choices = json!({("ab".repeat(16)): {
            "members":[key(1), key(2)], "name":"Friends", "at":2, "left":false, "told":[]
        }});
        for history in [history.as_slice(), &[][..]] {
            let g = gather_with_choices(history, &choices).remove(0);
            assert_eq!(recipients(&g, &key(1), &peers, false), vec![key(2)]);
        }
    }

    #[test]
    fn only_a_visible_matching_group_row_is_acknowledged() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::Model;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let app = App::new()?;
        app.set_page(1);
        app.set_phrase(fly_safe_display::npub_of_key(&[1; 32]).into());
        app.show()?;
        wire(&app);
        let ui = app.global::<crate::ui::Groups>();
        let mut g = gather(&[(key(2), vec![line(false, 1, "", &[1, 2]), line(false, 2, "", &[1, 2])])]).remove(0);
        g.arrivals = g.said.iter().map(|s| format!("{}:{}:{}", g.id, s.from, s.id)).collect();
        show(&app, vec![g.clone()]);
        ui.set_open(true);
        ui.invoke_open_group(0);
        assert_eq!(ui.get_unread(), 2);
        let token = ui.get_lines().row_data(0).ok_or("missing line")?.token;
        ui.invoke_displayed(1, token.clone());
        assert_eq!(ui.get_unread(), 2);
        ui.set_view(3);
        ui.invoke_displayed(0, token.clone());
        assert_eq!(ui.get_unread(), 2);
        ui.set_view(2);
        ui.invoke_displayed(0, token.clone());
        ui.invoke_displayed(0, token);
        assert_eq!(ui.get_unread(), 1);
        show(&app, vec![g]);
        assert_eq!(ui.get_unread(), 1);
        assert_eq!(ui.get_list().row_data(0).ok_or("group")?.unread, 1);
        assert_eq!(app.get_unread_contacts(), 0);
        forget(&app);
        app.hide()?;
        Ok(())
    }

    #[test]
    fn delivery_revision_updates_a_group_without_new_messages() {
        let incoming = line(false, 1, "", &[1, 2]).2;
        let outgoing = line(true, 1, "", &[1, 2]).2;
        let store = std::sync::Mutex::new(Read::new());
        let read = |state: &str| {
            let summary = super::super::view::ConversationSummary {
                key: key(2), count: 2, last_at: 1, preview: None, received: Some(0), revision: Some(state.to_owned()),
            };
            gather_into(&store, Some(0), &mut [summary], &Value::Null, &mut |_, _| Ok(json!({"messages":[
                {"dir":"in","at":1,"text":incoming,"state":"received","group_arrival":true},
                {"dir":"out","at":1,"text":outgoing,"state":state}
            ]}))).remove(0)
        };
        for state in ["waiting", "relay_accepted", "expired"] {
            let group = read(state);
            assert_eq!(group.arrivals.len(), 1);
            assert_eq!(group.said[1].states, [state]);
        }
        assert_ne!(delivery_state(&["expired".into()]), delivery_state(&["waiting".into()]));
        assert_ne!(delivery_state(&["expired".into()]), delivery_state(&["relay_accepted".into()]));
    }

    fn summary(n: u8) -> super::super::view::ConversationSummary {
        super::super::view::ConversationSummary {
            key: key(n), count: 1, last_at: 1, preview: None, received: Some(0), revision: Some("one".into()),
        }
    }

    fn one_message(from: u8) -> Value {
        json!({"messages":[{"dir":"in","at":1,"text":line(false, 1, "", &[1, from]).2,"state":"received","group_arrival":true}]})
    }

    #[test]
    fn locking_does_not_wait_for_the_conversations_being_read() -> crate::checked::TestResult {
        use crate::checked::Checked;
        use std::sync::mpsc::channel;
        let store = std::sync::Mutex::new(Read::new());
        let store = &store;
        let ((asked, was_asked), (answer, answered), (done, is_done)) = (channel(), channel::<()>(), channel());
        let wait = std::time::Duration::from_secs(10);
        let (at_once, groups) = std::thread::scope(|threads| {
            let reading = threads.spawn(move || gather_into(store, Some(0), &mut [summary(2)], &Value::Null, &mut |_, _| {
                let _ = asked.send(());
                let _ = answered.recv_timeout(wait);
                Ok(one_message(2))
            }));
            let began = was_asked.recv_timeout(wait).is_ok();
            threads.spawn(move || {
                forget_read(store);
                let _ = done.send(());
            });
            let at_once = began && is_done.recv_timeout(std::time::Duration::from_millis(900)).is_ok();
            let _ = answer.send(());
            (at_once, reading.join().ok())
        });
        assert!(at_once, "the lock waited for the wallet's answer");
        // what came after the lock is neither shown nor left for the next wallet
        assert_eq!(groups.checked()?.len(), 0);
        assert!(store.lock().ok().checked()?.kept.is_empty());
        // the next opening reads for itself; a read begun before it does not count
        assert!(gather_into(store, Some(0), &mut [summary(2)], &Value::Null, &mut |_, _| Ok(one_message(2))).is_empty());
        assert_eq!(gather_into(store, Some(1), &mut [summary(2)], &Value::Null, &mut |_, _| Ok(one_message(2))).len(), 1);
        Ok(())
    }

    #[test]
    fn a_busy_or_locked_wallet_is_not_asked_for_every_conversation() {
        let refusal = |name: &str| CallError::Rpc { code: -32000, name: name.into(), message: String::new() };
        for (error, questions) in [(refusal("busy"), 1), (refusal("locked"), 1), (CallError::Timeout, 1), (CallError::Gone, 1), (refusal("unknown_contact"), 3)] {
            let store = std::sync::Mutex::new(Read::new());
            let mut asked = 0_usize;
            let groups = gather_into(&store, Some(0), &mut [summary(2), summary(3), summary(4)], &Value::Null, &mut |_, _| {
                asked = asked.saturating_add(1);
                Err(error.clone())
            });
            assert!(groups.is_empty());
            assert_eq!(asked, questions, "{error:?}");
        }
    }

    #[test]
    fn a_partial_exit_can_be_retried_only_for_the_missing_copy() {
        let first = line(true, 10, "", &[1, 2, 3]);
        let left = line(true, 20, LEFT, &[1, 2, 3]);
        let mut events = vec![(key(2), vec![first.clone(), left.clone()]), (key(3), vec![first])];
        let peers = [contact(2), contact(3)];
        let mut choices = json!({("ab".repeat(16)): {
            "members":[key(1), key(2), key(3)], "name":"Friends", "at":20, "left":true, "told":[key(2)]
        }});
        let mut group = gather_with_choices(&events, &choices).remove(0);
        assert!(group.left && visible(&mut group, &key(1), &peers));
        assert_eq!(recipients(&group, &key(1), &peers, true), vec![key(3)]);
        events[1].1.push(left);
        choices["ab".repeat(16)]["told"] = json!([key(2), key(3)]);
        assert!(!visible(&mut gather_with_choices(&events, &choices)[0], &key(1), &peers));
    }

    #[test]
    fn the_last_member_can_leave_locally_without_a_delivery() {
        let mut events = vec![(key(2), vec![line(true, 1, "", &[1, 2]), line(false, 2, LEFT, &[1, 2])])];
        let g = gather(&events).remove(0);
        assert_eq!(g.history, key(2));
        assert!(recipients(&g, &key(1), &[contact(2)], true).is_empty());
        let mut saved = line(true, 3, LEFT, &[1, 2]);
        saved.3 = "archived".into();
        events[0].1.push(saved);
        assert!(!visible(&mut gather(&events)[0], &key(1), &[contact(2)]));
    }

    #[test]
    fn rejoining_requires_an_invitation_then_an_explicit_local_edit() {
        let mut events = vec![(key(2), vec![line(true, 5, LEFT, &[1, 2]), line(false, 6, "", &[1, 2])])];
        let peers = [contact(2)];
        assert!(!visible(&mut gather(&events)[0], &key(1), &peers));
        events[0].1.push(line(false, 7, CHANGED, &[1, 2]));
        let mut invitation = gather(&events).remove(0);
        assert!(visible(&mut invitation, &key(1), &peers));
        assert!(invitation.left && invitation.proposal.is_some());
        events[0].1.push(line(true, 8, CHANGED, &[1, 2]));
        let back = gather(&events).remove(0);
        assert!(!back.left && back.proposal.is_none() && back.told.is_empty());
    }

    #[test]
    fn ticks_follow_keys_and_fail_closed_when_contacts_are_replaced() {
        let picks = Picks { keys: vec![(key(2), true), (key(3), false)], ..Picks::default() };
        assert_eq!(picks.members(&[contact(3), contact(2)], None), Some(vec![key(2)]));
        assert_eq!(picks.members(&[contact(4), contact(3)], None), None);
        assert_eq!(picks.members(&[contact(3)], None), None);
    }

    #[test]
    fn a_delayed_exit_survives_later_ordinary_messages() {
        let events = [(key(2), vec![line(true, 10, "", &[1, 2, 3]), line(true, 30, "", &[1, 2, 3]),
            line(false, 20, LEFT, &[1, 2, 3]), line(false, 40, "", &[1, 2, 3])])];
        assert_eq!(gather(&events)[0].members, vec![key(1), key(3)]);
    }

    #[test]
    fn group_messages_travel_and_are_gathered_once() {
        let members = vec![key(1), key(2), key(3)];
        let wire = Wire { group: new_id(16), name: "Друзья".into(), members: members.clone(), id: new_id(16), text: "привет".into(), kind: String::new() };
        let text = wire.text().unwrap_or_default();
        assert!(is_group(&text));
        let messages = vec![
            (false, 1, "private".to_owned(), String::new()),
            (true, 2, text.clone(), String::new()),
        ];
        assert_eq!(preview(&messages), Some((1, "private".to_owned())));
        assert!(preview(&messages[1..]).is_none());
        assert_eq!(Wire::read(&text).as_ref(), Some(&Wire { members: members.clone(), ..wire.clone() }));
        // the owner's copy to each member is one message; a contact's reply is another
        let reply = Wire { id: new_id(16), text: "и тебе".into(), ..wire.clone() }.text().unwrap_or_default();
        let conversations = vec![
            (key(2), vec![(true, 10, text.clone(), "relay_accepted".to_string()), (false, 20, reply, String::new())]),
            (key(3), vec![(true, 10, text.clone(), "waiting".to_string())]),
        ];
        let groups = gather(&conversations);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.said.len(), 2);
        assert_eq!(group.said[0].states.len(), 2);
        assert_eq!(group.said[1].from, key(2));
        // a later message of a member does not take another member out
        let renamed = Wire { id: new_id(16), name: "Чужие".into(), members: vec![key(1), key(2), key(9)], ..wire.clone() }.text().unwrap_or_default();
        let hijack = vec![
            (key(2), vec![(true, 10, text.clone(), "relay_accepted".to_string()), (false, 40, renamed, String::new())]),
        ];
        let kept = gather(&hijack);
        assert_eq!(kept[0].members, members);
        assert_eq!(kept[0].name, "Друзья");
        // a contact cannot speak in a group it is not a member of
        let outside = vec![(key(9), vec![(false, 30, Wire { id: new_id(16), ..wire.clone() }.text().unwrap_or_default(), String::new())])];
        assert!(gather(&outside).is_empty());
        // malformed ones are not group messages
        assert!(Wire::read(&format!("{MARK}{{}}")).is_none());
        assert!(Wire::read(&Wire { members: vec![key(1)], ..wire.clone() }.text().unwrap_or_default()).is_none());
        assert!(Wire::read(&Wire { text: "  ".into(), ..wire }.text().unwrap_or_default()).is_none());
    }

    #[test]
    fn a_member_who_leaves_is_out_and_the_owner_who_leaves_sees_it_no_more() {
        let members = vec![key(1), key(2), key(3)];
        let wire = Wire { group: new_id(16), name: "Друзья".into(), members: members.clone(), id: new_id(16), text: "привет".into(), kind: String::new() };
        let first = wire.text().unwrap_or_default();
        let gone = Wire { id: new_id(16), text: NOTICE_TEXT.into(), kind: LEFT.into(), ..wire.clone() }.text().unwrap_or_default();
        assert_eq!(Wire::read(&gone).map(|w| w.kind), Some(LEFT.to_string()));
        let conversations = vec![
            (key(2), vec![(true, 10, first.clone(), "relay_accepted".to_string()), (false, 20, gone.clone(), String::new())]),
            (key(3), vec![(true, 10, first.clone(), "relay_accepted".to_string())]),
        ];
        let groups = gather(&conversations);
        assert_eq!(groups[0].members, vec![key(1), key(3)]);
        assert!(!groups[0].left);
        assert_eq!(groups[0].said.last().map(|s| s.kind.as_str()), Some(LEFT));
        // the owner names the group again with the one who left: they are back in
        let again = Wire { id: new_id(16), text: NOTICE_TEXT.into(), kind: CHANGED.into(), ..wire.clone() }.text().unwrap_or_default();
        let back = vec![
            (key(2), vec![(true, 10, first.clone(), "relay_accepted".to_string()), (false, 20, gone, String::new()), (true, 30, again, "relay_accepted".to_string())]),
        ];
        assert_eq!(gather(&back)[0].members, members);
        // the owner leaves
        let own_leave = Wire { id: new_id(16), text: NOTICE_TEXT.into(), kind: LEFT.into(), ..wire }.text().unwrap_or_default();
        let left = vec![(key(2), vec![(true, 10, first, "relay_accepted".to_string()), (true, 40, own_leave, "relay_accepted".to_string())])];
        assert!(gather(&left)[0].left);
    }

    #[test]
    fn ids_differ() {
        let a = new_id(16);
        assert_eq!(a.len(), 32);
        assert!(hex_id(&a, 32));
        assert_ne!(a, new_id(16));
    }
}
