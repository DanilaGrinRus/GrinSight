//! 0.5.3: the first-start window, before any wallet exists on the device.

use crate::checked::TestFailure;
use crate::ui::{App, Onboarding};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::WindowAdapter;
use slint::{ComponentHandle, PhysicalSize};

fn press(app: &App, name: &str) -> crate::checked::TestResult<()> {
    ElementHandle::find_by_accessible_label(app, name)
        .find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton | AccessibleRole::Checkbox)))
        .ok_or_else(|| TestFailure::new(format_args!("{name:?} is not in the window")))?
        .invoke_accessible_default_action();
    Ok(())
}

fn shown(app: &App, name: &str) -> bool {
    ElementHandle::find_by_accessible_label(app, name).next().is_some()
}

#[test]
fn phone_starts_with_direct_sync_only_and_remembers_tor() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::phone_starts_with_direct_sync_only_and_remembers_tor")? {
        return Ok(());
    }
    use crate::ui::{Device, ConnectionCheck, SetupStage};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let wizard = app.global::<Onboarding>();
    let check = app.global::<ConnectionCheck>();
    assert!(!wizard.get_chain() && !check.get_setup_chain_tor());
    app.global::<Device>().set_phone(true);
    assert_eq!(wizard.get_mode(), 3);
    assert!(!wizard.get_chain() && !wizard.get_direct() && wizard.get_nostr_tor());
    assert!(!check.get_setup_chain_tor() && wizard.get_sync_now() && !wizard.get_pending());
    app.show()?;
    window.set_size(PhysicalSize::new(390, 1000));
    let paint = || {
        let size = window.size();
        let mut frame = vec![PremultipliedRgbaColor::default(); size.width.saturating_mul(size.height) as usize];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, size.width as usize); });
    };
    wizard.set_open(true);
    wizard.set_step(3);
    paint();
    assert!(shown(&app, "Address payments only"));
    assert!(shown(&app, "This wallet will remember your choice for direct connections. Nodes, relays and services can see your IP. Reset in Settings."));
    wizard.set_pending(true);
    let immediate = crate::first_start_word(&app).ok_or("missing direct setup")?;
    wizard.set_sync_now(false);
    let wait = crate::first_start_word(&app).ok_or("missing deferred setup")?;
    wizard.set_pending(false);
    press(&app, "Tor except GlauxMail")?;
    paint();
    assert!(wizard.get_chain() && !wizard.get_direct());
    wizard.set_pending(true);
    let saved = crate::first_start_word(&app).ok_or("missing setup")?;
    wizard.set_open(false);
    wizard.set_pending(false);
    app.set_has_profile(true);
    app.set_page(0);
    check.set_setup_stage(SetupStage::Sync);
    let direct_notice = |action: &str| format!(
        "!  {action} · Direct sync and Nostr\nTor · Address payments only\n{}", check.get_ip_notice()
    );
    for (phone, width) in [(true, 390), (false, 1100)] {
        app.global::<Device>().set_phone(phone);
        window.set_size(PhysicalSize::new(width, 1000));
        check.set_offer_address_start(false);
        paint();
        assert!(shown(&app, "!  Grin nodes see your IP during direct sync, even after the Tor check."));
        check.set_offer_address_start(true);
        paint();
        assert!(shown(&app, &direct_notice("Start now")));
        press(&app, "Sync the Grin chain through Tor too")?;
        paint();
        assert!(check.get_setup_chain_tor());
        assert!(!shown(&app, &direct_notice("Start now")));
        press(&app, "Sync the Grin chain through Tor too")?;
        assert!(!check.get_setup_chain_tor());
    }
    check.set_setup_stage(SetupStage::Offline);
    check.set_can_resume_direct_sync(true);
    app.set_page(1);
    paint();
    assert!(shown(&app, &direct_notice("Sync directly and check Tor")));
    check.set_offer_address_start(false);
    paint();
    assert!(shown(&app, "!  Sync is paused. If you resume it now, Grin nodes will see your IP during the Tor check."));
    app.hide()?;
    let restored = App::new()?;
    restored.global::<Device>().set_phone(true);
    crate::read_first_start(&restored, &immediate);
    assert!(restored.global::<Onboarding>().get_sync_now());
    crate::read_first_start(&restored, &wait);
    assert!(!restored.global::<Onboarding>().get_sync_now());
    crate::read_first_start(&restored, &saved);
    assert!(restored.global::<Onboarding>().get_chain());
    Ok(())
}

#[test]
fn the_first_start_leads_from_the_greeting_to_creating_a_wallet() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::the_first_start_leads_from_the_greeting_to_creating_a_wallet")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let created = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = created.clone();
    app.on_go_create(move || counted.set(counted.get() + 1));
    app.show()?;
    let onboarding = app.global::<Onboarding>();
    // a narrow window tall enough that the lowest switch is laid out: what is
    // scrolled away keeps its old state until it is drawn
    for (width, height) in [(1100u32, 1000u32), (360, 1600)] {
        window.set_size(PhysicalSize::new(width, height));
        let paint = || {
            let mut frame = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, width as usize); });
        };
        onboarding.set_open(true);
        onboarding.set_pending(false);
        onboarding.set_step(0);
        onboarding.set_mode(0);
        paint();
        press(&app, "Русский")?;
        assert_eq!(app.global::<crate::ui::Settings>().get_language().as_str(), "ru");
        app.global::<crate::ui::Settings>().set_language("en".into());
        press(&app, "Continue")?;
        assert_eq!(onboarding.get_step(), 1);
        paint();

        // one who does not know Grin reads the three cards
        press(&app, "No, tell me")?;
        assert_eq!((onboarding.get_step(), onboarding.get_card()), (2, 0));
        paint();
        assert!(shown(&app, "Grin has no addresses"));
        press(&app, "Next")?;
        paint();
        assert!(shown(&app, "What makes Grin private"));
        press(&app, "Next")?;
        paint();
        assert!(shown(&app, "Three ways to pay"));
        press(&app, "To the setup")?;
        assert_eq!(onboarding.get_step(), 3);
        paint();

        assert!(onboarding.get_chain() && !onboarding.get_sync_now() && onboarding.get_nostr_tor());
        assert!(!shown(&app, "Start loading blocks right away"));
        // Address payments still use Tor, with independent direct sync.
        press(&app, "Address payments only")?;
        paint();
        assert!(!onboarding.get_direct() && !onboarding.get_chain());
        assert!(shown(&app, "Start loading blocks right away"));
        // by service starts with direct blocks and Tor for Nostr
        press(&app, "Choose by service")?;
        paint();
        assert!(!onboarding.get_direct() && !onboarding.get_chain());
        let check = app.global::<crate::ui::ConnectionCheck>();
        check.set_try_direct(false);
        check.set_try_obfs4(false);
        check.set_try_snowflake(false);
        check.set_try_webtunnel(false);
        paint();
        assert!(!check.get_try_any());
        assert!(shown(&app, "!  Tick at least one way."));
        check.set_try_obfs4(true);
        assert!(check.get_try_any());
        press(&app, "Tor except GlauxMail")?;
        paint();
        assert!(!onboarding.get_direct() && onboarding.get_chain());
        assert!(!shown(&app, "Start loading blocks right away"));

        // the contact is published only with a key
        press(&app, "Create a Nostr key: one click")?;
        assert!(!onboarding.get_nostr());
        press(&app, "Create a Nostr key: one click")?;
        press(&app, "Create a wallet")?;
        assert!(!onboarding.get_open() && onboarding.get_pending() && onboarding.get_key_due() && onboarding.get_key_quiet());
        assert!(onboarding.get_answered() && onboarding.get_ways_due());
        // 0.5.3B: then, on a computer, the interface and the card name, before the three ways
        assert!(onboarding.get_interface_due());
        onboarding.set_interface_due(false);
    }
    assert_eq!(created.get(), 2);
    app.hide()?;
    Ok(())
}

#[test]
fn the_new_wallet_asks_the_interface_first_and_switches_it_at_once() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::the_new_wallet_asks_the_interface_first_and_switches_it_at_once")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(1100, 760));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1100 * 760];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, 1100); });
    };
    let onboarding = app.global::<Onboarding>();
    onboarding.set_interface_due(true);
    onboarding.set_ways_due(true);
    app.set_page(1);
    app.set_sheet(0);
    paint();
    assert!(shown(&app, "My contact card"));
    assert!(!shown(&app, "Three ways to pay"));
    assert!(!shown(&app, "Classic") && !shown(&app, "Adaptive"));
    press(&app, "Done")?;
    paint();
    assert!(!onboarding.get_interface_due());
    assert!(shown(&app, "Three ways to pay"));
    app.hide()?;
    Ok(())
}

#[test]
fn the_new_wallet_shows_the_three_ways_once_with_its_own_state() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::the_new_wallet_shows_the_three_ways_once_with_its_own_state")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let keys = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = keys.clone();
    app.on_make_identity(move || counted.set(counted.get() + 1));
    app.show()?;
    window.set_size(PhysicalSize::new(1100, 760));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1100 * 760];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, 1100); });
    };
    let onboarding = app.global::<Onboarding>();
    onboarding.set_ways_due(true);
    app.set_address_full("grin1example".into());
    app.set_page(1);
    app.set_sheet(0);
    paint();
    // no key yet: the first way offers to make it, and the window stays
    assert!(shown(&app, "Three ways to pay"));
    press(&app, "Create a Nostr key")?;
    assert_eq!(keys.get(), 1);
    assert!(onboarding.get_ways_due());
    // the second way opens the wallet's own key and closes for good
    press(&app, "My key and QR code")?;
    paint();
    assert_eq!(app.get_sheet(), 4);
    assert!(!onboarding.get_ways_due());
    app.set_sheet(0);
    paint();
    assert!(!shown(&app, "My key and QR code"));
    app.hide()?;
    Ok(())
}

#[test]
fn ways_footer_stays_above_phone_navigation() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::ways_footer_stays_above_phone_navigation")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Device>().set_phone(true);
    app.show()?;
    let onboarding = app.global::<Onboarding>();
    onboarding.set_answered(true);
    onboarding.set_ways_due(true);
    app.set_page(1);
    app.set_sheet(0);

    // Exercise the same inset setter as the Android adapter, including a
    // switch from three-button to gesture navigation while the sheet is open.
    let inner = slint::private_unstable_api::re_exports::WindowInner::from_pub(app.window());
    let mut edges = Default::default();
    inner.set_window_item_safe_area(edges);
    for (width, height, top, bottom, right) in [
        (360u32, 800u32, 28., 48., 0.),
        (360, 800, 28., 20., 0.),
        (800, 360, 24., 0., 48.),
    ] {
        window.set_size(PhysicalSize::new(width, height));
        edges.top = top;
        edges.bottom = bottom;
        edges.right = right;
        inner.set_window_item_safe_area(edges);
        let mut frame = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, width as usize); });
        let done = ElementHandle::find_by_accessible_label(&app, "Got it")
            .find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button)))
            .ok_or("missing ways footer")?;
        let pos = done.absolute_position();
        let size = done.size();
        assert!(size.height > 0. && pos.y >= top && pos.y + size.height <= height as f32 - bottom);
        assert!(size.width > 0. && pos.x >= 0. && pos.x + size.width <= width as f32 - right);
    }
    press(&app, "Got it")?;
    assert!(!onboarding.get_ways_due());
    app.hide()?;
    Ok(())
}

#[test]
fn the_name_in_the_header_renames_the_wallet() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::the_name_in_the_header_renames_the_wallet")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let saved = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let kept = saved.clone();
    app.on_rename_wallet(move |name| kept.borrow_mut().push(name.to_string()));
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 800));
    let paint = || {
        let size = window.size();
        let mut frame = vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, size.width as usize); });
    };
    let wallets = app.global::<crate::ui::Wallets>();
    wallets.set_names(crate::model(vec!["".into(), "Savings".into()]));
    app.set_page(1);
    paint();
    // the name stands in the header as a button with a menu
    let name = ElementHandle::find_by_accessible_label(&app, "Savings (1)")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button));
    assert!(name.is_some(), "the name is a button in the header");
    // the phone's header too
    app.global::<crate::ui::Device>().set_phone(true);
    window.set_size(PhysicalSize::new(390, 844));
    paint();
    assert!(ElementHandle::find_by_accessible_label(&app, "Savings (1)")
        .any(|e| e.accessible_role() == Some(AccessibleRole::Button)), "the name is a button on a phone");
    app.global::<crate::ui::Device>().set_phone(false);
    window.set_size(PhysicalSize::new(1280, 800));
    paint();
    wallets.set_renaming(true);
    paint();
    press(&app, "Save the name")?;
    assert_eq!(saved.borrow().as_slice(), ["Savings".to_owned()]);
    assert!(!wallets.get_renaming());
    // a failure keeps the window open with its words
    let weak = app.as_weak();
    app.on_rename_wallet(move |_| {
        if let Some(app) = weak.upgrade() { app.set_sheet_error("The name could not be saved.".into()); }
    });
    wallets.set_renaming(true);
    paint();
    press(&app, "Save the name")?;
    assert!(wallets.get_renaming());
    paint();
    assert!(shown(&app, "The name could not be saved."));
    app.hide()?;
    Ok(())
}

#[test]
fn the_window_says_its_words_in_every_language() {
    let text = include_str!("../ui/onboarding.slint");
    // the language step speaks every language before one is chosen
    for word in ["Продолжить", "Weiter", "Continuer", "继续", "계속", "続ける"] {
        assert!(text.contains(word), "{word}");
    }
    assert!(crate::APP_SLINT.contains("if root.page == 0 && Onboarding.open && !Onboarding.tour: OnboardingWindow"));
}

/// 0.5.3: the header of an open wallet shows the cards and the setup step by
/// step again, in Прибор and in Лента; the cards end in the setup.
#[test]
fn the_header_leads_to_the_cards_and_the_setup_again() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::the_header_leads_to_the_cards_and_the_setup_again")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(1500, 900));
    let paint = || {
        let size = window.size();
        let mut frame = vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, size.width as usize); });
    };
    let welcome = app.global::<crate::ui::Welcome>();
    app.set_page(1);
    app.set_sheet(0);
        paint();
        // the setup step by step, at once; in «Лента» it is in the network center
            press(&app, "Network center")?;
            paint();
        press(&app, "Setup step by step")?;
        assert!(welcome.get_open());
        welcome.set_open(false);
        paint();
        // 0.5.3B: «Getting to know Grin» left the header; the setup stays
        assert!(!shown(&app, "Getting to know Grin"));
        // the first start of a device is not opened on the page of the password by it
        assert_eq!(app.get_page(), 1);
    app.hide()?;
    Ok(())
}

/// 0.5.3: on a computer the contacts open as the address book in a window of
/// its own; a phone keeps its list, and so does a book with no one in it yet.
#[test]
fn the_contacts_open_as_an_address_book_in_a_window_of_its_own() {
    // 0.5.3B: with no contact yet as well
    assert!(crate::APP_SLINT.contains("if n == 914 && !Device.phone { root.address-book(); }"));
    assert!(include_str!("../ui/people.slint").contains("root.open(914)"));
    let book = include_str!("../ui/address-book.slint");
    assert!(book.contains("export component AddressBookWindow inherits Window"));
    assert!(book.contains("Find.matches(c.name, root.search)"), "searched as in the list");
    assert!(book.contains("callback add();"), "a person can be added from it");
    let apart = include_str!("live/apart.rs");
    assert!(apart.contains("super::address_book::close();"), "it goes when the wallet locks");
}

/// 0.5.3: while the chain gauge shows in Лента, the stream still fills the
/// window: its 520 px limit is drawn inside, not set on the column.
#[test]
fn the_stream_fills_a_wide_window_while_the_chain_gauge_shows() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::the_stream_fills_a_wide_window_while_the_chain_gauge_shows")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(1640, 1000));
    let paint = || {
        let size = window.size();
        let mut frame = vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, size.width as usize); });
    };
    app.set_page(1);
    app.set_sheet(0);
    for at in [1.0f32, 0.5] {
        let gauge = app.global::<crate::ui::Gauge>();
        gauge.set_shown(true);
        gauge.set_at(at);
        gauge.set_from("4142853".into());
        gauge.set_to("4144293".into());
        paint();
        let add = ElementHandle::find_by_element_id(&app, "Dashboard::flow-add-contact").next()
            .ok_or_else(|| TestFailure::new("the add-contact button of the people column"))?;
        let right = add.absolute_position().x + add.size().width;
        assert!(right > 1640.0 - 60.0, "gauge at {at}: the people column ends at {right}, not at the window's edge");
    }
    app.hide()?;
    Ok(())
}

/// 0.5.3 (D4): the small window of a new wallet stands over the open one:
/// its form, its words and the question at the end, in a wide window and on
/// a narrow one.
#[test]
fn a_new_wallet_is_made_in_a_small_window_over_the_open_one() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::a_new_wallet_is_made_in_a_small_window_over_the_open_one")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let made = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let seen = made.clone();
    let new = app.global::<crate::ui::NewWallet>();
    new.on_make(move |name, first, _, count, _| seen.borrow_mut().push(format!("{name}/{first}/{count}")));
    app.show()?;
    app.set_page(1);
    for (width, height) in [(1100u32, 760u32), (360, 900)] {
        window.set_size(PhysicalSize::new(width, height));
        let paint = || {
            let mut frame = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, width as usize); });
        };
        new.set_step(0);
        new.set_open(true);
        paint();
        assert!(app.get_secret_on_screen(), "the form of a password is never captured");
        assert!(shown(&app, "Make the wallet"));
        assert!(shown(&app, "I have the words of a wallet"));
        assert!(shown(&app, "12 words") && shown(&app, "18 words") && shown(&app, "24 words"));
        assert!(shown(&app, "Allow a short password"), "0.5.3B: as on the page of a new wallet");
        new.set_words(std::rc::Rc::new(slint::VecModel::from((1..=24).map(|n| slint::SharedString::from(format!("word{n}"))).collect::<Vec<_>>())).into());
        new.set_step(1);
        paint();
        assert!(shown(&app, "I wrote them down"));
        new.set_ask(std::rc::Rc::new(slint::VecModel::from(vec![3, 11, 20])).into());
        new.set_step(2);
        paint();
        assert!(shown(&app, "Word No. 3"));
        new.set_title("Wallet 2".into());
        new.set_step(3);
        paint();
        assert!(shown(&app, "Go to it now") && shown(&app, "Stay here"));
        new.set_open(false);
        paint();
        assert!(!shown(&app, "Stay here"));
    }
    Ok(())
}

/// 0.5.3 (N3): the window of groups: the list, a new group and one group's
/// conversation, wide and narrow.
#[test]
fn groups_are_listed_made_and_read_in_their_window() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::groups_are_listed_made_and_read_in_their_window")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    app.set_page(1);
    let groups = app.global::<crate::ui::Groups>();
    let opened = std::rc::Rc::new(std::cell::Cell::new(-1));
    let seen = opened.clone();
    groups.on_open_group(move |i| seen.set(i));
    for (width, height) in [(1100u32, 760u32), (360, 900)] {
        window.set_size(PhysicalSize::new(width, height));
        let paint = || {
            let mut frame = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut frame, width as usize); });
        };
        groups.set_list(std::rc::Rc::new(slint::VecModel::from(vec![crate::ui::GroupRow { unread: 0, name: "Friends".into(), members: "Ann, Bob".into(), when: "today".into() }])).into());
        groups.set_view(0);
        groups.set_open(true);
        paint();
        assert!(shown(&app, "New group"));
        assert!(shown(&app, "Friends"));
        press(&app, "Friends").ok();
        ElementHandle::find_by_accessible_label(&app, "Friends").next().ok_or("no row")?.invoke_accessible_default_action();
        assert_eq!(opened.get(), 0);
        groups.set_picks(std::rc::Rc::new(slint::VecModel::from(vec![
            crate::ui::PickRow { name: "Ann".into(), picked: false },
            crate::ui::PickRow { name: "Bob".into(), picked: false },
        ])).into());
        groups.set_view(1);
        paint();
        assert!(shown(&app, "Create and send"));
        groups.set_lines(std::rc::Rc::new(slint::VecModel::from(vec![
            crate::ui::GroupLine { token: "".into(), mine: false, notice: false, from: "Ann".into(), text: "hello all".into(), when: "10:00".into(), state: "".into() },
            crate::ui::GroupLine { token: "".into(), mine: true, notice: false, from: "".into(), text: "hi".into(), when: "10:01".into(), state: "sent".into() },
        ])).into());
        groups.set_title("Friends".into());
        groups.set_view(2);
        paint();
        assert!(shown(&app, "Message"));
        groups.set_open(false);
        paint();
        assert!(!shown(&app, "Create and send"));
    }
    Ok(())
}

#[test]
fn setup_separates_network_choices_and_waits_for_consent() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("onboarding_tests::setup_separates_network_choices_and_waits_for_consent")? {
        return Ok(());
    }
    use crate::ui::{ConnectionCheck, Marketplace, Welcome};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(940, 840));
    let paint = || {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        let mut frame = vec![PremultipliedRgbaColor::default(); 940 * 840];
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, 940); });
    };
    let check = app.global::<ConnectionCheck>();
    let welcome = app.global::<Welcome>();
    let market = app.global::<Marketplace>();
    let sent = std::rc::Rc::new(std::cell::Cell::new(None));
    let recorded = sent.clone();
    check.on_set_nostr_direct(move |on, accepted| {
        assert_eq!(on, accepted);
        recorded.set(Some(on));
    });
    app.set_page(1);
    app.set_tor_on(true);
    app.set_nostr_on(true);
    check.set_managed(true);
    check.set_uses_tor(true);
    check.set_sync_over_tor(true);
    welcome.set_open(true);
    welcome.set_step(0);
    let mail = app.global::<crate::ui::Glaux>();
    mail.set_route("i2p".into());
    mail.set_enabled(true);
    paint();
    assert!(shown(&app, "By service · I2P outside Tor"));
    check.set_route_profile(1);
    paint();
    assert!(shown(&app, "By service · I2P outside Tor"));
    check.set_glaux_paused(true);
    paint();
    assert!(!shown(&app, "By service · I2P outside Tor"));
    assert!(shown(&app, "through Tor"));
    mail.set_enabled(false);
    check.set_route_profile(0);
    check.set_glaux_paused(false);
    paint();
    press(&app, "Nostr via Tor")?;
    paint();
    assert_eq!(sent.get(), None);
    press(&app, "Direct connection")?;
    assert_eq!(sent.get(), Some(true));
    assert!(check.get_sync_over_tor());
    check.set_nostr_direct(true);
    paint();
    press(&app, "Nostr via Tor")?;
    assert_eq!(sent.get(), Some(false));
    market.set_board_available(true);
    market.set_board_enabled(true);
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    let modules = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = modules.clone();
    check.on_set_module_route(move |id, direct, accepted| {
        assert_eq!(direct, accepted);
        recorded.borrow_mut().push((id, direct));
    });
    check.set_route_profile(1);
    check.set_available(true);
    market.set_board_route("tor".into());
    market.set_exchange_route("direct".into());
    let owner = app.as_weak();
    market.on_network_center(move |id| {
        if let Some(app) = owner.upgrade() {
            app.global::<Marketplace>().set_center_service(id);
            app.global::<ConnectionCheck>().set_center_open(true);
        }
    });
    welcome.set_step(3);
    paint();
    assert!(modules.borrow().is_empty());
    // Route badges navigate without reconfiguring a service. Changes
    // happen only on the selected row of the main connection map.
    press(&app, "Network center · Classifieds · via Tor")?;
    paint();
    assert!(check.get_center_open() && market.get_center_service() == 5);
    assert!(modules.borrow().is_empty());
    press(&app, "Board · Tor")?;
    paint();
    assert!(modules.borrow().is_empty());
    press(&app, "Board · Direct")?;
    assert_eq!(modules.borrow().as_slice(), &[(5, true)]);
    check.set_center_open(false);
    paint();
    assert!(welcome.get_open() && welcome.get_step() == 3);
    press(&app, "Network center · Exchange · Directly")?;
    paint();
    assert!(check.get_center_open() && market.get_center_service() == 2);
    press(&app, "OrkoSwap · Direct")?;
    paint();
    assert_eq!(modules.borrow().as_slice(), &[(5, true)]);
    press(&app, "OrkoSwap · Tor")?;
    assert_eq!(modules.borrow().as_slice(), &[(5, true), (2, false)]);
    check.set_center_open(false);
    check.set_route_profile(0);
    check.set_exchange_wants_direct(false);
    if let Some(path) = std::env::var_os("GRINSIGHT_ROUTES_SHOT") {
        let dir = std::path::PathBuf::from(path);
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Theme>().set_tint(crate::ui::Tint::Honey);
        check.set_sync_over_tor(false);
        check.set_nostr_direct(false);
        welcome.set_step(0);
        paint();
        crate::snapshot::draw(&window, &dir.join("services.bmp"))?;
        welcome.set_open(false);
        app.set_page(0);
        let setup = app.global::<Onboarding>();
        setup.set_mode(2);
        setup.set_step(3);
        setup.set_open(true);
        paint();
        crate::snapshot::draw(&window, &dir.join("setup.bmp"))?;
    }
    app.hide()?;
    Ok(())
}
