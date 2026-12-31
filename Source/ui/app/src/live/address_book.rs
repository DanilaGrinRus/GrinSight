//! The address book in a small window of its own, on a computer.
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
    static PARENT: RefCell<Option<(slint::Weak<AddressBookWindow>, Child)>> = const { RefCell::new(None) };
    // The people the window read itself, with this wallet's own contact
    static READ: RefCell<Vec<crate::ui::Listing>> = const { RefCell::new(Vec::new()) };
    // The state of Tor and of the board followed while the window is open
    static WATCH: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// What the buttons of the window wait for: Tor, the Nostr relays.
fn show_board_state(app: &App, w: &AddressBookWindow) {
    w.set_request_count(i32::try_from(app.global::<ChatRequests>().get_incoming().row_count()).unwrap_or_default());
    let m = app.global::<Marketplace>();
    if !m.get_board_enabled() && w.get_board_on() {
        READ.with_borrow_mut(Vec::clear);
        w.set_people(slint::ModelRc::default());
        w.set_own_published(false);
    }
    w.set_board_on(m.get_board_enabled());
    w.set_board_available(m.get_board_available());
    w.set_board_writing(m.get_board_requesting());
    w.set_board_issue(m.get_board_error());
    w.set_board_ready(m.get_board_phase() == "ready" && !m.get_board_busy());
    w.set_board_wait(m.get_board_wait());
}

/// What the window read of the board for itself.
pub(super) fn set_people(app: &App, people: Vec<crate::ui::Listing>) {
    READ.with(|read| *read.borrow_mut() = people);
    refresh(app);
    super::find_people::set_people(app, found_people(app).into_iter().filter(|row| !row.own).collect());
}

pub(super) fn hide_author(app: &App, author: &str) {
    READ.with_borrow_mut(|people| people.retain(|row| row.author != author));
    refresh(app);
}

pub(super) fn is_open() -> bool { visible_book().is_some() }

/// Anybody may take any name. Where two people have the same one, the
/// beginning of each one's key stands before the words.
fn tell_namesakes_apart(people: &mut [crate::ui::Listing]) {
    let name = |row: &crate::ui::Listing| row.title.trim().to_lowercase();
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    for row in people.iter() {
        let count = seen.entry(name(row)).or_default();
        *count = count.saturating_add(1);
    }
    for row in people.iter_mut().filter(|row| seen.get(&name(row)).is_some_and(|count| *count > 1)) {
        let mark: String = row.author.chars().take(8).collect();
        row.description = if row.description.is_empty() { format!("#{mark}") } else { format!("#{mark} · {}", row.description) }.into();
    }
}

#[test]
fn only_namesakes_show_the_beginning_of_the_key() {
    let row = |title: &str, author: &str, words: &str| crate::ui::Listing {
        title: title.into(), author: author.into(), description: words.into(), ..Default::default()
    };
    let mut people = [row("Alice", "aaaaaaaa11", "hello"), row("alice ", "bbbbbbbb22", ""), row("Bob", "cccccccc33", "hi")];
    tell_namesakes_apart(&mut people);
    let words: Vec<_> = people.iter().map(|row| row.description.as_str()).collect();
    assert_eq!(words, ["#aaaaaaaa · hello", "#bbbbbbbb", "hi"]);
}

/// The people of the board (published contacts), and its state:
/// those the window read, then those of the board's feed, each once.
fn show_people(app: &App, w: &AddressBookWindow) {
    let people = found_people(app);
    w.set_own_published(people.iter().any(|row| row.own));
    w.set_people(std::rc::Rc::new(slint::VecModel::from(people)).into());
    show_board_state(app, w);
}

fn found_people(app: &App) -> Vec<crate::ui::Listing> {
    let m = app.global::<Marketplace>();
    let mut people: Vec<crate::ui::Listing> = READ.with(|read| read.borrow().clone());
    for row in m.get_feed().iter().filter(|row| !row.external && row.category == "people") {
        if !people.iter().any(|known| known.id == row.id) { people.push(row); }
    }
    people.retain(|row| !row.archived && !row.sold);
    // Only the list preview is shortened. The board keeps the entire
    // signed text. Its warning is shared by all rows at the bottom here.
    for row in &mut people {
        let preview = row.description.lines().next().unwrap_or_default();
        row.description = preview.trim().into();
    }
    tell_namesakes_apart(&mut people);
    // the own contact first: it says the publication stands
    people.sort_by_key(|row| !row.own);
    people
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
    let cancelled = ask.token();
    type LookupResult = Result<(String, Vec<String>), String>;
    let deliver = super::scoped_callback(move |(w, name, answer): (AddressBookWindow, String, LookupResult)| {
        if !current(&w) { return; }
        w.set_goblin_busy(false);
        if cancelled.load(std::sync::atomic::Ordering::Acquire) { return; }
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
pub(super) fn open_board(app: &App, people: bool) {
    // The native modules window is attached to the dashboard.
    if app.get_page() != 1 { app.set_page(1); }
    let m = app.global::<Marketplace>();
    if people { m.set_people(true); m.invoke_choose_scope(false); }
    m.set_modules_view(1);
    m.set_modules_open(true);
    let _ = app.show();
}

fn people(app: &App) -> slint::ModelRc<crate::ui::Contact> {
    let rows = app.get_contacts();
    match usize::try_from(app.global::<crate::ui::ContactRoutes>().get_count()) {
        Ok(count) => crate::model(rows.iter().take(count).collect()),
        Err(_) => rows,
    }
}

/// Opens the window, or shows it again; `false` if none can be made here.
pub(crate) fn open(app: &App) -> bool {
    // The program has one window on a phone: a second would take its place for good.
    if app.get_private_screen() || app.global::<crate::ui::Device>().get_phone() { return false; }
    if let Some(child) = PARENT.with_borrow(|p| p.as_ref().map(|(_, child)| *child)) {
        // The board it gave way to has its own window: the book can stand beside it.
        if child != Child::Board || occupied(app) { return true; }
        forget_return();
    }
    let shown = OPEN.with_borrow(|o| o.as_ref().map(|w| {
        sync_look(app, w);
        w.set_contacts(people(app));
        show_people(app, w);
        if w.window().is_minimized() { w.window().set_minimized(false); }
        w.show().is_ok()
    }));
    if let Some(shown) = shown {
        super::marketplace::book_people(app, false);
        return shown;
    }
    let Ok(window) = AddressBookWindow::new() else { return false };
    super::idle_lock::watch(window.window());
    crate::glyphs::wire(&window.global());
    sync_look(app, &window);
    window.global::<Find>().on_matches(|name, part| fly_paycore_board_pipe::lower(&name).contains(fly_paycore_board_pipe::lower(&part).as_str()));
    window.set_contacts(people(app));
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
                        super::contact_phrase::after_add(app, saved);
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
    let hidden = handoff(app, &window, Child::Board);
    window.on_hidden_authors(move || {
        let Some(app) = hidden() else { return };
        open_board(&app, false);
        app.global::<Marketplace>().invoke_board_action("hidden".into(), "".into(), false);
    });
    let main = app.as_weak();
    let own = window.as_weak();
    window.on_hide_author(move |id| {
        let (Some(app), Some(w)) = (main.upgrade(), own.upgrade().filter(current)) else { return };
        if w.get_people().iter().any(|p| !p.own && p.id == id) {
            app.global::<Marketplace>().invoke_board_action("hide".into(), id, false);
            show_board_state(&app, &w);
        }
    });
    let connect = handoff(app, &window, Child::Board);
    window.on_connect(move |id, title| {
        let Some(app) = connect() else { return };
        open_board(&app, true);
        app.global::<Marketplace>().invoke_thread_open(id, title);
    });
    let publish = handoff(app, &window, Child::Board);
    window.on_publish(move || {
        let Some(app) = publish() else { return };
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
    let board = handoff(app, &window, Child::Board);
    window.on_board(move || {
        let Some(app) = board() else { return };
        open_board(&app, false);
    });
    let chat = handoff(app, &window, Child::Chat);
    window.on_chat(move |index| {
        if let Some(app) = chat() { app.invoke_open_chat(index); }
    });
    let add = handoff(app, &window, Child::Sheet);
    window.on_add(move || {
        let Some(app) = add() else { return };
        super::card_ui::reset(&app);
        app.set_sheet_error(slint::SharedString::new());
        app.set_sheet(6);
    });
    let all = handoff(app, &window, Child::Sheet);
    window.on_all(move || {
        let Some(app) = all() else { return };
        app.set_sheet_error(slint::SharedString::new());
        app.set_sheet(14);
    });
    let requests = handoff(app, &window, Child::Sheet);
    window.on_requests(move || {
        if let Some(app) = requests() { app.global::<ChatRequests>().invoke_show(false); }
    });
    let groups_window = handoff(app, &window, Child::Sheet);
    window.on_groups(move || {
        let Some(app) = groups_window() else { return };
        let groups = app.global::<Groups>();
        if !groups.get_open() {
            groups.set_view(0);
            groups.set_open(true);
        }
    });
    let own = window.as_weak();
    window.window().on_close_requested(move || {
        if own.upgrade().filter(current).is_some() {
            forget_return();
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
    let last_read = std::cell::Cell::new(crate::clock::now());
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(2), move || {
        let Some(app) = main.upgrade() else { return };
        return_to_book(&app);
        let Some(w) = visible_book() else { return };
        sync_look(&app, &w);
        show_board_state(&app, &w);
        // Only read the host cache. The host controls the relay polling interval.
        if crate::clock::since(last_read.get()) >= std::time::Duration::from_secs(6) {
            last_read.set(crate::clock::now());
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
            w.set_contacts(people(app));
            show_people(app, w);
            show_goblins(w);
        }
    });
}

fn sync_look(app: &App, book: &AddressBookWindow) {
    let theme = app.global::<Theme>();
    let ours = book.global::<Theme>();
    ours.set_name(theme.get_name());
    ours.set_tint(theme.get_tint());
    book.global::<Settings>().set_language(app.global::<Settings>().get_language());
}

#[derive(Clone, Copy, PartialEq)]
enum Child { Sheet, Board, Chat }

pub(crate) fn open_goblin(app: &App) {
    if open(app) {
        if let Some(book) = visible_book() {
            book.set_section(1);
        }
    } else if !app.global::<crate::ui::Device>().get_phone() {
        app.set_sheet(6);
    }
}

fn visible_book() -> Option<AddressBookWindow> {
    OPEN.with_borrow(|o| o.as_ref().filter(|w| w.window().is_visible()).map(ComponentHandle::clone_strong))
}

pub(super) fn cover(hidden: bool) {
    OPEN.with_borrow(|book| {
        if let Some(window) = book { window.set_private_screen(hidden); }
    });
}

pub(super) fn comparison_blocked(app: &App) -> bool {
    occupied(app) || visible_book().is_some()
}

fn occupied(app: &App) -> bool {
    app.get_private_screen() || !matches!(app.get_page(), 1 | 4) || app.get_sheet() != 0
        || app.global::<crate::ui::NewWallet>().get_open()
        || app.global::<ChatRequests>().get_open() || app.global::<Groups>().get_open()
}

// Showing a visible main window again does not raise it above a native book.
// Keep the exact instance (and its search), never overwrite an existing form.
fn handoff(app: &App, book: &AddressBookWindow, child: Child) -> impl Fn() -> Option<App> + 'static {
    let main = app.as_weak();
    let own = book.as_weak();
    move || {
        let app = main.upgrade()?;
        let w = own.upgrade().filter(current)?;
        if occupied(&app) || !w.window().is_visible() { return None; }
        if app.window().is_minimized() { app.window().set_minimized(false); }
        app.show().ok()?;
        w.hide().ok()?;
        if child != Child::Chat {
            PARENT.with(|p| p.replace(Some((w.as_weak(), child))));
        }
        Some(app)
    }
}

pub(super) fn forget_return() {
    PARENT.with(|p| p.take());
}

pub(super) fn return_to_book(app: &App) {
    let Some(child) = PARENT.with_borrow(|p| p.as_ref().map(|(_, child)| *child)) else { return };
    if occupied(app) { return; }
    let market = app.global::<Marketplace>();
    if child == Child::Board && (market.get_apart_open() || market.get_modules_open()) { return; }
    let parent = PARENT.with(|p| p.take());
    if let Some(w) = parent.and_then(|(w, _)| w.upgrade()).filter(current) {
        sync_look(app, &w);
        let _ = w.show();
    }
}

// Let Slint finish its own back navigation, e.g. 14 -> 6 -> 14.
pub(super) fn sheet_changed(app: &App) {
    if OPEN.with_borrow(Option::is_none) { return; }
    let main = app.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        let Some(app) = main.upgrade() else { return };
        if app.get_sheet() != 0 && matches!(app.get_page(), 1 | 4) {
            if let Some(w) = visible_book() {
                if w.hide().is_ok() {
                    PARENT.with(|p| p.replace(Some((w.as_weak(), Child::Sheet))));
                }
            }
        } else {
            return_to_book(&app);
        }
    });
}

/// The wallet locks or the main window goes.
pub(crate) fn close() {
    PARENT.with(|parent| parent.take());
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
        #[cfg(feature = "layout-audit")]
        crate::package01_tests::own_process!("live::address_book::tests::groups_hide_only_the_launching_book_and_never_restore_it_after_lock");
        slint::platform::set_platform(Box::new(crate::keys_tests::Drawn))?;
        let app = App::new()?;
        app.set_page(1);
        app.show()?;
        super::super::groups::wire(&app);
        super::super::chat_requests::wire(&app);
        let groups = app.global::<Groups>();
        let weak = app.as_weak();
        app.on_sheet_changed(move || {
            if let Some(app) = weak.upgrade() { sheet_changed(&app); }
        });
        app.global::<Theme>().set_tint(crate::ui::Tint::Honey);
        assert!(open(&app));
        let book = OPEN.with(|o| o.borrow().as_ref().map(|w| w.clone_strong())).ok_or("book")?;
        assert_eq!(book.global::<Theme>().get_tint(), crate::ui::Tint::Honey);
        #[cfg(feature = "layout-audit")]
        if let Some(folder) = std::env::var_os("GRINSIGHT_BOOK_SHOT") {
            let folder = std::path::PathBuf::from(folder);
            let windows = crate::keys_tests::MADE.with_borrow(Clone::clone);
            let main = windows.first().ok_or("main")?;
            let small = windows.last().ok_or("book")?;
            crate::set_language(&app, "ru");
            crate::fill_sample(&app);
            let m = app.global::<Marketplace>();
            m.set_board_enabled(true);
            m.set_board_phase("ready".into());
            m.set_backup_available(true);
            sync_look(&app, &book);
            book.set_contacts(app.get_contacts());
            set_people(&app, ["Мария", "Илья"].into_iter().map(|name| crate::ui::Listing {
                title: name.into(), description: "Grin · Nostr\n\nNotice".into(), ..Default::default()
            }).collect());
            small.set_size(slint::PhysicalSize::new(464, 800));
            slint::platform::update_timers_and_animations();
            crate::snapshot::draw(small, &folder.join("book.bmp"))?;
            main.set_size(slint::PhysicalSize::new(860, 820));
            book.invoke_all();
            slint::platform::update_timers_and_animations();
            crate::snapshot::draw(main, &folder.join("contacts.bmp"))?;
            app.set_sheet(0);
            slint::platform::update_timers_and_animations();
            return_to_book(&app);
        }
        // A UI turn for Slint's changed handler, then one for its deferred return.
        let settle = || {
            slint::platform::update_timers_and_animations();
            slint::platform::update_timers_and_animations();
        };
        book.set_section(1);
        book.set_goblin_query("alice".into());
        super::super::modules_apart::wire(&app);
        app.invoke_cover(true);
        settle();
        assert!(book.get_private_screen() && !open(&app));
        app.invoke_cover(false);
        settle();
        assert!(!book.get_private_screen());
        assert_eq!(book.get_goblin_query(), "alice");
        for page in [1, 4] {
            app.set_page(page);
            assert!(book.window().is_visible());
            book.invoke_all();
            settle();
            assert_eq!(app.get_sheet(), 14);
            assert!(!book.window().is_visible());
            let requests = app.global::<ChatRequests>();
            requests.invoke_show(false);
            requests.invoke_dismiss();
            assert!(!book.window().is_visible(), "requests return to the list first");
            app.set_sheet(6);
            settle();
            app.set_sheet(0);
            settle();
            assert_eq!(app.get_sheet(), 14);
            assert!(!book.window().is_visible(), "closing an edit returns to the list");
            app.set_sheet(0);
            settle();
            assert!(book.window().is_visible(), "all contacts closed on page {page}");
            book.invoke_add();
            settle();
            assert_eq!(app.get_sheet(), 6);
            assert!(!book.window().is_visible());
            app.set_sheet(0);
            settle();
            assert!(book.window().is_visible(), "add closed on page {page}");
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
        book.invoke_board();
        let market = app.global::<Marketplace>();
        assert!(market.get_modules_open() && !book.window().is_visible());
        return_to_book(&app);
        assert!(!book.window().is_visible());
        market.set_modules_open(false);
        return_to_book(&app);
        assert!(book.window().is_visible());
        market.set_board_available(true);
        market.set_board_enabled(true);
        let key = "b".repeat(64);
        let own = "a".repeat(64);
        set_people(&app, vec![
            crate::ui::Listing { id: key.clone().into(), title: "Alice".into(), ..Default::default() },
            crate::ui::Listing { id: own.clone().into(), title: "Me".into(), own: true, ..Default::default() },
        ]);
        let actions = std::rc::Rc::new(RefCell::new(Vec::new()));
        let sent = actions.clone();
        market.on_board_action(move |kind, id, _| sent.borrow_mut().push((kind.to_string(), id.to_string())));
        book.invoke_hide_author(own.into());
        book.invoke_hide_author(key.clone().into());
        assert_eq!(actions.take(), vec![("hide".to_owned(), key)]);
        book.invoke_hidden_authors();
        assert_eq!(actions.take(), vec![("hidden".to_owned(), String::new())]);
        assert!(market.get_modules_open() && !book.window().is_visible());
        market.set_modules_open(false);
        return_to_book(&app);
        assert!(book.window().is_visible());
        book.invoke_chat(0);
        return_to_book(&app);
        assert!(!book.window().is_visible(), "chat stays in front");
        assert!(open(&app));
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

    /// The Goblin part is drawn, empty and with what was found, and pressed.
    #[test]
    fn the_goblin_part_is_drawn() -> Result<(), Box<dyn std::error::Error>> {
        use slint::platform::software_renderer::PremultipliedRgbaColor;
        let window = crate::keys_tests::window()?;
        let book = AddressBookWindow::new()?;
        window.set_size(slint::PhysicalSize::new(440, 640));
        let paint = || { crate::keys_tests::draw(&window); };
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
