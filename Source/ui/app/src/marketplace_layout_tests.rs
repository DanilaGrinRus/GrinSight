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
