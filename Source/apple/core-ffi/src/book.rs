//! The contact book as a file: its text made and read by the code of the Slint
//! window. Sealing, opening and saving a contact are the wallet's.

use crate::book_text::{self, Bad, Kept, HEADER, SEALED};
use crate::calls::{flag, list, text, Answer};
use crate::contact_card::{book_card_text, card_text, nostr_public_key};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let testnet = || match text(args, "network")? { "main" => Ok(false), "test" => Ok(true), _ => Err("network_unknown") };
    match name {
        "write" => write(args, testnet()?),
        // the parts of a sealed book, in order; null for an open one
        "sealed" => {
            let said = text(args, "text")?.trim_start();
            Ok(if said.starts_with(SEALED) { json!(said.lines().map(str::trim).filter(|line| !line.is_empty()).skip(1).collect::<Vec<_>>()) } else { Value::Null })
        }
        // `head` and the sealed pieces as one file
        "join" => Ok(json!(std::iter::once(SEALED).chain(list(args, "pieces").iter().filter_map(Value::as_str)).fold(String::new(), |file, line| file + line + "\n"))),
        "read" => read(args, testnet()?),
        _ => Err("unknown_call"),
    }
}

fn said<'a>(row: &'a Value, key: &str) -> &'a str { row.get(key).and_then(Value::as_str).unwrap_or_default() }

/// `own`: the owner's card, when it goes along. `contacts`: each with its
/// messages as the wallet lists them and its payments as lines of the screen.
/// The text comes in pieces that the wallet can seal one by one.
fn write(args: &Value, testnet: bool) -> Answer {
    let mut book = format!("{HEADER}\n");
    if let Some(own) = args.get("own").filter(|own| own.is_object()) {
        let card = card_text(said(own, "name"), said(own, "npub"), said(own, "address"), testnet).ok_or("own_card")?;
        book.push_str(&format!("self {card}\n"));
    }
    let contacts = list(args, "contacts");
    for contact in contacts {
        let card = book_card_text(said(contact, "name"), said(contact, "npub"), said(contact, "address"), testnet).ok_or("contact")?;
        // an introduction for messages only must not come back as an ordinary contact
        book.push_str(&format!("{}{card}\n", if flag(contact, "chat_only") { "chat-only " } else { "" }));
    }
    for (tag, key) in [('m', "messages"), ('p', "payments")] {
        for contact in contacts {
            for row in list(contact, key) {
                // what was never delivered is not part of the conversation
                if said(row, "state") == "expired" { continue; }
                let Some(at) = row.get("at").and_then(Value::as_u64) else { continue };
                let kept = Kept { npub: said(contact, "npub").into(), out: said(row, "dir") == "out", at, id: said(row, "id").into(), text: said(row, "text").into() };
                if let Some(line) = book_text::kept_line(tag, &kept) { book.push_str(&line); book.push('\n'); }
            }
        }
    }
    Ok(json!({ "pieces": book_text::pieces(&book) }))
}

/// `shown`: contacts whose payments this wallet shows by itself; the lines of
/// those payments are not needed. Settings are counted and not taken.
fn read(args: &Value, testnet: bool) -> Answer {
    let settings = |_: &str| true;
    let text = text(args, "text")?;
    let bad = |bad: Bad| match bad { Bad::Line(_) => "book_line", Bad::Network(_) => "other_network", Bad::Nothing | Bad::OnlySettings => "book_empty", Bad::Many => "book_full" };
    let count = book_text::read(text, testnet, settings).map_err(bad)?.settings.len();
    let book = book_text::read_for_import(text, testnet, false, settings).map_err(bad)?;
    let shown: Vec<&str> = list(args, "shown").iter().filter_map(Value::as_str).collect();
    let mut threads: BTreeMap<String, Vec<&Kept>> = BTreeMap::new();
    for (item, payment) in book.messages.iter().map(|m| (m, false)).chain(book.payments.iter().map(|p| (p, true))) {
        let Some((_, key)) = nostr_public_key(&item.npub) else { continue };
        let key: String = key.iter().map(|b| format!("{b:02x}")).collect();
        if payment && shown.contains(&key.as_str()) { continue; }
        threads.entry(key).or_default().push(item);
    }
    Ok(json!({ "cards": book.cards, "own": book.self_card, "key": book.key.as_ref().map(|key| key.as_str()), "settings": count,
        "threads": threads.iter().map(|(key, items)| json!({ "key": key, "batches": book_text::batches(items) })).collect::<Vec<_>>() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;
    const NPUB: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";

    #[test]
    fn a_book_comes_back_as_it_was_written() -> Result<(), Box<dyn std::error::Error>> {
        let id = "ab".repeat(32);
        let made = ask("book.write", json!({ "network": "main", "own": null, "contacts": [{ "name": "Ada", "npub": NPUB, "address": "", "chat_only": true,
            "messages": [{ "id": id, "dir": "in", "at": 5, "text": "two\nlines" }, { "id": id, "dir": "out", "at": 6, "text": "lost", "state": "expired" }],
            "payments": [{ "dir": "out", "at": 7, "text": "You sent 1 GRIN" }] }] }))?;
        let text: String = list(&made, "pieces").iter().filter_map(Value::as_str).collect();
        let see = |shown: Value| ask("book.read", json!({ "network": "main", "text": text, "shown": shown }));
        let read = see(json!([]))?;
        assert_eq!((&read["cards"][0]["name"], &read["cards"][0]["chat_only"], &read["key"]), (&json!("Ada"), &json!(true), &Value::Null));
        let items = |read: &Value| read["threads"][0]["batches"][0].as_array().map(Vec::len);
        assert_eq!(items(&read), Some(2), "a message and a payment, not the one that was never delivered");
        assert_eq!(items(&see(json!([read["threads"][0]["key"]]))?), Some(1));
        assert_eq!(ask("book.sealed", json!({ "text": text })), Ok(Value::Null));
        let file = ask("book.join", json!({ "pieces": ["one", "two"] }))?;
        assert_eq!(ask("book.sealed", json!({ "text": file })), Ok(json!(["one", "two"])));
        assert_eq!(ask("book.read", json!({ "network": "main", "text": "m nonsense" })), Err("book_line"));
        assert_eq!(ask("book.read", json!({ "network": "main", "text": "set delivery=hand" })), Err("book_empty"), "settings alone are nothing to take");
        Ok(())
    }
}
