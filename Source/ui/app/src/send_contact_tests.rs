use crate::checked::{TestFailure, TestResult};
use crate::package01_tests::by_id as element;
use crate::ui::{App, Device, Find, Glaux, Settings};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor};
use slint::platform::{WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, SharedString};
use std::rc::Rc;

const CONTACT_OPTION: &str = "SendSheet::route-contact";
const PICKER: &str = "SendContactPicker::picker-card";

#[test]
fn the_wallet_names_the_way_and_asks_only_when_there_is_none() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes, Lamps};
    let screen = Screen::new()?;
    let app = screen.show(true, 360, 800)?;
    crate::set_language(&app, "en");
    app.set_nostr_on(true);
    app.set_tor_address(true);
    app.set_sheet(0);
    app.set_page(1);
    app.set_contacts(crate::model(vec![crate::ui::Contact { name: "Anna".into(), ..Default::default() }]));
    let routes = app.global::<ContactRoutes>();
    let row = ContactEndpoint { key: "a".into(), peer: -1, nostr: true, pay_ready: true,
        tor_ready: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() };
    routes.set_rows(crate::model(vec![row.clone()]));
    let lamps = app.global::<Lamps>();
    lamps.set_nostr_tone(1);
    lamps.set_nostr_route("tor".into());
    lamps.set_tor_tone(1);
    app.set_addr_good(true);
    let result = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = result.clone();
    routes.on_payment(move |key, tor| log.borrow_mut().push((key.to_string(), tor)));
    app.invoke_choose_payment(0);
    let button = |s: &str| ElementHandle::find_by_element_id(&app, "PaymentMethods::method-choice")
        .find(|e| e.accessible_label().is_some_and(|label| label.starts_with(s)));
    screen.draw(360,800);
    assert_eq!(app.get_sheet(), 115);
    // the way was ready: Send was asked for at once; the list shows because nobody opened it here
    assert_eq!(*result.borrow(), [("a".to_string(), false)]);
    result.borrow_mut().clear();
    assert!(button("Auto · Nostr").and_then(|e| e.accessible_label()).is_some_and(|s| s.contains("Contact not verified")));
    // words that did not match stop the automatic choice
    routes.set_rows(crate::model(vec![ContactEndpoint { mismatch: true, ..row.clone() }]));
    screen.draw(360,800);
    assert!(button("Auto · Unavailable").is_some());
    // a checked channel comes before an unchecked one
    routes.set_rows(crate::model(vec![ContactEndpoint { address_verified: true, ..row.clone() }]));
    screen.draw(360,800);
    assert!(button("Auto · Tor").is_some());
    routes.set_rows(crate::model(vec![ContactEndpoint { verified: true, ..row.clone() }]));
    screen.draw(360,800);
    assert!(button("Auto · Nostr").is_some(), "choices: {:?}",
        ElementHandle::find_by_element_id(&app, "PaymentMethods::method-choice")
            .map(|e| e.accessible_label()).collect::<Vec<_>>());
    let g = app.global::<Glaux>();
    g.set_known(true);
    g.set_enabled(true);
    g.set_route("i2p".into());
    g.set_i2p_state("ready".into());
    g.set_i2p("test-contact.b32.i2p".into());
    let linked = |verified, mode| crate::model(vec![
        ContactEndpoint { peer: 1, mode, verified: true, address_verified: true, available: true, ..row.clone() },
        ContactEndpoint { peer: 0, mode, key: "mail".into(), glaux: true, verified, available: true, pay_ready: true, i2p: true, ..Default::default() },
    ]);
    routes.set_rows(linked(true, 0));
    screen.draw(360,800);
    // GlauxMail first; without I2P the relays, then Tor
    assert!(button("Auto · GlauxMail").is_some());
    g.set_i2p_state("starting".into());
    screen.draw(360,800);
    assert!(button("Auto · Nostr").is_some());
    lamps.set_nostr_tone(2);
    lamps.set_nostr_configured("tor".into());
    lamps.set_nostr_fault("payments".into());
    screen.draw(360,800);
    assert!(button("Auto · Tor").is_some());
    lamps.set_nostr_fault("chat".into());
    screen.draw(360,800);
    assert!(button("Auto · Nostr").is_some());
    lamps.set_nostr_fault("".into());
    lamps.set_nostr_tone(1);
    g.set_i2p_state("ready".into());
    routes.set_rows(linked(true, 1));
    screen.draw(360,800);
    assert!(button("Auto · GlauxMail").and_then(|e| e.accessible_label()).is_some_and(|s| s.contains("Recommended")));
    // the owner's choice for this person is the one marked, and the one paid by
    assert!(app.invoke_way_to_pay(0) == "GlauxMail");
    lamps.set_nostr_tone(3);
    lamps.set_tor_tone(3);
    screen.draw(360,800);
    assert!(button("Auto · GlauxMail").is_some());
    assert!(button("GlauxMail · Listening").is_some());
    g.set_problem("GlauxMail: no authenticated receipt from the contact".into());
    screen.draw(360,800);
    assert!(button("GlauxMail · Check status").is_some());
    assert!(button("Auto · GlauxMail · Service not confirmed").is_some());
    g.set_problem("".into());
    screen.draw(360,800);
    assert!(button("Auto · GlauxMail").is_some());
    routes.set_rows(linked(false, 0));
    screen.draw(360,800);
    assert!(button("Auto · GlauxMail").and_then(|e| e.accessible_label()).is_some_and(|s| s.contains("Contact not verified")));
    lamps.set_tor_tone(1);
    routes.set_rows(crate::model(vec![ContactEndpoint { verified: true, ..row.clone() }]));
    lamps.set_nostr_tone(3);
    screen.draw(360,800);
    // Tor works while Nostr is still starting
    assert!(button("Auto · Tor").is_some());
    routes.set_rows(crate::model(vec![ContactEndpoint { address_verified: true, ..row.clone() }]));
    screen.draw(360,800);
    assert!(result.borrow().is_empty());
    button("Auto · Tor").ok_or("missing Tor choice")?.invoke_accessible_default_action();
    assert_eq!(*result.borrow(), [("a".to_string(), true)]);
    routes.on_payment(|_, _| {});
    app.invoke_choose_payment(0);
    screen.draw(360,800);
    let manual = Rc::new(std::cell::Cell::new(-7));
    let picked = manual.clone();
    app.on_contact_pay(move |i| picked.set(i));
    button("Manual text").ok_or("missing Slatepack choice")?.invoke_accessible_default_action();
    // the text is made for this very person, and only by hand
    assert_eq!((manual.get(), app.get_send_to(), routes.get_pending_text().as_str()), (0, 0, "a"));
    assert_eq!(app.get_sheet(), 0);
    app.invoke_choose_payment(0);
    routes.set_rows(crate::model(vec![ContactEndpoint { key: "b".into(), ..row }]));
    screen.draw(360,800);
    assert!(button("Nostr").is_none());
    assert_eq!(result.borrow().len(),1);
    Ok(())
}

#[test]
fn picking_a_person_inside_send_goes_on_to_the_amount_without_sending() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes, Lamps};
    let screen = Screen::new()?;
    for (phone, w, h) in [(true, 360, 810), (false, 1280, 960)] {
        let app = screen.show(phone, w, h)?;
        crate::set_language(&app, "en");
        app.set_nostr_on(true);
        app.set_tor_address(true);
        app.set_addr_good(true);
        app.set_send_amount("1.25".into());
        let lamps = app.global::<Lamps>();
        lamps.set_nostr_tone(1);
        lamps.set_nostr_route("tor".into());
        lamps.set_tor_tone(1);
        let routes = app.global::<ContactRoutes>();
        let row = ContactEndpoint {
            key: "a".into(), peer: -1, nostr: true, verified: true, address_verified: true,
            pay_ready: true, tor_ready: true, pay_cooling: true, pay_stats: "1/2".into(),
            address: crate::SAMPLE_ADDRESS.into(), ..Default::default()
        };
        routes.set_rows(crate::model(vec![row.clone()]));
        let sent = Rc::new(std::cell::Cell::new(false));
        let flag = sent.clone();
        app.on_send_prepare(move |_,_,_,_| flag.set(true));
        screen.draw(w, h);
        labelled(&app, "Alicia")?.invoke_accessible_default_action();
        screen.draw(w, h);
        assert!(element(&app, "PaymentMethods::method-choice").is_err(), "no question about the way");
        element(&app, "SendSheet::send-amount-field")?;
        assert_eq!(app.get_send_to(), 0);
        assert_eq!(app.get_send_amount(), "1.25");
        assert!(element(&app, "SendSheet::chosen-contact")?.accessible_label().is_some_and(|s| s.contains("grin1 over Tor")));
        assert!(element(&app, "SendSheet::way-note")?.accessible_label().is_none_or(|s| s.contains("open now")));
        // no way at all: only then the list is shown
        app.set_send_to(-1);
        screen.draw(w, h);
        routes.set_rows(crate::model(vec![ContactEndpoint { mismatch: true, ..row }]));
        screen.draw(w, h);
        labelled(&app, "Alicia")?.invoke_accessible_default_action();
        screen.draw(w, h);
        element(&app, "PaymentMethods::method-choice")?;
        assert!(!sent.get());
        app.hide()?;
    }
    Ok(())
}

/// Paying a contact directly shows who sees the IP address, also on the last
/// step, and one press takes this payment over Tor. The setting stays as it was,
/// and the next contact starts from it again.
#[test]
fn one_payment_can_go_over_tor_without_touching_the_setting() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes, Lamps};
    let screen = Screen::new()?;
    for (phone, w, h) in [(true, 360, 810), (false, 1280, 960)] {
        let app = screen.show(phone, w, h)?;
        crate::set_language(&app, "en");
        app.set_nostr_on(true);
        app.set_tor_address(true);
        app.set_addr_good(true);
        app.set_contact_names(crate::model(vec!["Ada".into(), "Boris".into()]));
        app.set_glaux_contacts(crate::model(vec![false, false]));
        app.set_send_quote_ready(true);
        app.set_send_amount("1.25".into());
        let lamps = app.global::<Lamps>();
        lamps.set_nostr_tone(1);
        lamps.set_nostr_configured("direct".into());
        lamps.set_nostr_route("direct".into());
        let row = ContactEndpoint {
            key: "a".into(), peer: -1, nostr: true, verified: true, address_verified: true, pay_ready: true,
            address: crate::SAMPLE_ADDRESS.into(), ..Default::default()
        };
        app.global::<ContactRoutes>().set_rows(crate::model(vec![row.clone(), ContactEndpoint { key: "b".into(), ..row.clone() }]));
        let before = crate::ui_preferences(&app);
        app.set_send_to(0);
        screen.draw(w, h);
        let note = || element(&app, "SendSheet::way-note").ok().and_then(|it| it.accessible_label()).unwrap_or_default();
        assert!(note().contains("The relay sees your IP address."), "{w}: {}", note());
        // Tor not ready: no button and no alarm
        app.set_addr_good(false);
        screen.draw(w, h);
        assert!(element(&app, "SendSheet::tor-this-time").is_err());
        app.set_addr_good(true);
        for _ in 0..2 {
            if let Ok(next) = element(&app, "SendSheet::send-check") { next.invoke_accessible_default_action(); }
            screen.draw(w, h);
        }
        assert!(note().contains("The relay sees your IP address."), "{w}: said on the last step too");
        element(&app, "SendSheet::tor-this-time")?.invoke_accessible_default_action();
        screen.draw(w, h);
        assert!(note().contains("must be open now") && !note().contains("IP address"), "{w}: {}", note());
        assert!(element(&app, "SendSheet::tor-this-time").is_err());
        assert_eq!(crate::ui_preferences(&app), before, "no setting changes");
        assert_eq!(app.global::<Lamps>().get_nostr_payment_route(), "direct");
        app.set_send_to(1);
        // the change of the person is handled by the event loop
        screen.draw(w, h);
        slint::platform::update_timers_and_animations();
        screen.draw(w, h);
        screen.draw(w, h);
        assert!(note().contains("The relay sees your IP address."), "{w}: the next payment starts from the setting: {}", note());
        // GlauxMail with a fallback: what counts is whether this contact can be reached over I2P
        let mail = app.global::<Glaux>();
        mail.set_route("auto".into());
        mail.set_i2p("own".into());
        mail.set_i2p_state("ready".into());
        app.set_glaux_contacts(crate::model(vec![false, true]));
        app.global::<ContactRoutes>().set_rows(crate::model(vec![row.clone(), ContactEndpoint { key: "b".into(), glaux: true, ..row.clone() }]));
        screen.draw(w, h);
        assert!(note().contains("This contact may see your IP address."), "{w}: {}", note());
        app.global::<ContactRoutes>().set_rows(crate::model(vec![row.clone(), ContactEndpoint { key: "b".into(), glaux: true, i2p: true, ..row }]));
        screen.draw(w, h);
        assert!(!note().contains("IP address"), "{w}: {}", note());
        app.hide()?;
    }
    Ok(())
}

#[test]
fn linked_contact_selects_one_explicit_payment_channel_even_with_a_neighbour_off() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes};
    let screen = Screen::new()?;
    let app = screen.show(true, 360, 810)?;
    app.set_tor_address(true);
    app.set_contact_names(crate::model(vec!["Ada".into(), "Ada".into()]));
    app.global::<ContactRoutes>().set_count(1);
    app.global::<ContactRoutes>().set_rows(crate::model(vec![
        ContactEndpoint { peer: 1, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
        ContactEndpoint { peer: 0, glaux: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
    ]));
    app.set_send_quote_ready(true);
    app.set_send_to(0);
    let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = calls.clone();
    app.on_send_prepare(move |_, to, address, auto| log.borrow_mut().push((to,address.to_string(),auto)));
    screen.draw(360,810);
    assert_eq!(element(&app, "SendSheet::send-check")?.accessible_enabled(), Some(false));
    for (channel, target) in [("channel-glaux", 1), ("channel-tor", -2), ("channel-nostr", 0)] {
        if target == 0 {
            app.set_nostr_on(true);
            app.global::<Glaux>().set_enabled(false);
        }
        let choice = element(&app, &format!("SendSheet::{channel}"))?;
        assert!(choice.absolute_position().x >= 0. && choice.absolute_position().x + choice.size().width <= 361.);
        choice.invoke_accessible_default_action();
        screen.draw(360,810);
        screen.submit(&app)?;
        let expected = if target == -2 { crate::SAMPLE_ADDRESS } else { "" };
        assert_eq!(calls.borrow().last(), Some(&(target,expected.to_string(),target != -2)));
        screen.draw(360,810);
    }
    assert_eq!(calls.borrow().len(), 3);
    Ok(())
}

#[test]
fn explicit_tor_from_a_contact_is_consumed_once_and_never_follows_a_new_recipient(
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes};
    let screen = Screen::new()?;
    let app = screen.show(true, 360, 810)?;
    app.set_sheet(0);
    screen.draw(360, 810);
    app.set_tor_address(true);
    app.set_nostr_on(true);
    let routes = app.global::<ContactRoutes>();
    routes.set_rows(crate::model(vec![
        ContactEndpoint { key: "n".into(), peer: 1, nostr: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
        ContactEndpoint { key: "g".into(), peer: 0, glaux: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
    ]));
    routes.set_pending_tor("n".into());
    app.set_send_to(0);
    app.set_send_quote_ready(true);
    let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = calls.clone();
    app.on_send_prepare(move |_, to, _, _| log.borrow_mut().push(to));
    app.set_sheet(1);
    screen.draw(360, 810);
    assert!(routes.get_pending_tor().is_empty());
    screen.submit(&app)?;
    app.set_send_to(1);
    screen.draw(360, 810);
    screen.submit(&app)?;
    app.set_sheet(0);
    screen.draw(360, 810);
    app.set_send_to(0);
    app.set_sheet(1);
    screen.draw(360, 810);
    // Closing a payment invalidates its fee quote. A new form must wait for a fresh one.
    assert!(!app.get_send_quote_ready());
    screen.submit(&app)?;
    assert_eq!(*calls.borrow(), [-2, 1]);
    app.set_send_quote_ready(true);
    screen.draw(360, 810);
    screen.submit(&app)?;
    assert_eq!(*calls.borrow(), [-2, 1, 0]);
    Ok(())
}

/// Before a name is typed, Send offers the contacts paid last, newest
/// first; where nobody was paid yet, the first five of the list as before.
#[test]
fn send_offers_first_the_contacts_paid_last() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    for (phone, width, height) in [(false, 1280, 960), (true, 360, 720)] {
        let app = screen.show(phone, width, height)?;
        slint::select_bundled_translation("")?;
        app.set_contact_names(crate::model(["Ada", "Bo", "Cy", "Di", "Ed", "Flo", "Gus"].map(SharedString::from).to_vec()));
        app.set_send_ways_open(false);
        app.set_send_to(-1);
        screen.draw(width, height);
        labelled(&app, "Contact list")?;
        labelled(&app, "Ed")?;
        assert!(labelled(&app, "Flo").is_err() && labelled(&app, "Paid recently").is_err(), "the first five at width {width}");
        app.set_send_recent(crate::model(vec![6, 2]));
        screen.draw(width, height);
        labelled(&app, "Paid recently")?;
        let (gus, cy) = (labelled(&app, "Gus")?, labelled(&app, "Cy")?);
        assert!(gus.absolute_position().x < cy.absolute_position().x, "the newest comes first at width {width}");
        assert!(labelled(&app, "Ada").is_err(), "only those paid are offered at width {width}");
        // a place that is no contact any more is passed by
        app.set_send_recent(crate::model(vec![9, 1]));
        screen.draw(width, height);
        labelled(&app, "Bo")?;
    }
    Ok(())
}

fn labelled(app: &App, label: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .next()
        .ok_or_else(|| TestFailure::new(format_args!("expected visible control {label:?}")))
}

struct Screen {
    window: Rc<MinimalSoftwareWindow>,
}

impl Screen {

    fn amount(&self, app: &App) -> TestResult<()> {
        element(app, "SendSheet::send-amount-field")?;
        Ok(())
    }

    /// Opens what an ordinary payment does not need.
    fn options(&self, app: &App) -> TestResult<()> {
        if element(app, "SendSheet::flow-outputs").is_err() {
            element(app, "SendSheet::more-options")?.invoke_accessible_default_action();
            slint::platform::update_timers_and_animations();
        }
        Ok(())
    }

    fn submit(&self, app: &App) -> TestResult<()> {
        self.amount(app)?;
        if app.get_send_to() == -1 {
            element(app, "SendSheet::copy-slatepack")?.invoke_accessible_default_action();
            slint::platform::update_timers_and_animations();
            return Ok(());
        }
        let check = element(app, "SendSheet::send-check")?;
        let ready = check.accessible_enabled() == Some(true);
        check.invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        if !ready {
            assert!(element(app, "SendSheet::prepare-payment").is_err());
            return Ok(());
        }
        element(app, "SendSheet::prepare-payment")?.invoke_accessible_default_action();
        element(app, "SendSheet::edit-amount")?.invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        Ok(())
    }
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let window = crate::keys_tests::window()?;
        Ok(Self { window })
    }

    fn show(&self, phone: bool, width: u16, height: u16) -> Result<App, Box<dyn std::error::Error>> {
        let app = App::new()?;
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.set_page(4);
        app.set_sheet(1);
        // These tests are of the ways of delivery by name, which are one press away
        app.set_send_ways_open(true);
        app.set_tor_on(true);
        app.set_nostr_on(false);
        app.global::<Device>().set_phone(phone);
        app.global::<Glaux>().set_enabled(true);
        app.global::<Find>().on_matches(|name, part| name.to_lowercase().contains(&part.trim().to_lowercase()));
        app.set_contact_names(crate::model(
            ["Alicia", "Mira", "Older", "Contact 4", "Contact 5", "Contact 6", "Contact 7", "Contact 8", "Contact 9", "Contact 10"]
                .into_iter().map(SharedString::from).collect(),
        ));
        app.set_glaux_contacts(crate::model(vec![false, true, true]));
        app.set_needs_signed_invite(crate::model(vec![false, false, true]));
        app.show()?;
        self.window.set_size(PhysicalSize::new(u32::from(width), u32::from(height)));
        Ok(app)
    }

    fn draw(&self, width: u16, height: u16) {
        let width = usize::from(width);
        let mut frame = vec![PremultipliedRgbaColor::default(); width.saturating_mul(usize::from(height))];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| { renderer.render(&mut frame, width); });
    }

    fn scroll_to_end(&self, width: u16, height: u16) {
        self.window.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(f32::from(width) / 2., f32::from(height) / 2.),
            delta_x: 0.,
            delta_y: -2000.,
        });
        self.draw(width, height);
    }
}

#[test]
fn contact_picker_shows_routes_and_reasons_and_keeps_indices_when_filtered() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    for (phone, width, height) in [(false, 1280, 960), (true, 360, 720)] {
        let app = screen.show(phone, width, height)?;
        slint::select_bundled_translation("")?;
        let draw = || screen.draw(width, height);
        draw();
        assert!(element(&app, PICKER).is_err());
        assert!(labelled(&app, "Mira · GlauxMail").is_err(), "no contact list in the payment form");
        assert_eq!(element(&app, CONTACT_OPTION)?.accessible_label().as_deref(), Some("To a contact…"));
        element(&app, CONTACT_OPTION)?.invoke_accessible_default_action();
        draw();

        let card = element(&app, PICKER)?;
        let position = card.absolute_position();
        let size = card.size();
        assert!(position.x >= 0. && position.x + size.width <= f32::from(width));
        let choice = element(&app, CONTACT_OPTION)?;
        assert!(position.y + 1. >= choice.absolute_position().y + choice.size().height,
            "the contact picker belongs below the payment delivery choice");
        assert!(position.y + size.height <= f32::from(height) + 1.,
            "the contact picker must fit in the visible payment form");

        for (label, reason) in [
            ("Alicia · Nostr · Tor", "Nostr is turned off."),
            ("Older · GlauxMail", "Ask your contact for a new signed GlauxMail invitation (glaux2)."),
        ] {
            let row = labelled(&app, label)?;
            assert_eq!(row.accessible_enabled(), Some(false));
            assert_eq!(row.accessible_description().as_deref(), Some(reason));
            row.invoke_accessible_default_action();
            assert_eq!(app.get_send_to(), -1, "an unusable route cannot select a contact");
        }

        labelled(&app, "Find by name")?;
        app.set_send_contact_query("contact 10".into());
        draw();
        assert!(labelled(&app, "Mira · GlauxMail").is_err());
        assert_eq!(labelled(&app, "Contact 10 · Nostr · Tor")?.accessible_enabled(), Some(false));
        app.set_send_contact_query("mira".into());
        draw();
        assert!(labelled(&app, "Contact 10 · Nostr · Tor").is_err());
        labelled(&app, "Mira · GlauxMail")?.invoke_accessible_default_action();
        draw();
        assert_eq!(app.get_send_to(), 1);
        assert!(element(&app, PICKER).is_err());
        assert_eq!(element(&app, "SendSheet::chosen-contact")?.accessible_label().as_deref(), Some("To a contact: Mira · GlauxMail"));

        labelled(&app, "Change")?.invoke_accessible_default_action();
        assert!(app.get_send_contact_query().is_empty());
        app.set_nostr_on(true);
        app.global::<Glaux>().set_enabled(false);
        draw();
        assert_eq!(labelled(&app, "Mira · GlauxMail")?.accessible_description().as_deref(), Some("GlauxMail is turned off."));
        labelled(&app, "Alicia · Nostr · Tor")?.invoke_accessible_default_action();
        draw();
        assert_eq!(app.get_send_to(), 0);
        assert_eq!(element(&app, "SendSheet::chosen-contact")?.accessible_label().as_deref(), Some("To a contact: Alicia · Nostr · Tor"));
        app.hide()?;
    }
    Ok(())
}

#[test]
fn by_hand_prevents_opening_the_contact_picker() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    let (width, height) = (360, 720);
    let app = screen.show(true, width, height)?;
    app.set_nostr_on(true);
    screen.draw(width, height);
    element(&app, CONTACT_OPTION)?.invoke_accessible_default_action();
    screen.draw(width, height);
    element(&app, PICKER)?;
    let settings = app.global::<Settings>();
    settings.set_by_hand(true);
    screen.draw(width, height);
    assert!(element(&app, PICKER).is_err());
    let button = element(&app, CONTACT_OPTION)?;
    assert_eq!(button.accessible_enabled(), Some(false));
    button.invoke_accessible_default_action();
    screen.draw(width, height);
    assert!(element(&app, PICKER).is_err());
    assert_eq!(app.get_send_to(), -1);
    Ok(())
}

#[test]
fn contact_search_accepts_text_from_the_picker_field() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::PointerEventButton;
    let screen = Screen::new()?;
    for (phone, width, height) in [(false, 1280, 960), (true, 360, 720)] {
        let app = screen.show(phone, width, height)?;
        slint::select_bundled_translation("")?;
        screen.draw(width, height);
        element(&app, CONTACT_OPTION)?.invoke_accessible_default_action();
        screen.draw(width, height);
        let search = ElementHandle::find_by_accessible_label(&app, "Find by name")
            .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
            .ok_or_else(|| TestFailure::new(format_args!("expected editable search field")))?;
        let top_left = search.absolute_position();
        let size = search.size();
        let position = LogicalPosition::new(size.width.mul_add(0.5, top_left.x), size.height.mul_add(0.5, top_left.y));
        let view = screen.window.window();
        let button = PointerEventButton::Left;
        view.dispatch_event(WindowEvent::PointerMoved { position });
        view.dispatch_event(WindowEvent::PointerPressed { position, button });
        view.dispatch_event(WindowEvent::PointerReleased { position, button });
        element(&app, PICKER)?;
        for letter in "mira".chars() {
            let text: SharedString = letter.to_string().into();
            view.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            view.dispatch_event(WindowEvent::KeyReleased { text });
        }
        screen.draw(width, height);
        assert_eq!(app.get_send_contact_query().as_str(), "mira", "search input at width {width}");
        labelled(&app, "Mira · GlauxMail")?;
        assert!(labelled(&app, "Alicia · Nostr · Tor").is_err());
        app.hide()?;
    }
    Ok(())
}

/// The first step asks whom in one field. A name opens the list of
/// contacts filtered by it, an address is taken as the address, and the ways
/// of delivery by name stay folded until asked for.
#[test]
fn the_whom_field_takes_a_name_or_an_address_and_keeps_the_ways_folded() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::PointerEventButton;
    let screen = Screen::new()?;
    for (phone, width, height) in [(false, 1280, 960), (true, 360, 720)] {
        for (typed, address) in [("mira", false), (crate::SAMPLE_ADDRESS, true)] {
            let app = screen.show(phone, width, height)?;
            slint::select_bundled_translation("")?;
            crate::live::wire_commands(&app);
            app.set_send_ways_open(false);
            app.set_tor_address(true);
            app.set_send_to(-2);
            screen.draw(width, height);
            assert!(element(&app, CONTACT_OPTION).is_err(), "the ways are folded at width {width}");
            labelled(&app, "Another way of delivery")?;
            assert!(labelled(&app, "Recipient's address").is_err(), "one field, not two, at width {width}");
            let whom = ElementHandle::find_by_accessible_label(&app, "Whom")
                .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
                .ok_or_else(|| TestFailure::new(format_args!("expected the whom field")))?;
            let top_left = whom.absolute_position();
            let size = whom.size();
            let position = LogicalPosition::new(size.width.mul_add(0.5, top_left.x), size.height.mul_add(0.5, top_left.y));
            let view = screen.window.window();
            let button = PointerEventButton::Left;
            view.dispatch_event(WindowEvent::PointerMoved { position });
            view.dispatch_event(WindowEvent::PointerPressed { position, button });
            view.dispatch_event(WindowEvent::PointerReleased { position, button });
            for letter in typed.chars() {
                let text: SharedString = letter.to_string().into();
                view.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                view.dispatch_event(WindowEvent::KeyReleased { text });
            }
            screen.draw(width, height);
            if address {
                // the address is taken whole: the field of the address shows it, and nobody is asked to pick a way
                assert_eq!(app.get_send_to(), -2, "width {width}");
                labelled(&app, "Recipient's address")?;
                assert!(ElementHandle::find_by_accessible_label(&app, "Whom")
                    .all(|field| field.accessible_role() != Some(AccessibleRole::TextInput)), "width {width}");
                assert!(element(&app, PICKER).is_err());
            } else {
                assert_eq!(app.get_send_contact_query().as_str(), "mira", "width {width}");
                element(&app, PICKER)?;
                labelled(&app, "Mira · GlauxMail")?;
                assert!(labelled(&app, "Alicia · Nostr · Tor").is_err());
            }
            assert!(element(&app, CONTACT_OPTION).is_err(), "typing opens no ways at width {width}");
            // asked for, the ways are there as before
            app.set_send_ways_open(true);
            screen.draw(width, height);
            element(&app, CONTACT_OPTION)?;
            app.hide()?;
        }
    }
    Ok(())
}

/// A damaged address must not become a payment by hand without a word.
#[test]
fn a_text_that_names_nobody_stops_the_first_step() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    let (width, height) = (390, 930);
    let app = screen.show(true, width, height)?;
    slint::select_bundled_translation("")?;
    crate::live::wire_commands(&app);
    app.set_contact_names(slint::ModelRc::default());
    app.set_send_ways_open(false);
    app.set_send_to(-1);
    screen.draw(width, height);
    app.set_send_quote_ready(true);
    screen.draw(width, height);
    let next = |app: &App| Ok::<_, Box<dyn std::error::Error>>(element(app, "SendSheet::send-check")?.accessible_enabled());
    let copy = |app: &App| Ok::<_, Box<dyn std::error::Error>>(element(app, "SendSheet::copy-slatepack")?.accessible_enabled());
    // nobody is named: there is nobody to send to, and a text can be made
    assert_eq!((next(&app)?, copy(&app)?), (Some(false), Some(true)), "nobody is named yet");
    for code in ["ru", "de", "fr", "es", "tr", "zh", "ja", "ko", ""] {
        slint::select_bundled_translation(code)?;
        screen.draw(width, height);
        let way = element(&app, "SendSheet::copy-slatepack")?;
        assert!(way.absolute_position().x >= 0. && way.absolute_position().x + way.size().width <= width as f32, "{code}");
    }
    whom_field(&app)?.set_accessible_value(crate::SAMPLE_ADDRESS.get(..40).unwrap_or_default());
    screen.draw(width, height);
    assert!(element(&app, "SendSheet::send-check").is_err(), "a cut address has nobody to be sent to");
    assert_eq!(copy(&app)?, Some(false), "a cut address is not dropped in silence");
    // chosen by its name, the way by hand is open again
    app.set_send_ways_open(true);
    screen.draw(width, height);
    assert_eq!(copy(&app)?, Some(true));
    app.set_send_ways_open(false);
    whom_field(&app)?.set_accessible_value("");
    // the way left from the last time does not matter while nobody is named
    for left in [-1, -2] {
        app.set_send_to(left);
        screen.draw(width, height);
        assert_eq!((next(&app)?, copy(&app)?), (Some(false), Some(true)), "{left}");
        element(&app, "SendSheet::send-amount-field")?;
    }
    Ok(())
}

/// An address typed for one person never goes along with a payment text for another.
#[test]
fn a_text_made_for_a_person_forgets_the_address_typed_before() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes};
    let screen = Screen::new()?;
    let app = screen.show(true, 360, 810)?;
    slint::select_bundled_translation("")?;
    crate::live::wire_commands(&app);
    app.set_nostr_on(false);
    app.set_contact_names(crate::model(vec!["Bob".into()]));
    app.global::<ContactRoutes>().set_rows(crate::model(vec![ContactEndpoint { key: "b".into(), peer: -1, ..Default::default() }]));
    app.set_send_ways_open(false);
    app.set_send_to(-1);
    let said = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = said.clone();
    app.on_send_prepare(move |_, to, address, _| log.borrow_mut().push((to, address.to_string())));
    app.set_sheet(1);
    screen.draw(360, 810);
    whom_field(&app)?.set_accessible_value(crate::SAMPLE_ADDRESS);
    screen.draw(360, 810);
    ElementHandle::find_by_accessible_label(&app, "Bob").find(|it| it.accessible_role() == Some(AccessibleRole::Button))
        .ok_or("no pill of the person")?.invoke_accessible_default_action();
    screen.draw(360, 810);
    ElementHandle::find_by_element_id(&app, "PaymentMethods::method-choice")
        .find(|it| it.accessible_label().is_some_and(|label| label.starts_with("Manual text")))
        .ok_or("no way by hand")?.invoke_accessible_default_action();
    screen.draw(360, 810);
    app.set_send_quote_ready(true);
    screen.draw(360, 810);
    // the person stays named, so the payment is written down for them
    assert_eq!(app.get_send_to(), 0);
    assert!(element(&app, "SendSheet::send-check").is_err(), "by hand was chosen: nothing goes over a channel");
    element(&app, "SendSheet::copy-slatepack")?.invoke_accessible_default_action();
    assert_eq!(*said.borrow(), [(-1, String::new())]);
    Ok(())
}

#[test]
fn the_list_of_contacts_opens_from_the_line_of_whom() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    for (width, height, phone) in [(360, 800, true), (890, 960, false)] {
        let app = screen.show(phone, width, height)?;
        slint::select_bundled_translation("")?;
        crate::live::wire_commands(&app);
        app.set_send_ways_open(false);
        app.set_send_to(-1);
        screen.draw(width, height);
        let sign = || element(&app, "SendSheet::whom-contacts");
        let (at, size) = (sign()?.absolute_position(), sign()?.size());
        assert!(size.width >= 44. && size.height >= 44. && at.x + size.width <= f32::from(width), "{width}");
        assert_eq!(sign()?.accessible_label().as_deref(), Some("Choose a payment contact"));
        let open = || ElementHandle::find_by_element_type_name(&app, "SendContactPicker").next().is_some();
        assert!(!open(), "{width}");
        sign()?.invoke_accessible_default_action();
        screen.draw(width, height);
        assert!(open(), "{width}: the list is open");
        sign()?.invoke_accessible_default_action();
        screen.draw(width, height);
        assert!(!open(), "{width}: and put away again");
        // with nobody in the book the same sign leads to adding somebody
        app.set_contact_names(slint::ModelRc::default());
        screen.draw(width, height);
        sign()?.invoke_accessible_default_action();
        screen.draw(width, height);
        assert!(ElementHandle::find_by_accessible_label(&app, "Add a contact").next().is_some(), "{width}: an empty book");
    }
    Ok(())
}

/// The sum and one press give the text, whoever the payment is for.
#[test]
fn the_slatepack_is_one_press_from_the_sum() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{ContactEndpoint, ContactRoutes};
    let screen = Screen::new()?;
    for (width, height, phone) in [(320, 1000, true), (360, 1000, true), (890, 1100, false)] {
        let app = screen.show(phone, width, height)?;
        slint::select_bundled_translation("")?;
        crate::live::wire_commands(&app);
        app.set_tor_address(true);
        app.set_send_ways_open(false);
        app.set_contact_names(crate::model(vec!["Ada".into(), "Bob".into()]));
        app.global::<ContactRoutes>().set_rows(crate::model(vec![
            ContactEndpoint { key: "a".into(), peer: -1, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
            ContactEndpoint { key: "b".into(), peer: -1, ..Default::default() },
        ]));
        let said = Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = said.clone();
        app.on_send_prepare(move |amount, to, address, auto| log.borrow_mut().push((amount.to_string(), to, address.to_string(), auto)));
        app.set_send_to(-2);
        app.set_send_amount("1.5".into());
        app.set_send_quote_ready(false);
        screen.draw(width, height);
        let copy = || element(&app, "SendSheet::copy-slatepack");
        assert_eq!(copy()?.accessible_enabled(), Some(false), "no fee is known yet");
        copy()?.invoke_accessible_default_action();
        assert!(said.borrow().is_empty());
        app.set_send_quote_line("Network fee 0.023 GRIN".into());
        app.set_send_quote_ready(true);
        for code in ["ru", "de", "fr", "es", "tr", "zh", "ja", "ko", ""] {
            slint::select_bundled_translation(code)?;
            screen.draw(width, height);
            for id in ["SendSheet::copy-slatepack", "SendSheet::send-check", "SendSheet::send-fee-summary"] {
                let it = element(&app, id)?;
                assert!(it.absolute_position().x >= 0. && it.absolute_position().x + it.size().width <= f32::from(width), "{code} {width} {id}");
            }
        }
        // nobody named
        copy()?.invoke_accessible_default_action();
        assert_eq!(said.borrow().last(), Some(&("1.5".into(), -1, String::new(), false)));
        // a contact with an address, and one without
        for (person, address) in [(0, crate::SAMPLE_ADDRESS), (1, "")] {
            app.set_send_to(person);
            screen.draw(width, height);
            copy()?.invoke_accessible_default_action();
            assert_eq!(said.borrow().last(), Some(&("1.5".into(), -1, address.to_string(), false)));
            assert_eq!(app.get_send_to(), person, "the person stays named");
        }
        // an address: sent after a look, or taken as a text at once
        app.set_send_to(-2);
        screen.draw(width, height);
        whom_field(&app)?.set_accessible_value(crate::SAMPLE_ADDRESS);
        screen.draw(width, height);
        copy()?.invoke_accessible_default_action();
        assert_eq!(said.borrow().last(), Some(&("1.5".into(), -1, crate::SAMPLE_ADDRESS.into(), false)));
        let before = said.borrow().len();
        element(&app, "SendSheet::send-check")?.invoke_accessible_default_action();
        screen.draw(width, height);
        assert_eq!(said.borrow().len(), before, "Send shows the check first");
        element(&app, "SendSheet::prepare-payment")?.invoke_accessible_default_action();
        assert_eq!(said.borrow().last(), Some(&("1.5".into(), -2, crate::SAMPLE_ADDRESS.into(), false)));
        // one payment at a time
        element(&app, "SendSheet::edit-amount")?.invoke_accessible_default_action();
        app.set_sheet_busy(true);
        screen.draw(width, height);
        let before = said.borrow().len();
        copy()?.invoke_accessible_default_action();
        assert_eq!(said.borrow().len(), before);
        app.hide()?;
    }
    Ok(())
}

fn whom_field(app: &App) -> Result<ElementHandle, Box<dyn std::error::Error>> {
    ElementHandle::find_by_accessible_label(app, "Whom")
        .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
        .ok_or_else(|| TestFailure::new(format_args!("expected the whom field")).into())
}

#[test]
fn contact_picker_and_its_controls_fit_a_phone_in_seven_languages() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    let (width, height) = (360, 720);
    let app = screen.show(true, width, height)?;
    for language in ["", "ru", "de", "fr", "zh", "ja", "ko", "tr", "es"] {
        slint::select_bundled_translation(language)?;
        app.global::<Settings>().set_language(if language.is_empty() { "en" } else { language }.into());
        screen.draw(width, height);
        element(&app, CONTACT_OPTION)?.invoke_accessible_default_action();
        screen.draw(width, height);
        let card = element(&app, PICKER)?;
        let row = labelled(&app, "Alicia · Nostr · Tor")?;
        let left = row.absolute_position().x;
        assert!(left >= card.absolute_position().x && left + row.size().width <= f32::from(width), "{language}: row escapes the picker");
        assert!(row.size().height >= 44., "{language}: contact row below tap size");
        assert_eq!(row.accessible_role(), Some(AccessibleRole::Button));
        assert!(row.accessible_description().is_some_and(|text| !text.is_empty()));
        app.set_sheet(0);
        screen.draw(width, height);
        app.set_sheet(1);
        // the ways fold again when the window closes
        app.set_send_ways_open(true);
    }
    Ok(())
}

#[test]
fn automatic_contact_signing_follows_settings_and_can_be_changed_per_payment() -> Result<(), Box<dyn std::error::Error>> {
    use std::cell::Cell;
    let screen = Screen::new()?;
    let app = screen.show(true, 390, 930)?;
    app.set_nostr_on(true);
    app.set_send_to(0);
    app.set_contact_tor_wait(true);
    app.set_send_quote_ready(true);
    let prepared = Rc::new(Cell::new(None));
    let seen = prepared.clone();
    app.on_send_prepare(move |_, to, _, automatic| seen.set(Some((to, automatic))));
    let bridge_check = Rc::new(Cell::new(false));
    let opened = bridge_check.clone();
    app.on_sign_try_bridges(move || opened.set(true));
    screen.draw(390, 930);

    element(&app, "SendSheet::tor-bridges-link")?.invoke_accessible_default_action();
    assert!(bridge_check.get());
    screen.options(&app)?;
    let sign = "SendSheet::flow-sign";
    assert_eq!(element(&app, sign)?.accessible_checked(), Some(true));
    screen.submit(&app)?;
    assert_eq!(prepared.get(), Some((0, true)));
    element(&app, sign)?.invoke_accessible_default_action();
    assert_eq!(element(&app, sign)?.accessible_checked(), Some(false));
    screen.submit(&app)?;
    assert_eq!(prepared.get(), Some((0, false)));
    assert!(app.global::<Settings>().get_auto_finalize_contacts());

    app.set_send_to(1);
    screen.draw(390, 930);
    screen.amount(&app)?;
    screen.options(&app)?;
    assert_eq!(element(&app, sign)?.accessible_checked(), Some(true));
    app.global::<Settings>().set_auto_finalize_contacts(false);
    app.set_send_to(0);
    screen.draw(390, 930);
    screen.amount(&app)?;
    screen.options(&app)?;
    assert_eq!(element(&app, sign)?.accessible_checked(), Some(false));
    element(&app, sign)?.invoke_accessible_default_action();
    screen.submit(&app)?;
    assert_eq!(prepared.get(), Some((0, true)));
    assert!(!app.global::<Settings>().get_auto_finalize_contacts());
    app.set_send_to(-1);
    screen.draw(390, 930);
    assert!(element(&app, sign).is_err());
    screen.submit(&app)?;
    assert_eq!(prepared.get(), Some((-1, false)));
    Ok(())
}

#[test]
fn starting_nostr_keeps_a_contact_payment_waiting_for_readiness() -> Result<(), Box<dyn std::error::Error>> {
    use std::cell::Cell;
    let screen = Screen::new()?;
    let app = screen.show(true, 390, 930)?;
    app.set_nostr_on(true);
    app.set_send_to(0);
    app.set_send_amount("1.50".into());
    app.set_send_quote_ready(true);
    app.set_send_contact_retry(true);
    app.set_contact_transport_starting(true);
    let submitted = Rc::new(Cell::new(None));
    let seen = submitted.clone();
    app.on_send_prepare(move |_, to, _, _| seen.set(Some(to)));

    let button = "SendSheet::prepare-payment";
    let hint = "SendSheet::contact-wait-hint";
    screen.draw(390, 930);
    element(&app, hint)?;
    assert_eq!(element(&app, button)?.accessible_enabled(), Some(false));
    element(&app, button)?.invoke_accessible_default_action();
    assert_eq!(submitted.get(), None);
    assert_eq!(app.get_send_to(), 0);
    assert_eq!(app.get_send_amount().as_str(), "1.50");

    app.set_contact_transport_starting(false);
    screen.draw(390, 930);
    assert!(element(&app, hint).is_err());
    assert_eq!(submitted.get(), None, "readiness does not submit a payment");
    element(&app, button)?.invoke_accessible_default_action();
    assert_eq!(submitted.get(), Some(0));

    app.set_send_contact_retry(false);
    app.set_contact_transport_starting(true);
    for to in [1, -1] {
        app.set_send_to(to);
        screen.draw(390, 930);
        assert!(element(&app, hint).is_err());
        screen.submit(&app)?;
        assert_eq!(submitted.get(), Some(to));
    }
    Ok(())
}

#[test]
fn fee_controls_and_preview_fit_phone_and_require_a_quote() -> Result<(), Box<dyn std::error::Error>> {
    use std::cell::Cell;
    let screen = Screen::new()?;
    let (width, height) = (360, 860);
    // Tall enough that the fee block under the MEMO link is laid out
    let app = screen.show(true, width, height)?;
    let calls = Rc::new(Cell::new(0u32));
    let seen = calls.clone();
    app.on_send_prepare(move |_, _, _, _| seen.set(seen.get().saturating_add(1)));
    assert!(app.get_send_auto_fee());
    assert!(!app.get_send_includes_fee());
    app.set_send_includes_fee(true);
    app.set_send_auto_fee(false);
    let button = "SendSheet::copy-slatepack";
    app.set_send_to(-1);
    screen.draw(width, height);
    screen.amount(&app)?;
    screen.options(&app)?;
    // Exercise a wide fee line while switching all static layout strings.
    app.set_send_quote_line("Netzwerkgebühr 0.023 GRIN · Empfänger erhält 999.977 · Abbuchung 1000.00".into());
    for language in ["", "ru", "de", "fr", "zh", "ja", "ko", "tr", "es"] {
        slint::select_bundled_translation(language)?;
        app.global::<Settings>().set_language(if language.is_empty() { "en" } else { language }.into());
        screen.draw(width, height);
        for id in [
            "SendSheet::send-amount-field",
            "SendSheet::send-share-field",
            "SendSheet::send-share-ten",
            "SendSheet::send-share-twenty-five",
            "SendSheet::send-all-funds",
            "SendSheet::send-fee-summary",
            "SendSheet::flow-includes-fee",
            "SendSheet::flow-auto-fee",
        ] {
            let control = element(&app, id)?;
            let left = control.absolute_position().x;
            assert!(left >= 0. && left + control.size().width <= f32::from(width),
                "{language}: {id} escapes the sheet at {left} with width {}", control.size().width);
        }
    }
    let includes_fee = element(&app, "SendSheet::flow-includes-fee")?;
    let auto_fee = element(&app, "SendSheet::flow-auto-fee")?;
    assert_eq!(includes_fee.accessible_checked(), Some(true));
    assert_eq!(auto_fee.accessible_checked(), Some(false));
    includes_fee.invoke_accessible_default_action();
    auto_fee.invoke_accessible_default_action();
    assert!(!app.get_send_includes_fee());
    assert!(app.get_send_auto_fee());
    screen.scroll_to_end(width, height);
    let prepare = element(&app, button)?;
    assert_eq!(prepare.accessible_enabled(), Some(false));
    prepare.invoke_accessible_default_action();
    assert_eq!(calls.get(), 0);
    app.set_send_quote_ready(true);
    screen.draw(width, height);
    screen.submit(&app)?;
    assert_eq!(calls.get(), 1);
    slint::select_bundled_translation("")?;
    app.set_sheet_busy(true);
    screen.draw(width, height);
    let close = labelled(&app, "Close")?;
    assert_eq!(close.accessible_enabled(), Some(false));
    close.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 1);
    assert_eq!(element(&app, "SendSheet::flow-includes-fee")?.accessible_enabled(), Some(false));
    app.set_sheet_busy(false);
    app.set_sheet(0);
    screen.draw(width, height);
    app.set_sheet(1);
    screen.draw(width, height);
    assert!(app.get_send_auto_fee());
    assert!(!app.get_send_includes_fee());
    Ok(())
}

#[test]
fn hiding_gate_instructions_keeps_the_memo_and_fee_guard() -> Result<(), Box<dyn std::error::Error>> {
    let screen = Screen::new()?;
    let app = screen.show(false, 1000, 1800)?;
    slint::select_bundled_translation("")?;
    crate::live::wire_test_send_amounts(&app);
    app.set_send_to(-1);
    app.set_balance("10.00".into());
    app.set_send_amount("1".into());
    app.set_send_auto_fee(true);
    app.set_send_includes_fee(true);
    screen.draw(1000, 1800);
    let toggle = || element(&app, "SendSheet::memo-toggle");
    assert!(toggle().is_err(), "an exchange is not part of the first step");
    screen.amount(&app)?;
    screen.options(&app)?;
    screen.draw(1000, 1800);
    toggle()?.invoke_accessible_default_action();
    screen.draw(1000, 1800);
    let field = ElementHandle::find_by_accessible_label(&app, "Your MEMO on Gate")
        .find(|e| e.accessible_role() == Some(AccessibleRole::TextInput))
        .ok_or("MEMO input missing")?;
    field.mock_single_click(slint::platform::PointerEventButton::Left);
    let window = screen.window.window();
    for digit in ["0", "3"] {
        window.dispatch_event(WindowEvent::KeyPressed { text: digit.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: digit.into() });
    }
    assert_eq!(app.get_send_amount(), "1.03");
    assert!(!app.get_send_auto_fee() && !app.get_send_includes_fee());
    toggle()?.invoke_accessible_default_action();
    screen.draw(1000, 1800);
    screen.amount(&app)?;
    let ready = || element(&app, "SendSheet::copy-slatepack").map(|b| b.accessible_enabled());
    app.set_send_quote_ready(true);
    assert_eq!(ready()?, Some(true));
    assert_eq!(element(&app, "SendSheet::send-share-ten")?.accessible_enabled(), Some(false));
    app.set_send_amount("1.30".into());
    app.set_send_quote_ready(true);
    assert_eq!(ready()?, Some(false));
    app.set_send_amount("1.03".into());
    app.set_send_includes_fee(true);
    app.set_send_quote_ready(true);
    assert_eq!(ready()?, Some(false));
    app.hide()?;
    Ok(())
}

#[test]
fn typing_and_share_controls_fill_the_amount_without_submitting() -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::PointerEventButton;
    use std::cell::Cell;

    let screen = Screen::new()?;
    let app = screen.show(true, 390, 900)?;
    slint::select_bundled_translation("")?;
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    app.set_nostr_on(true);
    app.set_send_to(0);
    app.set_balance("8.312879942".into());
    crate::live::wire_test_send_amounts(&app);
    let submitted = Rc::new(Cell::new(false));
    let record = submitted.clone();
    app.on_send_prepare(move |_, _, _, _| record.set(true));
    screen.draw(390, 900);
    screen.amount(&app)?;

    let input = ElementHandle::find_by_accessible_label(&app, "Amount, GRIN")
        .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
        .ok_or_else(|| TestFailure::new(format_args!("The amount input is missing")))?;
    let corner = input.absolute_position();
    let position = LogicalPosition::new(corner.x + 10., corner.y + input.size().height / 2.);
    let view = screen.window.window();
    let button = PointerEventButton::Left;
    view.dispatch_event(WindowEvent::PointerMoved { position });
    view.dispatch_event(WindowEvent::PointerPressed { position, button });
    view.dispatch_event(WindowEvent::PointerReleased { position, button });
    let type_text = |text: SharedString| {
        view.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        view.dispatch_event(WindowEvent::KeyReleased { text });
    };
    let backspace = || type_text(slint::platform::Key::Backspace.into());
    for (language, prefix) in [("ru", "0,"), ("en", "0.")] {
        app.global::<Settings>().set_language(language.into());
        type_text("0".into());
        assert_eq!(app.get_send_amount().as_str(), prefix);
        app.invoke_send_quote();
        assert!(!app.get_send_quote_ready() && app.get_send_quote_note().is_empty());
        type_text("5".into());
        assert_eq!(app.get_send_amount().as_str(), format!("{prefix}5"));
        backspace();
        backspace();
        assert_eq!(app.get_send_amount().as_str(), "0");
        backspace();
        assert!(app.get_send_amount().is_empty());
    }
    for letter in "0,1325124855".chars() {
        type_text(letter.to_string().into());
    }
    assert_eq!(app.get_send_amount().as_str(), "0,132512485");

    screen.options(&app)?;
    element(&app, "SendSheet::send-share-ten")?.invoke_accessible_default_action();
    assert_eq!(app.get_send_amount().as_str(), "0.831287994");
    element(&app, "SendSheet::send-share-twenty-five")?.invoke_accessible_default_action();
    assert_eq!(app.get_send_amount().as_str(), "2.078219985");
    element(&app, "SendSheet::send-all-funds")?.invoke_accessible_default_action();
    assert_eq!(app.get_send_amount().as_str(), "8.312879942");
    assert!(app.get_send_includes_fee());
    assert!(!app.get_send_quote_ready());
    assert!(!submitted.get());
    assert!(!app.invoke_use_send_share("101".into()));
    assert!(app.get_send_amount().is_empty());
    app.set_picked_sum("4.00".into());
    assert!(app.invoke_use_send_share("37,5".into()));
    assert_eq!(app.get_send_amount().as_str(), "1.50");
    Ok(())
}
