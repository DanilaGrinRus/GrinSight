//! 0.5.3B: the notices of this session, by where they come from: the address
//! book (0), the contacts (1), the listings (2). Each kind has its journal in
//! the block under the conversations and a counter of what is not seen yet.
//! Nothing is written to disk; with the notices off, they are still kept in
//! the journals, only the counters stay at zero.
use super::*;
pub(super) mod grouped;
use crate::ui::{Activity, Marketplace, NoticeRow};
use std::collections::BTreeMap;

pub(crate) const BOOK: usize = 0;
pub(crate) const CONTACTS: usize = 1;
pub(crate) const BOARD: usize = 2;
/// The most notices kept of one kind; the oldest go first.
const MOST: usize = 100;

#[derive(Clone)]
struct Notice {
    text: String,
    at: u64,
    /// what pressing it opens: a contact's key, or nothing
    target: String,
}

#[derive(Default)]
struct Notices {
    kinds: [Vec<Notice>; 3],
    unseen: [u32; 3],
    // Bounded per contact. A busy conversation may evict a journal row,
    // but it cannot mark somebody else's message as read.
    pending: BTreeMap<String, Vec<u64>>,
    /// the unread count of each contact as last seen; None before the first look
    unread: Option<BTreeMap<String, i32>>,
    board_unseen: Option<i32>,
    publish_state: String,
    /// the kind shown in the journal now
    shown: usize,
}

thread_local! {
    static NOTICES: RefCell<Notices> = RefCell::new(Notices::default());
}

/// Notes one notice of `kind`.
pub(super) fn note(app: &App, kind: usize, text: &str, target: &str) {
    if kind > BOARD || text.trim().is_empty() {
        return;
    }
    let muted = app.global::<crate::ui::Settings>().get_notices_muted();
    let pending_through = if kind == CONTACTS && !muted {
        with(|f| f.seen.get(target).map(|mark| mark.summary))
    } else { None };
    NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        if let Some(end) = pending_through {
            let pending = n.pending.entry(target.to_owned()).or_default();
            pending.push(end);
            if pending.len() > MOST { pending.remove(0); }
        }
        let Some(list) = n.kinds.get_mut(kind) else { return };
        list.push(Notice { text: text.to_owned(), at: unix_now(), target: target.to_owned() });
        if list.len() > MOST { list.remove(0); }
        if !muted && kind != CONTACTS {
            if let Some(count) = n.unseen.get_mut(kind) {
                *count = count.saturating_add(1);
            }
        }
    });
    grouped::note(app, kind, text, target);
    show(app);
}

fn show(app: &App) {
    let activity = app.global::<Activity>();
    let now = unix_now();
    NOTICES.with(|n| {
        let n = n.borrow();
        activity.set_book(i32::try_from(n.unseen[BOOK]).unwrap_or(i32::MAX));
        let pending: usize = n.pending.values().map(Vec::len).sum();
        activity.set_contacts(i32::try_from(pending).unwrap_or(i32::MAX));
        activity.set_board(i32::try_from(n.unseen[BOARD]).unwrap_or(i32::MAX));
        let rows: Vec<NoticeRow> = n.kinds.get(n.shown).into_iter().flatten().rev().map(|notice| NoticeRow {
            category: i32::try_from(n.shown).unwrap_or(0),
            text: notice.text.clone().into(),
            when: chat_time(notice.at, now).into(),
        }).collect();
        activity.set_journal(model(rows));
    });
}

/// The contacts as now shown: (key, name, unread, last words). A contact
/// whose unread count grew makes a notice; the first look only remembers.
pub(super) fn contacts(app: &App, now: &[(String, String, i32, String)]) {
    let mut pruned = false;
    let fresh: Vec<(String, String)> = NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        let current: BTreeMap<_, _> = now.iter().map(|(key, _, unread, _)| (key.clone(), *unread)).collect();
        let previous = n.pending.len();
        n.pending.retain(|key, _| current.get(key).is_some_and(|&count| count > 0));
        let journal_len = n.kinds[CONTACTS].len();
        n.kinds[CONTACTS].retain(|row| current.contains_key(&row.target));
        pruned = n.pending.len() != previous || n.kinds[CONTACTS].len() != journal_len;
        let before = n.unread.replace(current);
        let Some(before) = before else { return Vec::new() };
        now.iter().filter(|(key, _, unread, _)| *unread > before.get(key).copied().unwrap_or(0))
            .map(|(key, name, _, last)| {
                let text = if last.is_empty() { fill(tr("New message from {}", "Новое сообщение от {}"), &[name]) } else { format!("{name}: {last}") };
                (key.clone(), text)
            }).collect()
    });
    if pruned && fresh.is_empty() { show(app); }
    for (key, text) in fresh {
        note(app, CONTACTS, &text, &key);
    }
}

/// Only the message list actually shown to the owner can clear its notices.
/// Update the baseline now so a new arrival before the next refresh is counted.
pub(super) fn displayed(app: &App, key: &str, through: u64, remaining: i32) {
    let changed = NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        if let Some(last) = n.unread.as_mut().and_then(|counts| counts.get_mut(key)) {
            *last = remaining;
        }
        let Some(pending) = n.pending.get_mut(key) else { return false };
        let before = pending.len();
        pending.retain(|&end| end > through);
        before != pending.len()
    });
    if remaining == 0 { grouped::read_chat(app, key, false); }
    if changed { show(app); }
}

/// Clear only this contact's previews and reset the notification baseline.
pub(super) fn cleared(app: &App, key: &str) {
    grouped::read_chat(app, key, true);
    NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        n.kinds[CONTACTS].retain(|notice| notice.target != key);
        n.pending.remove(key);
        if let Some(last) = n.unread.as_mut() { last.remove(key); }
    });
    show(app);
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

thread_local! {
    /// What the owner accepted or declined, newest first; gone with the session.
    static DECISIONS: RefCell<std::collections::VecDeque<(bool, String, String, u64)>> = const { RefCell::new(std::collections::VecDeque::new()) };
}

/// A decision the wallet carried out. Asked and refused ones never come here.
pub(super) fn decided(app: &App, accepted: bool, who: &str, what: &str) {
    let now = chat::unix_now();
    let rows = DECISIONS.with_borrow_mut(|list| {
        list.push_front((accepted, who.to_owned(), what.to_owned(), now));
        list.truncate(100);
        list.iter().map(|(accepted, who, what, at)| crate::ui::DecisionRow {
            accepted: *accepted, who: who.as_str().into(), what: what.as_str().into(), when: chat::chat_time(*at, now).into(),
        }).collect::<Vec<_>>()
    });
    app.global::<crate::ui::Activity>().set_decisions(model(rows));
}

pub(super) fn wire(app: &App) {
    grouped::wire(app);
    let activity = app.global::<Activity>();
    let weak = app.as_weak();
    activity.on_seen(move |kind| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(kind) = usize::try_from(kind) else { return };
        if kind > BOARD { return; }
        NOTICES.with(|n| {
            let mut n = n.borrow_mut();
            let Some(count) = n.unseen.get_mut(kind) else { return };
            *count = 0;
            if kind == CONTACTS {
                n.pending.clear();
            }
            n.shown = kind;
        });
        show(&app);
    });
    let weak = app.as_weak();
    activity.on_act(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else { return };
        // the journal shows the newest first
        let (kind, notice) = NOTICES.with(|n| {
            let n = n.borrow();
            (n.shown, n.kinds.get(n.shown).and_then(|list| list.iter().rev().nth(index)).cloned())
        });
        let Some(notice) = notice else { return };
        app.global::<Activity>().set_open(-1);
        match kind {
            CONTACTS => {
                let at = with(|f| f.contacts.iter().position(|c| c.key == notice.target));
                if let Some(at) = at.and_then(|at| i32::try_from(at).ok()) { app.invoke_open_chat(at); }
            }
            BOOK => app.invoke_address_book(),
            _ => {
                let m = app.global::<Marketplace>();
                m.set_people(false);
                m.set_modules_view(1);
                m.set_modules_open(true);
                m.invoke_pick(4);
            }
        }
    });
}

/// A newly opened wallet starts with no notices.
pub(super) fn forget(app: &App) {
    grouped::forget(app);
    app.global::<Activity>().set_open(-1);
    NOTICES.with(|n| *n.borrow_mut() = Notices::default());
    DECISIONS.with_borrow_mut(std::collections::VecDeque::clear);
    app.global::<Activity>().set_decisions(Default::default());
    show(app);
}
