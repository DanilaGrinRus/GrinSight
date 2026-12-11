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
}

/// 0.5.3B: the people of the board (published contacts), and its state.
fn show_people(app: &App, w: &AddressBookWindow) {
    let m = app.global::<Marketplace>();
    let people: Vec<_> = m.get_feed().iter().filter(|row| row.category == "people" && !row.archived && !row.sold).collect();
    w.set_people(std::rc::Rc::new(slint::VecModel::from(people)).into());
    w.set_board_on(m.get_board_enabled());
    w.set_board_ready(m.get_board_phase() == "ready" && !m.get_board_busy());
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
    if let Some(w) = OPEN.with(|o| o.borrow_mut().take()) {
        w.set_contacts(slint::ModelRc::default());
        let _ = w.hide();
    }
}
