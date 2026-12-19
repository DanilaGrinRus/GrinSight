//! Conversations: opening and closing one, the address book, a window of its own, sending.

use super::*;

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_open_chat(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(c) = usize::try_from(index).ok().and_then(|i| with(|f| f.contacts.get(i).cloned())) else { return };
        // O63: on a wide window the conversation stays on the main screen
        address_book::forget_return();
        let inline = app.get_chat_inline() && app.get_page() == 1;
        let ready = glaux::can_chat(&app, &c);
        let note = name_note(&c, ready, app.get_nostr_on());
        app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
        app.set_chat_key(c.key.clone().into());
        with(|f| f.chat = Some(c.key));
        app.set_chat_index(index);
        app.set_chat_name(c.shown.into());
        app.set_chat_note(note.into());
        app.set_chat_error(SharedString::new());
        app.set_chat_lines(model(Vec::new()));
        app.set_chat_can_write(ready);
        if inline {
            // A chat opened from the separate address book replaces the
            // inline board before the duplicate window can disappear.
            let market = app.global::<crate::ui::Marketplace>();
            if !market.get_apart_open() { market.set_tab(0); }
        } else {
            app.set_page(4);
        }
        apart::close_duplicate(&app.get_chat_key());
        refresh(&app);
    });
    let weak = app.as_weak();
    app.on_chat_closed(move || {
        with(|f| f.chat = None);
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::ChatRead>().set_watermark(SharedString::new());
            app.set_chat_key(SharedString::new());
            app.set_chat_index(-1);
        }
    });
    // The classic desktop still uses the native book.
    let weak = app.as_weak();
    app.on_address_book(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.global::<crate::ui::Theme>().get_flow() || app.global::<crate::ui::Device>().get_phone() {
            let people = app.global::<crate::ui::People>();
            if app.get_page() != 1 { app.set_page(1); }
            people.set_tab(1);
            people.set_open(true);
        } else if !address_book::open(&app) {
            app.set_sheet_error(SharedString::new());
            app.set_sheet(14);
        }
    });
    // O70: a conversation in a window of its own
    let weak = app.as_weak();
    app.on_chat_apart(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let note = match apart::open(&app, index) {
            apart::Opened::New | apart::Opened::Already => "",
            apart::Opened::Full => tr(
                "Three conversations are open in windows already. Close one to open another.",
                "В отдельных окнах уже открыты три переписки. Закройте одну, чтобы открыть другую.",
            ),
            apart::Opened::No => {
                // no window can be made here: the page of the main window instead
                app.invoke_open_chat(index);
                app.set_page(4);
                ""
            }
        };
        app.set_apart_note(note.into());
    });
    let weak = app.as_weak();
    app.on_chat_send(move |words| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_chat_busy() { return; }
        let Some(key) = with(|f| f.chat.clone()) else { return };
        if !with(|f| f.contacts.iter().find(|c| c.key == key).is_some_and(|c| glaux::can_chat(&app, c))) {
            return;
        }
        let words = words.to_string();
        if words.trim().is_empty() {
            return;
        }
        if words.len() > 2000 {
            app.set_chat_error(tr("A message is at most 2000 bytes", "Сообщение — не больше 2000 байт").into());
            return;
        }
        let Some(client) = client() else { return };
        app.set_chat_busy(true);
        app.set_chat_error(SharedString::new());
        let asked = chat::Asked::new(&key, &words);
        spawn(
            &app,
            move || { let out = asked.send(&client); (asked, out) },
            move |app, (asked, out)| {
                asked.answered(&out);
                note_command(app, crate::sync::Kind::MessageSend, &out);
                if with(|f| f.chat.as_deref() == Some(key.as_str())) {
                    match &out {
                        Ok(_) => app.set_chat_sent(!app.get_chat_sent()),
                        Err(e) => app.set_chat_error(say_chat(e).into()),
                    }
                }
                app.set_chat_busy(false);
                if out.is_ok() {
                    refresh(app);
                }
            },
        );
    });
}
