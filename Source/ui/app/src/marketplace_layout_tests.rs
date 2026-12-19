use crate::checked::{TestFailure, TestResult};
use crate::ui::{
    App, BookLevel, Device, ExchangeQuote, MarketTrade, Marketplace, OpenOrderRow, OrderDraft,
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{ComponentHandle, Model, PhysicalSize, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

struct TestClock(Rc<MinimalSoftwareWindow>, Rc<std::cell::Cell<u64>>);
impl slint::platform::Platform for TestClock {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.1.get())
    }
}

#[test]
fn board_mobile_filters_tabs_and_price_order() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::board_mobile_filters_tabs_and_price_order",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::live::wire_composer_helpers(&app);
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_board_available(true);
    m.set_board_enabled(true);
    m.set_board_route("tor".into());
    m.set_board_phase("ready".into());
    m.set_feed_state("ready".into());
    let row = |title: &str, price: &str, created: &str, category: &str| crate::ui::Listing {
        title: title.into(), search: title.into(), id: title.into(), place: "Oslo".into(),
        price: price.into(), created: created.into(), category: category.into(),
        ..Default::default()
    };
    let saved = row("Lamp", "2", "20", "sell");
    m.set_bookmarks(crate::model(vec![crate::ui::Listing { bookmarked: true, ..saved.clone() }]));
    m.set_feed(crate::model(vec![
        saved, row("Desk", "10", "30", "buy"), row("Chair", "", "40", "sell"),
        row("Other", "1", "10", "people"),
    ]));
    let sorted = |order| m.invoke_board_rows(m.get_feed(), "".into(), "".into(), "".into(), false, false, false, order)
        .iter().map(|r| r.title.to_string()).collect::<Vec<_>>();
    assert_eq!(sorted(0), ["Chair", "Desk", "Lamp"]);
    assert_eq!(sorted(1), ["Lamp", "Desk", "Chair"]);
    assert_eq!(sorted(2), ["Desk", "Lamp", "Chair"]);
    assert_eq!(m.invoke_board_rows(m.get_feed(), " LAM ".into(), "oslo".into(), "sell".into(),
        false, false, false, 0).row_count(), 1);
    app.show()?;
    let paint = |width: u32| {
        window.set_size(PhysicalSize::new(width, 780));
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        let width = width as usize;
        window.draw_if_needed(|renderer| {
            renderer.render(&mut vec![PremultipliedRgbaColor::default(); width * 780], width);
        });
    };
    // Open the real board overlay. The People tab no longer embeds a board.
    paint(360);
    button(&app, "Board")?.invoke_accessible_default_action();
    paint(360);
    assert!(m.get_board_shown() && m.get_tab() == 1);
    for width in [320, 360, 390] {
        paint(width);
        for name in ["Hidden authors", "Bookmarks", "Mine", "Replies", "Selling", "Buying", "Trading",
            "Services", "Jobs", "Newest first", "Place: any", "Reset filters"] {
            let target = button(&app, name)?;
            let x = target.absolute_position().x;
            assert!(x >= -0.5 && x + target.size().width <= width as f32 + 0.5
                && target.size().height >= 40., "{name} at {width}: {x} {:?}", target.size());
        }
    }
    button(&app, "Selling")?.invoke_accessible_default_action();
    paint(360);
    assert!(ElementHandle::find_by_accessible_label(&app, "Found: 2").next().is_some());
    in_scroll(&app, "Newest first", button, &|| paint(360))?.invoke_accessible_default_action();
    paint(360);
    in_scroll(&app, "Highest price", button, &|| paint(360))?.invoke_accessible_default_action();
    paint(360);
    assert_eq!(m.get_board_results().row_count(), 2);
    assert_eq!(m.get_board_results().row_data(0).ok_or("missing sorted row")?.title, "Lamp");
    m.set_board_search("chair".into());
    paint(360);
    assert_eq!(m.get_board_results().row_count(), 1);
    assert_eq!(m.get_board_results().row_data(0).ok_or("missing searched row")?.title, "Chair");
    in_scroll(&app, "Reset filters", button, &|| paint(360))?.invoke_accessible_default_action();
    paint(360);
    assert!(m.get_category().is_empty());
    assert!(button(&app, "Newest first").is_ok());
    assert!(ElementHandle::find_by_accessible_label(&app, "Found: 3").next().is_some());
    for (label, tab) in [("Bookmarks", 3), ("Replies", 4), ("Mine", 2), ("Feed", 1)] {
        in_scroll(&app, label, button, &|| paint(360))?.invoke_accessible_default_action();
        paint(360);
        assert_eq!(m.get_tab(), tab);
        if tab == 3 {
            assert_eq!(m.get_board_results().row_count(), 1);
            let saved = m.get_board_results().row_data(0).ok_or("missing bookmark")?;
            assert!(saved.bookmarked && saved.id == "Lamp");
            let action = in_scroll(&app, "Remove bookmark", button, &|| paint(360))?;
            assert_eq!(action.accessible_enabled(), Some(true));
        }
    }
    // This string is in fly-ui.po, not fly-ui-layout.po. Exercise the
    // compiled Slint bundle, independently of Rust-side translations.
    crate::set_language(&app, "ru");
    paint(360);
    assert!(button(&app, "Избранное").is_ok(), "fly-ui gettext domain missing");
    assert!(button(&app, "Bookmarks").is_err());
    crate::set_language(&app, "en");
    paint(360);
    assert!(button(&app, "Bookmarks").is_ok());
    app.hide()?;
    Ok(())
}

#[test]
fn board_receipts_follow_only_rows_shown_in_an_uncovered_thread() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::board_receipts_follow_only_rows_shown_in_an_uncovered_thread",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(std::cell::Cell::new(1_000u64));
    slint::platform::set_platform(Box::new(TestClock(window.clone(), clock.clone())))?;
    let app = App::new()?;
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_board_enabled(true);
    m.set_thread_listing("listing".into());
    m.set_thread_id("alice".into());
    m.set_messages(Rc::new(VecModel::from(
        (0..50).map(|i| crate::ui::BoardMessage {
            id: i.to_string().into(),
            delivery: if i == 1 { "Relay acknowledgement is missing" } else { "" }.into(),
            incoming: i != 1,
            unseen: i != 2,
            text: "A new reply".into(),
            kind: "text".into(),
            reviewed: false,
        }).collect::<Vec<_>>(),
    )).into());
    let seen = Rc::new(RefCell::new(std::collections::BTreeSet::new()));
    let events = seen.clone();
    m.on_row_shown(move |listing, peer, id| {
        assert_eq!(listing, "listing");
        assert_eq!(peer, "alice");
        events.borrow_mut().insert(id.to_string());
    });
    app.show()?;
    window.set_size(PhysicalSize::new(390, 560));
    let tick = || {
        window.request_redraw();
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 560];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
        clock.set(clock.get() + 350);
        slint::platform::update_timers_and_animations();
    };
    m.set_pending_action("reply".into());
    tick();
    tick();
    assert!(seen.borrow().is_empty());
    m.set_pending_action("".into());
    tick();
    tick();
    assert!(seen.borrow().contains("0"));
    assert!(ElementHandle::find_by_accessible_label(&app, "Relay acknowledgement is missing").next().is_some());
    assert!(!seen.borrow().contains("1"));
    assert!(!seen.borrow().contains("2"));
    assert!(!seen.borrow().contains("49"));
    let first_page = seen.borrow().clone();
    for _ in 0..3 {
        app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(190., 320.),
            delta_x: 0.,
            delta_y: -240.,
        });
        tick();
        tick();
    }
    assert!(seen.borrow().difference(&first_page).next().is_some());
    app.hide()?;
    Ok(())
}

fn record_map_requests(app: &App) -> std::rc::Rc<std::cell::Cell<i32>> {
    let requested = std::rc::Rc::new(std::cell::Cell::new(0));
    let record = requested.clone();
    let weak = app.as_weak();
    app.global::<Marketplace>().on_network_center(move |service| {
        record.set(service);
        if let Some(app) = weak.upgrade() {
            app.global::<crate::ui::ConnectionCheck>().set_center_open(true);
        }
    });
    requested
}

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
    // The route badge can move actions below the fold. Scroll inside
    // the actual viewport (x=410 was outside both phone fixtures), and
    // allow returning to tabs above the current position.
    let size = app.window().size().to_logical(app.window().scale_factor());
    let position = slint::LogicalPosition::new((size.width * 0.5).min(410.), (size.height * 0.5).min(340.));
    for delta_y in [-220., 220.] {
        for _ in 0..8 {
            if let Ok(item) = find(app, name) { return Ok(item); }
            app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position, delta_x: 0., delta_y,
            });
            slint::platform::update_timers_and_animations();
            paint();
        }
    }
    find(app, name)
}

#[test]
fn activity_retries_only_a_publication() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::activity_retries_only_a_publication",
    )? { return Ok(()); }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Theme>().set_flow(true);
    app.set_page(1);
    app.set_sheet(0);
    app.show()?;
    window.set_size(PhysicalSize::new(1440, 960));
    let m = app.global::<Marketplace>();
    m.set_board_available(true);
    m.set_board_enabled(true);
    m.set_board_phase("ready".into());
    m.set_publish_kind("sell".into());
    m.set_publish_state("refused".into());
    let count = Rc::new(std::cell::Cell::new(0));
    let events = count.clone();
    m.on_publish_again(move || events.set(events.get()+1));
    button(&app, "Send again")?.invoke_accessible_default_action();
    assert_eq!(count.get(), 1);
    for kind in ["extend", "withdraw"] {
        m.set_publish_kind(kind.into());
        assert!(button(&app, "Send again").is_err());
    }
    Ok(())
}

#[test]
fn only_a_board_grant_allows_direct_actions_without_repeat_prompts(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::only_a_board_grant_allows_direct_actions_without_repeat_prompts",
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
    m.on_configure(move |module, enabled, accepted| {
        assert_eq!(enabled, accepted);
        events.borrow_mut().push((module.to_string(), enabled));
    });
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
    assert!(configured.borrow().is_empty());
    m.invoke_open_service(1);
    paint();
    assert!(configured.borrow().is_empty());
    let requested = record_map_requests(&app);
    // The wallet header has its own identically labelled button underneath.
    let board_center = ElementHandle::find_by_element_id(&app, "BoardPanel::board-center")
        .next().ok_or("missing board network action")?;
    assert_eq!(board_center.accessible_enabled(),Some(true));
    board_center.invoke_accessible_default_action();
    assert_eq!(requested.get(), 5);
    assert!(configured.borrow().is_empty() && !m.get_board_enabled());
    let check = app.global::<crate::ui::ConnectionCheck>();
    check.set_center_open(false);
    m.set_board_enabled(true);
    m.set_board_route("direct".into());
    m.set_board_phase("consent".into());
    assert!(!m.get_direct_allowed());
    paint();
    assert!(button(&app, "Allow direct classifieds").is_err());
    m.invoke_confirm_board("extend".into(), "listing".into());
    assert!(sent.borrow().is_empty());
    m.set_direct_allowed(true);
    m.set_board_phase("ready".into());
    check.set_uses_tor(true);
    m.set_board_search("unsent".into());
    paint();
    button(&app, "Network center · Classifieds · Directly")?.invoke_accessible_default_action();
    paint();
    assert!(check.get_center_open() && !check.get_reviewing());
    assert!(configured.borrow().is_empty());
    check.set_center_open(false);
    paint();
    assert_eq!(m.get_board_search(), "unsent");
    m.set_modules_open(false);
    paint();
    m.invoke_confirm_board("extend".into(), "listing".into());
    m.invoke_confirm_board("withdraw".into(), "listing".into());
    assert_eq!(sent.borrow().as_slice(), &[
        ("extend".into(), "listing".into(), true),
        ("withdraw".into(), "listing".into(), true),
    ]);
    assert!(m.get_pending_action().is_empty());
    m.set_direct_allowed(false);
    m.invoke_confirm_board("extend".into(), "listing".into());
    assert_eq!(sent.borrow().len(), 2, "revocation blocks direct actions");
    m.set_board_route("tor".into());
    m.invoke_confirm_board("extend".into(), "listing".into());
    assert_eq!(sent.borrow().last(), Some(&("extend".into(), "listing".into(), false)));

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
        move |title, _, _, price, place, tags, icon, notifications, confirmed| {
            events
                .borrow_mut()
                .push((title, price, place, tags, icon, notifications, confirmed));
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
    // Selecting an icon and editing the preview never publish a listing.
    paint();
    assert_eq!(m.invoke_board_icons().row_count(), 40);
    in_scroll(&app, "Listing icon · Other", button, &paint)?.invoke_accessible_default_action();
    paint();
    let camera = in_scroll(&app, "Camera", button, &paint)?;
    assert!(camera.absolute_position().x + camera.size().width <= 440.);
    camera.invoke_accessible_default_action();
    paint();
    assert!(sent.borrow().is_empty());
    in_scroll(&app, "Place (optional)", input, &paint)?.set_accessible_value("Bang");
    paint();
    let place = in_scroll(&app, "Bangkok", button, &paint)?;
    assert!(place.absolute_position().x + place.size().width <= 440.);
    place.invoke_accessible_default_action();
    assert_eq!(m.invoke_canonical_location("Bangkok".into()), "bangkok");
    // Price, place, icon and four hashtags use all sixteen tags, nonce included.
    assert_eq!(m.invoke_hashtag_limit(true, true, false), 4);
    assert_eq!(m.invoke_hashtag_limit(false, false, true), 5);
    in_scroll(&app, "Add a hashtag", input, &paint)?.set_accessible_value("#Optics");
    paint();
    in_scroll(&app, "Add", button, &paint)?.invoke_accessible_default_action();
    paint();
    let tag = in_scroll(&app, "Remove #optics", button, &paint)?;
    assert!(tag.absolute_position().x + tag.size().width <= 440.);
    in_scroll(&app, "Reply notifications", button, &paint)?.invoke_accessible_default_action();
    button(&app, "Preview")?.invoke_accessible_default_action();
    paint();
    assert!(sent.borrow().is_empty());
    button(&app, "Edit")?.invoke_accessible_default_action();
    paint();
    button(&app, "Preview")?.invoke_accessible_default_action();
    paint();
    button(&app, "Publish")?.invoke_accessible_default_action();
    assert_eq!(
        sent.borrow().as_slice(),
        &[(
            "Used camera".into(),
            "120".into(),
            "Bangkok".into(),
            "optics".into(),
            "camera".into(),
            false,
            false
        )],
    );
    button(&app, "Edit")?.invoke_accessible_default_action();
    paint();
    button(&app, "Cancel")?.invoke_accessible_default_action();
    assert!(!m.get_compose());
    let action = Rc::new(RefCell::new(String::new()));
    let last_action = action.clone();
    m.on_board_action(move |name, _, confirmed| {
        assert!(!confirmed, "a photo warning must not grant direct access");
        *last_action.borrow_mut() = name.to_string();
    });
    let mut listing = crate::ui::Listing {
        id: "ab".repeat(32).into(), legacy_photos: true, ..Default::default()
    };
    m.invoke_republish(listing.clone());
    paint();
    assert!(action.borrow().is_empty());
    assert_eq!(m.get_pending_action(), "legacy-extend");
    button(&app, "Confirm")?.invoke_accessible_default_action();
    assert_eq!(action.borrow().as_str(), "extend");
    listing.legacy_photos = false;
    listing.retryable_publication = true;
    m.invoke_republish(listing);
    assert_eq!(action.borrow().as_str(), "retry");
    assert!(m.get_pending_action().is_empty());
    app.hide()?;
    Ok(())
}

fn sample_book(m: &Marketplace<'_>) {
    let level = |price: &str, share: i32| BookLevel {
        price: price.into(),
        qty: "4\u{202f}039.079".into(),
        sum: "0.00161563".into(),
        share,
    };
    let quote = ExchangeQuote {
        market: "GRIN-BTC".into(),
        asset: "BTC".into(),
        last: "0.00000027".into(),
        bid: "0.00000018".into(),
        ask: "0.00000040".into(),
        ..ExchangeQuote::default()
    };
    m.set_quotes(Rc::new(VecModel::from(vec![quote.clone()])).into());
    m.set_market_name("GRIN-BTC".into());
    m.set_chosen(quote);
    m.set_book_known(true);
    m.set_book_asks(Rc::new(VecModel::from(vec![level("0.00000040", 85)])).into());
    m.set_book_bids(
        Rc::new(VecModel::from(vec![
            level("0.00000018", 600),
            level("0.00000015", 900),
            level("0.00000012", 1000),
        ]))
        .into(),
    );
    m.set_book_buy_share(921);
    let trade = |time: &str| MarketTrade {
        time: time.into(),
        buy: true,
        price: "0.00000027".into(),
        qty: "1\u{202f}234.000".into(),
    };
    m.set_tape(
        Rc::new(VecModel::from(vec![
            trade("05:16:51"),
            trade("05:16:40"),
            trade("05:16:30"),
            trade("05:16:20"),
        ]))
        .into(),
    );
    m.set_tape_line("M 0 6 L 600 74".into());
}

#[test]
fn phone_terminal_keeps_closed_orders_disabled_and_fits_the_screen(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::phone_terminal_keeps_closed_orders_disabled_and_fits_the_screen",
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
    m.set_deposit_open(true);
    m.set_withdraw_open(true);
    sample_book(&m);
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    paint();
    // the wallet part has no version; it stands by the heading of «More», above the list
    assert!(ElementHandle::find_by_accessible_label(&app, "v0.4.9").next().is_none());
    app.set_phone_tab(3);
    paint();
    let version = ElementHandle::find_by_accessible_label(&app, "v0.4.9")
        .next()
        .ok_or_else(|| TestFailure::new(format_args!("missing version under More")))?;
    let settings = button(&app, "Settings")?;
    assert!(
        version.absolute_position().y + version.size().height <= settings.absolute_position().y,
        "the version stands above the list",
    );
    assert!(version.absolute_position().x >= 0. && version.absolute_position().x + version.size().width <= 390.);
    app.set_phone_tab(0);
    paint();
    m.invoke_exchange();
    paint();
    // the order form is there, and closed until the wallet may place orders
    let order = in_scroll(&app, "Review order", button, &paint)?;
    assert_eq!(order.accessible_enabled(), Some(false));
    for part in ["Order", "Order book", "Mine"] {
        let tab = in_scroll(&app, part, button, &paint)?;
        assert!(
            tab.absolute_position().x >= 0. && tab.absolute_position().x + tab.size().width <= 390.,
            "the part {part} leaves the screen",
        );
    }
    // On phones the book occupies a whole tab. Choosing a price reopens the ticket.
    assert!(button(&app, "0.00000018").is_err());
    button(&app, "Order book")?.mock_single_click(slint::platform::PointerEventButton::Left);
    paint();
    assert!(button(&app, "Review order").is_err());
    let level = button(&app, "0.00000018")?;
    assert!(level.absolute_position().x + level.size().width <= 390.);
    assert!(level.size().height >= 32.);
    assert_eq!(level.accessible_enabled(), Some(true));
    level.mock_single_click(slint::platform::PointerEventButton::Left);
    paint();
    assert_eq!(
        input(&app, "Limit price, BTC")?.accessible_value().as_deref(),
        Some("0.00000018"),
    );
    button(&app, "Mine")?.invoke_accessible_default_action();
    paint();
    button(&app, "Transfers")?.invoke_accessible_default_action();
    paint();
    assert!(button(&app, "Buy GRIN").is_err());
    let deposit = in_scroll(&app, "Add funds", button, &paint)?;
    assert!(deposit.absolute_position().x + deposit.size().width <= 390.);
    deposit.invoke_accessible_default_action();
    paint();
    assert!(in_scroll(&app, "Deposit to OrkoSwap", button, &paint).is_ok());
    in_scroll(&app, "Withdraw funds", button, &paint)?.invoke_accessible_default_action();
    paint();
    assert!(in_scroll(&app, "Withdraw from OrkoSwap", button, &paint).is_ok());
    slint::platform::update_timers_and_animations();
    assert!(app.get_secret_on_screen());
    m.set_exchange_open(false);
    paint();
    // the summary opens the terminal on a deposit
    m.invoke_exchange_at(1);
    paint();
    assert!(in_scroll(&app, "Deposit to OrkoSwap", button, &paint).is_ok());
    // 0.5.2: the main screen's buttons open the small window, not the terminal
    m.set_exchange_open(false);
    m.invoke_funding_at(2);
    paint();
    assert!(!m.get_exchange_open());
    assert!(in_scroll(&app, "Withdraw from OrkoSwap", button, &paint).is_ok());
    assert!(app.get_secret_on_screen(), "the 2FA field closes the window to screenshots");
    m.set_funding_form(0);
    paint();
    app.hide()?;
    Ok(())
}

#[test]
fn wide_terminal_folds_the_book_and_the_trades() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::wide_terminal_folds_the_book_and_the_trades",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    let m = app.global::<Marketplace>();
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    m.set_exchange_ready(true);
    m.set_signed_in(true);
    m.set_can_deposit(true);
    m.set_can_withdraw(true);
    m.set_deposit_open(true);
    m.set_withdraw_open(true);
    sample_book(&m);
    app.show()?;
    window.set_size(PhysicalSize::new(1360, 900));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1360 * 900];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 1360);
        });
    };
    m.invoke_exchange();
    paint();
    // One independent ticket per side. A book selection only edits the active ticket.
    let buy = button(&app, "Buy GRIN")?;
    let sell = button(&app, "Sell GRIN")?;
    let far = button(&app, "0.00000012")?;
    let deposit = button(&app, "Add funds")?;
    assert!(buy.absolute_position().x + buy.size().width <= sell.absolute_position().x);
    assert!(far.absolute_position().x + far.size().width <= buy.absolute_position().x);
    assert!(deposit.absolute_position().y < buy.absolute_position().y);
    assert!(deposit.absolute_position().x + deposit.size().width <= 1360.);
    let pick = |name: &str| -> TestResult<()> {
        button(&app, name)?.mock_single_click(slint::platform::PointerEventButton::Left);
        paint();
        Ok(())
    };
    m.set_funds_base("300".into());
    m.set_funds_quote("0.000081".into());
    m.set_can_trade(true);
    m.on_order_part(|funds, part, price, buying| {
        match (funds.as_str(), part, price.as_str(), buying) {
            ("0.000081", 50, "0.00000040", true) => "101.25".into(),
            ("300", 25, "0.00000015", false) => "75".into(),
            _ => "".into(),
        }
    });
    let quantity = || input(&app, "Quantity, GRIN").map(|q| q.accessible_value().unwrap_or_default());
    pick("0.00000040")?;
    pick("50%")?;
    assert_eq!(quantity()?, "101.25");
    let price = || input(&app, "Limit price, BTC").map(|p| p.accessible_value().unwrap_or_default());
    assert_eq!(price()?, "0.00000040");
    pick("Sell GRIN")?;
    assert_eq!(price()?, "");
    pick("0.00000015")?;
    pick("25%")?;
    assert_eq!(quantity()?, "75");
    assert_eq!(price()?, "0.00000015");
    pick("Buy GRIN")?;
    assert_eq!(quantity()?, "101.25");
    assert_eq!(price()?, "0.00000040");

    // Collapse keeps the nearest five on each side, not the outermost levels.
    let mut bids: Vec<_> = m.get_book_bids().iter().collect();
    for price in ["0.00000011", "0.00000010", "0.00000009"] {
        bids.push(BookLevel { price: price.into(), ..BookLevel::default() });
    }
    m.set_book_bids(Rc::new(VecModel::from(bids)).into());
    let trade = m.get_tape().row_data(0).ok_or("missing trade")?;
    m.set_tape(Rc::new(VecModel::from(vec![trade; 6])).into());
    paint();
    assert!(button(&app, "0.00000009").is_err());
    pick("Expand: Order book")?;
    assert!(button(&app, "0.00000009").is_ok());
    pick("Collapse: Order book")?;
    assert!(m.get_book_folded());
    assert!(button(&app, "0.00000010").is_ok());
    assert!(button(&app, "0.00000009").is_err());
    pick("Trades")?;
    assert!(button(&app, "0.00000040").is_err());
    pick("Expand: Trades")?;
    assert!(!m.get_tape_folded());
    pick("Collapse: Trades")?;
    assert!(m.get_tape_folded());
    assert_eq!(price()?, "0.00000040");
    m.set_signed_in(false);
    slint::platform::update_timers_and_animations();
    paint();
    m.set_signed_in(true);
    slint::platform::update_timers_and_animations();
    paint();
    assert_eq!(price()?, "");
    assert_eq!(quantity()?, "");
    pick("Sell GRIN")?;
    assert_eq!(price()?, "");
    assert_eq!(quantity()?, "");
    app.hide()?;
    Ok(())
}

#[test]
fn wide_terminal_shows_an_order_before_it_is_placed_and_cancels_one(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::wide_terminal_shows_an_order_before_it_is_placed_and_cancels_one",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    let m = app.global::<Marketplace>();
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    m.set_exchange_ready(true);
    m.set_signed_in(true);
    m.set_can_trade(true);
    m.set_can_order(true);
    m.set_can_orders(true);
    m.set_funds_base("300".into());
    m.set_funds_quote("0.000081".into());
    sample_book(&m);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = asked.clone();
    m.on_exchange_action(move |action, a, b, c| {
        seen.borrow_mut()
            .push((action.to_string(), a.to_string(), b.to_string(), c.to_string()));
    });
    app.show()?;
    window.set_size(PhysicalSize::new(1360, 900));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1360 * 900];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 1360);
        });
    };
    m.invoke_exchange();
    paint();
    button(&app, "Sell GRIN")?.invoke_accessible_default_action();
    paint();
    // an empty form sends nothing
    assert_eq!(button(&app, "Review order")?.accessible_enabled(), Some(false));
    let fields = |name: &str| -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(&app, name)
            .filter(|item| item.accessible_role() == Some(AccessibleRole::TextInput))
            .collect()
    };
    // Only the active side has an editable pair of fields.
    let price = fields("Limit price, BTC");
    let quantity = fields("Quantity, GRIN");
    price.first().ok_or("sell price")?.set_accessible_value("0.0000004");
    quantity.first().ok_or("sell quantity")?.set_accessible_value("75.5");
    paint();
    let sell = button(&app, "Review order")?;
    assert_eq!(sell.accessible_enabled(), Some(true));
    sell.invoke_accessible_default_action();
    assert_eq!(
        asked.borrow().last().cloned(),
        Some((
            "order_prepare".to_owned(),
            "GRIN-BTC:sell".to_owned(),
            "0.0000004".to_owned(),
            "75.5".to_owned()
        )),
    );
    // A pair switch must not let a price or quantity from BTC carry over to USDT.
    m.set_chosen(ExchangeQuote {
        market: "GRIN-USDT".into(),
        asset: "USDT".into(),
        ..ExchangeQuote::default()
    });
    slint::platform::update_timers_and_animations();
    paint();
    let sell = button(&app, "Review order")?;
    assert_eq!(sell.accessible_enabled(), Some(false));
    assert_eq!(fields("Limit price, USDT").first().ok_or("new price")?.accessible_value().as_deref(), Some(""));
    assert_eq!(fields("Quantity, GRIN").first().ok_or("new quantity")?.accessible_value().as_deref(), Some(""));
    sample_book(&m);
    slint::platform::update_timers_and_animations();
    paint();
    // nothing is placed until the owner has read the checked order
    assert!(button(&app, "Place the order").is_err());
    m.set_order_draft_id("review-42".into());
    m.set_has_draft(true);
    m.set_draft(OrderDraft {
        market: "GRIN-BTC".into(),
        buy: false,
        price: "0.0000004".into(),
        qty: "75.5".into(),
        total: "0.0000302".into(),
        asset: "BTC".into(),
        needs: "75.5 GRIN".into(),
    });
    m.set_can_confirm_order(true);
    m.set_can_order(false);
    paint();
    assert!(button(&app, "Review order").is_err());
    let place = in_scroll(&app, "Place the order", button, &paint)?;
    assert!(place.absolute_position().x + place.size().width <= 1360.);
    place.invoke_accessible_default_action();
    assert_eq!(asked.borrow().last().map(|call| (call.0.clone(), call.1.clone())), Some(("order_confirm".into(), "review-42".into())));
    in_scroll(&app, "Change the order", button, &paint)?.invoke_accessible_default_action();
    assert_eq!(asked.borrow().last().map(|call| call.0.clone()).as_deref(), Some("order_discard"));
    // an order in the book is listed with its own cancelling
    m.set_has_draft(false);
    m.set_orders_known(true);
    m.set_orders(
        Rc::new(VecModel::from(vec![OpenOrderRow {
            id: "77".into(),
            market: "GRIN / BTC".into(),
            buy: false,
            price: "0.00000040".into(),
            left: "75.5".into(),
        }]))
        .into(),
    );
    paint();
    let cancel = in_scroll(&app, "Cancel the order 77", button, &paint)?;
    assert!(cancel.absolute_position().x + cancel.size().width <= 1360.);
    cancel.invoke_accessible_default_action();
    assert_eq!(
        asked.borrow().last().map(|call| (call.0.clone(), call.1.clone())),
        Some(("order_cancel".to_owned(), "77".to_owned())),
    );
    app.hide()?;
    Ok(())
}

#[test]
fn the_exchange_asks_separately_before_it_goes_without_tor(
) -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::the_exchange_asks_separately_before_it_goes_without_tor",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    let m = app.global::<Marketplace>();
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    m.set_exchange_phase("unavailable".into());
    m.set_exchange_reason("exchange_direct_consent".into());
    let configured = Rc::new(RefCell::new(Vec::new()));
    let events = configured.clone();
    m.on_configure(move |module, enabled, accepted| {
        assert_eq!(enabled, accepted);
        events.borrow_mut().push((module.to_string(), enabled));
    });
    app.show()?;
    window.set_size(PhysicalSize::new(1360, 900));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1360 * 900];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 1360);
        });
    };
    m.invoke_exchange();
    paint();
    assert!(configured.borrow().is_empty());
    assert!(button(&app, "Allow without Tor").is_err());
    let requested = record_map_requests(&app);
    m.set_exchange_reason("".into());
    m.set_exchange_phase("ready".into());
    m.set_exchange_ready(true);
    m.set_exchange_route("direct".into());
    paint();
    button(&app, "Network center · Exchange · Directly")?.invoke_accessible_default_action();
    paint();
    assert_eq!(requested.get(), 2);
    assert!(m.get_exchange_open() && configured.borrow().is_empty());
    app.global::<crate::ui::ConnectionCheck>().set_center_open(false);
    paint();
    assert!(m.get_exchange_open() && configured.borrow().is_empty());
    app.hide()?;
    Ok(())
}

#[test]
fn the_back_key_closes_the_newest_sheet_and_leaves_only_on_a_second_press(
) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::{Key, WindowEvent};
    use std::cell::Cell;

    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::the_back_key_closes_the_newest_sheet_and_leaves_only_on_a_second_press",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(1_000u64));
    slint::platform::set_platform(Box::new(TestClock(window.clone(), clock.clone())))?;
    let pass = |milliseconds: u64| {
        clock.set(clock.get().saturating_add(milliseconds));
        slint::platform::update_timers_and_animations();
    };
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_board_available(true);
    m.set_board_enabled(true);
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    // Whether the wallet took the key: an untaken Back closes the app on Android.
    let back = || {
        paint();
        // what the Android watch does: nothing focused means the window's own scope
        if !crate::has_focus_item(&app) {
            app.invoke_hold_back_focus();
        }
        let text: slint::SharedString = Key::Back.into();
        let taken = app
            .window()
            .dispatch_event_with_result(WindowEvent::KeyPressed { text: text.clone() });
        let _ = app
            .window()
            .dispatch_event_with_result(WindowEvent::KeyReleased { text });
        // the sheets answer, the newest one is chosen, and it closes
        for _ in 0..5 {
            pass(30);
        }
        paint();
        matches!(taken, Ok(slint::platform::WindowEventDispatchResult::Accepted))
    };
    let leaving = || {
        ElementHandle::find_by_accessible_label(&app, "Press Back again to leave the wallet")
            .next()
            .is_some()
    };
    // An open wallet menu must not let Back switch tabs behind it.
    let _back_focus = crate::keep_back_focus(&app);
    app.set_phone_tab(1);
    paint();
    ElementHandle::find_by_accessible_label(&app, "GrinSight")
        .find(|item| item.accessible_description().as_deref() == Some("Wallet menu"))
        .ok_or_else(|| TestFailure::new("missing wallet menu"))?
        .invoke_accessible_default_action();
    paint();
    assert!(button(&app, "Rename the wallet").is_ok());
    assert!(back());
    assert!(button(&app, "Rename the wallet").is_err());
    assert_eq!(app.get_phone_tab(), 1);
    assert!(back());
    assert_eq!(app.get_phone_tab(), 0);
    assert!(!leaving());
    // a sheet closes, the wallet stays
    app.set_sheet(16);
    assert!(back());
    assert_eq!(app.get_sheet(), 0);
    assert!(!leaving());
    // of two, the one opened last closes first
    m.invoke_exchange();
    paint();
    m.set_explain_open(true);
    assert!(back());
    assert!(!m.get_explain_open());
    assert!(m.get_exchange_open());
    assert!(back());
    assert!(!m.get_exchange_open());
    // 0.5.3B: once a listing is sent its form goes by itself (the publication
    // goes on in the background); an open form closes by Back
    m.set_compose(true);
    paint();
    m.set_publish_state("working".into());
    paint();
    assert!(!m.get_compose());
    m.set_publish_state("".into());
    m.set_compose(true);
    paint();
    assert!(back());
    assert!(!m.get_compose());
    // the help card is above everything
    app.set_sheet(16);
    paint();
    app.global::<crate::ui::Help>().set_open(true);
    assert!(back());
    assert!(!app.global::<crate::ui::Help>().get_open());
    assert_eq!(app.get_sheet(), 16);
    assert!(back());
    assert_eq!(app.get_sheet(), 0);
    // with nothing open the first press only warns; the second one leaves
    assert!(back());
    assert!(leaving());
    assert!(!back());
    // the warning passes, and the next press warns again
    pass(3000);
    pass(30);
    paint();
    assert!(!leaving());
    assert!(back());
    assert!(leaving());
    app.hide()?;
    Ok(())
}

#[test]
fn a_long_line_in_a_narrow_field_keeps_its_end_in_sight() -> Result<(), Box<dyn std::error::Error>>
{
    use slint::platform::{PointerEventButton, WindowEvent};

    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::a_long_line_in_a_narrow_field_keeps_its_end_in_sight",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    m.set_exchange_ready(true);
    m.set_signed_in(true);
    m.set_can_trade(true);
    sample_book(&m);
    app.show()?;
    window.set_size(PhysicalSize::new(360, 800));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 360 * 800];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 360);
        });
    };
    m.invoke_exchange();
    paint();
    let field = input(&app, "Limit price, BTC")?;
    let left = field.absolute_position().x;
    let room = field.size().width;
    field.mock_single_click(PointerEventButton::Left);
    let typed = "0.000000123456789012345678901234567890";
    for letter in typed.chars() {
        let text = slint::SharedString::from(letter.to_string());
        app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
    paint();
    let field = input(&app, "Limit price, BTC")?;
    assert_eq!(field.accessible_value().as_deref(), Some(typed));
    let line = field.size().width;
    let end = field.absolute_position().x + line;
    assert!(line > room, "the line should be longer than the field: {line} in {room}");
    // the line has moved left under the field and ends where the field ends
    assert!(field.absolute_position().x < left);
    assert!(
        (end - (left + room)).abs() <= 3.,
        "the end of the line is out of sight: it ends at {end}, the field at {}",
        left + room,
    );
    // back at the start, the beginning of the line is in sight again
    let home = slint::SharedString::from(slint::platform::Key::Home);
    app.window().dispatch_event(WindowEvent::KeyPressed { text: home.clone() });
    app.window().dispatch_event(WindowEvent::KeyReleased { text: home });
    paint();
    let field = input(&app, "Limit price, BTC")?;
    assert!((field.absolute_position().x - left).abs() <= 1.);
    app.hide()?;
    Ok(())
}

/// Android: with screenshots allowed, a page that shows the 24 words is
/// covered from its first frame until the window has been closed to
/// screenshots again; if that cannot be asked for, the cover stays.
#[test]
fn a_secret_page_is_covered_until_the_window_is_closed_to_screenshots(
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::Settings;
    use slint::platform::{Platform, WindowAdapter};
    use std::cell::Cell;
    use std::time::Duration;

    struct Clocked(Rc<MinimalSoftwareWindow>, Rc<Cell<u64>>);
    impl Platform for Clocked {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
        fn duration_since_start(&self) -> Duration {
            Duration::from_millis(self.1.get())
        }
    }

    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::a_secret_page_is_covered_until_the_window_is_closed_to_screenshots",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(1_000u64));
    slint::platform::set_platform(Box::new(Clocked(window.clone(), clock.clone())))?;
    let pass = |milliseconds: u64| {
        clock.set(clock.get().saturating_add(milliseconds));
        slint::platform::update_timers_and_animations();
    };
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let settings = app.global::<Settings>();
    settings.set_screenshots_switch(true);
    let asked = Rc::new(RefCell::new(Vec::new()));
    let works = Rc::new(Cell::new(true));
    {
        let (asked, works) = (asked.clone(), works.clone());
        settings.on_guard_screen(move |open| {
            asked.borrow_mut().push(open);
            open || works.get()
        });
    }
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    let said = Rc::new(Cell::new(true));
    {
        let said = said.clone();
        settings.on_screen_is_closed(move || said.get());
    }
    let words = |text: &str| ElementHandle::find_by_accessible_label(&app, text).next().is_some();
    let covered = || {
        paint();
        app.get_secret_covered()
    };

    // where no system is asked (not a phone) a secret page waits for nothing
    assert!(!app.get_secret_on_screen());
    app.set_page(3);
    assert!(app.get_secret_on_screen() && !covered());
    app.set_page(1);
    pass(60);

    let switch = app.global::<crate::ui::Commands>();
    switch.set_switch_ask(2);
    assert!(app.get_secret_on_screen());
    switch.set_switch_ask(0);
    assert!(!app.get_secret_on_screen());

    // A phone. A start is closed by the activity before the first frame, and
    // still the page of the password is covered until the activity says so.
    settings.set_screen_confirms(true);
    said.set(false);
    app.set_page(0);
    assert!(covered());
    pass(60);
    assert!(covered());
    said.set(true);
    pass(60);
    pass(60);
    assert!(!covered());
    assert!(asked.borrow().is_empty(), "the window was never opened: nothing is asked");
    // screenshots are not allowed: other secret pages need no new word
    app.set_page(3);
    assert!(!covered());
    app.set_page(1);
    pass(60);
    assert!(asked.borrow().is_empty());

    // allowed: the window is opened while nothing secret is shown
    settings.set_screenshots_allowed(true);
    pass(60);
    assert_eq!(asked.borrow().as_slice(), &[true]);
    said.set(false);
    assert!(!covered());

    // A secret page: covered in its first frame, and for as long as the
    // system has not said that the window is closed. Time alone opens nothing.
    app.set_page(3);
    assert!(covered());
    pass(60);
    assert_eq!(asked.borrow().as_slice(), &[true, false]);
    assert!(covered() && words("Protecting the screen…"));
    pass(500);
    assert!(covered(), "400 ms have passed and nothing was confirmed");
    for _ in 0..100 { pass(50); }
    assert!(covered());
    assert!(words("The screen could not be closed to screenshots. Close GrinSight and open it again."));
    said.set(true);
    pass(60);
    pass(60);
    assert!(!covered());
    assert!(!words("Protecting the screen…"));

    // leaving it opens the window again, and the word given is spent
    app.set_page(1);
    pass(60);
    assert_eq!(asked.borrow().last(), Some(&true));
    assert!(!covered());
    said.set(false);
    app.set_page(2);
    assert!(covered(), "the confirmation of the closing before does not count for this one");
    pass(60);
    assert!(covered());
    said.set(true);
    pass(60);
    pass(60);
    assert!(!covered());
    app.set_page(1);
    pass(60);
    said.set(false);

    // the window could not be asked to close: the cover stays for as long as the secret is shown
    works.set(false);
    app.set_page(2);
    assert!(covered());
    pass(60);
    assert_eq!(asked.borrow().last(), Some(&false));
    for _ in 0..100 { pass(50); }
    assert!(covered());
    app.set_page(1);
    pass(60);
    assert!(!covered());

    // switched off: asked to close, and closed when the system says so, whatever the switch says
    works.set(true);
    settings.set_screenshots_allowed(false);
    pass(60);
    assert_eq!(asked.borrow().last(), Some(&false));
    app.set_page(3);
    assert!(covered(), "switched off is not yet closed");
    said.set(true);
    pass(60);
    pass(60);
    assert!(!covered());

    // what else is never captured: the page of the password, the private key
    // of another coin, the forms that take the exchange's password and a 2FA code
    app.set_page(0);
    assert!(app.get_secret_on_screen());
    app.set_page(1);
    assert!(!app.get_secret_on_screen());
    let coins = app.global::<crate::ui::OtherCoins>();
    coins.set_key_network("tron".into());
    assert!(app.get_secret_on_screen());
    coins.set_key_network("".into());
    coins.set_private_key("key".into());
    assert!(app.get_secret_on_screen());
    coins.set_private_key("".into());
    assert!(!app.get_secret_on_screen());
    let market = app.global::<Marketplace>();
    market.set_exchange_open(true);
    assert!(!app.get_secret_on_screen(), "the book and the trades are not secret");
    market.set_exchange_ready(true);
    market.set_can_login(true);
    assert!(app.get_secret_on_screen());
    market.set_signed_in(true);
    assert!(!app.get_secret_on_screen());
    market.set_exchange_code_form(true);
    assert!(app.get_secret_on_screen(), "a withdrawal asks for a fresh 2FA code");
    market.set_exchange_open(false);
    assert!(!app.get_secret_on_screen());
    market.set_exchange_code_form(false);
    // allowed again: a start on the page of the password stays closed
    settings.set_screenshots_allowed(true);
    app.set_page(0);
    pass(60);
    assert_eq!(asked.borrow().last(), Some(&false));
    app.hide()?;
    Ok(())
}

/// The phone: the bar at the bottom picks one of four parts of the wallet
/// page. The wallet part has the money and the actions, «More» has the list
/// and the owner's details, the mark of the header opens where the wallet
/// stands, and a window comes up from the bottom edge as wide as the screen.
#[test]
fn the_phone_bar_picks_the_part_of_the_wallet_page() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::the_phone_bar_picks_the_part_of_the_wallet_page",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.set_page(1);
    app.set_app_version("v0.4.9".into());
    app.set_wallet_name("Main".into());
    app.set_network("MAINNET".into());
    app.set_balance("24.137".into());
    app.set_verified_chip("VERIFIED".into());
    app.set_verified_good(true);
    app.global::<Device>().set_phone(true);
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    let inside = |item: &ElementHandle| {
        let (x, y) = (item.absolute_position().x, item.absolute_position().y);
        x >= 0. && x + item.size().width <= 390. && y >= 0. && y + item.size().height <= 844.
    };
    paint();
    // Payments is a feed action, People and More are in the bottom bar.
    for name in ["VERIFIED", "Lock the wallet", "Send", "Receive", "Wallet", "Payments", "People", "More"] {
        let control = button(&app, name)?;
        assert!(inside(&control), "{name} leaves the screen");
        assert!(control.size().height >= 36., "{name} is too small to press");
    }
    assert!(button(&app, "Settings").is_err());
    assert!(button(&app, "My contact card").is_err());
    assert!(ElementHandle::find_by_accessible_label(&app, "v0.4.9").next().is_none());
    button(&app, "Payments")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 21);
    assert_eq!(app.get_phone_tab(), 0);
    app.set_sheet(0);
    paint();
    // «More»: the list and the owner's details; the money is not repeated there
    button(&app, "More")?.invoke_accessible_default_action();
    paint();
    assert_eq!(app.get_phone_tab(), 3);
    for name in ["Connection", "Details", "Problems", "Manage coins", "Settings", "Help"] {
        assert!(inside(&button(&app, name)?), "{name} leaves the screen");
    }
    button(&app, "My contact card")?;
    assert!(button(&app, "Send").is_err());
    button(&app, "Settings")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 16);
    paint();
    // a window of the phone: from the bottom edge, as wide as the screen
    let close = button(&app, "Close")?;
    assert!(inside(&close));
    app.set_sheet(0);
    paint();
    button(&app, "Wallet")?.invoke_accessible_default_action();
    paint();
    button(&app, "People")?.invoke_accessible_default_action();
    paint();
    assert!(app.global::<crate::ui::People>().get_open());
    assert_eq!(app.global::<crate::ui::People>().get_tab(), 0);
    assert!(button(&app, "Settings").is_err());
    button(&app, "Wallet")?.invoke_accessible_default_action();
    paint();
    assert!(!app.global::<crate::ui::People>().get_open());
    // the mark of the header, opened
    button(&app, "VERIFIED")?.invoke_accessible_default_action();
    paint();
    assert!(app.get_phone_status());
    button(&app, "Details")?.invoke_accessible_default_action();
    assert!(!app.get_phone_status());
    assert_eq!(app.get_sheet(), 15);
    app.hide()?;
    Ok(())
}

/// On a phone the words of a wallet are typed on keys the window draws
/// itself: no field of the system takes them, so the phone's keyboard, which
/// suggests and may remember, does not come up. The word is offered from the
/// wallet's list and goes to the place it was asked for.
#[test]
fn on_a_phone_wallet_words_are_typed_on_the_wallets_own_keys() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::on_a_phone_wallet_words_are_typed_on_the_wallets_own_keys",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::words::wire(&app);
    app.global::<Device>().set_phone(true);
    app.set_page(2);
    app.set_create_step(2);
    app.set_ask(Rc::new(VecModel::from(vec![3, 11, 20])).into());
    let checked = Rc::new(RefCell::new(Vec::<String>::new()));
    app.on_check({
        let checked = checked.clone();
        move |a, b, c| checked.borrow_mut().extend([a.to_string(), b.to_string(), c.to_string()])
    });
    let restored = Rc::new(RefCell::new(Vec::<String>::new()));
    app.on_restore({
        let restored = restored.clone();
        move |words, _, _, _| restored.borrow_mut().push(words.to_string())
    });
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    let inside = |item: &ElementHandle| {
        let (x, y) = (item.absolute_position().x, item.absolute_position().y);
        x >= 0. && x + item.size().width <= 390. && y >= 0. && y + item.size().height <= 844.
    };
    let tap = |name: &str| -> TestResult<()> {
        button(&app, name)?.invoke_accessible_default_action();
        paint();
        Ok(())
    };
    let shown = |name: &str| -> TestResult<String> {
        Ok(button(&app, name)?.accessible_value().map(|value| value.to_string()).unwrap_or_default())
    };
    paint();
    // the three words asked for are not fields of the system
    for name in ["Word No. 3", "Word No. 11", "Word No. 20"] {
        assert!(input(&app, name).is_err(), "{name} is a field of the system");
        assert!(inside(&button(&app, name)?), "{name} leaves the screen");
    }
    // every key is on the screen and large enough for a finger
    for key in "qwertyuiopasdfghjklzxcvbnm".chars() {
        let key = button(&app, &key.to_string())?;
        assert!(inside(&key), "a key leaves the screen");
        assert!(key.size().width >= 30. && key.size().height >= 44., "a key is too small: {:?}", key.size());
    }
    assert!(inside(&button(&app, "Erase")?));
    assert!(inside(&button(&app, "Check")?), "the button under the keys leaves the screen");
    // letters offer words of the list; one more letter than the list has offers none
    tap("z")?;
    tap("o")?;
    assert_eq!(shown("Word No. 3")?, "zo");
    button(&app, "zone")?;
    button(&app, "zoo")?;
    tap("q")?;
    assert!(button(&app, "zone").is_err());
    tap("Erase")?;
    assert_eq!(shown("Word No. 3")?, "zo");
    // a word that is picked goes to its place, and the next place is typed
    tap("zone")?;
    assert_eq!(shown("Word No. 3")?, "zone");
    for key in ["a", "c", "t"] {
        tap(key)?;
    }
    assert_eq!(shown("Word No. 11")?, "act");
    tap("act")?;
    for key in ["z", "o", "o"] {
        tap(key)?;
    }
    tap("zoo")?;
    assert_eq!(shown("Word No. 20")?, "zoo");
    // a place touched again is typed again
    tap("Word No. 11")?;
    tap("Erase")?;
    assert_eq!(shown("Word No. 11")?, "ac");
    tap("t")?;
    tap("Check")?;
    assert_eq!(*checked.borrow(), ["zone", "act", "zoo"]);

    // restoring: the 24 words one by one on the same keys
    app.set_page(3);
    paint();
    assert!(input(&app, "The words, separated by spaces").is_err());
    assert!(ElementHandle::find_by_accessible_label(&app, "0 / 24").next().is_some());
    let keys_at = button(&app, "q")?.absolute_position().y;
    for key in ["z", "o"] {
        tap(key)?;
    }
    tap("zone")?;
    assert_eq!(shown("Word No. 2")?, "");
    // the words already typed are listed under the keys: a key stays where the finger expects it
    assert_eq!(button(&app, "q")?.absolute_position().y, keys_at);
    for key in ["a", "c", "t"] {
        tap(key)?;
    }
    tap("act")?;
    tap("z")?;
    tap("Erase")?;
    // nothing typed: the eraser takes the last word back
    tap("Erase")?;
    assert!(ElementHandle::find_by_accessible_label(&app, "1 / 24").next().is_some());
    for key in ["z", "o", "o"] {
        tap(key)?;
    }
    tap("zoo")?;
    // the button is under the keys: the page scrolls to it
    for _ in 0..8 {
        if button(&app, "Restore").is_ok() {
            break;
        }
        app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(195., 400.),
            delta_x: 0.,
            delta_y: -220.,
        });
        paint();
    }
    button(&app, "Restore")?.invoke_accessible_default_action();
    assert_eq!(*restored.borrow(), ["zone zoo"]);
    paint();
    assert!(ElementHandle::find_by_accessible_label(&app, "0 / 24").next().is_some());
    // the phone's keyboard stays available for those who paste, and says what it costs
    tap("Type or paste with the phone's keyboard")?;
    input(&app, "The words, separated by spaces")?;
    assert!(button(&app, "q").is_err());
    tap("Use the wallet's own keys")?;
    button(&app, "q")?;
    app.hide()?;
    Ok(())
}

#[test]
fn phone_register_then_sign_in_uses_the_exchange_sheet() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::phone_register_then_sign_in_uses_the_exchange_sheet",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(std::cell::Cell::new(1_000u64));
    slint::platform::set_platform(Box::new(TestClock(window.clone(), clock.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "ru");
    app.set_page(1);
    app.global::<Device>().set_phone(true);
    let m = app.global::<Marketplace>();
    m.set_exchange_available(true);
    m.set_exchange_enabled(true);
    m.set_exchange_ready(true);
    m.set_can_login(true);
    m.set_modules_view(2);
    m.set_modules_open(true);
    sample_book(&m);
    let count = Rc::new(std::cell::Cell::new(0));
    let calls = count.clone();
    m.on_exchange_login(move |_, _, _, _| calls.set(calls.get() + 1));
    let launches = Rc::new(std::cell::Cell::new(0));
    let browser = launches.clone();
    // Leave the system browser closed to exercise the copy fallback.
    m.on_open_registration(move || browser.set(browser.get() + 1));
    m.set_exchange_route("tor".into());
    app.show()?;
    window.set_size(PhysicalSize::new(360, 800));
    let paint = || {
        slint::platform::update_timers_and_animations();
        let mut frame = vec![PremultipliedRgbaColor::default(); 360 * 800];
        window.request_redraw();
        window.draw_if_needed(|renderer| { renderer.render(&mut frame, 360); });
    };
    paint();
    let click = |item: ElementHandle| {
        let pos = item.absolute_position();
        assert!(pos.x >= 0. && pos.x + item.size().width <= 360.);
        assert!(pos.y >= 0. && pos.y + item.size().height <= 800.);
        item.mock_single_click(slint::platform::PointerEventButton::Left);
        paint();
    };
    let id = |label: &str| ElementHandle::find_by_element_id(&app, label).next().ok_or("control missing");
    click(button(&app, "Зарегистрироваться")?);
    assert!(m.get_register_open() && !m.get_login_open());
    assert_eq!(launches.get(), 0);
    assert!(ElementHandle::find_by_accessible_label(&app, m.get_exchange_site().as_str()).next().is_some());
    click(id("ExchangeRegisterSheet::copy-site")?);
    click(id("ExchangeRegisterSheet::register-sign-in")?);
    assert!(!m.get_register_open() && m.get_login_open() && app.get_secret_on_screen());
    let submit = id("ExchangeLoginSheet::login-submit")?;
    assert_eq!(submit.accessible_enabled(), Some(false));
    assert_eq!(count.get(), 0);
    let back = || {
        use slint::platform::{Key, WindowEvent};
        // The Android focus monitor keeps Back available with no input selected.
        if !crate::has_focus_item(&app) {
            app.invoke_hold_back_focus();
        }
        let taken = app.window().dispatch_event_with_result(WindowEvent::KeyPressed { text: Key::Back.into() });
        assert!(matches!(taken, Ok(slint::platform::WindowEventDispatchResult::Accepted)));
        app.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Back.into() });
        for _ in 0..5 {
            clock.set(clock.get() + 30);
            slint::platform::update_timers_and_animations();
        }
        paint();
    };
    back();
    assert!(m.get_modules_open() && !m.get_login_open() && !app.get_secret_on_screen());
    click(id("ExchangePanel::exchange-sign-in")?);
    click(id("ExchangeLoginSheet::login-account")?);
    assert!(m.get_login_open() && m.get_register_open());
    back();
    assert!(m.get_modules_open() && !m.get_register_open());
    assert!(m.get_login_open() && app.get_secret_on_screen());
    crate::set_language(&app, "en");
    paint();
    input(&app, "Exchange username")?.set_accessible_value("local-test");
    m.set_exchange_route("direct".into());
    paint();
    assert_eq!(launches.get(), 0);
    click(id("ExchangeLoginSheet::login-account")?);
    assert_eq!(launches.get(), 1);
    assert!(ElementHandle::find_by_accessible_label(&app, "https://orkoswap.io/#register").next().is_some());
    click(id("ExchangeRegisterSheet::copy-site")?);
    click(id("ExchangeRegisterSheet::register-sign-in")?);
    assert_eq!(input(&app, "Exchange username")?.accessible_value().as_deref(), Some("local-test"));
    assert_eq!(count.get(), 0);
    input(&app, "Exchange password")?.set_accessible_value("local-only");
    paint();
    assert!(id("ExchangeLoginSheet::login-account").is_err());
    click(id("ExchangeLoginSheet::login-submit")?);
    assert_eq!(count.get(), 1);
    assert_eq!(id("ExchangeLoginSheet::login-submit")?.accessible_enabled(), Some(false));
    app.hide()?;
    Ok(())
}

/// Manual Tor registration uses the very same onion as the exchange pipe.
#[test]
fn the_account_line_shows_the_exchanges_own_address() {
    let pipe = include_str!("../../../paycore/exchange-pipe/src/lib.rs");
    let onion = pipe.split("pub const ONION: &str = \"").nth(1).and_then(|rest| rest.split('"').next()).unwrap_or_default();
    assert!(onion.ends_with(".onion") && onion.len() == 62, "{onion}");
    let ui = include_str!("../ui/marketplace.slint");
    assert!(ui.contains(&format!("exchange-site: \"http://{onion}/\";")));
}

/// 0.5.1G: on a computer the 24 words go into 24 numbered cells. A list
/// pasted into any of them, with numbers and on several lines, takes its
/// places by itself and reaches the wallet in its order.
#[test]
fn on_a_computer_pasted_words_take_their_numbered_places() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::on_a_computer_pasted_words_take_their_numbered_places",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    crate::words::wire(&app);
    app.global::<Device>().set_phone(false);
    let restored = Rc::new(RefCell::new(Vec::<String>::new()));
    app.on_restore({
        let restored = restored.clone();
        move |words, _, _, _| restored.borrow_mut().push(words.to_string())
    });
    app.set_page(3);
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 900));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1280 * 900];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 1280);
        });
    };
    paint();
    assert!(input(&app, "The words, separated by spaces").is_err(), "one box for all the words");
    for n in 1..=24 {
        input(&app, &format!("Word No. {n}"))?;
    }
    let list = ["abandon", "ability", "able", "about", "above", "absent", "absorb", "abstract",
        "absurd", "abuse", "access", "accident", "account", "accuse", "achieve", "acid",
        "acoustic", "acquire", "across", "act", "action", "actor", "actress", "actual"];
    let pasted: String = list.iter().enumerate().map(|(i, w)| format!("{}. {w}\n", i + 1)).collect();
    // a single-line field turns new lines into spaces, as a paste into it does
    input(&app, "Word No. 9")?.set_accessible_value(pasted.replace('\n', " ").as_str());
    paint();
    for (n, word) in list.iter().enumerate() {
        let value = input(&app, &format!("Word No. {}", n + 1))?.accessible_value().map(|v| v.to_string()).unwrap_or_default();
        assert_eq!(value, *word, "word {}", n + 1);
    }
    assert!(ElementHandle::find_by_accessible_label(&app, "24 / 24").next().is_some());
    // one word typed over another stays in its own cell
    input(&app, "Word No. 3")?.set_accessible_value("Zoo");
    paint();
    assert_eq!(input(&app, "Word No. 3")?.accessible_value().map(|v| v.to_string()).unwrap_or_default(), "zoo");
    input(&app, "Word No. 3")?.set_accessible_value("able");
    paint();
    for _ in 0..8 {
        if button(&app, "Restore").is_ok() {
            break;
        }
        app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(640., 450.),
            delta_x: 0.,
            delta_y: -220.,
        });
        paint();
    }
    button(&app, "Restore")?.invoke_accessible_default_action();
    assert_eq!(*restored.borrow(), [list.join(" ")]);
    paint();
    assert!(ElementHandle::find_by_accessible_label(&app, "0 / 24").next().is_some());
    app.hide()?;
    Ok(())
}

/// An unsigned payment can be cancelled from its line after confirmation.
#[test]
fn an_unfinished_payment_is_stopped_from_its_own_line() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::an_unfinished_payment_is_stopped_from_its_own_line",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<Device>().set_phone(true);
    app.set_page(1);
    app.set_network("MAINNET".into());
    app.set_balance("24.137".into());
    let op = |who: &str, cancel: bool| crate::ui::OpLine {
        who: who.into(), sub: "waiting".into(), amount: "−1.00".into(), tone: 2, show: true, cancel,
        ..Default::default()
    };
    app.set_all_ops(crate::model(vec![op("Signed", false), op("Anna", true), op("Done", false)]));
    app.set_op_carded(crate::model(vec![false; 3]));
    let asked = Rc::new(RefCell::new(Vec::<i32>::new()));
    app.global::<crate::ui::OpCancel>().on_run({
        let asked = asked.clone();
        move |index| asked.borrow_mut().push(index)
    });
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    let all = |name: &str| -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(&app, name).filter(|item| item.accessible_role() == Some(AccessibleRole::Button)).collect()
    };
    paint();
    let cancel = all("Cancel the payment");
    assert_eq!(cancel.len(), 1);
    assert!(all("Take this payment back").is_empty());
    for control in &cancel {
        let (x, y) = (control.absolute_position().x, control.absolute_position().y);
        assert!(x >= 0. && x + control.size().width <= 390. && y >= 0. && y + control.size().height <= 844., "the button leaves the screen");
        assert!(control.size().height >= 40., "too small for a finger: {:?}", control.size());
    }
    // cancelling asks first, and "No" changes nothing
    cancel.first().ok_or_else(|| TestFailure::new("no cancel button"))?.invoke_accessible_default_action();
    paint();
    assert!(asked.borrow().is_empty());
    assert!(all("Cancel the payment").is_empty());
    button(&app, "No")?.invoke_accessible_default_action();
    paint();
    assert!(asked.borrow().is_empty());
    button(&app, "Cancel the payment")?.invoke_accessible_default_action();
    paint();
    button(&app, "Yes")?.invoke_accessible_default_action();
    paint();
    assert_eq!(*asked.borrow(), [1]);
    assert_eq!(app.global::<crate::ui::OpCancel>().get_asked(), -1);
    app.set_op_carded(crate::model(vec![false,true,false]));
    paint();
    assert!(all("Cancel the payment").is_empty(), "the contact payment card owns cancellation");
    assert!(all("Take this payment back").is_empty());

    // signing while a new block comes in: said calmly, and the owner may agree now
    app.set_signing_wait("Waiting for verification up to the chain tip.".into());
    app.set_signing_soon(true);
    app.set_sheet(3);
    paint();
    assert!(ElementHandle::find_by_accessible_label(&app, "A new block is being added. You can agree now: the wallet signs in a few seconds, when the block is in.").next().is_some());
    assert!(ElementHandle::find_by_accessible_label(&app, "Waiting for verification up to the chain tip.").next().is_none());
    app.set_signing_soon(false);
    paint();
    assert!(ElementHandle::find_by_accessible_label(&app, "Waiting for verification up to the chain tip.").next().is_some());
    app.hide()?;
    Ok(())
}

/// 0.5.0. "Compare the check code" opens the contact's window on the check
/// itself: the six words and the owner's mark, not the fields of the
/// contact. The fields are one press away.
#[test]
fn comparing_the_check_code_opens_on_the_check_itself() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::comparing_the_check_code_opens_on_the_check_itself",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<Device>().set_phone(true);
    app.set_page(1);
    app.set_network("MAINNET".into());
    app.set_contact_editing(true);
    app.set_contact_comparing(true);
    app.set_contact_edit_name("Boris".into());
    app.set_contact_stored_key("npub1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
    app.set_contact_stored_address("grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
    app.set_contact_edit_address("grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into());
    app.set_contact_code("amber – birch – cedar – delta – ember – frost".into());
    app.set_contact_edit_phrase(2);
    let marked = Rc::new(RefCell::new(Vec::<bool>::new()));
    app.on_contact_check({
        let marked = marked.clone();
        move |on| marked.borrow_mut().push(on)
    });
    app.show()?;
    window.set_size(PhysicalSize::new(390, 844));
    app.set_sheet(6);
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 390 * 844];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 390);
        });
    };
    let seen = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
    paint();
    // the check is the window: its name, the contact, the words, the mark
    assert!(seen("Compare the check code") && seen("Boris"));
    assert!(seen("amber – birch – cedar – delta – ember – frost"), "the six words are not in view");
    // 0.5.2: the automatic check passed: the owner confirms it in one step
    assert!(seen("The automatic check passed"));
    assert!(button(&app, "Confirm").is_ok());
    assert!(button(&app, "Save").is_err(), "the form's button is in the way");
    for label in ["They are the same", "Words do not match", "Change the contact's details"] {
        let control = button(&app, label)?;
        let (x, y) = (control.absolute_position().x, control.absolute_position().y);
        assert!(x >= 0. && x + control.size().width <= 390. && y >= 0. && y + control.size().height <= 844., "{label} leaves the screen");
    }
    button(&app, "They are the same")?.invoke_accessible_default_action();
    assert_eq!(*marked.borrow(), [true]);
    // the fields of the contact are one press away
    button(&app, "Change the contact's details")?.invoke_accessible_default_action();
    paint();
    assert!(!app.get_contact_comparing());
    assert!(seen("Change the contact"));
    input(&app, "Name")?;
    assert!(button(&app, "Change the contact's details").is_err());
    // the form's own button is back; a short window keeps it below the fold until the mark is set
    app.set_contact_checked(true);
    paint();
    button(&app, "Save")?;
    app.hide()?;
    Ok(())
}

/// 0.5.0. Receiving and sending at once: the short list of the main window
/// keeps every button whole inside its own frame, and a payment that has a
/// card of its own below the list is stopped from that card only.
#[test]
fn the_short_list_keeps_its_buttons_whole() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::the_short_list_keeps_its_buttons_whole",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    app.set_page(1);
    app.set_network("MAINNET".into());
    app.set_balance("24.137".into());
    let line = |who: &str, cancel: bool, incoming: bool| crate::ui::OpLine {
        who: who.into(), sub: "prepared, waiting for the reply · Recipient gets 0.358961976 GRIN · Network fee 0.023 GRIN".into(),
        amount: if incoming { "+1.00" } else { "−0.381961976" }.into(), tone: 2, cancel, cancelled: false, show: !incoming,
        block: "—".into(), incoming, contact: "".into(),
        ..Default::default()
    };
    app.set_all_ops(Rc::new(VecModel::from(vec![line("Incoming", false, true), line("Anna", true, false), line("Paul", true, false)])).into());
    app.show()?;
    window.set_size(PhysicalSize::new(1280, 960));
    let paint = || {
        let mut frame = vec![PremultipliedRgbaColor::default(); 1280 * 960];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, 1280);
        });
    };
    let cancels = || -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(&app, "Cancel the payment").filter(|item| item.accessible_role() == Some(AccessibleRole::Button)).collect()
    };
    paint();
    let frame = ElementHandle::find_by_element_id(&app, "OpsCard::ops-scroll").next().ok_or_else(|| TestFailure::new("no short list"))?;
    let (top, bottom) = (frame.absolute_position().y, frame.absolute_position().y + frame.size().height);
    let right = frame.absolute_position().x + frame.size().width;
    let shown = cancels();
    assert_eq!(shown.len(), 2);
    for control in &shown {
        let y = control.absolute_position().y;
        assert!(y >= top && y + control.size().height <= bottom, "a button is cut by the list's frame: {y} + {} in {top}..{bottom}", control.size().height);
    }
    // the sums keep clear of the bar at the list's right edge
    for sum in ["+1.00", "−0.381961976"] {
        for text in ElementHandle::find_by_accessible_label(&app, sum) {
            assert!(text.absolute_position().x + text.size().width <= right - 8., "{sum} is under the bar");
        }
    }
    // Anna's payment has a card of its own below: its line does not repeat the button
    app.set_op_carded(Rc::new(VecModel::from(vec![false, true, false])).into());
    paint();
    assert_eq!(cancels().len(), 1);
    app.hide()?;
    Ok(())
}

/// The tab bar shows only enabled services. More keeps coins and network
/// settings reachable and can open the exchange before it is enabled.
#[test]
fn the_main_screen_of_a_phone_leads_to_its_other_windows() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::the_main_screen_of_a_phone_leads_to_its_other_windows",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<Device>().set_phone(true);
    app.set_page(1);
    app.set_network("MAINNET".into());
    app.set_balance("24.137".into());
    let m = app.global::<Marketplace>();
    app.show()?;
    let paint = |width: u32| {
        window.set_size(PhysicalSize::new(width, 844));
        let mut frame = vec![PremultipliedRgbaColor::default(); usize::try_from(width).unwrap_or(390) * 844];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, usize::try_from(width).unwrap_or(390));
        });
    };
    paint(390);
    assert!(button(&app, "Markets").is_err());
    assert!(button(&app, "Board").is_err());
    assert!(button(&app, "Exchange").is_err());
    let alone = button(&app, "Wallet")?.size().width;
    m.set_board_available(true);
    m.set_exchange_available(true);
    paint(390);
    assert!(button(&app, "Markets").is_err() && button(&app, "Board").is_err());
    m.set_board_enabled(true);
    m.set_exchange_enabled(true);
    for width in [390u32, 320] {
        paint(width);
        let mut edge = 0.;
        let mut line = None;
        for name in ["Wallet", "People", "Board", "Markets", "More"] {
            let tile = button(&app, name)?;
            let (x, y) = (tile.absolute_position().x, tile.absolute_position().y);
            assert!(x >= edge - 0.5 && x + tile.size().width <= width as f32 + 0.5, "{name} leaves its place at {width}");
            assert!(tile.size().width >= 44. && tile.size().height >= 44., "{name} is too small for a finger: {:?}", tile.size());
            assert!(y >= 844. - 86. && y + tile.size().height <= 844., "{name} leaves the navigation bar");
            assert!((*line.get_or_insert(y) - y).abs() < 0.5, "{name} is not on the line of the others");
            edge = x + tile.size().width;
        }
    }
    paint(390);
    assert!(button(&app, "Wallet")?.size().width < alone);
    button(&app, "Markets")?.invoke_accessible_default_action();
    paint(390);
    assert!(m.get_modules_open() && m.get_modules_view() == 2);
    m.set_modules_open(false);
    m.set_exchange_enabled(false);
    paint(390);
    button(&app, "More")?.invoke_accessible_default_action();
    paint(390);
    // the outputs and the connection: their windows
    button(&app, "Manage coins")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 13);
    app.set_sheet(0);
    paint(390);
    assert!(button(&app, "Close").is_err());
    button(&app, "Connection")?.invoke_accessible_default_action();
    paint(390);
    button(&app, "Close")?.invoke_accessible_default_action();
    paint(390);
    // Open the disabled exchange via More. Consent still belongs to the network center.
    let configured = Rc::new(RefCell::new(Vec::new()));
    let events = configured.clone();
    m.on_configure(move |module, enabled, accepted| {
        assert_eq!(enabled, accepted);
        events.borrow_mut().push((module.to_string(), enabled));
    });
    app.global::<crate::ui::ConnectionCheck>().set_exchange_wants_direct(true);
    button(&app, "Exchange")?.invoke_accessible_default_action();
    paint(390);
    assert!(m.get_modules_open() && !m.get_exchange_open());
    assert_eq!(m.get_modules_view(), 2);
    assert!(configured.borrow().is_empty());
    let requested = record_map_requests(&app);
    ElementHandle::find_by_element_id(&app, "ExchangePanel::exchange-center")
        .next().ok_or("missing exchange network action")?.invoke_accessible_default_action();
    paint(390);
    assert_eq!(requested.get(), 2);
    assert!(configured.borrow().is_empty() && !m.get_exchange_enabled());
    app.global::<crate::ui::ConnectionCheck>().set_center_open(false);
    m.set_modules_open(false);
    m.set_exchange_enabled(true);
    paint(390);
    button(&app, "Exchange")?.invoke_accessible_default_action();
    assert!(m.get_exchange_open());
    m.set_exchange_open(false);
    paint(390);
    button(&app, "Wallet")?.invoke_accessible_default_action();
    paint(390);
    button(&app, "Board")?.invoke_accessible_default_action();
    paint(390);
    assert!(m.get_modules_open() && m.get_board_shown());
    assert_eq!(m.get_modules_view(), 1);
    assert_eq!(m.get_tab(), 1);
    assert_eq!(app.get_phone_tab(), 0);
    assert!(button(&app, "Manage coins").is_err(), "coin management belongs to More");
    app.hide()?;
    Ok(())
}

/// The question before a cancellation and both its answers stay within a
/// narrow phone in a long language: the question stands over the answers,
/// and «No» can always be reached.
#[test]
fn the_question_before_a_cancellation_fits_a_narrow_phone() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "marketplace_layout_tests::the_question_before_a_cancellation_fits_a_narrow_phone",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    app.global::<Device>().set_phone(true);
    app.set_page(1);
    app.set_network("MAINNET".into());
    app.set_balance("24.137".into());
    let op = crate::ui::OpLine {
        who: "Anna".into(), sub: "waiting".into(), amount: "−1.00".into(), tone: 2, show: true, cancel: true,
        ..Default::default()
    };
    app.set_all_ops(crate::model(vec![op]));
    app.set_op_carded(crate::model(vec![false]));
    app.show()?;
    let paint = |width: u32| {
        window.set_size(PhysicalSize::new(width, 844));
        let across = usize::try_from(width).unwrap_or(390);
        let mut frame = vec![PremultipliedRgbaColor::default(); across.saturating_mul(844)];
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, across);
        });
    };
    for (language, cancel, question, yes, no) in [
        ("en", "Cancel the payment", "Cancel this payment?", "Yes", "No"),
        ("de", "Zahlung abbrechen", "Diese Zahlung abbrechen?", "Ja", "Nein"),
        ("ja", "支払いをキャンセル", "この支払いをキャンセルしますか？", "はい", "いいえ"),
    ] {
        crate::set_language(&app, language);
        for width in [320u32, 360, 390] {
            let edge = f32::from(u16::try_from(width).unwrap_or(390));
            paint(width);
            button(&app, cancel)?.invoke_accessible_default_action();
            paint(width);
            let asked = ElementHandle::find_by_accessible_label(&app, question).next()
                .ok_or_else(|| TestFailure::new(format_args!("no question in {language} at {width}")))?;
            let under = asked.absolute_position().y + asked.size().height - 0.5;
            assert!(asked.absolute_position().x >= 0. && asked.absolute_position().x + asked.size().width <= edge, "the question leaves the screen in {language} at {width}");
            for answer in [yes, no] {
                let control = button(&app, answer)?;
                let (x, y) = (control.absolute_position().x, control.absolute_position().y);
                assert!(x >= 0. && x + control.size().width <= edge, "{answer} leaves the screen in {language} at {width}: {x} + {:?}", control.size());
                assert!(control.size().height >= 40. && control.size().width >= 32., "{answer} is too small for a finger in {language}");
                assert!(y >= under, "{answer} is not under the question in {language} at {width}");
            }
            // «No» takes the question away and changes nothing
            button(&app, no)?.invoke_accessible_default_action();
            paint(width);
            assert!(ElementHandle::find_by_accessible_label(&app, question).next().is_none());
        }
    }
    app.hide()?;
    Ok(())
}
