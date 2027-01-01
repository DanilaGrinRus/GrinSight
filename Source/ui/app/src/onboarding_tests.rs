//! The first start, before any wallet exists on the device, and the windows it leads to.

use crate::checked::TestFailure;
use crate::ui::{App, Onboarding};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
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
    crate::package01_tests::own_process!("onboarding_tests::phone_starts_with_direct_sync_only_and_remembers_tor");
    use crate::ui::{Device, ConnectionCheck, SetupStage};
    let window = crate::keys_tests::window()?;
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
    let paint = || { crate::keys_tests::draw(&window); };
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
        "!  {action} · Direct sync and Nostr\nTor · Address payments only\n{}\n{}", check.get_ip_notice(), check.get_services_notice()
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

/// The first start asks for the language and nothing else: then the page of
/// the password stands with its three ways on, none of them in the way.
#[test]
fn the_first_start_asks_for_the_language_alone() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_first_start_asks_for_the_language_alone");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let created = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = created.clone();
    app.on_go_create(move || counted.set(counted.get() + 1));
    app.set_live(true);
    app.set_has_profile(false);
    app.set_page(0);
    app.show()?;
    let onboarding = app.global::<Onboarding>();
    let settings = app.global::<crate::ui::Settings>();
    for (phone, width, height) in [(false, 1100u32, 1000u32), (true, 360, 800)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(PhysicalSize::new(width, height));
        let paint = || { crate::keys_tests::draw(&window); };
        // no language is saved yet
        settings.set_choose_language(true);
        paint();
        for name in ["English", "Русский", "Deutsch", "Français", "简体中文", "한국어", "日本語", "Türkçe", "Español"] {
            assert!(shown(&app, name), "{name} at {width}");
        }
        press(&app, "Русский")?;
        assert!(!settings.get_choose_language());
        assert_eq!(settings.get_language().as_str(), "ru");
        crate::set_language(&app, "en");
        paint();
        assert!(!shown(&app, "Русский") && !onboarding.get_open());

        // one who does not know Grin reads the three cards, and is back
        press(&app, "What is Grin?")?;
        paint();
        assert!(shown(&app, "Grin has no addresses"));
        press(&app, "Next")?;
        paint();
        assert!(shown(&app, "What makes Grin private"));
        press(&app, "Next")?;
        paint();
        assert!(shown(&app, "Three ways to pay"));
        press(&app, "Done")?;
        paint();
        assert!(!onboarding.get_open() && !onboarding.get_tour() && !shown(&app, "Three ways to pay"));
        assert_eq!(app.get_page(), 0);

        // the usual connection is taken, and waits for the first unlock
        onboarding.set_pending(false);
        press(&app, "Create a wallet")?;
        assert!(!onboarding.get_open() && onboarding.get_pending() && onboarding.get_key_due() && onboarding.get_key_quiet());
        assert_eq!(onboarding.get_mode(), onboarding.get_default_mode());
        onboarding.set_key_due(false);
    }
    assert_eq!(created.get(), 2);
    app.hide()?;
    Ok(())
}

/// The cards opened over a wallet close at their end: no other window follows.
#[test]
fn the_cards_over_an_open_wallet_lead_nowhere() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_cards_over_an_open_wallet_lead_nowhere");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(1100, 900));
    app.set_page(1);
    let onboarding = app.global::<Onboarding>();
    for way in ["Done", "Skip the cards", "Close", "Back"] {
        onboarding.set_step(2);
        onboarding.set_card(if way == "Done" { 2 } else { 0 });
        onboarding.set_tour(true);
        onboarding.set_open(true);
        crate::keys_tests::draw(&window);
        press(&app, way)?;
        crate::keys_tests::draw(&window);
        assert!(!onboarding.get_open() && !onboarding.get_tour(), "{way}");
        assert!(!app.global::<crate::ui::Welcome>().get_open(), "{way}");
    }
    app.hide()?;
    Ok(())
}

/// The window of choices behind "Connection" on the page of the password.
#[test]
fn the_connection_is_chosen_before_the_first_wallet() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_connection_is_chosen_before_the_first_wallet");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_has_profile(false);
    app.show()?;
    let onboarding = app.global::<Onboarding>();
    // a narrow window tall enough that the lowest switch is laid out: what is
    // scrolled away keeps its old state until it is drawn
    for (width, height) in [(1100u32, 1000u32), (360, 1600)] {
        window.set_size(PhysicalSize::new(width, height));
        let paint = || { crate::keys_tests::draw(&window); };
        onboarding.set_pending(false);
        onboarding.set_mode(0);
        onboarding.invoke_repeat_setup(false);
        paint();
        assert!(onboarding.get_chain() && onboarding.get_nostr_tor());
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
        check.set_try_meek(false);
        paint();
        assert!(!check.get_try_any());
        assert!(shown(&app, "!  Tick at least one way."));
        check.set_try_obfs4(true);
        assert!(check.get_try_any());
        press(&app, "Tor except GlauxMail")?;
        paint();
        assert!(!onboarding.get_direct() && onboarding.get_chain());
        assert!(!shown(&app, "Start loading blocks right away"));
        press(&app, "Done")?;
        paint();
        assert!(!onboarding.get_open() && onboarding.get_pending() && !onboarding.get_redo());
        // creating the wallet keeps what was chosen
        press(&app, "Create a wallet")?;
        assert!(onboarding.get_pending() && onboarding.get_mode() == 0);
    }
    app.hide()?;
    Ok(())
}

#[test]
fn the_three_ways_stand_with_the_state_of_this_wallet() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_three_ways_stand_with_the_state_of_this_wallet");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let keys = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = keys.clone();
    app.on_make_identity(move || counted.set(counted.get() + 1));
    app.show()?;
    window.set_size(PhysicalSize::new(1100, 760));
    let paint = || { crate::keys_tests::draw(&window); };
    let onboarding = app.global::<Onboarding>();
    onboarding.set_ways_open(true);
    app.set_address_full("grin1example".into());
    app.set_page(1);
    app.set_sheet(0);
    paint();
    // no key yet: the first way offers to make it, and the window stays
    assert!(shown(&app, "Three ways to pay"));
    press(&app, "Create a Nostr key")?;
    assert_eq!(keys.get(), 1);
    assert!(onboarding.get_ways_open());
    // the second way opens the wallet's own key and closes for good
    press(&app, "My key and QR code")?;
    paint();
    assert_eq!(app.get_sheet(), 4);
    assert!(!onboarding.get_ways_open());
    app.set_sheet(0);
    paint();
    assert!(!shown(&app, "My key and QR code"));
    app.hide()?;
    Ok(())
}

#[test]
fn ways_footer_stays_above_phone_navigation() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::ways_footer_stays_above_phone_navigation");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Device>().set_phone(true);
    app.show()?;
    let onboarding = app.global::<Onboarding>();
    onboarding.set_ways_open(true);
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
        crate::keys_tests::draw(&window);
        let done = ElementHandle::find_by_accessible_label(&app, "Got it")
            .find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button)))
            .ok_or("missing ways footer")?;
        let pos = done.absolute_position();
        let size = done.size();
        assert!(size.height > 0. && pos.y >= top && pos.y + size.height <= height as f32 - bottom);
        assert!(size.width > 0. && pos.x >= 0. && pos.x + size.width <= width as f32 - right);
    }
    press(&app, "Got it")?;
    assert!(!onboarding.get_ways_open());
    app.hide()?;
    Ok(())
}

#[test]
fn the_name_in_the_header_renames_the_wallet() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_name_in_the_header_renames_the_wallet");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let saved = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let kept = saved.clone();
    app.on_rename_wallet(move |name| kept.borrow_mut().push(name.to_string()));
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 800));
    let paint = || { crate::keys_tests::draw(&window); };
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

/// The network center of an open wallet opens the setup step by step again.
#[test]
fn the_network_center_leads_to_the_setup_again() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_network_center_leads_to_the_setup_again");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.show()?;
    window.set_size(PhysicalSize::new(1500, 900));
    let paint = || { crate::keys_tests::draw(&window); };
    let welcome = app.global::<crate::ui::Welcome>();
    app.set_page(1);
    app.set_sheet(0);
        paint();
        // the setup step by step, at once; in «Лента» it is in the network center
            crate::package01_tests::open_center_at(&app, crate::ui::CenterPage::Routes);
            paint();
        press(&app, "Setup step by step")?;
        assert!(welcome.get_open());
        welcome.set_open(false);
        paint();
        // «Getting to know Grin» left the header; the setup stays
        assert!(!shown(&app, "Getting to know Grin"));
        // the first start of a device is not opened on the page of the password by it
        assert_eq!(app.get_page(), 1);
    app.hide()?;
    Ok(())
}

/// On a computer the contacts open as the address book in a window of
/// its own; a phone keeps its list, and so does a book with no one in it yet.
#[test]
fn the_contacts_open_as_an_address_book_in_a_window_of_its_own() {
    // With no contact yet as well
    assert!(crate::APP_SLINT.contains("if n == 914 && !Device.phone { root.address-book(); }"));
    assert!(include_str!("../ui/people.slint").contains("root.open(914)"));
    let book = include_str!("../ui/address-book.slint");
    assert!(book.contains("export component AddressBookWindow inherits Window"));
    assert!(book.contains("BookList {") && include_str!("../ui/people.slint").contains("BookList {"), "both show the same list");
    assert!(book.contains("callback add();"), "a person can be added from it");
    let apart = include_str!("live/apart.rs");
    assert!(apart.contains("super::address_book::close();"), "it goes when the wallet locks");
}

/// While the chain gauge shows in Лента, the stream still fills the
/// window: its 520 px limit is drawn inside, not set on the column.
#[test]
fn the_stream_fills_a_wide_window_while_the_chain_gauge_shows() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::the_stream_fills_a_wide_window_while_the_chain_gauge_shows");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.show()?;
    window.set_size(PhysicalSize::new(1640, 1000));
    let paint = || { crate::keys_tests::draw(&window); };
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

/// The small window of a new wallet stands over the open one:
/// its form and then at once the question at the end, in a wide window and on
/// a narrow one.
#[test]
fn a_new_wallet_is_made_in_a_small_window_over_the_open_one() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::a_new_wallet_is_made_in_a_small_window_over_the_open_one");
    let window = crate::keys_tests::window()?;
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
        let paint = || { crate::keys_tests::draw(&window); };
        new.set_made(false);
        new.set_open(true);
        paint();
        assert!(app.get_secret_on_screen(), "the form of a password is never captured");
        assert!(shown(&app, "Make the wallet"));
        assert!(shown(&app, "I have the words of a wallet"));
        assert!(!shown(&app, "24 words"), "how many words is asked of one who looks for it");
        // the main screen underneath has a "More" of its own
        ElementHandle::find_by_element_id(&app, "NewWalletSheet::new-wallet-more").next()
            .ok_or("no way to the number of words")?.invoke_accessible_default_action();
        paint();
        assert!(shown(&app, "12 words") && shown(&app, "18 words") && shown(&app, "24 words"));
        assert!(shown(&app, "Allow a short password"), "0.5.3B: as on the page of a new wallet");
        new.set_title("Wallet 2".into());
        new.set_made(true);
        paint();
        assert!(!shown(&app, "Make the wallet"));
        assert!(shown(&app, "Go to it now") && shown(&app, "Stay here"));
        new.set_open(false);
        paint();
        assert!(!shown(&app, "Stay here"));
    }
    Ok(())
}

/// The window of groups: the list, a new group and one group's
/// conversation, wide and narrow.
#[test]
fn groups_are_listed_made_and_read_in_their_window() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("onboarding_tests::groups_are_listed_made_and_read_in_their_window");
    let window = crate::keys_tests::window()?;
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
        let paint = || { crate::keys_tests::draw(&window); };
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
    crate::package01_tests::own_process!("onboarding_tests::setup_separates_network_choices_and_waits_for_consent");
    use crate::ui::{ConnectionCheck, Marketplace, Welcome};
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(940, 840));
    let paint = || crate::keys_tests::paint(&window);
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
            app.global::<crate::ui::Settings>().set_detailed(true);
            app.global::<ConnectionCheck>().set_center_open(true);
        }
    });
    welcome.set_step(3);
    paint();
    assert!(modules.borrow().is_empty());
    // A route badge only asks; the main connection map changes the selected row at once.
    press(&app, "Connection · Classifieds · via Tor")?;
    paint();
    assert!(check.get_reviewing() && !check.get_center_open());
    press(&app, "Cancel")?;
    market.invoke_network_center(5);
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
    market.invoke_network_center(2);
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
