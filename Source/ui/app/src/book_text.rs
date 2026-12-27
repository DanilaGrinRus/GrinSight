//! The text of a contact book: its lines read and written, the same for every
//! window. No words for the owner, no wallet and no file.

use crate::contact_card::{book_card, nostr_public_key, paste, Error};
use fly_safe_display::{address, key_of_address};
use serde_json::{json, Value};
use zeroize::Zeroizing;

pub(crate) const HEADER: &str = "grinsight-book 1";
pub(crate) const SEALED: &str = "grinsight-book-sealed 1";
/// The most text sealed in one request to the wallet process.
pub(crate) const PIECE: usize = 90 * 1024;
/// The most archived messages, and of their text, in one request.
pub(crate) const BATCH: usize = 100;
pub(crate) const BATCH_BYTES: usize = 120 * 1024;
/// Why a text is not a book. A line is named by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bad {
    Line(usize),
    Network(usize),
    Nothing,
    Many,
    OnlySettings,
}

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

fn is_id(text: &str) -> bool { text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) }

/// One line of a conversation in a book.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) npub: String,
    pub(crate) out: bool,
    pub(crate) at: u64,
    pub(crate) id: String,
    pub(crate) text: String,
}

/// What a book holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Book {
    pub(crate) cards: Vec<Value>,
    /// Position of the optional owner's card. The label alone proves no ownership.
    pub(crate) self_card: Option<usize>,
    pub(crate) messages: Vec<Kept>,
    /// Payments of the conversations, kept as lines of them.
    pub(crate) payments: Vec<Kept>,
    /// The owner's message key, in a sealed book only, to carry
    /// the profile to another device.
    pub(crate) key: Option<Zeroizing<String>>,
    /// The wallet's settings, `name=value` as in its settings file.
    pub(crate) settings: Vec<String>,
}

/// The line of a book that carries one setting of the wallet.
pub(crate) const SETTING_LINE: &str = "set ";

/// The line of a book that carries the owner's message key.
pub(crate) const KEY_LINE: &str = "key ";

/// An id for a line that has none of its own (a payment): the same for the
/// same line, so that bringing a book twice keeps it once. Not a secret and
/// not a proof of anything.
pub(crate) fn line_id(npub: &str, out: bool, at: u64, text: &str) -> String {
    let mut id = String::with_capacity(64);
    for round in 0u64..4 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ round.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut eat = |bytes: &[u8]| for b in bytes { h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3); };
        eat(npub.as_bytes());
        eat(&[u8::from(out)]);
        eat(&at.to_le_bytes());
        eat(text.as_bytes());
        id.push_str(&format!("{h:016x}"));
    }
    id
}

pub(crate) fn kept_line(tag: char, m: &Kept) -> Option<String> {
    let text = serde_json::to_string(&m.text).ok()?;
    let dir = if m.out { 'o' } else { 'i' };
    Some(match tag {
        'm' => format!("m {} {dir} {} {} {text}", m.npub, m.at, m.id),
        _ => format!("p {} {dir} {} {text}", m.npub, m.at),
    })
}

pub(crate) fn read_kept(tag: char, rest: &str) -> Option<Kept> {
    let mut parts = rest.splitn(if tag == 'm' { 5 } else { 4 }, ' ');
    let npub = nostr_public_key(parts.next()?)?.0;
    let out = match parts.next()? { "o" => true, "i" => false, _ => return None };
    let at = parts.next()?.parse().ok()?;
    let id = if tag == 'm' { Some(parts.next()?.to_owned()) } else { None };
    let text: String = serde_json::from_str(parts.next()?).ok()?;
    if text.is_empty() || id.as_ref().is_some_and(|id| !is_id(id)) {
        return None;
    }
    let id = id.unwrap_or_else(|| line_id(&npub, out, at, &text));
    Some(Kept { npub, out, at, id, text })
}

/// The open text of a book as what it holds. A line that is not of a book
/// is named by its number.
pub(crate) fn read(text: &str, testnet: bool, setting_ok: fn(&str) -> bool) -> Result<Book, Bad> {
    let mut book = Book::default();
    for (line, row) in text.lines().map(str::trim).enumerate() {
        if row.is_empty() || row == HEADER {
            continue;
        }
        let at = line.saturating_add(1);
        let broken = || Bad::Line(at);
        if let Some(rest) = row.strip_prefix("m ") {
            book.messages.push(read_kept('m', rest).ok_or_else(broken)?);
            continue;
        }
        if let Some(rest) = row.strip_prefix("p ") {
            book.payments.push(read_kept('p', rest).ok_or_else(broken)?);
            continue;
        }
        if let Some(rest) = row.strip_prefix(SETTING_LINE) {
            let rest = rest.trim();
            if !setting_ok(rest) || book.settings.len() >= 64 {
                return Err(broken());
            }
            book.settings.push(rest.to_owned());
            continue;
        }
        if let Some(rest) = row.strip_prefix(KEY_LINE) {
            let rest = rest.trim();
            if !rest.starts_with("nsec1") || rest.len() > 100 || book.key.is_some() {
                return Err(broken());
            }
            book.key = Some(Zeroizing::new(rest.to_owned()));
            continue;
        }
        let card = match row.strip_prefix("self ") {
            Some(own) => {
                if book.self_card.replace(book.cards.len()).is_some() {
                    return Err(broken());
                }
                paste(own, testnet)
            }
            None => book_card(row.strip_prefix("chat-only ").unwrap_or(row), testnet),
        }.map_err(|e| match e {
            Error::OtherNetwork => Bad::Network(at),
            Error::Invalid => broken(),
        })?;
        let mut params = json!({ "npub": card.key });
        if let Some(fields) = params.as_object_mut() {
            if row.starts_with("chat-only ") {
                fields.insert("chat_only".into(), json!(true));
            }
            if let Some(name) = card.name {
                fields.insert("name".into(), json!(name));
            }
            if let Some(grin) = card.address.as_deref() {
                let key = address(grin).ok().and_then(|a| key_of_address(&a)).ok_or_else(broken)?;
                fields.insert("address".into(), json!(hex(&key)));
            }
        }
        book.cards.push(params);
    }
    if book.cards.is_empty() && book.messages.is_empty() && book.payments.is_empty() && book.key.is_none() && book.settings.is_empty() {
        return Err(Bad::Nothing);
    }
    if book.cards.len() > 501 {
        return Err(Bad::Many);
    }
    Ok(book)
}

// Importing contacts grants no authority over payment preferences, even for sealed books.
pub(crate) fn read_for_import(text: &str, testnet: bool, import_settings: bool, setting_ok: fn(&str) -> bool) -> Result<Book, Bad> {
    let mut book = read(text, testnet, setting_ok)?;
    if !import_settings {
        book.settings.clear();
        if book.cards.is_empty() && book.messages.is_empty() && book.payments.is_empty() && book.key.is_none() {
            return Err(Bad::OnlySettings);
        }
    }
    // A book is history. A group envelope (including one marked outgoing)
    // cannot be allowed to set the roster, impersonate a local edit or leave.
    for item in book.messages.iter_mut().chain(&mut book.payments) {
        if let Some(group) = fly_ui_rules::group::Wire::read(&item.text) {
            item.text = format!("[{}] {}", group.name, group.text);
        }
    }
    Ok(book)
}

/// Text cut into pieces of whole lines, none over [`PIECE`]. A piece is
/// given its room at once and never grows: the text may hold the message key.
pub(crate) fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let whole = line.len().saturating_add(1);
        if !out.last().is_some_and(|piece| piece.len().saturating_add(whole) <= PIECE) {
            out.push(String::with_capacity(PIECE.min(text.len().saturating_add(1)).max(whole)));
        }
        if let Some(piece) = out.last_mut() { piece.push_str(line); piece.push('\n'); }
    }
    out
}

/// The archived messages of one contact, cut into requests the wallet takes.
pub(crate) fn batches(items: &[&Kept]) -> Vec<Vec<Value>> {
    let mut out: Vec<Vec<Value>> = Vec::new();
    let mut bytes = 0usize;
    for m in items {
        if out.last().is_none_or(|batch| batch.len() >= BATCH || bytes.saturating_add(m.text.len()) > BATCH_BYTES) {
            out.push(Vec::new());
            bytes = 0;
        }
        bytes = bytes.saturating_add(m.text.len());
        if let Some(batch) = out.last_mut() { batch.push(json!({ "id": m.id, "dir": if m.out { "out" } else { "in" }, "at": m.at, "text": m.text })); }
    }
    out
}
