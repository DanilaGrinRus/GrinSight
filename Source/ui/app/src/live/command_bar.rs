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
}

/// 0.5.2A «Лента»: the names of the contacts, in the order of the list.
pub(super) fn contact_names() -> Vec<String> {
    with(|f| f.contacts.iter().map(|c| c.raw_name.clone()).collect())
}

/// 0.5.2A: what the line finds for the words: the command it read first,
/// then the contact it names, then the places of the wallet.
pub(super) fn command_hits(text: &str) -> Vec<crate::ui::CommandHit> {
    use crate::commands::Command;
    let hit = |title: String, note: &str, id: String| crate::ui::CommandHit { title: title.into(), note: note.into(), id: id.into() };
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

/// 0.5.2A: one of the line's finds, picked: the window it names opens, or
/// the part of the settings; a command opens its window to check it.
pub(super) fn pick_place(app: &App, id: &str) {
    let commands = app.global::<crate::ui::Commands>();
    if id == "run" {
        let text = commands.get_text();
        commands.set_open(false);
        run_command(app, &text);
        return;
    }
    if app.get_page() != 1 || app.get_sheet() != 0 || app.get_sheet_busy() {
        return;
    }
    commands.set_open(false);
    commands.set_text(SharedString::new());
    commands.set_selected(0);
    app.set_sheet_error(SharedString::new());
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
        "contacts" => app.set_sheet(14),
        "my-contact" => app.set_sheet(23),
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
        "appearance" => settings(0),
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

/// 0.5.2A «Лента»: the line of plain commands and the wallets on the rail.
pub(crate) fn wire_commands(app: &App) {
    let commands = app.global::<crate::ui::Commands>();
    commands.on_guess(|text| {
        let names = contact_names();
        crate::commands::parse(&text, &names)
            .map(|command| crate::commands::describe(&command, &names, |en, ru| tr(en, ru).to_string()))
            .unwrap_or_default()
            .into()
    });
    commands.on_printable(|text| crate::commands::printable(&text));
    commands.on_search(|text| model(command_hits(&text)));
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
        let hits = command_hits(&commands.get_text());
        let chosen = usize::try_from(commands.get_selected()).unwrap_or(0).min(hits.len().saturating_sub(1));
        if let Some(hit) = hits.get(chosen) {
            pick_place(&app, &hit.id);
        }
    });
    let weak = app.as_weak();
    commands.on_run(move |text| {
        if let Some(app) = weak.upgrade() {
            run_command(&app, &text);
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
        // 0.5.3 (D4): "another wallet" makes it in a small window over this one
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
        // 0.5.3: the page of the password is covered until this wallet is open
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
        Command::Invoice { amount, .. } => {
            app.global::<crate::ui::InvoiceFor>().set_name(SharedString::new());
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

/// 0.5.2A: after a lock asked for by the rail, the chosen wallet: another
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
