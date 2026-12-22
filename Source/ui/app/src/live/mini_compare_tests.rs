use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};

/// 0.5.2B: the check code is compared from the conversation on the main
/// screen as from its own window.
#[test]
fn the_check_code_opens_from_the_conversation_on_the_main_screen() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("live::mini_compare_tests::the_check_code_opens_from_the_conversation_on_the_main_screen")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    wire_more(&app);
    app.set_page(1);
    app.set_live(true);
    app.set_nostr_on(true);
    app.set_identity_made(true);
    app.set_address_full(crate::SAMPLE_ADDRESS.into());
    let npub = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
    apply(&app, View {
        contacts_known: true,
        contacts: vec![ContactRec {
            key: "alice".into(), npub: npub.into(), shown: "Alice".into(), raw_name: "Alice".into(),
            glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: Some(crate::SAMPLE_ADDRESS.into()),
            checked: false, phrase: contact_phrase::Phrase::Idle,
        }],
        ..Default::default()
    });
    app.set_chat_picked_at_start(0);
    app.show()?;
    window.set_size(slint::PhysicalSize::new(1400, 1000));
    let paint = || {
        slint::platform::update_timers_and_animations();
        let mut frame = vec![PremultipliedRgbaColor::default(); 1400 * 1000];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, 1400); });
    };
    paint();
    let labels: Vec<String> = ElementHandle::find_by_accessible_label(&app, "Compare the check code")
        .map(|e| format!("{:?}", e.accessible_role())).collect();
    let mut seen = vec![format!("buttons {labels:?}")];
    if let Some(button) = ElementHandle::find_by_accessible_label(&app, "Compare the check code")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button)) {
        button.invoke_accessible_default_action();
        paint();
        seen.push(format!("button: sheet {} comparing {}", app.get_sheet(), app.get_contact_comparing()));
        app.set_sheet(0);
        paint();
    }
    // the narrow conversation of Прибор has it under ⋯
    let more = ElementHandle::find_by_accessible_label(&app, "More").find(|e| e.accessible_role() == Some(AccessibleRole::Button));
    seen.push(format!("more {}", more.is_some()));
    if let Some(more) = more {
        more.invoke_accessible_default_action();
        paint();
        if let Some(item) = ElementHandle::find_by_accessible_label(&app, "Compare the check code")
            .find(|e| e.accessible_role() == Some(AccessibleRole::Button)) {
            item.invoke_accessible_default_action();
            paint();
            seen.push(format!("button: sheet {} comparing {}", app.get_sheet(), app.get_contact_comparing()));
            app.set_sheet(0);
            paint();
        }
    }
    app.invoke_contact_compare(0);
    paint();
    seen.push(format!("callback: sheet {} comparing {} busy {} sheet_busy {}", app.get_sheet(), app.get_contact_comparing(), app.get_busy(), app.get_sheet_busy()));
    assert!(app.get_sheet() == 6 && app.get_contact_comparing(), "{seen:?}");
    assert!(seen.iter().any(|line| line == "button: sheet 6 comparing true"), "{seen:?}");
    app.hide()?;
    Ok(())
}

#[test]
fn a_new_contact_waits_until_the_accepting_dialog_has_closed() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process("live::mini_compare_tests::a_new_contact_waits_until_the_accepting_dialog_has_closed")? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
    let app = App::new()?;
    wire_more(&app);
    app.set_page(1);
    app.set_live(true);
    app.set_nostr_on(true);
    app.set_identity_made(true);
    app.set_address_full(crate::SAMPLE_ADDRESS.into());
    let settings = app.global::<crate::ui::Settings>();
    let requests = app.global::<crate::ui::ChatRequests>();
    let npub = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
    with(|flow| flow.contacts = vec![ContactRec {
        key: "alice".into(), npub: npub.into(), shown: "Alice".into(), raw_name: "Alice".into(),
        glaux: false, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(),
        address: Some(crate::SAMPLE_ADDRESS.into()), checked: false, phrase: contact_phrase::Phrase::Idle,
    }]);
    settings.set_compare_new(false);
    contact_phrase::after_add(&app, "alice".into());
    assert!(with(|flow| flow.pending_comparisons.is_empty()));
    settings.set_compare_new(true);
    requests.set_open(true);
    contact_phrase::after_add(&app, "alice".into());
    contact_phrase::after_add(&app, "alice".into());
    contact_phrase::compare_when_free(&app);
    assert_eq!(with(|flow| flow.pending_comparisons.len()), 1);
    requests.set_open(false);
    app.set_sheet(2);
    contact_phrase::compare_when_free(&app);
    assert_eq!(app.get_sheet(), 2);
    app.set_sheet(0);
    contact_phrase::compare_when_free(&app);
    assert_eq!(app.get_sheet(), 6);
    assert!(app.get_contact_comparing());
    assert!(with(|flow| flow.pending_comparisons.is_empty() && !flow.contacts[0].checked));
    Ok(())
}
