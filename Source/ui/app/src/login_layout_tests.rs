use crate::checked::{Checked, TestFailure};
use crate::package01_tests::button;
use crate::ui::App;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};

#[test]
fn the_login_eye_is_temporary_and_keeps_password_input_private() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::the_login_eye_is_temporary_and_keeps_password_input_private");
    use i_slint_backend_testing::testing_backend::mock_elapsed_time;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_has_profile(true);
    let entered = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = entered.clone();
    app.on_enter(move |value| observed.set(value == "probe-1"));
    app.show()?;
    window.set_size(PhysicalSize::new(360, 760));
    let paint = || crate::keys_tests::paint(&window);
    mock_elapsed_time(0);
    paint();
    let field = ElementHandle::find_by_accessible_label(&app, "Password")
        .find(|item| item.accessible_role() == Some(AccessibleRole::TextInput))
        .ok_or_else(|| TestFailure::new("expected password input"))?;
    let reveal = || -> crate::checked::TestResult {
        button(&app, "Show password")?.invoke_accessible_default_action();
        paint();
        button(&app, "Hide password")?;
        assert!(field.accessible_value().unwrap_or_default().is_empty());
        assert!(ElementHandle::find_by_accessible_label(&app, "probe-1").next().is_none());
        Ok(())
    };
    field.set_accessible_value("probe-1");
    paint();
    reveal()?;
    button(&app, "Hide password")?.invoke_accessible_default_action();
    paint();
    reveal()?;
    mock_elapsed_time(8100);
    paint();
    reveal()?;
    field.set_accessible_value("");
    paint();
    assert!(button(&app, "Hide password").is_err());
    field.set_accessible_value("probe-1");
    paint();
    reveal()?;
    button(&app, "Unlock")?.invoke_accessible_default_action();
    paint();
    assert!(entered.get());
    assert!(button(&app, "Hide password").is_err());
    app.hide()?;
    Ok(())
}

#[test]
fn a_failed_settings_save_in_login_can_be_retried() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::a_failed_settings_save_in_login_can_be_retried");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("ui.txt");
    std::fs::create_dir(&path)?;
    crate::wire_settings(&app, Some(path.clone()));
    app.show()?;
    window.set_size(PhysicalSize::new(360, 700));
    let settings = app.global::<crate::ui::Settings>();
    settings.invoke_select_language("en".into());
    let paint = || { crate::keys_tests::draw(&window); };
    paint();
    assert!(settings.get_save_failed());
    let retry = button(&app, "Try again")?;
    std::fs::remove_dir(&path)?;
    retry.invoke_accessible_default_action();
    paint();
    assert!(!settings.get_save_failed());
    assert!(button(&app, "Try again").is_err());
    // A made-up card name is kept beside the language
    assert!(std::fs::read_to_string(&path)?.lines().any(|line| line == "lang=en"));
    app.hide()?;
    Ok(())
}

#[test]
fn choosing_a_short_password_is_off_each_time_creation_opens() -> Result<(), Box<dyn std::error::Error>> {
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let choices = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = choices.clone();
    app.on_make(move |_, _, allow| recorded.borrow_mut().push(allow));
    app.show()?;
    window.set_size(PhysicalSize::new(744, 650));

    let checkbox = || {
        ElementHandle::find_by_accessible_label(&app, "Allow a short password")
            .find(|element| element.accessible_checkable() == Some(true))
            .ok_or_else(|| TestFailure::new("accessible short-password checkbox"))
    };
    app.set_page(2);
    assert_eq!(checkbox()?.accessible_checked(), Some(false));
    button(&app, "Done")?.invoke_accessible_default_action();
    checkbox()?.invoke_accessible_default_action();
    assert_eq!(checkbox()?.accessible_checked(), Some(true));
    button(&app, "Done")?.invoke_accessible_default_action();

    app.set_page(0);
    assert!(checkbox().is_err());
    app.set_page(2);
    assert_eq!(checkbox()?.accessible_checked(), Some(false));
    button(&app, "Done")?.invoke_accessible_default_action();
    assert_eq!(choices.borrow().as_slice(), &[false, true, false]);
    app.hide()?;
    Ok(())
}

#[test]
fn the_russian_restore_title_wraps_at_320_pixels() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::the_russian_restore_title_wraps_at_320_pixels");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "ru");
    app.set_page(3);
    app.show()?;
    window.set_size(PhysicalSize::new(320, 720));
    crate::keys_tests::draw(&window);
    let title = ElementHandle::find_by_element_id(&app, "RestorePage::restore-title")
        .next().ok_or_else(|| TestFailure::new("restore title missing"))?;
    let left = title.absolute_position().x;
    assert!(left >= 0. && left + title.size().width <= 320.);
    assert!(title.size().height > 40.);
    app.hide()?;
    Ok(())
}

#[test]
fn the_title_of_the_password_page_is_whole_at_320_pixels() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::the_title_of_the_password_page_is_whole_at_320_pixels");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<crate::ui::Device>().set_phone(true);
    app.set_page(2);
    app.show()?;
    window.set_size(PhysicalSize::new(320, 720));
    for lang in ["ru", "de", "fr", "zh", "ko", "ja", "tr", "es", "en"] {
        crate::set_language(&app, lang);
        crate::keys_tests::draw(&window);
        let title = ElementHandle::find_by_element_id(&app, "CreatePage::create-title")
            .next().ok_or_else(|| TestFailure::new("title of the password page missing"))?;
        let left = title.absolute_position().x;
        assert!(left >= 0. && left + title.size().width <= 320., "{lang}: {left} {:?}", title.size());
        // one page, one question: the rest stands behind "More"
        assert!(ElementHandle::find_by_element_id(&app, "CreatePage::create-more").next().is_some(), "{lang}");
    }
    app.hide()?;
    Ok(())
}

#[test]
fn restore_scroll_survives_desktop_resize() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::restore_scroll_survives_desktop_resize");
    use slint::platform::PointerEventButton::Left;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "ru");
    app.global::<crate::ui::Device>().set_phone(false);
    app.set_page(3);
    app.show()?;
    let paint = || crate::keys_tests::paint(&window);
    let inside = |e: &ElementHandle, h: u32| {
        let y = e.absolute_position().y;
        y >= 0. && y + e.size().height <= h as f32 + 1.
    };
    for (w, h) in [(1280, 1300), (1280, 720), (1000, 640), (560, 430), (360, 500), (1280, 1300)] {
        window.set_size(PhysicalSize::new(w, h));
        paint();
        let back = || button(&app, "Назад");
        let title = || ElementHandle::find_by_element_id(&app, "RestorePage::restore-title").next().checked();
        let handle = || ElementHandle::find_by_element_id(&app, "RestorePage::restore-thumb").next();
        // Only this empty, offline test form can be exported for review.
        let capture = |edge: &str| -> Result<(), String> {
            if w == 1000 || w == 560 {
                if let Some(dir) = std::env::var_os("GRINSIGHT_REVIEW_DIR") {
                    crate::snapshot::draw(&window, &std::path::PathBuf::from(dir)
                        .join(format!("restore-{w}x{h}-{edge}.bmp")))?;
                }
            }
            Ok(())
        };
        if h == 1300 {
            assert!(inside(&title()?, h) && inside(&back()?, h));
            assert!(handle().is_none());
            continue;
        }
        let wheel = |delta_y| {
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(if w == 1000 { 30. } else { w as f32 / 2. }, h as f32 * 0.7),
                delta_x: 0., delta_y,
            });
            paint();
        };
        wheel(-2400.);
        assert!(inside(&back()?, h) && inside(&button(&app, "Восстановить")?, h), "wheel down {w}x{h}");
        wheel(2400.);
        assert!(inside(&title()?, h), "wheel up {w}x{h}");
        capture("top")?;
        let bar = handle().ok_or_else(|| TestFailure::new("missing desktop restore thumb"))?;
        let p = bar.absolute_position();
        assert!(bar.size().width >= 6. && p.x + bar.size().width <= w as f32);
        let start = LogicalPosition::new(p.x + bar.size().width / 2., p.y + 5.);
        let end = LogicalPosition::new(start.x, h as f32 - 4.);
        app.window().dispatch_event(WindowEvent::PointerPressed { position: start, button: Left });
        app.window().dispatch_event(WindowEvent::PointerMoved { position: end });
        app.window().dispatch_event(WindowEvent::PointerReleased { position: end, button: Left });
        paint();
        assert!(inside(&back()?, h), "drag down {w}x{h}");
        capture("bottom")?;
    }
    app.hide()?;
    Ok(())
}

/// A new wallet asks one question, over nothing else, and both answers fit.
#[test]
fn a_new_wallet_asks_whether_to_write_the_words_down() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::a_new_wallet_asks_whether_to_write_the_words_down");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let words = app.global::<crate::ui::WordsFirst>();
    let answers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let said = answers.clone();
    let weak = app.as_weak();
    words.on_answer(move |yes| {
        said.borrow_mut().push(yes);
        if let Some(app) = weak.upgrade() { app.global::<crate::ui::WordsFirst>().set_question(false); }
    });
    let paint = || { slint::platform::update_timers_and_animations(); crate::keys_tests::draw(&window); };
    let find = |id: &str| ElementHandle::find_by_element_id(&app, id).next();
    for (width, phone) in [(320u32, true), (1280, false)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(PhysicalSize::new(width, 900));
        app.set_page(1);
        words.set_question(true);
        words.set_due(false);
        paint();
        assert!(find("WordsQuestion::words-yes").is_none(), "nothing to write down");
        words.set_due(true);
        for lang in ["ru", "de", "fr", "es", "tr", "zh", "ja", "ko", "en"] {
            crate::set_language(&app, lang);
            paint();
            for id in ["WordsQuestion::words-no", "WordsQuestion::words-yes"] {
                let it = find(id).ok_or_else(|| TestFailure::new(format_args!("{lang} {width}: no {id}")))?;
                assert!(it.absolute_position().x >= 0. && it.absolute_position().x + it.size().width <= width as f32 && it.size().height >= 40., "{lang} {width} {id}");
            }
        }
        // it waits for whatever else is open
        app.set_sheet(15);
        paint();
        assert!(find("WordsQuestion::words-yes").is_none());
        app.set_sheet(0);
        for id in ["WordsQuestion::words-yes", "WordsQuestion::words-no"] {
            words.set_question(true);
            paint();
            find(id).ok_or("no answer")?.invoke_accessible_default_action();
            paint();
            assert!(find(id).is_none(), "asked once");
        }
    }
    assert_eq!(*answers.borrow(), [true, false, true, false]);
    app.hide()?;
    Ok(())
}

/// The year of the words is one press near the top; what it leads to is said at
/// once, and a search by it that found nothing is not called the whole search.
#[test]
fn a_restore_asks_for_the_month_and_says_where_the_search_began() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::a_restore_asks_for_the_month_and_says_where_the_search_began");
    use crate::ui::WordsMade;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::live::wire_words_made(&app);
    app.show()?;
    let made = app.global::<WordsMade>();
    let element = |app: &App, id: &str| ElementHandle::find_by_element_id(app, id).next().ok_or_else(|| TestFailure::new(format_args!("no {id}")));
    let paint = || { slint::platform::update_timers_and_animations(); crate::keys_tests::draw(&window); };
    for (width, phone) in [(320u32, true), (900, false)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(PhysicalSize::new(width, 2400));
        app.set_page(3);
        for lang in ["ru", "de", "fr", "es", "tr", "zh", "ja", "ko", "en"] {
            crate::set_language(&app, lang);
            made.set_month("".into());
            paint();
            let years: Vec<_> = ElementHandle::find_by_element_id(&app, "MadeChoice::made-year").collect();
            assert!(years.len() >= 8, "{lang}: every year since the launch");
            let unknown = element(&app, "MadeChoice::made-unknown")?;
            assert_eq!(unknown.accessible_checked(), Some(true), "{lang}: nothing chosen, everything is searched");
            let whole = element(&app, "MadeChoice::made-note")?.accessible_label();
            for (at, year) in years.iter().enumerate() {
                let (place, size) = (year.absolute_position(), year.size());
                assert!(place.x >= 0. && place.x + size.width <= width as f32 && place.y < unknown.absolute_position().y, "{lang} {width} {at}");
                year.invoke_accessible_default_action();
                paint();
                let chosen = (2019 + at).to_string();
                assert_eq!(made.get_month(), chosen.as_str());
                assert_eq!((year.accessible_checked(), unknown.accessible_checked()), (Some(true), Some(false)));
                assert!(!made.invoke_wrong(chosen.as_str().into(), false), "{chosen}");
                assert!(made.invoke_says(chosen.as_str().into(), false).contains(&chosen));
                assert_ne!(element(&app, "MadeChoice::made-note")?.accessible_label(), whole);
                let warning = element(&app, "MadeChoice::made-warning")?;
                assert!(warning.absolute_position().x >= 0. && warning.absolute_position().x + warning.size().width <= width as f32, "{lang} {width}");
            }
            unknown.invoke_accessible_default_action();
            paint();
            assert_eq!(made.get_month(), "");
            assert!(element(&app, "MadeChoice::made-warning").is_err(), "{lang}: nothing chosen, nothing to be warned of");
        }
        for (typed, wrong) in [("03.2025", false), ("march", true), ("2018", true), ("2999", true)] {
            assert_eq!(made.invoke_wrong(typed.into(), false), wrong, "{typed}");
        }
        assert!(made.invoke_says("03.2025".into(), false).contains("03.2025"));
        assert!(made.invoke_wrong("2018".into(), false) && !made.invoke_wrong("2018".into(), true), "Testnet is older");
        // the main screen: only a search that began at a date and found nothing speaks up
        app.set_page(1);
        let money = app.global::<crate::ui::Money>();
        let id = if phone { "Dashboard::phone-search-all" } else { "Dashboard::flow-search-all" };
        for (from, nothing, shown) in [("", false, false), ("02.2025", false, false), ("", true, false), ("02.2025", true, true)] {
            money.set_searched_from(from.into());
            money.set_found_nothing(nothing);
            paint();
            assert_eq!(element(&app, id).is_ok(), shown, "{width} {from} {nothing}");
        }
        element(&app, id)?.invoke_accessible_default_action();
        paint();
        assert_eq!(app.get_sheet(), 22, "the page that searches everything");
        app.set_sheet(0);
        money.set_found_nothing(false);
    }
    app.hide()?;
    Ok(())
}

#[test]
fn restore_offers_a_per_form_short_password_choice_on_a_narrow_window() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::restore_offers_a_per_form_short_password_choice_on_a_narrow_window");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let choices = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = choices.clone();
    app.on_restore(move |_, _, _, allow| recorded.borrow_mut().push(allow));
    app.show()?;
    window.set_size(PhysicalSize::new(360, 540));

    let paint = || { crate::keys_tests::draw(&window); };
    let scroll_to_password = || {
        paint();
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(180., 360.), delta_x: 0., delta_y: -1500.,
        });
        paint();
    };
    let checkbox = || {
        ElementHandle::find_by_accessible_label(&app, "Allow a short password")
            .find(|item| item.accessible_checkable() == Some(true))
            .ok_or_else(|| TestFailure::new("accessible short-password checkbox on restore"))
    };
    app.set_page(3);
    scroll_to_password();
    let toggle = checkbox()?;
    let position = toggle.absolute_position();
    assert!(position.y >= 0. && position.y + toggle.size().height <= 540.);
    assert_eq!(toggle.accessible_checked(), Some(false));
    button(&app, "Restore")?.invoke_accessible_default_action();
    toggle.invoke_accessible_default_action();
    assert_eq!(toggle.accessible_checked(), Some(true));
    paint();
    button(&app, "Restore")?.invoke_accessible_default_action();

    app.set_page(0);
    paint();
    assert!(checkbox().is_err());
    app.set_page(3);
    scroll_to_password();
    assert_eq!(checkbox()?.accessible_checked(), Some(false));
    button(&app, "Restore")?.invoke_accessible_default_action();
    assert_eq!(choices.borrow().as_slice(), &[false, true, false]);
    app.hide()?;
    Ok(())
}

#[test]
fn triple_tap_flips_the_mark_both_ways_without_unlocking() -> Result<(), Box<dyn std::error::Error>> {
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.show()?;
    window.set_size(PhysicalSize::new(744, 521));

    let logo = button(&app, "GrinSight")?;
    let revealed = || {
        ElementHandle::find_by_accessible_label(&app, "You found the bear’s den!")
            .next()
            .is_some()
    };
    let mark = app.global::<crate::ui::BearMark>();
    assert!(!mark.get_classic());
    for _ in 0..2 {
        logo.invoke_accessible_default_action();
        assert!(!mark.get_classic());
        assert!(!revealed());
    }
    logo.invoke_accessible_default_action();
    assert!(revealed());
    assert!(mark.get_classic());
    assert_eq!(app.get_page(), 0);
    button(&app, "Unlock")?;

    i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
    i_slint_backend_testing::testing_backend::mock_elapsed_time(4100);
    assert!(!revealed());
    assert!(ElementHandle::find_by_accessible_label(&app, "Bear crafts").next().is_some());
    assert!(mark.get_classic());
    logo.invoke_accessible_default_action();
    i_slint_backend_testing::testing_backend::mock_elapsed_time(0);
    i_slint_backend_testing::testing_backend::mock_elapsed_time(1600);
    for _ in 0..2 { logo.invoke_accessible_default_action(); }
    assert!(mark.get_classic());
    logo.invoke_accessible_default_action();
    assert!(!mark.get_classic());
    assert_eq!(app.get_page(), 0);
    app.hide()?;
    Ok(())
}

#[test]
fn login_options_offer_the_setup_window_and_own_nodes_on_desktop_and_phone() -> Result<(), Box<dyn std::error::Error>> {
    let window = crate::keys_tests::window()?;
    for (width, height) in [(1280, 960), (744, 521), (364, 521)] {
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_live(true);
        app.set_has_profile(false);
        app.global::<crate::ui::Device>().set_phone(width < 600);
        app.set_nostr_on(true);
        app.set_tor_on(true);
        app.show()?;
        window.set_size(PhysicalSize::new(width, height));
        let paint = || { crate::keys_tests::draw(&window); };
        paint();
        let visible = |element: &ElementHandle| {
            let y = element.absolute_position().y;
            y >= 0. && y + element.size().height <= height as f32 + 1.
        };
        for name in ["Create a wallet", "I have the words", "What is Grin?", "More"] {
            assert!(visible(&button(&app, name)?), "{name} starts outside {width}x{height}");
        }
        button(&app, "More")?.invoke_accessible_default_action();
        paint();
        let assert_no_private_routes = || {
            // Tor and its bridges are set on the locked page too;
            // the Nostr relays only in an open wallet
            for name in ["Nostr", "Nostr relay settings"] {
                assert!(button(&app, name).is_err(), "{name} offered on the locked page");
            }
        };
        assert_no_private_routes();
        // No tabs and no updates here; «Connection» opens the window
        // of choices of the first start
        assert!(button(&app, "Updates").is_err());
        assert!(ElementHandle::find_by_accessible_label(&app, "Check for new versions after sync").next().is_none());
        // the last row stands under the edge of a low window: it is there once it is drawn
        window.set_size(PhysicalSize::new(width, 1400));
        paint();
        button(&app, "Own nodes")?;
        window.set_size(PhysicalSize::new(width, height));
        paint();
        let setup = button(&app, "Connection")
            .map_err(|_| TestFailure::new(format_args!("the connection row is missing from the login options at {width}x{height}")))?;
        assert!(visible(&setup), "the connection row is outside {width}x{height}");
        setup.invoke_accessible_default_action();
        paint();
        let onboarding = app.global::<crate::ui::Onboarding>();
        assert!(onboarding.get_open() && onboarding.get_setup_only());
        assert_eq!(onboarding.get_step(), 3);
        // the network is not asked about a second time here; the switch on
        // the page behind the window may show or not, as the height has it
        let asked = i_slint_backend_testing::ElementQuery::from_root(&app).match_descendants().match_inherits("OnboardingWindow")
            .find_first().checked()?;
        for network in ["Testnet", "Mainnet"] {
            assert!(asked.query_descendants().match_predicate(move |item| item.accessible_label().as_deref() == Some(network))
                .find_first().is_none(), "{network} is asked about again at {width}x{height}");
        }
        button(&app, "Done")?.invoke_accessible_default_action();
        paint();
        assert!(!onboarding.get_open() && !onboarding.get_setup_only());
        assert!(onboarding.get_pending());
        assert!(ElementHandle::find_by_accessible_label(&app, "Check for new versions after sync").next().is_none());

        // The first-run default used direct sync, but this wallet now has
        // Tor except GlauxMail. A second setup must start from that choice.
        app.set_has_profile(true);
        onboarding.set_pending(false);
        onboarding.set_mode(3);
        onboarding.set_sync_now(true);
        let check = app.global::<crate::ui::ConnectionCheck>();
        check.set_managed(true);
        check.set_uses_tor(true);
        check.set_route_profile(1);
        check.set_sync_over_tor(true);
        check.set_nostr_direct(false);
        onboarding.invoke_repeat_setup(true);
        paint();
        assert_eq!(onboarding.get_mode(), 0);
        assert!(onboarding.get_chain() && onboarding.get_nostr_tor() && !onboarding.get_sync_now());
        button(&app, "Done")?.invoke_accessible_default_action();
        paint();
        assert!(onboarding.get_redo() && onboarding.get_pending() && onboarding.get_chain());
        onboarding.invoke_repeat_setup(true);
        onboarding.set_mode(3);
        onboarding.set_sync_now(true);
        assert!(!onboarding.get_pending());
        paint();
        button(&app, "Back")?.invoke_accessible_default_action();
        assert!(onboarding.get_pending() && onboarding.get_chain() && !onboarding.get_sync_now());
        assert_eq!(onboarding.get_mode(), 0);
        onboarding.set_pending(false);
        check.set_route_profile(0);
        check.set_nostr_direct(true);
        onboarding.invoke_repeat_setup(true);
        assert_eq!(onboarding.get_mode(), 2);
        assert!(onboarding.get_chain() && !onboarding.get_nostr_tor());
        onboarding.invoke_cancel_setup();
        app.hide()?;
    }
    Ok(())
}

#[test]
fn contact_payments_require_matching_route_and_consent_and_honour_manual_delivery() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let settings = app.global::<crate::ui::Settings>();
    app.set_nostr_on(true);
    app.set_tor_on(true);
    assert!(app.get_contact_delivery());
    settings.set_host_non_tor(true);
    assert!(!app.get_contact_delivery(), "the saved Tor route disagrees with the host");
    app.set_tor_on(false);
    for (direct, proxy, route, other) in [
        (true, "", "direct", "socks5"),
        (false, "127.0.0.1:1080", "socks5", "direct"),
    ] {
        settings.set_direct_chat(direct);
        settings.set_chat_proxy(proxy.into());
        settings.set_active_payment_route(route.into());
        assert!(!app.get_contact_delivery(), "chat route cannot authorize payments");
        settings.set_payments_without_tor(true);
        for inactive in ["", other] {
            settings.set_active_payment_route(inactive.into());
            assert!(!app.get_contact_delivery(), "host must acknowledge the selected route");
        }
        settings.set_active_payment_route(route.into());
        assert!(app.get_contact_delivery());
        settings.set_by_hand(true);
        assert!(!app.get_contact_delivery());
        settings.set_by_hand(false);
        app.set_nostr_on(false);
        assert!(!app.get_contact_delivery());
        app.set_nostr_on(true);
        settings.set_payments_without_tor(false);
    }
    Ok(())
}

#[test]
fn open_wallet_relay_editor_submits_separate_lists_and_preserves_payment_consent() -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::{Cell, RefCell}, rc::Rc};
    crate::package01_tests::own_process!("login_layout_tests::open_wallet_relay_editor_submits_separate_lists_and_preserves_payment_consent");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_nostr_on(true);
    app.show()?;
    window.set_size(PhysicalSize::new(780, 650));

    let settings = app.global::<crate::ui::Settings>();
    let payments = "wss://payments.example";
    let chat = "wss://chat.example, wss://backup.example";
    settings.set_draft_payment_relay(payments.into());
    settings.set_draft_chat_relay(chat.into());
    settings.set_draft_chat_proxy("127.0.0.1:1080".into());
    settings.set_draft_payments_without_tor(true);
    settings.on_load_relay_route(|| "revision".into());
    let submitted = Rc::new(RefCell::new(None));
    let observed = submitted.clone();
    let accept = Rc::new(Cell::new(false));
    let may_save = accept.clone();
    settings.on_save_relay_route(move |base, chat, payment, direct, proxy, _, allowed| {
        *observed.borrow_mut() = Some((base, chat, payment, direct, proxy, allowed));
        may_save.get()
    });

    app.set_sheet(20);
    assert_eq!(button(&app, "SOCKS5")?.accessible_checked(), Some(true));
    assert!(settings.get_chat_proxy().is_empty() && !settings.get_payments_without_tor());
    button(&app, "Payment relays — What is this?")?.invoke_accessible_default_action();
    let help = app.global::<crate::ui::Help>();
    assert_eq!(help.get_title().as_str(), "Payment relays");
    assert!(help.get_text().contains("share with your contact"));
    help.set_open(false);
    button(&app, "Chat relays — What is this?")?.invoke_accessible_default_action();
    assert_eq!(help.get_title().as_str(), "Chat relays");
    help.set_open(false);

    button(&app, "Direct")?.invoke_accessible_default_action();
    let consent = ElementHandle::find_by_accessible_label(&app, "Send and receive contact payments over Nostr without Tor")
        .find(|item| item.accessible_checkable() == Some(true))
        .ok_or_else(|| TestFailure::new("missing separate payment consent"))?;
    assert_eq!(consent.accessible_checked(), Some(false));
    button(&app, "Save")?.invoke_accessible_default_action();
    let saved = submitted.borrow_mut().take().ok_or_else(|| TestFailure::new("settings not submitted"))?;
    assert_eq!((saved.0.as_str(), saved.1.as_str(), saved.2.as_str(), saved.3, saved.4, saved.5),
        ("revision", chat, payments, true, false, false));
    assert_eq!(app.get_sheet(), 20, "a failed save leaves the editor open");
    assert!(!settings.get_direct_chat() && !settings.get_payments_without_tor());

    consent.invoke_accessible_default_action();
    accept.set(true);
    button(&app, "Save")?.invoke_accessible_default_action();
    let saved = submitted.borrow_mut().take().ok_or_else(|| TestFailure::new("settings not submitted"))?;
    assert_eq!((saved.0.as_str(), saved.1.as_str(), saved.2.as_str(), saved.3, saved.4, saved.5),
        ("revision", chat, payments, true, false, true));
    assert_eq!(app.get_sheet(), 0);
    assert_eq!(app.get_page(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn send_sheet_offers_routes_without_sending_or_changing_privacy() -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::Cell, rc::Rc};
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    crate::set_language(&app, "en");
    // Open from the contact page, so only the active send sheet owns a relay settings button.
    app.set_page(4);
    app.set_sheet(1);
    // The ways of delivery by name are one press away; this test is of them
    app.set_send_ways_open(true);
    app.set_nostr_on(true);
    app.set_tor_on(false);
    app.set_tor_address(true);
    app.set_contact_names(slint::ModelRc::from([slint::SharedString::from("Mira")].as_slice()));
    app.show()?;
    window.set_size(PhysicalSize::new(760, 1600));
    let paint = || { crate::keys_tests::draw(&window); };
    let last_button = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton)))
            .last()
    };
    let manual = "By hand";
    let onion = "grin1 over Tor";
    let settings = app.global::<crate::ui::Settings>();
    let saved = Rc::new(Cell::new(0));
    let observed = saved.clone();
    settings.on_load_relay_route(|| "null".into());
    settings.on_save_relay_route(move |_, _, _, _, _, _, _| { observed.set(observed.get() + 1); true });
    let prepared = Rc::new(Cell::new(0));
    let observed = prepared.clone();
    app.on_send_prepare(move |_, _, _, _| observed.set(observed.get() + 1));
    paint();
    assert!(last_button(manual).is_some() && last_button("Turn Tor on").is_some());
    assert!(last_button(onion).is_none());
    last_button("Nostr relay settings").checked()?.invoke_accessible_default_action();
    paint();
    assert!(last_button("Tor").is_some());
    assert!(last_button("Direct").is_some());
    assert!(last_button("Payment relays — What is this?").is_some());
    assert!(last_button("Chat relays — What is this?").is_some());
    last_button("Cancel").checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_sheet(), 1, "cancel returns to the open payment");
    assert!(!settings.get_direct_chat() && !settings.get_payments_without_tor());
    assert_eq!((saved.get(), prepared.get()), (0, 0));

    app.set_tor_on(true);
    app.set_tor_tone(2);
    app.set_sign_bridges_offered(true);
    paint();
    assert!(last_button("Try through Tor bridges").is_some());
    assert!(last_button(onion).is_some());
    last_button("To a contact…").checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(last_button("Mira · Nostr · Tor").checked()?.accessible_enabled(), Some(true));
    app.set_tor_on(false);
    settings.set_direct_chat(true);
    settings.set_host_non_tor(true);
    settings.set_active_payment_route("direct".into());
    paint();
    assert_eq!(last_button("Mira · Nostr · Direct connection").checked()?.accessible_enabled(), Some(false));
    settings.set_payments_without_tor(true);
    paint();
    last_button("Mira · Nostr · Direct connection").checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_send_to(), 0);
    last_button(manual).checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_send_to(), -1);
    settings.set_direct_chat(false);
    settings.set_chat_proxy("127.0.0.1:1080".into());
    settings.set_active_payment_route("socks5".into());
    paint();
    last_button("To a contact…").checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(last_button("Mira · Nostr · SOCKS5").checked()?.accessible_enabled(), Some(true));
    assert!(last_button(onion).is_none());
    settings.set_by_hand(true);
    paint();
    assert!(last_button(manual).is_some());
    assert!(last_button("Mira · Nostr · SOCKS5").is_none());
    assert_eq!(last_button("To a contact…").checked()?.accessible_enabled(), Some(false));
    assert_eq!((saved.get(), prepared.get()), (0, 0));
    Ok(())
}

#[test]
fn glaux_settings_and_contact_delivery_work_with_tor_and_nostr_off() -> Result<(), Box<dyn std::error::Error>> {
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.set_tor_on(false);
    app.set_nostr_on(false);
    let g = app.global::<crate::ui::Glaux>();
    g.set_available(true);
    g.set_known(true);
    let weak = app.as_weak();
    g.on_open(move || { if let Some(app) = weak.upgrade() { app.set_sheet(18); } });
    app.show()?;
    window.set_size(PhysicalSize::new(1000, 1200));
    let paint = || { crate::keys_tests::draw(&window); };
    let exists = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
    paint();
    button(&app, "My contact card")?.invoke_accessible_default_action();
    paint();
    button(&app, "GlauxMail")?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_sheet(), 18);
    // Three steps; with reception off the window opens at the first
    assert!(exists("Enable listener") && !exists("Check invitation"));
    g.set_tor_route(true);
    let chosen = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let selected = chosen.clone();
    g.on_configure(move |enabled, listen, advertised, route| {
        assert!(enabled && listen.is_empty() && advertised.is_empty());
        *selected.borrow_mut() = route.to_string();
    });
    paint();
    assert_eq!(button(&app, "Enable listener")?.accessible_enabled(), Some(false));
    assert!(!exists("I2P only") && !exists("Set the address by hand"));
    button(&app, "More options")?.invoke_accessible_default_action();
    paint();
    ElementHandle::find_by_accessible_label(&app, "I2P only").next().checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(button(&app, "Enable listener")?.accessible_enabled(), Some(true));
    let built_in = "When enabled, the built-in router connects to I2P without Tor. The first connection may take a while.";
    assert!(exists(built_in));
    g.set_i2p_state("starting".into());
    assert_eq!(g.get_i2p_note().as_str(), built_in);
    g.set_i2p_state("unavailable".into());
    assert_eq!(g.get_i2p_note().as_str(), "The built-in router could not connect to I2P. Check your internet connection.");
    g.set_i2p_state("off".into());
    button(&app, "Enable listener")?.invoke_accessible_default_action();
    assert_eq!(chosen.borrow().as_str(), "i2p");
    app.global::<crate::ui::ConnectionCheck>().set_glaux_paused(true);
    paint();
    assert!(!exists("Enable listener"));
    app.global::<crate::ui::ConnectionCheck>().set_glaux_paused(false);
    paint();
    ElementHandle::find_by_accessible_label(&app, "I2P, then direct").next().checked()?.invoke_accessible_default_action();
    paint();
    assert_eq!(button(&app, "Enable listener")?.accessible_enabled(), Some(false));
    assert!(exists(built_in));
    assert!(g.get_auto_warning().contains("IP"));
    g.set_tor_route(false);
    paint();
    assert!(exists("Keep direct GlauxMail enabled when Tor is on"));
    button(&app, "Enable listener")?.invoke_accessible_default_action();
    assert_eq!(chosen.borrow().as_str(), "auto");
    ElementHandle::find_by_accessible_label(&app, "Direct only").next().checked()?.invoke_accessible_default_action();
    paint();
    assert!(!exists(built_in));
    button(&app, "3 · Contact’s invitation")?.invoke_accessible_default_action();
    paint();
    assert!(exists("Check invitation") && !exists("Save GlauxMail contact") && !exists("Enable listener"));
    button(&app, "1 · Reception")?.invoke_accessible_default_action();
    paint();
    assert!(exists("Enable listener") && !exists("Stop listener"));
    g.set_known(false);
    paint();
    assert!(exists("Stop listener") && !exists("Enable listener") && !exists("Apply listener settings"));
    let stopped = std::rc::Rc::new(std::cell::Cell::new(false));
    let captured = stopped.clone();
    g.on_configure(move |enabled, _, _, _| captured.set(!enabled));
    button(&app, "Stop listener")?.invoke_accessible_default_action();
    assert!(stopped.get());
    g.set_known(true);
    g.set_configured_enabled(true);
    let check = app.global::<crate::ui::ConnectionCheck>();
    check.set_uses_tor(true);
    check.set_glaux_paused(true);
    check.set_route_profile(1);
    stopped.set(false);
    paint();
    assert!(exists("Reception is enabled but inactive."));
    assert!(exists("Allow GlauxMail outside Tor") && !exists("Enable listener"));
    button(&app, "Stop listener")?.invoke_accessible_default_action();
    assert!(stopped.get());
    let warning = "If enabled, GlauxMail may resume outside Tor. Your IP is visible to contacts you connect to directly or to the I2P routers you use.";
    for profile in [2, 0] {
        check.invoke_choose_profile(profile);
        paint();
        assert!(check.get_reviewing() && !exists(warning));
        button(&app, "Cancel")?.invoke_accessible_default_action();
        assert!(!check.get_reviewing() && check.get_glaux_paused());
        assert_eq!(check.get_route_profile(), 1);
    }
    g.set_configured_enabled(false);
    let resumed = std::rc::Rc::new(std::cell::Cell::new(None));
    let requested = resumed.clone();
    check.on_resume_glaux(move |confirmed| requested.set(Some(confirmed)));
    for profile in [1, 0, 2] {
        resumed.set(None);
        check.set_route_profile(profile);
        paint();
        assert!(!exists("Stop listener") && !exists("Enable listener"));
        button(&app, "Allow GlauxMail outside Tor")?.invoke_accessible_default_action();
        paint();
        assert!(check.get_reviewing() && exists(warning));
        assert_eq!(resumed.get(), None);
        button(&app, "Cancel")?.invoke_accessible_default_action();
        assert!(!check.get_reviewing() && check.get_glaux_paused());
        assert_eq!(resumed.get(), None);
        paint();
        button(&app, "Allow GlauxMail outside Tor")?.invoke_accessible_default_action();
        paint();
        button(&app, "Apply")?.invoke_accessible_default_action();
        assert_eq!(resumed.get(), Some(true));
        assert!(!check.get_reviewing() && !g.get_enabled());
    }
    check.set_glaux_paused(false);
    check.set_uses_tor(false);
    g.set_configured_enabled(true);
    g.set_route("i2p".into());
    g.set_i2p_state("key_error".into());
    stopped.set(false);
    paint();
    assert!(exists("!  Cannot read or save the local I2P key. Check file access, then turn reception off and on. Do not delete the key."));
    button(&app, "Stop listener")?.invoke_accessible_default_action();
    assert!(stopped.get());
    g.set_configured_enabled(false);
    g.set_route("direct".into());
    g.set_i2p_state("off".into());
    paint();
    assert!(exists("Enable listener"));
    let notes = std::sync::Mutex::new(std::collections::VecDeque::new());
    let expired = serde_json::json!({"params":{"source":"events","event":{"kind":"reply_window_expired"}}});
    notes.lock().checked()?.extend([expired.clone().into(), expired.into()]);
    crate::live::take_notes(&app, &notes);
    assert!(g.get_reply_window_expired());
    assert_eq!(app.get_sheet(), 18, "an expired reply must not interrupt the current screen");
    g.set_enabled(true);
    g.set_listen("127.0.0.1:3418".into());
    g.set_advertise("127.0.0.1:3418".into());
    g.set_invite("test-invitation".into());
    g.set_invite_destinations("IP · 127.0.0.1:3418".into());
    paint();
    assert!(exists("Stop listener") && !exists("Copy"));
    button(&app, "2 · My invitation")?.invoke_accessible_default_action();
    paint();
    assert!(exists("Copy") && exists("Create invitation"));
    assert!(exists("Address in the signed invitation\nIP · 127.0.0.1:3418"));
    g.set_enabled(false);
    paint();
    assert!(!exists("Copy"));
    g.set_enabled(true);
    check.set_glaux_paused(true);
    paint();
    assert!(!exists("Copy"));
    check.set_glaux_paused(false);
    button(&app, "3 · Contact’s invitation")?.invoke_accessible_default_action();
    paint();
    g.set_reviewed_invite("another invitation".into());
    g.set_check_code("ABCD EFGH".into());
    assert!(!exists("Save GlauxMail contact"), "receipt for different text must not enable saving");
    app.set_page(4);
    app.set_sheet(1);
    app.set_send_ways_open(true);
    app.set_contact_names(slint::ModelRc::from([slint::SharedString::from("Ada"), slint::SharedString::from("Mira")].as_slice()));
    app.set_glaux_contacts(slint::ModelRc::from([true, false].as_slice()));
    app.set_needs_signed_invite(slint::ModelRc::from([true, false].as_slice()));
    paint();
    button(&app, "To a contact…")?.invoke_accessible_default_action();
    paint();
    assert_eq!(button(&app, "Ada · GlauxMail")?.accessible_enabled(), Some(false), "an old invitation cannot be used for a payment");
    app.set_needs_signed_invite(slint::ModelRc::from([false, false].as_slice()));
    paint();
    assert_eq!(button(&app, "Mira · Nostr · Tor")?.accessible_enabled(), Some(false));
    button(&app, "Ada · GlauxMail")?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_send_to(), 0);
    assert!(exists("To a contact: Ada · GlauxMail"));
    assert!(!exists("Confirm the reply automatically"));
    button(&app, "More options")?.invoke_accessible_default_action();
    paint();
    assert!(exists("Confirm the reply automatically"));
    button(&app, "Fewer options")?.invoke_accessible_default_action();
    g.set_enabled(false);
    paint();
    assert!(!exists("Confirm the reply automatically"));
    assert!(exists("By hand"));
    Ok(())
}

/// A word is typed into its cell letter by letter, and a space
/// takes the cursor to the next cell: no click between the letters.
#[test]
fn the_word_cells_keep_the_cursor_while_typing() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("login_layout_tests::the_word_cells_keep_the_cursor_while_typing");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::words::wire(&app);
    app.set_page(3);
    app.show()?;
    window.set_size(PhysicalSize::new(1100, 900));
    let paint = || crate::keys_tests::paint(&window);
    paint();
    let cell = |number: usize| {
        ElementHandle::find_by_accessible_label(&app, &format!("Word No. {number}"))
            .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
            .ok_or_else(|| TestFailure::new(format_args!("expected the cell of word {number}")))
    };
    let first = cell(1)?;
    let at = first.absolute_position();
    let size = first.size();
    let middle = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    app.window().dispatch_event(WindowEvent::PointerPressed { position: middle, button: slint::platform::PointerEventButton::Left });
    app.window().dispatch_event(WindowEvent::PointerReleased { position: middle, button: slint::platform::PointerEventButton::Left });
    paint();
    let mut seen = Vec::new();
    for letter in "abandon ability".chars() {
        let text = slint::SharedString::from(letter.to_string());
        app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text });
        paint();
        seen.push(format!("{}|{}", cell(1)?.accessible_value().unwrap_or_default(), cell(2)?.accessible_value().unwrap_or_default()));
    }
    // the same keys into an ordinary field, to tell the cells from the test's own keys
    let field = ElementHandle::find_by_accessible_label(&app, "New password")
        .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
        .ok_or_else(|| TestFailure::new("expected the password field"))?;
    let fat = field.absolute_position();
    let fsize = field.size();
    let fmiddle = LogicalPosition::new(fat.x + fsize.width / 2., fat.y + fsize.height / 2.);
    app.window().dispatch_event(WindowEvent::PointerPressed { position: fmiddle, button: slint::platform::PointerEventButton::Left });
    app.window().dispatch_event(WindowEvent::PointerReleased { position: fmiddle, button: slint::platform::PointerEventButton::Left });
    paint();
    for letter in "xyz".chars() {
        let text = slint::SharedString::from(letter.to_string());
        app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text });
        paint();
    }
    let typed = field.accessible_value().unwrap_or_default().chars().count();
    assert_eq!(seen.last().map(String::as_str), Some("abandon|ability"), "{seen:?} at {at:?} {size:?}; password field got {typed} at {fat:?}");
    assert_eq!(cell(1)?.accessible_value().as_deref(), Some("abandon"));
    assert_eq!(cell(2)?.accessible_value().as_deref(), Some("ability"));
    app.hide()?;
    Ok(())
}
