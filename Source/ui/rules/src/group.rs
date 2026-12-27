//! Group conversations as the wallet's journal tells them: which messages are
//! of a group, who is in it, and to whom the owner's own go.
//!
//! A group message goes to every member who is the owner's contact as an
//! ordinary message, its text marked. What a member says never adds a
//! recipient: a changed list is an offer until the owner saves one.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher};

/// One line of a conversation as the wallet keeps it: whether it is the
/// owner's, when, the words, and its state.
pub type Line = (bool, u64, String, String);

/// The mark at the start of a group message.
pub const MARK: &str = "grinsight-group 1 ";
/// Most members of a group, the owner included.
pub const MOST_MEMBERS: usize = 12;
/// The most letters of a name.
pub const NAME_CHARS_MOST: usize = 40;
/// The most bytes of a message the wallet takes (`MAX_MESSAGE_LEN`).
pub const MOST_BYTES: usize = 2000;

/// One message of a group as it travels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    /// The group's number, 32 hex digits.
    pub group: String,
    /// Its name; may be empty.
    pub name: String,
    /// The members' message keys (hex), the sender's among them.
    pub members: Vec<String>,
    /// Its number.
    pub id: String,
    /// The words.
    pub text: String,
    /// "" a message; "left" the sender left the group; "changed" the
    /// sender changed its name or its members (the message carries the new ones)
    pub kind: String,
}

/// The kinds of notice a group message can be.
pub const LEFT: &str = "left";
/// The sender changed the name or the members.
pub const CHANGED: &str = "changed";
/// The text a notice carries for wallets that read no kind.
pub const NOTICE_TEXT: &str = "·";

/// Lower-case hex of this length.
pub fn hex_id(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A new id of `bytes` bytes, in hex: different each time; not a secret.
pub fn new_id(bytes: usize) -> String {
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
    /// The words as they travel.
    pub fn text(&self) -> Option<String> {
        let mut body = json!({ "g": self.group, "n": self.name, "m": self.members, "i": self.id, "t": self.text });
        if !self.kind.is_empty() { body.as_object_mut()?.insert("k".into(), json!(self.kind)); }
        Some(format!("{MARK}{}", serde_json::to_string(&body).ok()?))
    }

    /// A message's text as a group message, when it is one and well formed.
    pub fn read(text: &str) -> Option<Self> {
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
pub fn is_group(text: &str) -> bool {
    Wire::read(text).is_some()
}

/// One message of a group, as gathered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// The contact it came from; empty for the owner's own.
    pub from: String,
    /// When, in seconds.
    pub at: u64,
    /// Its number.
    pub id: String,
    /// The words.
    pub text: String,
    /// For the owner's own: the states of its copies, one per member.
    pub states: Vec<String>,
    /// "" a message, or the kind of notice ([`LEFT`], [`CHANGED`]).
    pub kind: String,
}

/// A group, as gathered from the conversations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Group {
    /// Its number.
    pub id: String,
    /// Its name; may be empty.
    pub name: String,
    /// Message keys (hex), the owner's among them.
    pub members: Vec<String>,
    /// The oldest first.
    pub said: Vec<Said>,
    /// The owner's newest word in it was leaving it
    pub left: bool,
    /// Only an explicit local edit can authorise new recipients. A peer
    /// offers a roster for review, even when inviting the owner back.
    pub proposal: Option<Wire>,
    /// The message of the owner whose copies did not all go, and to whom not.
    pub retry: Option<(Wire, Vec<String>)>,
    /// Keys for which a leave notice is already in the local journal.
    pub told: BTreeSet<String>,
    /// A real conversation in which a local-only exit can be archived.
    pub history: String,
    /// A historical copy, even a local one, is never permission to send.
    pub unconfirmed: bool,
    /// What came since the wallet was opened: `group:contact:message`.
    pub arrivals: BTreeSet<String>,
}

/// The groups in the given conversations, by contact key, with the choices the
/// wallet keeps about them.
pub fn gather_with_choices(conversations: &[(String, Vec<Line>)], choices: &Value) -> Vec<Group> {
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

/// Check the actual UTF-8 envelope, including the member keys and JSON escaping.
pub fn encoded_message(wire: &Wire) -> Option<String> {
    wire.text().filter(|words| words.len() <= MOST_BYTES)
}

impl Group {
    /// To whom the owner's word goes: the members among the contacts that can
    /// get one. `leaving`: without those who were told already.
    pub fn recipients(&self, own: &str, usable: &BTreeSet<String>, leaving: bool) -> Vec<String> {
        if self.unconfirmed { return Vec::new(); }
        self.members.iter().filter(|m| *m != own && !(leaving && self.told.contains(*m)) && usable.contains(*m)).cloned().collect()
    }

    /// Whether the group is still shown, settled for this owner first.
    pub fn visible(&mut self, own: &str, contacts: &BTreeSet<String>, usable: &BTreeSet<String>) -> bool {
        if !self.members.iter().any(|key| key == own) { self.unconfirmed = true; }
        if self.history.is_empty() {
            self.history = self.members.iter().find(|k| contacts.contains(*k)).cloned().unwrap_or_default();
        }
        if self.proposal.as_ref().is_some_and(|p| !p.members.iter().any(|m| m == own)) { self.proposal = None; }
        !self.left || self.proposal.is_some() || !self.recipients(own, usable, true).is_empty()
    }

    /// Members the owner does not know. A group can suggest public keys, never
    /// authorise direct messages.
    pub fn unknown(&self, own: &str, contacts: &BTreeSet<String>) -> Vec<String> {
        if self.left || self.proposal.is_some() || !self.members.iter().any(|m| m == own) { return Vec::new(); }
        self.members.iter().filter(|m| *m != own && !contacts.contains(*m)).cloned().collect()
    }

    /// The members after the owner ticked `picked` in a list that showed
    /// `shown`. Those known before who are no contacts stay, but a key an offer
    /// named is not added, and one it took out is not put back.
    pub fn chosen(&self, picked: &[String], shown: &BTreeSet<String>) -> Vec<String> {
        let mut members = picked.to_vec();
        if self.unconfirmed { return members; }
        members.extend(self.members.iter().filter(|m| !shown.contains(*m)
            && self.proposal.as_ref().is_none_or(|offer| offer.members.contains(*m))).cloned());
        members
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> String { format!("{n:02x}").repeat(32) }
    fn set(keys: &[u8]) -> BTreeSet<String> { keys.iter().map(|n| key(*n)).collect() }
    fn group() -> Group { Group { id: "ab".repeat(16), members: vec![key(1), key(2), key(3)], ..Group::default() } }

    #[test]
    fn only_known_members_get_a_word_and_none_before_the_owner_chose() {
        let mut g = group();
        assert_eq!(g.recipients(&key(1), &set(&[2, 9]), false), vec![key(2)]);
        assert_eq!(g.unknown(&key(1), &set(&[2])), vec![key(3)]);
        g.unconfirmed = true;
        assert!(g.recipients(&key(1), &set(&[2]), false).is_empty());
    }

    #[test]
    fn an_offer_adds_nobody_and_puts_nobody_back() {
        let mut g = group();
        assert_eq!(g.chosen(&[key(2)], &set(&[2])), vec![key(2), key(1), key(3)], "the owner and a member who is no contact stay");
        g.proposal = Some(Wire { group: g.id.clone(), name: String::new(), members: vec![key(1), key(2), key(4)], id: "cd".repeat(16), text: "x".into(), kind: CHANGED.into() });
        assert_eq!(g.chosen(&[key(2)], &set(&[2])), vec![key(2), key(1)]);
    }

    #[test]
    fn a_marked_text_is_read_whole_or_not_at_all() {
        let wire = Wire { group: "ab".repeat(16), name: "n".into(), members: vec![key(1), key(2)], id: "cd".repeat(16), text: "hi".into(), kind: String::new() };
        let words = wire.text().unwrap_or_default();
        assert_eq!(Wire::read(&words), Some(wire));
        assert!(is_group(&words) && !is_group(&words.replace("\"t\"", "\"x\"")) && !is_group("hi"));
    }
}
