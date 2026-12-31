//! The command line of the window: hits, places and running a command.

use super::*;

pub(super) fn clear_session(app: &App) {
    let commands = app.global::<crate::ui::Commands>();
    commands.set_open(false);
    commands.set_text(SharedString::new());
    commands.set_selected(0);
    commands.set_guide(false);
    commands.set_switch_ask(0);
    commands.set_settings_pane(-1);
    commands.set_invoice_amount(SharedString::new());
    commands.set_picture_note(SharedString::new());
    // the answer of a window of files still open belongs to the session that ended
    commands.set_picture_busy(false);
    let pasted = app.global::<crate::ui::Pasted>();
    pasted.set_address(SharedString::new());
    pasted.set_payment(SharedString::new());
    pasted.set_invite(SharedString::new());
    pasted.set_text_wanted(false);
}

/// What the line says of a pasted text it recognised: what it is and
/// what picking the row opens. `None` for words to search by. The rows of
/// texts that only mean something inside a conversation open nothing.
pub(super) fn pasted_hit(text: &str) -> Option<crate::ui::CommandHit> {
    use crate::recognise::What;
    let (title, note, id) = match crate::recognise::what(text) {
        What::Nothing => return None,
        What::Address => (tr("A Grin address", "Адрес Grin"), tr("open “Send” to this address", "открыть «Отправить» на этот адрес"), "paste"),
        What::Card => (tr("A contact card", "Визитка контакта"), tr("show it before adding to People", "показать перед добавлением в «Люди»"), "paste"),
        What::PaymentText => (tr("A payment text", "Текст платежа"), tr("read it and show the payment before you confirm anything", "прочитать и показать платёж до подтверждения"), "paste"),
        What::RequestReply => (tr("A reply to your payment request", "Ответ на вашу просьбу о платеже"), tr("open “Receive” with this text", "открыть «Получить» с этим текстом"), "paste"),
        What::MailInvite => (tr("A GlauxMail invitation", "Приглашение GlauxMail"), tr("open GlauxMail to check it", "открыть GlauxMail для проверки"), "paste"),
        What::Ask => (tr("A payment ask from a conversation", "Просьба о платеже из переписки"), tr("answer it in the conversation with that person", "ответьте на неё в разговоре с этим человеком"), "paste-note"),
        What::AskAnswer => (tr("An answer to a payment ask", "Ответ на просьбу о платеже"), tr("it is read in the conversation it came in", "он читается в разговоре, где пришёл"), "paste-note"),
        What::GroupMessage => (tr("A group message", "Сообщение группы"), tr("it is read in the conversation of the group", "оно читается в разговоре группы"), "paste-note"),
    };
    Some(crate::ui::CommandHit { title: title.into(), note: note.into(), id: id.into() })
}

/// The window that reads a recognised text opens with it. Nothing is
/// sent: every one of these windows shows what it read and waits.
fn open_pasted(app: &App, text: &str) {
    use crate::recognise::What;
    let text = text.trim();
    let pasted = app.global::<crate::ui::Pasted>();
    match crate::recognise::what(text) {
        What::Address => app.invoke_send_to_pasted(text.into()),
        What::Card => {
            super::card_ui::reset(app);
            app.set_sheet(6);
            app.invoke_contact_paste_card(text.into());
        }
        // The reading answers with the window that shows the payment; the
        // text is not kept in "Receive", which that window replaces.
        What::PaymentText => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            let Some(client) = client() else { return };
            let (slate, text) = (crate::recognise::pack(text).to_string(), SharedString::from(crate::recognise::pack(text)));
            app.set_sheet(4);
            app.set_sheet_busy(true);
            spawn(app, move || client.call("paycore.slate.read", json!({ "slate": slate }), QUICK), move |app, read| {
                if app.get_sheet() != 4 { return; }
                app.set_sheet_busy(false);
                if signs_at_once(read.as_ref().ok()) {
                    app.set_sheet(0);
                    app.global::<crate::ui::Pasted>().set_payment(text);
                    app.set_sheet(4);
                } else {
                    app.invoke_receive_read(text);
                }
            });
        }
        // Reading this one makes the reply at once: the owner presses "Read" in the window.
        What::RequestReply => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            pasted.set_payment(text.into());
            app.set_sheet(4);
        }
        What::MailInvite => {
            pasted.set_invite(text.into());
            app.global::<crate::ui::Glaux>().invoke_open();
            if app.get_sheet() != 18 {
                // GlauxMail did not open: nothing is left for a later opening
                pasted.set_invite(SharedString::new());
            }
        }
        What::Ask | What::AskAnswer | What::GroupMessage | What::Nothing => {}
    }
}

/// Reading the payer's answer to an invoice signs the payment. Picked from
/// the line it is only put into the window: the owner presses "Read" there.
fn signs_at_once(read: Option<&Value>) -> bool {
    read.and_then(|read| read.get("stage")).and_then(Value::as_str) == Some("I2")
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    #[test]
    fn only_the_answer_to_an_invoice_waits_for_the_owner_to_read_it() {
        assert!(signs_at_once(Some(&json!({"stage": "I2"}))));
        for stage in ["S1", "S2", "I1", "I3", ""] {
            assert!(!signs_at_once(Some(&json!({ "stage": stage }))), "{stage}");
        }
        assert!(!signs_at_once(None));
    }
}

/// What a picture held. Only a text this wallet knows by its shape
/// goes into the line: a code can hold any words, and words are commands.
#[cfg(not(any(target_os = "android", target_os = "macos")))]
fn picture_read(app: &App, read: Result<String, crate::qr_read::Why>) {
    use crate::qr_read::Why;
    let commands = app.global::<crate::ui::Commands>();
    commands.set_picture_busy(false);
    if app.get_page() != 1 || app.get_sheet() != 0 { return; }
    let note = match read {
        Ok(text) if crate::recognise::what(&text) != crate::recognise::What::Nothing => {
            commands.set_picture_note(SharedString::new());
            commands.set_text(text.trim().into());
            commands.set_selected(0);
            commands.set_open(true);
            return;
        }
        Ok(_) => tr("The code was read, but it is not an address, a card or a payment of Grin.", "Код прочитан, но это не адрес, не визитка и не платёж Grin."),
        Err(Why::File) => tr("The picture could not be opened.", "Картинку не удалось открыть."),
        Err(Why::Picture) => tr("This is not a PNG or JPEG picture, or it is damaged.", "Это не картинка PNG или JPEG, либо она повреждена."),
        Err(Why::Large) => tr("The picture is too large. Cut out the part with the code.", "Картинка слишком большая. Вырежьте часть с кодом."),
        Err(Why::NoCode) => tr("No QR code was read in the picture. Try a sharper one, with a light border around the code.", "QR-код на картинке не прочитан. Попробуйте более чёткую, со светлой рамкой вокруг кода."),
        Err(Why::Several) => tr("There are several different codes in the picture. Leave one of them.", "На картинке несколько разных кодов. Оставьте один."),
    };
    commands.set_text(SharedString::new());
    commands.set_picture_note(note.into());
    commands.set_open(true);
}

#[cfg(not(any(target_os = "android", target_os = "macos")))]
fn wire_picture(app: &App) {
    use crate::export::Choice;
    let commands = app.global::<crate::ui::Commands>();
    commands.set_can_picture(true);
    let weak = app.as_weak();
    commands.on_picture(move || {
        let Some(app) = weak.upgrade() else { return };
        let commands = app.global::<crate::ui::Commands>();
        if app.get_page() != 1 || app.get_sheet() != 0 || commands.get_picture_busy() { return; }
        commands.set_picture_note(SharedString::new());
        commands.set_picture_busy(true);
        let kind = tr("Pictures", "Картинки");
        if let Some(dir) = crate::export::fixed_folder() {
            return picture_read(&app, crate::qr_read::file(&dir.join("qr.png")));
        }
        spawn(&app, move || match crate::export::choose_existing(&["png", "jpg", "jpeg"], kind) {
            Choice::Path(path) => Some(crate::qr_read::file(&path)),
            Choice::Cancelled => None,
            Choice::Unavailable => Some(Err(crate::qr_read::Why::File)),
        }, |app, read| match read {
            Some(read) => picture_read(app, read),
            None => app.global::<crate::ui::Commands>().set_picture_busy(false),
        });
    });
}

/// Contact names in display order, excluding the trailing link entries.
pub(super) fn contact_names() -> Vec<String> {
    with(|f| {
        let count = f.contacts.len().saturating_sub(f.links.len() / 2);
        f.contacts.iter().take(count).map(|c| c.raw_name.clone()).collect()
    })
}

/// What the line finds for the words: the command it read first,
/// then the contact it names, then the places of the wallet.
pub(super) fn command_hits(text: &str) -> Vec<crate::ui::CommandHit> {
    use crate::commands::Command;
    let hit = |title: String, note: &str, id: String| crate::ui::CommandHit { title: title.into(), note: note.into(), id: id.into() };
    // a pasted text is read whole, before its words are taken for a command
    if let Some(pasted) = pasted_hit(text) {
        return vec![pasted];
    }
    let names = contact_names();
    let mut hits = Vec::new();
    let read = crate::commands::parse(text, &names);
    if let Some(command) = &read {
        let says = crate::commands::describe(command, &names, |en, ru| tr(en, ru).to_string());
        hits.push(hit(says, tr("opens the window to check it", "откроет окно для проверки"), "run".into()));
    }
    if !matches!(read, Some(Command::Pay { .. } | Command::Invoice { .. })) {
        if let Some((i, name)) = crate::commands::named(text, &names).and_then(|i| names.get(i).map(|n| (i, n.clone()))) {
            hits.push(hit(name.clone(), tr("pay", "заплатить"), format!("pay:{i}")));
            hits.push(hit(name, tr("write", "написать"), format!("chat:{i}")));
        }
    }
    let shown = read.as_ref().map_or("", crate::commands::place_of);
    for place in crate::commands::places(text).into_iter().filter(|p| p.id != shown) {
        if hits.len() >= 8 {
            break;
        }
        hits.push(hit(place.title.to_string(), place.note, place.id.to_string()));
    }
    hits
}

/// What this wallet's line finds: the till and the page of a miner are places only where they are switched on.
fn hits_here(app: &App, text: &str) -> Vec<crate::ui::CommandHit> {
    let mut hits = command_hits(text);
    if !app.global::<crate::ui::Settings>().get_till_enabled() {
        hits.retain(|hit| hit.id != "till");
    }
    if !app.global::<crate::ui::Settings>().get_miner_enabled() {
        hits.retain(|hit| hit.id != "miner");
    }
    hits
}

/// One of the line's finds, picked: the window it names opens, or
/// the part of the settings; a command opens its window to check it.
pub(super) fn pick_place(app: &App, id: &str) {
    let commands = app.global::<crate::ui::Commands>();
    if id == "run" {
        let text = commands.get_text();
        commands.set_open(false);
        run_command(app, &text);
        return;
    }
    if id == "paste-note" {
        return;
    }
    if app.get_page() != 1 || app.get_sheet() != 0 || app.get_sheet_busy() {
        return;
    }
    let typed = commands.get_text();
    commands.set_open(false);
    commands.set_text(SharedString::new());
    commands.set_selected(0);
    app.set_sheet_error(SharedString::new());
    if id == "paste" {
        return open_pasted(app, &typed);
    }
    let modules = |view: i32| {
        let m = app.global::<crate::ui::Marketplace>();
        m.set_modules_view(view);
        m.set_modules_open(true);
    };
    let settings = |pane: i32| {
        commands.set_settings_pane(pane);
        app.set_sheet(16);
    };
    if let Some(i) = id.strip_prefix("pay:").and_then(|i| i.parse::<i32>().ok()) {
        app.invoke_contact_pay(i);
        return;
    }
    if let Some(i) = id.strip_prefix("chat:").and_then(|i| i.parse::<i32>().ok()) {
        app.invoke_open_chat(i);
        return;
    }
    match id {
        "send" => {
            app.set_send_to(-1);
            app.set_sheet(1);
        }
        "receive" | "invoice" => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            commands.set_invoice_amount(SharedString::new());
            app.set_sheet(4);
        }
        "miner" if app.global::<crate::ui::Settings>().get_miner_enabled() => app.set_sheet(30),
        "till" if app.global::<crate::ui::Settings>().get_till_enabled() => app.set_sheet(29),
        "contacts" => app.invoke_address_book(),
        "my-contact" => app.global::<crate::ui::Meet>().invoke_show(),
        "message-key" => app.set_sheet(26),
        "glaux" => app.global::<crate::ui::Glaux>().invoke_open(),
        "relays" => app.set_sheet(20),
        "tor" => app.invoke_open_tor(),
        "sync" => app.set_sheet(15),
        "password" => app.set_sheet(7),
        "coins" => app.set_sheet(13),
        "find-coins" => app.set_sheet(22),
        "problems" => app.set_sheet(19),
        "board" => modules(1),
        "exchange" => modules(2),
        "appearance" | "view" => settings(0),
        "security" => settings(1),
        "connection" => settings(2),
        "payments" => settings(3),
        "recovery" => settings(4),
        "updates" => settings(5),
        "settings" => settings(-1),
        "lock" => app.invoke_leave(),
        _ => {}
    }
}

/// What was copied, taken by a press on "Paste": a text of Grin
/// opens the window that reads it. Anything else may be a password and is
/// never shown.
fn pasted_in(app: &App, text: &str) {
    use crate::recognise::What;
    let commands = app.global::<crate::ui::Commands>();
    commands.set_selected(0);
    match crate::recognise::what(text) {
        What::Nothing => {
            let empty = text.trim().is_empty();
            commands.set_text(SharedString::new());
            commands.set_picture_note(if empty {
                tr("Nothing is copied yet. Copy a payment text or an address first.", "Пока ничего не скопировано. Сначала скопируйте текст платежа или адрес.")
            } else {
                tr("What you copied is not an address, a card or a payment of Grin.", "Скопирован не адрес, не визитка и не платёж Grin.")
            }.into());
            commands.set_open(true);
        }
        // these are read in a conversation: the line says so
        What::Ask | What::AskAnswer | What::GroupMessage => {
            commands.set_text(text.into());
            commands.set_open(true);
        }
        _ => {
            commands.set_text(text.into());
            pick_place(app, "paste");
        }
    }
}

/// The line of plain commands and the wallets on the rail.
pub(crate) fn wire_commands(app: &App) {
    let commands = app.global::<crate::ui::Commands>();
    commands.on_printable(|text| crate::commands::printable(&text));
    let weak = app.as_weak();
    commands.on_search(move |text| model(weak.upgrade().map(|app| hits_here(&app, &text)).unwrap_or_default()));
    #[cfg(not(any(target_os = "android", target_os = "macos")))]
    wire_picture(app);
    app.global::<crate::ui::Pasted>().on_kind(|text| match crate::recognise::what(&text) {
        crate::recognise::What::Address => 1,
        crate::recognise::What::PaymentText | crate::recognise::What::RequestReply => 2,
        _ => 0,
    });
    let weak = app.as_weak();
    commands.on_pasted(move |text| {
        if let Some(app) = weak.upgrade() {
            pasted_in(&app, &text);
        }
    });
    let weak = app.as_weak();
    commands.on_pick(move |id| {
        if let Some(app) = weak.upgrade() {
            pick_place(&app, &id);
        }
    });
    let weak = app.as_weak();
    commands.on_enter(move || {
        let Some(app) = weak.upgrade() else { return };
        let commands = app.global::<crate::ui::Commands>();
        let hits = hits_here(&app, &commands.get_text());
        let chosen = usize::try_from(commands.get_selected()).unwrap_or(0).min(hits.len().saturating_sub(1));
        if let Some(hit) = hits.get(chosen) {
            pick_place(&app, &hit.id);
        }
    });
    let weak = app.as_weak();
    commands.on_ask_switch_wallet(move |number| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 1 || app.get_busy() || app.get_sheet() != 0 { return; }
        let wallets = app.global::<crate::ui::Wallets>();
        if wallets.get_current() == number { return; }
        if !u32::try_from(number).is_ok_and(crate::wallets::can_open) {
            show_wallets(&app);
            return;
        }
        app.global::<crate::ui::Commands>().set_switch_ask(number);
    });
    let weak = app.as_weak();
    commands.on_switch_wallet(move |number| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_page() != 1 || app.get_busy() {
            return;
        }
        let Ok(number) = u32::try_from(number) else { return };
        // "another wallet" makes it in a small window over this one
        if number == 0 && super::new_wallet::offered() {
            return super::new_wallet::open(&app);
        }
        if number != 0 && !crate::wallets::can_open(number) { return show_wallets(&app); }
        // the open wallet locks first; the chosen one then asks for its password
        with(|f| f.switch_to = Some((number, OpenMode::Login)));
        app.invoke_leave();
    });
    // 0.5.2B-ref: the same with the password of the chosen wallet typed over the feed
    let weak = app.as_weak();
    commands.on_switch_wallet_with(move |number, password| {
        let Some(app) = weak.upgrade() else { return };
        let password = Zeroizing::new(password.to_string());
        app.global::<crate::ui::Commands>().set_switch_ask(0);
        if app.get_page() != 1 || app.get_busy() || password.is_empty() {
            return;
        }
        let Some(number) = u32::try_from(number).ok().filter(|number| *number > 0) else { return };
        if !crate::wallets::can_open(number) { return show_wallets(&app); }
        with(|f| f.switch_to = Some((number, OpenMode::Unlock(password))));
        // The page of the password is covered until this wallet is open
        app.set_switching(app.global::<crate::ui::Wallets>().invoke_title(i32::try_from(number).unwrap_or(1)));
        app.invoke_leave();
    });
}

/// What the line asked for: the window that checks it opens, filled in.
pub(super) fn run_command(app: &App, text: &str) {
    use crate::commands::Command;
    let names = contact_names();
    let Some(command) = crate::commands::parse(text, &names) else { return };
    if app.get_page() != 1 || app.get_sheet() != 0 || app.get_sheet_busy() {
        return;
    }
    let commands = app.global::<crate::ui::Commands>();
    commands.set_open(false);
    commands.set_text(SharedString::new());
    app.set_sheet_error(SharedString::new());
    let modules = |view: i32| {
        let m = app.global::<crate::ui::Marketplace>();
        m.set_modules_view(view);
        m.set_modules_open(true);
    };
    match command {
        Command::Pay { to, amount } => {
            match to.and_then(|i| i32::try_from(i).ok()) {
                Some(i) => app.invoke_contact_pay(i),
                None => {
                    app.set_send_to(-1);
                    app.set_sheet(1);
                }
            }
            if let Some(amount) = amount {
                app.set_send_amount(amount.into());
            }
        }
        Command::Invoice { from, amount } => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            if let Some(key) = from.and_then(|i| with(|f| f.contacts.get(i).map(|c| c.key.clone()))) {
                super::payment_request::for_contact(app, &key);
            }
            commands.set_invoice_amount(amount.unwrap_or_default().into());
            app.set_sheet(4);
        }
        Command::Receive => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
            app.set_sheet(4);
        }
        Command::FindCoins => app.set_sheet(22),
        Command::Board => modules(1),
        Command::Exchange => modules(2),
        Command::Settings => app.set_sheet(16),
    }
}

/// After a lock asked for by the rail, the chosen wallet: another
/// one opens on the page of the password, 0 makes room for a new one.
pub(super) fn switch_after_lock(app: &App, number: u32, mode: OpenMode) {
    let Some(notes) = with(|f| f.notes.clone()) else {
        app.set_switching(SharedString::new());
        return;
    };
    let target = if number == 0 {
        crate::wallets::first().and_then(|first| crate::wallets::free(&first))
    } else {
        crate::wallets::can_open(number).then_some(number)
    };
    if let Some(number) = target {
        open_wallet_with(app, number, &notes, mode);
    } else {
        app.global::<crate::ui::Wallets>().set_failed(true);
    }
    if !app.get_busy() {
        app.set_switching(SharedString::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pasted text is one row that says what it is; words are searched as before.
    #[test]
    fn a_pasted_text_is_one_row_and_words_are_still_searched() {
        let address = "grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq7zyv4m";
        for (text, id) in [
            (address, "paste"),
            ("grinsight:contact?v=2&d=AAAA", "paste"),
            ("BEGINSLATEPACK. abc. ENDSLATEPACK.", "paste"),
            ("GRINSIGHT-REQUEST-S1-1:abc", "paste"),
            ("glaux3:abc", "paste"),
            ("grinsight:ask?v=1&id=1&a=5", "paste-note"),
            ("grinsight-group 1 {}", "paste-note"),
        ] {
            let hits = command_hits(text);
            assert_eq!(hits.len(), 1, "{text}");
            let hit = hits.first().map(|hit| (hit.id.to_string(), hit.title.is_empty(), hit.note.is_empty()));
            assert_eq!(hit, Some((id.to_string(), false, false)), "{text}");
        }
        assert!(pasted_hit("Tor").is_none() && pasted_hit("pay Anna 1.5").is_none());
        assert!(command_hits("Tor").iter().all(|hit| hit.id != "paste" && hit.id != "paste-note"));
    }
}
