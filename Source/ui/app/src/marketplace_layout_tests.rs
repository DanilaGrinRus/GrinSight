use crate::checked::{TestFailure, TestResult};
use crate::ui::{App, Device, Marketplace};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{ComponentHandle, PhysicalSize};
use std::cell::RefCell;
use std::rc::Rc;

fn button(app: &App, name: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, name)
        .find(|item| {
            matches!(
                item.accessible_role(),
                Some(AccessibleRole::Button | AccessibleRole::RadioButton)
            )
        })
        .ok_or_else(|| TestFailure::new(format_args!("missing control {name:?}")))
}

fn input(app: &App, name: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, name)
        .find(|item| item.accessible_role() == Some(AccessibleRole::TextInput))
        .ok_or_else(|| TestFailure::new(format_args!("missing input {name:?}")))
}

fn in_scroll(
    app: &App,
    name: &str,
    find: fn(&App, &str) -> TestResult<ElementHandle>,
    paint: &impl Fn(),
) -> TestResult<ElementHandle> {
    for _ in 0..8 {
        if let Ok(item) = find(app, name) {
            return Ok(item);
        }
        app.window()
            .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(410., 340.),
                delta_x: 0.,
                delta_y: -220.,
            });
        paint();
    }
    find(app, name)
}

#[test]
fn consent_is_separate_and_direct_confirmation_is_per_action(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::consent_is_separate_and_direct_confirmation_is_per_action",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    app.set_page(1);
    crate::set_language(&app, "en");
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_board_available(true);
    let configured = Rc::new(RefCell::new(Vec::new()));
    let events = configured.clone();
    m.on_configure(move |module, enabled| events.borrow_mut().push((module.to_string(), enabled)));
    let sent = Rc::new(RefCell::new(Vec::new()));
    let events = sent.clone();
    m.on_board_action(move |action, id, confirmed| {
        events
            .borrow_mut()
            .push((action.to_string(), id.to_string(), confirmed))
    });
    app.show()?;
    window.set_size(PhysicalSize::new(360, 800));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 360 * 800];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 360);
        });
    };
    paint();
    assert!(button(&app, "Exchange").is_err());
    m.invoke_pick(1);
    paint();
    button(&app, "Enable module")?.invoke_accessible_default_action();
    assert!(configured.borrow().is_empty());
    button(&app, "I have read this")?.invoke_accessible_default_action();
    button(&app, "Enable module")?.invoke_accessible_default_action();
    assert_eq!(configured.borrow().as_slice(), &[("board".into(), true)]);

    m.set_board_enabled(true);
    m.set_board_route("direct".into());
    m.set_board_phase("consent".into());
    assert!(!m.get_direct_allowed());
    m.set_consent(3);
    paint();
    button(&app, "Close")?.invoke_accessible_default_action();
    assert_eq!(configured.borrow().len(), 1);

    m.set_direct_allowed(true);
    m.set_board_phase("ready".into());
    m.invoke_confirm_board("extend".into(), "listing".into());
    paint();
    assert!(sent.borrow().is_empty());
    button(&app, "Close")?.invoke_accessible_default_action();
    assert!(sent.borrow().is_empty());
    m.invoke_confirm_board("withdraw".into(), "listing".into());
    paint();
    let confirm = button(&app, "Confirm")?;
    let position = confirm.absolute_position();
    let width = confirm.size().width;
    assert!(position.x >= 0. && position.x + width <= 360.);
    confirm.invoke_accessible_default_action();
    assert_eq!(
        sent.borrow().as_slice(),
        &[("withdraw".into(), "listing".into(), true)]
    );
    m.invoke_confirm_board("extend".into(), "listing".into());
    assert_eq!(
        sent.borrow().len(),
        1,
        "the previous approval cannot authorize another publication"
    );

    app.hide()?;
    Ok(())
}

#[test]
fn phone_classified_composer_preserves_price_place_tags_and_notification_choice(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::phone_classified_composer_preserves_price_place_tags_and_notification_choice",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::live::wire_composer_helpers(&app);
    app.global::<crate::ui::Find>()
        .on_matches(|name, part| name.to_lowercase().contains(part.trim().to_lowercase().as_str()));
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_board_available(true);
    m.set_board_enabled(true);
    m.set_board_route("tor".into());
    m.set_board_phase("ready".into());
    m.set_tab(1);
    m.set_compose(true);
    let sent = Rc::new(RefCell::new(Vec::new()));
    let events = sent.clone();
    m.on_publish(
        move |title, _, _, price, place, tags, notifications, confirmed| {
            events
                .borrow_mut()
                .push((title, price, place, tags, notifications, confirmed));
        },
    );
    app.show()?;
    window.set_size(PhysicalSize::new(440, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 440 * 844];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 440);
        });
    };
    paint();
    button(&app, "Negotiable")?.invoke_accessible_default_action();
    paint();
    assert!(input(&app, "Price in GRIN").is_err());
    button(&app, "Amount in GRIN")?.invoke_accessible_default_action();
    paint();
    input(&app, "Listing title")?.set_accessible_value("Used camera");
    input(&app, "Description")?.set_accessible_value("Still works.");
    input(&app, "Price in GRIN")?.set_accessible_value("120");
    in_scroll(&app, "Place (optional)", input, &paint)?.set_accessible_value("Bang");
    paint();
    let place = in_scroll(&app, "Bangkok", button, &paint)?;
    assert!(place.absolute_position().x + place.size().width <= 440.);
    place.invoke_accessible_default_action();
    assert_eq!(m.invoke_canonical_location("Bangkok".into()), "bangkok");
    in_scroll(&app, "Add a hashtag", input, &paint)?.set_accessible_value("#Optics");
    paint();
    in_scroll(&app, "Add", button, &paint)?.invoke_accessible_default_action();
    paint();
    let tag = in_scroll(&app, "Remove #optics", button, &paint)?;
    assert!(tag.absolute_position().x + tag.size().width <= 440.);
    in_scroll(&app, "Reply notifications", button, &paint)?.invoke_accessible_default_action();
    button(&app, "Publish")?.invoke_accessible_default_action();
    assert_eq!(
        sent.borrow().as_slice(),
        &[(
            "Used camera".into(),
            "120".into(),
            "Bangkok".into(),
            "optics".into(),
            false,
            false
        )],
    );
    button(&app, "Cancel")?.invoke_accessible_default_action();
    assert!(!m.get_compose());
    app.hide()?;
    Ok(())
}

#[test]
fn phone_exchange_methods_keep_unavailable_order_fields_disabled(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::phone_exchange_methods_keep_unavailable_order_fields_disabled",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_app_version("v0.4.9".into());
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_board_available(true);
    m.set_board_enabled(true);
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    m.set_exchange_ready(true);
    m.set_signed_in(true);
    m.set_can_deposit(true);
    m.set_can_withdraw(true);
    app.show()?;
    window.set_size(PhysicalSize::new(440, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 440 * 844];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 440);
        });
    };
    paint();
    let version = ElementHandle::find_by_accessible_label(&app, "v0.4.9")
        .next()
        .ok_or_else(|| TestFailure::new(format_args!("missing version in compact header")))?;
    let settings = button(&app, "Settings")?;
    let version_middle = version.absolute_position().y + version.size().height / 2.;
    let settings_top = settings.absolute_position().y;
    assert!(
        version_middle >= settings_top && version_middle <= settings_top + settings.size().height,
        "the version should share the settings button row: version y={version_middle}, settings y={settings_top}",
    );
    m.invoke_exchange();
    paint();
    let order = in_scroll(&app, "Review limit order", button, &paint)?;
    assert_eq!(order.accessible_enabled(), Some(false));
    assert!(in_scroll(&app, "Deposit to OrkoSwap", button, &paint).is_ok());
    assert!(in_scroll(&app, "Withdraw from OrkoSwap", button, &paint).is_ok());
    m.set_exchange_open(false);
    paint();
    m.invoke_exchange();
    paint();
    let atomic = button(&app, "Atomic swap · Coming soon")?;
    assert!(atomic.absolute_position().x + atomic.size().width <= 440.);
    atomic.invoke_accessible_default_action();
    paint();
    assert_eq!(m.get_exchange_method(), 1);
    assert!(button(&app, "Deposit to OrkoSwap").is_err());
    button(&app, "With someone from the board")?.invoke_accessible_default_action();
    paint();
    assert_eq!(m.get_exchange_method(), 2);
    button(&app, "Trade with someone from the board")?.invoke_accessible_default_action();
    assert!(!m.get_exchange_open());
    assert_eq!(m.get_category(), "trade");
    app.hide()?;
    Ok(())
}
