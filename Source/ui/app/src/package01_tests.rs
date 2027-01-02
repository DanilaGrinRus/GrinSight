use crate::checked::{Checked, TestFailure, TestResult};
use crate::ui::{App, ReleaseNews, Settings, Theme, ThemeName};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::WindowEvent;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

// Setting the Rust language also affects unrelated tests in the same process.
pub(crate) fn in_layout_test_process(name: &str) -> Result<bool, Box<dyn std::error::Error>> {
    const CHILD: &str = "GRINSIGHT_LAYOUT_TEST_CASE";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return Ok(true);
    }
    let result = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .output()?;
    assert!(result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{} {}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
    Ok(false)
}

/// Runs the rest of the test in a process of its own: the parent returns from
/// the test here once the child has passed. The name is that of the test.
macro_rules! own_process {
    ($name:expr) => {
        if !$crate::package01_tests::in_layout_test_process($name)? {
            return Ok(());
        }
    };
}
// by path, because some of the test modules are declared before this one
pub(crate) use own_process;

fn element(app: &App, name: &str, role: AccessibleRole) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, name)
        .find(|element| element.accessible_role() == Some(role))
        .ok_or_else(|| TestFailure::new(format_args!("missing {role:?} {name:?}")))
}

/// The first button or choice with this label.
/// The owner's own card on a computer: "More", then its line. `false`: not there.
pub(crate) fn turn_card(app: &App) -> bool {
    let press = |id: &str| ElementHandle::find_by_element_id(app, id).next().map(|it| it.invoke_accessible_default_action()).is_some();
    let opened = press("FlowRail::rail-more");
    slint::platform::update_timers_and_animations();
    let turned = opened && press("Dashboard::more-card");
    slint::platform::update_timers_and_animations();
    turned
}

/// From the first page of the settings to all of their sections.
pub(crate) fn all_settings(app: &App) -> TestResult<()> {
    slint::platform::update_timers_and_animations();
    by_id(app, "SettingsSheet::all-settings")?.invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    Ok(())
}

/// People by name, as the wallet has read them, and the conversation with one of them.
pub(crate) fn people(app: &App, names: &[&str], talk: Option<usize>) {
    let key = |i: usize| slint::SharedString::from(format!("key-{i}"));
    app.set_contacts(crate::model(names.iter().map(|name| crate::ui::Contact { name: (*name).into(), ..Default::default() }).collect()));
    app.global::<crate::ui::ContactRoutes>().set_rows(crate::model((0..names.len())
        .map(|i| crate::ui::ContactEndpoint { key: key(i), nostr: true, available: true, peer: -1, ..Default::default() }).collect()));
    if let Some((i, name)) = talk.and_then(|i| Some((i, names.get(i)?))) {
        app.set_chat_index(i32::try_from(i).unwrap_or(0));
        app.set_chat_name((*name).into());
        app.set_chat_key(key(i));
    }
}

/// The network center, as "More" and the setup open it.
pub(crate) fn open_center(app: &App) {
    app.global::<crate::ui::ConnectionCheck>().set_center_open(true);
}

/// Opens the network center at one of its pages.
pub(crate) fn open_center_at(app: &App, page: crate::ui::CenterPage) {
    open_center(app);
    app.global::<crate::ui::Center>().invoke_go(page);
}

/// A decision that came or went moved the page: for a moment it takes no press.
pub(crate) fn let_it_settle() {
    for _ in 0..9 {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    slint::platform::update_timers_and_animations();
}

pub(crate) fn button(app: &App, name: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, name)
        .find(|item| matches!(item.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton | AccessibleRole::Checkbox)))
        .ok_or_else(|| TestFailure::new(format_args!("missing control {name:?}")))
}

/// The first element with this id.
pub(crate) fn by_id(app: &App, id: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_element_id(app, id).next()
        .ok_or_else(|| TestFailure::new(format_args!("missing {id}")))
}

#[test]
fn phone_signing_requires_a_hold_for_pointer_input() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::Device;
    use slint::platform::PointerEventButton;
    use std::time::Duration;

    own_process!("package01_tests::phone_signing_requires_a_hold_for_pointer_input");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_testnet(true);
    app.set_page(1);
    app.set_sheet(3);
    app.set_sign_total("0.5235".into());
    app.global::<Device>().set_phone(true);
    let calls = Rc::new(Cell::new(0u32));
    let count = calls.clone();
    app.on_sign(move || count.set(count.get().saturating_add(1)));
    app.show()?;
    window.set_size(PhysicalSize::new(360, 720));
    let sign = button(&app, "Confirm and send")?;
    let origin = sign.absolute_position();
    let size = sign.size();
    let position = LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.);
    assert!(size.height >= 52. && position.y < 720.);
    let click = |milliseconds| {
        let key = PointerEventButton::Left;
        app.window().dispatch_event(WindowEvent::PointerPressed { position, button: key });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(milliseconds));
        app.window().dispatch_event(WindowEvent::PointerReleased { position, button: key });
    };
    click(300);
    assert_eq!(calls.get(), 0, "a short press must never sign");
    click(1100);
    assert_eq!(calls.get(), 1, "a one-second hold signs once");
    sign.invoke_accessible_default_action();
    assert_eq!(calls.get(), 2, "screen readers sign without a pointer hold");
    app.set_signing_wait("Waiting for verified tip".into());
    sign.invoke_accessible_default_action();
    assert_eq!(calls.get(), 2, "an unready chain blocks all input methods");
    app.set_signing_wait("".into());
    app.global::<Device>().set_phone(false);
    window.set_size(PhysicalSize::new(1280, 800));
    button(&app, "Confirm and send")?.mock_single_click(PointerEventButton::Left);
    assert_eq!(calls.get(), 3, "desktop signing still uses one click");
    app.hide()?;
    Ok(())
}

#[test]
fn one_output_enables_the_move_review() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::one_output_enables_the_move_review");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_testnet(true);
    app.set_page(1);
    app.set_sheet(13);
    let calls = Rc::new(Cell::new(0u32));
    let count = calls.clone();
    app.on_collect_picked_ask(move || count.set(count.get().saturating_add(1)));
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 800));
    // 0.5.2B-ref: the move goes to the standard keys m/0/0/n
    let standard = app.global::<crate::ui::StandardKeys>();
    let move_all = || button(&app, "Move to the standard wallet paths (m/0/0/n)");
    assert_eq!(move_all()?.accessible_enabled(), Some(false), "nothing to move");
    // outputs seen only here, but the counter of standard keys is not known yet
    standard.set_hidden(2);
    assert_eq!(move_all()?.accessible_enabled(), Some(false), "not before the counter is known");
    standard.set_ready(true);
    let action = move_all()?;
    assert_eq!(action.accessible_enabled(), Some(true));
    action.invoke_accessible_default_action();
    assert_eq!(calls.get(), 1);
    // a selection is moved as it is
    standard.set_hidden(0);
    app.set_picked_count(1);
    app.set_picked_sum("5.00".into());
    let action = button(&app, "Move the selected to the standard wallet paths (m/0/0/n)")?;
    assert_eq!(action.accessible_enabled(), Some(true));
    action.invoke_accessible_default_action();
    assert_eq!(calls.get(), 2);
    app.hide()?;
    Ok(())
}

#[test]
fn android_verified_update_offers_the_release_page() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::Device;

    own_process!("package01_tests::android_verified_update_offers_the_release_page");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let news = app.global::<ReleaseNews>();
    news.set_available(true);
    news.set_version("0.4.9".into());
    news.set_menu_open(true);
    let opened = Rc::new(Cell::new(None));
    let destination = opened.clone();
    news.on_open_link(move |link| destination.set(Some(link)));
    app.show()?;
    window.set_size(PhysicalSize::new(360, 720));
    assert!(button(&app, "Update").is_err());
    assert!(button(&app, "Install update").is_err());
    button(&app, "Open release page")?.invoke_accessible_default_action();
    assert_eq!(opened.get(), Some(1));
    app.hide()?;
    Ok(())
}

#[test]
fn without_in_app_updates_the_release_page_is_offered() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::Device;

    own_process!("package01_tests::without_in_app_updates_the_release_page_is_offered");
    let window = crate::keys_tests::window()?;
    for phone in [false, true] {
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        app.global::<Device>().set_phone(phone);
        let news = app.global::<ReleaseNews>();
        news.set_available(true);
        news.set_version("0.5.0".into());
        news.set_menu_open(true);
        let opened = Rc::new(Cell::new(None));
        let destination = opened.clone();
        news.on_open_link(move |link| destination.set(Some(link)));
        app.show()?;
        window.set_size(PhysicalSize::new(if phone { 360 } else { 1280 }, 720));
        // nothing is downloaded or installed from inside the program
        assert!(button(&app, "Update").is_err());
        assert!(button(&app, "Install update").is_err());
        button(&app, "Open release page")?.invoke_accessible_default_action();
        assert_eq!(opened.get(), Some(1));
        app.hide()?;
    }
    Ok(())
}

#[test]
fn the_rail_never_prompts_for_an_unavailable_wallet() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::the_rail_never_prompts_for_an_unavailable_wallet");
    let root = tempfile::tempdir()?;
    let first = root.path().join("profile");
    let second = root.path().join("profile-2");
    for dir in [&first, &second] {
        std::fs::create_dir(dir)?;
        std::fs::write(dir.join("profile.json"), br#"{"format":"grinsight-fly-profile","network":"test"}"#)?;
    }
    let mut args = vec!["--profile".into(), first.to_string_lossy().into_owned()];
    crate::wallets::apply(&mut args, false);
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::live::wire_commands(&app);
    app.set_live(true);
    app.set_has_profile(true);
    app.set_page(1);
    let wallets = app.global::<crate::ui::Wallets>();
    let commands = app.global::<crate::ui::Commands>();
    wallets.set_available(true);
    wallets.set_names(crate::model(vec!["".into(), "First".into(), "Second".into()]));
    let rows = |unavailable| crate::model(vec![
        crate::ui::WalletSlot { number: 1, current: true, testnet: true, unavailable: false },
        crate::ui::WalletSlot { number: 2, current: false, testnet: true, unavailable },
    ]);
    wallets.set_list(rows(true));
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 960));
    slint::platform::update_timers_and_animations();
    // the wallets have one place: the menu under the name of the open one
    assert!(button(&app, "Open wallet Second (2)").is_err());
    wallets.set_list(rows(false));
    slint::platform::update_timers_and_animations();
    assert!(button(&app, "Open wallet Second (2)").is_err());
    commands.invoke_ask_switch_wallet(2);
    assert_eq!(commands.get_switch_ask(), 2);
    std::fs::write(second.join("profile.json"), b"{")?;
    let left = Rc::new(Cell::new(false));
    let flag = left.clone();
    app.on_leave(move || flag.set(true));
    commands.invoke_switch_wallet_with(2, "fixture".into());
    assert!(!left.get());
    assert_eq!(commands.get_switch_ask(), 0);
    wallets.set_list(rows(false));
    commands.invoke_ask_switch_wallet(2);
    assert_eq!(commands.get_switch_ask(), 0);
    assert!(!left.get());
    // The stale destination is no longer counted by the chooser or the rail.
    use slint::Model;
    assert_eq!(wallets.get_list().row_count(), 1);
    assert_eq!(wallets.get_unavailable_others().row_data(0), Some(2));
    assert_eq!(wallets.get_current(), 1);
    assert!(second.join("profile.json").is_file());
    app.hide()?;
    Ok(())
}

#[test]
fn changing_the_wallet_discards_the_previous_login() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::changing_the_wallet_discards_the_previous_login");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_has_profile(true);
    let wallets = app.global::<crate::ui::Wallets>();
    wallets.set_available(true);
    wallets.set_names(crate::model(vec!["".into(), "First".into(), "Second".into()]));
    wallets.set_list(crate::model(vec![
        crate::ui::WalletSlot { number: 1, current: true, testnet: true, unavailable: false },
        crate::ui::WalletSlot { number: 2, current: false, testnet: true, unavailable: false },
    ]));
    let picked = Rc::new(Cell::new(0));
    let slot = picked.clone();
    wallets.on_pick(move |number| slot.set(number));
    let submitted = Rc::new(RefCell::new(Vec::new()));
    let lengths = submitted.clone();
    app.on_enter(move |value| lengths.borrow_mut().push(value.len()));
    app.show()?;
    window.set_size(PhysicalSize::new(1100, 900));
    let type_one = || -> TestResult<()> {
        crate::keys_tests::paint(&window);
        let field = element(&app, "Password", AccessibleRole::TextInput)?;
        let at = field.absolute_position();
        let size = field.size();
        let position = LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
        let button = slint::platform::PointerEventButton::Left;
        app.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        app.window().dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
        Ok(())
    };
    type_one()?;
    button(&app, "Unlock")?.invoke_accessible_default_action();
    assert_eq!(submitted.borrow().as_slice(), &[1]);
    app.set_login_error("Previous login failed".into());
    type_one()?;
    // The mock handler does not complete the switch. No stale input may
    // remain while the next host starts, or when opening it fails.
    button(&app, "Second (2) · Testnet")?.invoke_accessible_default_action();
    assert_eq!(picked.get(), 2);
    assert!(app.get_login_error().is_empty());
    let unlock = button(&app, "Unlock")?;
    assert_eq!(unlock.accessible_enabled(), Some(false));
    unlock.invoke_accessible_default_action();
    // The empty password is never submitted. A new keystroke must be
    // the entire next input, not a suffix of the previous wallet's text.
    assert_eq!(submitted.borrow().as_slice(), &[1]);
    type_one()?;
    let unlock = button(&app, "Unlock")?;
    assert_eq!(unlock.accessible_enabled(), Some(true));
    unlock.invoke_accessible_default_action();
    assert_eq!(submitted.borrow().as_slice(), &[1, 1]);
    // A stale second slot stays out of the chooser and appears as a non-actionable
    // diagnostic only when Options is open.
    wallets.set_list(crate::model(vec![
        crate::ui::WalletSlot { number: 1, current: true, testnet: true, unavailable: false },
    ]));
    wallets.set_unavailable_others(crate::model(vec![2]));
    let stale = "Second (2) · This profile is unavailable";
    let warning = || ElementHandle::find_by_accessible_label(&app, stale).next().is_some();
    assert!(!warning());
    assert!(button(&app, "First (1) · Testnet ✓").is_err());
    app.set_options_open(true);
    assert!(warning() && button(&app, stale).is_err());
    app.set_options_open(false);
    assert!(!warning());
    wallets.set_unavailable_others(crate::model(Vec::new()));
    // A lost slot preference must not leave the only usable row unclickable.
    wallets.set_list(crate::model(vec![
        crate::ui::WalletSlot { number: 2, current: false, testnet: true, unavailable: false },
    ]));
    picked.set(0);
    button(&app, "Second (2) · Testnet")?.invoke_accessible_default_action();
    assert_eq!(picked.get(), 2);
    // A stale root requires a deliberate choice before another password.
    app.set_profile_unavailable(true);
    let choice = Rc::new(Cell::new(0));
    let reset = choice.clone();
    app.on_select_profile(move |index| reset.set(index));
    assert!(button(&app, "Unlock").is_err());
    button(&app, "Use the default wallet folder")?.invoke_accessible_default_action();
    assert_eq!(choice.get(), -1);
    app.hide()?;
    Ok(())
}

#[test]
fn phone_login_and_contact_actions_stay_in_their_rows() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::Device;

    own_process!("package01_tests::phone_login_and_contact_actions_stay_in_their_rows");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<Device>().set_phone(true);
    app.set_has_profile(false);
    app.set_options_open(true);
    app.show()?;
    window.set_size(PhysicalSize::new(360, 930));

    let options = button(&app, "Hide options")?;
    let restore = button(&app, "I have the words")?;
    // the two ways to begin are equal cells side by side, over the options
    let create = button(&app, "Create a wallet")?;
    assert_eq!((create.size(), create.absolute_position().y), (restore.size(), restore.absolute_position().y));
    assert!(create.absolute_position().x >= 0. && create.absolute_position().x + create.size().width <= restore.absolute_position().x);
    assert!(restore.absolute_position().x + restore.size().width <= 360.);
    assert!(options.size().height >= 44. && options.absolute_position().y >= restore.absolute_position().y + restore.size().height);
    for label in ["Theme: Aurora", "EN"] {
        let control = button(&app, label)?;
        assert_eq!(control.size().height, 44.);
        assert!(control.absolute_position().y + control.size().height < restore.absolute_position().y);
    }
    // The network is one switch among the options of the page and nowhere
    // else; it is off, and the page says so when it is on
    window.set_size(PhysicalSize::new(360, 1600));
    crate::keys_tests::paint(&window);
    let switch = |name: &str| ElementHandle::find_by_accessible_label(&app, name)
        .find(|item| item.accessible_role() == Some(AccessibleRole::Checkbox))
        .ok_or_else(|| TestFailure::new(format_args!("missing switch {name}")));
    let worthless = "Testnet is for trying things out: its coins are worth nothing.";
    let said = || ElementHandle::find_by_accessible_label(&app, worthless).count();
    assert!(!app.get_testnet() && switch("Testnet")?.accessible_checked() == Some(false));
    let quiet = said();
    switch("Testnet")?.invoke_accessible_default_action();
    crate::keys_tests::paint(&window);
    assert!(app.get_testnet() && switch("Testnet")?.accessible_checked() == Some(true));
    assert!(said() > quiet, "the page says that the coins are worth nothing");
    switch("Testnet")?.invoke_accessible_default_action();
    assert!(!app.get_testnet());
    assert!(ElementHandle::find_by_accessible_label(&app, "Mainnet").next().is_none(), "no second name to mix up");
    // Tor is turned off by one switch, without the window of choices
    let setup = app.global::<crate::ui::Onboarding>();
    assert!(!setup.get_direct());
    switch("Do not use Tor")?.invoke_accessible_default_action();
    crate::keys_tests::paint(&window);
    assert!(setup.get_direct() && setup.get_pending() && !setup.get_redo() && !setup.get_open());
    assert_eq!(switch("Do not use Tor")?.accessible_checked(), Some(true));
    assert!(button(&app, "Connection").is_err() && button(&app, "Tor bridges").is_err(), "nothing about Tor is asked then");
    switch("Do not use Tor")?.invoke_accessible_default_action();
    crate::keys_tests::paint(&window);
    assert!(!setup.get_direct());
    assert_eq!(setup.get_mode(), setup.get_default_mode());
    // a wallet that exists takes the switch at its next unlock, and only a change of it
    setup.invoke_without_tor(true, true, 1);
    assert!(setup.get_direct() && setup.get_pending() && setup.get_redo());
    setup.invoke_without_tor(false, true, 1);
    assert!(!setup.get_direct() && !setup.get_pending() && !setup.get_redo());
    // "Tor is blocked here" outlives the switch
    app.global::<crate::ui::ConnectionCheck>().set_blocked(true);
    app.global::<crate::ui::ConnectionCheck>().set_direct_active(true);
    setup.invoke_without_tor(false, true, 1);
    assert!(setup.get_pending() && setup.get_bridges() && !setup.get_direct());
    app.global::<crate::ui::ConnectionCheck>().set_blocked(false);
    app.global::<crate::ui::ConnectionCheck>().set_direct_active(false);
    setup.set_pending(false);
    setup.set_redo(false);
    setup.set_bridges(false);
    window.set_size(PhysicalSize::new(360, 930));
    crate::keys_tests::paint(&window);
    button(&app, "Connection")?.invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    assert!(setup.get_open() && setup.get_setup_only() && setup.get_step() == 3, "the window of the connection: open {} only {} step {}", setup.get_open(), setup.get_setup_only(), setup.get_step());
    setup.set_setup_only(false);
    setup.set_open(false);
    window.set_size(PhysicalSize::new(360, 930));

    crate::fill_sample(&app);
    app.set_page(1);
    app.set_sheet(14);
    crate::keys_tests::paint(&window);
    assert!(ElementHandle::find_by_element_id(&app, "ContactsSheet::contact-row").next().is_none(), "people are listed in one place");
    button(&app, "Save the book")?;
    app.hide()?;
    Ok(())
}

#[test]
fn dashboard_help_sits_by_settings_and_opens_the_walkthrough() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::dashboard_help_sits_by_settings_and_opens_the_walkthrough");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.set_page(1);
    app.set_app_version("v0.4.8".into());
    app.global::<ReleaseNews>().set_version("0.4.9".into());
    app.show()?;
    let guide = app.global::<crate::ui::WalletGuideData>();
    for width in [360u16, 900, 1280] {
        window.set_size(PhysicalSize::new(u32::from(width), 640));
        app.global::<crate::ui::Device>().set_phone(width < 760);
        app.set_phone_tab(if width < 760 { 3 } else { 0 });
        slint::platform::update_timers_and_animations();
        let control = if width < 760 { by_id(&app, "PhoneMore::help-row")? } else { { by_id(&app, "FlowRail::rail-more")?.invoke_accessible_default_action(); slint::platform::update_timers_and_animations(); by_id(&app, "Dashboard::more-help")? } };
        let x = control.absolute_position().x;
        assert!(x >= 0. && x + control.size().width <= f32::from(width));
        if width >= 760 {
            // the settings are in the rail alone; the lock closes the row of the header
            let lock = by_id(&app, "WalletActions::lock-action")?;
            assert!(lock.absolute_position().x + lock.size().width <= f32::from(width));
            assert_eq!(ElementHandle::find_by_accessible_label(&app, "Settings").filter(|it| it.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)).count(), 1);
        }
        control.invoke_accessible_default_action();
        assert!(guide.get_open());
        // Questions, each with an answer; the shown ones have a title
        use slint::Model;
        let topics: Vec<_> = guide.get_topics().iter().filter(|t| t.shown).collect();
        assert!(topics.len() >= 10);
        assert!(topics.iter().all(|t| !t.title.is_empty() && !t.answer.is_empty()));
        let panel = by_id(&app, "WalletGuide::guide-card")?;
        let dismiss = by_id(&app, "WalletGuide::guide-close")?;
        assert!(panel.size().width <= f32::from(width) - 24.);
        assert!(dismiss.absolute_position().y + dismiss.size().height <= 640.);
        dismiss.invoke_accessible_default_action();
        assert!(!guide.get_open());
        assert_eq!(app.get_page(), 1);
    }
    app.hide()?;
    Ok(())
}

#[test]
fn the_till_and_the_miners_have_tiles_that_turn_them_on() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::the_till_and_the_miners_have_tiles_that_turn_them_on");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let settings = app.global::<crate::ui::Settings>();
    let saved = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = saved.clone();
    settings.on_save(move || { count.set(count.get() + 1); true });
    settings.set_rail_open(true);
    for (width, phone) in [(1280, false), (360, true)] {
        app.global::<crate::ui::Device>().set_phone(phone);
        window.set_size(PhysicalSize::new(width, 900));
        settings.set_till_enabled(false);
        settings.set_miner_enabled(false);
        app.set_sheet(0);
        slint::platform::update_timers_and_animations();
        let tiles = || ElementHandle::find_by_element_id(&app, "HomeTiles::mode-tile").collect::<Vec<_>>();
        assert!(tiles().is_empty(), "off: nothing of them on the main screen");
        for (name, sheet) in [("Point of sale", 29), ("For miners", 30)] {
            app.set_sheet(16);
            all_settings(&app)?;
            slint::platform::update_timers_and_animations();
            let row = || ElementHandle::find_by_element_id(&app, "SettingsSheet::home-tile")
                .find(|e| e.accessible_label().is_some_and(|l| l == name)).checked();
            assert_eq!(row()?.accessible_checked(), Some(false));
            row()?.invoke_accessible_default_action();
            slint::platform::update_timers_and_animations();
            assert_eq!(row()?.accessible_checked(), Some(true));
            assert_eq!(if sheet == 29 { settings.get_till_enabled() } else { settings.get_miner_enabled() }, true);
            app.set_sheet(0);
            slint::platform::update_timers_and_animations();
            // on a computer the tiles stand under the card of the owner
            if !phone && tiles().is_empty() { assert!(turn_card(&app)); }
            tiles().last().checked()?.invoke_accessible_default_action();
            slint::platform::update_timers_and_animations();
            assert_eq!(app.get_sheet(), sheet);
        }
    }
    assert_eq!(saved.get(), 4);
    app.hide()?;
    Ok(())
}

#[test]
fn hiding_the_people_tile_closes_the_open_conversation() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::hiding_the_people_tile_closes_the_open_conversation");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 900));
    slint::platform::update_timers_and_animations();
    let closed = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = closed.clone();
    app.on_chat_closed(move || count.set(count.get() + 1));
    let settings = app.global::<crate::ui::Settings>();
    crate::keys_tests::draw(&window);
    // another order of the tiles closes nothing, taking the people off does
    for (tiles, expected) in [([2, 1, 3, 4, 7, 8], 0), ([-2, 1, 3, 4, 7, 8], 1), ([1, -2, 3, 4, 7, 8], 1), ([1, 2, 3, 4, 7, 8], 1)] {
        settings.set_home_tiles(crate::model(tiles.to_vec()));
        slint::platform::update_timers_and_animations();
        crate::keys_tests::draw(&window);
        slint::platform::update_timers_and_animations();
        assert_eq!(closed.get(), expected, "{tiles:?}");
    }
    app.hide()?;
    Ok(())
}

/// A payment that asks is the first line of the feed, under the two main
/// buttons, and a person who asks is the first of the people. Neither moves the
/// money or the buttons, and nothing lies over the page.
#[test]
fn a_question_stands_where_it_belongs_with_its_answers() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::a_question_stands_where_it_belongs_with_its_answers");
    use i_slint_backend_testing::ElementHandle;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::people_filter::wire(&app);
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let done = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    app.global::<crate::ui::Decisions>().on_act({ let done = done.clone(); move |i, yes| done.borrow_mut().push((i, yes)) });
    let people = app.global::<crate::ui::People>();
    let ask = |who: &str, what: &str, person: bool| crate::ui::Waiting {
        who: who.into(), what: what.into(), action: "Accept".into(), second: "Decline".into(), token: who.into(), person, ..Default::default()
    };
    let seen = |label: &str| ElementHandle::find_by_accessible_label(&app, label).find(|e| e.size().height > 1.);
    for width in [360, 1280] {
        window.set_size(PhysicalSize::new(width, 900));
        people.set_open(false);
        app.set_waiting(crate::model(Vec::new()));
        crate::keys_tests::paint(&window);
        let_it_settle();
        let place = || Ok::<_, TestFailure>(button(&app, "Send")?.absolute_position());
        let still = place()?;
        assert!(seen("Decline: Anna").is_none(), "{width}");
        app.set_waiting(crate::model(vec![ask("Anna", "sent you 5 GRIN", false), ask("Boris", "wants to add you", true)]));
        crate::keys_tests::paint(&window);
        assert_eq!((place()?.x, place()?.y), (still.x, still.y), "{width}: a question does not move the main buttons");
        let line = seen("sent you 5 GRIN").ok_or_else(|| format!("{width}: the question is not shown"))?;
        assert!(line.absolute_position().y > still.y, "{width}: under the buttons");
        assert!(seen("wants to add you").is_none(), "{width}: a person is no payment");
        let_it_settle();
        seen("Accept: Anna").ok_or("no yes")?.invoke_accessible_default_action();
        assert_eq!(done.take(), [(0, true)], "{width}: one press");
        // a refusal is asked about, and goes only after that
        seen("Decline: Anna").ok_or("no way to refuse")?.invoke_accessible_default_action();
        crate::keys_tests::paint(&window);
        assert!(done.borrow().is_empty() && seen("Decline?").is_some(), "{width}");
        // the question never passes to the line that takes the place
        app.set_waiting(crate::model(vec![ask("Vera", "sent you 7 GRIN", false), ask("Boris", "wants to add you", true)]));
        crate::keys_tests::paint(&window);
        assert!(seen("Decline?").is_none() && seen("sent you 7 GRIN").is_some(), "{width}");
        people.set_tab(0);
        people.set_open(true);
        crate::keys_tests::paint(&window);
        seen("wants to add you").ok_or("the person is not first of the people")?;
        let_it_settle();
        let yes = ElementHandle::find_by_element_id(&app, "DecisionAnswers::decision-yes").last().ok_or("no yes at the people")?;
        yes.invoke_accessible_default_action();
        assert_eq!(done.take(), [(1, true)], "{width}: the line answers for itself");
    }
    app.hide()?;
    Ok(())
}

#[test]
fn help_leads_to_the_till_and_the_miner_section() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::help_leads_to_the_till_and_the_miner_section");
    use slint::Model;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 800));
    let guide = app.global::<crate::ui::WalletGuideData>();
    let settings = app.global::<crate::ui::Settings>();
    for (title, on_sheet, switch) in [("Point of sale", 29, "Turn on point of sale mode"), ("For miners", 30, "Show the page of miner payouts")] {
        let topic = guide.get_topics().iter().position(|t| t.title == title && t.shown).checked()?;
        for on in [false, true] {
            settings.set_till_enabled(on);
            settings.set_miner_enabled(on);
            guide.set_chosen(i32::try_from(topic)?);
            guide.set_open(true);
            slint::platform::update_timers_and_animations();
            by_id(&app, "TopicAnswer::guide-show")?.invoke_accessible_default_action();
            slint::platform::update_timers_and_animations();
            assert!(!guide.get_open());
            // off: the page of settings that holds the switch; on: the place itself
            assert_eq!(app.get_sheet(), if on { on_sheet } else { 16 });
            if !on {
                assert!(ElementHandle::find_by_accessible_label(&app, switch).next().is_some(), "{switch}");
            }
            app.set_sheet(0);
            slint::platform::update_timers_and_animations();
        }
    }
    app.hide()?;
    Ok(())
}

#[test]
fn output_rescan_is_by_the_balance_and_requires_confirmation() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::output_rescan_is_by_the_balance_and_requires_confirmation");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    app.global::<crate::ui::Settings>().set_rail_open(true);
    for width in [360u16, 1280] {
        window.set_size(PhysicalSize::new(u32::from(width), 800));
        if width == 360 { by_id(&app, "PhoneBalance::my-details")?.invoke_accessible_default_action(); }
        for language in ["en", "ru", "de", "fr", "ja", "ko", "zh", "tr", "es"] {
            crate::set_language(&app, language);
            app.global::<crate::ui::Settings>().set_rail_open(true);
            let action = by_id(&app, "BalanceTools::scan")?;
            let x = action.absolute_position().x;
            assert!(x >= 0. && x + action.size().width <= f32::from(width), "{language} at {width}px");
        }
    }
    crate::set_language(&app, "en");
    let started = Rc::new(Cell::new(0u32));
    let observed = started.clone();
    let weak = app.as_weak();
    app.on_rescan_outputs(move || {
        observed.set(observed.get().saturating_add(1));
        if let Some(app) = weak.upgrade() {
            app.set_search_submitting(true);
        }
    });
    app.global::<crate::ui::Settings>().set_rail_open(true);
    let offered = || ElementHandle::find_by_accessible_label(&app, "Find coins").count();
    let on_the_page = offered();
    assert!(on_the_page > 0);
    app.set_sheet(16);
    all_settings(&app)?;
    button(&app, "Recovery")?.invoke_accessible_default_action();
    assert_eq!(offered(), on_the_page, "the main page alone has it");
    app.set_sheet(0);
    by_id(&app, "BalanceTools::scan")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 22);
    assert_eq!(started.get(), 0);
    app.set_live(false);
    let offline = by_id(&app, "OutputScanSheet::start-scan")?;
    assert_eq!(offline.accessible_enabled(), Some(false));
    offline.invoke_accessible_default_action();
    assert_eq!(started.get(), 0);
    app.set_live(true);
    app.set_checkpoint_file_action(2);
    let start = by_id(&app, "OutputScanSheet::start-scan")?;
    assert_eq!(start.accessible_enabled(), Some(false));
    start.invoke_accessible_default_action();
    assert_eq!(started.get(), 0);
    app.set_checkpoint_file_action(0);
    start.invoke_accessible_default_action();
    start.invoke_accessible_default_action();
    assert_eq!(started.get(), 1);
    app.set_search_submitting(false);
    app.set_search_active(true);
    assert!(by_id(&app, "OutputScanSheet::start-scan").is_err());
    by_id(&app, "OutputScanSheet::scan-details")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 15);
    assert_eq!(app.get_page(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn recovery_keeps_the_message_key_and_the_contact_book() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::recovery_keeps_the_message_key_and_the_contact_book");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_identity_made(true);
    app.set_page(1);
    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.set_sheet(16);
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 960));
    all_settings(&app)?;
    button(&app, "Recovery")?.invoke_accessible_default_action();
    // The checkpoint tools of earlier versions are gone
    for gone in ["Make a starting point", "Choose a comparison point", "Save checkpoint to one file…",
        "Return to the release checkpoint", "Verify from the first block myself"] {
        assert!(button(&app, gone).is_err(), "{gone} is still offered");
    }
    assert!(button(&app, "Message key").is_err());
    button(&app, "Other copies")?.invoke_accessible_default_action();
    // the book is saved and brought back in its own window
    assert!(button(&app, "Save the contact book…").is_err());
    button(&app, "Address book")?;
    // the message key moved here from "Password and words"
    crate::keys_tests::draw(&window);
    button(&app, "Message key")?.invoke_accessible_default_action();
    crate::keys_tests::draw(&window);
    assert_eq!(app.get_sheet(), 26);
    assert!(app.get_secret_on_screen());
    button(&app, "Show the message key")?;
    button(&app, "Use this key")?;
    button(&app, "Done")?.invoke_accessible_default_action();
    crate::keys_tests::draw(&window);
    assert_eq!(app.get_sheet(), 16, "back to where it was opened from");
    app.set_sheet(7);
    assert!(button(&app, "Show the message key").is_err());
    app.hide()?;
    Ok(())
}

#[test]
fn settings_and_security_scroll_vertically_with_the_close_button_pinned() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::settings_and_security_scroll_vertically_with_the_close_button_pinned");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_page(1);
    app.set_live(true);
    app.set_checkpoint_files_available(true);
    app.global::<ReleaseNews>().set_available(true);
    app.global::<crate::ui::Settings>().set_rail_open(true);
    let path = format!(r"C:\fixture\{}\profile.json", "wallet0".repeat(30));
    app.set_files_path(path.clone().into());
    app.set_guard_path(r"C:\fixture\guard".into());
    app.show()?;
    for language in ["en", "ru", "de", "fr", "ja", "ko", "zh", "tr", "es"] {
        crate::set_language(&app, language);
        for (width, height) in [(1280u16, 704u16), (744, 640), (360, 640)] {
            window.set_size(PhysicalSize::new(u32::from(width), u32::from(height)));
            let paint = || { crate::keys_tests::draw(&window); };
            for (sheet, last_id) in [(16, "SettingsSheet::other-copies"), (7, "SecuritySheet::delete-button")] {
                app.set_sheet(sheet);
                paint();
                if sheet == 16 { all_settings(&app)?; paint(); }
                let panel = by_id(&app, "Sheet::panel")?;
                let scroll = by_id(&app, "Sheet::body-scroll")?;
                let contents = by_id(&app, "Sheet::inner")?;
                let dismiss = by_id(&app, "SheetHeader::dismiss")?;
                let left = panel.absolute_position().x;
                let right = left + panel.size().width;
                let mut close = dismiss.absolute_position();
                assert!(panel.absolute_position().y >= 12. && panel.size().height <= f32::from(height) - 24.);
                let visible_path = ElementHandle::find_by_accessible_label(&app, &path)
                    .find(|el| el.accessible_role() == Some(AccessibleRole::Text));
                for item in [&scroll, &contents, &dismiss].into_iter().chain(visible_path.as_ref()) {
                    let x = item.absolute_position().x;
                    assert!(x >= left && x + item.size().width <= right + 1., "{language}/{width}/{sheet} spills at {x}");
                }
                assert!(close.y + dismiss.size().height <= scroll.absolute_position().y);
                if sheet == 16 {
                    // The colour of Прибор and Language: one row of equal buttons
                    let choices: Vec<_> = ElementHandle::find_by_element_id(&app, "SettingsSheet::tile").collect();
                    assert_eq!(choices.len(), 4);
                    for pair in choices.windows(2) {
                        let (a, b) = (pair.first().checked()?, pair.get(1).checked()?);
                        assert!(a.absolute_position().x + a.size().width <= b.absolute_position().x ||
                                a.absolute_position().y + a.size().height <= b.absolute_position().y);
                    }
                    let theme_position = choices.first().checked()?.absolute_position();
                    if by_id(&app, "SettingsSheet::language-row").is_err() {
                        let v = scroll.absolute_position();
                        app.window().dispatch_event(WindowEvent::PointerScrolled {
                            position: LogicalPosition::new(v.x + 24., v.y + 24.), delta_x: 0., delta_y: -8000.,
                        });
                        paint();
                    }
                    let language_button = by_id(&app, "SettingsSheet::language-row")?;
                    assert!(language_button.absolute_position().x + language_button.size().width <= right);
                    let v = scroll.absolute_position();
                    app.window().dispatch_event(WindowEvent::PointerScrolled {
                        position: LogicalPosition::new(v.x + 24., v.y + 24.), delta_x: 0., delta_y: 8000.,
                    });
                    paint();
                    let categories: Vec<_> = ElementHandle::find_by_element_id(&app, "SettingsSheet::category-button").collect();
                    assert_eq!(categories.len(), 6);
                    for category in &categories {
                        let x = category.absolute_position().x;
                        assert!(x >= left && x + category.size().width <= right + 1.);
                    }
                    let appearance = categories.first().ok_or_else(|| TestFailure::new("missing Appearance category"))?;
                    if width >= 670 {
                        assert!(appearance.absolute_position().x + appearance.size().width <= theme_position.x);
                    } else {
                        assert!(appearance.absolute_position().y + appearance.size().height <= theme_position.y);
                    }
                    let recovery = categories.get(4).ok_or_else(|| TestFailure::new("missing Recovery category"))?;
                    recovery.invoke_accessible_default_action();
                    paint();
                    assert_eq!(recovery.accessible_checked(), Some(true));
                    by_id(&app, "SettingsSheet::other-copies")?.invoke_accessible_default_action();
                    paint();
                    assert!(by_id(&app, "SettingsSheet::tile").is_err());
                    close = dismiss.absolute_position();
                } else {
                    let first = by_id(&app, "SecuritySheet::new-password")?.absolute_position();
                    let second = by_id(&app, "SecuritySheet::repeat-password")?.absolute_position();
                    if width >= 520 {
                        assert!(second.x > first.x && (second.y - first.y).abs() < 1.);
                    } else {
                        assert!((second.x - first.x).abs() < 1. && second.y > first.y);
                    }
                    assert!(by_id(&app, last_id).is_err());
                    for section in ["name", "words", "files", "remove"] {
                        by_id(&app, &format!("SecuritySheet::{section}-section"))?.invoke_accessible_default_action();
                        paint();
                        assert!(by_id(&app, "SecuritySheet::new-password").is_err());
                        assert_eq!(by_id(&app, last_id).is_ok(), section == "remove");
                    }
                    close = dismiss.absolute_position();
                }
                let viewport = scroll.absolute_position();
                let wheel = |delta_x, delta_y| {
                    app.window().dispatch_event(WindowEvent::PointerScrolled {
                        position: LogicalPosition::new(viewport.x + 24., viewport.y + 24.),
                        delta_x,
                        delta_y,
                    });
                    paint();
                };
                let before = contents.absolute_position();
                wheel(-1000., 0.);
                assert_eq!(contents.absolute_position(), before, "{language}/{width}/{sheet} moved horizontally");
                wheel(0., -8000.);
                let last = by_id(&app, last_id)?;
                let end = last.absolute_position();
                assert!(end.y >= viewport.y && end.y + last.size().height <= viewport.y + scroll.size().height + 1., "{language}/{width}/{sheet} cannot reach its last action");
                assert!(end.x >= left && end.x + last.size().width <= right + 1.);
                assert_eq!(dismiss.absolute_position(), close);
                dismiss.invoke_accessible_default_action();
                assert_eq!(app.get_sheet(), 0);
            }
        }
    }
    crate::set_language(&app, "en");
    window.set_size(PhysicalSize::new(1280, 1100));
    app.set_sheet(16);
    let theme = app.global::<Theme>();
    // Прибор is the only theme; the choice is its colour
    theme.set_name(ThemeName::Instrument);
    theme.set_tint(crate::ui::Tint::Aurora);
    let saves = Rc::new(Cell::new(0u32));
    let observed = saves.clone();
    let settings = app.global::<Settings>();
    settings.on_save(move || {
        observed.set(observed.get().saturating_add(1));
        true
    });
    all_settings(&app)?;
    by_id(&app, "SettingsSheet::tile")?;
    ElementHandle::find_by_element_id(&app, "SettingsSheet::tile").nth(1).checked()?.invoke_accessible_default_action();
    assert_eq!((theme.get_name(), theme.get_tint()), (ThemeName::Instrument, crate::ui::Tint::Forest));
    by_id(&app, "SettingsSheet::language-row")?.invoke_accessible_default_action();
    assert!(settings.get_choose_language());
    button(&app, "Français")?.invoke_accessible_default_action();
    assert!(!settings.get_choose_language());
    assert_eq!(settings.get_language().as_str(), "fr");
    assert_eq!(app.get_sheet(), 16);
    assert_eq!(saves.get(), 2);
    app.hide()?;
    Ok(())
}

#[test]
fn settings_from_wallet_chat_and_history_offer_security_bridges_and_paths() -> Result<(), Box<dyn std::error::Error>> {
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 960));
    let weak = app.as_weak();
    app.on_open_tor(move || {
        if let Some(app) = weak.upgrade() {
            app.set_sheet(12);
        }
    });
    app.set_live(true);
    app.set_checkpoint_files_available(true);
    app.set_files_path(r"C:\sample\wallet".into());
    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.set_guard_path(r"C:\sample\guard".into());
    // from a conversation the way to the settings is back to the wallet
    for page in [1] {
        app.set_page(page);
        button(&app, "Settings")?.invoke_accessible_default_action();
    all_settings(&app)?;
        button(&app, "Security")?.invoke_accessible_default_action();
        button(&app, "Check files")?;
        for path in [r"C:\sample\wallet", r"C:\sample\guard"] {
            element(&app, path, AccessibleRole::Text)?;
        }
        assert!(ElementHandle::find_by_accessible_label(&app, "Copy")
            .filter(|item| item.accessible_role() == Some(AccessibleRole::Button)).count() >= 2);
        button(&app, "Password and words")?.invoke_accessible_default_action();
        button(&app, "Show the recovery words")?.invoke_accessible_default_action();
        button(&app, "Show the words")?;
        button(&app, "Close")?.invoke_accessible_default_action();
        button(&app, "Settings")?.invoke_accessible_default_action();
    all_settings(&app)?;
        button(&app, "Connection")?.invoke_accessible_default_action();
        for gone in ["Tor bridges", "Nostr relays", "Sync log", "GlauxMail settings"] {
            assert!(button(&app, gone).is_err(), "{gone} is set in the network center");
        }
        by_id(&app, "SettingsSheet::center-row")?.invoke_accessible_default_action();
        let center = app.global::<crate::ui::ConnectionCheck>();
        assert_eq!((app.get_sheet(), app.get_page(), center.get_center_open()), (0, 1, true));
        center.set_center_open(false);
    }
    app.hide()?;
    Ok(())
}

#[test]
fn connection_check_keeps_the_underlying_settings_visible_after_stop() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ConnectionCheck, ConnectionStage, Device};
    own_process!("package01_tests::connection_check_keeps_the_underlying_settings_visible_after_stop");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_live(true);
    app.show()?;
    window.set_size(PhysicalSize::new(320, 700));
    app.global::<Device>().set_phone(true);
    let check = app.global::<ConnectionCheck>();
    check.set_available(true);
    let weak = app.as_weak();
    check.on_begin(move || {
        if let Some(app) = weak.upgrade() {
            let check = app.global::<ConnectionCheck>();
            check.set_open(true);
            check.set_stage(ConnectionStage::Running);
            check.set_attempt("Trying: obfs4 bridges".into());
        }
    });
    let weak = app.as_weak();
    check.on_stop(move || {
        if let Some(app) = weak.upgrade() {
            app.global::<ConnectionCheck>().set_open(false);
        }
    });

    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.set_sheet(16);
    all_settings(&app)?;
    // the page under the settings has a way named the same: the one of the settings is drawn last
    ElementHandle::find_by_accessible_label(&app, "Connection")
        .filter(|item| matches!(item.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton)))
        .last()
        .ok_or_else(|| TestFailure::new("missing control \"Connection\""))?
        .invoke_accessible_default_action();
    check.invoke_begin();
    assert!(check.get_open());
    for action in ["Skip this way", "Stop"] {
        let control = button(&app, action)?;
        let left = control.absolute_position().x;
        assert!(left >= 0. && left + control.size().width <= 320.);
    }
    button(&app, "Stop")?.invoke_accessible_default_action();
    assert!(!check.get_open());
    assert_eq!(app.get_sheet(), 16);
    by_id(&app, "SettingsSheet::center-row")?;
    app.hide()?;
    Ok(())
}

#[test]
fn package01_header_fits_on_three_pages_in_each_language() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::package01_header_fits_on_three_pages_in_each_language");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_app_version("v0.4.8".into());
    app.show()?;
    let news = app.global::<ReleaseNews>();
    news.set_available(true);
    for (language, label, current_menu) in [
        ("en", "Update available", "Updates"),
        ("ru", "Доступно обновление", "Обновления"),
        ("de", "Update verfügbar", "Updates"),
        ("fr", "Mise à jour disponible", "Mises à jour"),
        ("zh", "有可用更新", "更新"),
        ("ko", "업데이트 가능", "업데이트"),
        ("ja", "更新があります", "更新"),
    ] {
        crate::set_language(&app, language);
        for width in [1280u16, 700, 360] {
            window.set_size(PhysicalSize::new(width.into(), 720));
            // a conversation has the person in its head, not the program
            for page in [1] {
                app.set_page(page);
                news.set_version("".into());
                assert!(ElementHandle::find_by_accessible_label(&app, label).next().is_none());
                let current = button(&app, current_menu)?;
                let left = current.absolute_position().x;
                let right = left + current.size().width;
                assert!(left >= 0. && right <= f32::from(width), "{language}/{page}/{width}: {left}..{right}");
                // A wide Прибор has the updates in its strip below
                let below = page == 1;
                assert!(below || current.absolute_position().y < 96.);
                current.invoke_accessible_default_action();
                assert!(news.get_menu_open());
                news.set_menu_open(false);

                news.set_version("0.4.9".into());
                assert!(ElementHandle::find_by_accessible_label(&app, current_menu).next().is_none());
                let update = button(&app, label)?;
                let version = element(&app, "v0.4.8", AccessibleRole::Text)?;
                for item in [update, version] {
                    let left = item.absolute_position().x;
                    let right = left + item.size().width;
                    assert!(left >= 0. && right <= f32::from(width), "{language}/{page}/{width}: {left}..{right}");
                    assert!(below || item.absolute_position().y < 96.);
                }
            }
        }
    }
    app.hide()?;
    Ok(())
}

#[test]
fn update_menu_links_are_clickable_and_installation_is_disabled() -> Result<(), Box<dyn std::error::Error>> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clipboard = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(crate::keys_tests::WithClipboard {
        window: window.clone(),
        held: clipboard.clone(),
    }))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_app_version("v0.4.8".into());
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 960));
    let news = app.global::<ReleaseNews>();
    news.set_version("0.4.9".into());
    let telegram = "https://example.test/telegram";
    let newest_release = "https://example.test/releases/v0.4.9";
    let website = "https://example.test/en";
    let default_site = "https://example.test";
    news.set_telegram_url(telegram.into());
    news.set_github_url(newest_release.into());
    news.set_site_en_url(website.into());
    news.set_site_url(default_site.into());
    let destination = Rc::new(Cell::new(None));
    let requested = destination.clone();
    news.on_open_link(move |index| requested.set(Some(index)));
    button(&app, "Update available")?.invoke_accessible_default_action();
    assert!(news.get_menu_open());
    let copy_button = |label| button(&app, &format!("Copy link: {label}"));
    let open_button = |label| button(&app, &format!("Open · {label}"));
    let links = [
        (0, "Telegram: GrinSight group", telegram),
        (1, "GitHub: release v0.4.9", newest_release),
        (2, "Website", website),
    ];
    for width in [1280u16, 360] {
        window.set_size(PhysicalSize::new(width.into(), 960));
        let first_copy = copy_button("Telegram: GrinSight group")?;
        let first_open = open_button("Telegram: GrinSight group")?;
        for (_, label, _) in links {
            let copy = copy_button(label)?;
            let open = open_button(label)?;
            assert_eq!(copy.size().width, first_copy.size().width);
            assert_eq!(open.size().width, first_open.size().width);
            let copy_center = copy.absolute_position().y + copy.size().height / 2.;
            let open_center = open.absolute_position().y + open.size().height / 2.;
            assert!((copy_center - open_center).abs() <= 1.);
            assert!(copy.absolute_position().x >= 0.);
            assert!(open.absolute_position().x + open.size().width <= f32::from(width));
        }
    }
    for (id, label, url) in links {
        destination.set(None);
        copy_button(label)?.invoke_accessible_default_action();
        assert_eq!(clipboard.borrow().as_str(), url);
        button(&app, &format!("Copied · {label}"))?;
        assert_eq!(destination.get(), None);
        open_button(label)?.invoke_accessible_default_action();
        assert_eq!(destination.get(), Some(id));
        assert_eq!(clipboard.borrow().as_str(), url);
    }
    app.global::<crate::ui::Settings>().set_language("ru".into());
    copy_button("Website")?.invoke_accessible_default_action();
    assert_eq!(clipboard.borrow().as_str(), default_site);
    news.set_opening_link(true);
    destination.set(None);
    let open_website = open_button("Website")?;
    assert_eq!(open_website.accessible_enabled(), Some(false));
    open_website.invoke_accessible_default_action();
    assert_eq!(destination.get(), None);
    // No update from inside the program: the release page instead
    assert!(button(&app, "Update").is_err());
    button(&app, "Open release page")?;
    news.set_version("".into());
    news.set_github_url("https://example.test/releases/v0.4.8".into());
    copy_button("GitHub: release v0.4.8")?;
    app.hide()?;
    Ok(())
}

#[test]
fn an_export_result_stays_visible_in_recovery() -> Result<(), Box<dyn std::error::Error>> {
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_live(true);
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 1440));
    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.set_checkpoint_export_result("Save cancelled.".into());
    button(&app, "Settings")?.invoke_accessible_default_action();
    all_settings(&app)?;
    button(&app, "Recovery")?.invoke_accessible_default_action();
    element(&app, "Save cancelled.", AccessibleRole::Text)?;
    button(&app, "Close")?.invoke_accessible_default_action();
    button(&app, "Settings")?.invoke_accessible_default_action();
    all_settings(&app)?;
    button(&app, "Recovery")?.invoke_accessible_default_action();
    element(&app, "Save cancelled.", AccessibleRole::Text)?;
    app.hide()?;
    Ok(())
}

#[test]
fn checkpoint_notice_uses_status_colours_and_the_update_flag_is_green() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::checkpoint_notice_uses_status_colours_and_the_update_flag_is_green");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    let theme = app.global::<Theme>();
    theme.set_name(ThemeName::Instrument);
    app.set_page(1);
    app.set_live(true);
    app.set_checkpoint_files_available(true);
    app.global::<ReleaseNews>().set_available(true);
    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.global::<ReleaseNews>().set_version("0.5.2".into());
    app.show()?;
    const WIDTH: usize = 1280;
    const HEIGHT: usize = 1440;
    window.set_size(PhysicalSize::new(u32::try_from(WIDTH)?, u32::try_from(HEIGHT)?));
    let has_ink = |item: ElementHandle, color: slint::Color| {
        let frame = crate::keys_tests::draw(&window);
        let pos = item.absolute_position();
        let size = item.size();
        frame.chunks_exact(WIDTH).enumerate().any(|(y, row)| {
            (pos.y..pos.y + size.height).contains(&(y as f32)) && row.iter().enumerate().any(|(x, pixel)|
                (pos.x..pos.x + size.width).contains(&(x as f32)) &&
                pixel.red.abs_diff(color.red()) <= 4 && pixel.green.abs_diff(color.green()) <= 4 &&
                pixel.blue.abs_diff(color.blue()) <= 4)
        })
    };
    assert!(has_ink(button(&app, "Update available")?, theme.get_state_ok()));
    button(&app, "Settings")?.invoke_accessible_default_action();
    all_settings(&app)?;
    button(&app, "Recovery")?.invoke_accessible_default_action();
    app.set_checkpoint_export_result("Checkpoint status".into());
    for (success, color) in [(false, theme.get_warn()), (true, theme.get_accent())] {
        app.set_checkpoint_export_success(success);
        assert!(has_ink(element(&app, "Checkpoint status", AccessibleRole::Text)?, color),
            "checkpoint success={success}");
    }
    app.hide()?;
    Ok(())
}

#[test]
fn payment_notices_are_painted_in_both_layouts() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("package01_tests::payment_notices_are_painted_in_both_layouts");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_live(true);
    app.show()?;
    let theme = app.global::<Theme>();
    theme.set_name(ThemeName::Instrument);
    for flow in [true, false] {
        for (width, height) in [(1280u16, 800u16), (360, 640)] {
            window.set_size(PhysicalSize::new(u32::from(width), u32::from(height)));
            let paint = || crate::keys_tests::draw(&window);
            for count in [0, 1, 4] {
                app.set_waiting(crate::model((0..count).map(|_| crate::ui::Waiting {
                    who: "Test".into(), what: "Payment".into(), action: "Accept".into(),
                    second: "Decline".into(), ..Default::default() }).collect()));
                app.set_wait_note("Cannot cancel 111".into());
                app.set_signed_notice("Payment signed 111".into());
                let original = paint();
                for (label, warning) in [("!  Cannot cancel 111", true), ("Payment signed 111", false)] {
                    let line = element(&app, label, AccessibleRole::Text)?;
                    let (at, size) = (line.absolute_position(), line.size());
                    let fits = at.x >= 0. && at.y >= 0. && size.width > 0. && size.height > 0.
                        && at.x + size.width <= f32::from(width) + 1. && at.y + size.height <= f32::from(height) + 1.;
                    assert!(fits, "{flow} {width} {count} {label} {at:?} {size:?}");
                    if warning { app.set_wait_note("Cannot cancel 888".into()); }
                    else { app.set_signed_notice("Payment signed 888".into()); }
                    let changed = paint();
                    assert!(original.iter().zip(&changed).enumerate().any(|(i, (a, b))| {
                        let x = (i % usize::from(width)) as f32;
                        let y = (i / usize::from(width)) as f32;
                        x >= at.x && x < at.x + size.width && y >= at.y && y < at.y + size.height
                            && (a.red, a.green, a.blue) != (b.red, b.green, b.blue)
                    }), "not painted: {flow} {width} {count} {label}");
                    app.set_wait_note("Cannot cancel 111".into());
                    app.set_signed_notice("Payment signed 111".into());
                }
            }
        }
    }
    app.hide()?;
    Ok(())
}
