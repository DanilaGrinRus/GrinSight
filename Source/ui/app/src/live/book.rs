//! 0.5.2: the owner's contact book as a file, and back.
//!
//! The book is text, a line a thing: the cards of the contacts, optionally
//! the owner's own card, and optionally the conversations - the messages and
//! the payments shown among them. With a password the text is sealed by the
//! wallet process in pieces; without one it is written as it is. Bringing a
//! book back adds the contacts the wallet does not have and keeps the
//! messages as "from the archive": they are shown, never sent.
use super::*;
use crate::contact_card::{book_card, book_card_text, card_text, nostr_public_key, paste, Error};

const HEADER: &str = "grinsight-book 1";
const SEALED: &str = "grinsight-book-sealed 1";
/// The most text sealed in one request to the wallet process.
const PIECE: usize = 90 * 1024;
/// The most archived messages, and of their text, in one request.
const BATCH: usize = 100;
const BATCH_BYTES: usize = 120 * 1024;
/// The largest book taken back.
const MAX_BOOK: usize = 16 * 1024 * 1024;

/// One line of a conversation in a book.
#[derive(Debug, PartialEq, Eq)]
struct Kept {
    npub: String,
    out: bool,
    at: u64,
    id: String,
    text: String,
}

/// What a book holds.
#[derive(Debug, Default, PartialEq, Eq)]
struct Book {
    cards: Vec<Value>,
    /// Position of the optional owner's card. The label alone proves no ownership.
    self_card: Option<usize>,
    messages: Vec<Kept>,
    /// Payments of the conversations, kept as lines of them.
    payments: Vec<Kept>,
    /// 0.5.3 (D3): the owner's message key, in a sealed book only, to carry
    /// the profile to another device.
    key: Option<Zeroizing<String>>,
    /// 0.5.3B: the wallet's settings, `name=value` as in its settings file.
    settings: Vec<String>,
}

/// 0.5.3B: the line of a book that carries one setting of the wallet.
const SETTING_LINE: &str = "set ";

/// What one save of a book holds.
struct Save {
    contacts: bool,
    messages: bool,
    include_address: bool,
    password: Zeroizing<String>,
    verify_wallet: bool,
    key: bool,
    wallet_password: Zeroizing<String>,
    settings: Vec<String>,
}

/// The line of a book that carries the owner's message key.
const KEY_LINE: &str = "key ";

/// An id for a line that has none of its own (a payment): the same for the
/// same line, so that bringing a book twice keeps it once. Not a secret and
/// not a proof of anything.
fn line_id(npub: &str, out: bool, at: u64, text: &str) -> String {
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

fn kept_line(tag: char, m: &Kept) -> Option<String> {
    let text = serde_json::to_string(&m.text).ok()?;
    let dir = if m.out { 'o' } else { 'i' };
    Some(match tag {
        'm' => format!("m {} {dir} {} {} {text}", m.npub, m.at, m.id),
        _ => format!("p {} {dir} {} {text}", m.npub, m.at),
    })
}

fn read_kept(tag: char, rest: &str) -> Option<Kept> {
    let mut parts = rest.splitn(if tag == 'm' { 5 } else { 4 }, ' ');
    let npub = nostr_public_key(parts.next()?)?.0;
    let out = match parts.next()? { "o" => true, "i" => false, _ => return None };
    let at = parts.next()?.parse().ok()?;
    let id = if tag == 'm' { Some(parts.next()?.to_owned()) } else { None };
    let text: String = serde_json::from_str(parts.next()?).ok()?;
    if text.is_empty() || id.as_ref().is_some_and(|id| hex32(id).is_none()) {
        return None;
    }
    let id = id.unwrap_or_else(|| line_id(&npub, out, at, &text));
    Some(Kept { npub, out, at, id, text })
}

/// The open text of a book as what it holds. A line that is not of a book
/// is named by its number.
fn read(text: &str, testnet: bool) -> Result<Book, String> {
    let mut book = Book::default();
    for (line, row) in text.lines().map(str::trim).enumerate() {
        if row.is_empty() || row == HEADER {
            continue;
        }
        let at = line.saturating_add(1).to_string();
        let broken = || fill(tr("Line {}: this is not a line of a contact book", "Строка {}: это не строка книги контактов"), &[&at]);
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
            if !crate::backup_setting_ok(rest) || book.settings.len() >= 64 {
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
            Error::OtherNetwork => fill(tr("Line {}: the address is of the other network", "Строка {}: адрес из другой сети"), &[&at]),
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
        return Err(tr("There is no contact card in the text", "В тексте нет ни одной карточки контакта").into());
    }
    if book.cards.len() > 501 {
        return Err(tr("At most 500 contacts at once", "Не больше 500 контактов за раз").into());
    }
    Ok(book)
}

// Importing contacts grants no authority over payment preferences, even for sealed books.
fn read_for_import(text: &str, testnet: bool, import_settings: bool) -> Result<Book, String> {
    let mut book = read(text, testnet)?;
    if !import_settings {
        book.settings.clear();
        if book.cards.is_empty() && book.messages.is_empty() && book.payments.is_empty() && book.key.is_none() {
            return Err(tr("No settings selected", "Настройки не выбраны").into());
        }
    }
    // A book is history. A group envelope (including one marked outgoing)
    // cannot be allowed to set the roster, impersonate a local edit or leave.
    for item in book.messages.iter_mut().chain(&mut book.payments) {
        if let Some(group) = super::groups::Wire::read(&item.text) {
            item.text = format!("[{}] {}", group.name, group.text);
        }
    }
    Ok(book)
}

/// Text cut into pieces of whole lines, none over [`PIECE`]. A piece is
/// given its room at once and never grows: the text may hold the message key.
fn pieces(text: &str) -> Vec<String> {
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

/// `part` added to a text that may hold the message key. A `String` that
/// grows hands its old bytes back to the allocator as they were; here the
/// old text is wiped before it is let go.
fn add(text: &mut Zeroizing<String>, part: &str) {
    let need = text.len().saturating_add(part.len());
    if need > text.capacity() {
        let mut grown = Zeroizing::new(String::with_capacity(need.max(text.capacity().saturating_mul(2))));
        grown.push_str(text);
        std::mem::swap(text, &mut grown);
    }
    text.push_str(part);
}

fn seal(client: &Client, text: &str, password: &str) -> Result<String, CallError> {
    // 0.5.4A (audit 23 A5): the text may hold the message key. Its pieces
    // are wiped, and each goes into the request line as a secret does.
    let parts: Vec<Zeroizing<String>> = pieces(text).into_iter().map(Zeroizing::new).collect();
    let mut out = String::from(SEALED);
    out.push('\n');
    for (index, part) in parts.iter().enumerate() {
        let last = index.saturating_add(1) == parts.len();
        let reply = client.call_secrets("host.book.seal", json!({ "index": index, "last": last }), &[("text", part), ("password", password)], SLOW)?;
        out.push_str(reply.get("piece").and_then(Value::as_str).ok_or(CallError::Gone)?);
        out.push('\n');
    }
    Ok(out)
}

fn unseal(client: &Client, text: &str, password: &str) -> Result<String, CallError> {
    let parts: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).skip(1).collect();
    // 0.5.4A (audit 23 A5): the opened text may hold the message key. It
    // is wiped in each answer, and if it is let go here.
    let mut out = Zeroizing::new(String::with_capacity(text.len()));
    for (index, part) in parts.iter().enumerate() {
        let last = index.saturating_add(1) == parts.len();
        let mut reply = client.call_secret("host.book.open", json!({ "piece": part, "index": index, "last": last }), "password", password, SLOW)?;
        let Some(Value::String(opened)) = reply.get_mut("text") else { return Err(CallError::Gone) };
        add(&mut out, opened);
        opened.zeroize();
    }
    Ok(std::mem::take(&mut *out))
}

fn book_words(error: &CallError) -> String {
    match error {
        CallError::Rpc { name, .. } if name == "book_password" => tr("The password of the file did not fit, or the file was changed", "Пароль файла не подошёл, или файл изменён").into(),
        CallError::Rpc { name, .. } if name == "book_file" => tr("This is not a sealed contact book", "Это не запечатанная книга контактов").into(),
        other => say(other),
    }
}

/// What became of a message key that a book carried.
enum KeyCame {
    None,
    Waiting,
    Taken,
}

/// Use the identity actually active after the import. A previous UI snapshot
/// may name a different key, including a genuine contact of the restored book.
fn prepare_contacts(
    book: &mut Book,
    sealed: bool,
    take_key: bool,
    identity: impl FnOnce(Option<&str>) -> Result<Value, CallError>,
) -> Result<KeyCame, String> {
    if !sealed && book.key.is_some() {
        return Err(tr("A message key may only come in a sealed book", "Ключ сообщений принимается только из запечатанной книги").into());
    }
    let too_many = || tr("At most 500 contacts at once", "Не больше 500 контактов за раз").to_owned();
    if book.cards.len() > 500 && book.key.is_some() && book.self_card.is_none() {
        return Err(too_many());
    }
    let key = book.key.take();
    let status = match (&key, take_key) {
        (None, _) => KeyCame::None,
        (Some(_), true) => KeyCame::Taken,
        (Some(_), false) => {
            // Defer this card together with its key. Adding it as a contact
            // now would prevent the user from installing the key on retry.
            if let Some(index) = book.self_card.take() {
                book.cards.remove(index);
            }
            KeyCame::Waiting
        }
    };
    if book.cards.is_empty() && !matches!(status, KeyCame::Taken) {
        return Ok(status);
    }
    let active = identity(key.as_deref().filter(|_| take_key).map(String::as_str))
        .map_err(|e| super::messages::key_words(&e))?;
    drop(key);
    match active.get("npub").and_then(Value::as_str).and_then(nostr_public_key) {
        Some((own, _)) => book.cards.retain(|card| card.get("npub").and_then(Value::as_str) != Some(own.as_str())),
        None if !matches!(status, KeyCame::Taken) && active.get("public") == Some(&Value::Null) => {}
        None => return Err(say(&CallError::Gone)),
    }
    if book.cards.len() > 500 {
        return Err(too_many());
    }
    Ok(status)
}

/// Why an import stopped, and, when the wallet's message key was replaced
/// before it stopped, that it was and how many contacts came in.
fn after_key(replaced: bool, why: String, added: usize) -> String {
    if !replaced {
        return why;
    }
    format!("{why} {}", fill(
        tr("The message key from the book has already replaced this wallet's message key. Contacts added: {}.",
            "Ключ сообщений этого кошелька уже заменён ключом из книги. Контактов добавлено: {}."),
        &[&added.to_string()]))
}

fn fail(app: &App, why: String) {
    app.set_contact_book_busy(false);
    app.set_contact_book_good(false);
    app.set_contact_book_note(why.into());
}

/// The archived messages of one contact, in requests the wallet takes.
fn archive(key: &str, items: &[&Kept], mut call: impl FnMut(Value) -> Result<Value, CallError>) -> Result<u64, CallError> {
    let mut added = 0u64;
    let mut batch: Vec<Value> = Vec::new();
    let mut bytes = 0usize;
    let mut send = |batch: &mut Vec<Value>| -> Result<(), CallError> {
        if batch.is_empty() { return Ok(()); }
        let reply = call(json!({ "key": key, "items": std::mem::take(batch) }))?;
        let count = reply.get("added").and_then(Value::as_u64).ok_or(CallError::Gone)?;
        added = added.saturating_add(count);
        Ok(())
    };
    for m in items {
        if batch.len() >= BATCH || bytes.saturating_add(m.text.len()) > BATCH_BYTES {
            send(&mut batch)?;
            bytes = 0;
        }
        bytes = bytes.saturating_add(m.text.len());
        batch.push(json!({ "id": m.id, "dir": if m.out { "out" } else { "in" }, "at": m.at, "text": m.text }));
    }
    send(&mut batch)?;
    Ok(added)
}

/// A key-only backup still needs the public key binding for restore.
/// Never pass the payment address to the encoder without an explicit selection.
fn owner_card(name: &str, npub: &str, address: &str, testnet: bool, include_address: bool, key: bool) -> Option<String> {
    if !include_address && !key { return None; }
    card_text(name, npub, if include_address { address } else { "" }, testnet)
}

/// The book written and offered to be saved where the owner chooses.
fn save(app: &App, save: Save) {
    if app.get_contact_book_busy() { return; }
    app.set_contact_book_note(SharedString::new());
    let Some(testnet) = with(|f| f.testnet) else { return fail(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна").into()) };
    // 0.5.3 (D3): the message key goes only into a sealed file, and only
    // for the wallet's password
    let Save { contacts: with_contacts, messages: with_messages, include_address, password, verify_wallet, key: with_key, wallet_password, settings } = save;
    if with_key && (password.is_empty() || wallet_password.is_empty()) {
        return fail(&app, tr("To carry the message key, give the file a password and enter the wallet's password", "Чтобы перенести ключ сообщений, задайте пароль файла и введите пароль кошелька").into());
    }
    let Some(client) = client() else { return };
    let mut password = password;
    let mut wallet_password = wallet_password;
    if !with_key { wallet_password.zeroize(); }
    // what the window knows now: the cards, and the payments of each conversation
    let (contacts, payments) = with(|f| {
        let contacts: Option<Vec<(String, String, String)>> = f.contacts.iter().filter(|_| with_contacts).filter(|c| !c.glaux && !c.npub.is_empty())
            .map(|c| Some((c.key.clone(), c.npub.clone(), book_card_text(&c.raw_name, &c.npub, c.address.as_deref().unwrap_or(""), testnet)?))).collect();
        let payments: Vec<Kept> = if with_messages {
            f.contacts.iter().filter(|c| !c.glaux && !c.npub.is_empty()).flat_map(|c| {
                f.plaques.get(&c.key).into_iter().flatten().map(|p| {
                    let text = if p.state.is_empty() { p.text.clone() } else { format!("{} · {}", p.text, p.state) };
                    Kept { npub: c.npub.clone(), out: !p.incoming, at: p.at, id: String::new(), text }
                })
            }).collect()
        } else { Vec::new() };
        (contacts, payments)
    });
    let Some(contacts) = contacts else {
        return fail(app, tr("A contact could not be saved. Check the names and addresses.", "Не удалось сохранить контакт. Проверьте имена и адреса.").into());
    };
    let own = owner_card(&crate::card_name(app), &app.get_phrase(), &app.get_address_full(), testnet, include_address, with_key)
        .filter(|_| app.get_identity_made());
    if with_key && own.is_none() {
        return fail(app, tr("Wallet network unavailable", "Сеть кошелька недоступна").into());
    }
    if contacts.is_empty() && own.is_none() && !with_key && settings.is_empty() {
        return fail(&app, tr("There is nothing to save", "Сохранять нечего").into());
    }
    app.set_contact_book_busy(true);
    spawn(&app, move || {
        // Identity export already verifies this password. A separate book password stays independent.
        if verify_wallet && !with_key {
            client.call_secret("host.profile.verify_password", json!({}), "password", &password, SLOW)?;
        }
        let mut text = Zeroizing::new(format!("{HEADER}\n"));
        if with_key {
            let got = client.call_secret("host.identity.export", json!({}), "password", &wallet_password, SLOW);
            wallet_password.zeroize();
            let mut answer = got?;
            let Some(Value::String(nsec)) = answer.get_mut("nsec").map(Value::take) else { return Err(CallError::Gone) };
            let nsec = Zeroizing::new(nsec);
            if !nsec.starts_with("nsec1") { return Err(CallError::Gone); }
            add(&mut text, KEY_LINE);
            add(&mut text, &nsec);
            add(&mut text, "\n");
        }
        if let Some(own) = own {
            add(&mut text, "self "); add(&mut text, &own); add(&mut text, "\n");
        }
        for setting in &settings {
            add(&mut text, SETTING_LINE);
            add(&mut text, setting);
            add(&mut text, "\n");
        }
        // Never turn a chat-only introduction into an ordinary contact on
        // restore. A check mark and the invitation code are never exported.
        let mut origins = std::collections::BTreeMap::new();
        if !contacts.is_empty() {
            let list = client.call("paycore.contacts.list", json!({}), QUICK)?;
            for contact in list.get("contacts").and_then(Value::as_array).ok_or(CallError::Gone)? {
                if let Some(key) = contact.get("key").and_then(Value::as_str) {
                    origins.insert(key.to_owned(), contact.get("chat_only").and_then(Value::as_bool).unwrap_or(false));
                }
            }
        }
        for (key, _, card) in &contacts {
            if *origins.get(key).ok_or(CallError::Gone)? { add(&mut text, "chat-only "); }
            add(&mut text, card);
            add(&mut text, "\n");
        }
        if with_messages {
            for (key, npub, _) in &contacts {
                let list = client.call("paycore.messages.list", json!({ "key": key }), QUICK)?;
                for m in list.get("messages").and_then(Value::as_array).into_iter().flatten() {
                    let (Some(id), Some(dir), Some(at), Some(words)) = (m.get("id").and_then(Value::as_str), m.get("dir").and_then(Value::as_str),
                        m.get("at").and_then(Value::as_u64), m.get("text").and_then(Value::as_str)) else { continue };
                    // what was never delivered is not part of the conversation
                    if m.get("state").and_then(Value::as_str) == Some("expired") { continue; }
                    let kept = Kept { npub: npub.clone(), out: dir == "out", at, id: id.to_owned(), text: words.to_owned() };
                    if let Some(line) = kept_line('m', &kept) { add(&mut text, &line); add(&mut text, "\n"); }
                }
            }
            for p in &payments {
                if let Some(line) = kept_line('p', p) { add(&mut text, &line); add(&mut text, "\n"); }
            }
        }
        let out = if password.is_empty() { Ok(text.to_string()) } else { seal(&client, &text, &password) };
        password.zeroize();
        out
    }, |app, out| {
        app.set_contact_book_busy(false);
        match out {
            Ok(text) if text.len() > MAX_BOOK => fail(app, tr("The book is too large", "Книга слишком большая").into()),
            Ok(text) => app.global::<crate::ui::Files>().invoke_export("book".into(), text.into()),
            Err(e) => fail(app, book_words(&e)),
        }
    });
}

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_contacts_save_book(move |with_messages, with_self, password, with_key, wallet_password| {
        let Some(app) = weak.upgrade() else { return };
        save(&app, Save { contacts: true, messages: with_messages, include_address: with_self, password: Zeroizing::new(password.to_string()), verify_wallet: false,
            key: with_key, wallet_password: Zeroizing::new(wallet_password.to_string()), settings: Vec::new() });
    });
    // 0.5.3B «My»: a backup of what the 24 words do not bring back: the
    // address book, the message key, the own card with the payment (Tor)
    // address, the settings; sealed with the wallet's password if asked
    let weak = app.as_weak();
    app.on_my_backup(move |with_contacts, with_key, with_address, with_settings, sealed, wallet_password| {
        let Some(app) = weak.upgrade() else { return };
        if sealed && wallet_password.is_empty() { return fail(&app, tr("Enter the wallet password", "Введите пароль кошелька").into()); }
        let password = Zeroizing::new(if sealed { wallet_password.to_string() } else { String::new() });
        let settings = if with_settings { crate::backup_settings(&app) } else { Vec::new() };
        save(&app, Save { contacts: with_contacts, messages: false, include_address: with_address, password, verify_wallet: sealed,
            key: with_key, wallet_password: Zeroizing::new(wallet_password.to_string()), settings });
    });
    let weak = app.as_weak();
    app.on_contacts_add_book(move |text, password, wallet_password, import_settings| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_contact_book_busy() { return; }
        let Some(testnet) = with(|f| f.testnet) else { return fail(&app, tr("Wallet network unavailable", "Сеть кошелька недоступна").into()) };
        if text.len() > MAX_BOOK {
            return fail(&app, tr("The book is too large", "Книга слишком большая").into());
        }
        let sealed = text.trim_start().starts_with(SEALED);
        if sealed && password.is_empty() {
            return fail(&app, tr("This book is sealed: enter the password of the file", "Эта книга запечатана: введите пароль файла").into());
        }
        let Some(client) = client() else { return };
        let (taken, with_payments) = with(|f| (f.contacts.len(), f.plaques.keys().cloned().collect::<std::collections::BTreeSet<_>>()));
        let text = text.to_string();
        let mut password = Zeroizing::new(password.to_string());
        let mut wallet_password = Zeroizing::new(wallet_password.to_string());
        app.set_contact_book_busy(true);
        app.set_contact_book_note(SharedString::new());
        let name_format = tr("Contact {}", "Контакт {}");
        spawn(&app, move || -> Result<(usize, usize, u64, KeyCame, Vec<String>), String> {
            let open = if sealed { unseal(&client, &text, &password).map_err(|e| book_words(&e)) } else { Ok(text) };
            password.zeroize();
            let open = Zeroizing::new(open?);
            let mut book = read_for_import(&open, testnet, import_settings)?;
            drop(open);
            // Set once the wallet has put the key of the book in place of its
            // own: a failure after that must say so.
            let replaced = std::cell::Cell::new(false);
            let key_came = prepare_contacts(&mut book, sealed, !wallet_password.is_empty(), |key| match key {
                Some(nsec) => client.call_secrets("host.identity.import", json!({}), &[("password", &wallet_password), ("nsec", nsec)], SLOW)
                    .inspect(|_| replaced.set(true)),
                None => client.call("paycore.identity.get", json!({}), QUICK),
            });
            wallet_password.zeroize();
            let key_came = key_came.map_err(|why| after_key(replaced.get(), why, 0))?;
            let (mut added, mut had) = (0usize, 0usize);
            for (index, mut params) in book.cards.into_iter().enumerate() {
                if let Some(fields) = params.as_object_mut() {
                    if !fields.contains_key("name") {
                        let number = taken.saturating_add(added).saturating_add(1);
                        fields.insert("name".into(), json!(fill(name_format, &[&number.to_string()])));
                    }
                }
                let result = client.call("paycore.contacts.add", params, QUICK).map_err(|e| fill(
                    tr("Contact {} of the list: {} Added before it: {}", "Контакт {} из списка: {} Добавлено до него: {}"),
                    &[&index.saturating_add(1).to_string(), &say(&e), &added.to_string()]))
                    .map_err(|why| after_key(replaced.get(), why, added))?;
                if result.get("added") == Some(&Value::Bool(true)) { added = added.saturating_add(1); } else { had = had.saturating_add(1); }
            }
            // the conversations: by contact, to the contacts the wallet has now
            let mut by_contact: std::collections::BTreeMap<String, Vec<&Kept>> = std::collections::BTreeMap::new();
            for m in &book.messages {
                by_contact.entry(m.npub.clone()).or_default().push(m);
            }
            for p in &book.payments {
                // a wallet that shows these payments itself does not need their lines
                let key = nostr_public_key(&p.npub).map(|(_, key)| hex(&key)).unwrap_or_default();
                if !with_payments.contains(&key) {
                    by_contact.entry(p.npub.clone()).or_default().push(p);
                }
            }
            let mut messages = 0u64;
            for (npub, items) in &by_contact {
                let Some((_, key)) = nostr_public_key(npub) else { continue };
                let count = archive(&hex(&key), items, |params| client.call("paycore.messages.archive", params, SLOW))
                    .map_err(|e| after_key(replaced.get(), book_words(&e), added))?;
                messages = messages.saturating_add(count);
            }
            Ok((added, had, messages, key_came, std::mem::take(&mut book.settings)))
        }, |app, out| {
            app.set_contact_book_busy(false);
            match out {
                Ok((added, had, messages, key_came, settings)) => {
                    app.set_contact_book_good(true);
                    let mut note = fill(tr("Contacts added: {}. Already in the wallet: {}. Messages from the archive: {}.",
                        "Контактов добавлено: {}. Уже были в кошельке: {}. Сообщений из архива: {}."),
                        &[&added.to_string(), &had.to_string(), &messages.to_string()]);
                    match key_came {
                        KeyCame::None => {}
                        KeyCame::Waiting => {
                            note.push(' ');
                            note.push_str(tr("The book carries a message key: to put it into this wallet, bring the book again with the wallet's password.",
                                "В книге есть ключ сообщений: чтобы поставить его в этот кошелёк, загрузите книгу ещё раз с паролем кошелька."));
                        }
                        KeyCame::Taken => {
                            note.push(' ');
                            note.push_str(tr("The message key from the book is in this wallet now. Do not keep using it on the other device.",
                                "Ключ сообщений из книги теперь в этом кошельке. Не пользуйтесь им больше на другом устройстве."));
                        }
                    }
                    // 0.5.3B: the settings of a backup, put in place here
                    if !settings.is_empty() {
                        let taken = crate::restore_settings(app, &settings);
                        note.push(' ');
                        if app.global::<crate::ui::Settings>().get_save_failed() {
                            note.push_str(tr("Settings applied in memory. Saving could not be verified. Try saving again.",
                                "Настройки применены в памяти. Сохранение не подтверждено. Повторите сохранение."));
                        } else {
                            note.push_str(&fill(tr("Settings taken from the file: {}.", "Настроек взято из файла: {}."), &[&taken.to_string()]));
                        }
                    }
                    app.set_contact_book_note(note.into());
                }
                Err(why) => fail(app, why),
            }
            refresh(app);
        });
    });
    // 0.5.2: the conversation with a contact forgotten on this device; the
    // contact may be told, by an ordinary message, that it was
    let weak = app.as_weak();
    app.on_chat_clear(move |index, notify| {
        let Some(app) = weak.upgrade() else { return };
        let Some(key) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).map(|c| c.key.clone()))) else { return };
        let Some(client) = client() else { return };
        let cleared_key = key.clone();
        let words = tr("I cleared our conversation history on my side.", "Я очистил историю нашей переписки на своей стороне.");
        spawn(&app, move || {
            let done = client.call("paycore.messages.clear", json!({ "key": key }), QUICK);
            if done.is_ok() && notify {
                // best effort: the history is cleared whether or not this goes out
                let _ = client.call("paycore.messages.send", json!({ "key": key, "text": words }), QUICK);
            }
            done
        }, move |app, out| {
            match out {
                Ok(_) => cleared_conversation(app, &cleared_key),
                Err(e) => app.set_chat_error(say(&e).into()),
            }
            refresh(app);
        });
    });
}

// The core restarts this contact's session counter at zero. The next
// incoming message may already have the same number as the old last one.
pub(super) fn cleared_conversation(app: &App, key: &str) {
    with(|f| {
        f.seen.remove(key);
        if let Some(rows) = &mut f.summaries { rows.retain(|row| row.key != key); }
    });
    if app.get_chat_key().as_str() == key {
        app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
        app.set_chat_lines(model(Vec::new()));
    }
    apart::cleared(key);
    notices::cleared(app, key);
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
    const OTHER: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";

    #[test]
    fn key_backup_keeps_the_binding_without_exporting_the_payment_address() -> Result<(), String> {
        let grin = fly_safe_display::address_of_key(&[1; 32], false);
        let card = owner_card("Owner", KEY, &grin, false, false, true).ok_or("missing binding")?;
        let text = format!("{HEADER}\nkey nsec1fixture\nself {card}\n");
        assert!(!text.contains(&grin));
        let mut book = read_for_import(&text, true, false)?;
        assert_eq!(book.cards[0]["npub"], KEY);
        assert!(book.cards[0].get("address").is_none());
        prepare_contacts(&mut book, true, true, |_| Ok(json!({"npub":KEY})))?;
        assert!(book.cards.is_empty());
        assert!(owner_card("Owner", KEY, &grin, false, false, false).is_none());
        for with_key in [false, true] {
            let old = owner_card("Owner", KEY, &grin, false, true, with_key).ok_or("full")?;
            assert_eq!(Some(old.clone()), card_text("Owner", KEY, &grin, false));
            assert!(read(&format!("self {old}"), false)?.cards[0].get("address").is_some());
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a locally compiled isolated test host"]
    fn sealed_key_only_round_trip_with_host() -> Result<(), String> {
        let program = std::env::var_os("GRINSIGHT_TEST_HOST").ok_or("missing isolated host")?;
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let host_path = temp.path().join(std::path::Path::new(&program).file_name().ok_or("host")?);
        std::fs::copy(&program, &host_path).map_err(|e| e.to_string())?;
        let args = ["--profile".to_owned(), temp.path().join("profile").display().to_string(),
            "--guard-dir".to_owned(), temp.path().join("guard").display().to_string()];
        let host = Host::spawn(&host_path, &args, Box::new(|_| {})).map_err(|e| e.to_string())?;
        let client = host.client();
        let password = "temporary fixture only";
        let secret = |method: &str, params: Value| client.call_secret(method, params, "password", password, SLOW)
            .map_err(|e| format!("{method}: {e}"));
        let mut created = secret("host.profile.create", json!({"network":"test"}))?;
        if let Some(Value::String(words)) = created.get_mut("mnemonic") { words.zeroize(); }
        secret("host.unlock", json!({}))?;
        let identity = client.call("paycore.identity.create", json!({}), SLOW).map_err(|e| format!("identity: {e}"))?;
        let public = identity["npub"].as_str().ok_or("missing public key")?;
        let address = client.call("paycore.address", json!({}), QUICK).map_err(|e| format!("address: {e}"))?;
        let grin = address["slatepack"].as_str().filter(|s| !s.is_empty()).ok_or("no address")?;
        let card = owner_card("Owner", public, grin, true, false, true).ok_or("binding")?;
        let mut exported = secret("host.identity.export", json!({}))?;
        let Some(Value::String(key)) = exported.get_mut("nsec").map(Value::take) else { return Err("no key".into()) };
        let key = Zeroizing::new(key);
        let plain = Zeroizing::new(format!("{HEADER}\nkey {}\nself {card}\n", key.as_str()));
        let encoded = seal(&client, &plain, password).map_err(|e| format!("seal: {e}"))?;
        let decoded = Zeroizing::new(unseal(&client, &encoded, password).map_err(|e| format!("open: {e}"))?);
        assert!(decoded == plain && !decoded.contains(grin));
        let book = read_for_import(&decoded, false, false)?;
        assert_eq!(book.cards[0]["npub"], public);
        assert!(book.cards[0].get("address").is_none());
        assert!(book.key.as_deref().is_some_and(|restored| restored == key.as_str()));
        Ok(())
    }

    #[test]
    fn sealed_restore_uses_the_installed_identity_and_defers_its_card_with_the_key() -> Result<(), String> {
        let mine = card_text("Owner", KEY, "", false).ok_or("owner")?;
        let contact = card_text("Friend", OTHER, "", false).ok_or("friend")?;
        let text = format!("{HEADER}\nkey nsec1fixture\nself {mine}\n{contact}\nset delivery=hand");
        let mut waiting = read_for_import(&text, false, true)?;
        let status = prepare_contacts(&mut waiting, true, false, |key| {
            assert!(key.is_none());
            Ok(json!({"public": null}))
        })?;
        assert!(matches!(status, KeyCame::Waiting));
        assert_eq!(waiting.cards.len(), 1);
        assert_eq!(waiting.cards.first().ok_or("contact")?["npub"], OTHER);

        let mut restored = read_for_import(&text, false, true)?;
        let status = prepare_contacts(&mut restored, true, true, |key| {
            assert!(key.is_some());
            Ok(json!({"npub": KEY, "previous": [OTHER]}))
        })?;
        assert!(matches!(status, KeyCame::Taken));
        assert_eq!(restored.cards, waiting.cards);
        assert_eq!(restored.settings, vec!["delivery=hand"]);

        let mut unsealed = read(&text, false)?;
        assert!(prepare_contacts(&mut unsealed, false, true, |_| Ok(json!({"npub": KEY}))).is_err());
        let mut failed = read(&text, false)?;
        let conflict = CallError::Rpc { code: -32013, name: "conflict".into(), message: String::new() };
        assert!(prepare_contacts(&mut failed, true, true, |_| Err(conflict)).is_err());
        let mut missing = read(&text, false)?;
        assert!(prepare_contacts(&mut missing, true, true, |_| Ok(json!({"public": null}))).is_err());
        Ok(())
    }

    #[test]
    fn self_label_is_not_proof_and_only_the_active_card_is_outside_the_limit() -> Result<(), String> {
        let mine = card_text("Owner", KEY, "", false).ok_or("owner")?;
        let contact = card_text("Friend", OTHER, "", false).ok_or("friend")?;
        for prefix in ["", "key nsec1fixture\n"] {
            let mut foreign = read(&format!("{prefix}self {contact}\n{mine}"), false)?;
            prepare_contacts(&mut foreign, true, true, |_| Ok(json!({"npub": KEY})))?;
            assert_eq!(foreign.cards.len(), 1);
            assert_eq!(foreign.cards.first().ok_or("contact")?["npub"], OTHER);
        }
        let full = format!("key nsec1fixture\nself {mine}\n{}", format!("{contact}\n").repeat(500));
        let mut restored = read(&full, false)?;
        prepare_contacts(&mut restored, true, true, |_| Ok(json!({"npub": KEY})))?;
        assert_eq!(restored.cards.len(), 500);
        let mut excess = read(&format!("{contact}\n").repeat(501), false)?;
        assert!(prepare_contacts(&mut excess, false, false, |_| Ok(json!({"npub": KEY}))).is_err());
        Ok(())
    }

    #[test]
    fn archive_does_not_report_partial_success_after_a_failed_batch() {
        let item = Kept { npub: KEY.into(), out: false, at: 1, id: "aa".repeat(32), text: "past".into() };
        let items = vec![&item; BATCH.saturating_add(1)];
        let mut first = true;
        let result = archive("peer", &items, |_| {
            if std::mem::take(&mut first) { Ok(json!({"added": BATCH})) } else { Err(CallError::Timeout) }
        });
        assert_eq!(result, Err(CallError::Timeout));
        assert_eq!(archive("peer", &[&item], |_| Ok(json!({}))), Err(CallError::Gone));
        assert_eq!(archive("peer", &[&item], |_| Ok(json!({"added": 0, "kept": 1}))), Ok(0));
    }

    #[test]
    fn book_keeps_full_wallet_aliases_without_relaxing_public_links() -> Result<(), String> {
        let grin = fly_safe_display::address_of_key(&[1; 32], false);
        for name in [format!("nip05:{}", "a".repeat(58)), format!("{}{}", "a".repeat(44), "я".repeat(10))] {
            assert_eq!(name.len(), 64);
            let text = book_card_text(&name, KEY, &grin, false).ok_or("book card")?;
            assert_eq!(paste(&text, false), Err(Error::Invalid));
            assert_eq!(book_card(&text, true), Err(Error::OtherNetwork));
            let book = read(&format!("{HEADER}\n{text}\n"), false)?;
            let card = book.cards.first().ok_or("missing contact")?;
            assert_eq!(card["name"], name);
            assert_eq!(card["npub"], KEY);
            assert_eq!(card["address"], hex(&[1; 32]));
            assert!(book_card_text(&format!("{name}b"), KEY, "", false).is_none());
        }
        Ok(())
    }

    #[test]
    fn imported_chat_introductions_keep_the_payment_restriction() -> Result<(), String> {
        let card = book_card_text("Alice", KEY, "", false).ok_or("card")?;
        let book = read(&format!("{HEADER}\nchat-only {card}\n"), false)?;
        let contact = book.cards.first().ok_or("missing contact")?;
        assert_eq!(contact["chat_only"], true);
        assert_eq!(contact["npub"], KEY);
        assert!(contact.get("checked").is_none());
        Ok(())
    }

    #[test]
    fn a_book_with_conversations_reads_back_as_it_was_written() -> Result<(), String> {
        let grin = fly_safe_display::address_of_key(&[1; 32], false);
        let card = card_text("Миша", KEY, &grin, false).ok_or("card")?;
        let said = Kept { npub: KEY.into(), out: true, at: 1_700_000_000, id: "ab".repeat(32), text: "первая строка\nвторая \"в кавычках\"".into() };
        let paid = Kept { npub: KEY.into(), out: false, at: 1_700_000_100, id: String::new(), text: "Вы получили 5 GRIN · в блоке".into() };
        let text = format!("{HEADER}\nself {card}\n{card}\n{}\n{}\n", kept_line('m', &said).ok_or("line")?, kept_line('p', &paid).ok_or("line")?);
        let book = read(&text, false)?;
        assert_eq!(book.cards.len(), 2, "the owner's card and the contact");
        assert_eq!(book.messages, vec![said]);
        let payment = book.payments.first().ok_or("payment")?;
        assert_eq!((payment.text.as_str(), payment.out, payment.id.len()), ("Вы получили 5 GRIN · в блоке", false, 64));
        assert_eq!(payment.id, line_id(KEY, false, 1_700_000_100, &paid.text), "the same line gets the same id");
        // the plain list of cards of Recovery is a book too
        assert_eq!(read(&card, false)?.cards.len(), 1);
        assert!(read("m nonsense", false).is_err_and(|e| e.contains('1')));
        assert!(read(&format!("{card}\np {KEY} x 5 \"a\""), false).is_err_and(|e| e.contains('2')));
        Ok(())
    }

    /// 0.5.3 (D3): a book may carry the owner's message key, once, as a
    /// key of its kind; anything else on that line is no book.
    #[test]
    fn a_book_carries_one_message_key() -> Result<(), String> {
        let grin = fly_safe_display::address_of_key(&[1; 32], false);
        let card = card_text("Миша", KEY, &grin, false).ok_or("card")?;
        let nsec = "nsec1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
        let book = read(&format!("{HEADER}\nkey {nsec}\n{card}\n"), false)?;
        assert_eq!(book.key.as_deref().map(String::as_str), Some(nsec));
        assert_eq!(book.cards.len(), 1);
        // a profile of the key alone is a book too
        assert!(read(&format!("key {nsec}"), false)?.key.is_some());
        assert!(read(&format!("key {KEY}"), false).is_err(), "a public key is not the key");
        assert!(read(&format!("key {nsec}\nkey {nsec}"), false).is_err(), "one key only");
        Ok(())
    }

    #[test]
    fn archived_messages_do_not_authorise_group_edits() -> Result<(), String> {
        let wire = super::super::groups::Wire {
            group: "ab".repeat(16), name: "group".into(), members: vec!["cd".repeat(32), "ef".repeat(32)],
            id: "ac".repeat(16), text: "history".into(), kind: super::super::groups::CHANGED.into(),
        };
        let item = Kept { npub: KEY.into(), out: true, at: 1, id: "aa".repeat(32), text: wire.text().ok_or("wire")? };
        let book = read_for_import(&kept_line('m', &item).ok_or("line")?, false, true)?;
        assert_eq!(book.messages.first().ok_or("message")?.text, "[group] history");
        Ok(())
    }

    #[test]
    fn settings_are_never_implicit_in_a_contact_import() -> Result<(), String> {
        let settings = "set received=1\nset auto-finalize-contacts=on\nset delivery=hand";
        let card = card_text("A", KEY, "", false).ok_or("card")?;
        let text = format!("{card}\n{settings}");
        let contacts = read_for_import(&text, false, false)?;
        assert_eq!(contacts.cards.len(), 1);
        assert!(contacts.settings.is_empty());
        assert!(read_for_import(settings, false, false).is_err());
        assert_eq!(read_for_import(&text, false, true)?.settings.len(), 3);
        assert!(read_for_import("set unsupported=yes", false, true).is_err());
        Ok(())
    }

    #[test]
    fn a_long_book_is_sealed_in_pieces_of_whole_lines() {
        let line = "x".repeat(1000);
        let text: String = (0..200).map(|_| format!("{line}\n")).collect();
        let parts = pieces(&text);
        assert!(parts.len() >= 3);
        assert!(parts.iter().all(|part| part.len() <= PIECE && part.ends_with('\n')));
        assert_eq!(parts.concat(), text);
        assert!(pieces("").is_empty());
    }

    /// Task 0.5.4A, item 8 (audit 23 A5): what the thread that seals or opens
    /// a book hands back to the allocator. Every block freed by a watched
    /// thread is searched for a mark that stands for the message key.
    #[allow(unsafe_code)]
    mod freed {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        /// Stands for a message key in the text of a book.
        pub(super) const MARK: &str = "nsec1markofafixturekeyq7x2";

        thread_local! {
            static WATCHED: Cell<bool> = const { Cell::new(false) };
            static LEFT: Cell<usize> = const { Cell::new(0) };
        }

        struct Watch;

        // SAFETY: every request goes to the system allocator unchanged. Memory
        // is asked for zeroed, so a freed block is initialized over its whole
        // length and may be read before it is given back.
        unsafe impl GlobalAlloc for Watch {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                unsafe { System.alloc_zeroed(layout) }
            }

            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                if layout.size() >= MARK.len() && WATCHED.try_with(Cell::get).unwrap_or(false) {
                    let block = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
                    if block.windows(MARK.len()).any(|part| part == MARK.as_bytes()) {
                        let _ = LEFT.try_with(|left| left.set(left.get().saturating_add(1)));
                    }
                }
                unsafe { System.dealloc(ptr, layout) }
            }
        }

        #[global_allocator]
        static WATCH: Watch = Watch;

        /// Runs `work` on this thread and counts the blocks it freed with
        /// the mark still in them.
        pub(super) fn watch<T>(work: impl FnOnce() -> T) -> (T, usize) {
            LEFT.with(|left| left.set(0));
            WATCHED.with(|watched| watched.set(true));
            let out = work();
            WATCHED.with(|watched| watched.set(false));
            (out, LEFT.with(Cell::get))
        }
    }

    type Asked = Arc<Mutex<Vec<Value>>>;

    /// A wallet process that is not one, on two pipes: it keeps the
    /// parameters it was asked with and answers what `answer` says.
    fn pipe_host(answer: impl Fn(&Value) -> Value + Send + 'static) -> Result<(Arc<Client>, Asked), String> {
        use std::io::{BufRead, Write};
        let (asked_r, asked_w) = std::io::pipe().map_err(|e| e.to_string())?;
        let (said_r, mut said_w) = std::io::pipe().map_err(|e| e.to_string())?;
        let asked = Asked::default();
        let seen = asked.clone();
        std::thread::spawn(move || {
            let mut lines = std::io::BufReader::new(asked_r);
            let mut line = Vec::new();
            while lines.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                if let Ok(mut request) = serde_json::from_slice::<Value>(&line) {
                    let params = request.get_mut("params").map(Value::take).unwrap_or(Value::Null);
                    let reply = json!({"jsonrpc": "2.0", "id": request.get("id").cloned().unwrap_or(Value::Null), "result": answer(&params)});
                    if let Ok(mut seen) = seen.lock() { seen.push(params); }
                    let _ = writeln!(said_w, "{reply}");
                    let _ = said_w.flush();
                }
                line.clear();
            }
        });
        Ok((Client::start(Box::new(said_r), Box::new(asked_w), Box::new(|_| {})), asked))
    }

    /// A book with a message key in its second line, long enough for three pieces.
    fn book_with_a_key() -> String {
        let line = "x".repeat(1000);
        let mut text = String::with_capacity(210_000);
        text.push_str(&format!("{HEADER}\n{KEY_LINE}{}\n", freed::MARK));
        for _ in 0..200 { text.push_str(&line); text.push('\n'); }
        text
    }

    #[test]
    fn the_watch_sees_a_text_that_grows_and_not_one_wiped_first() {
        let (_, left) = freed::watch(|| {
            let mut text = String::from(freed::MARK);
            text.push_str(&"x".repeat(4096));
            Zeroizing::new(text)
        });
        assert!(left > 0, "a String that grows frees its old bytes as they were");
        let (_, left) = freed::watch(|| {
            let mut text = Zeroizing::new(String::from(freed::MARK));
            add(&mut text, &"x".repeat(4096));
            add(&mut text, "\n");
            assert!(text.starts_with(freed::MARK) && text.len() == freed::MARK.len() + 4097);
        });
        assert_eq!(left, 0);
    }

    #[test]
    fn sealing_a_book_frees_no_memory_with_the_message_key_in_it() -> Result<(), String> {
        let plain = book_with_a_key();
        let (client, asked) = pipe_host(|_| json!({"piece": "sealed"}))?;
        let (sealed, left) = freed::watch(|| seal(&client, &plain, "the password of the file"));
        let sealed = sealed.map_err(|e| e.to_string())?;
        // the wallet process was asked as before: the same text, in order
        let asked = asked.lock().map_err(|e| e.to_string())?;
        assert_eq!(asked.len(), 3);
        let text: String = asked.iter().filter_map(|params| params.get("text").and_then(Value::as_str)).collect();
        assert!(text == plain, "the pieces are the book");
        for (index, params) in asked.iter().enumerate() {
            assert_eq!(params.get("index").and_then(Value::as_u64), u64::try_from(index).ok());
            assert_eq!(params.get("last").and_then(Value::as_bool), Some(index == 2));
            assert_eq!(params.get("password").and_then(Value::as_str), Some("the password of the file"));
            assert_eq!(params.as_object().map(serde_json::Map::len), Some(4));
        }
        assert_eq!(sealed, format!("{SEALED}\nsealed\nsealed\nsealed\n"));
        assert_eq!(left, 0, "blocks freed with the message key still in them");
        Ok(())
    }

    #[test]
    fn opening_a_book_frees_no_memory_with_the_message_key_in_it() -> Result<(), String> {
        let plain = book_with_a_key();
        let parts = pieces(&plain);
        assert_eq!(parts.len(), 3);
        let (client, asked) = pipe_host(move |params| {
            let index = params.get("index").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
            json!({"text": index.and_then(|n| parts.get(n)).cloned().unwrap_or_default()})
        })?;
        let sealed = format!("{SEALED}\nsealed\nsealed\nsealed\n");
        let (opened, left) = freed::watch(|| unseal(&client, &sealed, "the password of the file"));
        let opened = Zeroizing::new(opened.map_err(|e| e.to_string())?);
        assert!(*opened == plain, "the book is the pieces");
        assert_eq!(asked.lock().map_err(|e| e.to_string())?.len(), 3);
        assert_eq!(left, 0, "blocks freed with the message key still in them");
        Ok(())
    }
}
