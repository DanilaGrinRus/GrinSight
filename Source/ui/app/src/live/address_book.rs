//! 0.5.3: the address book in a small window of its own, on a computer.
//!
//! It shows the contacts the main window shows, with the same search; a
//! name opens its conversation in the main window, «Add» the main window's
//! form for a contact. One such window at most. It goes with the wallet:
//! locking it or closing the main window closes it, as with the
//! conversations in windows of their own.
use crate::ui::{AddressBookWindow, App, ChatRequests, Find, Groups, Marketplace, Settings, Theme};
use slint::Model;
use slint::ComponentHandle;
use std::cell::RefCell;

thread_local! {
    // Search results belong to this window. A pending write belongs to the
    // session and must still suppress duplicates after closing the window.
    static FOUND: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
    static ADDING: RefCell<std::collections::BTreeSet<String>> = const { RefCell::new(std::collections::BTreeSet::new()) };
    static OPEN: RefCell<Option<AddressBookWindow>> = const { RefCell::new(None) };
    // Only a sheet opened by this exact book may bring it back.
    static GROUP_PARENT: RefCell<Option<slint::Weak<AddressBookWindow>>> = const { RefCell::new(None) };
    // 0.5.3B: the people the window read itself, with this wallet's own contact
    static READ: RefCell<Vec<crate::ui::Listing>> = const { RefCell::new(Vec::new()) };
    // 0.5.3B: the state of Tor and of the board followed while the window is open
    static WATCH: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// 0.5.3B: what the buttons of the window wait for: Tor, the Nostr relays.
fn show_board_state(app: &App, w: &AddressBookWindow) {
    w.set_request_count(i32::try_from(app.global::<ChatRequests>().get_incoming().row_count()).unwrap_or_default());
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() && w.get_board_on() {
        READ.with_borrow_mut(Vec::clear);
        w.set_people(slint::ModelRc::default());
        w.set_own_published(false);
    }
    w.set_board_on(m.get_board_enabled());
    w.set_board_ready(m.get_board_phase() == "ready" && !m.get_board_busy());
    w.set_board_wait(m.get_board_wait());
}

/// 0.5.3B: what the window read of the board for itself.
pub(super) fn set_people(app: &App, people: Vec<crate::ui::Listing>) {
    READ.with(|read| *read.borrow_mut() = people);
    refresh(app);
}

/// 0.5.3B: the people of the board (published contacts), and its state:
/// those the window read, then those of the board's feed, each once.
fn show_people(app: &App, w: &AddressBookWindow) {
    let m = app.global::<Marketplace>();
    let mut people: Vec<crate::ui::Listing> = READ.with(|read| read.borrow().clone());
    for row in m.get_feed().iter().filter(|row| !row.external && row.category == "people") {
        if !people.iter().any(|known| known.id == row.id) { people.push(row); }
    }
    people.retain(|row| !row.archived && !row.sold);
    // the own contact first: it says the publication stands
    people.sort_by_key(|row| !row.own);
    w.set_own_published(people.iter().any(|row| row.own));
    w.set_people(std::rc::Rc::new(slint::VecModel::from(people)).into());
    show_board_state(app, w);
}

// Store the NIP-05 handle only in the existing encrypted contact name.
// The legacy shared file cannot be attributed to one wallet: never read it.
// A label is not proof of a lookup. Only an explicit check contacts a domain.
const NIP05: &str = "nip05:";

struct Entry {
    key: String,
    name: Option<String>,
}

impl Entry {
    fn new(key: &str, raw: &str, glaux: bool) -> Self {
        let name = raw.strip_prefix(NIP05)
            .filter(|s| !glaux && valid_handle(s))
            .map(str::to_owned);
        Self { key: key.to_owned(), name }
    }
}

fn valid_handle(name: &str) -> bool {
    let (local, domain) = name.split_once('@').map_or((name, None), |(l, d)| (l, Some(d)));
    !local.is_empty() && local.len() <= 64
        && local.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        && domain.is_none_or(|d| d.len() <= 253 && d.contains('.') && d.parse::<std::net::IpAddr>().is_err()
            && d.split('.').all(|label| !label.is_empty() && label.len() <= 63
                && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')))
}

fn handle(query: &str) -> Option<String> {
    if query.len() > 320 { return None; }
    let text = query.trim().trim_start_matches('@').to_ascii_lowercase();
    let name = text.strip_suffix("@goblin.st").unwrap_or(&text);
    valid_handle(&text).then(|| name.to_owned())
}

#[derive(Clone, Copy)]
enum Check { Same(u64), Changed }

thread_local! {
    static KEYS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static CHECKS: RefCell<std::collections::BTreeMap<String, (String, Check)>> =
        const { RefCell::new(std::collections::BTreeMap::new()) };
}

fn set_entries(keys: Vec<Entry>) {
    CHECKS.with(|c| c.borrow_mut().retain(|key, (name, _)| keys.iter()
        .any(|e| &e.key == key && e.name.as_ref() == Some(name))));
    KEYS.with(|k| *k.borrow_mut() = keys);
}

pub(super) fn set_keys(contacts: &[super::ContactRec]) {
    set_entries(contacts.iter().map(|c| Entry::new(&c.key, &c.raw_name, c.glaux)).collect());
}

fn rows() -> Vec<(usize, String, String)> {
    KEYS.with(|k| k.borrow().iter().enumerate().filter_map(|(i, e)| {
        Some((i, e.key.clone(), e.name.clone()?))
    }).collect())
}

fn known(key: &str) -> bool {
    KEYS.with(|k| k.borrow().iter().any(|e| e.key == key))
}

fn record(key: &str, name: &str, check: Check) {
    CHECKS.with(|c| c.borrow_mut().insert(key.to_owned(), (name.to_owned(), check)));
}

fn show_goblins(w: &AddressBookWindow) {
    let now = super::unix_now();
    let rows: Vec<crate::ui::GoblinRow> = rows().into_iter().map(|(i, key, name)| {
        let check = CHECKS.with(|c| c.borrow().get(&key).filter(|(n, _)| n == &name).map(|(_, state)| *state));
        crate::ui::GoblinRow {
            name: name.clone().into(),
            ident: format!("{NIP05}{name}").into(),
            when: match check { Some(Check::Same(at)) => super::chat::chat_time(at, now).into(), _ => Default::default() },
            index: i32::try_from(i).unwrap_or(-1),
            state: if matches!(check, Some(Check::Changed)) { "changed".into() } else { Default::default() },
        }
    }).collect();
    w.set_goblins(std::rc::Rc::new(slint::VecModel::from(rows)).into());
}

fn warn(w: &AddressBookWindow, why: &str) {
    w.set_goblin_note_warn(true);
    w.set_goblin_note(why.into());
}

fn current(w: &AddressBookWindow) -> bool {
    OPEN.with(|o| o.borrow().as_ref().is_some_and(|open| std::ptr::eq(open.window(), w.window())))
}

// The helper can outlive this address book or even this wallet.
fn lookup(w: &AddressBookWindow, name: String,
          done: impl FnOnce(&AddressBookWindow, String, String, usize) + Send + 'static) {
    w.set_goblin_note(slint::SharedString::new());
    let ask = match super::connection::nip05_prepare() {
        Ok(ask) => ask,
        Err(why) => return warn(w, &why),
    };
    w.set_goblin_busy(true);
    let back = w.as_weak();
    let deliver = super::scoped_callback(move |(w, name, answer): (AddressBookWindow, String, Result<(String, Vec<String>), String>)| {
        if !current(&w) { return; }
        w.set_goblin_busy(false);
        match answer {
            Ok((key, relays)) => done(&w, name, key, relays.len()),
            Err(why) => warn(&w, &crate::fill(crate::tr("Not found: {}", "Не найдено: {}"), &[&why])),
        }
    });
    if std::thread::Builder::new().name("nip05".into()).spawn(move || {
        let answer = ask.run(&name);
        let _ = back.upgrade_in_event_loop(move |w| deliver((w, name, answer)));
    }).is_err() {
        w.set_goblin_busy(false);
        warn(w, crate::tr("Could not start the search.", "Не удалось начать поиск."));
    }
}

fn added(reply: &serde_json::Value) -> Result<bool, super::CallError> {
    reply.get("added").and_then(|v| v.as_bool()).ok_or(super::CallError::Gone)
}

fn begin_add(key: &str) -> bool {
    ADDING.with(|pending| pending.borrow_mut().insert(key.to_owned()))
}

/// The main window's board, in its own window, at the people.
fn open_board(app: &App, people: bool) {
    let m = app.global::<Marketplace>();
    if people { m.set_people(true); m.invoke_choose_scope(false); }
    m.set_modules_view(1);
    m.set_modules_open(true);
    let _ = app.show();
}

/// Opens the window, or shows it again; `false` if none can be made here.
pub(crate) fn open(app: &App) -> bool {
    let shown = OPEN.with(|o| o.borrow().as_ref().map(|w| { w.set_contacts(app.get_contacts()); show_people(app, w); w.show().is_ok() }));
    if let Some(shown) = shown {
        super::marketplace::book_people(app, false);
        return shown;
    }
    let Ok(window) = AddressBookWindow::new() else { return false };
    window.global::<Theme>().set_name(app.global::<Theme>().get_name());
    window.global::<Theme>().set_flow(app.global::<Theme>().get_flow());
    window.global::<Settings>().set_language(app.global::<Settings>().get_language());
    window.global::<Find>().on_matches(|name, part| name.to_lowercase().contains(part.trim().to_lowercase().as_str()));
    window.set_contacts(app.get_contacts());
    show_people(app, &window);
    // opened by a press, not from inside the refresh: the state can be read here
    super::FLOW.with(|flow| if let Ok(f) = flow.try_borrow() {
        set_keys(&f.contacts);
    });
    show_goblins(&window);
    let own = window.as_weak();
    window.on_goblin_find(move |text| {
        let Some(w) = own.upgrade() else { return };
        if !current(&w) || w.get_goblin_busy() { return; }
        w.set_found_key(Default::default());
        FOUND.with(|f| f.borrow_mut().take());
        let Some(name) = handle(&text) else {
            return warn(&w, crate::tr("Use alice or alice@domain.", "Введите alice или alice@домен."));
        };
        lookup(&w, name, |w, name, key, count| {
            if handle(&w.get_goblin_query()).as_ref() != Some(&name) { return; }
            w.set_found_name(name.clone().into());
            w.set_found_key(format!("{}…{}", key.get(..16).unwrap_or_default(), key.get(56..).unwrap_or_default()).into());
            w.set_found_relays(i32::try_from(count).unwrap_or(0));
            w.set_found_known(known(&key));
            FOUND.with(|f| *f.borrow_mut() = Some((name, key)));
        });
    });
    let main = app.as_weak();
    let own = window.as_weak();
    window.on_goblin_add(move || {
        let (Some(app), Some(w)) = (main.upgrade(), own.upgrade()) else { return };
        if !current(&w) || w.get_goblin_busy() || w.get_found_known() || w.get_found_key().is_empty() { return; }
        let Some((name, key)) = FOUND.with(|f| f.borrow().clone()) else { return };
        if handle(&w.get_goblin_query()).as_ref() != Some(&name) { return; }
        if known(&key) { w.set_found_known(true); return; }
        let raw = format!("{NIP05}{name}");
        if raw.len() > 64 {
            return warn(&w, crate::tr("This name is too long for a contact. Add the key by hand.", "Слишком длинное имя для контакта. Добавьте ключ вручную."));
        }
        let Some(client) = super::client() else { return };
        if !begin_add(&key) { return; }
        w.set_goblin_busy(true);
        let own = w.as_weak();
        let saved = key.clone();
        super::spawn(&app, move || {
            client.call("paycore.contacts.add", serde_json::json!({ "key": key, "name": raw }), super::QUICK)
                .and_then(|reply| added(&reply))
        }, move |app, out| {
            ADDING.with(|pending| pending.borrow_mut().remove(&saved));
            let book = own.upgrade().filter(current);
            if let Some(w) = &book { w.set_goblin_busy(false); }
            match out {
                Ok(created) => {
                    if created {
                        record(&saved, &name, Check::Same(super::unix_now()));
                        super::COMPARE_NEXT.with(|next| *next.borrow_mut() = Some(saved));
                        super::notices::note(app, super::notices::BOOK, &crate::fill(crate::tr("Contact added: {}", "Контакт добавлен: {}"), &[&name]), "");
                    }
                    if let Some(w) = book {
                        w.set_found_known(true);
                        w.set_goblin_note_warn(false);
                        w.set_goblin_note(if created {
                            crate::tr("Added. Compare the check words with them before you pay.", "Добавлен. Сверьте с ним проверочные слова, прежде чем платить.").into()
                        } else {
                            Default::default()
                        });
                    }
                    super::refresh(app);
                }
                Err(error) => if let Some(w) = book { warn(&w, &super::say(&error)); },
            }
        });
    });
    let own = window.as_weak();
    window.on_goblin_check(move |index| {
        let Some(w) = own.upgrade() else { return };
        if !current(&w) || w.get_goblin_busy() { return; }
        let Some((_, key, name)) = usize::try_from(index).ok().and_then(|i| rows().into_iter().nth(i)) else { return };
        lookup(&w, name, move |w, name, now_key, _| {
            // The list can change while Tor is connecting.
            if !rows().iter().any(|(_, k, n)| k == &key && n == &name) { return; }
            if now_key == key {
                record(&key, &name, Check::Same(super::unix_now()));
                w.set_goblin_note_warn(false);
                w.set_goblin_note(crate::fill(crate::tr("{}: the name still points to the same key.", "{}: имя по-прежнему указывает на тот же ключ."), &[&name]).into());
            } else {
                record(&key, &name, Check::Changed);
                warn(w, &crate::fill(crate::tr("{}: the name now points to another key. Your contact keeps the old one; do not pay before you compare the check words.", "{}: имя теперь указывает на другой ключ. Ваш контакт хранит прежний; не платите, пока не сверите проверочные слова."), &[&name]));
            }
            show_goblins(w);
        });
    });
    let main = app.as_weak();
    window.on_connect(move |id, title| {
        let Some(app) = main.upgrade() else { return };
        open_board(&app, true);
        app.global::<Marketplace>().invoke_thread_open(id, title);
    });
    let main = app.as_weak();
    window.on_publish(move || {
        let Some(app) = main.upgrade() else { return };
        open_board(&app, true);
        app.global::<Marketplace>().invoke_publish_contact();
    });
    let main = app.as_weak();
    // WATCH will pick up even a late reply while the book is open.
    let own = window.as_weak();
    window.on_ask(move || {
        let (Some(app), Some(w)) = (main.upgrade(), own.upgrade()) else { return };
        if !current(&w) { return; }
        w.set_asking(true);
        super::marketplace::book_people(&app, true);
        let back = w.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_secs(25), move || {
            let Some(w) = back.upgrade().filter(current) else { return };
            w.set_asking(false);
        });
    });
    let main = app.as_weak();
    window.on_board(move || {
        let Some(app) = main.upgrade() else { return };
        open_board(&app, false);
    });
    let main = app.as_weak();
    window.on_chat(move |index| {
        let Some(app) = main.upgrade() else { return };
        if app.get_sheet() != 0 { app.set_sheet(0); }
        app.invoke_open_chat(index);
        let _ = app.show();
    });
    let main = app.as_weak();
    window.on_add(move || {
        let Some(app) = main.upgrade() else { return };
        super::card_ui::reset(&app);
        app.set_sheet_error(slint::SharedString::new());
        app.set_sheet(6);
        let _ = app.show();
    });
    let main = app.as_weak();
    window.on_all(move || {
        let Some(app) = main.upgrade() else { return };
        app.set_sheet_error(slint::SharedString::new());
        app.set_sheet(14);
        let _ = app.show();
    });
    let main = app.as_weak();
    let own = window.as_weak();
    window.on_requests(move || {
        let (Some(app), Some(w)) = (main.upgrade(), own.upgrade().filter(current)) else { return };
        if open_sheet(&app, &w) {
            app.global::<ChatRequests>().invoke_show(false);
        }
    });
    let main = app.as_weak();
    let own = window.as_weak();
    window.on_groups(move || {
        let (Some(app), Some(w)) = (main.upgrade(), own.upgrade().filter(current)) else { return };
        if !open_sheet(&app, &w) { return; }
        let groups = app.global::<Groups>();
        if !groups.get_open() {
            groups.set_view(0);
            groups.set_open(true);
        }
    });
    let own = window.as_weak();
    window.window().on_close_requested(move || {
        if own.upgrade().filter(current).is_some() {
            WATCH.with(|t| t.borrow_mut().take());
            FOUND.with(|f| f.borrow_mut().take());
            OPEN.with(|o| o.borrow_mut().take());
        }
        slint::CloseRequestResponse::HideWindow
    });
    if window.show().is_err() {
        return false;
    }
    OPEN.with(|o| *o.borrow_mut() = Some(window));
    let timer = slint::Timer::default();
    let main = app.as_weak();
    let last_read = std::cell::Cell::new(std::time::Instant::now());
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(2), move || {
        let Some(app) = main.upgrade() else { return };
        OPEN.with(|o| if let Some(w) = o.borrow().as_ref() { show_board_state(&app, w); });
        // Only read the host cache. The host controls the relay polling interval.
        if last_read.get().elapsed() >= std::time::Duration::from_secs(6) {
            last_read.set(std::time::Instant::now());
            super::marketplace::book_people(&app, false);
        }
    });
    WATCH.with(|t| *t.borrow_mut() = Some(timer));
    super::marketplace::book_people(app, false);
    true
}

/// The contacts changed in the main window: the same list here.
pub(crate) fn refresh(app: &App) {
    OPEN.with(|o| {
        if let Some(w) = o.borrow().as_ref() {
            w.set_contacts(app.get_contacts());
            show_people(app, w);
            show_goblins(w);
        }
    });
}

// A native window otherwise covers a sheet of the main window.
fn open_sheet(app: &App, w: &AddressBookWindow) -> bool {
    if !matches!(app.get_page(), 1 | 4 | 5) || app.global::<crate::ui::NewWallet>().get_open()
        || app.global::<ChatRequests>().get_open() || app.global::<Groups>().get_open() {
        return false;
    }
    if app.window().is_minimized() { app.window().set_minimized(false); }
    if app.show().is_err() || w.hide().is_err() { return false; }
    GROUP_PARENT.with(|parent| parent.replace(Some(w.as_weak())));
    true
}

/// Restore the same book, including its search and selected tab.
pub(super) fn return_from_groups() {
    let parent = GROUP_PARENT.with(|p| p.take());
    if let Some(w) = parent.and_then(|p| p.upgrade()).filter(current) {
        let _ = w.show();
    }
}

/// The wallet locks or the main window goes.
pub(crate) fn close() {
    GROUP_PARENT.with(|parent| parent.take());
    WATCH.with(|t| t.borrow_mut().take());
    READ.with(|read| read.borrow_mut().clear());
    FOUND.with(|f| f.borrow_mut().take());
    ADDING.with(|p| p.borrow_mut().clear());
    set_entries(Vec::new());
    if let Some(w) = OPEN.with(|o| o.borrow_mut().take()) {
        w.set_contacts(slint::ModelRc::default());
        w.set_people(slint::ModelRc::default());
        w.set_goblins(slint::ModelRc::default());
        w.set_goblin_query(Default::default());
        w.set_goblin_note(Default::default());
        w.set_found_key(Default::default());
        w.set_found_name(Default::default());
        let _ = w.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goblin_labels_are_bound_to_the_current_contact_and_wallet() {
        let saved = || Entry::new("k", "nip05:alice@example.org", false);
        set_entries(vec![
            Entry::new("a", "@alice", false),
            Entry::new("b", "alice@example.org", false),
            Entry::new("c", "nip05:alice", true),
            Entry::new("d", "nip05:alice@bad/host", false),
            saved(),
        ]);
        assert_eq!(rows(), vec![(4, "k".to_owned(), "alice@example.org".to_owned())]);
        // A label (including one from an imported book) is not a check.
        CHECKS.with(|c| assert!(c.borrow().is_empty()));
        record("k", "alice@example.org", Check::Changed);
        set_entries(vec![Entry::new("k", "nip05:bob", false)]);
        CHECKS.with(|c| assert!(c.borrow().is_empty()));
        record("k", "bob", Check::Same(5));
        set_entries(vec![]);
        assert!(rows().is_empty());
        CHECKS.with(|c| assert!(c.borrow().is_empty()));
        set_entries(vec![saved()]);
        record("k", "alice@example.org", Check::Changed);
        FOUND.with(|f| *f.borrow_mut() = Some(("alice".into(), "k".into())));
        assert!(begin_add("k"));
        super::super::end_session(None);
        assert!(rows().is_empty());
        FOUND.with(|f| assert!(f.borrow().is_none()));
        ADDING.with(|a| assert!(a.borrow().is_empty()));
        set_entries(vec![saved()]);
        CHECKS.with(|c| assert!(c.borrow().is_empty()));
        close();
    }

    #[test]
    fn duplicate_goblin_add_is_neither_a_second_write_nor_a_success_notice() {
        assert!(begin_add("key"));
        assert!(!begin_add("key"));
        assert!(matches!(added(&serde_json::json!({"added":true})), Ok(true)));
        assert!(matches!(added(&serde_json::json!({"added":false})), Ok(false)));
        assert!(added(&serde_json::json!({})).is_err());
        close();
    }

    #[test]
    fn goblin_search_keeps_the_domain_and_rejects_malformed_queries() {
        assert_eq!(handle(" @Alice@Goblin.st ").as_deref(), Some("alice"));
        assert_eq!(handle("alice@EXAMPLE.ORG").as_deref(), Some("alice@example.org"));
        for bad in ["alice@127.0.0.1", "a@b:8", "a@x.y@goblin.st", "a@dom..com", "a\nb", ""] {
            assert!(handle(bad).is_none());
        }
        assert!(handle(&"a".repeat(321)).is_none());
    }

    #[test]
    fn groups_hide_only_the_launching_book_and_never_restore_it_after_lock() -> Result<(), Box<dyn std::error::Error>> {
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
        app.show()?;
        super::super::groups::wire(&app);
        super::super::chat_requests::wire(&app);
        let groups = app.global::<Groups>();
        assert!(open(&app));
        let book = OPEN.with(|o| o.borrow().as_ref().map(|w| w.clone_strong())).ok_or("book")?;
        book.set_section(1);
        book.set_goblin_query("alice".into());
        for page in [1, 4, 5] {
            app.set_page(page);
            assert!(book.window().is_visible());
            book.invoke_groups();
            assert!(groups.get_open() && app.window().is_visible());
            assert!(!book.window().is_visible());
            groups.set_view(1);
            groups.invoke_back();
            assert!(!book.window().is_visible(), "back inside Groups stays in Groups");
            groups.set_open(false);
            groups.invoke_back();
            assert!(book.window().is_visible());
            assert_eq!(book.get_section(), 1);
            assert_eq!(book.get_goblin_query(), "alice");
            book.invoke_requests();
            let requests = app.global::<ChatRequests>();
            assert!(requests.get_open() && !requests.get_composing());
            assert!(!book.window().is_visible());
            requests.invoke_dismiss();
            assert!(book.window().is_visible());
            assert_eq!(book.get_goblin_query(), "alice");
        }
        book.hide()?;
        groups.invoke_back();
        assert!(!book.window().is_visible(), "no second return");
        book.show()?;
        book.invoke_groups();
        super::super::end_session(Some(&app));
        groups.invoke_back();
        assert!(!book.window().is_visible());
        assert!(!current(&book));
        app.hide()?;
        Ok(())
    }

    fn press(book: &AddressBookWindow, x: f32, y: f32) {
        let position = slint::LogicalPosition::new(x, y);
        let button = slint::platform::PointerEventButton::Left;
        book.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        book.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
        book.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    }

    /// 0.5.3B: the Goblin part is drawn, empty and with what was found, and pressed.
    #[test]
    fn the_goblin_part_is_drawn() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
        let book = AddressBookWindow::new()?;
        window.set_size(slint::PhysicalSize::new(440, 640));
        let paint = || {
            let mut frame = vec![PremultipliedRgbaColor::default(); 440 * 640];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, 440); });
        };
        paint();
        book.set_section(1);
        paint();
        book.set_goblin_busy(true);
        paint();
        book.set_goblin_busy(false);
        book.set_found_name("alice".into());
        book.set_found_key("abababababababab…abababab".into());
        book.set_found_relays(2);
        book.set_goblin_note("note".into());
        book.set_goblins(std::rc::Rc::new(slint::VecModel::from(vec![crate::ui::GoblinRow {
            name: "alice".into(), ident: "alice".into(), when: "now".into(), index: -1, state: "changed".into(),
        }])).into());
        paint();
        book.set_section(0);
        paint();
        // in the Лента, in Russian, narrow and wide
        book.global::<Theme>().set_flow(true);
        book.global::<Settings>().set_language("ru".into());
        let _ = slint::select_bundled_translation("ru");
        for (w, h) in [(300u32, 360u32), (440, 640), (900, 900)] {
            window.set_size(slint::PhysicalSize::new(w, h));
            book.set_goblins(slint::ModelRc::default());
            book.set_found_key(slint::SharedString::new());
            book.set_section(1);
            let mut frame = vec![PremultipliedRgbaColor::default(); (w * h) as usize];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, w as usize); });
            // pressed as a person would: the search, letters, the button, every spot
            let field = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&book, "alice or alice@goblin.st").next()
                .or_else(|| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&book, "alice или alice@goblin.st").next());
            if let Some(field) = field {
                let at = field.absolute_position();
                let size = field.size();
                press(&book, at.x + size.width / 2., at.y + size.height / 2.);
                window.request_redraw();
                window.draw_if_needed(|renderer| { renderer.render(&mut frame, w as usize); });
                for letter in "alice@goblin.st".chars() {
                    let text = slint::SharedString::from(letter.to_string());
                    book.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
                    book.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
                    window.request_redraw();
                    window.draw_if_needed(|renderer| { renderer.render(&mut frame, w as usize); });
                }
            }
            let mut y = 4.;
            while y < h as f32 {
                let mut x = 4.;
                while x < w as f32 {
                    press(&book, x, y);
                    window.request_redraw();
                    window.draw_if_needed(|renderer| { renderer.render(&mut frame, w as usize); });
                    x += 24.;
                }
                y += 16.;
            }
            book.set_section(0);
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, w as usize); });
        }
        Ok(())
    }
}
