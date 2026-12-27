//! Groups for a window that keeps nothing itself: every call brings what the
//! wallet's journal said, and gets the groups, or the words of one message and
//! to whom they go. The wallet process checks the recipients once more.
//!
//! What the owner saw is what is acted on: a call names the group by its
//! `stamp`, and a group that changed since then answers `changed`.

use crate::calls::{flag, hex, hex32, list, shown, text, Answer};
use crate::contact_card::nostr_public_key;
use fly_safe_display::{foreign_line, foreign_text, npub_of_key, MESSAGE_CHARS, NAME_CHARS};
use fly_ui_rules::group::{encoded_message, gather_with_choices, hex_id, is_group, new_id, Group, Said, Wire, CHANGED, LEFT, MOST_MEMBERS, NAME_CHARS_MOST, NOTICE_TEXT};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "marked" => Ok(Value::Array(list(args, "texts").iter().map(|t| json!(t.as_str().is_some_and(is_group))).collect())),
        "view" => {
            let talk = Talk::read(args)?;
            Ok(Value::Array(talk.groups.iter().map(|group| talk.view(group)).collect()))
        }
        "create" => create(args),
        "post" => post(args),
        "edit" => edit(args),
        "leave" => leave(args),
        _ => Err("unknown_call"),
    }
}

/// The groups of one reading of the wallet.
struct Talk {
    own: String,
    contacts: BTreeSet<String>,
    /// Contacts a message can go to.
    usable: BTreeSet<String>,
    groups: Vec<Group>,
}

fn keys(args: &Value, name: &str) -> Vec<String> {
    list(args, name).iter().filter_map(Value::as_str).filter(|key| hex_id(key, 64)).map(str::to_owned).collect()
}

impl Talk {
    fn people(args: &Value) -> Result<Self, &'static str> {
        let own = nostr_public_key(text(args, "own")?).map(|(_, key)| hex(&key)).ok_or("no_key")?;
        let key = |row: &Value| row.get("key").and_then(Value::as_str).map(str::to_owned);
        Ok(Self {
            own,
            contacts: list(args, "contacts").iter().filter_map(key).collect(),
            usable: list(args, "contacts").iter().filter(|row| flag(row, "usable")).filter_map(key).collect(),
            groups: Vec::new(),
        })
    }

    fn read(args: &Value) -> Result<Self, &'static str> {
        let mut talk = Self::people(args)?;
        let mut conversations = Vec::new();
        let mut arrivals = Vec::new();
        for row in list(args, "conversations") {
            let contact = text(row, "key")?;
            let mut lines = Vec::new();
            for message in list(row, "messages") {
                let (Ok(words), Some(at)) = (text(message, "text"), message.get("at").and_then(Value::as_u64)) else { continue };
                let Some(wire) = Wire::read(words) else { continue };
                let out = match text(message, "dir") { Ok("out") => true, Ok("in") => false, _ => continue };
                if !out && flag(message, "group_arrival") && wire.members.iter().any(|m| m == contact) {
                    arrivals.push((wire.group.clone(), format!("{}:{contact}:{}", wire.group, wire.id)));
                }
                lines.push((out, at, words.to_owned(), text(message, "state").unwrap_or_default().to_owned()));
            }
            conversations.push((contact.to_owned(), lines));
        }
        talk.groups = gather_with_choices(&conversations, args.get("choices").unwrap_or(&Value::Null));
        for (id, token) in arrivals {
            if let Some(group) = talk.groups.iter_mut().find(|group| group.id == id) { group.arrivals.insert(token); }
        }
        let (own, contacts, usable) = (&talk.own, &talk.contacts, &talk.usable);
        talk.groups.retain_mut(|group| group.visible(own, contacts, usable));
        Ok(talk)
    }

    /// The group the owner looked at, unless it is another one by now.
    fn seen(&self, args: &Value) -> Result<&Group, &'static str> {
        let id = text(args, "group")?;
        self.groups.iter().find(|group| group.id == id).filter(|group| Ok(stamp(group).as_str()) == text(args, "stamp")).ok_or("changed")
    }

    fn view(&self, group: &Group) -> Value {
        let others = |members: &[String]| members.iter().filter(|m| **m != self.own).cloned().collect::<Vec<_>>();
        let npubs: Vec<String> = group.unknown(&self.own, &self.contacts).iter().filter_map(|key| hex32(key)).map(|key| npub_of_key(&key)).collect();
        let to = group.recipients(&self.own, &self.usable, false);
        let retry = group.retry.as_ref().filter(|(wire, left)| wire.members == group.members && wire.name == group.name && to.iter().any(|key| left.contains(key)));
        json!({
            "id": group.id, "stamp": stamp(group), "name": shown(foreign_line(&group.name, NAME_CHARS)),
            "members": others(&group.members), "missing": others(&group.members).into_iter().filter(|m| !self.contacts.contains(m)).collect::<Vec<_>>(),
            "unknown": npubs, "review": group.unconfirmed || group.proposal.is_some(), "chosen": !group.unconfirmed,
            "offer": group.proposal.as_ref().map(|offer| json!({ "name": foreign_line(&offer.name, NAME_CHARS_MOST).text, "members": others(&offer.members) })),
            "leaving": group.left && group.proposal.is_none(), "can_write": !group.unconfirmed && !group.left && group.proposal.is_none() && !to.is_empty(),
            "retry": retry.map(|(wire, _)| wire.text.clone()), "unread": group.arrivals.len(),
            "lines": group.said.iter().map(|said| line(group, said)).collect::<Vec<_>>(),
        })
    }
}

fn stamp(group: &Group) -> String {
    json!([group.name, group.members, group.left, group.unconfirmed, group.proposal.as_ref().map(|offer| (&offer.name, &offer.members))]).to_string()
}

fn line(group: &Group, said: &Said) -> Value {
    let count = |of: fn(&str) -> bool| said.states.iter().filter(|state| of(state)).count();
    json!({
        "id": format!("{}:{}", said.from, said.id), "from": said.from, "at": said.at, "kind": said.kind,
        "text": if said.kind.is_empty() { foreign_text(&said.text, MESSAGE_CHARS).text } else { String::new() },
        "unread": group.arrivals.contains(&format!("{}:{}:{}", group.id, said.from, said.id)),
        "archived": said.states.first().is_some_and(|state| state == "archived"),
        "copies": said.states.len(), "expired": count(|state| state == "expired"), "waiting": count(|state| !matches!(state, "relay_accepted" | "expired" | "archived")),
    })
}

/// The words and to whom they go. `choice`: the owner chose these recipients
/// just now; the wallet refuses anything else for an old group.
fn letter(wire: &Wire, to: Vec<String>, choice: bool) -> Answer {
    let words = encoded_message(wire).ok_or("too_long")?;
    let targets = if wire.kind.is_empty() { to.clone() } else { Vec::new() };
    Ok(json!({ "group": wire.group, "words": words, "to": to, "targets": targets, "choice": choice }))
}

/// The ticked contacts and the owner, when the list they were ticked in is
/// still the list there is.
fn ticked(talk: &Talk, args: &Value) -> Result<(Vec<String>, BTreeSet<String>), &'static str> {
    let shown: BTreeSet<String> = keys(args, "shown").into_iter().collect();
    let picked = keys(args, "picked");
    if shown != talk.usable || !picked.iter().all(|key| shown.contains(key)) { return Err("changed"); }
    Ok((picked, shown))
}

fn whole(talk: &Talk, mut members: Vec<String>, least: usize) -> Result<Vec<String>, &'static str> {
    members.push(talk.own.clone());
    members.sort();
    members.dedup();
    if members.len() < least { return Err("few"); }
    if members.len() > MOST_MEMBERS { return Err("many"); }
    Ok(members)
}

fn name(args: &Value) -> Result<String, &'static str> { Ok(text(args, "name")?.trim().chars().take(NAME_CHARS_MOST).collect()) }

fn create(args: &Value) -> Answer {
    let talk = Talk::people(args)?;
    let (picked, _) = ticked(&talk, args)?;
    let members = whole(&talk, picked, 3)?;
    let said = text(args, "text")?.trim();
    if said.is_empty() { return Err("no_text"); }
    let to = members.iter().filter(|key| **key != talk.own).cloned().collect();
    letter(&Wire { group: new_id(16), name: name(args)?, members, id: new_id(16), text: said.to_owned(), kind: String::new() }, to, true)
}

/// A message, or the copies of one that did not go. `again`: words whose
/// answer was lost, and to whom; the wallet knows a copy it has by its number.
fn post(args: &Value) -> Answer {
    let talk = Talk::read(args)?;
    let group = talk.seen(args)?;
    let said = text(args, "text")?.trim();
    if said.is_empty() { return Err("no_text"); }
    if group.unconfirmed || group.left || group.proposal.is_some() { return Err("changed"); }
    let mut to = group.recipients(&talk.own, &talk.usable, false);
    let lost = args.get("again").filter(|again| !again.is_null()).and_then(|again| Some((Wire::read(text(again, "words").ok()?)?, keys(again, "missing"))));
    let retry = lost.or_else(|| group.retry.clone()).filter(|(wire, _)| {
        wire.group == group.id && wire.kind.is_empty() && wire.text == said && wire.members == group.members && wire.name == group.name
    });
    if let Some((_, left)) = &retry { to.retain(|key| left.contains(key)); }
    if to.is_empty() { return Err("nobody"); }
    let wire = retry.map_or_else(|| Wire { group: group.id.clone(), name: group.name.clone(), members: group.members.clone(), id: new_id(16), text: said.to_owned(), kind: String::new() }, |(wire, _)| wire);
    letter(&wire, to, false)
}

fn edit(args: &Value) -> Answer {
    let talk = Talk::read(args)?;
    let group = talk.seen(args)?;
    let (picked, shown) = ticked(&talk, args)?;
    let members = whole(&talk, group.chosen(&picked, &shown), 2)?;
    let to: Vec<String> = members.iter().filter(|key| **key != talk.own && talk.usable.contains(*key)).cloned().collect();
    if to.is_empty() { return Err("nobody"); }
    letter(&Wire { group: group.id.clone(), name: name(args)?, members, id: new_id(16), text: NOTICE_TEXT.into(), kind: CHANGED.into() }, to, true)
}

/// Leaving: a notice to those who can be told, or, when there is nobody, a
/// note kept in this wallet only (`keep`: in which conversation).
fn leave(args: &Value) -> Answer {
    let talk = Talk::read(args)?;
    let group = talk.seen(args)?;
    let to = group.recipients(&talk.own, &talk.usable, true);
    let mut members = group.members.clone();
    if to.is_empty() {
        if group.history.is_empty() { return Err("nobody"); }
        if group.unconfirmed || members.len() < 2 { members = vec![talk.own.clone(), group.history.clone()]; }
    }
    let keep = to.is_empty().then(|| (group.history.clone(), new_id(32)));
    let wire = Wire { group: group.id.clone(), name: group.name.clone(), members, id: new_id(16), text: NOTICE_TEXT.into(), kind: LEFT.into() };
    let mut letter = letter(&wire, to, true)?;
    if let Some(fields) = letter.as_object_mut() { fields.insert("keep".into(), keep.map_or(Value::Null, |(key, id)| json!({ "key": key, "id": id }))); }
    Ok(letter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    fn key(n: u8) -> String { format!("{n:02x}").repeat(32) }

    fn wire(kind: &str, id: u8, members: &[u8]) -> String {
        Wire { group: "ab".repeat(16), name: "Friends".into(), members: members.iter().map(|n| key(*n)).collect(), id: format!("{id:02x}").repeat(16), text: "hi".into(), kind: kind.into() }
            .text().unwrap_or_default()
    }

    /// The owner is 1; 2 and 3 are contacts, 3 cannot be written to.
    fn talk(messages: Value, choices: Value) -> Value {
        json!({ "own": npub_of_key(&[1; 32]), "contacts": [{ "key": key(2), "usable": true }, { "key": key(3), "usable": false }],
            "conversations": [{ "key": key(2), "messages": messages }], "choices": choices })
    }

    fn choice(members: &[u8], more: Value) -> Value {
        let mut one = json!({ "name": "Friends", "members": members.iter().map(|n| key(*n)).collect::<Vec<_>>(), "at": 5, "left": false, "told": [] });
        if let (Some(one), Some(more)) = (one.as_object_mut(), more.as_object()) { one.extend(more.clone()); }
        json!({ ("ab".repeat(16)): one })
    }

    fn with(mut args: Value, more: Value) -> Value {
        if let (Some(args), Some(more)) = (args.as_object_mut(), more.as_object()) { args.extend(more.clone()); }
        args
    }

    fn first(args: &Value) -> Value { ask("group.view", args.clone()).ok().and_then(|seen| seen.get(0).cloned()).unwrap_or(Value::Null) }

    #[test]
    fn a_message_goes_to_the_chosen_members_that_can_be_written_to() {
        let args = talk(json!([{ "dir": "out", "at": 5, "text": wire("", 1, &[1, 2, 3, 4]), "state": "relay_accepted" }]), choice(&[1, 2, 3, 4], json!({})));
        let seen = first(&args);
        assert_eq!((seen["can_write"].as_bool(), seen["missing"].clone(), seen["unknown"].clone()), (Some(true), json!([key(4)]), json!([npub_of_key(&[4; 32])])));
        let letter = ask("group.post", with(args.clone(), json!({ "group": seen["id"], "stamp": seen["stamp"], "text": " hello " }))).unwrap_or(Value::Null);
        assert_eq!((letter["to"].clone(), letter["targets"].clone(), letter["choice"].as_bool()), (json!([key(2)]), json!([key(2)]), Some(false)));
        assert_eq!(Wire::read(letter["words"].as_str().unwrap_or_default()).map(|wire| wire.text), Some("hello".into()));
        assert_eq!(ask("group.post", with(args.clone(), json!({ "group": seen["id"], "stamp": "[]", "text": "x" }))), Err("changed"), "another group than the one on the screen");
        assert_eq!(ask("group.post", with(args, json!({ "group": seen["id"], "stamp": seen["stamp"], "text": " " }))), Err("no_text"));
    }

    #[test]
    fn a_group_the_owner_did_not_agree_to_gets_nothing() {
        let args = talk(json!([{ "dir": "in", "at": 5, "text": wire("", 1, &[1, 2, 3]), "state": "received", "group_arrival": true }]), Value::Null);
        let seen = first(&args);
        assert_eq!((seen["review"].as_bool(), seen["can_write"].as_bool(), seen["unread"].as_u64()), (Some(true), Some(false), Some(1)));
        assert_eq!(ask("group.post", with(args.clone(), json!({ "group": seen["id"], "stamp": seen["stamp"], "text": "x" }))), Err("changed"));
        let edit = |more: Value| ask("group.edit", with(with(args.clone(), json!({ "group": seen["id"], "stamp": seen["stamp"], "name": "Friends", "shown": [key(2)] })), more));
        let letter = edit(json!({ "picked": [key(2)] })).unwrap_or(Value::Null);
        assert_eq!((letter["to"].clone(), letter["choice"].as_bool(), letter["targets"].clone()), (json!([key(2)]), Some(true), json!([])));
        assert_eq!(edit(json!({ "picked": [] })), Err("few"));
        assert_eq!(edit(json!({ "picked": [key(3)], "shown": [key(2), key(3)] })), Err("changed"), "the list of contacts is another one");
    }

    #[test]
    fn a_lost_copy_is_sent_again_under_its_own_number() {
        let words = wire("", 1, &[1, 2, 4]);
        let args = talk(json!([]), choice(&[1, 2, 4], json!({})));
        let seen = first(&args);
        let send = |again: Value| ask("group.post", with(args.clone(), json!({ "group": seen["id"], "stamp": seen["stamp"], "text": "hi", "again": again }))).unwrap_or(Value::Null);
        assert_eq!(send(json!({ "words": words, "missing": [key(2)] }))["words"].as_str(), Some(words.as_str()));
        assert_ne!(send(Value::Null)["words"].as_str(), Some(words.as_str()));
        // the journal remembers it too, across a restart
        let args = talk(json!([{ "dir": "out", "at": 6, "text": words, "state": "waiting" }]), choice(&[1, 2, 4], json!({ "pending": { "id": "01".repeat(16), "remaining": [key(2)] } })));
        assert_eq!(first(&args)["retry"], "hi");
    }

    #[test]
    fn leaving_tells_those_who_can_be_told_or_stays_in_this_wallet() {
        let args = talk(json!([{ "dir": "out", "at": 5, "text": wire("", 1, &[1, 2]), "state": "relay_accepted" }]), choice(&[1, 2], json!({})));
        let seen = first(&args);
        let letter = ask("group.leave", with(args, json!({ "group": seen["id"], "stamp": seen["stamp"] }))).unwrap_or(Value::Null);
        assert_eq!((letter["to"].clone(), letter["keep"].clone()), (json!([key(2)]), Value::Null));
        let args = talk(json!([{ "dir": "in", "at": 5, "text": wire("", 1, &[1, 2, 3]), "state": "received" }]), Value::Null);
        let seen = first(&args);
        let letter = ask("group.leave", with(args, json!({ "group": seen["id"], "stamp": seen["stamp"] }))).unwrap_or(Value::Null);
        assert_eq!((letter["to"].clone(), letter["keep"]["key"].clone(), letter["keep"]["id"].as_str().map(str::len)), (json!([]), json!(key(2)), Some(64)));
    }

    #[test]
    fn a_new_group_has_two_contacts_at_least_and_a_first_word() {
        let make = |picked: Value, text: &str| ask("group.create", json!({ "own": npub_of_key(&[1; 32]), "contacts": [{ "key": key(2), "usable": true }, { "key": key(3), "usable": true }],
            "shown": [key(2), key(3)], "picked": picked, "name": " Friends ", "text": text }));
        let letter = make(json!([key(2), key(3)]), "hi").unwrap_or(Value::Null);
        assert_eq!((letter["to"].clone(), letter["choice"].as_bool()), (json!([key(2), key(3)]), Some(true)));
        assert_eq!(Wire::read(letter["words"].as_str().unwrap_or_default()).map(|wire| (wire.name, wire.members.len())), Some(("Friends".into(), 3)));
        assert_eq!((make(json!([key(2)]), "hi"), make(json!([key(2), key(3)]), " "), make(json!([key(2), key(9)]), "hi")), (Err("few"), Err("no_text"), Err("changed")));
        assert_eq!(make(json!([key(2), key(3)]), &"я".repeat(1000)), Err("too_long"));
        assert_eq!(ask("group.marked", json!({ "texts": ["hi", wire("", 1, &[1, 2])] })), Ok(json!([false, true])));
    }
}
