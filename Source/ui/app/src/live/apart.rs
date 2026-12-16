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
use slint::{ComponentHandle, SharedString};
use std::cell::RefCell;
use std::sync::Arc;

// Separate Slint windows each own their theme globals.
fn sync_theme(app: &App, window: &ChatWindow) {
    let src = app.global::<Theme>();
    let dst = window.global::<Theme>();
    dst.set_name(src.get_name());
    dst.set_tint(src.get_tint());
    dst.set_flow(src.get_flow());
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
        name: c.shown.clone().into(),
    }).collect())
}

fn show_contact(app: &App, window: &ChatWindow, c: &super::ContactRec) {
    let ready = super::glaux::can_chat(app, c);
    window.set_peer_key(c.key.clone().into());
    window.set_name(c.shown.clone().into());
    window.set_checked(c.checked);
    let (phase, hint) = with(|f| (super::contact_phrase::shown(app, c, &f.phrase_checks), f.phrase_checks.hint(c)));
    window.set_phrase(phase);
    window.set_peer_check_hint(hint);
    window.set_mismatch(with(|f| super::contact_phrase_mismatch(&f.contact_mismatches, c)));
    window.set_note(name_note(c, ready).into());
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
pub(crate) fn open(app: &App, index: i32) -> Opened {
    if app.get_private_screen() { return Opened::No; }
    let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return Opened::No };
    match room(&keys(), &c.key) {
        Opened::Already => {
            let existing = OPEN.with(|o| o.borrow().iter().find(|w| w.key == c.key)
                .map(|w| w.window.clone_strong()));
            if let Some(window) = existing {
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
    sync_theme(app, &window);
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
    // 0.5.2B: a request for GRIN in this window's conversation
    let asks = id.clone();
    let main = app.as_weak();
    window.global::<crate::ui::PayRequest>().on_pay(move |link| {
        let (Some(app), Some(key)) = (main.upgrade(), key_of(&asks)) else { return };
        super::payment_request::pay(&app, &key, &link);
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
        app.invoke_contact_pay(index);
    });
    let main = app.as_weak();
    let asker = id.clone();
    window.on_ask(move || {
        let Some(app) = main.upgrade() else { return };
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() {
            // 0.4.9A: the invoice window names whom it is for
            let Some(key) = key_of(&asker) else { return };
            if !super::payment_request::for_contact(&app, &key) { return; }
            app.set_page(1);
            app.set_sheet_error(SharedString::new());
            app.set_sheet(4);
        }
    });
    let editor = id.clone();
    let main = app.as_weak();
    window.on_edit(move || {
        let (Some(app), Some(index)) = (main.upgrade(), contact_index(&editor)) else { return };
        if matches!(app.get_page(), 1 | 4) && app.get_sheet() == 0 && !app.get_sheet_busy() {
            app.invoke_contact_edit(index);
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
        if matches!(app.get_page(), 1 | 4 | 5) && app.get_sheet() == 0 && !app.get_sheet_busy() {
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
    hand_off(app, &c.key, &window);
    OPEN.with(|o| o.borrow_mut().push(Open { id, key: c.key, window, issued_read: 0, applied_read: 0 }));
    read(app);
    Opened::New
}

/// Selects a contact by stable key even if the visible list was refreshed.
fn choose(app: &App, id: &Arc<()>, key: &str) {
    if !matches!(app.get_page(), 1 | 4 | 5) || key_of(id).as_deref() == Some(key) {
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
    // 0.5.3: the address book in its window goes with them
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
    spawn(
        app,
        move || {
            reads.into_iter()
                .filter_map(|(id, key, sequence)| {
                    let list = client.call("paycore.messages.list", json!({ "key": key }), QUICK).ok()?;
                    Some((id, key, sequence, MessageList::read(&list)?))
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
    let pays = with(|f| f.plaques.get(key).cloned().unwrap_or_default());
    let glaux = with(|f| f.contacts.iter().any(|c| c.key == key && c.glaux));
    window.set_lines(model(chat_view(&list.lines, &pays, unix_now(), glaux)));
    super::pending_read(&window.global::<crate::ui::ChatRead>(), key, list.received);
    true
}

pub(super) struct MessageList {
    pub(super) lines: Vec<Said>,
    pub(super) received: Option<u64>,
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
        Some(Self { lines, received })
    }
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
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(surface.clone())))?;
        let chat = ChatWindow::new()?;
        chat.global::<Theme>().set_tint(crate::ui::Tint::Aurora);
        chat.global::<Theme>().set_flow(true);
        chat.set_name("A long contact name that should not displace the payment button".into());
        let paid = std::rc::Rc::new(std::cell::Cell::new(false));
        let pressed = paid.clone();
        chat.on_pay(move || pressed.set(true));
        chat.show()?;
        for width in [320, 460] {
            surface.set_size(slint::PhysicalSize::new(width, 640));
            slint::platform::update_timers_and_animations();
            surface.request_redraw();
            surface.draw_if_needed(|renderer| {
                let mut frame = vec![slint::platform::software_renderer::PremultipliedRgbaColor::default(); width as usize * 640];
                renderer.render(&mut frame, width as usize);
            });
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
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        struct Windows;
        impl slint::platform::Platform for Windows {
            fn create_window_adapter(&self) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
        }
        slint::platform::set_platform(Box::new(Windows))?;
        let app = App::new()?;
        app.set_page(1);
        Ok(app)
    }

    fn contacts() -> Vec<super::super::ContactRec> {
        use super::super::{ContactRec, contact_phrase};
        ["Alice","Bob"].into_iter().map(|name| ContactRec {
            key: name.into(), npub: String::new(), shown: name.into(), raw_name: name.into(),
            glaux: false, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false,
            phrase: contact_phrase::Phrase::Unavailable,
        }).collect()
    }

    #[test]
    fn detached_chat_follows_the_main_palette() -> Result<(), Box<dyn std::error::Error>> {
        // Each window needs a separate adapter for a theme hand-off.
        let app = test_app()?;
        let chat = ChatWindow::new()?;
        for (tint, flow) in [(crate::ui::Tint::Aurora, true), (crate::ui::Tint::Honey, false)] {
            app.global::<Theme>().set_tint(tint);
            app.global::<Theme>().set_flow(flow);
            sync_theme(&app, &chat);
            assert_eq!(chat.global::<Theme>().get_tint(), tint);
            assert_eq!(chat.global::<Theme>().get_flow(), flow);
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
                key: "Alice".into(), count: received, last_at: 123, received: Some(received), revision: None,
            }]),
            ..Default::default()
        };
        let list = |received| MessageList {
            lines: vec![(false, 123, "displayed".into(), String::new())], received: Some(received),
        };
        apply(&app, view(0));
        apply(&app, view(2));
        assert_eq!(app.get_unread_contacts(), 2);
        assert_eq!(open(&app, 0), Opened::New);
        apply(&app, view(2));
        assert_eq!(app.get_unread_contacts(), 2, "no list arrived for the open window");
        let activity = app.global::<crate::ui::Activity>();
        assert_eq!(activity.get_contacts(), 1);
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
        assert_eq!(activity.get_contacts(), 0, "reading in the detached window clears its notices");
        close_all();
        apply(&app, view(3));
        assert_eq!(app.get_unread_contacts(), 0);
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026): `choose` (apart.rs:258-285) calls
    // `existing.window.show()` and `show_contact(..)` while the list of open
    // windows is mutably borrowed. Three conversations are opened in windows
    // of their own, every window is drawn (so that what is made on drawing
    // exists and its `init` has run), and the contact is chosen from inside a
    // window the three ways the code has: a contact whose window is visible,
    // one whose window was just closed (hidden, not yet forgotten), and a
    // contact with no window. A second borrow of the list would be a panic.
    #[test]
    fn sec_probe_choosing_a_contact_does_not_borrow_the_windows_twice() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{apply, more, View};
        use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
        use std::panic::{catch_unwind, AssertUnwindSafe};
        use std::rc::Rc;
        thread_local! {
            static SURFACES: RefCell<Vec<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(Vec::new()) };
        }
        struct Windows;
        impl slint::platform::Platform for Windows {
            fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
                let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
                SURFACES.with(|s| s.borrow_mut().push(window.clone()));
                Ok(window)
            }
        }
        let paint = || {
            slint::platform::update_timers_and_animations();
            let all: Vec<_> = SURFACES.with(|s| s.borrow().clone());
            for window in all {
                window.set_size(slint::PhysicalSize::new(700, 640));
                let mut frame = vec![PremultipliedRgbaColor::default(); 700 * 640];
                window.request_redraw();
                window.draw_if_needed(|renderer| {
                    renderer.render(&mut frame, 700);
                });
            }
        };
        let words = |out: std::thread::Result<()>| match out {
            Ok(()) => "no panic".to_owned(),
            Err(why) => format!(
                "PANIC: {}",
                why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_else(|| "(no words)".into())
            ),
        };
        let free = || OPEN.with(|o| o.try_borrow_mut().is_ok());

        slint::platform::set_platform(Box::new(Windows))?;
        let app = App::new()?;
        app.set_page(1);
        app.show()?;
        more::wire_more(&app);
        let mut people = contacts();
        for (name, glaux) in [("Carol", true), ("Dave", false)] {
            let mut one = people.first().cloned().ok_or("contact")?;
            one.key = name.into();
            one.shown = name.into();
            one.raw_name = name.into();
            one.glaux = glaux;
            people.push(one);
        }
        apply(&app, View { contacts_known: true, contacts: people, npub: Some("npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d".into()), ..Default::default() });
        assert_eq!(open(&app, 0), Opened::New);
        assert_eq!(open(&app, 1), Opened::New);
        paint();
        let window = |key: &str| OPEN.with(|o| o.borrow().iter().find(|w| w.key == key).map(|w| w.window.clone_strong()));
        let alice = window("Alice").ok_or("Alice")?;
        let bob = window("Bob").ok_or("Bob")?;
        println!("PROBE choose: windows open: {:?}; surfaces made: {}", keys(), SURFACES.with(|s| s.borrow().len()));

        let out = catch_unwind(AssertUnwindSafe(|| {
            alice.invoke_choose("Bob".into());
            paint();
        }));
        println!("PROBE choose: from Alice's window, Bob (his window is visible; show() under the borrow): {}; windows {:?}; the list is free: {}", words(out), keys(), free());

        // Bob's window closed by its cross: hidden at once, forgotten on the next turn of the loop
        bob.hide()?;
        let out = catch_unwind(AssertUnwindSafe(|| {
            alice.invoke_choose("Bob".into());
            paint();
        }));
        println!(
            "PROBE choose: from Alice's window, Bob (his window hidden, still listed; show() under the borrow): {}; Bob's window visible again: {}; the list is free: {}",
            words(out), bob.window().is_visible(), free()
        );

        for name in ["Carol", "Dave", "Alice"] {
            let out = catch_unwind(AssertUnwindSafe(|| {
                alice.invoke_choose(name.into());
                paint();
            }));
            println!(
                "PROBE choose: from Alice's window, {name} (no window of its own; show_contact() under the borrow): {}; the window now shows {:?}; windows {:?}; the list is free: {}",
                words(out), alice.get_peer_key().as_str(), keys(), free()
            );
        }
        // the refresh of the wallet with the windows open, and the windows drawn again
        let out = catch_unwind(AssertUnwindSafe(|| {
            for _ in 0..3 {
                apply(&app, View { contacts_known: true, contacts: contacts(), ..Default::default() });
                read(&app);
                paint();
            }
        }));
        println!("PROBE choose: three refreshes with one contact gone from the wallet: {}; windows {:?}; the list is free: {}", words(out), keys(), free());
        // by hand: what a second borrow would do
        let out = catch_unwind(AssertUnwindSafe(|| OPEN.with(|o| {
            let _held = o.borrow_mut();
            let _ = keys();
        })));
        println!("PROBE choose: by hand, keys() asked while the list is mutably borrowed: {}", words(out));
        close_all();
        Ok(())
    }
}
