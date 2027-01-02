//! Pointer regression tests. Accessibility actions alone cannot detect a covered target.
use crate::checked::{TestFailure, TestResult};
use crate::keys_tests::window;
use crate::package01_tests::by_id;
use crate::ui::{App, ConnectionCheck, Device};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};
use std::rc::Rc;

type UiResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn control(app: &App, name: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, name)
        .filter(|it| {
            matches!(
                it.accessible_role(),
                Some(AccessibleRole::Button | AccessibleRole::RadioButton)
            )
        })
        .last()
        .ok_or_else(|| TestFailure::new(format_args!("missing button {name:?}")))
}

fn tap(app: &App, target: ElementHandle) {
    tap_in(app, target, LogicalPosition::new(0., 0.));
}

// On the software backend the children of a PopupWindow use popup-local coordinates.
fn tap_in(app: &App, target: ElementHandle, offset: LogicalPosition) {
    slint::platform::update_timers_and_animations();
    let mut origin = target.absolute_position();
    origin.x += offset.x;
    origin.y += offset.y;
    let size = target.size();
    let viewport = app.window().size();
    assert!(
        size.width >= 24.
            && size.height >= 24.
            && origin.x >= -1.
            && origin.y >= -1.
            && origin.x + size.width <= viewport.width as f32 + 1.
            && origin.y + size.height <= viewport.height as f32 + 1.,
        "{:?} at {origin:?} {size:?} in {viewport:?}",
        target.accessible_label()
    );
    let position = LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.);
    let button = PointerEventButton::Left;
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    app.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    slint::platform::update_timers_and_animations();
}

/// The main screen stays drawn under the page «People»: a press in an empty
/// place of the page opened a payment of the feed below.
#[test]
fn presses_on_the_people_page_never_reach_the_feed_under_it() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::presses_on_the_people_page_never_reach_the_feed_under_it");
    let window = window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_page(1);
    app.set_all_ops(crate::model((0..8).map(|i| crate::ui::OpLine {
        who: "Boris".into(), amount: "-1.5".into(), sub: "in a block".into(), operation_id: format!("op-{i}").into(),
        ..Default::default()
    }).collect::<Vec<_>>()));
    app.set_op_carded(crate::model(vec![false; 8]));
    app.set_ops(crate::model((0..8).map(|i| crate::ui::Op { who: "Boris".into(), sub: "in a block".into(), amount: "-1.5".into(), show: i == 0, ..Default::default() }).collect::<Vec<_>>()));
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 900));
    let people = app.global::<crate::ui::People>();
    let press = |x: f32, y: f32| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        app.window().dispatch_event(WindowEvent::PointerMoved { position });
        app.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        slint::platform::update_timers_and_animations();
    };
    let opened = || by_id(&app, "App::op-details").is_ok() || app.get_sheet() == 1 || app.get_sheet() == 4;
    // the main screen itself does open something in this grid: the check is not empty
    let mut reached = false;
    let grid = || (0..22).flat_map(|row| (0..28).map(move |col| (110. + col as f32 * 41., 20. + row as f32 * 40.)));
    for (x, y) in grid() {
        app.set_sheet(0);
        people.set_open(false);
        app.global::<crate::ui::Activity>().set_open(-1);
        app.global::<crate::ui::Marketplace>().set_modules_open(false);
        app.global::<crate::ui::ConnectionCheck>().set_center_open(false);
        slint::platform::update_timers_and_animations();
        press(x, y);
        if opened() { reached = true; break; }
    }
    assert!(reached, "nothing to reach under the page");
    app.window().dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
    app.window().dispatch_event(WindowEvent::KeyReleased { text: slint::platform::Key::Escape.into() });
    app.set_sheet(0);
    app.set_op_detail(-1);
    app.global::<crate::ui::Activity>().set_open(-1);
    slint::platform::update_timers_and_animations();
    assert!(!opened(), "nothing is open before the page is checked");
    // the people stand beside the feed: only their own part is theirs
    for (x, y) in grid().filter(|(x, y)| *x > 1280. - 420. && *y > 70.) {
        app.set_sheet(0);
        people.set_open(true);
        slint::platform::update_timers_and_animations();
        press(x, y);
        assert!(!opened(), "a press at {x},{y} went through the page");
    }
    app.hide()?;
    Ok(())
}

fn click(app: &App, name: &str) -> TestResult<()> {
    tap(app, control(app, name)?);
    Ok(())
}

/// Turns the wheel until the button is on the screen, above the tabs of a phone.
fn scroll_to(app: &App, name: &str) {
    let view = app.window().size();
    let position = LogicalPosition::new(view.width as f32 / 2., view.height as f32 / 2.);
    for _ in 0..40 {
        if let Ok(target) = control(app, name) {
            if target.absolute_position().y + target.size().height < view.height as f32 - 90. { break; }
        }
        app.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0., delta_y: -60. });
        slint::platform::update_timers_and_animations();
    }
}

fn scroll_and_click(app: &App, name: &str) -> TestResult<()> {
    scroll_to(app, name);
    click(app, name)
}

fn dismiss(app: &App, parent: i32) -> TestResult<()> {
    let close = ElementHandle::find_by_element_id(app, "SheetHeader::dismiss")
        .next()
        .ok_or_else(|| TestFailure::new("missing close button"))?;
    tap(app, close);
    assert_eq!(app.get_sheet(), parent);
    Ok(())
}

#[test]
fn phone_tabs_payments_and_settings_by_pointer() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::phone_tabs_payments_and_settings_by_pointer");
    let window = window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<Device>().set_phone(true);
    app.set_page(1);
    app.set_testnet(true);
    app.set_live(true);
    app.show()?;
    window.set_size(PhysicalSize::new(360, 800));
    for (name, sheet) in [("Send", 1), ("Receive", 4)] {
        click(&app, name)?;
        assert_eq!(app.get_sheet(), sheet, "{name}");
        if sheet == 4 {
            for (method, inside) in [("Ask for GRIN", "Make an invoice"), ("Payment text", "Read payment text")] {
                click(&app, method)?;
                control(&app, inside)?;
                click(&app, "My address")?;
                control(&app, "Payment text")?;
            }
        }
        dismiss(&app, 0)?;
    }
    // the rare things are lines of More, one press away
    for (name, sheet) in [("Manage coins", 13), ("Find coins", 22)] {
        click(&app, "More")?;
        click(&app, name)?;
        assert_eq!(app.get_sheet(), sheet, "{name}");
        dismiss(&app, 0)?;
    }
    app.set_verified_chip("In sync".into());
    for (action, sheet) in [("Manage coins", 13), ("Find coins", 22)] {
        click(&app, "More")?;
        click(&app, "Details")?;
        assert_eq!(app.get_sheet(), 15);
        click(&app, action)?;
        assert_eq!(app.get_sheet(), sheet);
        dismiss(&app, 15)?;
        dismiss(&app, 0)?;
    }
    click(&app, "Wallet")?;
    click(&app, "Payments")?;
    assert_eq!(app.get_sheet(), 21);
    tap(&app, by_id(&app, "OpsPage::history-close")?);
    assert_eq!(app.get_sheet(), 0);
    click(&app, "People")?;
    assert!(app.global::<crate::ui::People>().get_open());
    for (name, tab) in [("Wallet", 0), ("More", 3)] {
        click(&app, name)?;
        assert_eq!(app.get_phone_tab(), tab, "{name}");
    }
    click(&app, "Settings")?;
    assert_eq!(app.get_sheet(), 16);
    click(&app, "All settings")?;
    for category in [
        "Security",
        "Connection",
        "Payments",
        "Recovery",
        "Updates",
        "Appearance",
        "Security",
    ] {
        let button = ElementHandle::find_by_element_id(&app, "SettingsSheet::category-button")
            .find(|it| it.accessible_label().as_deref() == Some(category))
            .ok_or_else(|| TestFailure::new(format_args!("missing category {category}")))?;
        assert!(button.size().height >= 44.);
        tap(&app, button.clone());
        assert_eq!(button.accessible_checked(), Some(true), "{category}");
        assert_eq!(app.get_phone_tab(), 3);
    }
    click(&app, "Password and words")?;
    assert_eq!(app.get_sheet(), 7);
    tap(&app, by_id(&app, "SecuritySheet::name-section")?);
    control(&app, "Save the name")?;
    dismiss(&app, 16)?;
    dismiss(&app, 0)?;
    app.hide()?;
    Ok(())
}

// A section of the network center, by its name
fn section(app: &App, name: &str) -> UiResult {
    let tab = ElementHandle::find_by_accessible_label(app, name).find(|e| e.accessible_role() == Some(AccessibleRole::Tab))
        .ok_or_else(|| TestFailure::new(format!("no section {name}")))?;
    tap(app, tab);
    Ok(())
}

#[test]
fn network_submenus_by_pointer() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::network_submenus_by_pointer");
    let window = window()?;
    for (width, height, phone) in [(320, 568, true), (760, 540, false), (1280, 720, false)] {
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.global::<Device>().set_phone(phone);
        app.set_page(1);
        app.set_testnet(true);
        app.set_live(true);
        app.show()?;
        window.set_size(PhysicalSize::new(width, height));
        app.global::<crate::ui::Settings>().set_rail_open(true);
        let center = app.global::<ConnectionCheck>();
        if phone {
            click(&app, "More")?;
            click(&app, "Connection")?;
        } else {
            crate::package01_tests::open_center(&app);
        }
        assert!(center.get_center_open());
        section(&app, "Connection")?;
        scroll_and_click(&app, "Tor bridges")?;
        control(&app, "WebTunnel")?;
        click(&app, "Back")?;
        scroll_and_click(&app, "Nostr relays")?;
        click(&app, "Add relay")?;
        click(&app, "Cancel")?;
        control(&app, "Add relay")?;
        section(&app, "Network and journal")?;
        if width < 1000 { scroll_and_click(&app, "Manage the nodes")?; }
        scroll_and_click(&app, "Thresholds")?;
        let rate = app.get_peer_min_rate();
        let delay = app.get_peer_max_delay();
        let plus = ElementHandle::find_by_accessible_label(&app, "+")
            .filter(|it| it.accessible_role() == Some(AccessibleRole::Button))
            .min_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
            .ok_or_else(|| TestFailure::new("missing threshold increment"))?;
        tap(&app, plus);
        assert_eq!(app.get_peer_min_rate(), rate + 8);
        assert_eq!(app.get_peer_max_delay(), delay);
        scroll_to(&app, "Export .txt");
        control(&app, "Export .txt")?;
        section(&app, "Connection")?;
        section(&app, "Network and journal")?;
        click(&app, "Checkpoints of the chain: GSZKR")?;
        assert!(control(&app, "Export .txt").is_err());
        click(&app, "Back")?;
        section(&app, "Connection")?;
        by_id(&app, "Dashboard::center-overview")?;
        click(&app, "Close")?;
        assert!(!center.get_center_open());
        app.hide()?;
    }
    Ok(())
}

#[test]
fn narrow_amount_shortcuts_only_fill_the_input() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::narrow_amount_shortcuts_only_fill_the_input");
    let window = window()?;
    let app = App::new()?;
    app.global::<Device>().set_phone(true);
    app.set_testnet(true);
    app.set_page(1);
    app.set_sheet(1);
    app.set_balance("8.312879942".into());
    crate::live::wire_test_send_amounts(&app);
    app.show()?;
    window.set_size(PhysicalSize::new(320, 640));
    by_id(&app, "SendSheet::more-options")?.invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    for lang in ["ru", "en", "de", "fr", "ja", "ko", "zh", "tr", "es"] {
        crate::set_language(&app, lang);
        let field = by_id(&app, "SendSheet::send-share-field")?;
        let mut right = field.absolute_position().x + field.size().width;
        for (id, amount) in [
            ("send-share-ten", "0.831287994"),
            ("send-share-twenty-five", "2.078219985"),
            ("send-all-funds", "8.312879942"),
        ] {
            let btn = by_id(&app, &format!("SendSheet::{id}"))?;
            let left = btn.absolute_position().x;
            assert!(
                left >= right + 5. && btn.size().width >= 44. && btn.size().height >= 44.,
                "{lang} {id}"
            );
            right = left + btn.size().width;
            tap(&app, btn);
            assert_eq!(app.get_send_amount().as_str(), amount, "{lang} {id}");
            assert_eq!(app.get_sheet(), 1);
        }
    }
    app.hide()?;
    Ok(())
}

#[test]
fn wallet_and_chat_popups_hand_off_to_one_dialog() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::wallet_and_chat_popups_hand_off_to_one_dialog");
    let window = window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_testnet(true);
    app.set_live(true);
    app.set_page(1);
    app.set_wallet_name("Test wallet".into());
    app.show()?;
    window.set_size(PhysicalSize::new(1024, 720));
    let owner = control(&app, "Test wallet")?;
    let mut origin = owner.absolute_position();
    origin.y += owner.size().height + 4.;
    tap(&app, owner);
    let rename = control(&app, "Rename the wallet")?;
    tap_in(&app, rename, origin);
    assert!(app.global::<crate::ui::Wallets>().get_renaming());
    assert!(control(&app, "Rename the wallet").is_err());
    dismiss(&app, 0)?;
    assert!(!app.global::<crate::ui::Wallets>().get_renaming());

    app.set_page(4);
    app.set_chat_name("Ana".into());
    app.set_contacts(crate::model(vec![crate::ui::Contact {
        name: "Ana".into(),
        ..Default::default()
    }]));
    app.set_chat_index(0);
    window.set_size(PhysicalSize::new(416, 680));
    let calls = Rc::new(std::cell::Cell::new(0u32));
    let count = calls.clone();
    app.on_chat_pay(move || count.set(count.get().saturating_add(1)));
    let edited = Rc::new(std::cell::Cell::new(-1));
    let target = edited.clone();
    app.on_contact_edit(move |index| target.set(index));
    let menu = |action: &str| -> TestResult {
        click(&app, "More")?;
        let item = ElementHandle::find_by_accessible_label(&app, action)
            .find(|it| it.type_name().as_deref() == Some("MenuItem"))
            .ok_or_else(|| TestFailure::new(format_args!("missing menu item {action}")))?;
        tap_in(&app, item, LogicalPosition::new(416. - 282., 58.));
        assert!(
            !ElementHandle::find_by_accessible_label(&app, action)
                .any(|it| it.type_name().as_deref() == Some("MenuItem")),
            "{action} remained open"
        );
        Ok(())
    };
    menu("Change the contact's details")?;
    assert_eq!(edited.get(), 0);
    menu("Ask for GRIN")?;
    assert_eq!(app.get_sheet(), 4);
    dismiss(&app, 0)?;
    menu("Delete the contact…")?;
    assert_eq!(app.get_remove_asking(), 0);
    click(&app, "Cancel")?;
    assert_eq!(app.get_remove_asking(), -1);
    assert_eq!(app.get_page(), 4);
    assert_eq!(calls.get(), 0);
    menu("Send GRIN to the contact")?;
    assert_eq!(calls.get(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn connection_and_bridges_are_separate_login_targets() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::connection_and_bridges_are_separate_login_targets");
    let window = window()?;
    let app = App::new()?;
    app.set_live(true);
    app.set_has_profile(true);
    app.global::<Device>().set_phone(true);
    app.show()?;
    let bridges = Rc::new(std::cell::Cell::new(false));
    let called = bridges.clone();
    let weak = app.as_weak();
    app.on_open_tor(move || {
        called.set(true);
        if let Some(app) = weak.upgrade() {
            app.set_sheet(12);
        }
    });
    for (lang, caption) in [("ru", "Мосты Tor"), ("en", "Tor bridges")] {
        crate::set_language(&app, lang);
        app.set_options_open(true);
        window.set_size(PhysicalSize::new(320, 900));
        let setup = by_id(&app, "Login::login-tor")?;
        let tor = control(&app, caption)?;
        let gap = tor.absolute_position().y - setup.absolute_position().y - setup.size().height;
        assert!(gap >= 7., "{lang}: {gap}px");
        bridges.set(false);
        tap(&app, tor);
        assert!(bridges.get(), "{lang}");
        assert_eq!(app.get_sheet(), 12);
        for (method, mode) in [("obfs4", 1), ("Snowflake", 2), ("WebTunnel", 4), ("meek", 5)] {
            let tab = control(&app, method)?;
            assert!(tab.size().width >= 44.);
            tap(&app, tab);
            assert_eq!(app.get_tor_mode(), mode);
        }
        let custom = by_id(&app, "TorSheet::custom-mode")?;
        assert!(custom.size().width >= 44.);
        tap(&app, custom);
        assert_eq!(app.get_tor_mode(), 3);
        dismiss(&app, 0)?;
    }
    app.hide()?;
    Ok(())
}

#[test]
fn adaptive_rail_and_module_tabs_route_one_click() -> UiResult {
    crate::package01_tests::own_process!("pointer_tests::adaptive_rail_and_module_tabs_route_one_click");
    let window = window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_rail_open(true);
    app.global::<crate::ui::Settings>().set_side_open(true);
    app.set_page(1);
    app.set_live(true);
    app.set_testnet(true);
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_exchange_available(true);
    market.set_board_enabled(true);
    market.set_exchange_enabled(true);
    let people = app.global::<crate::ui::People>();
    let groups = app.global::<crate::ui::Groups>();
    let weak = app.as_weak();
    groups.on_start_new(move || {
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::Groups>().set_view(1);
        }
    });
    let book = Rc::new(std::cell::Cell::new(0u32));
    let count = book.clone();
    app.on_address_book(move || count.set(count.get().saturating_add(1)));
    app.show()?;
    window.set_size(PhysicalSize::new(1024, 720));
    for (id, sheet) in [
        ("flow-receive", 4),
        ("flow-send", 1),
    ] {
        tap(&app, by_id(&app, &format!("Dashboard::{id}"))?);
        assert_eq!(app.get_sheet(), sheet);
        dismiss(&app, 0)?;
    }
    tap(&app, by_id(&app, "FlowRail::rail-people")?);
    assert!(people.get_open());
    assert_eq!(people.get_tab(), 0);
    tap(&app, by_id(&app, "BookHead::book-more")?);
    click(&app, "New group")?;
    assert!(groups.get_open());
    assert!(people.get_creating());
    click(&app, "Cancel")?;
    assert!(!groups.get_open());
    // the cell never folds them away, the handle does; the money was in sight all the time
    assert!(control(&app, "Send").is_ok());
    tap(&app, by_id(&app, "FlowRail::rail-people")?);
    assert!(people.get_open());
    tap(&app, by_id(&app, "Dashboard::side-handle")?);
    assert!(!people.get_open());
    tap(&app, by_id(&app, "WalletActions::settings-action")?);
    assert_eq!(app.get_sheet(), 16);
    dismiss(&app, 0)?;
    for (id, initial) in [("rail-board", 1), ("rail-exchange", 2)] {
        tap(&app, by_id(&app, &format!("FlowRail::{id}"))?);
        assert!(market.get_modules_open());
        assert_eq!(market.get_modules_shown(), initial);
        tap(&app, by_id(&app, "SheetHeader::dismiss")?);
        assert!(!market.get_modules_open());
    }
    assert_eq!(book.get(), 0);
    app.hide()?;
    Ok(())
}
