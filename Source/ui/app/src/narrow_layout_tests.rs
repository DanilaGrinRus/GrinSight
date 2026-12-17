use crate::checked::{TestFailure, TestResult};
use crate::ui::{App, Device, Lamps, Marketplace, Settings, Theme, ThemeName};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::{ComponentHandle, PhysicalSize};
use std::rc::Rc;

fn paint(window: &Rc<MinimalSoftwareWindow>, width: u16, height: u16) {
    let w = usize::from(width);
    let h = usize::from(height);
    window.set_size(PhysicalSize::new(u32::from(width), u32::from(height)));
    slint::platform::update_timers_and_animations();
    let mut frame = vec![PremultipliedRgbaColor::default(); w.saturating_mul(h)];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut frame, w);
    });
}

fn by_id(app: &App, id: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_element_id(app, id)
        .next()
        .ok_or_else(|| TestFailure::new(format_args!("missing {id}")))
}

fn button(app: &App, label: &str) -> TestResult<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .find(|item| matches!(item.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton)))
        .ok_or_else(|| TestFailure::new(format_args!("missing button {label:?}")))
}

fn assert_inside_x(item: &ElementHandle, min_x: f32, max_x: f32, ctx: &str) {
    let pos = item.absolute_position();
    let size = item.size();
    assert!(
        size.width > 0.0 && size.height > 0.0,
        "{ctx}: zero size {:.1}x{:.1}",
        size.width,
        size.height
    );
    assert!(
        pos.x >= min_x - 0.5 && pos.x + size.width <= max_x + 0.5,
        "{ctx}: [{:.1}..{:.1}] escapes [{min_x:.1}..{max_x:.1}]",
        pos.x,
        pos.x + size.width
    );
}

#[test]
fn narrow_send_delivery_and_by_hand_fit_without_clipping() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "narrow_layout_tests::narrow_send_delivery_and_by_hand_fit_without_clipping",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    app.show()?;
    app.global::<Device>().set_phone(true);

    for (lang, hand_long, addr_long) in [
        (
            "ru",
            "Вручную — текст Slatepack передам сам",
            "На адрес grin1 — кошелёк отправит сам, через Tor",
        ),
        (
            "en",
            "By hand — I pass the Slatepack text on myself",
            "To a grin1 address — the wallet sends it itself, over Tor",
        ),
    ] {
        crate::set_language(&app, lang);
        crate::fill_sample(&app);
        crate::fill_sample_sheets(&app);
        app.set_page(1);
        app.set_tor_on(true);
        app.set_tor_address(true);
        app.set_sheet(1);

        for width in [320u16, 360, 390] {
            // 1. Instrument theme: Contact | grin1 over Tor | By hand stay in one clean row
            app.global::<Theme>().set_name(ThemeName::Instrument);
            app.set_send_to(-1);
            paint(&window, width, 900);

            let panel = by_id(&app, "Sheet::panel")?;
            let p_left = panel.absolute_position().x;
            let p_right = p_left + panel.size().width;

            let contact = by_id(&app, "SendSheet::route-contact")?;
            let address = by_id(&app, "SendSheet::route-address")?;
            let hand = by_id(&app, "SendSheet::route-hand")?;
            let bar = by_id(&app, "SendSheet::route-bar")?;
            let b_left = bar.absolute_position().x;
            let b_right = b_left + bar.size().width;

            assert_inside_x(&bar, p_left, p_right, &format!("{lang}/{width} route-bar"));
            for (name, seg) in [("contact", &contact), ("address", &address), ("hand", &hand)] {
                assert_inside_x(seg, b_left, b_right, &format!("{lang}/{width} route-{name}"));
            }
            assert!(
                (contact.absolute_position().y - address.absolute_position().y).abs() < 1.0
                    && (address.absolute_position().y - hand.absolute_position().y).abs() < 1.0,
                "{lang}/{width}: route segments must stay in one row"
            );
            assert!(
                contact.absolute_position().x + contact.size().width <= address.absolute_position().x + 1.0
                    && address.absolute_position().x + address.size().width <= hand.absolute_position().x + 1.0,
                "{lang}/{width}: route segments overlap"
            );
            // "Вручную" / "By hand" keeps a single-line button height and never wraps mid-word
            assert!(
                hand.size().height <= 48.0,
                "{lang}/{width}: By hand segment wrapped unexpectedly (h={:.1})",
                hand.size().height
            );
            assert!(
                hand.size().width >= 60.0,
                "{lang}/{width}: By hand segment too narrow (w={:.1})",
                hand.size().width
            );

            // 2. Non-instrument theme: long delivery descriptions wrap cleanly inside the sheet
            app.global::<Theme>().set_name(ThemeName::Honey);
            app.set_send_to(-1);
            paint(&window, width, 900);

            let panel = by_id(&app, "Sheet::panel")?;
            let p_left = panel.absolute_position().x;
            let p_right = p_left + panel.size().width;
            for (name, label) in [("addr-long", addr_long), ("hand-long", hand_long)] {
                let seg = button(&app, label)?;
                assert_inside_x(&seg, p_left, p_right, &format!("{lang}/{width} {name}"));
                assert!(
                    seg.size().height >= 44.0,
                    "{lang}/{width} {name}: expected touchable height, got {:.1}",
                    seg.size().height
                );
            }
            if width <= 360 {
                let addr_seg = button(&app, addr_long)?;
                assert!(
                    addr_seg.size().height > 46.0,
                    "{lang}/{width}: long address delivery option should wrap onto multiple lines (h={:.1})",
                    addr_seg.size().height
                );
            }
            if width == 320 {
                let hand_seg = button(&app, hand_long)?;
                assert!(
                    hand_seg.size().height > 46.0,
                    "{lang}/{width}: long By hand delivery option should wrap onto multiple lines (h={:.1})",
                    hand_seg.size().height
                );
            }
        }
    }
    app.hide()?;
    Ok(())
}

#[test]
fn narrow_status_cards_and_header_fit_without_overflow() -> Result<(), Box<dyn std::error::Error>> {
    if !crate::package01_tests::in_layout_test_process(
        "narrow_layout_tests::narrow_status_cards_and_header_fit_without_overflow",
    )? {
        return Ok(());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window.clone())))?;
    let app = App::new()?;
    app.show()?;
    app.global::<Device>().set_phone(true);
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.global::<Marketplace>().set_board_available(true);
    app.global::<Marketplace>().set_exchange_available(true);

    for (lang, conn_arrow, tor_long, nostr_long, restore_kb_btn, ready_chip, new_block) in [
        (
            "ru",
            "Связь ›",
            "подключается",
            "не отвечает",
            "Набрать или вставить клавиатурой телефона",
            "ПРОВЕРЕНО",
            "НОВЫЙ БЛОК",
        ),
        (
            "en",
            "Connection ›",
            "connecting",
            "unreachable",
            "Type or paste with the phone's keyboard",
            "VERIFIED",
            "NEW BLOCK",
        ),
    ] {
        crate::set_language(&app, lang);
        crate::fill_sample(&app);
        crate::fill_sample_sheets(&app);
        app.set_page(1);

        for width in [320u16, 360, 390] {
            let wf = f32::from(width);

            // 1. Wallet top bar, balance icon button, and PhoneWays tiles
            app.set_phone_tab(0);
            app.set_sheet(0);
            app.set_phone_status(false);
            app.set_active_problems(0);
            app.set_verified_chip(ready_chip.into());
            app.set_verified_good(true);
            paint(&window, width, 1500);

            let status_pill = button(&app, ready_chip)?;
            assert_inside_x(&status_pill, 0.0, wf, &format!("{lang}/{width} PhoneStatus"));
            let status_text = by_id(&app, "PhoneStatus::status-text")?;
            assert_inside_x(
                &status_text,
                status_pill.absolute_position().x,
                status_pill.absolute_position().x + status_pill.size().width,
                &format!("{lang}/{width} PhoneStatus::status-text"),
            );
            if width == 320 {
                // Unclamped width below the 116px limit proves VERIFIED / ПРОВЕРЕНО fits without ellipsis
                assert!(
                    status_pill.size().width < 115.5,
                    "{lang}/{width}: PhoneStatus hit clamp limit ({:.1}px), label would elide",
                    status_pill.size().width
                );
            }
            let details_btn = by_id(&app, "PhoneBalance::my-details")?;
            assert_inside_x(&details_btn, 0.0, wf, &format!("{lang}/{width} my-details"));
            assert!(
                details_btn.size().width >= 44.0 && details_btn.size().height >= 44.0,
                "{lang}/{width}: my-details touch target {:.1}x{:.1}",
                details_btn.size().width,
                details_btn.size().height
            );

            // Check PhoneWays tiles stay inside viewport and Connection never wraps to single-letter orphan
            let tile_labels: Vec<_> = ElementHandle::find_by_element_id(&app, "PhoneTile::tile-label").collect();
            assert!(
                tile_labels.len() >= 4,
                "{lang}/{width}: expected 4 PhoneWays tile labels, found {}",
                tile_labels.len()
            );
            for label in &tile_labels {
                assert_inside_x(label, 0.0, wf, &format!("{lang}/{width} PhoneTile::tile-label"));
            }
            if lang == "en" {
                let conn_tile = button(&app, "Connection")?;
                assert_inside_x(&conn_tile, 0.0, wf, &format!("{lang}/{width} Connection tile"));
                let c_left = conn_tile.absolute_position().x;
                let c_right = c_left + conn_tile.size().width;
                let conn_label = tile_labels
                    .iter()
                    .find(|lbl| {
                        let lx = lbl.absolute_position().x;
                        lx >= c_left - 1.0 && lx + lbl.size().width <= c_right + 1.0
                    })
                    .ok_or_else(|| TestFailure::new(format_args!("{lang}/{width}: missing Connection tile-label")))?;
                assert!(
                    conn_label.size().height <= 20.0,
                    "{lang}/{width}: Connection tile label wrapped onto multiple lines (h={:.1})",
                    conn_label.size().height
                );
            }

            // 2. Top bar with active problems badge + NEW BLOCK / НОВЫЙ БЛОК shortens cleanly to Ready / Готово
            app.set_active_problems(2);
            app.set_verified_chip(new_block.into());
            paint(&window, width, 320);
            let status_pill = button(&app, new_block)?;
            assert_inside_x(&status_pill, 0.0, wf, &format!("{lang}/{width} PhoneStatus+problems"));
            if width == 320 {
                // Limit is 86px with active_problems > 0; shortened "Ready" / "Готово" stays strictly below 85px
                assert!(
                    status_pill.size().width < 85.0,
                    "{lang}/{width}: PhoneStatus with problems did not shorten cleanly (w={:.1})",
                    status_pill.size().width
                );
            }
            app.set_active_problems(0);

            // 3. PhoneStatus sheet: StatusStrip with long Tor/Nostr statuses never overflows
            app.global::<Lamps>().set_tor(tor_long.into());
            app.global::<Lamps>().set_tor_tone(3);
            app.global::<Lamps>().set_nostr(nostr_long.into());
            app.global::<Lamps>().set_nostr_tone(2);
            app.set_phone_status(true);
            paint(&window, width, 700);

            let panel = by_id(&app, "Sheet::panel")?;
            let p_left = panel.absolute_position().x;
            let p_right = p_left + panel.size().width;
            let tor_lamp = by_id(&app, "StatusStrip::tor-lamp")?;
            let nostr_lamp = by_id(&app, "StatusStrip::nostr-lamp")?;
            let conn_cell = button(&app, conn_arrow)?;
            for (name, el) in [("tor", &tor_lamp), ("nostr", &nostr_lamp), ("conn", &conn_cell)] {
                assert_inside_x(el, p_left, p_right, &format!("{lang}/{width} StatusStrip {name}"));
            }
            assert!(
                tor_lamp.absolute_position().x + tor_lamp.size().width <= nostr_lamp.absolute_position().x + 1.0,
                "{lang}/{width}: tor-lamp and nostr-lamp overlap"
            );
            if width <= 360 {
                assert!(
                    conn_cell.absolute_position().y >= tor_lamp.absolute_position().y + tor_lamp.size().height - 1.0,
                    "{lang}/{width}: Connection link should sit on row 2 when StatusStrip stacks"
                );
            } else {
                assert!(
                    (tor_lamp.absolute_position().y - conn_cell.absolute_position().y).abs() < 1.0
                        && nostr_lamp.absolute_position().x + nostr_lamp.size().width
                            <= conn_cell.absolute_position().x + 1.0,
                    "{lang}/{width}: single-row StatusStrip overlaps Connection link"
                );
            }
            app.set_phone_status(false);

            // 4. RequisitesCard expanded under More: status wraps and Check/Settings buttons sit on full row
            app.global::<Settings>().set_requisites_collapsed(false);
            app.set_phone_tab(3);
            paint(&window, width, 1650);

            let lamps = by_id(&app, "RequisitesCard::requisites-lamps")?;
            let check = by_id(&app, "RequisitesCard::requisites-check")?;
            let net = by_id(&app, "RequisitesCard::requisites-network")?;
            for (name, el) in [("lamps", &lamps), ("check", &check), ("network", &net)] {
                assert_inside_x(el, 0.0, wf, &format!("{lang}/{width} RequisitesCard {name}"));
            }
            assert!(
                check.absolute_position().y >= lamps.absolute_position().y + lamps.size().height - 1.0,
                "{lang}/{width}: Check/Settings should sit below Connection status on narrow screen"
            );
            assert!(
                check.absolute_position().x + check.size().width <= net.absolute_position().x + 1.0,
                "{lang}/{width}: Check and Settings buttons overlap"
            );
            assert!(
                check.size().width >= 100.0 && net.size().width >= 100.0,
                "{lang}/{width}: RequisitesCard buttons too narrow ({:.1}, {:.1})",
                check.size().width,
                net.size().width
            );

            // 5. RestorePage own-keys keyboard toggle wraps cleanly instead of clipping
            app.set_phone_tab(0);
            app.set_page(3);
            paint(&window, width, 1100);
            let kb = button(&app, restore_kb_btn)?;
            assert_inside_x(&kb, 0.0, wf, &format!("{lang}/{width} RestorePage keyboard toggle"));
            if width <= 320 || (lang == "ru" && width <= 360) {
                assert!(
                    kb.size().height > 46.0,
                    "{lang}/{width}: keyboard toggle should wrap onto 2 lines (h={:.1})",
                    kb.size().height
                );
            }
            app.set_page(1);
        }
    }
    app.hide()?;
    Ok(())
}
