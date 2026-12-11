//! 0.5.3: the address book in a small window of its own, on a computer.
//!
//! It shows the contacts the main window shows, with the same search; a
//! name opens its conversation in the main window, «Add» the main window's
//! form for a contact. One such window at most. It goes with the wallet:
//! locking it or closing the main window closes it, as with the
//! conversations in windows of their own.
use crate::ui::{AddressBookWindow, App, Find, Groups, Marketplace, Settings, Theme};
use slint::Model;
use slint::ComponentHandle;
use std::cell::RefCell;

thread_local! {
    static OPEN: RefCell<Option<AddressBookWindow>> = const { RefCell::new(None) };
    // 0.5.3B: the people the window read itself, with this wallet's own contact
    static READ: RefCell<Vec<crate::ui::Listing>> = const { RefCell::new(Vec::new()) };
    // 0.5.3B: the state of Tor and of the board followed while the window is open
    static WATCH: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// 0.5.3B: what the buttons of the window wait for: Tor, the Nostr relays.
fn show_board_state(app: &App, w: &AddressBookWindow) {
    let m = app.global::<Marketplace>();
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
    for row in m.get_feed().iter().filter(|row| row.category == "people") {
        if !people.iter().any(|known| known.id == row.id) { people.push(row); }
    }
    people.retain(|row| !row.archived && !row.sold);
    // the own contact first: it says the publication stands
    people.sort_by_key(|row| !row.own);
    w.set_own_published(people.iter().any(|row| row.own));
    w.set_people(std::rc::Rc::new(slint::VecModel::from(people)).into());
    show_board_state(app, w);
}

/// The main window's board, in its own window, at the people.
fn open_board(app: &App, people: bool) {
    let m = app.global::<Marketplace>();
    if people { m.set_people(true); }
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
    // the relays answer over Tor in a while: read now, and once more later
    window.on_ask(move || {
        let Some(app) = main.upgrade() else { return };
        OPEN.with(|o| if let Some(w) = o.borrow().as_ref() { w.set_asking(true); });
        super::marketplace::book_people(&app, true);
        let later = app.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_secs(25), move || {
            OPEN.with(|o| if let Some(w) = o.borrow().as_ref() { w.set_asking(false); });
            if let Some(app) = later.upgrade() { super::marketplace::book_people(&app, false); }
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
    window.on_groups(move || {
        let Some(app) = main.upgrade() else { return };
        let groups = app.global::<Groups>();
        groups.set_view(0);
        groups.set_open(true);
        let _ = app.show();
    });
    window.window().on_close_requested(|| {
        OPEN.with(|o| o.borrow_mut().take());
        slint::CloseRequestResponse::HideWindow
    });
    if window.show().is_err() {
        return false;
    }
    OPEN.with(|o| *o.borrow_mut() = Some(window));
    let timer = slint::Timer::default();
    let main = app.as_weak();
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(2), move || {
        let Some(app) = main.upgrade() else { return };
        OPEN.with(|o| if let Some(w) = o.borrow().as_ref() { show_board_state(&app, w); });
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
        }
    });
}

/// The wallet locks or the main window goes.
pub(crate) fn close() {
    WATCH.with(|t| t.borrow_mut().take());
    READ.with(|read| read.borrow_mut().clear());
    if let Some(w) = OPEN.with(|o| o.borrow_mut().take()) {
        w.set_contacts(slint::ModelRc::default());
        let _ = w.hide();
    }
}
