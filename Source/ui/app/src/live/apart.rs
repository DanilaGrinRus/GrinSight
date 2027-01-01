//! O70: conversations in windows of their own, on a computer.
//!
//! The main window keeps one conversation; each window here keeps one
//! more, with the same page and the same rules of display. At most
//! [`MOST`] are open at once and one contact has one window. They belong
//! to the open wallet: locking it, closing the main window or deleting
//! the contact closes them, so no message stays on the screen behind a
//! locked wallet. A window holds nothing the main window does not: the
//! key of its contact and what the wallet process says of the conversation.
use super::{chat_view, client, model, name_note, say_chat, spawn, tr, unix_now, with, CallError, Said, QUICK};
use crate::ui::{App, ChatPeer, ChatWindow, Theme};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, SharedString};
use std::cell::RefCell;
use std::sync::Arc;

// Separate Slint windows each own their theme globals.
fn sync_theme(app: &App, window: &ChatWindow) {
    let src = app.global::<Theme>();
    let dst = window.global::<Theme>();
    dst.set_name(src.get_name());
    dst.set_tint(src.get_tint());
}

/// How many conversations may be open in windows of their own.
pub(crate) const MOST: usize = 3;

struct Open {
    id: Arc<()>,
    key: String,
    window: ChatWindow,
    issued_read: u64,
    applied_read: u64,
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

/// What an attempt to open a window came to.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Opened {
    /// A new window is on the screen.
    New,
    /// The contact has a window already; it is shown again.
    Already,
    /// [`MOST`] windows are open.
    Full,
    /// There is no such contact, or the window could not be made.
    No,
}

/// The keys of the conversations open in windows, oldest first.
pub(crate) fn keys() -> Vec<String> {
    OPEN.with(|o| o.borrow().iter().map(|w| w.key.clone()).collect())
}

/// Whether a window may be opened for `key`, given the open ones.
fn room(open: &[String], key: &str) -> Opened {
    if open.iter().any(|k| k == key) {
        Opened::Already
    } else if open.len() >= MOST {
        Opened::Full
    } else {
        Opened::New
    }
}

fn key_of(id: &Arc<()>) -> Option<String> {
    OPEN.with(|o| {
        o.borrow().iter().find(|w| Arc::ptr_eq(&w.id, id)).map(|w| w.key.clone())
    })
}

fn contact_index(id: &Arc<()>) -> Option<i32> {
    let key = key_of(id)?;
    with(|f| f.contacts.iter().position(|c| c.key == key)).and_then(|index| i32::try_from(index).ok())
}

fn people() -> Vec<ChatPeer> {
    with(|f| f.contacts.iter().map(|c| ChatPeer {
        key: c.key.clone().into(),
        name: if f.links.contains_key(&c.key) {
            format!("{} · {}", c.shown, if c.glaux { "GlauxMail" } else { "Nostr" }).into()
        } else { c.shown.clone().into() },
    }).collect())
}

fn show_contact(app: &App, window: &ChatWindow, c: &super::ContactRec) {
    let ready = super::glaux::can_chat(app, c);
    // Each detached window owns its globals. Resolve the current row by key
    // on every refresh, including when linking changes the visible order.
    use slint::Model;
    let rows = app.global::<crate::ui::ContactRoutes>().get_rows();
    let index = rows.iter().position(|row| row.key.as_str() == c.key)
        .and_then(|i| i32::try_from(i).ok()).unwrap_or(-1);
    window.global::<crate::ui::ContactRoutes>().set_rows(rows);
    window.set_channel_index(index);
    window.set_peer_key(c.key.clone().into());
    // one person, one conversation: its ways are not in the name
    window.set_name(c.shown.clone().into());
    window.set_checked(c.checked);
    let (phase, hint) = with(|f| (super::contact_phrase::shown(app, c, &f.phrase_checks), f.phrase_checks.hint(c)));
    window.set_phrase(phase);
    window.set_peer_check_hint(hint);
    window.set_mismatch(with(|f| super::contact_phrase_mismatch(&f.contact_mismatches, c)));
    window.set_note(name_note(c, ready, app.get_nostr_on()).into());
    window.set_can_write(ready);
}

/// Collapse the inline pane only after the correct window is visible.
/// A pending send or two independent drafts must stay with their own editor.
fn hand_off(app: &App, key: &str, window: &ChatWindow) {
    if app.get_page() != 1 || app.get_chat_busy() || app.get_chat_key().as_str() != key
        || !with(|f| f.chat.as_deref() == Some(key)) || window.get_peer_key().as_str() != key
    {
        return;
    }
    let draft = app.global::<crate::ui::ChatRead>().get_moving_draft();
    if !draft.is_empty() {
        if window.get_busy() || window.get_has_draft() { return; }
        window.invoke_take_draft(draft);
    }
    app.invoke_chat_closed();
    app.set_chat_lines(model(Vec::new()));
    app.set_chat_error(SharedString::new());
}

pub(super) fn cover(hidden: bool) {
    OPEN.with_borrow(|windows| {
        for entry in windows { entry.window.set_private_screen(hidden); }
    });
}

/// Opens the conversation with the contact at `index` in a window of its own.
pub(super) fn reading(key: &str) -> bool {
    OPEN.with_borrow(|list| list.iter().any(|entry| entry.key == key && !entry.window.get_private_screen()
        && crate::mobile_visibility::reading_window(entry.window.window())))
}

pub(super) fn mirror_notices(app: &App) {
    let feed = app.global::<crate::ui::NoticeFeed>();
    let windows: Vec<_> = OPEN.with_borrow(|list| list.iter().map(|e| e.window.clone_strong()).collect());
    for window in windows {
        window.set_alerts_paused(feed.get_paused());
        window.global::<crate::ui::NoticeFeed>().set_floating(feed.get_floating());
    }
}

/// What a person asks stands in their conversation, in this window too.
pub(super) fn mirror_decisions(app: &App) {
    let windows: Vec<_> = OPEN.with_borrow(|list| list.iter().map(|e| e.window.clone_strong()).collect());
    for window in windows { show_decisions(app, &window); }
}

fn show_decisions(app: &App, window: &ChatWindow) {
    let (ours, main) = (window.global::<crate::ui::Decisions>(), app.global::<crate::ui::Decisions>());
    ours.set_rows(main.get_rows());
    ours.set_note(main.get_note());
}

fn connect_notices(app: &App, window: &ChatWindow) {
    let weak = app.as_weak();
    let own = window.as_weak();
    window.global::<crate::ui::Decisions>().on_line_order(|rows, asks| crate::people_filter::line_order(&rows, &asks));
    window.global::<crate::ui::Decisions>().on_act(move |index, yes| {
        let (Some(app), Some(window)) = (weak.upgrade(), own.upgrade()) else { return };
        let line = |rows: slint::ModelRc<crate::ui::Waiting>| usize::try_from(index).ok().and_then(|i| rows.row_data(i));
        // the list moved on since this window was drawn: the press was for another line
        if line(app.get_waiting()) != line(window.global::<crate::ui::Decisions>().get_rows()) { return show_decisions(&app, &window); }
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() && !app.get_busy() {
            app.invoke_act(index, yes);
        } else {
            // something is open there, and it is not thrown away
            bring_forward(&app);
        }
        show_decisions(&app, &window);
    });
    show_decisions(app, window);
    let feed = window.global::<crate::ui::NoticeFeed>();
    let weak = app.as_weak();
    feed.on_navigate(move |token| {
        if let Some(app) = weak.upgrade() { app.global::<crate::ui::NoticeFeed>().invoke_navigate(token); }
    });
    let weak = app.as_weak();
    feed.on_history(move |token| {
        if let Some(app) = weak.upgrade() { app.global::<crate::ui::NoticeFeed>().invoke_history(token); }
    });
    let weak = app.as_weak();
    feed.on_dismiss(move |token, read| {
        if let Some(app) = weak.upgrade() { app.global::<crate::ui::NoticeFeed>().invoke_dismiss(token, read); }
    });
    let source = app.global::<crate::ui::NoticeFeed>();
    window.set_alerts_paused(source.get_paused());
    feed.set_floating(source.get_floating());
}

pub(super) fn welcome(app: &App, index: i32) -> bool {
    matches!(open_with(app, index, true), Opened::Already | Opened::New)
}

pub(crate) fn open(app: &App, index: i32) -> Opened {
    open_with(app, index, false)
}

fn open_with(app: &App, index: i32, welcome: bool) -> Opened {
    if app.get_private_screen() { return Opened::No; }
    let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return Opened::No };
    match room(&keys(), &c.key) {
        Opened::Already => {
            let existing = OPEN.with(|o| o.borrow().iter().find(|w| w.key == c.key)
                .map(|w| w.window.clone_strong()));
            if let Some(window) = existing {
                if welcome { window.set_welcome(true); return Opened::Already; }
                if window.show().is_ok() {
                    hand_off(app, &c.key, &window);
                }
            }
            return Opened::Already;
        }
        Opened::Full => return Opened::Full,
        Opened::New | Opened::No => {}
    }
    let Ok(window) = ChatWindow::new() else { return Opened::No };
    super::idle_lock::watch(window.window());
    crate::glyphs::wire(&window.global());
    sync_theme(app, &window);
    connect_notices(app, &window);
    let owner = app.as_weak();
    let chat = window.as_weak();
    window.global::<crate::ui::ContactRoutes>().on_prefer(move |key, mode| {
        let (Some(app), Some(window)) = (owner.upgrade(), chat.upgrade()) else { return };
        let routes = app.global::<crate::ui::ContactRoutes>();
        routes.invoke_prefer(key, mode);
        window.global::<crate::ui::ContactRoutes>().set_rows(routes.get_rows());
    });
    let owner = app.as_weak();
    window.global::<crate::ui::ContactRoutes>().on_join(move |key| {
        if let Some(app) = owner.upgrade() { app.global::<crate::ui::ContactRoutes>().invoke_join(key); }
    });
    window.set_welcome(welcome);
    show_contact(app, &window, &c);
    window.set_people(model(people()));
    let id = Arc::new(());
    let reader = id.clone();
    let main = app.as_weak();
    let target_window = window.as_weak();
    window.global::<crate::ui::ChatRead>().on_displayed(move |key, watermark| {
        let (Some(app), Some(window)) = (main.upgrade(), target_window.upgrade()) else { return };
        if key_of(&reader).as_deref() == Some(key.as_str()) && crate::mobile_visibility::reading_window(window.window()) {
            super::acknowledge_display(&app, &window.global::<crate::ui::ChatRead>(), key.as_str(), watermark.as_str());
        }
    });

    let sender = id.clone();
    let target_window = window.as_weak();
    let main = app.as_weak();
    window.on_send(move |words| {
        let (Some(app), Some(key), Some(window)) = (main.upgrade(), key_of(&sender), target_window.upgrade()) else { return };
        send(&app, &window, key, words.to_string());
    });
    // A request for GRIN in this window's conversation
    let asks = id.clone();
    let main = app.as_weak();
    let target_window = window.as_weak();
    window.global::<crate::ui::PayRequest>().on_pay(move |link| {
        let (Some(app), Some(key), Some(window)) = (main.upgrade(), key_of(&asks), target_window.upgrade()) else { return };
        window.set_error(super::payment_request::pay(&app, &key, &link).into());
        if app.get_sheet() == 1 { let _ = app.show(); }
    });
    let asks = id.clone();
    let main = app.as_weak();
    window.global::<crate::ui::PayRequest>().on_decline(move |link| {
        let (Some(app), Some(key)) = (main.upgrade(), key_of(&asks)) else { return };
        super::payment_request::answer(&app, key, &link, "declined");
    });
    let asks = id.clone();
    let main = app.as_weak();
    window.global::<crate::ui::PayRequest>().on_cancel(move |link| {
        let (Some(app), Some(key)) = (main.upgrade(), key_of(&asks)) else { return };
        super::payment_request::answer(&app, key, &link, "cancelled");
    });
    let payer = id.clone();
    let main = app.as_weak();
    window.on_pay(move || {
        let (Some(app), Some(index)) = (main.upgrade(), contact_index(&payer)) else { return };
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() {
            app.invoke_choose_payment(index);
            if matches!(app.get_sheet(), 1 | 115) { bring_forward(&app); }
        }
    });
    let main = app.as_weak();
    let asker = id.clone();
    window.on_ask(move || {
        let Some(app) = main.upgrade() else { return };
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() {
            // The invoice window names whom it is for
            let Some(key) = key_of(&asker) else { return };
            if !super::payment_request::for_contact(&app, &key) { return; }
            app.set_page(1);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(4);
            bring_forward(&app);
        }
    });
    let editor = id.clone();
    let main = app.as_weak();
    window.on_edit(move || {
        let (Some(app), Some(index)) = (main.upgrade(), contact_index(&editor)) else { return };
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() {
            app.invoke_contact_edit(index);
            bring_forward(&app);
        }
    });
    let checker = id.clone();
    let main = app.as_weak();
    window.on_compare(move || {
        let (Some(app), Some(index)) = (main.upgrade(), contact_index(&checker)) else { return };
        if app.get_sheet() != 0 { return; }
        app.invoke_contact_compare(index);
        if app.get_sheet() == 6 {
            let _ = app.show();
        }
    });
    let checker = id.clone();
    let main = app.as_weak();
    window.on_peer_check_compare(move || {
        let (Some(app), Some(index)) = (main.upgrade(), contact_index(&checker)) else { return };
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() {
            app.invoke_contact_edit(index);
            app.invoke_contact_code_ask();
            let _ = app.show();
        }
    });
    let dismisser = id.clone();
    let main = app.as_weak();
    window.on_peer_check_dismiss(move || {
        let (Some(app), Some(index)) = (main.upgrade(), contact_index(&dismisser)) else { return };
        app.invoke_dismiss_peer_check_hint(index);
    });
    let chooser = id.clone();
    let main = app.as_weak();
    window.on_choose(move |key| {
        let Some(app) = main.upgrade() else { return };
        choose(&app, &chooser, key.as_str());
    });
    let closing = id.clone();
    window.window().on_close_requested(move || {
        // The contact can change, but this callback always closes this window.
        let closing = closing.clone();
        let _ = slint::invoke_from_event_loop(move || forget_where(|w| Arc::ptr_eq(&w.id, &closing)));
        slint::CloseRequestResponse::HideWindow
    });
    if window.show().is_err() {
        return Opened::No;
    }
    if welcome {
        let size = app.window().size();
        let pos = app.window().position();
        let child = window.window().size();
        let dx = i32::try_from(size.width.saturating_sub(child.width).saturating_sub(12)).unwrap_or(0);
        let dy = i32::try_from(size.height.saturating_sub(child.height).saturating_sub(12)).unwrap_or(0);
        window.window().set_position(slint::PhysicalPosition::new(
            pos.x.saturating_add(dx), pos.y.saturating_add(dy),
        ));
    } else {
        hand_off(app, &c.key, &window);
    }
    OPEN.with(|o| o.borrow_mut().push(Open { id, key: c.key, window, issued_read: 0, applied_read: 0 }));
    read(app);
    Opened::New
}

/// Selects a contact by stable key even if the visible list was refreshed.
fn choose(app: &App, id: &Arc<()>, key: &str) {
    if !matches!(app.get_page(), 1 | 4) || key_of(id).as_deref() == Some(key) {
        return;
    }
    let Some(contact) = with(|f| f.contacts.iter().find(|c| c.key == key).cloned()) else { return };
    // The list of windows is held only to look into it and to write into it:
    // nothing of a window is called meanwhile (audit, report-cross).
    let (existing, current) = OPEN.with(|o| {
        let open = o.borrow();
        (
            open.iter().find(|w| w.key == key).map(|w| w.window.clone_strong()),
            open.iter().find(|w| Arc::ptr_eq(&w.id, id)).map(|w| w.window.clone_strong()),
        )
    });
    if let Some(existing) = existing {
        let _ = existing.show();
        return;
    }
    let Some(window) = current else { return };
    // Let the existing message send finish before moving to another contact.
    if window.get_busy() { return; }
    let changed = OPEN.with(|o| {
        let mut open = o.borrow_mut();
        let Some(current) = open.iter_mut().find(|w| Arc::ptr_eq(&w.id, id)) else { return false };
        // The same window can return to this contact before an older read completes.
        current.applied_read = current.issued_read;
        current.key = contact.key.clone();
        true
    });
    if !changed { return; }
    window.set_welcome(false);
    window.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
    window.set_lines(model(Vec::new()));
    window.set_error(SharedString::new());
    show_contact(app, &window, &contact);
    read(app);
}

fn forget_where(matches: impl Fn(&Open) -> bool) {
    let gone: Vec<Open> = OPEN.with(|o| {
        let mut open = o.borrow_mut();
        let (gone, kept) = std::mem::take(&mut *open).into_iter().partition(matches);
        *open = kept;
        gone
    });
    for w in gone {
        let _ = w.window.hide();
    }
}

/// Closes every window: the wallet locks, or the main window goes.
pub(crate) fn close_all() {
    // The address book in its window goes with them
    super::address_book::close();
    let gone: Vec<Open> = OPEN.with(|o| std::mem::take(&mut *o.borrow_mut()));
    for w in gone {
        w.window.set_lines(model(Vec::new()));
        let _ = w.window.hide();
    }
}

/// The main window has taken over this contact. Keep unsent text and
/// pending sends in their original window until the user finishes there.
pub(super) fn close_duplicate(key: &str) {
    forget_where(|w| w.key == key && !w.window.get_busy() && !w.window.get_has_draft());
}

/// Discard the previous list and any still pending read, preserving drafts.
pub(super) fn cleared(key: &str) {
    OPEN.with(|o| {
        for w in o.borrow_mut().iter_mut().filter(|w| w.key == key) {
            w.applied_read = w.issued_read;
            w.window.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
            w.window.set_lines(model(Vec::new()));
        }
    });
}

/// Closes the windows of contacts that are deleted.
pub(crate) fn close_keys(keys: &[String]) {
    for key in keys {
        forget_where(|w| w.key == *key);
    }
}

fn each(key: &str, f: impl FnOnce(&ChatWindow)) {
    OPEN.with(|o| {
        if let Some(w) = o.borrow().iter().find(|w| w.key == key) {
            f(&w.window);
        }
    });
}

pub(super) fn show_phrase(key: &str, phase: i32, hint: bool) {
    each(key, |window| {
        window.set_phrase(phase);
        window.set_peer_check_hint(hint);
    });
}

fn send(app: &App, window: &ChatWindow, key: String, words: String) {
    if window.get_busy() { return; }
    if !with(|f| f.contacts.iter().find(|c| c.key == key).is_some_and(|c| super::glaux::can_chat(app, c))) {
        return;
    }
    if words.trim().is_empty() {
        return;
    }
    if words.len() > 2000 {
        window.set_error(tr("A message is at most 2000 bytes", "Сообщение — не больше 2000 байт").into());
        return;
    }
    let Some(client) = client() else { return };
    window.set_busy(true);
    window.set_error(SharedString::new());
    let target_window = window.as_weak();
    let asked = super::chat::Asked::new(&key, &words);
    spawn(
        app,
        move || { let out = asked.send(&client); (asked, out) },
        move |app, (asked, out): (super::chat::Asked, Result<Value, CallError>)| {
            asked.answered(&out);
            super::note_command(app, crate::sync::Kind::MessageSend, &out);
            if let Some(window) = target_window.upgrade() {
                match &out {
                    Ok(_) => window.set_sent(!window.get_sent()),
                    Err(e) => window.set_error(say_chat(e).into()),
                }
                window.set_busy(false);
            }
            if out.is_ok() {
                read(app);
            }
        },
    );
}

/// Reads the conversations of the open windows and shows them; with no
/// window open it asks nothing. Called with every reading of the wallet.
pub(crate) fn read(app: &App) {
    let keys = keys();
    if keys.is_empty() {
        return;
    }
    let Some(client) = client() else { return };
    // what the main window knows by now: the names, the theme, the key for messages
    let choices = model(people());
    for key in &keys {
        let contact = with(|f| f.contacts.iter().find(|c| &c.key == key).cloned());
        match contact {
            Some(c) => each(key, |w| {
                sync_theme(app, w);
                w.set_people(choices.clone());
                show_contact(app, w, &c);
            }),
            // The contact is no longer in the wallet.
            None => forget_where(|w| &w.key == key),
        }
    }
    let reads = begin_reads();
    // the other way of each person, and whether the window is of GlauxMail
    let links: std::collections::BTreeMap<String, (String, bool)> = with(|f| reads.iter().filter_map(|(_, key, _)| {
        let glaux = f.contacts.iter().any(|c| c.key == *key && c.glaux);
        Some((key.clone(), (f.links.get(key)?.clone(), glaux)))
    }).collect());
    spawn(
        app,
        move || {
            reads.into_iter()
                .filter_map(|(id, key, sequence)| {
                    let read = |key: &str| MessageList::read(&client.call("paycore.messages.list", json!({ "key": key }), QUICK).ok()?);
                    let mut list = read(&key)?;
                    if let Some((other, glaux)) = links.get(&key) {
                        if let Some(more) = read(other) { list.lines = super::chat::both_ways(&list.lines, *glaux, &more.lines); list.joined = true; }
                    }
                    Some((id, key, sequence, list))
                })
                .collect::<Vec<_>>()
        },
        |_, all| {
            for (id, key, sequence, list) in all {
                display(&id, &key, sequence, list);
            }
        },
    );
}

fn begin_reads() -> Vec<(Arc<()>, String, u64)> {
    OPEN.with(|o| o.borrow_mut().iter_mut().map(|w| {
        w.issued_read = w.issued_read.saturating_add(1);
        (w.id.clone(), w.key.clone(), w.issued_read)
    }).collect())
}

fn display(id: &Arc<()>, key: &str, sequence: u64, list: MessageList) -> bool {
    let window = OPEN.with(|o| {
        let mut open = o.borrow_mut();
        let w = open.iter_mut().find(|w| Arc::ptr_eq(&w.id, id) && w.key == key)?;
        if sequence <= w.applied_read { return None; }
        w.applied_read = sequence;
        Some(w.window.clone_strong())
    });
    let Some(window) = window else { return false };
    let pays = with(|f| super::chat::payments_of(f, &f.plaques, key));
    let glaux = !list.joined && with(|f| f.contacts.iter().any(|c| c.key == key && c.glaux));
    window.set_lines(model(chat_view(&list.lines, &pays, unix_now(), glaux)));
    super::pending_read(&window.global::<crate::ui::ChatRead>(), key, list.received);
    true
}

pub(super) struct MessageList {
    pub(super) lines: Vec<Said>,
    pub(super) received: Option<u64>,
    /// The lines of both ways of the person are here.
    pub(super) joined: bool,
}

impl MessageList {
    pub(super) fn read(list: &Value) -> Option<Self> {
        let lines = list.get("messages")?.as_array()?.iter().map(|m| {
            let out = match m.get("dir")?.as_str()? {
                "out" => true, "in" => false, _ => return None,
            };
            Some((out, m.get("at")?.as_u64()?, super::text(m, "text")?, super::text(m, "state").unwrap_or_default()))
        }).collect::<Option<Vec<_>>>()?;
        let received = list.get("received_in_session").and_then(Value::as_u64)
            .filter(|_| lines.iter().any(|(out, _, words, _)| !*out && !super::groups::is_group(words)));
        Some(Self { lines, received, joined: false })
    }
}

/// The main window, where a form asked for here has opened.
fn bring_forward(app: &App) {
    if app.window().is_minimized() { app.window().set_minimized(false); }
    let _ = app.show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_three_windows_and_one_for_a_contact() {
        let k = |n: &str| n.to_string();
        assert_eq!(room(&[], "a"), Opened::New);
        assert_eq!(room(&[k("a")], "a"), Opened::Already);
        assert_eq!(room(&[k("a"), k("b")], "c"), Opened::New);
        assert_eq!(room(&[k("a"), k("b"), k("c")], "d"), Opened::Full);
        // the contact that has a window is shown it again even when no more may open
        assert_eq!(room(&[k("a"), k("b"), k("c")], "b"), Opened::Already);
        assert_eq!(MOST, 3);
    }

    #[test]
    fn a_window_reads_messages_as_the_main_one_does() -> Result<(), Box<dyn std::error::Error>> {
        let mut list = json!({ "received_in_session": 17, "messages": [
            { "dir": "out", "at": 5, "text": "one", "state": "relay_accepted" },
            { "dir": "in", "at": 7, "text": "two" },
        ]});
        let snapshot = MessageList::read(&list).ok_or("valid response")?;
        assert_eq!(
            snapshot.lines,
            vec![(true, 5, "one".to_string(), "relay_accepted".to_string()), (false, 7, "two".to_string(), String::new())]
        );
        assert_eq!(snapshot.received, Some(17), "the host counter survives bounded history trimming");
        *list.get_mut("received_in_session").ok_or("missing counter")? = Value::Null;
        assert_eq!(MessageList::read(&list).ok_or("legacy response")?.received, None);
        *list.pointer_mut("/messages/1").ok_or("missing second message")? = json!("not a message");
        assert!(MessageList::read(&list).is_none());
        assert!(MessageList::read(&json!({})).is_none());
        assert_eq!(MessageList::read(&json!({"messages": [], "received_in_session": 7})).ok_or("empty list")?.received, None);
        let group = super::super::groups::Wire {
            group: "ab".repeat(16), name: "Friends".into(), members: vec!["01".repeat(32), "02".repeat(32)],
            id: "ef".repeat(16), text: "group text".into(), kind: String::new(),
        }.text().ok_or("group text")?;
        let group_only = json!({"messages":[{"dir":"in","at":8,"text":group}],"received_in_session":7});
        assert_eq!(MessageList::read(&group_only).ok_or("group only")?.received, None);
        Ok(())
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn detached_chat_has_a_send_action_even_at_minimum_width() -> Result<(), Box<dyn std::error::Error>> {
        let surface = crate::keys_tests::window()?;
        let chat = ChatWindow::new()?;
        chat.global::<Theme>().set_tint(crate::ui::Tint::Aurora);
        chat.set_name("A long contact name that should not displace the payment button".into());
        let paid = std::rc::Rc::new(std::cell::Cell::new(false));
        let pressed = paid.clone();
        chat.on_pay(move || pressed.set(true));
        chat.show()?;
        for width in [320, 460] {
            surface.set_size(slint::PhysicalSize::new(width, 640));
            crate::keys_tests::paint(&surface);
            let button = ["Send GRIN", "Отправить GRIN"].iter().find_map(|label|
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&chat, label).next()
            ).ok_or("missing Send GRIN")?;
            let x = button.absolute_position().x;
            assert!(x >= 0. && button.size().width > 0. && x + button.size().width <= width as f32);
            paid.set(false);
            button.mock_single_click(slint::platform::PointerEventButton::Left);
            assert!(paid.get());
        }
        chat.hide()?;
        Ok(())
    }

    fn test_app() -> Result<App, Box<dyn std::error::Error>> {
        slint::platform::set_platform(Box::new(crate::keys_tests::Windows))?;
        let app = App::new()?;
        app.set_page(1);
        Ok(app)
    }

    fn contacts() -> Vec<super::super::ContactRec> {
        use super::super::{ContactRec, contact_phrase};
        ["Alice","Bob"].into_iter().map(|name| ContactRec {
            key: name.into(), npub: String::new(), shown: name.into(), raw_name: name.into(),
            glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false,
            phrase: contact_phrase::Phrase::Unavailable,
        }).collect()
    }

    #[test]
    fn detached_channel_follows_endpoint_after_reorder_and_removal() -> Result<(), Box<dyn std::error::Error>> {
        use crate::ui::{ContactEndpoint, ContactRoutes};
        use slint::Model;
        let app = test_app()?;
        let chat = ChatWindow::new()?;
        let contact = contacts().remove(0);
        let routes = app.global::<ContactRoutes>();
        for i in [1, 0] {
            let mut rows = vec![ContactEndpoint::default(); 2];
            rows[i].key = contact.key.clone().into();
            rows[i].nostr = true;
            rows[i].peer = (1 - i) as i32;
            rows[1 - i].glaux = true;
            rows[1 - i].key = "mail".into();
            routes.set_rows(model(rows));
            show_contact(&app, &chat, &contact);
            assert_eq!(chat.get_channel_index(), i as i32);
            let view = chat.global::<ContactRoutes>().get_rows();
            assert_eq!(view.row_data(1 - i).unwrap().key.as_str(), "mail");
        }
        routes.set_rows(Default::default());
        show_contact(&app, &chat, &contact);
        assert_eq!(chat.get_channel_index(), -1);
        Ok(())
    }

    #[test]
    fn detached_chat_follows_the_main_palette() -> Result<(), Box<dyn std::error::Error>> {
        // Each window needs a separate adapter for a theme hand-off.
        let app = test_app()?;
        let chat = ChatWindow::new()?;
        for tint in [crate::ui::Tint::Aurora, crate::ui::Tint::Honey] {
            app.global::<Theme>().set_tint(tint);
            sync_theme(&app, &chat);
            assert_eq!(chat.global::<Theme>().get_tint(), tint);
        }
        Ok(())
    }

    #[test]
    fn detached_chat_takes_only_its_own_inline_draft_after_opening() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{apply, more, View};
        let app = test_app()?;
        app.window().set_size(slint::PhysicalSize::new(1180, 740));
        more::wire_more(&app);
        apply(&app, View { contacts_known: true, contacts: contacts(), ..Default::default() });
        app.invoke_open_chat(0);
        assert_eq!(app.get_chat_key(), "Alice");
        app.invoke_chat_apart(1);
        assert_eq!(app.get_chat_key(), "Alice");
        let read = app.global::<crate::ui::ChatRead>();
        read.set_moving_draft("unsent".into());
        app.invoke_chat_apart(0);
        read.set_moving_draft(SharedString::new());
        assert_eq!(app.get_chat_index(), -1);
        assert!(app.get_chat_key().is_empty() && with(|f| f.chat.is_none()));
        slint::platform::update_timers_and_animations();
        let alice = OPEN.with(|o| o.borrow().iter().find(|w| w.key == "Alice")
            .map(|w| w.window.clone_strong())).ok_or("Alice")?;
        assert!(alice.window().is_visible() && alice.get_has_draft());
        app.invoke_open_chat(0);
        assert_eq!(app.get_chat_key(), "Alice");
        read.set_moving_draft("another".into());
        app.invoke_chat_apart(0);
        assert_eq!(app.get_chat_key(), "Alice", "preserve both drafts");
        read.set_moving_draft(SharedString::new());
        app.invoke_chat_apart(0);
        assert_eq!(app.get_chat_index(), -1);
        assert!(alice.get_has_draft());
        close_all();
        Ok(())
    }

    #[test]
    fn opening_in_main_closes_only_the_matching_idle_window() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{apply, more, View};
        let app = test_app()?;
        more::wire_more(&app);
        apply(&app, View { contacts_known: true, contacts: contacts(), ..Default::default() });
        assert_eq!(open(&app, 0), Opened::New);
        assert_eq!(open(&app, 1), Opened::New);
        let bob = OPEN.with(|o| o.borrow().last().map(|w| w.window.clone_strong())).ok_or("Bob")?;
        super::super::modules_apart::wire(&app);
        app.invoke_cover(true);
        assert!(bob.get_private_screen());
        assert_eq!(open(&app, 0), Opened::No);
        app.invoke_cover(false);
        assert!(!bob.get_private_screen());
        app.invoke_open_chat(5);
        assert_eq!(keys(), ["Alice", "Bob"]);
        bob.set_busy(true);
        app.invoke_open_chat(1);
        assert!(bob.window().is_visible());
        bob.set_busy(false);
        #[cfg(feature = "layout-audit")]
        {
            let alice = OPEN.with(|o| o.borrow().first().map(|w| w.window.clone_strong())).ok_or("Alice")?;
            alice.window().set_size(slint::PhysicalSize::new(460, 640));
            alice.set_can_write(true);
            slint::platform::update_timers_and_animations();
            let input = ["Message", "Сообщение"].iter().find_map(|label|
                i_slint_backend_testing::ElementHandle::find_by_accessible_label(&alice, label).next()
            ).ok_or("missing message field")?;
            input.mock_single_click(slint::platform::PointerEventButton::Left);
            alice.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "A".into() });
            alice.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: "A".into() });
            assert!(alice.get_has_draft());
            app.invoke_cover(true);
            assert!(alice.get_private_screen() && alice.get_has_draft());
            app.invoke_cover(false);
            assert!(!alice.get_private_screen() && alice.get_has_draft());
            app.invoke_open_chat(0);
            assert!(alice.window().is_visible() && alice.get_has_draft());
        }
        let mut reordered = contacts();
        reordered.reverse();
        apply(&app, View { contacts_known: true, contacts: reordered, ..Default::default() });
        app.set_page(1);
        app.window().set_size(slint::PhysicalSize::new(1000, 740));
        app.global::<crate::ui::Marketplace>().set_tab(2);
        app.invoke_open_chat(0);
        assert_eq!(app.global::<crate::ui::Marketplace>().get_tab(), 0);
        assert_eq!(app.get_chat_key(), "Bob");
        assert!(!bob.window().is_visible());
        assert_eq!(keys(), ["Alice"]);
        assert_eq!(open(&app, 0), Opened::New);
        close_all();
        Ok(())
    }

    #[test]
    fn a_detached_window_acknowledges_only_a_displayed_current_response() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{apply, ConversationSummary, View};
        let app = test_app()?;
        let view = |received| View {
            contacts_known: true,
            contacts: contacts(),
            summaries: Some(vec![ConversationSummary {
                preview: None,
                key: "Alice".into(), count: received, last_at: 123, received: Some(received), revision: None,
            }]),
            ..Default::default()
        };
        let list = |received| MessageList {
            lines: vec![(false, 123, "displayed".into(), String::new())], received: Some(received), joined: false,
        };
        apply(&app, view(0));
        apply(&app, view(2));
        assert_eq!(app.get_unread_contacts(), 2);
        assert_eq!(open(&app, 0), Opened::New);
        apply(&app, view(2));
        assert_eq!(app.get_unread_contacts(), 2, "no list arrived for the open window");
        let (id,key,first) = begin_reads().pop().ok_or("missing window")?;
        choose(&app, &id, "Bob");
        choose(&app, &id, "Alice");
        assert!(!display(&id, &key, first, list(2)), "delayed result for a previous visit");
        let (_,_,older) = begin_reads().pop().ok_or("missing older request")?;
        let (_,_,newer) = begin_reads().pop().ok_or("missing newer request")?;
        assert!(display(&id, &key, newer, list(1)));
        let report_visible = |key: &str| each(key, |w| {
            let viewport = w.global::<crate::ui::ChatRead>();
            viewport.invoke_displayed(key.into(), viewport.get_watermark());
        });
        report_visible(&key);
        assert!(!display(&id, &key, older, list(2)), "out-of-order callback cannot replace the displayed snapshot");
        apply(&app, view(3));
        assert_eq!(app.get_unread_contacts(), 2, "only the one displayed incoming message was acknowledged");
        let (_,_,late) = begin_reads().pop().ok_or("missing pending request")?;
        close_all();
        assert_eq!(open(&app, 0), Opened::New);
        assert!(!display(&id, &key, late, list(3)), "new window must read its own list");
        let (id,key,current) = begin_reads().pop().ok_or("missing reopened request")?;
        assert!(display(&id, &key, current, list(3)));
        report_visible(&key);
        assert_eq!(slint::Model::row_count(&app.global::<crate::ui::NoticeFeed>().get_floating()), 0, "reading in the detached window clears its notices");
        close_all();
        apply(&app, view(3));
        assert_eq!(app.get_unread_contacts(), 0);
        Ok(())
    }
}
