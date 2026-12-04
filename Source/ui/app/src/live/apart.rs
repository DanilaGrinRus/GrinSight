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

/// How many conversations may be open in windows of their own.
pub(crate) const MOST: usize = 3;

struct Open {
    id: Arc<()>,
    key: String,
    window: ChatWindow,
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

/// Conversations shown in separate, non-minimized windows.
pub(super) fn visible_keys() -> Vec<String> {
    OPEN.with(|o| {
        o.borrow().iter()
            .filter(|w| w.window.window().is_visible() && !w.window.window().is_minimized())
            .map(|w| w.key.clone())
            .collect()
    })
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

/// Opens the conversation with the contact at `index` in a window of its own.
pub(crate) fn open(app: &App, index: i32) -> Opened {
    let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return Opened::No };
    match room(&keys(), &c.key) {
        Opened::Already => {
            OPEN.with(|o| {
                if let Some(w) = o.borrow().iter().find(|w| w.key == c.key) {
                    let _ = w.window.show();
                }
            });
            return Opened::Already;
        }
        Opened::Full => return Opened::Full,
        Opened::New | Opened::No => {}
    }
    let Ok(window) = ChatWindow::new() else { return Opened::No };
    window.global::<Theme>().set_name(app.global::<Theme>().get_name());
    show_contact(app, &window, &c);
    window.set_people(model(people()));
    let id = Arc::new(());

    let sender = id.clone();
    let target_window = window.as_weak();
    let main = app.as_weak();
    window.on_send(move |words| {
        let (Some(app), Some(key), Some(window)) = (main.upgrade(), key_of(&sender), target_window.upgrade()) else { return };
        send(&app, &window, key, words.to_string());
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
            let shown = key_of(&asker).and_then(|key| with(|f| f.contacts.iter().find(|c| c.key == key).map(|c| c.shown.clone())));
            app.global::<crate::ui::InvoiceFor>().set_name(shown.unwrap_or_default().into());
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
        app.invoke_contact_compare(index);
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
    OPEN.with(|o| o.borrow_mut().push(Open { id, key: c.key, window }));
    read(app);
    Opened::New
}

/// Selects a contact by stable key even if the visible list was refreshed.
fn choose(app: &App, id: &Arc<()>, key: &str) {
    if !matches!(app.get_page(), 1 | 4 | 5) || key_of(id).as_deref() == Some(key) {
        return;
    }
    let Some(contact) = with(|f| f.contacts.iter().find(|c| c.key == key).cloned()) else { return };
    let changed = OPEN.with(|o| {
        let mut open = o.borrow_mut();
        if let Some(existing) = open.iter().find(|w| w.key == key) {
            let _ = existing.window.show();
            return false;
        }
        let Some(current) = open.iter_mut().find(|w| Arc::ptr_eq(&w.id, id)) else { return false };
        // Let the existing message send finish before moving to another contact.
        if current.window.get_busy() { return false; }
        current.key = contact.key.clone();
        current.window.set_lines(model(Vec::new()));
        current.window.set_error(SharedString::new());
        show_contact(app, &current.window, &contact);
        true
    });
    if changed {
        read(app);
    }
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
    let gone: Vec<Open> = OPEN.with(|o| std::mem::take(&mut *o.borrow_mut()));
    for w in gone {
        w.window.set_lines(model(Vec::new()));
        let _ = w.window.hide();
    }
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
    spawn(
        app,
        move || client.call("paycore.messages.send", json!({ "key": key, "text": words }), QUICK),
        move |app, out: Result<Value, CallError>| {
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
    let theme = app.global::<Theme>().get_name();
    let choices = model(people());
    for key in &keys {
        let contact = with(|f| f.contacts.iter().find(|c| &c.key == key).cloned());
        match contact {
            Some(c) => each(key, |w| {
                w.global::<Theme>().set_name(theme);
                w.set_people(choices.clone());
                show_contact(app, w, &c);
            }),
            // The contact is no longer in the wallet.
            None => forget_where(|w| &w.key == key),
        }
    }
    spawn(
        app,
        move || {
            keys.into_iter()
                .filter_map(|key| {
                    let list = client.call("paycore.messages.list", json!({ "key": key }), QUICK).ok()?;
                    Some((key, said(&list)))
                })
                .collect::<Vec<(String, Vec<Said>)>>()
        },
        |_, all| {
            let now = unix_now();
            for (key, lines) in all {
                let pays = with(|f| f.plaques.get(&key).cloned().unwrap_or_default());
                let glaux = with(|f| f.contacts.iter().any(|c| c.key == key && c.glaux));
                each(&key, |w| w.set_lines(model(chat_view(&lines, &pays, now, glaux))));
            }
        },
    );
}

/// The messages of one answer of `paycore.messages.list`.
pub(super) fn said(list: &Value) -> Vec<Said> {
    list.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            (
                super::text(m, "dir").as_deref() == Some("out"),
                m.get("at").and_then(Value::as_u64).unwrap_or(0),
                super::text(m, "text").unwrap_or_default(),
                super::text(m, "state").unwrap_or_default(),
            )
        })
        .collect()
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
    fn a_window_reads_messages_as_the_main_one_does() {
        let list = json!({ "messages": [
            { "dir": "out", "at": 5, "text": "one", "state": "relay_accepted" },
            { "dir": "in", "at": 7, "text": "two" },
            "not a message",
        ]});
        assert_eq!(
            said(&list),
            vec![(true, 5, "one".to_string(), "relay_accepted".to_string()), (false, 7, "two".to_string(), String::new()), (false, 0, String::new(), String::new())]
        );
        assert!(said(&json!({})).is_empty());
    }
}
