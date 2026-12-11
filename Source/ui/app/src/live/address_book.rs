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
    /// 0.5.3B: what the last Goblin search found: the name as shown, its key, its relays
    static FOUND: RefCell<Option<(String, String, Vec<String>)>> = const { RefCell::new(None) };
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

/// 0.5.3B: the contacts found by a Goblin name: key, name, when checked.
fn goblin_kept() -> Vec<(String, String, u64)> {
    let Some(path) = super::connection::goblin_file() else { return Vec::new() };
    std::fs::read_to_string(path).unwrap_or_default().lines().filter_map(|line| {
        let mut parts = line.split('\t');
        let key = parts.next()?.trim().to_owned();
        let name = parts.next()?.trim().to_owned();
        let at = parts.next().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        (key.len() == 64 && !name.is_empty()).then_some((key, name, at))
    }).collect()
}

fn goblin_keep(rows: &[(String, String, u64)]) {
    let Some(path) = super::connection::goblin_file() else { return };
    let text: String = rows.iter().map(|(key, name, at)| format!("{key}\t{name}\t{at}\n")).collect();
    let _ = std::fs::write(path, text);
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

thread_local! {
    /// 0.5.3B: the contacts' keys and names, as the main window last showed
    /// them. Given from outside: the refresh of the contacts calls this window
    /// while the wallet's state is borrowed, and it must not be borrowed twice.
    static KEYS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    /// 0.5.3B: names checked again in this session whose key is not the kept one
    static CHANGED: RefCell<std::collections::BTreeSet<String>> = const { RefCell::new(std::collections::BTreeSet::new()) };
}

/// 0.5.3B: the contacts' keys and names, for the Goblin part.
pub(super) fn set_keys(keys: Vec<(String, String)>) {
    KEYS.with(|k| *k.borrow_mut() = keys);
}

/// 0.5.3B: the Goblin part: the contacts by a Goblin name.
fn show_goblins(w: &AddressBookWindow) {
    let contacts = KEYS.with(|k| k.borrow().clone());
    let now = unix_now();
    let rows: Vec<crate::ui::GoblinRow> = goblin_kept().into_iter().map(|(key, name, at)| {
        let index = contacts.iter().position(|(k, _)| *k == key);
        let shown = index.and_then(|i| contacts.get(i)).map(|(_, s)| s.clone()).unwrap_or_else(|| name.clone());
        crate::ui::GoblinRow {
            name: shown.into(),
            ident: name.into(),
            when: if at == 0 { slint::SharedString::new() } else { super::chat::chat_time(at, now).into() },
            index: index.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1),
            state: if CHANGED.with(|c| c.borrow().contains(&key)) { "changed".into() } else { slint::SharedString::new() },
        }
    }).collect();
    w.set_goblins(std::rc::Rc::new(slint::VecModel::from(rows)).into());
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
    // opened by a press, not from inside the refresh: the state can be read here
    super::FLOW.with(|flow| if let Ok(f) = flow.try_borrow() {
        set_keys(f.contacts.iter().map(|c| (c.key.clone(), c.shown.clone())).collect());
    });
    show_goblins(&window);
    // 0.5.3B: a Goblin name looked up through Tor, in a thread of its own
    let own = window.as_weak();
    window.on_goblin_find(move |text| {
        let Some(w) = own.upgrade() else { return };
        if w.get_goblin_busy() { return; }
        let text = text.trim().to_owned();
        w.set_goblin_busy(true);
        w.set_goblin_note(slint::SharedString::new());
        w.set_found_key(slint::SharedString::new());
        FOUND.with(|f| f.borrow_mut().take());
        // what the helper needs is read here, on the window's thread
        let ask = super::connection::nip05_prepare();
        let back = w.as_weak();
        let _ = std::thread::Builder::new().name("nip05".into()).spawn(move || {
            let answer = ask.and_then(|ask| ask.run(&text));
            let _ = back.upgrade_in_event_loop(move |w| {
                w.set_goblin_busy(false);
                match answer {
                    Ok((key, relays)) => {
                        let shown = if text.contains('@') { text.trim_start_matches('@').to_lowercase() } else { text.trim_start_matches('@').to_lowercase() };
                        let known = KEYS.with(|k| k.borrow().iter().any(|(k, _)| *k == key));
                        w.set_found_name(shown.clone().into());
                        w.set_found_key(format!("{}…{}", key.get(..16).unwrap_or_default(), key.get(56..).unwrap_or_default()).into());
                        w.set_found_relays(i32::try_from(relays.len()).unwrap_or(0));
                        w.set_found_known(known);
                        FOUND.with(|f| *f.borrow_mut() = Some((shown, key, relays)));
                    }
                    Err(why) => {
                        w.set_goblin_note_warn(true);
                        w.set_goblin_note(crate::fill(crate::tr("Not found: {}", "Не найдено: {}"), &[&why]).into());
                    }
                }
            });
        });
    });
    let main = app.as_weak();
    let own = window.as_weak();
    window.on_goblin_add(move || {
        let (Some(app), Some(w)) = (main.upgrade(), own.upgrade()) else { return };
        let Some((name, key, _relays)) = FOUND.with(|f| f.borrow().clone()) else { return };
        let Some(client) = super::client() else { return };
        w.set_goblin_busy(true);
        let own = w.as_weak();
        let saved = key.clone();
        super::spawn(&app, move || client.call("paycore.contacts.add", serde_json::json!({ "key": key, "name": name }), super::QUICK).map(|_| ()), move |app, out| {
            let Some(w) = own.upgrade() else { return };
            w.set_goblin_busy(false);
            match out {
                Ok(()) => {
                    let mut kept = goblin_kept();
                    kept.retain(|(k, _, _)| *k != saved);
                    if let Some((shown, _, _)) = FOUND.with(|f| f.borrow().clone()) { kept.push((saved.clone(), shown, unix_now())); }
                    goblin_keep(&kept);
                    // compared at once, as any new contact
                    super::COMPARE_NEXT.with(|next| *next.borrow_mut() = Some(saved.clone()));
                    super::notices::note(app, super::notices::BOOK, &crate::fill(crate::tr("Contact added: {}", "Контакт добавлен: {}"), &[&w.get_found_name()]), "");
                    w.set_found_known(true);
                    w.set_goblin_note_warn(false);
                    w.set_goblin_note(crate::tr("Added. Compare the check words with them before you pay.", "Добавлен. Сверьте с ним проверочные слова, прежде чем платить.").into());
                    show_goblins(&w);
                    super::refresh(app);
                }
                Err(error) => {
                    w.set_goblin_note_warn(true);
                    w.set_goblin_note(super::say(&error).into());
                }
            }
        });
    });
    // 0.5.3B: a name checked again: does it still point to the kept key?
    let own = window.as_weak();
    window.on_goblin_check(move |index| {
        let Some(w) = own.upgrade() else { return };
        if w.get_goblin_busy() { return; }
        let Some((key, name, _)) = usize::try_from(index).ok().and_then(|i| goblin_kept().get(i).cloned()) else { return };
        w.set_goblin_busy(true);
        w.set_goblin_note(slint::SharedString::new());
        let ask = super::connection::nip05_prepare();
        let back = w.as_weak();
        let _ = std::thread::Builder::new().name("nip05".into()).spawn(move || {
            let answer = ask.and_then(|ask| ask.run(&name));
            let _ = back.upgrade_in_event_loop(move |w| {
                w.set_goblin_busy(false);
                match answer {
                    Ok((now_key, _)) if now_key == key => {
                        CHANGED.with(|c| c.borrow_mut().remove(&key));
                        let mut kept = goblin_kept();
                        for row in kept.iter_mut().filter(|row| row.0 == key) { row.2 = unix_now(); }
                        goblin_keep(&kept);
                        w.set_goblin_note_warn(false);
                        w.set_goblin_note(crate::fill(crate::tr("{}: the name still points to the same key.", "{}: имя по-прежнему указывает на тот же ключ."), &[&name]).into());
                    }
                    Ok(_) => {
                        CHANGED.with(|c| c.borrow_mut().insert(key.clone()));
                        w.set_goblin_note_warn(true);
                        w.set_goblin_note(crate::fill(crate::tr("{}: the name now points to another key. Your contact keeps the old one; do not pay before you compare the check words.", "{}: имя теперь указывает на другой ключ. Ваш контакт хранит прежний; не платите, пока не сверите проверочные слова."), &[&name]).into());
                    }
                    Err(why) => {
                        w.set_goblin_note_warn(true);
                        w.set_goblin_note(crate::fill(crate::tr("Not found: {}", "Не найдено: {}"), &[&why]).into());
                    }
                }
                show_goblins(&w);
            });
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
            show_goblins(w);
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

#[cfg(test)]
mod tests {
    use super::*;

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
