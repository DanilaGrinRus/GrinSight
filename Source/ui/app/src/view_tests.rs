//! The view of the wallet, simple or detailed: kept, found, and changing nothing else.
use crate::ui::{App, Commands, InvoiceFor, Settings, Theme, Tint};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, Model};
use std::{cell::Cell, rc::Rc};

/// What is unfolded belongs to this window: a copy of the settings does not carry
/// it, and one made when there were two views is still taken.
#[test]
fn a_copy_of_the_settings_says_nothing_of_the_open_parts() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::a_copy_of_the_settings_says_nothing_of_the_open_parts");
    let _window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let app = App::new()?;
    crate::wire_settings(&app, Some(dir.path().join("ui.txt")));
    let settings = app.global::<Settings>();
    assert!(!settings.get_rail_open() && !settings.get_side_open(), "a new wallet starts with both folded");
    settings.set_rail_open(true);
    settings.set_side_open(true);
    assert!(crate::backup_settings(&app).iter().all(|line| !["view=", "rail=", "side="].iter().any(|word| line.starts_with(word))));
    assert_eq!(crate::restore_settings(&app, &["view=simple".into()]), 1);
    assert_eq!(crate::restore_settings(&app, &["view=other".into()]), 0);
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
    app.global::<crate::ui::ConnectionCheck>().on_begin(move || seen.set(seen.get() + 1));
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
        assert_eq!(checked.get(), before + 1, "the check itself starts, not the window of bridges");
        assert_eq!(app.get_sheet(), 0);
        app.set_sheet(4);
        crate::keys_tests::draw(&window);
        for (way, action) in [("Payment text", "Read payment text"), ("Ask for GRIN", "Make an invoice")] {
            press(way)?;
            crate::package01_tests::button(&app, action)?;
            assert!(!has("Copy the address"));
            press("My address")?;
            assert!(has("Copy the address"));
        }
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
            // how the owner is called on their card: the owner's own words of 29.12.2026
            if said.contains("Как вас подписать?") { continue; }
            assert!(["визитк", "приглашен", "бъявлен", "подписи", "предложен", "транзакци", "Подпись верна", "переезд", "запрос",
                // a release is signed by its authors, and the wallet checks that (ADR-081)
                "подпись выпуска"].iter().any(|what| said.contains(what)), "{entry}");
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
    crate::people_filter::wire(&app);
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
        settings.set_rail_open(false);
        money.set_concealed(false);
        money.set_parts_open(false);
        crate::live::show_money(&app, Some((7_500_000_000, 2_000_000_000, 0, 0, false)));
        app.set_waiting(crate::model(Vec::new()));
        app.set_verified_good(false);
        crate::keys_tests::draw(&window);
        assert!(!shows("in reserve"), "{width}: the reserve waits behind the amount");
        app.set_waiting(crate::model(vec![crate::ui::Waiting {
            who: "Anna".into(), what: "has sent you a payment".into(), action: "Accept payment".into(), second: "Decline payment".into(), ..Default::default() }]));
        crate::keys_tests::draw(&window);
        assert!(shows("has sent you a payment"));
        // the page has moved: nothing can be pressed until the eye catches up
        let moving = || ElementHandle::find_by_element_id(&app, "Dashboard::moving").next().is_some();
        assert!(moving(), "{width}");
        let still = (place("Send")?, place("Receive")?);
        crate::package01_tests::let_it_settle();
        crate::keys_tests::draw(&window);
        assert!(!moving(), "{width}");
        for good in [true, false, true] {
            app.set_verified_good(good);
            crate::keys_tests::draw(&window);
            assert_eq!((place("Send")?, place("Receive")?), still, "{width}: the chain check moved the buttons");
        }
        let toggle = || ElementHandle::find_by_element_id(&app, "HeldToggle::held-toggle").next();
        toggle().ok_or("nothing opens the reserve")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert!(shows("in reserve 2") && shows("cancelling it returns the money"), "{width}");
        money.set_concealed(true);
        crate::keys_tests::draw(&window);
        assert!(!shows("in reserve 2") && toggle().is_none(), "{width}: the eye hides the opened lines too");
        money.set_concealed(false);
        if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
            for (tint, language, detailed, open) in [(Tint::Aurora, "ru", false, false), (Tint::Aurora, "ru", false, true), (Tint::Day, "de", false, true), (Tint::Aurora, "ru", true, false)] {
                app.global::<Theme>().set_tint(tint);
                crate::set_language(&app, language);
                settings.set_rail_open(detailed);
                money.set_parts_open(open);
                crate::snapshot::draw(&window, &std::path::Path::new(&dir).join(format!("main-{language}-{width}-{detailed}-{open}.bmp")))?;
            }
            app.global::<Theme>().set_tint(Tint::Aurora);
            crate::set_language(&app, "en");
        }
        // without a reserve there is nothing to open
        settings.set_rail_open(false);
        crate::live::show_money(&app, Some((7_500_000_000, 0, 0, 0, false)));
        crate::keys_tests::draw(&window);
        assert!(toggle().is_none());
    }
    app.hide()?;
    Ok(())
}

/// The simple network center says the state and offers a repair when something
/// is broken; the map and every switch are one press further, and Back returns.
#[test]
fn the_simple_center_says_the_state_and_leads_to_everything() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_simple_center_says_the_state_and_leads_to_everything");
    use crate::ui::{ConnectionCheck, Marketplace};
    let window = crate::keys_tests::window()?;
    use crate::ui::{Center, CenterPage};
    for width in [360u32, 760, 1280] {
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_live(true);
        app.set_page(1);
        app.show()?;
        window.set_size(slint::PhysicalSize::new(width, if width < 680 { 1700 } else { 800 }));
        let center = app.global::<Center>();
        crate::center::wire(&app);
        let check = app.global::<ConnectionCheck>();
        let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
        let mut facts = crate::sync::Facts { answered: true, status_answered: true, wallet_height: Some(4_196_852), selected_height: Some(4_196_870), ..Default::default() };
        crate::center::observe(&app, &facts);
        crate::center::settle(&app);
        check.set_center_open(true);
        crate::keys_tests::draw(&window);
        let said = || by_id("CenterOverview::center-word").and_then(|e| e.accessible_label()).unwrap_or_default();
        assert_eq!(said(), "Blocks left to check: 18", "{width}");
        // the lines lead where they say, and Back comes to the same place
        for (name, page) in [("Address payments ", CenterPage::Tor), ("Nostr ", CenterPage::Nostr), ("All checks", CenterPage::Checks)] {
            let part = i_slint_backend_testing::ElementQuery::from_root(&app).match_descendants().find_all().into_iter()
                .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button) && e.accessible_label().is_some_and(|label| label.starts_with(name))).ok_or_else(|| format!("{width}: no {name}"))?;
            part.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert_eq!(center.get_page(), page, "{width} {name}");
            crate::package01_tests::button(&app, "Back")?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert!(center.get_page() == CenterPage::Overview && check.get_center_open(), "{width} {name}");
        }
        // one level at a time, and the last one closes it
        center.invoke_go(CenterPage::Grin);
        center.invoke_go(CenterPage::Chain);
        center.invoke_go(CenterPage::Tor);
        for page in [CenterPage::Chain, CenterPage::Grin] { assert!(center.invoke_back()); assert_eq!(center.get_page(), page); }
        assert!(!center.invoke_back());
        center.invoke_reset();
        // the height of a node is no height of the wallet
        crate::center::nodes(&app, &[serde_json::json!({"address": "#1", "delay": 90, "height": 4_196_999}), serde_json::json!({"address": "#2", "delay": 400})]);
        assert_eq!((center.get_median().as_str(), center.get_silent()), ("245", 1));
        assert_eq!(said(), "Blocks left to check: 18", "{width}");
        // a payment whose block left the chain comes before everything else
        let payment = |name: &str, incoming: bool, phase| crate::ui::OpLine { operation_id: if incoming { "" } else { name }.into(), slate_id: name.into(), who: "Ann".into(), incoming, phase, ..Default::default() };
        use crate::ui::PaymentPhase as Phase;
        let history = |lines: Vec<crate::ui::OpLine>| { crate::center::payments(&app, &lines, Some(4_196_852)); app.set_all_ops(crate::model(lines)); crate::center::observe(&app, &facts); crate::center::settle(&app); crate::keys_tests::draw(&window); };
        history(vec![payment("in", true, Phase::Confirming), payment("out", false, Phase::Recorded)]);
        assert_ne!(said(), "Do not pay again", "{width}");
        // money that came may wait for its block again: that is no reason to warn of paying twice
        history(vec![payment("in", true, Phase::Pending), payment("out", false, Phase::Recorded)]);
        assert!(said() != "Do not pay again" && center.get_forks_payments() == 2, "{width}");
        history(vec![payment("in", true, Phase::Recorded), payment("out", false, Phase::Broadcast)]);
        assert_eq!(said(), "Do not pay again", "{width}");
        // the cell opens that payment and nothing else, and closing it leads back here
        ElementHandle::find_by_accessible_label(&app, "Open the payment").next().ok_or("no way to the payment")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert!(!check.get_center_open() && app.get_op_detail() == 1, "{width}");
        app.set_op_detail(-1);
        crate::keys_tests::paint(&window);
        assert!(check.get_center_open() && center.get_page() == CenterPage::Overview, "{width}");
        for lang in ["ru", "de", "fr", "zh", "ko", "ja", "tr", "es", "en"] {
            crate::set_language(&app, lang);
            crate::keys_tests::draw(&window);
            for index in 0..2 {
                let tabs = i_slint_backend_testing::ElementQuery::from_root(&app).match_descendants().match_type_name("CenterTab").find_all();
                let tab = tabs.get(index).ok_or_else(|| format!("{lang} {width}: {} sections", tabs.len()))?;
                let (at, size) = (tab.absolute_position(), tab.size());
                assert!(at.x >= 0. && at.x + size.width <= width as f32 && at.y + size.height <= (if width < 680 { 1700. } else { 800. }) && size.width >= 44. && size.height >= 44., "{lang} {width}: section {index}");
            }
        }
        // closing starts anew; a service that asks for a permission opens the place where it is given
        center.invoke_go(CenterPage::Chain);
        check.set_center_open(false);
        crate::keys_tests::draw(&window);
        assert!(center.get_page() == CenterPage::Overview);
        app.global::<Marketplace>().set_center_service(2);
        check.set_center_open(true);
        crate::keys_tests::draw(&window);
        assert!(by_id("Dashboard::center-overview").is_some(), "{width}");
        // countries are told without any node or address; two letters nobody knows are counted apart
        crate::center::countries(&app, &serde_json::json!({"dated": "2026-12-02", "nodes": {"DE": 3, "CA": 1, "ZZ": 2}, "onion": 1, "local": 1, "unknown": 0}));
        center.invoke_go(CenterPage::Geography);
        crate::keys_tests::draw(&window);
        assert!(ElementHandle::find_by_accessible_label(&app, "Germany: 3").next().is_some(), "{width}");
        assert_eq!((center.get_places_onion(), center.get_places_other()), (1, 3));
        crate::center::countries(&app, &serde_json::Value::Null);
        assert!(!center.get_places_known());
        // the report is the text that is shown, and no word of a service gets into it
        app.global::<crate::ui::Glaux>().set_problem("secret.b32.i2p key=abc".into());
        facts.onion_failed = vec!["grin1secretaddress".into()];
        facts.chain.problem = "C:\\Users\\owner 192.0.2.7".into();
        if let Some(peers) = &mut facts.peer_discovery { peers.addresses = vec!["192.0.2.7:3414".into()]; }
        crate::center::observe(&app, &facts);
        crate::center::settle(&app);
        center.invoke_go(CenterPage::Report);
        crate::keys_tests::draw(&window);
        let report = center.get_report();
        assert!(report.contains("headers checked: 4 196 870") && report.contains("nodes at 4 196 999: 1") && report.contains("changes of branch: no data"), "{report}");
        for secret in ["secret", "key=", "grin1", "192.0.2.7", "Users", "#1"] { assert!(!report.contains(secret), "{secret}: {report}"); }
        center.invoke_go(CenterPage::Quality);
        crate::keys_tests::draw(&window);
        assert_eq!(slint::Model::row_count(&center.get_quality()), 6);
        // nothing of a session stays after it
        crate::center::forget(&app);
        assert!(center.get_checked_height().is_empty() && center.get_median().is_empty() && center.get_headline() == 10);
        app.hide()?;
    }
    Ok(())
}

/// The settings open as one page: it fits without scrolling, every row
/// leads somewhere, and a setting the owner has changed stays in sight.
#[test]
fn settings_open_as_one_page() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::settings_open_as_one_page");
    let window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    std::fs::write(&path, "lang=en\n")?;
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    app.set_live(true);
    app.global::<crate::ui::ReleaseNews>().set_available(true);
    app.set_page(1);
    app.show()?;
    let settings = app.global::<Settings>();
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let row = |name: &str| by_id(&format!("SettingsSheet::simple-{name}")).ok_or_else(|| format!("no row {name}"));
    let shows = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
    for (width, height) in [(360u32, 800u32), (1280, 800)] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(slint::PhysicalSize::new(width, height));
        crate::keys_tests::draw(&window);
        for language in ["en", "ru", "de", "fr", "zh", "ko", "ja", "tr", "es"] {
            crate::set_language(&app, language);
            app.set_sheet(16);
            crate::keys_tests::draw(&window);
            let (body, inner) = (by_id("Sheet::body-scroll").ok_or("body")?, by_id("Sheet::inner").ok_or("inner")?);
            assert!(inner.size().height <= body.size().height + 1., "{language}/{width}: {} does not fit in {}", inner.size().height, body.size().height);
            assert!(by_id("SettingsSheet::category-button").is_none(), "{language}/{width}: no sections");
            app.set_sheet(0);
            crate::keys_tests::draw(&window);
        }
        crate::set_language(&app, "en");
        // the pages behind the first one lead back to it
        app.set_sheet(16);
        for (name, inside) in [("theme", "SettingsSheet::tile"), ("updates", "ReleaseOption::release-check")] {
            crate::keys_tests::draw(&window);
            row(name)?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert!(by_id(inside).is_some(), "{width}: {name}");
            assert!(row("theme").is_err(), "{width}: {name}");
            if !crate::has_focus_item(&app) { app.invoke_hold_back_focus(); }
            let text: slint::SharedString = slint::platform::Key::Back.into();
            app.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
            app.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
            // the windows answer, the newest one is chosen, and it goes back
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_millis(30));
                slint::platform::update_timers_and_animations();
            }
            crate::keys_tests::draw(&window);
            assert_eq!(app.get_sheet(), 16, "{width}: {name} leads back to the settings");
            assert!(row("theme").is_ok(), "{width}: {name}");
        }
        for (name, sheet) in [("password", 7), ("copy", 28)] {
            row(name)?.invoke_accessible_default_action();
            assert_eq!(app.get_sheet(), sheet, "{width}: {name}");
            app.set_sheet(0);
            crate::keys_tests::draw(&window);
            app.set_sheet(16);
            crate::keys_tests::draw(&window);
        }
        assert!(!shows("Always send by hand"), "{width}");
        settings.set_by_hand(true);
        crate::keys_tests::draw(&window);
        assert!(shows("Always send by hand"), "{width}: a changed setting stays in sight");
        settings.set_by_hand(false);
        by_id("SettingsSheet::all-settings").ok_or("no way to all of them")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert!(by_id("SettingsSheet::category-button").is_some() && row("theme").is_err(), "{width}");
        app.set_sheet(0);
        crate::keys_tests::draw(&window);
        // a search opens the section it has found
        app.global::<Commands>().set_settings_pane(3);
        app.set_sheet(16);
        // tall enough for the whole section: what is scrolled away is not looked for
        window.set_size(slint::PhysicalSize::new(width, 2000));
        crate::keys_tests::draw(&window);
        assert!(shows("Always send by hand"), "{width}");
        assert!(by_id("SettingsSheet::category-button").is_some(), "{width}: the sections");
        app.set_sheet(0);
        crate::keys_tests::draw(&window);
    }
    app.hide()?;
    Ok(())
}

/// The time the check took stands in the header whole, in every language and
/// window: it was once cut off in Russian.
#[test]
fn the_time_of_the_check_is_never_cut_off() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_time_of_the_check_is_never_cut_off");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.set_wallet_name("A rather long wallet name".into());
    app.set_verified_good(true);
    app.show()?;
    let gauge = app.global::<crate::ui::Gauge>();
    gauge.set_timing(false);
    for language in ["en", "ru", "de", "fr", "es", "tr", "ja", "ko", "zh"] {
        crate::set_language(&app, language);
        for seconds in [7, 274, 3599, 43_199] {
            let clock = crate::live::span_words(seconds);
            gauge.set_clock(clock.as_str().into());
            let width_at = |width: u32| -> Result<f32, Box<dyn std::error::Error>> {
                window.set_size(slint::PhysicalSize::new(width, 860));
                crate::keys_tests::draw(&window);
                let text = ElementHandle::find_by_element_type_name(&app, "Text")
                    .find(|text| text.id().is_some_and(|id| id.ends_with("::status-text"))).ok_or("no state in the header")?;
                let words = text.accessible_label().unwrap_or_default();
                assert!(words.contains(&clock), "{language}/{width}: {words:?} does not tell {clock:?}");
                Ok(text.size().width)
            };
            for (whole, windows) in [(1900, vec![980, 1000, 1280]), (979, vec![780, 900])] {
                let needs = width_at(whole)?;
                for width in windows {
                    let has = width_at(width)?;
                    assert!(has + 0.5 >= needs, "{language}/{width}: {clock:?} has {has} of {needs}");
                }
            }
        }
    }
    app.hide()?;
    Ok(())
}

/// People who have published their contact are a tab of the board, beside the
/// listings, and its name fits in every language.
#[test]
fn the_board_has_no_second_list_of_people() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_board_has_no_second_list_of_people");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    market.set_board_phase("ready".into());
    let tab = |name: &str| ElementHandle::find_by_element_id(&app, &format!("BoardTabs::board-{name}")).next().ok_or_else(|| format!("no tab {name}"));
    for (width, phone) in [(360u32, true), (1280, false)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(slint::PhysicalSize::new(width, 860));
        for language in ["en", "ru", "de", "fr", "es", "tr", "ja", "ko", "zh"] {
            crate::set_language(&app, language);
            market.invoke_open_service(1);
            crate::keys_tests::draw(&window);
            let (feed, mine) = (tab("feed")?, tab("mine")?);
            assert_eq!((feed.accessible_checked(), mine.accessible_checked()), (Some(true), Some(false)), "{language}/{width}");
            assert!(mine.absolute_position().x >= feed.absolute_position().x + feed.size().width, "{language}/{width}");
            mine.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert_eq!(market.get_tab(), 2, "{language}/{width}");
            assert!(tab("people").is_err(), "people stand in one list, not on the board too");
            tab("feed")?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert_eq!(market.get_tab(), 1, "{language}/{width}");
        }
        market.set_modules_open(false);
        crate::keys_tests::draw(&window);
    }
    app.hide()?;
    Ok(())
}

/// The simple view keeps the right part folded; what waits stands with the
/// money then. The choice is kept, and the detailed view has no such handle.
#[test]
fn the_right_part_folds_and_what_waits_stays_in_sight() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_right_part_folds_and_what_waits_stays_in_sight");
    let window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    std::fs::write(&path, "lang=en\nview=simple\n")?;
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let settings = app.global::<Settings>();
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let handle = || by_id("Dashboard::side-handle").ok_or("no handle");
    for width in [780u32, 1000, 1280, 1920] {
        window.set_size(slint::PhysicalSize::new(width, 900));
        for waiting in [false, true] {
            app.set_waiting(crate::model(if waiting { vec![crate::ui::Waiting { who: "Anna".into(), what: "5 GRIN".into(), action: "Review".into(), second: "".into(), ..Default::default() }] } else { vec![] }));
            crate::keys_tests::draw(&window);
            let folded = handle()?;
            assert_eq!(folded.accessible_label().as_deref(), Some("Open the side panel"), "{width}");
            assert!(folded.absolute_position().x + folded.size().width <= width as f32, "{width}");
            let pane = by_id("Dashboard::people-scroll");
            assert!(pane.is_none_or(|pane| pane.size().width < 1.), "{width}: folded");
            let asked = by_id("DecisionRow::decision-who").filter(|who| who.size().height > 1. && who.accessible_label().as_deref() == Some("Anna"));
            assert_eq!(asked.is_some(), waiting, "{width}");
            let send = by_id("Dashboard::flow-send").ok_or("send")?.absolute_position().y;
            assert!(asked.is_none_or(|who| who.absolute_position().y > send), "{width}: a line of the feed");
            folded.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert!(settings.get_side_open() && std::fs::read_to_string(&path)?.lines().any(|line| line == "side=open"), "{width}: kept");
            for _ in 0..2 { crate::keys_tests::paint(&window); }
            assert!(by_id("BookHead::book-add").is_some(), "{width}: the people are open");
            handle()?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert!(!settings.get_side_open() && !std::fs::read_to_string(&path)?.contains("side="), "{width}: folded again");
        }
    }
    app.hide()?;
    Ok(())
}

#[test]
fn a_press_turns_the_price_from_usdt_to_btc() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::a_press_turns_the_price_from_usdt_to_btc");
    let window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    std::fs::write(&path, "lang=en\nview=simple\n")?;
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    window.set_size(slint::PhysicalSize::new(1280, 900));
    let market = app.global::<crate::ui::Marketplace>();
    let rate = || ElementHandle::find_by_element_id(&app, "Dashboard::flow-rate").next();
    let settle = || for _ in 0..30 {
        slint::platform::update_timers_and_animations();
        crate::keys_tests::draw(&window);
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    crate::keys_tests::draw(&window);
    assert!(rate().is_none(), "no price, no tile");
    market.set_price_line("0.0139 USDT".into());
    settle();
    let one = rate().ok_or("no price")?;
    assert_eq!(one.accessible_label().as_deref(), Some("1 GRIN ≈ 0.0139 USDT"));
    one.invoke_accessible_default_action();
    settle();
    assert!(!app.global::<Settings>().get_rate_btc(), "one market: nothing to turn to");
    market.set_price_btc("0.00000018 BTC".into());
    for (words, kept) in [("1 GRIN ≈ 0.00000018 BTC", true), ("1 GRIN ≈ 0.0139 USDT", false)] {
        rate().ok_or("no price")?.invoke_accessible_default_action();
        settle();
        let now = rate().ok_or("no price")?;
        assert_eq!(now.accessible_label().as_deref(), Some(words));
        assert!(now.absolute_position().x + now.size().width <= 1280., "{words}");
        assert_eq!(std::fs::read_to_string(&path)?.lines().any(|line| line == "rate=btc"), kept, "{words}");
    }
    app.hide()?;
    Ok(())
}

/// The coins are one press from the main page whether or not the check is done,
/// with a price beside them or none, and a missing one is looked for from there.
#[test]
fn the_coins_are_always_one_press_away() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_coins_are_always_one_press_away");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let market = app.global::<crate::ui::Marketplace>();
    for (width, id) in [(1280, "Dashboard::flow-coins"), (900, "Dashboard::flow-coins"), (390, "PhoneBalance::phone-coins"), (320, "PhoneBalance::phone-coins")] {
        window.set_size(slint::PhysicalSize::new(width, 900));
        for (settled, price) in [(false, ""), (true, ""), (true, "0.0139 USDT")] {
            app.set_verified_good(settled);
            market.set_price_line(price.into());
            crate::keys_tests::draw(&window);
            let link = by_id(id).ok_or_else(|| format!("no coins at {width}, settled {settled}"))?;
            let (at, size) = (link.absolute_position(), link.size());
            assert!(at.x >= 0. && at.x + size.width <= width as f32 && size.width > 60. && size.height >= 24., "{width}: {at:?} {size:?}");
            if let Some(more) = by_id("Dashboard::rate-more") { assert!(at.x >= more.absolute_position().x + more.size().width, "{width}"); }
            if let Some(card) = by_id("PhoneBalance::my-details") { assert!(at.x + size.width <= card.absolute_position().x, "{width}"); }
            link.invoke_accessible_default_action();
            assert_eq!(app.get_sheet(), 13, "{width}");
            crate::keys_tests::draw(&window);
            by_id("OutputsSheet::find-coins").ok_or("no search")?.invoke_accessible_default_action();
            assert_eq!(app.get_sheet(), 22, "{width}");
            app.set_sheet(0);
        }
    }
    app.hide()?;
    Ok(())
}

#[test]
fn the_worth_of_the_balance_and_the_calculator() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_worth_of_the_balance_and_the_calculator");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    let market = app.global::<crate::ui::Marketplace>();
    market.on_worth_words(|amount, rate, asset| fly_ui_rules::market::worth_words(&amount, &rate, &asset).into());
    // one input, two outputs and one kernel, by the weights of the network
    assert_eq!(fly_safe_display::parse_amount(&market.get_usual_fee()).ok(), Some((1 + 2 * 21 + 3) * 500_000));
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let words = |id: &str| by_id(id).and_then(|it| it.accessible_label()).map(|label| label.to_string());
    let draw = || crate::keys_tests::draw(&window);
    window.set_size(slint::PhysicalSize::new(1280, 900));
    draw();
    assert!(by_id("Dashboard::rate-more").is_none(), "no price: nothing to count with");
    market.set_price_line("0.0139 USDT".into());
    market.set_price_btc("0.00000018 BTC".into());
    market.set_last_usdt("0.0139".into());
    market.set_last_btc("0.00000018".into());
    crate::live::show_money(&app, Some((24_137_000_000, 0, 0, 0, false)));
    draw();
    by_id("Dashboard::rate-more").ok_or("no sign")?.invoke_accessible_default_action();
    draw();
    assert_eq!(words("RateCard::worth-usdt").as_deref(), Some("≈ 0.335 USDT"));
    assert_eq!(words("RateCard::worth-btc").as_deref(), Some("≈ 0.00000434 BTC"));
    assert_eq!(words("RateCard::worth-fee").as_deref(), Some("0.023 GRIN ≈ 0.000319 USDT"));
    assert_eq!(words("RateCard::worth-result").as_deref(), Some("0.0139 USDT"), "one GRIN at the price of the market");
    // the price follows the market until a person writes their own
    market.set_last_usdt("0.02".into());
    draw();
    assert_eq!(words("RateCard::worth-result").as_deref(), Some("0.02 USDT"));
    // the amount is chosen when the card opens: what is typed takes its place
    for key in ["2", "5", "0"] { app.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() }); }
    draw();
    assert_eq!(words("RateCard::worth-result").as_deref(), Some("5 USDT"), "250 at 0.02");
    // the sign stands after the words of the price, on both sides of it
    for btc in [false, true] {
        app.global::<Settings>().set_rate_btc(btc);
        for _ in 0..30 { slint::platform::update_timers_and_animations(); draw(); std::thread::sleep(std::time::Duration::from_millis(20)); }
        let (text, sign) = (by_id("Dashboard::rate-text").ok_or("no words")?, by_id("Dashboard::rate-more").ok_or("no sign")?);
        assert!(text.size().width > 120. && text.absolute_position().x + text.size().width <= sign.absolute_position().x, "{btc}: the sign is over the price");
    }
    app.global::<Settings>().set_rate_btc(false);
    // a concealed balance is not told by its worth
    app.global::<crate::ui::Money>().set_concealed(true);
    draw();
    for id in ["RateCard::worth-usdt", "RateCard::worth-btc"] { assert!(words(id).is_some_and(|it| it.contains("••••••") && !it.contains("0.")), "{id}"); }
    app.global::<crate::ui::Money>().set_concealed(false);
    crate::live::show_money(&app, None);
    draw();
    assert_eq!(words("RateCard::worth-usdt").as_deref(), Some("—"), "an unknown balance is not zero");
    // every language and width: the card is inside the window and its rows inside the card
    crate::live::show_money(&app, Some((99_999_999_123_456_789, 0, 0, 0, false)));
    for code in ["", "ru", "de", "fr", "es", "tr", "zh", "ja", "ko"] {
        slint::select_bundled_translation(code)?;
        for (width, height) in [(780, 620), (1280, 860)] {
            window.set_size(slint::PhysicalSize::new(width, height));
            draw();
            let card = by_id("Dashboard::worth-card").ok_or("no card")?;
            let (left, top) = (card.absolute_position().x, card.absolute_position().y);
            let (right, bottom) = (left + card.size().width, top + card.size().height);
            assert!(left >= 0. && right <= width as f32 && bottom <= height as f32, "{code} {width}: {left} {right} {bottom}");
            for id in ["RateCard::worth-usdt", "RateCard::worth-btc", "RateCard::worth-fee", "RateCard::worth-result"] {
                let row = by_id(id).ok_or(id.to_owned())?;
                assert!(row.absolute_position().x >= left && row.absolute_position().x + row.size().width <= right, "{code} {width} {id}");
            }
        }
    }
    slint::select_bundled_translation("")?;
    app.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
    draw();
    assert!(!market.get_worth_open() && by_id("Dashboard::worth-card").is_none(), "Escape closes it");
    app.hide()?;
    Ok(())
}

#[test]
fn the_exchange_counts_what_an_amount_takes_from_the_book() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_exchange_counts_what_an_amount_takes_from_the_book");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let market = app.global::<crate::ui::Marketplace>();
    market.on_worth_words(|amount, rate, asset| fly_ui_rules::market::worth_words(&amount, &rate, &asset).into());
    let depth = Rc::new(Cell::new(400));
    let book = depth.clone();
    market.on_book_sweep(move |_, asset, buy, amount, money, own, price, _| {
        if own { return fly_ui_rules::market::at_price(&asset, buy, &amount, money, &price).map(crate::live::sweep_shown).unwrap_or_default(); }
        let level = serde_json::json!([{"price": if buy { "0.00000020" } else { "0.00000010" }, "qty": book.get().to_string()}]);
        let count = if money { fly_ui_rules::market::sweep_money } else { fly_ui_rules::market::sweep };
        count(&serde_json::json!({"asks": level, "bids": level}), &asset, buy, &amount).map(crate::live::sweep_shown).unwrap_or_default()
    });
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    let quote = |asset: &str, last: &str| crate::ui::ExchangeQuote { market: format!("GRIN-{asset}").into(), asset: asset.into(), last: last.into(), ..Default::default() };
    market.set_quotes(crate::model(vec![quote("BTC", "0.00000015"), quote("USDT", "0.0139")]));
    market.set_chosen(quote("BTC", "0.00000015"));
    market.set_book_known(true);
    market.set_exchange_open(true);
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let said = |id: &str| -> Option<String> {
        by_id(id)?.query_descendants().match_type_name("MarketText").find_all().last()?.accessible_label().map(|it| it.to_string())
    };
    // what stands in one of the calculator's fields
    let typed = |id: &str| -> Option<String> {
        by_id(&format!("ExchangeCalculator::{id}"))?.query_descendants().find_all().into_iter()
            .find_map(|it| it.accessible_value()).map(|it| it.to_string())
    };
    for (width, height) in [(360, 2400), (1280, 1600)] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(slint::PhysicalSize::new(width, height));
        for code in ["", "ru", "de", "fr", "es", "tr", "zh", "ja", "ko"] {
            slint::select_bundled_translation(code)?;
            crate::keys_tests::draw(&window);
            let card = by_id("ExchangeSheet::exchange-calculator").ok_or("no calculator")?;
            for id in ["calc-amount", "calc-book", "calc-own", "calc-buy", "calc-sell", "calc-money", "calc-average", "calc-last"] {
                let it = by_id(&format!("ExchangeCalculator::{id}")).ok_or(id)?;
                assert!(it.absolute_position().x >= card.absolute_position().x
                    && it.absolute_position().x + it.size().width <= card.absolute_position().x + card.size().width, "{code} {width} {id}");
            }
        }
        slint::select_bundled_translation("")?;
        crate::keys_tests::draw(&window);
        assert_eq!(typed("calc-money").as_deref(), Some("0.00002000"), "100 from the asks");
        by_id("ExchangeCalculator::calc-sell").ok_or("no side")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert_eq!(typed("calc-money").as_deref(), Some("0.00001000"), "100 to the bids");
        by_id("ExchangeCalculator::calc-buy").ok_or("no side")?.invoke_accessible_default_action();
        // a new reading of the book is counted at once
        depth.set(50);
        market.set_book_turn(market.get_book_turn() + 1);
        crate::keys_tests::draw(&window);
        assert!(by_id("ExchangeCalculator::calc-thin").is_some(), "the book is too thin and it is said");
        assert_eq!(said("ExchangeCalculator::calc-total").as_deref(), Some("0.00001000 BTC"));
        depth.set(400);
        market.set_book_turn(market.get_book_turn() + 1);
        // another pair, another price
        market.set_chosen(quote("USDT", "0.0139"));
        by_id("ExchangeCalculator::calc-own").ok_or("no own price")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert_eq!((typed("calc-price").as_deref(), typed("calc-money").as_deref()), (Some("0.0139"), Some("1.3900")), "100 at the last price");
        assert!(by_id("ExchangeCalculator::calc-average").is_none(), "one price has no average");
        market.set_chosen(quote("BTC", "0.00000015"));
        crate::keys_tests::draw(&window);
        assert_eq!(typed("calc-money").as_deref(), Some("0.00001500"));
        by_id("ExchangeCalculator::calc-book").ok_or("no book")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        assert!(by_id("ExchangeCalculator::calc-thin").is_none());
        assert_eq!(typed("calc-money").as_deref(), Some("0.00002000"));
    }
    app.hide()?;
    Ok(())
}

/// A press on an order of the book takes the other side of it, with its price
/// and quantity, and sends nothing.
#[test]
fn a_row_of_the_book_fills_the_order() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::a_row_of_the_book_fills_the_order");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let market = app.global::<crate::ui::Marketplace>();
    let seen = Rc::new(std::cell::RefCell::new((String::new(), String::new())));
    let form = seen.clone();
    market.on_order_total(move |price, quantity, _| { form.replace((price.into(), quantity.into())); "1".into() });
    let sent = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let asked = sent.clone();
    market.on_exchange_action(move |a, b, c, d| asked.borrow_mut().push(format!("{a} {b} {c} {d}")));
    let level = |price: &str, qty: &str| crate::ui::BookLevel { price: "shown".into(), qty: "cut".into(), order_price: price.into(), order_qty: qty.into(), sum: "1".into(), share: 500 };
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    market.set_chosen(crate::ui::ExchangeQuote { market: "GRIN-USDT".into(), asset: "USDT".into(), last: "0.0499".into(), ..Default::default() });
    market.set_book_known(true);
    market.set_book_asks(crate::model(vec![level("0.95", "480"), level("0.0499", "14.814046")]));
    market.set_book_bids(crate::model(vec![level("0.0113", "8.849557")]));
    market.on_book_sweep(|_, asset, buy, amount, money, own, price, _| {
        if own { return fly_ui_rules::market::at_price(&asset, buy, &amount, money, &price).map(crate::live::sweep_shown).unwrap_or_default(); }
        let book = serde_json::json!({"asks": [{"price": "0.0499", "qty": "14.814046"}, {"price": "0.95", "qty": "480"}], "bids": [{"price": "0.0113", "qty": "8.849557"}]});
        let count = if money { fly_ui_rules::market::sweep_money } else { fly_ui_rules::market::sweep };
        count(&book, &asset, buy, &amount).map(crate::live::sweep_shown).unwrap_or_default()
    });
    market.set_signed_in(true);
    market.set_can_trade(true);
    market.set_exchange_open(true);
    window.set_size(slint::PhysicalSize::new(1280, 1600));
    let press = |id: &str, nth: usize| -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::draw(&window);
        ElementHandle::find_by_element_id(&app, id).nth(nth).ok_or("no row")?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        Ok(())
    };
    let filled = |price: &str, qty: &str| assert_eq!(*seen.borrow(), (price.to_owned(), qty.to_owned()));
    press("BookView::ask-row", 1)?;
    filled("0.0499", "14.814046");
    press("BookView::bid-row", 0)?;
    filled("0.0113", "8.849557");
    let marks = || ElementHandle::find_by_element_id(&app, "BookRow::taken-mark").count();
    assert_eq!(marks(), 0, "nothing is marked before the calculator is used");
    press("ExchangeCalculator::calc-buy", 0)?;
    // the calculator: the money that is typed is turned into GRIN, marked and put into the form
    let money = ElementHandle::find_by_element_id(&app, "ExchangeCalculator::calc-money").next().ok_or("no money field")?;
    let at = money.absolute_position();
    let position = slint::LogicalPosition::new(at.x + 30., at.y + money.size().height / 2.);
    let button = slint::platform::PointerEventButton::Left;
    app.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
    app.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    app.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::End.into() });
    for _ in 0..12 { app.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Backspace.into() }); }
    for key in ["1", "0"] { app.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() }); }
    crate::keys_tests::draw(&window);
    assert_eq!(marks(), 2, "both asks are taken from, and no bid");
    for id in ["calc-steep", "calc-needs"] {
        assert!(ElementHandle::find_by_element_id(&app, &format!("ExchangeCalculator::{id}")).next().is_some(), "{id}: 10 USDT do not pay for this order");
    }
    if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
        for (language, width, height) in [("ru", 1280, 1200), ("en", 1280, 1200)] {
            window.set_size(slint::PhysicalSize::new(width, height));
            crate::set_language(&app, language);
            crate::snapshot::draw(&window, &std::path::Path::new(&dir).join(format!("exchange-calculator-{language}-{width}.bmp")))?;
        }
        window.set_size(slint::PhysicalSize::new(1280, 1600));
        crate::set_language(&app, "en");
    }
    assert!(sent.borrow().is_empty(), "a row of the book only fills the form");
    // one press from the count to the order's review
    press("ExchangeCalculator::calc-order", 0)?;
    assert_eq!(*sent.borrow(), ["order_prepare GRIN-USDT:buy 0.95 24.562234531"]);
    // 14.814046 at 0.0499 cost 0.7392208954; the other 9.2607791046 buy at 0.95
    filled("0.95", "24.562234531");
    press("ExchangeCalculator::calc-sell", 0)?;
    assert_eq!(marks(), 1, "the bid, and no ask");
    // back to an ask: the form is again the one that buys
    press("BookView::ask-row", 0)?;
    filled("0.95", "480");
    assert_eq!(marks(), 2, "the calculator took the same side");
    // a phone shows the book and the order in turn: what was typed is still there
    app.global::<crate::ui::Device>().set_phone(true);
    window.set_size(slint::PhysicalSize::new(360, 1600));
    crate::keys_tests::draw(&window);
    assert!(ElementHandle::find_by_element_id(&app, "ExchangeSheet::exchange-calculator").next().is_none());
    press("ExchangeSheet::book-part", 0)?;
    let amount = ElementHandle::find_by_element_id(&app, "ExchangeCalculator::calc-amount").next().ok_or("no amount")?
        .query_descendants().find_all().into_iter().find_map(|it| it.accessible_value());
    assert_eq!(amount.as_deref(), Some("24.562234531"));
    assert_eq!(marks(), 2);
    if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
        for language in ["ru", "de"] {
            crate::set_language(&app, language);
            crate::snapshot::draw(&window, &std::path::Path::new(&dir).join(format!("exchange-calculator-{language}-360.bmp")))?;
        }
        crate::set_language(&app, "en");
    }
    // an exchange that takes no orders is asked nothing
    app.global::<crate::ui::Device>().set_phone(false);
    window.set_size(slint::PhysicalSize::new(1280, 1600));
    market.set_can_trade(false);
    press("ExchangeCalculator::calc-order", 0)?;
    assert_eq!(sent.borrow().len(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn the_size_of_the_window_outlives_a_restart() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_size_of_the_window_outlives_a_restart");
    crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    std::fs::write(&path, "lang=en\nview=simple\n")?;
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    let settings = app.global::<Settings>();
    assert_eq!(settings.get_window_size(), "", "the first start");
    settings.set_window_size("1000x900".into());
    assert!(settings.invoke_save());
    let again = App::new()?;
    crate::wire_settings(&again, Some(path.clone()));
    assert_eq!(again.global::<Settings>().get_window_size(), "1000x900");
    // a damaged line gives the first size again and is not kept
    std::fs::write(&path, "lang=en\nview=simple\nwindow=1x9999999\n")?;
    let odd = App::new()?;
    crate::wire_settings(&odd, Some(path.clone()));
    assert_eq!(odd.global::<Settings>().get_window_size(), "");
    Ok(())
}

#[test]
fn delete_beside_a_file_leads_to_the_whole_wallet_and_its_password() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::delete_beside_a_file_leads_to_the_whole_wallet_and_its_password");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    app.on_delete_wallet(move |_| count.set(count.get() + 1));
    app.set_live(true);
    app.set_files_path("C:/wallet".into());
    app.set_storage_check_rows(crate::model(vec![crate::ui::StorageAccessRow { path: "C:/wallet/vault".into(), caption: "Encrypted wallet file".into() }]));
    app.show()?;
    let lines = || ElementHandle::find_by_element_id(&app, "PathLine::delete-place").collect::<Vec<_>>();
    let settle = || for _ in 0..4 { slint::platform::update_timers_and_animations(); crate::keys_tests::draw(&window); };
    for width in [360u32, 1280] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(slint::PhysicalSize::new(width, 900));
        app.set_page(0);
        app.set_storage_check_open(true);
        settle();
        assert!(lines().is_empty(), "{width}: a locked wallet is not deleted from here");
        app.set_page(1);
        settle();
        app.set_storage_check_open(true);
        settle();
        assert_eq!(lines().len(), 2, "{width}");
        for line in lines() { assert!(line.absolute_position().x + line.size().width <= width as f32, "{width}"); }
        lines().remove(0).invoke_accessible_default_action();
        settle();
        assert_eq!((app.get_sheet(), app.get_storage_check_open(), asked.get()), (7, false, 0), "{width}: nothing is deleted by the press");
        let last = ElementHandle::find_by_element_id(&app, "SecuritySheet::delete-button").next().ok_or("the deletion is not open")?;
        assert_eq!(last.accessible_enabled(), Some(false), "{width}: the words and the password first");
        last.invoke_accessible_default_action();
        assert_eq!(asked.get(), 0, "{width}");
        app.set_sheet(0);
        settle();
        // opened in the usual way, the window starts with its first section again
        app.set_sheet(7);
        settle();
        assert!(ElementHandle::find_by_element_id(&app, "SecuritySheet::delete-button").next().is_none(), "{width}");
        app.set_sheet(0);
        settle();
    }
    app.hide()?;
    Ok(())
}

#[test]
fn the_scene_beside_the_amount_moves_nothing_and_ends() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_scene_beside_the_amount_moves_nothing_and_ends");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.set_balance("0.00".into());
    app.show()?;
    let (money, scene) = (app.global::<crate::ui::Money>(), app.global::<crate::ui::Scene>());
    let run = |steps: u32| for _ in 0..steps {
        slint::platform::update_timers_and_animations();
        crate::keys_tests::draw(&window);
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    for width in [360u32, 890, 1280] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(slint::PhysicalSize::new(width, 960));
        let id = if width == 360 { "BalanceAmount::balance-scene" } else { "Dashboard::flow-scene" };
        let wide = || ElementHandle::find_by_element_id(&app, id).next().map_or(0., |it| it.size().width);
        let send = || ElementHandle::find_by_accessible_label(&app, "Send").next().map(|it| it.absolute_position().y);
        run(2);
        let (idle, place) = (wide(), send());
        assert!((1. ..40.).contains(&idle), "{width}: the bear only leans beside a calm balance: {idle}");
        // a press makes it scratch its head and nothing else
        let bear = ElementHandle::find_by_element_id(&app, "SyncScene::idle-bear").next().ok_or("no bear")?;
        let (at, size) = (bear.absolute_position(), bear.size());
        let position = slint::LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
        let (sheet, page) = (app.get_sheet(), app.get_page());
        for event in [slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left },
            slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left }] { app.window().dispatch_event(event); }
        run(2);
        let mut presses = scene.get_tickles();
        scene.set_tickles(0);
        assert_eq!((app.get_sheet(), app.get_page(), wide(), send()), (sheet, page, idle, place), "{width}");
        assert_eq!(std::mem::take(&mut presses), 1, "{width}");
        money.set_looking(true);
        run(4);
        assert!(wide() > 100., "{width}: the bear");
        assert_eq!(send(), place, "{width}: the buttons stay where they were");
        let scene_end = ElementHandle::find_by_element_id(&app, id).next().map(|it| it.absolute_position().x + it.size().width);
        assert!(scene_end.is_some_and(|end| end <= width as f32), "{width}");
        // a long amount leaves no room: the scene goes to the line above, the amount stays whole
        app.set_balance("123 456 789.123456789".into());
        run(2);
        if width != 1280 {
            assert!(wide() < 40., "{width}: nothing is pushed");
            let over = ElementHandle::find_by_element_id(&app, "SyncScene::picture").next().ok_or("no scene")?.absolute_position();
            let amount = ElementHandle::find_by_element_id(&app, id).next().ok_or("no place")?.absolute_position();
            assert!(over.x >= 0. && over.y >= 0. && over.y + 36. <= amount.y + 2., "{width}: {over:?} {amount:?}");
        }
        app.set_balance("0.00".into());
        // given up, not finished: nobody is glad
        money.set_looking(false);
        run(3);
        assert_eq!(wide(), idle, "{width}: a check that was given up");
        money.set_looking(true);
        run(3);
        money.set_looking(false);
        scene.set_found_turn(scene.get_found_turn() + 1);
        run(3);
        assert!(wide() > 100., "{width}: the last file is taken");
        run(60);
        assert_eq!(wide(), idle, "{width}: the last file is taken and the scene is over");
        scene.set_block_turn(scene.get_block_turn() + 1);
        run(4);
        assert!(wide() > 100., "{width}: a block falls");
        run(70);
        assert_eq!(wide(), idle, "{width}: and has found its place");
        for stage in 1..=6 {
            scene.set_stage(stage);
            money.set_looking(true);
            run(3);
            assert!(wide() > 100., "{width}: stage {stage}");
            assert_eq!(send(), place, "{width}: stage {stage} moves nothing");
            app.global::<Settings>().set_animations(false);
            run(2);
            assert_eq!(wide(), 0., "{width}: switched off at once");
            money.set_looking(false);
            scene.set_block_turn(scene.get_block_turn() + 1);
            scene.set_plane_turn(scene.get_plane_turn() + 1);
            run(2);
            assert_eq!(wide(), 0., "{width}: nothing starts while it is off");
            app.global::<Settings>().set_animations(true);
            run(2);
        }
        scene.set_plane_turn(scene.get_plane_turn() + 1);
        run(3);
        assert!(wide() > 100., "{width}: the plane");
        run(70);
        assert_eq!(wide(), idle, "{width}: has flown off");
        assert_eq!(send(), place, "{width}");
    }
    app.hide()?;
    Ok(())
}

#[test]
fn the_bear_is_seen_in_a_window_of_any_size() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_bear_is_seen_in_a_window_of_any_size");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.show()?;
    let (money, scene) = (app.global::<crate::ui::Money>(), app.global::<crate::ui::Scene>());
    let find = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let run = || for _ in 0..2 {
        slint::platform::update_timers_and_animations();
        crate::keys_tests::draw(&window);
    };
    let mut missing = Vec::new();
    for width in (320u32..=1400).step_by(60) {
        app.set_page(1);
        app.global::<crate::ui::Device>().set_phone(width < 500);
        window.set_size(slint::PhysicalSize::new(width, 800));
        for (amount, parts) in [("0.00", false), ("1 234.56", true), ("12 345.123456789", false), ("123 456 789.123456789", true)] {
            app.set_balance(amount.into());
            money.set_known(true);
            money.set_has_reserved(parts);
            scene.set_frozen_act(0);
            run();
            let inside = |id: &str, wide: Option<f32>| find(id).is_some_and(|it| {
                let (at, size) = (it.absolute_position(), it.size());
                at.x >= 0. && at.y >= 0. && at.x + wide.unwrap_or(size.width) <= width as f32
            });
            if !inside("SyncScene::idle-bear", None) { missing.push(format!("{width} {amount}: the bear")); }
            scene.set_frozen_act(1);
            run();
            // half of its size is the least a scene is drawn at
            if !inside("SyncScene::picture", Some(56.)) { missing.push(format!("{width} {amount}: the scene")); }
        }
        scene.set_frozen_act(0);
        app.set_page(0);
        app.set_has_profile(false);
        for height in [420u32, 600, 800] {
            window.set_size(slint::PhysicalSize::new(width, height));
            run();
            if !find("Login::login-bear").is_some_and(|it| it.absolute_position().y >= 0.) { missing.push(format!("{width}x{height}: the start")); }
        }
        app.set_has_profile(true);
    }
    app.hide()?;
    assert!(missing.is_empty(), "{}", missing.join("\n"));
    Ok(())
}

#[test]
fn the_bear_on_the_name_covers_no_button_and_can_be_sent_away() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_bear_on_the_name_covers_no_button_and_can_be_sent_away");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    crate::set_language(&app, "en");
    app.set_page(0);
    app.set_has_profile(false);
    app.show()?;
    let run = |steps: u32| for _ in 0..steps {
        slint::platform::update_timers_and_animations();
        crate::keys_tests::draw(&window);
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    let bear = || ElementHandle::find_by_element_id(&app, "Login::login-bear").next();
    for (width, height) in [(360u32, 640u32), (360, 800), (890, 960), (1280, 960)] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(slint::PhysicalSize::new(width, height));
        run(2);
        let create = || ElementHandle::find_by_accessible_label(&app, "Create a wallet").next().map(|it| it.absolute_position());
        let place = create().ok_or("no way to create a wallet")?;
        let it = bear().ok_or("no bear")?;
        let (at, size) = (it.absolute_position(), it.size());
        assert!(at.x >= 0. && at.y >= 0. && at.x + size.width <= width as f32, "{width}x{height}: {at:?}");
        assert!(at.y + size.height < place.y, "{width}x{height}: over the button");
        let position = slint::LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
        let before = app.global::<crate::ui::Scene>().get_tickles();
        for event in [slint::platform::WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left },
            slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left }] { app.window().dispatch_event(event); }
        run(2);
        assert_eq!((app.global::<crate::ui::Scene>().get_tickles(), app.get_page()), (before + 1, 0), "{width}x{height}");
        app.global::<Settings>().set_animations(false);
        run(2);
        assert!(bear().is_none() && create().is_some_and(|now| now == place), "{width}x{height}: gone, and nothing has moved");
        app.global::<Settings>().set_animations(true);
    }
    app.hide()?;
    Ok(())
}

#[test]
fn both_pairs_are_seen_whole_on_a_phone() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::both_pairs_are_seen_whole_on_a_phone");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.global::<crate::ui::Device>().set_phone(true);
    app.show()?;
    window.set_size(slint::PhysicalSize::new(360, 800));
    let market = app.global::<crate::ui::Marketplace>();
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    market.set_signed_in(true);
    let quote = |asset: &str| crate::ui::ExchangeQuote { market: format!("GRIN-{asset}").into(), asset: asset.into(), ..Default::default() };
    market.set_quotes(crate::model(vec![quote("BTC"), quote("USDT")]));
    market.set_exchange_open(true);
    for code in ["", "ru", "de", "fr", "es", "tr", "zh", "ja", "ko"] {
        slint::select_bundled_translation(code)?;
        for (phase, ready, route) in [("ready", true, "direct"), ("ready", true, "tor"), ("starting", false, "tor"), ("unavailable", false, "tor")] {
            market.set_exchange_phase(phase.into());
            market.set_exchange_ready(ready);
            market.set_exchange_route(route.into());
            crate::keys_tests::draw(&window);
            let what = format!("{code} {phase} {route}");
            let edge = |it: &ElementHandle| (it.absolute_position().x, it.absolute_position().x + it.size().width);
            let chips: Vec<_> = ElementHandle::find_by_element_type_name(&app, "FilterChip")
                .filter(|chip| chip.accessible_label().is_some_and(|label| label.starts_with("GRIN / "))).collect();
            assert_eq!(chips.len(), 2, "{what}");
            let refresh = ElementHandle::find_by_element_type_name(&app, "IconBtn")
                .filter(|it| (it.absolute_position().y - chips[0].absolute_position().y).abs() < 12.)
                .map(|it| edge(&it).0).fold(f32::MAX, f32::min);
            assert!(chips.iter().all(|chip| edge(chip).1 <= refresh), "{what}: a pair is cut");
            let account = ElementHandle::find_by_element_id(&app, "ExchangeSheet::narrow-account").next().ok_or("no account button")?;
            assert!(account.absolute_position().y > chips[0].absolute_position().y + chips[0].size().height, "{what}: the second row");
            assert!(edge(&account).1 <= 360. && account.size().width >= 44., "{what}: {:?}", edge(&account));
        }
    }
    slint::select_bundled_translation("")?;
    app.hide()?;
    Ok(())
}

#[test]
fn the_exchange_wears_the_mark_of_orkoswap() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_exchange_wears_the_mark_of_orkoswap");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let market = app.global::<crate::ui::Marketplace>();
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    for width in [360u32, 1280] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(slint::PhysicalSize::new(width, 800));
        for (whole, id, side) in [(true, "SheetHeader::title-mark", if width == 360 { 28. } else { 32. }), (false, "ExchangePanel::exchange-mark", 28.)] {
            market.set_exchange_open(whole);
            market.set_modules_view(2);
            market.set_modules_open(!whole);
            crate::keys_tests::draw(&window);
            let mark = ElementHandle::find_by_element_id(&app, id).find(|mark| mark.size().width > 1.).ok_or(id)?;
            assert_eq!((mark.size().width, mark.size().height), (side, side), "{width}: {id}");
            let end = mark.absolute_position().x + side;
            assert!(mark.absolute_position().x >= 0. && end <= width as f32, "{width}: {id}");
        }
        market.set_modules_open(false);
        // the title of another window has no mark
        app.set_sheet(1);
        crate::keys_tests::draw(&window);
        assert!(ElementHandle::find_by_element_id(&app, "SheetHeader::title-mark").next().is_none(), "{width}: another window");
        app.set_sheet(0);
    }
    app.hide()?;
    Ok(())
}

/// A picture that is drawn cannot be the icon of a window later: Slint keeps
/// it only on the graphics card. The icons have files of their own.
#[test]
fn icons_of_windows_are_never_drawn() -> Result<(), Box<dyn std::error::Error>> {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut windows = 0;
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_none_or(|kind| kind != "slint") { continue; }
        for line in std::fs::read_to_string(&path)?.lines().filter(|line| !line.trim_start().starts_with("//")) {
            let icon = line.trim_start().starts_with("icon: ") && (line.contains("@image-url") || line.contains("BearMark."));
            windows += usize::from(icon);
            assert!(!icon || line.contains("/window") || line.contains("BearMark.window"), "{}: {line}", path.display());
            assert!(!line.contains("images/window") || icon || line.contains("out property <image> window:"), "{}: {line}", path.display());
        }
    }
    assert_eq!(windows, 4, "every window has its icon");
    Ok(())
}

/// A name typed in "People", one press, and nothing to write by hand.
#[test]
fn a_person_is_found_by_name_and_added_with_one_press() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::a_person_is_found_by_name_and_added_with_one_press");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    crate::people_filter::wire(&app);
    app.global::<Settings>().set_rail_open(false);
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    let people = app.global::<crate::ui::People>();
    let person = |id: &str, name: &str, state: &str| crate::ui::PersonFound { id: id.into(), name: name.into(), words: "hello".into(), note: "".into(), state: state.into() };
    people.set_found(crate::model(vec![person("1", "Boris", ""), person("2", "Vera", "asked")]));
    let pressed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = pressed.clone();
    people.on_add(move |id| seen.borrow_mut().push(id.to_string()));
    let there = |name: &str| ElementHandle::find_by_accessible_label(&app, name).next().is_some();
    for width in [360u32, 1280] {
        window.set_size(slint::PhysicalSize::new(width, 900));
        people.set_open(true);
        crate::keys_tests::draw(&window);
        assert!(there("Boris") && there("Vera"), "{width}");
        crate::package01_tests::button(&app, "Add: Boris")?.invoke_accessible_default_action();
        assert!(!there("Add: Vera"), "{width}: a person is not asked twice");
        people.set_open(false);
        crate::keys_tests::draw(&window);
    }
    assert_eq!(*pressed.borrow(), ["1", "1"]);
    let query = |name: &str| people.get_found().iter().filter(|p| people.invoke_matches(p.clone(), name.into())).count();
    assert_eq!((query(""), query(" bor"), query("VERA"), query("nobody")), (2, 1, 1, 0));
    // being found is one switch in the window that adds a person
    let meet = app.global::<crate::ui::Meet>();
    let word = std::rc::Rc::new(std::cell::Cell::new(None));
    let heard = word.clone();
    meet.on_find_me(move |on| heard.set(Some(on)));
    meet.invoke_show();
    crate::keys_tests::draw(&window);
    let switch = |app: &App| ElementHandle::find_by_accessible_label(app, "People can find me by name").next();
    switch(&app).ok_or("no switch")?.invoke_accessible_default_action();
    assert_eq!(word.get(), Some(true));
    meet.set_findable("on".into());
    crate::keys_tests::draw(&window);
    let on = switch(&app).ok_or("no switch")?;
    assert_eq!(on.accessible_checked(), Some(true));
    on.invoke_accessible_default_action();
    assert_eq!(word.get(), Some(false));
    Ok(())
}

/// Every sign of the main page has one place, and "Find" makes the line come and go.
#[test]
fn commands_are_words_and_the_search_opens_by_a_press() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::commands_are_words_and_the_search_opens_by_a_press");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let commands = app.global::<crate::ui::Commands>();
    let taken = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = taken.clone();
    commands.on_pasted(move |_| count.set(count.get() + 1));
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let line = |width: u32| by_id(if width < 760 { "Dashboard::phone-command" } else { "Dashboard::flow-command" }).map_or(0., |line| line.size().height);
    let mut pasted = 0;
    for (width, detailed) in [(360u32, false), (360, true), (900, false), (900, true), (1280, true)] {
        window.set_size(slint::PhysicalSize::new(width, 900));
        app.global::<Settings>().set_rail_open(detailed);
        crate::keys_tests::draw(&window);
        // a computer has the line in sight with the paste in it, a phone opens it by "Find"
        let wide = width >= 760;
        assert_eq!(line(width) >= 40., wide, "{width}");
        let names: &[&str] = if wide { &["CommandLine::line-paste", "Dashboard::flow-send", "Dashboard::flow-receive"] }
            else { &["CommandRow::command-paste", "CommandRow::command-find"] };
        for name in names {
            let at = by_id(name).ok_or(*name)?;
            assert!(at.absolute_position().x >= 0. && at.absolute_position().x + at.size().width <= width as f32, "{name} {width}");
        }
        by_id(names[0]).ok_or("paste")?.invoke_accessible_default_action();
        pasted += 1;
        assert_eq!(taken.get(), pasted, "{width}");
        if wide {
            let field = by_id("Dashboard::flow-command").ok_or("line")?;
            assert!(field.size().width <= 421. && field.size().width >= 200., "{width}: {}", field.size().width);
        } else {
            by_id("CommandRow::command-find").ok_or("find")?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert!(commands.get_open() && line(width) >= 40., "{width}");
            by_id("CommandRow::command-find").ok_or("find")?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            assert!(!commands.get_open() && line(width) < 1., "{width}");
        }
        if width >= 760 {
            by_id("FlowRail::rail-more").ok_or("more")?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            for name in ["Network center", "Problems", "Hide personal data", "Help"] { crate::package01_tests::button(&app, name)?; }
            crate::package01_tests::button(&app, "Close")?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
        }
    }
    Ok(())
}

/// On a computer the people and a conversation stand beside the money: the
/// main page is never left for them, at any width of the window.
#[test]
fn people_and_a_conversation_stand_beside_the_money() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::people_and_a_conversation_stand_beside_the_money");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::people_filter::wire(&app);
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    app.set_contacts(crate::model(vec![crate::ui::Contact { name: "Anna".into(), initial: "A".into(), ..Default::default() }]));
    app.global::<crate::ui::ContactRoutes>().set_rows(crate::model(vec![crate::ui::ContactEndpoint {
        key: "anna".into(), nostr: true, available: true, peer: -1, ..Default::default()
    }]));
    let weak = app.as_weak();
    app.on_open_chat(move |i| if let Some(app) = weak.upgrade() {
        app.set_chat_index(i);
        app.set_chat_name("Anna".into());
        app.set_chat_key("anna".into());
        app.set_chat_can_write(true);
    });
    let weak = app.as_weak();
    app.on_chat_closed(move || if let Some(app) = weak.upgrade() {
        app.set_chat_index(-1);
        app.set_chat_key("".into());
    });
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).find(|e| e.size().width > 1. && e.size().height > 1.);
    app.global::<Commands>().set_can_picture(true);
    let people = app.global::<crate::ui::People>();
    for width in [780u32, 1000, 1280, 1920] {
        window.set_size(slint::PhysicalSize::new(width, 900));
        crate::keys_tests::paint(&window);
        assert!(!people.get_open() && !app.global::<Settings>().get_side_open(), "{width}");
        by_id("FlowRail::rail-people").ok_or("no way to the people")?.invoke_accessible_default_action();
        for _ in 0..3 { crate::keys_tests::paint(&window); }
        assert!(people.get_open() && app.global::<Settings>().get_side_open(), "{width}: kept");
        let feed = by_id("Dashboard::flow-feed").ok_or("the feed is gone")?;
        let head = by_id("BookHead::book-add").ok_or("no people")?;
        assert!(feed.absolute_position().x + feed.size().width <= head.absolute_position().x, "{width}: beside, not over the feed");
        assert!(feed.size().width >= 200., "{width}: the feed keeps its room");
        // the line and the cells that are there end before the people, also in long words
        for lang in ["de", "fr", "ru", "en"] {
            crate::set_language(&app, lang);
            crate::keys_tests::paint(&window);
            for id in ["Dashboard::flow-command", "Dashboard::flow-receive", "Dashboard::flow-scan", "Dashboard::flow-history"] {
                let Some(at) = by_id(id) else { continue };
                assert!(at.absolute_position().x + at.size().width <= head.absolute_position().x, "{width} {lang}: {id} goes under the people");
            }
        }
        let send = by_id("Dashboard::flow-send").ok_or("the money is gone")?;
        assert!(send.absolute_position().x + send.size().width < head.absolute_position().x, "{width}");
        by_id("BookList::contact-entry").ok_or("no Anna")?.invoke_accessible_default_action();
        for _ in 0..3 { crate::keys_tests::paint(&window); }
        let talk = by_id("PeoplePage::chat-person").ok_or("no conversation")?;
        assert!(talk.absolute_position().x > feed.absolute_position().x + feed.size().width, "{width}: in the same place");
        assert!(by_id("BookList::contact-entry").is_none() && by_id("Dashboard::flow-send").is_some(), "{width}");
        crate::package01_tests::button(&app, "Back")?.invoke_accessible_default_action();
        for _ in 0..3 { crate::keys_tests::paint(&window); }
        assert!(by_id("BookList::contact-entry").is_some() && app.get_chat_index() == -1, "{width}: back to the people");
        // neither another press of People nor the cell takes an open conversation away
        by_id("BookList::contact-entry").ok_or("no Anna")?.invoke_accessible_default_action();
        for _ in 0..3 { crate::keys_tests::paint(&window); }
        for id in ["FlowRail::rail-people", "Dashboard::flow-people"] {
            let Some(press) = by_id(id) else { continue };
            press.invoke_accessible_default_action();
            for _ in 0..3 { crate::keys_tests::paint(&window); }
            assert!(by_id("PeoplePage::chat-person").is_some() && app.get_chat_index() == 0, "{width}: {id} took the conversation away");
        }
        // the handle folds the part away, and the conversation is back with it
        for _ in 0..2 {
            by_id("Dashboard::side-handle").ok_or("the handle")?.invoke_accessible_default_action();
            for _ in 0..3 { crate::keys_tests::paint(&window); }
            assert!(!people.get_open() && !app.global::<Settings>().get_side_open() && app.get_chat_index() == -1, "{width}: folded away, and nothing is read unseen");
            by_id("FlowRail::rail-people").ok_or("the rail")?.invoke_accessible_default_action();
            for _ in 0..3 { crate::keys_tests::paint(&window); }
            assert!(by_id("PeoplePage::chat-person").is_some() && app.get_chat_index() == 0, "{width}: the same conversation");
        }
        crate::package01_tests::button(&app, "Back")?.invoke_accessible_default_action();
        for _ in 0..3 { crate::keys_tests::paint(&window); }
        by_id("Dashboard::side-handle").ok_or("the handle")?.invoke_accessible_default_action();
        for _ in 0..3 { crate::keys_tests::paint(&window); }
        assert!(!people.get_open() && !app.global::<Settings>().get_side_open(), "{width}: folded away");
    }
    app.hide()?;
    Ok(())
}

/// The third cell asks for a picture with a code. Where no picture can be
/// chosen (Android) there is no such cell, and the other two stand in the middle.
#[test]
fn no_cell_stands_for_what_the_device_cannot_do() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::no_cell_stands_for_what_the_device_cannot_do");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).find(|e| e.size().width > 1. && e.size().height > 1.);
    let asked = Rc::new(Cell::new(0));
    let seen = asked.clone();
    app.global::<Commands>().on_picture(move || seen.set(seen.get() + 1));
    for first in [true, false] {
        app.global::<Settings>().set_first_steps_due(first);
        for width in [320u32, 390, 480] {
            window.set_size(slint::PhysicalSize::new(width, 860));
            for can in [false, true] {
                app.global::<Commands>().set_can_picture(can);
                for _ in 0..2 { crate::keys_tests::draw(&window); }
                let mut cells = vec![by_id("Dashboard::pay-send").ok_or("send")?, by_id("Dashboard::pay-receive").ok_or("receive")?];
                let scan = by_id("Dashboard::pay-scan");
                assert_eq!(scan.is_some(), can, "{width}");
                if let Some(scan) = scan {
                    let before = asked.get();
                    scan.invoke_accessible_default_action();
                    assert_eq!(asked.get(), before + 1, "{width}: the cell does what it says");
                    app.global::<Commands>().set_open(false);
                    crate::keys_tests::draw(&window);
                    cells.push(by_id("Dashboard::pay-scan").ok_or("scan")?);
                }
                let left = cells.iter().map(|c| c.absolute_position().x).fold(f32::MAX, f32::min);
                let right = cells.iter().map(|c| c.absolute_position().x + c.size().width).fold(0., f32::max);
                assert!((left + right - width as f32).abs() <= 2., "{width} {can}: not in the middle, {left}..{right}");
                assert!(left >= 0. && right <= width as f32, "{width} {can}");
            }
        }
    }
    app.hide()?;
    Ok(())
}

/// A sign and its word stand in the middle of a cell together, in every language.
#[test]
fn the_sign_and_its_word_stand_in_the_middle_of_a_cell() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_sign_and_its_word_stand_in_the_middle_of_a_cell");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.global::<Commands>().set_can_picture(true);
    app.show()?;
    let all = |id: &str| ElementHandle::find_by_element_id(&app, id).filter(|e| e.size().width > 1. && e.size().height > 1.).collect::<Vec<_>>();
    for lang in ["en", "ru", "de", "fr", "es", "tr", "ja", "zh"] {
        crate::set_language(&app, lang);
        for (width, phone) in [(360u32, true), (412, true), (890, false), (1440, false)] {
            app.global::<crate::ui::Device>().set_phone(phone);
            window.set_size(slint::PhysicalSize::new(width, 960));
            for _ in 0..2 { crate::keys_tests::draw(&window); }
            let (signs, words, faces) = (all("HiveCell::mark"), all("HiveCell::word"), all("HiveCell::body"));
            assert!(signs.len() >= 3 && signs.len() == words.len() && signs.len() == faces.len(), "{lang} {width}: {} cells", signs.len());
            for ((sign, word), face) in signs.iter().zip(&words).zip(&faces) {
                let tall = face.size().width * 1.1547;
                let (top, left) = (face.absolute_position().y, face.absolute_position().x);
                let across = sign.absolute_position().x + sign.size().width / 2. - left - face.size().width / 2.;
                assert!(across.abs() <= 1., "{lang} {width}: the sign is {across} aside");
                // a tenth of the sign's box is empty on each side
                let above = sign.absolute_position().y + sign.size().height * 0.1 - top;
                let below = top + tall - word.absolute_position().y - word.size().height;
                assert!(below > 0. && word.absolute_position().y >= sign.absolute_position().y + sign.size().height * 0.9, "{lang} {width}");
                if word.size().height < tall * 0.3 {
                    assert!((above - below).abs() <= tall * 0.07, "{lang} {width}: {above} above, {below} below of {tall}");
                }
            }
        }
    }
    app.hide()?;
    Ok(())
}

/// The cells on the left and the right part know nothing of each other: each is
/// unfolded and folded by its own button and is as it was left at the next start.
#[test]
fn the_cells_and_the_right_part_open_apart() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_cells_and_the_right_part_open_apart");
    let window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    std::fs::write(&path, "lang=en\nrail=off\n")?;
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    app.global::<crate::ui::Marketplace>().set_board_available(true);
    app.global::<crate::ui::Marketplace>().set_exchange_available(true);
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let settings = app.global::<Settings>();
    let sides = || (by_id("FlowRail::rail-board").is_some() && by_id("FlowRail::rail-exchange").is_some(), app.global::<crate::ui::People>().get_open());
    for width in [800u32, 1000, 1400] {
        window.set_size(slint::PhysicalSize::new(width, 860));
        crate::keys_tests::draw(&window);
        let press = |id: &str| -> Result<(), Box<dyn std::error::Error>> {
            by_id(id).ok_or(format!("{width}: no {id}"))?.invoke_accessible_default_action();
            crate::keys_tests::draw(&window);
            Ok(())
        };
        assert_eq!(sides(), (false, false), "{width}");
        press("FlowRail::rail-fold")?;
        assert_eq!(sides(), (true, false), "{width}: only the cells");
        press("Dashboard::side-handle")?;
        assert_eq!(sides(), (true, true), "{width}: only the right part");
        assert!(settings.get_rail_open() && settings.get_side_open());
        let kept = std::fs::read_to_string(&path)?;
        assert!(kept.lines().any(|line| line == "rail=on") && kept.lines().any(|line| line == "side=open"), "{width}: kept");
        // the handle is there with the cells unfolded as well: this was the complaint
        press("Dashboard::side-handle")?;
        assert_eq!(sides(), (true, false), "{width}");
        press("Dashboard::side-handle")?;
        press("FlowRail::rail-fold")?;
        assert_eq!(sides(), (false, true), "{width}");
        press("Dashboard::side-handle")?;
    }
    app.hide()?;
    // whoever had the detailed view keeps both open; the newer word is not overruled by the old one
    for (text, open) in [("lang=en\nview=detailed\n", (true, true)), ("lang=en\nview=simple\n", (false, false)),
        ("lang=en\nview=detailed\nrail=off\n", (false, false)), ("lang=en\n", (false, false))] {
        std::fs::write(&path, text)?;
        let app = App::new()?;
        crate::wire_settings(&app, Some(path.clone()));
        let settings = app.global::<Settings>();
        assert_eq!((settings.get_rail_open(), settings.get_side_open()), open, "{text}");
        assert!(settings.invoke_save());
        let again = App::new()?;
        crate::wire_settings(&again, Some(path.clone()));
        assert_eq!((again.global::<Settings>().get_rail_open(), again.global::<Settings>().get_side_open()), open, "{text}: after a save");
    }
    Ok(())
}

/// Wherever the window is narrow or wide, the cells folded or not, and the board
/// on or off: there is a way to it, on the left or in More, and not in both.
#[test]
fn there_is_always_a_way_to_the_board() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::there_is_always_a_way_to_the_board");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    let there = |id: &str| ElementHandle::find_by_element_id(&app, id).next().is_some();
    for (width, phone) in [(390u32, true), (700, false), (1000, false)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(slint::PhysicalSize::new(width, 860));
        for (rail, on) in [(false, false), (false, true), (true, false), (true, true)] {
            app.global::<Settings>().set_rail_open(rail);
            market.set_board_enabled(on);
            for _ in 0..3 { crate::keys_tests::paint(&window); }
            crate::package01_tests::button(&app, "More")?.invoke_accessible_default_action();
            for _ in 0..3 { crate::keys_tests::paint(&window); }
            let ways = (there("FlowRail::rail-board"), there("Dashboard::more-board"), there("PhoneMore::more-board"));
            assert_eq!(ways, (width > 760 && rail, width > 760 && !rail, width < 760), "{width} rail {rail} on {on}");
            crate::package01_tests::button(&app, if width < 760 { "Wallet" } else { "Close" })?.invoke_accessible_default_action();
            for _ in 0..3 { crate::keys_tests::paint(&window); }
        }
    }
    app.hide()?;
    Ok(())
}

/// The mark of Tor is beside the state of the wallet, a press opens the small
/// window under it and a press outside closes it. Without Tor it is calm.
#[test]
fn the_mark_of_tor_opens_what_is_known_of_it() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_mark_of_tor_opens_what_is_known_of_it");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let lamps = app.global::<crate::ui::Lamps>();
    lamps.set_tor_way("Snowflake".into());
    lamps.set_nostr_configured("tor".into());
    let by_id = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    let says = |part: &str| i_slint_backend_testing::ElementQuery::from_root(&app).match_descendants().find_all().into_iter()
        .filter_map(|e| e.accessible_label()).any(|label| label.contains(part));
    for (width, height, phone) in [(320u32, 640u32, true), (390, 844, true), (780, 600, false), (1280, 800, false)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(slint::PhysicalSize::new(width, height));
        for lang in ["en", "de", "ru"] {
            crate::set_language(&app, lang);
            for tone in [1, 2, 3, 0] {
                lamps.set_tor_tone(tone);
                lamps.set_tor("x".into());
                crate::keys_tests::draw(&window);
                let mark = ElementHandle::find_by_accessible_label(&app, "Tor · x").find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)).ok_or("no mark")?;
                assert!(mark.absolute_position().x >= 0. && mark.absolute_position().x + mark.size().width <= width as f32, "{lang} {width}: the mark");
                mark.invoke_accessible_default_action();
                crate::keys_tests::draw(&window);
                let card = by_id("Dashboard::tor-card").ok_or("no window")?;
                let (at, size) = (card.absolute_position(), card.size());
                assert!(at.x >= 0. && at.x + size.width <= width as f32 && at.y >= mark.absolute_position().y + mark.size().height && at.y + size.height <= height as f32,
                    "{lang} {width} {tone}: {at:?} {size:?}");
                assert_eq!(says("Snowflake"), tone != 0, "{lang} {width} {tone}");
                assert_eq!(by_id("TorCard::tor-center").is_some(), true);
                mark.invoke_accessible_default_action();
                crate::keys_tests::draw(&window);
                assert!(by_id("Dashboard::tor-card").is_none(), "{width}: closed");
            }
        }
    }
    lamps.set_tor_open(true);
    crate::keys_tests::draw(&window);
    by_id("TorCard::tor-center").ok_or("the way on")?.invoke_accessible_default_action();
    assert!(app.global::<crate::ui::ConnectionCheck>().get_center_open() && !lamps.get_tor_open());
    app.hide()?;
    Ok(())
}
