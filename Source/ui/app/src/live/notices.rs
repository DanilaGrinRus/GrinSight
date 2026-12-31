//! The notices of this session: the address book, the contacts, the
//! listings. The bell keeps them in one list (`grouped`); what waits for a
//! decision stands at the top of the page and messages are counted at
//! "People", so neither is repeated there. Nothing is written to disk.
use super::*;
pub(super) mod grouped;
use crate::ui::{Activity, Marketplace};
use std::collections::BTreeMap;

pub(crate) const BOOK: usize = 0;
pub(crate) const CONTACTS: usize = 1;
pub(crate) const BOARD: usize = 2;
/// The most kept of one kind of thing; the oldest go first.
const MOST: usize = 100;

#[derive(Default)]
struct Notices {
    /// the unread count of each contact as last seen; None before the first look
    unread: Option<BTreeMap<String, i32>>,
    board_unseen: Option<i32>,
    publish_state: String,
}

thread_local! {
    static NOTICES: RefCell<Notices> = RefCell::new(Notices::default());
}

/// Notes one notice of `kind`.
pub(super) fn note(app: &App, kind: usize, text: &str, target: &str) {
    if kind > BOARD || text.trim().is_empty() {
        return;
    }
    grouped::note(app, kind, text, target);
}

/// The contacts as now shown: (key, name, unread, last words). A contact
/// whose unread count grew makes a notice; the first look only remembers.
pub(super) fn contacts(app: &App, now: &[(String, String, i32, String)]) {
    let fresh: Vec<(String, String)> = NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        let current: BTreeMap<_, _> = now.iter().map(|(key, _, unread, _)| (key.clone(), *unread)).collect();
        let before = n.unread.replace(current);
        let Some(before) = before else { return Vec::new() };
        now.iter().filter(|(key, _, unread, _)| *unread > before.get(key).copied().unwrap_or(0))
            .map(|(key, name, _, last)| {
                let text = if last.is_empty() { fill(tr("New message from {}", "Новое сообщение от {}"), &[name]) } else { format!("{name}: {last}") };
                (key.clone(), text)
            }).collect()
    });
    for (key, text) in fresh {
        note(app, CONTACTS, &text, &key);
    }
}

/// Only the message list actually shown to the owner can clear its notices.
/// Update the baseline now so a new arrival before the next refresh is counted.
pub(super) fn displayed(app: &App, key: &str, remaining: i32) {
    NOTICES.with(|n| {
        if let Some(last) = n.borrow_mut().unread.as_mut().and_then(|counts| counts.get_mut(key)) { *last = remaining; }
    });
    if remaining == 0 { grouped::read_chat(app, key, false); }
}

/// Clear only this contact's previews and reset the notification baseline.
pub(super) fn cleared(app: &App, key: &str) {
    grouped::read_chat(app, key, true);
    NOTICES.with(|n| {
        if let Some(last) = n.borrow_mut().unread.as_mut() { last.remove(key); }
    });
}

/// The board's count of replies not seen; a rise makes a notice.
pub(super) fn board_unseen(app: &App, unseen: i32) {
    let grew = NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        let before = n.board_unseen.replace(unseen);
        before.is_some_and(|before| unseen > before)
    });
    if grew {
        note(app, BOARD, &fill(tr("New replies on the board: {}", "Новые ответы на доске: {}"), &[&unseen.to_string()]), "");
    }
}

/// A publication that ended: my contact goes to the address book's journal,
/// a listing to the listings'.
pub(super) fn publication(app: &App) {
    let m = app.global::<Marketplace>();
    let state = m.get_publish_state().to_string();
    let changed = NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        (n.publish_state != state).then(|| std::mem::replace(&mut n.publish_state, state.clone()))
    });
    if changed.is_none() || !matches!(state.as_str(), "accepted" | "refused" | "unknown") {
        return;
    }
    let contact = m.get_publish_kind() == "people";
    let text = match (state.as_str(), m.get_publish_kind().as_str(), contact) {
        ("accepted", "withdraw", _) => tr("Listing withdrawn", "Объявление снято"),
        ("accepted", "extend", _) => tr("Listing extended", "Объявление продлено"),
        (_, "withdraw", _) => tr("Withdrawal not confirmed", "Снятие объявления не подтверждено"),
        (_, "extend", _) => tr("Extension not confirmed", "Продление объявления не подтверждено"),
        ("accepted", _, true) => tr("My contact is published in the address book of the board", "Мой контакт опубликован в адресной книге доски"),
        ("accepted", _, false) => tr("The listing is published", "Объявление опубликовано"),
        ("unknown", _, true) => tr("Contact publication unconfirmed", "Публикация контакта не подтверждена"),
        ("unknown", _, false) => tr("Publication unconfirmed", "Публикация не подтверждена"),
        (_, _, true) => tr("My contact was not published: send it again", "Мой контакт не опубликован: отправьте заново"),
        (_, _, false) => tr("The listing was not published: send it again", "Объявление не опубликовано: отправьте заново"),
    };
    note(app, if contact { BOOK } else { BOARD }, text, "");
}

/// A decision the wallet carried out. Asked and refused ones never come here.
pub(super) fn decided(app: &App, accepted: bool, who: &str, what: &str) {
    grouped::decided(app, accepted, who, what);
}

pub(super) fn wire(app: &App) {
    grouped::wire(app);
}

/// A newly opened wallet starts with no notices.
pub(super) fn forget(app: &App) {
    grouped::forget(app);
    app.global::<Activity>().set_open(-1);
    NOTICES.with(|n| *n.borrow_mut() = Notices::default());
}
