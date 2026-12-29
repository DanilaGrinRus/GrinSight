//! Contact cards and requests to chat, as the wallet tells them. What is shown
//! as reviewed is only what this window knows whole: one field it cannot read
//! and nothing of the card is shown. The words are the window's; `card_ui` and
//! `chat_requests.rs` of the Slint window are the pattern.

use crate::calls::{address_view, flag, hex, list, shown, text, Answer};
use crate::contact_card::{self, nostr_public_key, LINK_MAX};
use fly_safe_display::{address, foreign_line, foreign_text, Shown};
use serde_json::{json, Value};

const PREFIX: &str = "grinsight:contact?v=2&d=";
const NAME: usize = 64;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let testnet = || match text(args, "network")? { "main" => Ok(false), "test" => Ok(true), _ => Err("network_unknown") };
    let said = || args.get("answer").ok_or("bad_call");
    match name {
        "read" => read(text(args, "text")?, testnet()?),
        "review" => review(said()?, testnet()?, false).ok_or("card_unreadable"),
        "move" => movement(said()?, testnet()?).ok_or("card_unreadable"),
        // an ordinary card with a code for so many requests, as the wallet issued it
        "limited" => {
            let issued = said()?.get("issued").ok_or("card_unavailable")?;
            let code = issued.get("code").and_then(Value::as_str).filter(|code| token(code)).ok_or("card_unavailable")?;
            let card = contact_card::card_text(text(args, "name")?, text(args, "npub")?, text(args, "address")?, testnet()?).ok_or("card_unavailable")?;
            let link = format!("{card}&invite={code}");
            // what cannot be read back is not given out
            if contact_card::paste(&link, testnet()?).ok().and_then(|card| card.invite).as_deref() != Some(code) { return Err("card_unavailable"); }
            Ok(json!(link))
        }
        "mine" => mine(said()?, flag(args, "public")).ok_or("card_unavailable"),
        "given" => Ok(given(said()?).ok_or("card_unavailable")?),
        "people" => people(said()?).ok_or("card_unreadable"),
        "routes" => routes(said()?, text(args, "id")?).ok_or("card_unreadable"),
        "requests" => Ok(requests(said()?)),
        _ => Err("unknown_call"),
    }
}

fn key(value: &Value, field: &str) -> Option<String> {
    value.get(field)?.as_str().filter(|s| is_key(s)).map(str::to_owned)
}

fn is_key(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')) }

fn token(s: &str) -> bool { s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')) }

/// A signed name with nothing hidden in it. Two alphabets are only pointed at.
fn name(value: &Value) -> Option<Shown> {
    let label = foreign_line(value.as_str()?, NAME);
    (!label.changed && !label.cut && !label.text.trim().is_empty()).then_some(label)
}

fn relay(url: &Value) -> Option<&str> {
    url.as_str().filter(|url| url.starts_with("wss://") && url.bytes().all(|b| b.is_ascii_graphic()))
}

/// Which card a pasted text is. A signed one is never read as an old one: it
/// is given to the wallet whole, which checks the signature.
fn read(text: &str, testnet: bool) -> Answer {
    let text = text.trim();
    let signed = text.strip_prefix("grinsight://contact?v=2&d=").map(|data| format!("{PREFIX}{data}"))
        .or_else(|| (text.contains("grinsight:contact?v=2") || text.contains("grinsight://contact?v=2")).then(|| text.to_owned()));
    if let Some(link) = signed {
        if !link.starts_with(PREFIX) || link.len() > LINK_MAX || !link.bytes().all(|b| b.is_ascii_graphic()) { return Err("not_a_card"); }
        return Ok(json!({ "signed": link }));
    }
    let card = contact_card::paste(text, testnet).map_err(|error| match error {
        contact_card::Error::OtherNetwork => "other_network",
        contact_card::Error::Invalid => "not_a_card",
    })?;
    let public = card.public_key().ok_or("not_a_card")?;
    // the wallet keeps 64 bytes of a name; the owner can edit what is left
    let mut name = card.name.unwrap_or_default();
    while name.len() > NAME { name.pop(); }
    Ok(json!({ "npub": card.key, "key": hex(&public), "name": name, "invite": card.invite,
        "address": card.address.as_deref().map(address_view) }))
}

/// `host.contact_v2.preview`. The signature is valid; who holds the key is
/// what the six words are for.
fn review(card: &Value, testnet: bool, moving: bool) -> Option<Value> {
    let network = if testnet { "test" } else { "main" };
    if card.get("version")?.as_u64()? != 2 || card.get("network")?.as_str()? != network
        || !card.get("signature_valid")?.as_bool()? || card.get("verified")?.as_bool()? || (card.get("move").is_some() && !moving)
    {
        return None;
    }
    let label = name(card.get("name")?)?;
    let serial = card.get("serial")?.as_str()?.parse::<u64>().ok()?;
    let npub = card.get("npub")?.as_str()?;
    nostr_public_key(npub)?;
    let relays = card.get("relays")?.as_array()?;
    if !(1..=3).contains(&relays.len()) { return None; }
    let relays = relays.iter().map(relay).collect::<Option<Vec<_>>>()?;
    let grin = match card.get("address")? {
        Value::Null => None,
        grin => Some(address(grin.as_str()?).ok().filter(|a| a.testnet == testnet)?.full),
    };
    let mut legacy = Vec::new();
    for row in card.get("legacy").map_or(Some(&[][..]), |rows| rows.as_array().map(Vec::as_slice))? {
        let channel = match row.get("transport")?.as_str()? { "nostr" => "Nostr", "glaux" => "GlauxMail", _ => return None };
        legacy.push(json!({ "channel": channel, "name": name(row.get("name")?)?.text }));
    }
    let same = legacy.len() == 1 && legacy.iter().all(|row| row.get("channel").and_then(Value::as_str) == Some("Nostr"));
    let merge = match (legacy.is_empty(), card.get("merge_token")) {
        (true, None) => String::new(),
        (false, Some(_)) => key(card, "merge_token")?,
        _ => return None,
    };
    Some(json!({
        "id": key(card, "id")?, "serial": serial.to_string(), "name": label.text, "mixed": label.mixed_scripts, "npub": npub,
        "glaux": key(card, "glaux")?, "i2p": card.get("i2p")?.as_bool()?, "relays": relays, "address": grin.as_deref().map(address_view),
        "invited": card.get("has_invitation").map_or(Some(false), Value::as_bool)?, "upgrade": card.get("upgrade_required")?.as_bool()?,
        "legacy": legacy, "same": same, "merge": merge, "saved": match card.get("saved") { None => Value::Null, Some(saved) => update(saved, serial)? },
    }))
}

/// What a card would change in a contact already saved.
fn update(saved: &Value, serial: u64) -> Option<Value> {
    let old = saved.get("serial")?.as_str()?.parse::<u64>().ok()?;
    let changed = saved.get("changed")?.as_array()?.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?;
    if !changed.iter().all(|item| matches!(*item, "name" | "nostr" | "relays" | "glaux" | "i2p" | "i2p_absent" | "grin" | "grin_absent")) { return None; }
    let order = saved.get("order")?.as_str()?;
    let fits = match order { "newer" => old < serial, "older" => old > serial, "same" => old == serial && changed.is_empty(), "conflict" => old == serial, _ => false };
    fits.then(|| json!({ "order": order, "serial": old.to_string(), "changed": changed, "checked": saved.get("checked").and_then(Value::as_bool),
        "rekeyed": changed.iter().any(|item| matches!(*item, "nostr" | "glaux")), "refused": matches!(order, "older" | "conflict") }))
        .filter(|_| saved.get("checked").is_some_and(Value::is_boolean))
}

/// A card with both signatures of a move: whose saved record it changes.
fn movement(card: &Value, testnet: bool) -> Option<Value> {
    let movement = card.get("move")?;
    let (from, to) = (key(movement, "from")?, key(movement, "to")?);
    let mut read = review(card, testnet, true)?;
    if from == to || movement.get("time")?.as_u64()? == 0 || read.get("id")?.as_str()? != to || !read.get("merge")?.as_str()?.is_empty() || read.get("upgrade")?.as_bool()? {
        return None;
    }
    let known = match movement.get("known")? {
        Value::Null => Value::Null,
        known => json!({ "name": name(known.get("name")?)?.text, "checked": known.get("checked")?.as_bool()? }),
    };
    read.as_object_mut()?.extend([("from".to_owned(), json!(from)), ("to".to_owned(), json!(to)), ("known".to_owned(), known)]);
    Some(read)
}

/// `host.contact_v2.show` and `.issue`: the owner's own card. A link is given
/// only with everything that belongs to it.
fn mine(card: &Value, public: bool) -> Option<Value> {
    let mode = card.get("mode")?.as_str().filter(|mode| matches!(*mode, "any" | "card" | "off"))?;
    let upgrade = card.get("upgrade_required")?.as_bool()?;
    let state = card.get("state")?.as_str()?;
    if matches!(state, "missing" | "full" | "revoked") { return Some(json!({ "state": state, "mode": mode, "upgrade": upgrade })); }
    if !matches!(state, "ready" | "changed") { return None; }
    let (i2p, grin) = (card.get("include_i2p")?.as_bool()?, card.get("include_grin")?.as_bool()?);
    let relays = card.get("relays")?.as_array()?.iter().map(relay).collect::<Option<Vec<_>>>()?;
    if (public && i2p) || !(1..=3).contains(&relays.len()) { return None; }
    let mut out = json!({ "state": state, "mode": mode, "upgrade": upgrade, "name": name(card.get("name")?)?.text, "i2p": i2p, "grin": grin, "relays": relays });
    if state == "changed" { return Some(out); }
    let link = card.get("link")?.as_str()?;
    let invited = card.get("has_invitation")?.as_bool()?;
    let url = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    let body = match (invited, link.strip_prefix(PREFIX)?.split_once("&i=")) {
        (true, Some((body, code))) if code.len() == 22 && url(code) => body,
        (false, None) => link.strip_prefix(PREFIX)?,
        _ => return None,
    };
    if upgrade || invited != (!public && mode == "card") || !url(body) || body.len() > 555 || link.len() > 604 { return None; }
    let fields = out.as_object_mut()?;
    if invited {
        if !flag(card, "unlimited") { return None; }
        fields.insert("handle".into(), json!(card.get("handle")?.as_str().filter(|h| token(h))?));
        fields.insert("previous_invalid".into(), json!(card.get("previous_invalid")?.as_bool()?));
    }
    fields.insert("link".into(), json!(link));
    Some(out)
}

/// `host.contact_v2.share`: the owner's card with a code for one person, or what
/// stands between the owner and a card.
fn given(answer: &Value) -> Option<Value> {
    let state = answer.get("state")?.as_str()?;
    if state != "ready" { return Some(json!({ "state": if matches!(state, "name" | "off" | "time" | "full") { state } else { "unavailable" } })); }
    let link = answer.get("link")?.as_str()?;
    let (body, code) = link.strip_prefix(PREFIX)?.split_once("&i=")?;
    let url = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    (url(body) && url(code) && code.len() == 22 && body.len() <= 555 && link.len() <= LINK_MAX)
        .then(|| json!({ "state": "ready", "link": link, "lasts": answer.get("lasts").and_then(Value::as_u64).unwrap_or(0) }))
}

fn person(row: &Value) -> Option<Value> {
    let serial = row.get("serial")?.as_str()?;
    if serial.parse::<u64>().ok()?.to_string() != serial { return None; }
    Some(json!({ "id": key(row, "id")?, "name": name(row.get("name")?)?.text, "serial": serial }))
}

fn people(answer: &Value) -> Option<Value> {
    let rows = answer.get("contacts")?.as_array()?;
    if rows.len() > 512 { return None; }
    let rows = rows.iter().map(person).collect::<Option<Vec<_>>>()?;
    let ids: std::collections::BTreeSet<_> = rows.iter().filter_map(|row| row.get("id")?.as_str()).collect();
    (ids.len() == rows.len()).then(|| json!({ "people": rows, "truncated": flag(answer, "truncated") }))
}

fn routes(answer: &Value, id: &str) -> Option<Value> {
    let mut read = person(answer)?;
    if read.get("id")?.as_str()? != id { return None; }
    let is = |field: &str| answer.get(field)?.as_bool();
    let (checked, glaux) = (is("checked")?, is("active_glaux")?);
    read.as_object_mut()?.extend([
        ("checked".to_owned(), json!(checked)), ("moved".to_owned(), json!(is("moved")? && !checked)), ("conflict".to_owned(), json!(is("conflict")?)),
        ("nostr".to_owned(), json!(key(answer, "nostr")?)), ("glaux".to_owned(), json!(key(answer, "glaux")?)),
        ("active_nostr".to_owned(), json!(is("active_nostr")?)), ("active_glaux".to_owned(), json!(glaux)),
        ("can_enable_glaux".to_owned(), json!(!glaux && is("can_enable_glaux").unwrap_or(false))),
    ]);
    Some(read)
}

/// `host.chat_requests`. A row that cannot be read is left out: what is shown
/// is acted on by its own id or its whole key, never by its place.
fn requests(status: &Value) -> Value {
    let peer = |value: &Value| nostr_public_key(value.as_str()?).map(|(npub, _)| npub);
    let line = |value: Option<&Value>, most: usize| shown(foreign_line(value.and_then(Value::as_str).unwrap_or_default(), most));
    let id = |row: &Value| row.get("id")?.as_str().filter(|id| token(id)).map(str::to_owned);
    let incoming: Vec<Value> = list(status, "incoming").iter().filter_map(|row| {
        let grin = match row.get("address").and_then(Value::as_str) { None | Some("") => Value::Null, Some(grin) => address_view(&address(grin).ok()?.full) };
        Some(json!({ "id": id(row)?, "npub": peer(row.get("npub")?)?, "name": line(row.get("name"), 40), "address": grin,
            "text": shown(foreign_text(row.get("text").and_then(Value::as_str).unwrap_or_default(), 200)) }))
    }).collect();
    let outgoing: Vec<Value> = list(status, "outgoing").iter().filter_map(|row| Some(json!({ "npub": peer(row.get("npub")?)?,
        "state": row.get("state")?.as_str().filter(|state| matches!(*state, "queued" | "sent" | "accepted"))? }))).collect();
    let cards: Vec<Value> = list(status, "introductions").iter().take(16).filter_map(|row| Some(json!({ "id": id(row)?,
        "reply": flag(row, "reply"), "name": name(row.get("name")?)?.text }))).collect();
    let line_of = |value: &Value| Some(foreign_line(value.as_str()?, 40).text).filter(|name| !name.trim().is_empty());
    // those who came by the owner's own link; an answer to the owner's request is no news
    let welcomed: Vec<Value> = list(status, "welcomed").iter().take(16).filter(|row| flag(row, "invited")).filter_map(|row| Some(json!({
        "key": key(row, "key")?, "name": line_of(row.get("name")?)? }))).collect();
    let doubts: Vec<Value> = list(status, "doubts").iter().take(16).filter_map(|row| {
        let people = row.get("people")?.as_array()?.iter()
            .map(|one| Some(json!({ "key": key(one, "key")?, "name": one.get("name").and_then(line_of), "held": flag(one, "held") }))).collect::<Option<Vec<_>>>()?;
        (people.len() > 1).then_some(())?;
        Some(json!({ "id": id(row)?, "people": people, "many": flag(row, "many") }))
    }).collect();
    json!({
        "welcomed": welcomed, "doubts": doubts,
        "ready": flag(status, "ready"), "mode": status.get("mode").and_then(Value::as_str).filter(|mode| matches!(*mode, "any" | "card" | "off")),
        "incoming": incoming, "outgoing": outgoing, "introductions": cards,
        "blocked": list(status, "blocked").iter().filter_map(peer).collect::<Vec<_>>(),
        "blocked_contacts": list(status, "blocked_contacts").iter().filter_map(Value::as_str).filter(|key| is_key(key)).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    const NPUB: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";

    fn card() -> Value {
        json!({ "version": 2, "network": "test", "signature_valid": true, "verified": false, "id": "a1".repeat(32), "glaux": "b2".repeat(32), "serial": "7",
            "name": "Anna", "npub": NPUB, "relays": ["wss://relay.example"], "address": null, "i2p": false, "has_invitation": true, "upgrade_required": false, "legacy": [] })
    }

    fn read_card(card: Value) -> Answer { ask("card.review", json!({ "network": "test", "answer": card })) }

    #[test]
    fn a_card_is_shown_whole_or_not_at_all() -> Result<(), &'static str> {
        let good = read_card(card())?;
        assert_eq!((good["name"].as_str(), good["invited"].as_bool(), &good["saved"], good["merge"].as_str()), (Some("Anna"), Some(true), &Value::Null, Some("")));
        for (field, value) in [("version", json!(3)), ("network", json!("main")), ("signature_valid", json!(false)), ("verified", json!(true)), ("id", json!("A1".repeat(32))),
            ("name", json!("An\u{202e}na")), ("name", json!(" ")), ("npub", json!("npub1x")), ("relays", json!([])), ("relays", json!(["http://a"])),
            ("address", json!("tgrin1x")), ("move", json!({})), ("merge_token", json!("c3".repeat(32))), ("saved", json!({}))] {
            let mut odd = card();
            odd[field] = value;
            assert_eq!(read_card(odd), Err("card_unreadable"), "{field}");
        }
        let mut linked = card();
        linked["legacy"] = json!([{ "transport": "nostr", "name": "Ann" }]);
        assert_eq!(read_card(linked.clone()), Err("card_unreadable"), "a link without its token");
        linked["merge_token"] = json!("c3".repeat(32));
        assert_eq!(read_card(linked)?["same"], true);
        Ok(())
    }

    #[test]
    fn an_update_says_what_it_changes_and_an_older_card_is_refused() -> Result<(), &'static str> {
        let with = |serial: &str, order: &str, changed: Value| {
            let mut next = card();
            next["saved"] = json!({ "serial": serial, "order": order, "checked": true, "changed": changed });
            read_card(next)
        };
        let newer = with("6", "newer", json!(["grin", "nostr"]))?;
        assert_eq!((newer["saved"]["rekeyed"].as_bool(), newer["saved"]["refused"].as_bool()), (Some(true), Some(false)));
        assert_eq!(with("9", "older", json!([]))?["saved"]["refused"], true);
        assert_eq!(with("7", "conflict", json!(["name"]))?["saved"]["refused"], true);
        for (serial, order, changed) in [("9", "newer", json!([])), ("7", "same", json!(["name"])), ("6", "newer", json!(["a_field_of_tomorrow"])), ("6", "sideways", json!([]))] {
            assert_eq!(with(serial, order, changed), Err("card_unreadable"), "{order}");
        }
        Ok(())
    }

    #[test]
    fn a_move_names_the_contact_it_changes() -> Result<(), &'static str> {
        let mut moved = card();
        moved["move"] = json!({ "from": "c3".repeat(32), "to": "a1".repeat(32), "time": 5, "known": { "name": "Old Anna", "checked": true } });
        let ask_move = |card: Value| ask("card.move", json!({ "network": "test", "answer": card }));
        assert_eq!(ask_move(moved.clone())?["known"], json!({ "name": "Old Anna", "checked": true }));
        let mut nobody = moved.clone();
        nobody["move"]["known"] = Value::Null;
        assert_eq!(ask_move(nobody)?["known"], Value::Null);
        moved["move"]["to"] = json!("d4".repeat(32));
        assert_eq!(ask_move(moved), Err("card_unreadable"));
        assert_eq!(ask_move(card()), Err("card_unreadable"));
        Ok(())
    }

    #[test]
    fn an_own_card_gives_a_link_only_with_its_code() -> Result<(), &'static str> {
        let ready = json!({ "state": "ready", "mode": "card", "upgrade_required": false, "has_invitation": true, "unlimited": true, "previous_invalid": false,
            "handle": "ab".repeat(16), "name": "Me", "include_grin": true, "include_i2p": false, "relays": ["wss://relay.example"],
            "link": format!("{PREFIX}abc&i={}", "x".repeat(22)) });
        let ask_mine = |card: &Value, public: bool| ask("card.mine", json!({ "answer": card, "public": public }));
        assert_eq!(ask_mine(&ready, false)?["handle"].as_str(), Some("ab".repeat(16).as_str()));
        assert_eq!(ask_mine(&ready, true), Err("card_unavailable"), "a public card has no code");
        for (field, value) in [("unlimited", json!(false)), ("handle", json!("x")), ("has_invitation", json!(false)), ("link", json!(format!("{PREFIX}abc"))), ("mode", json!("tomorrow"))] {
            let mut odd = ready.clone();
            odd[field] = value;
            assert_eq!(ask_mine(&odd, false), Err("card_unavailable"), "{field}");
        }
        assert_eq!(ask_mine(&json!({ "state": "missing", "mode": "card", "upgrade_required": false }), false)?["state"], "missing");
        Ok(())
    }

    #[test]
    fn a_link_for_one_person_is_shown_only_with_its_code() -> Result<(), &'static str> {
        let given = |answer: Value| ask("card.given", json!({ "answer": answer }));
        let link = format!("{PREFIX}abc&i={}", "x".repeat(22));
        assert_eq!(given(json!({ "state": "ready", "link": link, "lasts": 600 }))?, json!({ "state": "ready", "link": link, "lasts": 600 }));
        for bad in [format!("{PREFIX}abc"), format!("{PREFIX}abc&i=x"), format!("https://a/{link}"), format!("{PREFIX}a b&i={}", "x".repeat(22))] {
            assert_eq!(given(json!({ "state": "ready", "link": bad })), Err("card_unavailable"));
        }
        for (state, said) in [("name", "name"), ("off", "off"), ("time", "time"), ("full", "full"), ("of tomorrow", "unavailable")] {
            assert_eq!(given(json!({ "state": state }))?["state"], said);
        }
        Ok(())
    }

    #[test]
    fn those_who_came_and_those_in_doubt_are_named_plainly() {
        let read = requests(&json!({
            "welcomed": [{ "key": "a1".repeat(32), "name": "Bo\u{202e}ris", "invited": true }, { "key": "a1".repeat(32), "name": "Anna", "invited": false }, { "key": "x", "name": "C", "invited": true }],
            "doubts": [{ "id": "cd".repeat(16), "people": [{ "key": "a1".repeat(32), "name": "Boris" }, { "key": "b2".repeat(32), "name": null, "held": true }] },
                { "id": "ce".repeat(16), "people": [{ "key": "a1".repeat(32), "name": "Alone" }] }, { "id": "x" }],
        }));
        assert_eq!(read["welcomed"].as_array().map(Vec::len), Some(1));
        assert!(!read["welcomed"][0]["name"].as_str().unwrap_or("\u{202e}").contains('\u{202e}'));
        assert_eq!(read["doubts"], json!([{ "id": "cd".repeat(16), "many": false,
            "people": [{ "key": "a1".repeat(32), "name": "Boris", "held": false }, { "key": "b2".repeat(32), "name": null, "held": true }] }]));
    }

    #[test]
    fn a_pasted_signed_card_is_never_read_as_an_old_one() -> Result<(), &'static str> {
        let ask_read = |text: &str| ask("card.read", json!({ "network": "test", "text": text }));
        assert_eq!(ask_read(" grinsight://contact?v=2&d=abc ")?, json!({ "signed": format!("{PREFIX}abc") }));
        assert_eq!(ask_read("see grinsight:contact?v=2&d=abc"), Err("not_a_card"));
        let old = ask_read(&format!("grinsight:contact?v=1&n=Anna&k={NPUB}&invite={}", "ab".repeat(16)))?;
        assert_eq!((old["name"].as_str(), old["npub"].as_str(), old["invite"].as_str().map(str::len)), (Some("Anna"), Some(NPUB), Some(32)));
        assert_eq!(ask_read("hello"), Err("not_a_card"));
        Ok(())
    }

    #[test]
    fn a_card_with_a_code_reads_back() {
        let made = |code: &str| ask("card.limited", json!({ "network": "main", "name": "Ada", "npub": fly_safe_display::npub_of_key(&[1; 32]), "address": "", "answer": { "issued": { "id": "x", "code": code } } }));
        let code = "ab".repeat(16);
        let link = made(&code).unwrap_or(Value::Null);
        assert_eq!(ask("card.read", json!({ "network": "main", "text": link })).map(|card| card["invite"].clone()), Ok(json!(code)));
        assert_eq!(made("short"), Err("card_unavailable"));
    }

    #[test]
    fn requests_are_cleaned_and_unreadable_ones_left_out() -> Result<(), &'static str> {
        let id = "ab".repeat(16);
        let status = json!({ "ready": true, "mode": "card", "incoming": [{ "id": id, "npub": NPUB, "name": "An\u{202e}na", "text": "hi", "address": "" },
            { "id": "1", "npub": NPUB }, { "id": id, "npub": "npub1x" }], "outgoing": [{ "npub": NPUB, "state": "sent" }, { "npub": NPUB, "state": "tomorrow" }],
            "introductions": [{ "id": id, "reply": true, "name": "Bob" }], "blocked": [NPUB, "x"], "blocked_contacts": ["a1".repeat(32), "x"] });
        let read = ask("card.requests", json!({ "answer": status }))?;
        let count = |field: &str| read[field].as_array().map(Vec::len);
        assert_eq!((count("incoming"), count("outgoing"), count("introductions"), count("blocked"), count("blocked_contacts")), (Some(1), Some(1), Some(1), Some(1), Some(1)));
        assert_eq!((read["incoming"][0]["name"]["text"].as_str(), read["incoming"][0]["name"]["changed"].as_bool()), (Some("Anna"), Some(true)));
        assert_eq!(ask("card.requests", json!({ "answer": {} }))?["mode"], Value::Null);
        Ok(())
    }

    #[test]
    fn a_saved_person_is_read_by_the_id_that_was_asked_for() -> Result<(), &'static str> {
        let id = "a1".repeat(32);
        let row = json!({ "id": id, "name": "Anna", "serial": "7", "checked": false, "moved": true, "conflict": false, "nostr": "b2".repeat(32), "glaux": "c3".repeat(32),
            "active_nostr": true, "active_glaux": false, "can_enable_glaux": true });
        let read = ask("card.routes", json!({ "answer": row, "id": id }))?;
        assert_eq!((read["moved"].as_bool(), read["can_enable_glaux"].as_bool()), (Some(true), Some(true)));
        assert_eq!(ask("card.routes", json!({ "answer": row, "id": "d4".repeat(32) })), Err("card_unreadable"));
        assert_eq!(ask("card.people", json!({ "answer": { "contacts": [row, row] } })), Err("card_unreadable"), "one person twice");
        Ok(())
    }
}
