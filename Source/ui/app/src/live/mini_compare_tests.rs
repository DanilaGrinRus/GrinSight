use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};

/// The check code is compared from the conversation on the main
/// screen as from its own window.
#[test]
fn the_check_code_opens_from_the_conversation_on_the_main_screen() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("live::mini_compare_tests::the_check_code_opens_from_the_conversation_on_the_main_screen");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_rail_open(true);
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
    app.set_chat_index(0);
    app.set_chat_name("Alice".into());
    let key = slint::Model::row_data(&app.global::<crate::ui::ContactRoutes>().get_rows(), 0).ok_or("no row")?.key;
    app.show()?;
    window.set_size(slint::PhysicalSize::new(1400, 1000));
    let paint = || crate::keys_tests::paint(&window);
    paint();
    app.set_chat_key(key);
    paint();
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
    let more = ElementHandle::find_by_element_id(&app, "PeoplePage::chat-menu").next();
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
fn a_new_contact_is_compared_without_a_window() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("live::mini_compare_tests::a_new_contact_is_compared_without_a_window");
    crate::keys_tests::window()?;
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
    app.set_busy(true);
    contact_phrase::after_add(&app, "alice".into());
    contact_phrase::after_add(&app, "alice".into());
    contact_phrase::compare_when_free(&app);
    assert_eq!(with(|flow| flow.pending_comparisons.len()), 1);
    // whatever is open stays open, and nothing opens over it
    app.set_busy(false);
    app.set_sheet(2);
    contact_phrase::compare_when_free(&app);
    assert_eq!(app.get_sheet(), 2);
    assert!(!app.get_contact_comparing());
    assert!(with(|flow| flow.pending_comparisons.is_empty() && !flow.contacts[0].checked));
    Ok(())
}
