//! The view of the wallet, simple or detailed: kept, found, and changing nothing else.
use crate::ui::{App, Commands, InvoiceFor, Settings, Theme, Tint};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, Model};
use std::{cell::Cell, rc::Rc};

#[test]
fn the_view_is_kept_and_changes_no_other_setting() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_view_is_kept_and_changes_no_other_setting");
    let window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    let settings = app.global::<Settings>();
    assert!(!settings.get_detailed(), "a new wallet starts with the simple view");
    app.set_page(1);
    app.set_sheet(16);
    app.show()?;
    let press = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
        window.set_size(slint::PhysicalSize::new(360, 800));
        crate::keys_tests::draw(&window);
        let option = ElementHandle::find_by_element_id(&app, "ViewChoice::view-option")
            .find(|it| it.accessible_label().is_some_and(|label| label.ends_with(name))).ok_or("no such view")?;
        assert!(option.size().height >= 36., "{name}");
        option.invoke_accessible_default_action();
        Ok(())
    };
    let before = crate::ui_preferences(&app);
    for (name, word) in [("Detailed", "detailed"), ("Simple", "simple"), ("Detailed", "detailed")] {
        press(name)?;
        assert_eq!(app.get_sheet(), 16, "the window stays open");
        let mut now = crate::ui_preferences(&app);
        assert_eq!(now.insert("view", "simple".into()).as_deref(), Some(word));
        assert_eq!(now, before, "nothing but the view changes");
        assert_eq!(crate::read_ui_preferences(&path)?.get("view").map(String::as_str), Some(word));
        // versions up to 0.6.5 refuse a copy with a line they do not know
        assert!(crate::backup_settings(&app).iter().all(|line| !line.starts_with("view=")));
    }
    let again = App::new()?;
    crate::wire_settings(&again, Some(path.clone()));
    assert!(again.global::<Settings>().get_detailed(), "kept for the next start");
    assert_eq!(crate::restore_settings(&again, &["view=simple".into()]), 1);
    assert!(!again.global::<Settings>().get_detailed());
    assert_eq!(crate::restore_settings(&again, &["view=other".into()]), 0);
    crate::live::wire_commands(&again);
    let found = again.global::<Commands>().invoke_search("detailed".into());
    assert_eq!(found.row_data(0).map(|hit| hit.id.to_string()).as_deref(), Some("view"));
    app.hide()?;
    Ok(())
}

/// Without tabs: the address, what the wallet's Tor really says of it, and
/// two buttons. Each of them leads back, and nothing typed is lost.
#[test]
fn simple_receive_is_one_screen_with_the_real_state() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::simple_receive_is_one_screen_with_the_real_state");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::live::wire_qr(&app);
    app.set_page(1);
    app.set_address_full(fly_safe_display::address_of_key(&[7; 32], true).into());
    app.global::<InvoiceFor>().set_name("".into());
    app.show()?;
    let checked = Rc::new(Cell::new(0));
    let seen = checked.clone();
    app.on_open_tor(move || seen.set(seen.get() + 1));
    let has = |text: &str| ElementHandle::find_by_accessible_label(&app, text).next().is_some();
    let press = |text: &str| -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::button(&app, text)?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        Ok(())
    };
    const STATES: [&str; 4] = [
        "Waiting for a payment. Keep the wallet open.",
        "Connecting… Payments to the address will arrive once Tor is ready.",
        "Payments to the address are not arriving right now.",
        "Without Tor, payments to the address do not arrive. You can ask a contact for GRIN instead.",
    ];
    for width in [360u32, 1280] {
        window.set_size(slint::PhysicalSize::new(width, 800));
        app.set_sheet(4);
        // (Tor is on, the address takes payments, its tone) and what is said
        for (on, ready, tone, says) in [(true, true, 1, 0), (true, false, 3, 1), (true, false, 1, 1), (true, false, 2, 2), (false, false, 2, 3), (true, false, 0, 3)] {
            app.set_tor_on(on);
            app.set_addr_good(ready);
            app.set_addr_tone(tone);
            crate::keys_tests::draw(&window);
            for (at, state) in STATES.iter().enumerate() {
                let shown = || ElementHandle::find_by_element_type_name(&app, "Text").filter_map(|text| text.accessible_label()).collect::<Vec<_>>();
                assert_eq!(has(state), at == says, "{width}/{on}/{ready}/{tone}: {state}: {:?}", shown());
            }
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                for (tint, language) in [(Tint::Aurora, "ru"), (Tint::Day, "de")] {
                    app.global::<Theme>().set_tint(tint);
                    crate::set_language(&app, language);
                    crate::snapshot::draw(&window, &std::path::Path::new(&dir).join(format!("receive-{language}-{width}-{on}-{tone}.bmp")))?;
                }
                app.global::<Theme>().set_tint(Tint::Aurora);
                crate::set_language(&app, "en");
                crate::keys_tests::draw(&window);
            }
            assert_eq!(ElementHandle::find_by_element_id(&app, "ReceiveState::check-address").count(), usize::from(says == 2));
        }
        app.set_tor_on(true);
        app.set_addr_tone(2);
        crate::keys_tests::draw(&window);
        assert!(has("Copy the address") && has("QR code"));
        let before = checked.get();
        press("Check the connection")?;
        assert_eq!(checked.get(), before + 1);
        for (way, action) in [("Payment text", "Read payment text"), ("Ask for GRIN", "Make an invoice")] {
            press(way)?;
            crate::package01_tests::button(&app, action)?;
            assert!(!has("Copy the address"));
            press("My address")?;
            assert!(has("Copy the address"));
        }
        // the choice of the view while the window is open changes nothing in it
        press("Payment text")?;
        app.global::<Settings>().set_detailed(true);
        crate::keys_tests::draw(&window);
        crate::package01_tests::button(&app, "Read payment text")?;
        app.global::<Settings>().set_detailed(false);
        crate::keys_tests::draw(&window);
        crate::package01_tests::button(&app, "Read payment text")?;
        app.set_sheet(0);
        crate::keys_tests::draw(&window);
    }
    app.hide()?;
    Ok(())
}

/// A person confirms a payment and signs a card, an invitation or a move.
/// "Confirmed" alone never stands for a payment: it would not say by whom,
/// and the network has confirmations of its own.
#[test]
fn payments_are_confirmed_and_cards_are_signed() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let ru = std::fs::read_to_string(root.join("lang/ru/LC_MESSAGES/fly-ui.po"))?.replace("\r\n", "\n");
    for file in ["src/live/payment_steps.rs", "src/live/contact_payment.rs", "src/live/payment_request.rs", "src/live/till.rs",
        "src/live/apply_view/waiting.rs", "src/live/apply_view/signing.rs", "src/live/sheets.rs", "src/live.rs"] {
        let text = std::fs::read_to_string(root.join(file))?;
        for (at, line) in text.lines().enumerate() {
            assert!(!["подпис", "Подпис", "подпиш", "Подпиш"].iter().any(|word| line.contains(word)), "{file}:{}: {line}", at.saturating_add(1));
        }
    }
    let mut about_cards = 0_usize;
    for entry in ru.split("\n\n") {
        let Some((_, said)) = entry.split_once("msgstr ") else { continue };
        assert!(!said.contains("Платёж подтверждён") && !said.contains("платёж подтверждён"), "{entry}");
        if ["подпис", "Подпис", "подпиш"].iter().any(|word| said.contains(word)) {
            about_cards = about_cards.saturating_add(1);
            assert!(["визитк", "приглашен", "бъявлен", "подписи", "предложен", "транзакци", "Подпись верна", "переезд", "запрос"].iter().any(|what| said.contains(what)), "{entry}");
        }
    }
    assert!(about_cards >= 10, "cards, invitations and moves are still signed: {about_cards}");
    Ok(())
}

/// The simple main screen: money that cannot be spent waits behind the
/// amount, an empty «Waiting for you» is one line, and neither a payment that
/// asks for a decision nor the end of the chain check moves the two buttons.
#[test]
fn the_simple_main_screen_is_calm() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_simple_main_screen_is_calm");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.set_balance("7.50".into());
    app.show()?;
    let money = app.global::<crate::ui::Money>();
    let settings = app.global::<Settings>();
    let shows = |part: &str| ElementHandle::find_by_element_type_name(&app, "Text")
        .filter_map(|text| text.accessible_label()).any(|label| label.contains(part));
    let place = |name: &str| -> Result<(i32, i32), Box<dyn std::error::Error>> {
        let at = crate::package01_tests::button(&app, name)?.absolute_position();
        #[allow(clippy::cast_possible_truncation)]
        Ok((at.x.round() as i32, at.y.round() as i32))
    };
    for width in [360u32, 1280] {
        window.set_size(slint::PhysicalSize::new(width, 900));
        settings.set_detailed(false);
        money.set_concealed(false);
        money.set_parts_open(false);
        crate::live::show_money(&app, Some((7_500_000_000, 2_000_000_000, 0, 0, false)));
        app.set_waiting(crate::model(Vec::new()));
        app.set_verified_good(false);
        crate::keys_tests::draw(&window);
        assert!(shows("Nothing waits for you.") && !shows("Waiting for you"), "{width}: one line");
        assert!(!shows("in reserve"), "{width}: the reserve waits behind the amount");
        let still = (place("Send")?, place("Receive")?);
        app.set_waiting(crate::model(vec![crate::ui::Waiting {
            who: "Anna".into(), what: "has sent you a payment".into(), action: "Accept payment".into(), second: "Decline payment".into(),
        }]));
        crate::keys_tests::draw(&window);
        assert!(shows("Waiting for you") && shows("has sent you a payment"));
        assert_eq!((place("Send")?, place("Receive")?), still, "{width}: a decision moved the buttons");
        for good in [true, false, true] {
            app.set_verified_good(good);
            crate::keys_tests::draw(&window);
            assert_eq!((place("Send")?, place("Receive")?), still, "{width}: the chain check moved the buttons");
        }
        let toggle = || ElementHandle::find_by_element_id(&app, "HeldToggle::held-toggle").next();
        toggle().ok_or("nothing opens the reserve")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert!(shows("in reserve 2") && shows("It comes back if you cancel them"), "{width}");
        money.set_concealed(true);
        crate::keys_tests::draw(&window);
        assert!(!shows("in reserve 2") && toggle().is_none(), "{width}: the eye hides the opened lines too");
        money.set_concealed(false);
        settings.set_detailed(true);
        crate::keys_tests::draw(&window);
        assert!(shows("in reserve") && toggle().is_none(), "{width}: the detailed view shows it at once");
        if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
            for (tint, language, detailed, open) in [(Tint::Aurora, "ru", false, false), (Tint::Aurora, "ru", false, true), (Tint::Day, "de", false, true), (Tint::Aurora, "ru", true, false)] {
                app.global::<Theme>().set_tint(tint);
                crate::set_language(&app, language);
                settings.set_detailed(detailed);
                money.set_parts_open(open);
                crate::snapshot::draw(&window, &std::path::Path::new(&dir).join(format!("main-{language}-{width}-{detailed}-{open}.bmp")))?;
            }
            app.global::<Theme>().set_tint(Tint::Aurora);
            crate::set_language(&app, "en");
        }
        // without a reserve there is nothing to open
        settings.set_detailed(false);
        crate::live::show_money(&app, Some((7_500_000_000, 0, 0, 0, false)));
        crate::keys_tests::draw(&window);
        assert!(toggle().is_none());
    }
    app.hide()?;
    Ok(())
}
