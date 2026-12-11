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
use std::collections::BTreeMap;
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
        if !self.kind.is_empty() { body["k"] = json!(self.kind); }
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
    text.starts_with(MARK)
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
}

/// The groups in the given conversations: (contact key, its messages).
pub(crate) fn gather(conversations: &[(String, Vec<super::Said>)]) -> Vec<Group> {
    // what names a group and its members: the owner's newest message, or,
    // before the owner wrote, the first one that came; a later message of a
    // member does not change who is in it
    let mut groups: BTreeMap<String, (Group, Option<(bool, u64)>)> = BTreeMap::new();
    // 0.5.3B: the newest word of each sender in each group ("" the owner): when, and its kind
    let mut newest: BTreeMap<(String, String), (u64, String)> = BTreeMap::new();
    for (contact, lines) in conversations {
        for (out, at, words, state) in lines {
            let Some(wire) = Wire::read(words) else { continue };
            // a contact speaks only for itself, and only in a group it is part of
            if !*out && !wire.members.iter().any(|m| m == contact) {
                continue;
            }
            let entry = groups.entry(wire.group.clone()).or_insert_with(|| (Group { id: wire.group.clone(), ..Group::default() }, None));
            let names = match entry.1 {
                None => true,
                Some((true, kept)) => *out && *at >= kept,
                Some((false, kept)) => *out || *at < kept,
            };
            if names {
                entry.1 = Some((*out, *at));
                entry.0.name = wire.name.clone();
                entry.0.members = wire.members.clone();
            }
            let from = if *out { String::new() } else { contact.clone() };
            let last = newest.entry((wire.group.clone(), from.clone())).or_insert((0, String::new()));
            if *at >= last.0 { *last = (*at, wire.kind.clone()); }
            if let Some(kept) = entry.0.said.iter_mut().find(|s| s.id == wire.id && s.from == from) {
                if *out { kept.states.push(state.clone()); }
                continue;
            }
            entry.0.said.push(Said { from, at: *at, id: wire.id, text: wire.text, states: if *out { vec![state.clone()] } else { Vec::new() }, kind: wire.kind });
        }
    }
    let mut out: Vec<Group> = groups.into_values().map(|(mut group, named)| {
        group.said.sort_by_key(|s| s.at);
        // 0.5.3B: who left after the group was last named is out of it; the owner
        // who left last does not see it any more
        let named_at = named.map_or(0, |(_, at)| at);
        group.members.retain(|m| newest.get(&(group.id.clone(), m.clone())).map_or(true, |(at, kind)| kind != LEFT || *at < named_at));
        group.left = newest.get(&(group.id.clone(), String::new())).is_some_and(|(_, kind)| kind == LEFT);
        group
    }).collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.said.last().map_or(0, |s| s.at)));
    out
}

thread_local! {
    /// The open group, if any.
    static OPEN: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The groups as last gathered.
    static GROUPS: RefCell<Vec<Group>> = const { RefCell::new(Vec::new()) };
    /// Contacts ticked for a new group.
    static PICKED: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
}

/// The messages of each conversation as last read, by contact, with what the
/// summary said then, so that a conversation is read again only when it changed.
static READ: std::sync::Mutex<BTreeMap<String, ((u64, u64), Vec<super::Said>)>> = std::sync::Mutex::new(BTreeMap::new());

/// In the background refresh: the conversations that changed read again,
/// and the groups gathered from all of them.
pub(super) fn gather_from(summaries: &[super::view::ConversationSummary], call: &mut dyn FnMut(&str, Value) -> Result<Value, CallError>) -> Vec<Group> {
    let Ok(mut read) = READ.lock() else { return Vec::new() };
    read.retain(|key, _| summaries.iter().any(|s| s.key == *key));
    for summary in summaries {
        let sign = (summary.count, summary.last_at);
        if read.get(&summary.key).is_some_and(|(seen, _)| *seen == sign) {
            continue;
        }
        let Ok(list) = call("paycore.messages.list", json!({ "key": summary.key })) else { continue };
        let Some(list) = apart::MessageList::read(&list) else { continue };
        let lines: Vec<super::Said> = list.lines.into_iter().filter(|(_, _, words, _)| is_group(words)).collect();
        read.insert(summary.key.clone(), (sign, lines));
    }
    let all: Vec<(String, Vec<super::Said>)> = read.iter().map(|(key, (_, lines))| (key.clone(), lines.clone())).collect();
    gather(&all)
}

/// A newly opened wallet starts with nothing read.
pub(super) fn forget() {
    if let Ok(mut read) = READ.lock() { read.clear(); }
    OPEN.with(|o| o.borrow_mut().take());
    GROUPS.with(|g| g.borrow_mut().clear());
    PICKED.with(|p| p.borrow_mut().clear());
}

fn name_of(key: &str, contacts: &[ContactRec]) -> String {
    contacts.iter().find(|c| c.key == key).map(|c| c.shown.clone())
        .unwrap_or_else(|| format!("{}…", key.chars().take(10).collect::<String>()))
}

fn own_key(app: &App) -> Option<String> {
    crate::contact_card::nostr_public_key(&app.get_phrase()).map(|(_, key)| hex(&key))
}

/// Shows the groups, and the open one, in the window.
pub(super) fn show(app: &App, groups: Vec<Group>) {
    let groups: Vec<Group> = groups.into_iter().filter(|g| !g.left).collect();
    let contacts = with(|f| f.contacts.clone());
    let own = own_key(app).unwrap_or_default();
    let now = unix_now();
    let rows: Vec<crate::ui::GroupRow> = groups.iter().map(|g| {
        let others: Vec<String> = g.members.iter().filter(|m| **m != own).map(|m| name_of(m, &contacts)).collect();
        crate::ui::GroupRow {
            name: if g.name.trim().is_empty() { others.join(", ").into() } else { foreign_line(&g.name, NAME_CHARS).text.into() },
            members: others.join(", ").into(),
            when: g.said.last().map(|s| when(s.at, now)).unwrap_or_default().into(),
        }
    }).collect();
    let window = app.global::<crate::ui::Groups>();
    window.set_list(model(rows));
    let open = OPEN.with(|o| o.borrow().clone());
    if let Some(group) = open.as_ref().and_then(|id| groups.iter().find(|g| &g.id == id)) {
        show_group(app, group, &contacts, &own);
    }
    GROUPS.with(|g| *g.borrow_mut() = groups);
}

fn show_group(app: &App, group: &Group, contacts: &[ContactRec], own: &str) {
    let now = unix_now();
    let window = app.global::<crate::ui::Groups>();
    window.set_title(if group.name.trim().is_empty() { tr("Group", "Группа").into() } else { foreign_line(&group.name, NAME_CHARS).text.into() });
    let others: Vec<&String> = group.members.iter().filter(|m| *m != own).collect();
    let missing: Vec<String> = others.iter().filter(|m| !contacts.iter().any(|c| c.key == ***m)).map(|m| name_of(m, contacts)).collect();
    window.set_members(others.iter().map(|m| name_of(m, contacts)).collect::<Vec<_>>().join(", ").into());
    window.set_note(if missing.is_empty() { SharedString::new() } else {
        fill(tr("Not in your contacts, so they do not get your messages: {}", "Не в ваших контактах, поэтому не получают ваших сообщений: {}"), &[&missing.join(", ")]).into()
    });
    let lines: Vec<crate::ui::GroupLine> = group.said.iter().map(|s| {
        // 0.5.3B: a notice is said by the wallet in its own words, not by its text
        if !s.kind.is_empty() {
            let who = if s.from.is_empty() { tr("You", "Вы").to_string() } else { name_of(&s.from, contacts) };
            let words = if s.kind == LEFT { fill(tr("{} left the group", "{} покидает группу"), &[&who]) }
                else { fill(tr("{} changed the name or the members of the group", "{} меняет название или участников группы"), &[&who]) };
            return crate::ui::GroupLine { mine: s.from.is_empty(), notice: true, from: SharedString::new(), text: words.into(), when: chat_time(s.at, now).into(), state: SharedString::new() };
        }
        let shown = foreign_text(&s.text, MESSAGE_CHARS);
        let state = if s.from.is_empty() {
            let waiting = s.states.iter().filter(|st| st.as_str() != "relay_accepted").count();
            if waiting == 0 { tr("sent", "отправлено").to_string() }
            else { fill(tr("waiting to be delivered: {} of {}", "ждёт доставки: {} из {}"), &[&waiting.to_string(), &s.states.len().to_string()]) }
        } else { String::new() };
        crate::ui::GroupLine {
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

/// Sends `text` to every member of `group` who is the owner's contact.
fn send(app: &App, group: &Group, text: &str) {
    send_kind(app, group, text, "", |_| {});
}

/// 0.5.3B: a message or a notice ([`LEFT`], [`CHANGED`]) to every member of
/// `group` who is the owner's contact; `done` when all went.
fn send_kind(app: &App, group: &Group, text: &str, kind: &str, done: impl FnOnce(&App) + Send + 'static) {
    let Some(client) = client() else { return };
    let own = own_key(app).unwrap_or_default();
    let contacts = with(|f| f.contacts.clone());
    let to: Vec<String> = group.members.iter().filter(|m| **m != own)
        .filter(|m| contacts.iter().any(|c| c.key == **m && !c.glaux)).cloned().collect();
    if to.is_empty() {
        return app.global::<crate::ui::Groups>().set_error(tr("No member of the group is your contact", "Ни один участник группы не у вас в контактах").into());
    }
    let text = if kind.is_empty() { text.to_owned() } else { NOTICE_TEXT.to_owned() };
    let wire = Wire { group: group.id.clone(), name: group.name.clone(), members: group.members.clone(), id: new_id(16), text, kind: kind.to_owned() };
    let Some(words) = wire.text() else { return };
    let window = app.global::<crate::ui::Groups>();
    // the wallet takes a message of at most 2000 bytes, the group's marks included
    if words.len() > MOST_BYTES {
        return window.set_error(tr("The message is too long for a group: shorten it", "Сообщение слишком длинное для группы: сократите его").into());
    }
    window.set_busy(true);
    window.set_error(SharedString::new());
    spawn(app, move || {
        let mut failed = 0usize;
        for key in &to {
            if client.call("paycore.messages.send", json!({ "key": key, "text": words }), QUICK).is_err() {
                failed = failed.saturating_add(1);
            }
        }
        (failed, to.len())
    }, |app, (failed, all)| {
        let window = app.global::<crate::ui::Groups>();
        window.set_busy(false);
        if failed == 0 {
            window.set_draft(SharedString::new());
            done(app);
        } else {
            window.set_error(fill(tr("Not sent to {} of {} members", "Не отправлено {} из {} участников"), &[&failed.to_string(), &all.to_string()]).into());
        }
        super::refresh(app);
    });
}

pub(super) fn wire(app: &App) {
    let window = app.global::<crate::ui::Groups>();
    let weak = app.as_weak();
    window.on_open_group(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let Some(group) = GROUPS.with(|g| g.borrow().get(index).cloned()) else { return };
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
        app.global::<crate::ui::Groups>().set_view(0);
    });
    let weak = app.as_weak();
    window.on_send(move |text| {
        let Some(app) = weak.upgrade() else { return };
        let text = text.trim().to_string();
        if text.is_empty() || app.global::<crate::ui::Groups>().get_busy() { return; }
        let open = OPEN.with(|o| o.borrow().clone());
        let Some(group) = open.and_then(|id| GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        send(&app, &group, &text);
    });
    let weak = app.as_weak();
    window.on_start_new(move || {
        let Some(app) = weak.upgrade() else { return };
        let contacts = with(|f| f.contacts.clone());
        let rows: Vec<crate::ui::PickRow> = contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty())
            .map(|c| crate::ui::PickRow { name: c.shown.clone().into(), picked: false }).collect();
        PICKED.with(|p| *p.borrow_mut() = vec![false; rows.len()]);
        let window = app.global::<crate::ui::Groups>();
        window.set_picks(model(rows));
        window.set_error(SharedString::new());
        window.set_view(1);
    });
    let weak = app.as_weak();
    window.on_pick(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        let picked = PICKED.with(|p| {
            let mut p = p.borrow_mut();
            if let Some(slot) = p.get_mut(index) { *slot = !*slot; }
            p.iter().filter(|on| **on).count()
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
        let picked: Vec<bool> = usable.iter().map(|c| group.members.contains(&c.key)).collect();
        let rows: Vec<crate::ui::PickRow> = usable.iter().zip(&picked)
            .map(|(c, on)| crate::ui::PickRow { name: c.shown.clone().into(), picked: *on }).collect();
        let count = picked.iter().filter(|on| **on).count();
        PICKED.with(|p| *p.borrow_mut() = picked);
        let window = app.global::<crate::ui::Groups>();
        window.set_picks(model(rows));
        window.set_picked(i32::try_from(count).unwrap_or(0));
        window.set_edit_name(group.name.clone().into());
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
        let usable: Vec<ContactRec> = with(|f| f.contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty()).cloned().collect());
        let picked = PICKED.with(|p| p.borrow().clone());
        let mut members: Vec<String> = usable.iter().zip(&picked).filter(|(_, on)| **on).map(|(c, _)| c.key.clone()).collect();
        members.extend(group.members.iter().filter(|m| **m != own && !usable.iter().any(|c| c.key == **m)).cloned());
        members.push(own);
        members.sort();
        members.dedup();
        if members.len() < 3 {
            return window.set_error(tr("Pick at least two contacts", "Выберите хотя бы два контакта").into());
        }
        if members.len() > MOST_MEMBERS {
            return window.set_error(fill(tr("A group holds at most {} people", "В группе не больше {} человек"), &[&MOST_MEMBERS.to_string()]).into());
        }
        let name: String = name.trim().chars().take(NAME_CHARS_MOST).collect();
        let changed = Group { name, members, ..group };
        send_kind(&app, &changed, "", CHANGED, |app| { app.global::<crate::ui::Groups>().set_view(2); });
    });
    let weak = app.as_weak();
    window.on_leave(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<crate::ui::Groups>().get_busy() { return; }
        let open = OPEN.with(|o| o.borrow().clone());
        let Some(group) = open.and_then(|id| GROUPS.with(|g| g.borrow().iter().find(|g| g.id == id).cloned())) else { return };
        let id = group.id.clone();
        send_kind(&app, &group, "", LEFT, move |app| {
            OPEN.with(|o| o.borrow_mut().take());
            GROUPS.with(|g| g.borrow_mut().retain(|g| g.id != id));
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
        let contacts: Vec<ContactRec> = with(|f| f.contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty()).cloned().collect());
        let picked = PICKED.with(|p| p.borrow().clone());
        let mut members: Vec<String> = contacts.iter().zip(&picked).filter(|(_, on)| **on).map(|(c, _)| c.key.clone()).collect();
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
        let group = Group { id: new_id(16), name, members, said: Vec::new(), left: false };
        OPEN.with(|o| *o.borrow_mut() = Some(group.id.clone()));
        GROUPS.with(|g| g.borrow_mut().insert(0, group.clone()));
        let contacts = with(|f| f.contacts.clone());
        let own = own_key(&app).unwrap_or_default();
        show_group(&app, &group, &contacts, &own);
        window.set_view(2);
        send(&app, &group, &text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    #[test]
    fn group_messages_travel_and_are_gathered_once() {
        let members = vec![key(1), key(2), key(3)];
        let wire = Wire { group: new_id(16), name: "Друзья".into(), members: members.clone(), id: new_id(16), text: "привет".into(), kind: String::new() };
        let text = wire.text().unwrap_or_default();
        assert!(is_group(&text));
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
