use crate::checked::{Checked, TestFailure, TestResult};
use crate::package01_tests::{button, by_id as element};
use crate::sync::{self, Journal, Kind, Trouble};
use crate::ui::{App, Device, Files, Glaux, Help, Qr, Settings};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const HEIGHT: u16 = 1570;
const ADDRESS: &str = crate::SAMPLE_ADDRESS;
const KEY: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";

struct Screen {
    window: Rc<MinimalSoftwareWindow>,
    clipboard: Rc<RefCell<String>>,
}

impl Screen {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clipboard = Rc::new(RefCell::new(String::new()));
        slint::platform::set_platform(Box::new(crate::keys_tests::WithClipboard {
            window: window.clone(),
            held: clipboard.clone(),
        }))?;
        Ok(Self { window, clipboard })
    }

    fn open(&self, width: u16) -> Result<App, Box<dyn std::error::Error>> {
        let app = App::new()?;
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.set_page(1);
        app.set_live(true);
        app.set_address_full(ADDRESS.into());
        let address = fly_safe_display::address(ADDRESS).checked()?;
        app.set_address_groups(crate::model(address.groups.into_iter().map(Into::into).collect()));
        app.set_identity_made(true);
        app.set_phrase(KEY.into());
        app.global::<Qr>().on_picture(|text| crate::live::qr_picture(&text));
        app.global::<Device>().set_phone(width == 360);
        app.set_auto_known(true);
        app.show()?;
        self.window.set_size(PhysicalSize::new(u32::from(width), u32::from(HEIGHT)));
        Ok(app)
    }

    fn paint(&self, width: u16) {
        let width = usize::from(width);
        let mut frame = vec![
            PremultipliedRgbaColor::default();
            width.saturating_mul(usize::from(HEIGHT))
        ];
        // `changed` handlers in the UI run here, as in the event loop
        slint::platform::update_timers_and_animations();
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, width);
        });
    }
}

fn problems_button(app: &App) -> TestResult<ElementHandle> {
    // a phone keeps the problems in the list under «More»
    if app.global::<Device>().get_phone() {
        // the simple view shows the line only while something is wrong
        app.global::<Settings>().set_detailed(true);
        app.set_phone_tab(3);
        return element(app, "PhoneMore::problems-row");
    }
    element(app, "FlowRail::rail-more")?.invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    element(app, "Dashboard::more-problems")
}

fn requisites_preview_is_readable(app: &App, width: u16) -> TestResult {
    for (id, expected) in [
        ("AddressLine::address-preview", "grin16ftx…hw"),
        ("RequisitesCard::message-key-preview", KEY),
    ] {
        let preview = element(app, id)?;
        assert_eq!(preview.accessible_label().as_deref(), Some(expected));
        assert!(preview.size().width >= 96., "{id} needs room for an identifier");
        let x = preview.absolute_position().x;
        assert!(x >= 0. && x + preview.size().width <= f32::from(width), "{id} lies outside the window");
    }
    Ok(())
}

/// Replies to listings not yet on screen are counted where the board
/// is reached: its tile, the phone's «Contacts» and the board's tab.
#[test]
fn replies_waiting_on_the_board_are_counted_where_the_board_is_reached() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::replies_waiting_on_the_board_are_counted_where_the_board_is_reached");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    app.set_phone_tab(0);
    screen.paint(360);
    let badges = |app: &App| ElementHandle::find_by_accessible_label(app, "New messages: 3").count();
    assert_eq!(badges(&app), 0);
    button(&app, "Board")?;
    market.set_unseen(3);
    screen.paint(360);
    // Only the Board destination owns this count, including on the People page.
    assert_eq!(badges(&app), 1);
    button(&app, "People")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(app.global::<crate::ui::People>().get_open());
    assert_eq!(badges(&app), 1);
    button(&app, "Board")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(market.get_modules_open());
    assert_eq!(market.get_modules_shown(), 1);
    market.set_modules_open(false);
    market.set_unseen(0);
    screen.paint(360);
    assert_eq!(badges(&app), 0);
    button(&app, "Board")?;
    Ok(())
}

#[test]
fn a_board_reply_notifies_the_window_without_a_payment() -> Result<(), Box<dyn std::error::Error>> {
    use crate::live::{take_notes, HostNote};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    crate::package01_tests::own_process!("card_tests::a_board_reply_notifies_the_window_without_a_payment");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    let listing = "01".repeat(32);
    let arrived = |id: &str| HostNote::from(serde_json::json!({
        "jsonrpc": "2.0", "method": "paycore.event", "params": {
            "source": "board", "event": {"listing": id, "text": "synthetic private reply"}
        }
    }));
    let deliver = |note| take_notes(&app, &Mutex::new(VecDeque::from([note])));
    let banner = "App::board-reply-notice";

    deliver(arrived("invalid"));
    screen.paint(360);
    assert!(element(&app, banner).is_err());
    deliver(arrived(&listing));
    screen.paint(360);
    let card = element(&app, banner)?;
    let left = card.absolute_position().x;
    assert!(left >= 0. && left + card.size().width <= 360.);
    assert!(ElementHandle::find_by_accessible_label(&app, "New message about a listing").next().is_some());
    assert!(ElementHandle::find_by_accessible_label(&app, "synthetic private reply").next().is_none());

    element(&app, "App::board-reply-dismiss")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(element(&app, banner).is_err());

    let opened = Rc::new(RefCell::new(String::new()));
    let selected = opened.clone();
    market.on_thread_open(move |id, _| *selected.borrow_mut() = id.to_string());
    deliver(arrived(&listing));
    screen.paint(360);
    element(&app, "App::board-reply-open")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(*opened.borrow(), listing);
    assert!(element(&app, banner).is_err());
    Ok(())
}

/// The message key is shown for the password on a page never
/// captured, and a key from another wallet is taken with this wallet's
/// password; both from "Password and words".
#[test]
fn the_message_key_is_shown_and_brought_under_the_password() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::the_message_key_is_shown_and_brought_under_the_password");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    app.set_identity_made(true);
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let (asked, weak) = (asked.clone(), app.as_weak());
        app.on_show_key(move |password| {
            asked.borrow_mut().push(format!("show {password}"));
            if let Some(app) = weak.upgrade() {
                app.set_words_line("nsec1synthetickeyfortheviewonly".into());
                app.set_sheet(25);
            }
        });
    }
    {
        let asked = asked.clone();
        app.on_import_key(move |password, nsec| asked.borrow_mut().push(format!("import {password} {nsec}")));
    }
    app.set_sheet(26);
    screen.paint(360);
    assert!(app.get_secret_on_screen());
    button(&app, "Use this key")?.invoke_accessible_default_action();
    button(&app, "Show the message key")?.invoke_accessible_default_action();
    assert_eq!(*asked.borrow(), ["import  ", "show "]);
    assert_eq!(app.get_sheet(), 25);
    screen.paint(360);
    assert!(app.get_secret_on_screen());
    assert!(ElementHandle::find_by_accessible_label(&app, "nsec1synthetickeyfortheviewonly").next().is_some());
    assert!(element(&app, "KeySheet::copy-secret-key").is_err(), "a phone never offers to copy the secret key");
    assert!(screen.clipboard.borrow().is_empty());
    // On desktop the owner can still explicitly copy the revealed key.
    let copies = Rc::new(std::cell::Cell::new(0_u8));
    let called = copies.clone();
    app.on_put_secret(move |_| {
        called.set(called.get().saturating_add(1));
        false
    });
    app.global::<Device>().set_phone(false);
    screen.window.set_size(PhysicalSize::new(1280, u32::from(HEIGHT)));
    screen.paint(1280);
    element(&app, "KeySheet::copy-secret-key")?.invoke_accessible_default_action();
    assert_eq!(copies.get(), 1);
    assert!(button(&app, "Copy the key").is_ok(), "a refused copy must not show Copied");
    assert!(screen.clipboard.borrow().is_empty());
    element(&app, "KeySheet::close-secret-key")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 0);
    assert!(!app.get_secret_on_screen());

    // without a key of its own the wallet offers only to bring one
    app.set_identity_made(false);
    app.set_sheet(26);
    screen.paint(1280);
    assert!(button(&app, "Show the message key").is_err());
    button(&app, "Use this key")?;
    Ok(())
}

/// The card is passed without the website: its own text goes to a
/// file of the wallet's folder, and a file of that folder fills the editor.
#[test]
fn a_contact_card_goes_to_a_file_and_comes_back_from_one() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_contact_card_goes_to_a_file_and_comes_back_from_one");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    crate::live::wire_test_contact_cards(&app);
    app.set_wallet_name("Wallet".into());
    let address = fly_safe_display::address_of_key(&[1; 32], false);
    app.set_address_full(address.as_str().into());
    let saved = Rc::new(RefCell::new(String::new()));
    let into_file = saved.clone();
    app.global::<Files>().on_export(move |kind, text| {
        assert_eq!(kind, "card");
        *into_file.borrow_mut() = text.to_string();
    });
    app.set_phone_tab(3);
    screen.paint(360);
    button(&app, "Show the card and its QR code")?.invoke_accessible_default_action();
    // the button asks first whom the contact is for; the card for everyone is one step further
    let meet = app.global::<crate::ui::Meet>();
    assert!(meet.get_open() && meet.get_view() == 0 && app.get_sheet() == 0);
    screen.paint(360);
    button(&app, "A card for everyone")?.invoke_accessible_default_action();
    assert!(!meet.get_open());
    screen.paint(360);
    button(&app, "QR code to a file")?;
    button(&app, "To a file")?.invoke_accessible_default_action();
    let own = saved.borrow().clone();
    assert!(own.starts_with("grinsight:contact?v=1&"), "{own}");
    assert!(!own.contains("https:"));

    const OTHER: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    let other = crate::contact_card::card_text("Other", OTHER, &address, false).checked()?;
    let listed = Rc::new(Cell::new(0u32));
    let count = listed.clone();
    app.global::<Files>().on_list(move || {
        count.set(count.get().saturating_add(1));
        slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from("contact-other.txt")]))
    });
    app.global::<Files>().on_load(move |_| format!("{other}\n").into());
    app.set_sheet(6);
    screen.paint(360);
    assert!(button(&app, "From a file").is_err() && button(&app, "Save contact").is_err(), "only the main ways at first");
    button(&app, "Other ways")?.invoke_accessible_default_action();
    screen.paint(360);
    button(&app, "From a file")?.invoke_accessible_default_action();
    assert_eq!(listed.get(), 1);
    screen.paint(360);
    button(&app, "contact-other.txt")?.invoke_accessible_default_action();
    assert_eq!(app.get_contact_edit_name(), "Other");
    assert_eq!(app.get_contact_edit_npub(), OTHER);
    assert_eq!(app.get_contact_edit_address(), address.as_str());
    assert!(app.get_contact_card_filled());
    assert!(app.get_sheet_error().is_empty());
    Ok(())
}

#[test]
fn invitation_keeps_the_card_still_and_expires_without_exporting_a_plain_card() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::invitation_keeps_the_card_still_and_expires_without_exporting_a_plain_card");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "ru");
    app.global::<crate::ui::Theme>().set_tint(crate::ui::Tint::Honey);
    crate::live::wire_test_contact_cards(&app);
    app.set_wallet_name("Алиса".into());
    app.global::<Settings>().set_card_name_no_ask(true);
    app.set_address_full(fly_safe_display::address_of_key(&[1; 32], false).into());
    let requests = app.global::<crate::ui::ChatRequests>();
    requests.set_mode("card".into());
    requests.set_ready(true);
    requests.set_epoch("0123456789abcdef0123456789abcdef".into());
    app.set_sheet(23);
    screen.paint(1280);
    let copy = || button(&app, "Скопировать визитку");
    let toggle = || ElementHandle::find_by_accessible_label(&app, "Добавить приглашение в визитку")
        .next().ok_or("no invitation toggle");
    let geometry = || -> TestResult<_> {
        let action = copy()?;
        Ok((action.size(), action.absolute_position(), button(&app, "Закрыть")?.absolute_position()))
    };
    let before = geometry()?;
    toggle()?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(requests.get_editing_limit() && !requests.get_include_invite());
    assert_eq!(requests.get_limit(), 1);
    assert!(button(&app, "Общий лимит").is_err() && button(&app, "Только на эту визитку").is_err());
    if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
        crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("only-card.bmp"))?;
    }
    requests.invoke_dismiss();
    assert!(!requests.get_include_invite() && requests.get_card_code().is_empty());
    requests.set_card_code("abcdef0123456789abcdef0123456789".into());
    requests.set_card_id("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into());
    requests.set_limit(10);
    toggle()?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(geometry()?, before);
    requests.set_used("3".into());
    requests.set_remaining(7);
    screen.paint(1280);
    assert_eq!(geometry()?, before);
    if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
        crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("card-limit.bmp"))?;
    }
    button(&app, "Лимит · осталось 7 из 10")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(requests.get_editing_limit());
    if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
        crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("card-limit-editor.bmp"))?;
    }
    let unlimited = ElementHandle::find_by_accessible_label(&app, "Без лимита")
        .next().ok_or("no unlimited switch")?;
    unlimited.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(unlimited.accessible_checked(), Some(true));
    requests.invoke_dismiss();
    assert!(!requests.get_open());
    requests.set_limit(-1);
    requests.set_remaining(0);
    screen.paint(1280);
    assert_eq!(copy()?.accessible_enabled(), Some(true));
    requests.set_limit(3);
    screen.paint(1280);
    assert_eq!(copy()?.accessible_enabled(), Some(false));
    toggle()?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(copy()?.accessible_enabled(), Some(true));
    assert_eq!(toggle()?.accessible_enabled(), Some(false));
    Ok(())
}

/// The move of an identity is reached from the contacts window and
/// names the contact it is about before anything can be signed.
#[test]
fn a_move_is_reached_from_the_contacts_window_and_waits_for_consent() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_move_is_reached_from_the_contacts_window_and_waits_for_consent");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = asked.clone();
    app.on_contact_v2_show_tool(move |tool| seen.set(tool));
    app.set_sheet(6);
    app.set_contact_v2_available(true);
    screen.paint(360);
    button(&app, "Other ways")?.invoke_accessible_default_action();
    screen.paint(360);
    button(&app, "Move identity")?.invoke_accessible_default_action();
    assert_eq!(asked.get(), 3);
    app.set_contact_v2_tool(3);
    screen.paint(360);
    button(&app, "Contact")?.invoke_accessible_default_action();
    app.set_contact_v2_from("a".repeat(64).into());
    app.set_contact_v2_to("b".repeat(64).into());
    app.set_contact_v2_note("This moves your saved contact “Ana”.".into());
    screen.paint(360);
    assert!(ElementHandle::find_by_accessible_label(&app, "This moves your saved contact “Ana”.").next().is_some());
    assert_eq!(button(&app, "Apply move")?.accessible_enabled(), Some(false), "no password and no consent yet");
    Ok(())
}

#[test]
fn personal_v2_defaults_do_not_follow_the_owner_into_publication() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::personal_v2_defaults_do_not_follow_the_owner_into_publication");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    let mailbox = app.global::<Glaux>();
    mailbox.set_known(true);
    mailbox.set_enabled(true);
    mailbox.set_route("i2p".into());
    mailbox.set_i2p_state("starting".into());
    app.set_sheet(6);
    app.set_contact_v2_tool(1);
    let relays = ["wss://one.test", "wss://two.test", "wss://three.test"];
    app.set_contact_v2_relays(crate::model(relays.iter().map(|url| (*url).into()).collect()));
    let checkbox = |name: &str| {
        ElementHandle::find_by_accessible_label(&app, name)
            .find(|item| item.accessible_role() == Some(AccessibleRole::Checkbox))
    };
    let checked = |name: &str| checkbox(name).and_then(|item| item.accessible_checked());
    let grin = "Include my GRIN address";
    let i2p = "Include my I2P address";
    screen.paint(360);
    assert_eq!(checked(i2p), None);
    assert_eq!(checked(grin), Some(true));
    for relay in relays { assert_eq!(checked(relay), Some(true)); }
    mailbox.set_i2p("example.b32.i2p".into());
    mailbox.set_i2p_state("ready".into());
    screen.paint(360);
    assert_eq!(checked(i2p), Some(true));
    button(&app, "For publication")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(checked(i2p), None);
    assert_eq!(checked(grin), Some(false));
    for relay in relays { assert_eq!(checked(relay), Some(false)); }
    checkbox(relays[1]).checked()?.invoke_accessible_default_action();
    button(&app, "With a permanent code")?.invoke_accessible_default_action();
    screen.paint(360);
    for name in [i2p, grin, relays[1]] {
        assert_eq!(checked(name), Some(true));
        checkbox(name).checked()?.invoke_accessible_default_action();
    }
    button(&app, "For publication")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(checked(relays[1]), Some(true));
    assert_eq!(checked(i2p), None);
    button(&app, "With a permanent code")?.invoke_accessible_default_action();
    mailbox.set_i2p_state("starting".into());
    screen.paint(360);
    mailbox.set_i2p_state("ready".into());
    screen.paint(360);
    for name in [i2p, grin, relays[1]] { assert_eq!(checked(name), Some(false)); }
    assert_eq!(checked(relays[2]), Some(true));
    app.hide()?;
    Ok(())
}

#[test]
fn permanent_card_checks_copy_and_share_and_hides_revoked_qr() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::permanent_card_checks_copy_and_share_and_hides_revoked_qr");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    let calls = Rc::new(RefCell::new(Vec::new()));
    let seen = calls.clone();
    app.on_contact_v2_present(move |action| seen.borrow_mut().push(action.to_string()));
    app.set_sheet(23);
    app.set_contact_v2_tool(1);
    app.set_contact_v2_card_state("ready".into());
    app.set_contact_v2_card_mode("card".into());
    app.set_contact_v2_invite(true);
    app.set_contact_v2_name("Ana".into());
    let link = format!("grinsight:contact?v=2&d=abc&i={}", "A".repeat(22));
    app.set_contact_v2_issued(link.as_str().into());
    screen.paint(360);
    calls.borrow_mut().clear();
    button(&app, "Copy the card")?.invoke_accessible_default_action();
    button(&app, "Share")?.invoke_accessible_default_action();
    assert_eq!(calls.borrow().as_slice(), ["copy", "share"]);
    assert!(screen.clipboard.borrow().is_empty());
    app.invoke_contact_v2_copy_fresh("old".into());
    assert!(screen.clipboard.borrow().is_empty());
    app.invoke_contact_v2_copy_fresh(link.as_str().into());
    assert_eq!(screen.clipboard.borrow().as_str(), link);
    element(&app, "ContactIssueV2::card-menu")?.invoke_accessible_default_action();
    screen.paint(360);
    button(&app, "Change code")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(calls.borrow().len(),2);
    button(&app, "Confirm")?.invoke_accessible_default_action();
    assert_eq!(calls.borrow().as_slice(), ["copy", "share", "new"]);
    let changed = format!("grinsight:contact?v=2&d=abc&i={}", "B".repeat(22));
    app.set_contact_v2_issued(changed.as_str().into());
    app.set_contact_v2_previous_invalid(true);
    screen.paint(360);
    screen.clipboard.borrow_mut().clear();
    app.invoke_contact_v2_copy_fresh(link.as_str().into());
    assert!(screen.clipboard.borrow().is_empty());
    element(&app, "ContactIssueV2::card-menu")?.invoke_accessible_default_action();
    screen.paint(360);
    button(&app, "Revoke all invitations")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(calls.borrow().len(),3);
    button(&app, "Confirm")?.invoke_accessible_default_action();
    assert_eq!(calls.borrow().as_slice(), ["copy", "share", "new", "rotate"]);
    app.set_contact_v2_issued("".into());
    app.set_contact_v2_invite(false);
    app.set_contact_v2_card_state("revoked".into());
    screen.paint(360);
    assert!(button(&app,"Share").is_err());
    assert!(button(&app,"Change code").is_err());
    assert_eq!(calls.borrow().len(),4);
    app.hide()?;
    Ok(())
}

#[test]
fn signed_card_ui_keeps_the_legacy_card_and_never_auto_sends() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::signed_card_ui_keeps_the_legacy_card_and_never_auto_sends");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    crate::live::wire_test_contact_cards(&app);
    let writes = Rc::new(Cell::new(0usize));
    let saved = writes.clone();
    app.on_contact_v2_accept(move |_,_,_,_| saved.set(saved.get().saturating_add(1)));
    let sent = writes.clone();
    app.on_contact_v2_mail(move |_,_,_,_,_,_| sent.set(sent.get().saturating_add(1)));
    app.set_sheet(23);
    app.set_contact_v2_tool(1);
    app.set_contact_v2_relays(crate::model(vec!["wss://relay.test".into()]));
    screen.paint(360);
    button(&app,"For publication")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(button(&app,"For older versions").is_err());
    element(&app, "ContactIssueV2::card-menu")?.invoke_accessible_default_action();
    screen.paint(360);
    button(&app,"For older versions")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(app.get_contact_v2_tool(),0);
    button(&app,"Copy the card")?;
    app.set_sheet(6);
    app.set_contact_v2_open(true);
    app.set_contact_v2_count(2);
    app.set_contact_v2_name("Ana".into());
    app.set_contact_v2_id("a".repeat(64).into());
    app.set_contact_v2_invite(true);
    app.set_contact_v2_upgrade(true);
    app.set_nostr_on(false);
    screen.paint(360);
    button(&app,"Details")?.invoke_accessible_default_action();
    screen.paint(360);
    button(&app,"Hide details")?;
    assert_eq!(writes.get(),0);
    Ok(())
}

#[test]
fn a_card_from_a_link_is_added_with_one_button() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_card_from_a_link_is_added_with_one_button");
    let screen = Screen::new()?;
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.set_nostr_on(true);
        let added = Rc::new(RefCell::new(Vec::new()));
        let log = added.clone();
        app.on_contact_v2_add(move |password, code, share| log.borrow_mut().push((password.to_string(), code.to_string(), share)));
        app.set_sheet(6);
        app.set_contact_v2_id("a".repeat(64).into());
        app.set_contact_v2_name("Ana".into());
        app.set_contact_v2_invite(true);
        app.set_contact_v2_open(true);
        screen.paint(width);
        // one press, no password; the own card goes back unless the owner says otherwise
        button(&app, "Add")?.invoke_accessible_default_action();
        assert_eq!(added.borrow_mut().pop(), Some((String::new(), String::new(), true)));
        button(&app, "Details")?.invoke_accessible_default_action();
        screen.paint(width);
        ElementHandle::find_by_accessible_label(&app, "Send my card back").next().checked()?.invoke_accessible_default_action();
        screen.paint(width);
        // the name is asked where no card says it yet
        app.set_contact_v2_ask_name(true);
        app.global::<crate::ui::ChatRequests>().on_valid_sender(|name| !name.trim().is_empty());
        app.global::<crate::ui::Settings>().set_card_name("".into());
        screen.paint(width);
        assert_eq!(button(&app, "Add")?.accessible_enabled(), Some(false));
        app.set_contact_v2_ask_name(false);
        screen.paint(width);
        assert_eq!(button(&app, "Add")?.accessible_enabled(), Some(true));
        // a card the wallet refuses is never added
        app.set_contact_v2_refused(true);
        screen.paint(width);
        assert_eq!(button(&app, "Add")?.accessible_enabled(), Some(false));
        app.set_contact_v2_refused(false);
        screen.paint(width);
        button(&app, "Add")?.invoke_accessible_default_action();
        assert_eq!(*added.borrow(), [(String::new(), String::new(), false)]);
        // a request: the same window, and it can be declined
        app.set_contact_v2_incoming(1);
        screen.paint(width);
        let declined = Rc::new(RefCell::new(Vec::new()));
        let log = declined.clone();
        app.on_contact_v2_mail(move |_, _, _, _, decline, _| log.borrow_mut().push(decline));
        button(&app, "Decline")?.invoke_accessible_default_action();
        button(&app, "Accept")?.invoke_accessible_default_action();
        assert_eq!(*declined.borrow(), [true, false]);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn contact_card_clipboard_prefills_before_the_owner_saves() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::contact_card_clipboard_prefills_before_the_owner_saves");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    crate::live::wire_test_contact_cards(&app);
    app.set_wallet_name("Wallet".into());
    let address = fly_safe_display::address_of_key(&[1; 32], false);
    app.set_address_full(address.as_str().into());
    let requests = app.global::<crate::ui::ChatRequests>();
    requests.set_ready(true);
    requests.set_mode("card".into());
    requests.set_epoch("0123456789abcdef0123456789abcdef".into());
    // The contact card is also available under «More».
    app.set_phone_tab(3);
    screen.paint(360);
    button(&app, "Show the card and its QR code")?.invoke_accessible_default_action();
    // the button asks first whom the contact is for; the card for everyone is one step further
    let meet = app.global::<crate::ui::Meet>();
    assert!(meet.get_open() && meet.get_view() == 0 && app.get_sheet() == 0);
    screen.paint(360);
    button(&app, "A card for everyone")?.invoke_accessible_default_action();
    assert!(!meet.get_open());
    assert_eq!(app.get_sheet(), 23);
    screen.paint(360);
    button(&app, "Copy the card")?.invoke_accessible_default_action();
    let own_link = screen.clipboard.borrow().clone();
    // The card is the app's own text, no website
    assert!(own_link.starts_with("grinsight:contact?v=1&"), "{own_link}");
    assert_eq!(crate::contact_card::paste(&own_link, false), Ok(crate::contact_card::Card {
        invite: None,
        name: Some("Wallet".into()),
        key: KEY.into(),
        address: Some(address.clone()),
    }));
    let opt_in = ElementHandle::find_by_accessible_label(&app, "Add an invitation to this card")
        .next().ok_or("card invitation option")?;
    let before = button(&app, "To a file")?.absolute_position();
    opt_in.invoke_accessible_default_action();
    screen.paint(360);
    assert!(requests.get_editing_limit());
    assert!(button(&app, "Shared limit").is_err());
    crate::set_language(&app, "ru");
    screen.paint(360);
    if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
        crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("card-scope-ru-mobile.bmp"))?;
    }
    crate::set_language(&app, "en");
    requests.invoke_dismiss();
    requests.set_card_code("abcdef0123456789abcdef0123456789".into());
    requests.set_card_id("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into());
    opt_in.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(button(&app, "To a file")?.absolute_position(), before);
    opt_in.invoke_accessible_default_action();
    opt_in.invoke_accessible_default_action();
    screen.paint(360);
    assert!(!requests.get_open() && requests.get_include_invite());
    let separate_copy = button(&app, "Copy the card")?;
    separate_copy.invoke_accessible_default_action();
    assert!(screen.clipboard.borrow().ends_with("&invite=abcdef0123456789abcdef0123456789"));
    requests.set_remaining(0);
    screen.paint(360);
    // A successful copy changes the accessible name to “Copied”.
    assert_eq!(separate_copy.accessible_enabled(), Some(false));
    assert_eq!(button(&app, "To a file")?.accessible_enabled(), Some(false));
    app.set_sheet(0);
    screen.paint(360);
    assert!(!requests.get_include_invite() && requests.get_card_code().is_empty());

    app.set_sheet(6);
    app.set_contact_edit_name("Existing draft".into());
    let saves = Rc::new(Cell::new(0u32));
    let save_count = saves.clone();
    app.on_contact_add(move |_, _, _| save_count.set(save_count.get().saturating_add(1)));
    screen.paint(360);
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    assert_eq!(app.get_contact_edit_name(), "Existing draft");
    assert!(!app.get_sheet_error().is_empty());
    assert!(!app.get_contact_card_filled());

    const OTHER: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    *screen.clipboard.borrow_mut() = crate::contact_card::web_link("Other", OTHER, &address, false).checked()?;
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    assert_eq!(app.get_contact_edit_name(), "Other");
    assert_eq!(app.get_contact_edit_npub(), OTHER);
    assert_eq!(app.get_contact_edit_address(), address.as_str());
    assert!(app.get_contact_card_filled());
    assert!(app.get_sheet_error().is_empty());
    assert!(!app.get_contact_checked());
    assert_eq!(saves.get(), 0);
    assert!(!requests.get_invited());
    let card = crate::contact_card::card_text("Other", OTHER, &address, false).checked()?;
    *screen.clipboard.borrow_mut() = format!("{card}&invite=0123456789abcdef0123456789abcdef");
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(requests.get_invited());
    button(&app, "Request a chat")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(requests.get_open() && requests.get_composing());
    assert_eq!(requests.get_card_key(), OTHER);
    assert_eq!(saves.get(), 0, "opening a request may not add a contact");
    assert_eq!(requests.invoke_shorten("語".repeat(201).into()).chars().count(), 200);
    requests.invoke_dismiss();
    screen.paint(360);
    assert!(!requests.get_open());
    assert_eq!(app.get_sheet(), 6);
    *screen.clipboard.borrow_mut() = "grinsight:contact?v=2&k=npub1bad".into();
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    assert_eq!(app.get_contact_edit_name(), "Other");
    assert_eq!(app.get_contact_edit_npub(), OTHER);
    assert_eq!(app.get_contact_edit_address(), address.as_str());
    assert!(!app.get_sheet_error().is_empty());
    button(&app, "Save contact")?.invoke_accessible_default_action();
    assert_eq!(saves.get(), 1);

    let long_name = "李".repeat(40);
    *screen.clipboard.borrow_mut() = crate::contact_card::web_link(&long_name, OTHER, &address, false).checked()?;
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    assert_eq!(app.get_contact_edit_name(), "李".repeat(21).as_str());
    assert!(app.get_contact_card_name_shortened());
    assert_eq!(saves.get(), 1);

    let saved_address = fly_safe_display::address_of_key(&[2; 32], false);
    crate::live::add_test_contact_for_card(OTHER, &saved_address).checked()?;
    *screen.clipboard.borrow_mut() = crate::contact_card::web_link("Other", OTHER, &saved_address, false).checked()?;
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(app.get_contact_card_duplicate(), "Already in contacts: Saved contact");
    assert!(button(&app, "Save contact").is_err());
    assert!(button(&app, "Update address").is_err());

    *screen.clipboard.borrow_mut() = crate::contact_card::web_link("Other", OTHER, &address, false).checked()?;
    button(&app, "Paste contact card")?.invoke_accessible_default_action();
    screen.paint(360);
    assert_eq!(app.get_contact_card_previous_address(), saved_address.as_str());
    assert_eq!(app.get_contact_edit_address(), address.as_str());
    button(&app, "Update address")?.invoke_accessible_default_action();
    assert_eq!(saves.get(), 1);
    screen.paint(360);
    button(&app, "Confirm address update")?.invoke_accessible_default_action();
    assert_eq!(saves.get(), 2);
    Ok(())
}

#[test]
fn qr_renders_only_the_outgoing_slatepack_and_is_absent_from_wallet_word_entry() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::qr_renders_only_the_outgoing_slatepack_and_is_absent_from_wallet_word_entry");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let observed = seen.clone();
    app.global::<Qr>().on_picture(move |text| {
        observed.borrow_mut().push(text.to_string());
        crate::live::qr_picture(&text)
    });
    app.set_page(4);
    app.set_out_text("outgoing-qr-fixture".into());
    app.set_out_wants_reply(true);
    app.set_sheet(2);
    screen.paint(1280);
    assert_eq!(ElementHandle::find_by_accessible_label(&app, "QR code")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button)).count(), 1);
    button(&app, "QR code")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(seen.borrow().iter().any(|text| text == "outgoing-qr-fixture"));
    assert!(seen.borrow().iter().all(|text| text == "outgoing-qr-fixture"));
    app.set_sheet(0);
    for page in [2, 3] {
        app.set_page(page);
        screen.paint(1280);
        assert!(button(&app, "QR code").is_err(), "wallet words page {page}");
    }
    let asked = app.global::<crate::ui::WordsFirst>();
    asked.set_due(true);
    asked.set_words(crate::model(vec!["probeword01".into(), "probeword02".into()]));
    asked.set_choice(crate::model(vec!["probeword01".into(), "probeword02".into()]));
    app.set_page(1);
    app.set_sheet(4);
    for step in [0, 1, 2] {
        asked.set_step(step);
        screen.paint(1280);
        assert!(button(&app, "QR code").is_err(), "the words at the first \"Receive\", step {step}");
    }
    assert!(seen.borrow().iter().all(|text| text == "outgoing-qr-fixture"));
    app.hide()?;
    Ok(())
}

/// Before the words are written down there is no address to show. The window
/// says that, with the way to the words, and does not call it ready.
#[test]
fn a_held_back_address_leads_to_the_words() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_held_back_address_leads_to_the_words");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    crate::fill_sample(&app);
    app.global::<crate::ui::Settings>().set_side_open(true);
    app.set_tor_on(true);
    app.set_addr_good(true);
    app.set_addr_tone(1);
    let check = app.global::<crate::ui::ConnectionCheck>();
    check.set_managed(true);
    check.set_uses_tor(true);
    let words = app.global::<crate::ui::WordsFirst>();
    const FIRST: &str = "First write down your words";
    screen.paint(1280);
    assert!(crate::package01_tests::turn_card(&app));
    screen.paint(1280);
    let address = || element(&app, "AddressLine::address-list").is_ok() || element(&app, "AddressLine::address-preview").is_ok();
    assert!(address());
    assert!(ElementHandle::find_by_accessible_label(&app, FIRST).next().is_none());
    words.set_due(true);
    screen.paint(1280);
    assert!(!address());
    assert!(ElementHandle::find_by_accessible_label(&app, FIRST).next().is_some());
    button(&app, "Write down")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(app.get_sheet(), 4);
    assert!(!words.get_asked());
    app.hide()?;
    Ok(())
}

#[test]
fn the_phone_wallet_shares_both_public_details_from_the_balance() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::the_phone_wallet_shares_both_public_details_from_the_balance");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    crate::set_language(&app, "ru");
    app.global::<crate::ui::Settings>().set_detailed(true);
    crate::fill_sample(&app);
    // no decision stands above the card here: the page is short
    app.set_waiting(crate::model(Vec::new()));
    app.set_phrase(KEY.into());
    app.set_identity_made(true);
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    // The shortcut sits under the amount, so the details open one row lower
    screen.window.set_size(PhysicalSize::new(360, 700));
    screen.paint(360);
    assert_eq!(app.get_phone_tab(), 0);
    let shortcut = element(&app, "PhoneBalance::my-details")?;
    assert_eq!(shortcut.accessible_label().as_deref(), Some("Моя визитка"));
    let position = shortcut.absolute_position();
    let size = shortcut.size();
    assert!(position.x >= 0. && position.x + size.width <= 360.);
    assert!(position.y >= 0. && position.y + size.height <= 700.);
    let shots = std::env::var_os("GRINSIGHT_TEST_PHONE_DETAILS_SHOTS").map(std::path::PathBuf::from);
    if let Some(dir) = &shots { crate::snapshot::draw(&screen.window, &dir.join("wallet.bmp"))?; }
    crate::package01_tests::let_it_settle();
    shortcut.mock_single_click(PointerEventButton::Left);
    screen.paint(360);

    element(&app, "AddressLine::address-list")?;
    element(&app, "RequisitesCard::message-key")?;
    if let Some(dir) = &shots { crate::snapshot::draw(&screen.window, &dir.join("details.bmp"))?; }
    let qr_inputs = Rc::new(RefCell::new(Vec::new()));
    let observed = qr_inputs.clone();
    app.global::<Qr>().on_picture(move |value| {
        observed.borrow_mut().push(value.to_string());
        crate::live::qr_picture(&value)
    });
    for (copy, qr, hide, expected) in [
        ("Скопировать адрес", "QR-код", "Скрыть QR-код", ADDRESS),
        ("Скопировать ключ", "QR-код ключа Nostr", "Скрыть QR-код ключа Nostr", KEY),
    ] {
        button(&app, copy)?.invoke_accessible_default_action();
        assert_eq!(screen.clipboard.borrow().as_str(), expected);
        qr_inputs.borrow_mut().clear();
        button(&app, qr)?.invoke_accessible_default_action();
        screen.paint(360);
        assert!(qr_inputs.borrow().iter().any(|value| value == expected), "{qr} must encode the complete public identifier");
        button(&app, hide)?.invoke_accessible_default_action();
        screen.paint(360);
    }

    app.set_identity_made(false);
    app.set_phrase("".into());
    screen.paint(360);
    assert!(button(&app, "QR-код ключа Nostr").is_err());
    assert!(button(&app, "Создать ключ для сообщений").is_ok());
    qr_inputs.borrow_mut().clear();
    button(&app, "QR-код")?.invoke_accessible_default_action();
    screen.paint(360);
    assert!(qr_inputs.borrow().iter().any(|value| value == ADDRESS));
    shortcut.mock_single_click(PointerEventButton::Left);
    screen.paint(360);
    assert!(button(&app, "QR-код в файл").is_err());
    assert!(button(&app, "Создать ключ для сообщений").is_err());
    assert_eq!(app.get_phone_tab(), 0);
    Ok(())
}

#[test]
fn collapsed_details_keep_copy_qr_delivery_and_the_known_auto_switch() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::collapsed_details_keep_copy_qr_delivery_and_the_known_auto_switch");
    let screen = Screen::new()?;
    let directory = tempfile::tempdir()?;
    for (width, lang, address, key, qr, hide_qr, key_qr, qr_file, create_key) in [
        (1280, "en", "Copy the address", "Copy the key", "QR code", "Hide the QR code", "QR code for the message key", "QR code to a file", "Create a message key"),
        (360, "ru", "Скопировать адрес", "Скопировать ключ", "QR-код", "Скрыть QR-код", "QR-код ключа Nostr", "QR-код в файл", "Создать ключ для сообщений"),
    ] {
        let path = directory.path().join(format!("{lang}-ui.txt"));
        std::fs::write(&path, format!("lang={lang}\nrequisites=expanded\n"))?;
        let app = screen.open(width)?;
        crate::wire_settings(&app, Some(path.clone()));
        app.global::<crate::ui::Settings>().set_detailed(true);
        // the «Лента» build turns the stream on with the settings; this is about the cards
        if width == 360 {
            app.set_phone_tab(3);
        } else {
            screen.paint(width);
            assert!(crate::package01_tests::turn_card(&app));
        }
        screen.paint(width);
        assert!(!app.global::<Settings>().get_requisites_collapsed());
        assert!(!app.global::<Settings>().get_problems_collapsed());
        element(&app, "AddressLine::address-list")?;
        element(&app, "RequisitesCard::message-key")?;

        if width == 360 {
            element(&app, "RequisitesCard::requisites-heading")?.invoke_accessible_default_action();
        } else {
            assert!(crate::package01_tests::turn_card(&app));
            screen.paint(width);
            assert!(element(&app, "Dashboard::flow-requisites").is_err());
            assert!(crate::package01_tests::turn_card(&app));
        }
        problems_button(&app)?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_sheet(), 19);
        element(&app, "ProblemsCard::problems-heading")?.invoke_accessible_default_action();
        element(&app, "SheetHeader::dismiss")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.global::<Settings>().get_requisites_collapsed(), width == 360);
        assert!(app.global::<Settings>().get_problems_collapsed());
        if width == 360 {
            assert!(element(&app, "AddressLine::address-list").is_err());
            assert!(element(&app, "RequisitesCard::message-key").is_err());
            requisites_preview_is_readable(&app, width)?;
        }
        let minimum = if width == 360 { 44. } else { 32. };
        let copy_address = button(&app, address)?;
        assert!(copy_address.size().width >= minimum);
        copy_address.invoke_accessible_default_action();
        assert_eq!(screen.clipboard.borrow().as_str(), ADDRESS);
        let copy_key = button(&app, key)?;
        assert!(copy_key.size().width >= minimum);
        copy_key.invoke_accessible_default_action();
        assert_eq!(screen.clipboard.borrow().as_str(), KEY);

        let saved_qr = Rc::new(RefCell::new(String::new()));
        let observed = saved_qr.clone();
        app.global::<Files>().on_export(move |kind, value| {
            assert_eq!(kind, "qr");
            *observed.borrow_mut() = value.to_string();
        });
        button(&app, qr)?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(button(&app, qr).is_err(), "the button now offers to hide the QR code");
        button(&app, qr_file)?.invoke_accessible_default_action();
        assert_eq!(saved_qr.borrow().as_str(), ADDRESS);
        button(&app, hide_qr)?.invoke_accessible_default_action();
        button(&app, key_qr)?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(button(&app, key_qr).is_err(), "the message key has its own QR view");
        button(&app, qr_file)?.invoke_accessible_default_action();
        assert_eq!(saved_qr.borrow().as_str(), KEY);
        assert_eq!(app.global::<Settings>().get_requisites_collapsed(), width == 360);

        app.set_identity_made(false);
        screen.paint(width);
        assert!(button(&app, qr_file).is_err(), "a wallet without its public key has no key QR");
        let made = Rc::new(Cell::new(false));
        let observed = made.clone();
        app.on_make_identity(move || observed.set(true));
        button(&app, create_key)?.invoke_accessible_default_action();
        assert!(made.get());

        // Прибор keeps delivery immediately below Send and Receive on both layouts.
        if width == 360 {
            app.set_phone_tab(0);
            screen.paint(width);
        }
        // "always by hand" lives in Settings, Payments
        app.global::<Settings>().set_by_hand(true);
        let _ = app.global::<Settings>().invoke_save();
        assert!(app.global::<Settings>().get_by_hand());
        assert!(!app.get_contact_delivery());
        if width == 360 {
            app.set_phone_tab(3);
            screen.paint(width);
        }
        let auto = if lang == "ru" { "Автоприём" } else { "Auto-receive" };
        let auto_selection = || {
            ElementHandle::find_by_accessible_label(&app, auto)
                .find(|item| item.accessible_role() == Some(AccessibleRole::Checkbox))
        };
        let turned_on = Rc::new(Cell::new(false));
        let observed = turned_on.clone();
        app.on_set_auto(move |on| observed.set(on));
        auto_selection().checked()?.invoke_accessible_default_action();
        assert!(turned_on.get());
        app.set_auto_known(false);
        screen.paint(width);
        assert!(auto_selection().is_none(), "unknown auto-receive must have no switch");
        app.hide()?;
        drop(app);

        let reopened = screen.open(width)?;
        crate::wire_settings(&reopened, Some(path));
        if width == 360 {
            reopened.set_phone_tab(3);
        }
        assert_eq!(reopened.global::<Settings>().get_requisites_collapsed(), width == 360);
        assert!(reopened.global::<Settings>().get_problems_collapsed());
        assert!(reopened.global::<Settings>().get_by_hand(), "manual route must survive a restart");
        screen.paint(width);
        if width == 360 { requisites_preview_is_readable(&reopened, width)?; }
        else { assert!(element(&reopened, "Dashboard::flow-requisites").is_err()); }
        if width == 360 {
            reopened.set_phone_tab(0);
            screen.paint(width);
        }
        reopened.global::<Settings>().set_by_hand(false);
        assert!(!reopened.global::<Settings>().get_by_hand());
        assert!(reopened.get_contact_delivery());
        reopened.hide()?;
    }
    Ok(())
}

#[test]
fn a_choice_advice_and_a_new_block_are_not_problems_and_a_real_one_is_named() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_choice_advice_and_a_new_block_are_not_problems_and_a_real_one_is_named");
    let screen = Screen::new()?;
    for width in [1280, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Settings>().set_detailed(true);
        let trouble = |kind| Trouble { kind, detail: String::new() };
        let shown = |text: &str| ElementHandle::find_by_accessible_label(&app, text).next().is_some();
        app.set_verified_good(true);
        app.set_verified_calm(true);
        // a short password and shared files are advice, silent relays are not a fault
        app.set_short_password(true);
        app.set_storage_shared(true);
        let mut journal = Journal::default();
        journal.note(10, &[trouble(Kind::RelaysPartly), trouble(Kind::DeliveryDown)]);
        crate::show_problems(&app, &journal);
        screen.paint(width);
        assert_eq!(app.get_active_problems(), 0);
        assert!(shown("Everything works"), "{width}");
        // a block is being added: the word stays
        app.set_verified_good(false);
        app.set_verified_chip("NEW BLOCK".into());
        screen.paint(width);
        assert!(shown("Everything works") && !shown("NEW BLOCK"), "{width}");
        // the advice is still there for the owner who opens the window
        app.set_sheet(19);
        screen.paint(width);
        assert!(button(&app, "Change the password").is_ok() && button(&app, "Check files").is_ok(), "{width}");
        app.set_sheet(0);
        // the owner's choice to stay offline is named, not counted, and pressing it offers the way back
        journal.note(15, &[trouble(Kind::OfflineConnection)]);
        crate::show_problems(&app, &journal);
        screen.paint(width);
        assert_eq!(app.get_active_problems(), 0);
        button(&app, sync::words(Kind::OfflineConnection).0)?.invoke_accessible_default_action();
        screen.paint(width);
        if width == 1280 {
            assert_eq!(app.get_sheet(), 19);
            assert!(button(&app, "Check again").is_ok());
        }
        app.set_sheet(0);
        app.set_phone_status(false);
        // a real problem is named in the header, and pressing it opens the explanation
        journal.note(20, &[trouble(Kind::NoPeers), trouble(Kind::RelaysPartly)]);
        crate::show_problems(&app, &journal);
        screen.paint(width);
        assert_eq!(app.get_active_problems(), 1);
        button(&app, sync::words(Kind::NoPeers).0)?.invoke_accessible_default_action();
        screen.paint(width);
        if width == 1280 { assert_eq!(app.get_sheet(), 19); } else { assert!(app.get_phone_status()); }
        app.hide()?;
    }
    Ok(())
}

#[test]
fn collapsed_problems_keep_an_older_open_problem_and_its_restart_action() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::collapsed_problems_keep_an_older_open_problem_and_its_restart_action");
    let screen = Screen::new()?;
    let width = 1280;
    let app = screen.open(width)?;
    crate::set_language(&app, "en");
    let trouble = |kind, detail: &str| Trouble { kind, detail: detail.into() };
    let still_open = trouble(Kind::ChainHeld, "chain is held");
    let ended = |detail| trouble(Kind::DeliveryDown, detail);
    let mut journal = Journal::default();
    journal.note(10, std::slice::from_ref(&still_open));
    for (at, detail) in [(20, "first"), (30, "second"), (40, "third")] {
        journal.note(at, &[still_open.clone(), ended(detail)]);
    }
    journal.note(50, std::slice::from_ref(&still_open));
    crate::show_problems(&app, &journal);
    screen.paint(width);
    assert!(!app.global::<Settings>().get_problems_collapsed());
    assert_eq!(app.get_problems_more(), "and 1 earlier");
    assert_eq!(app.get_active_problems(), 1);
    assert!(element(&app, "ProblemsCard::problems-heading").is_err());
    problems_button(&app)?.invoke_accessible_default_action();
    screen.paint(width);
    assert_eq!(app.get_sheet(), 19);
    assert!(button(&app, "Restart the wallet").is_err());

    element(&app, "ProblemsCard::problems-heading")?.invoke_accessible_default_action();
    screen.paint(width);
    let current = sync::words(Kind::ChainHeld).0;
    let old = sync::words(Kind::DeliveryDown).0;
    assert!(ElementHandle::find_by_accessible_label(&app, current).next().is_some());
    assert!(ElementHandle::find_by_accessible_label(&app, old).next().is_none());
    assert_eq!(app.get_problems_collapsed_more(), "and 3 more");
    let restarted = Rc::new(Cell::new(false));
    let observed = restarted.clone();
    app.on_restart_wallet(move || observed.set(true));
    button(&app, "Restart the wallet")?.invoke_accessible_default_action();
    assert!(restarted.get());
    assert_eq!(app.get_sheet(), 0);

    journal.note(60, &[]);
    crate::show_problems(&app, &journal);
    screen.paint(width);
    assert_eq!(app.get_active_problems(), 0);
    problems_button(&app)?.invoke_accessible_default_action();
    screen.paint(width);
    assert!(ElementHandle::find_by_accessible_label(&app, current).next().is_none());
    assert!(ElementHandle::find_by_accessible_label(&app, old).next().is_some());
    assert!(button(&app, "Restart the wallet").is_err());
    crate::show_problems(&app, &Journal::default());
    screen.paint(width);
    assert!(ElementHandle::find_by_accessible_label(&app, "Nothing went wrong since the wallet was opened.").next().is_some());
    assert!(app.get_problems_collapsed_more().is_empty());
    Ok(())
}

#[test]
fn report_groups_errors_and_copies_only_the_visible_summary() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::report_groups_errors_and_copies_only_the_visible_summary");
    let screen = Screen::new()?;
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        screen.paint(width);
        problems_button(&app)?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Error report")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(button(&app, "Copy report").is_err());
        assert!(ElementHandle::find_by_accessible_label(&app, "No errors to report.").next().is_some());

        let mut journal = Journal::default();
        let failure = Trouble { kind: Kind::DeliveryDown, detail: "private path / contact / relay reply".into() };
        for at in [10, 20] {
            journal.note(at, std::slice::from_ref(&failure));
        }
        journal.note(30, &[]);
        journal.note(40, std::slice::from_ref(&failure));
        journal.note(50, &[]);
        let current = Trouble { kind: Kind::ChainHeld, detail: "private second failure".into() };
        journal.note(60, &[current]);
        crate::show_problems(&app, &journal);
        screen.paint(width);
        let text = app.get_problem_report_text();
        let (old_title, old_help) = sync::words(Kind::DeliveryDown);
        assert_eq!(text.matches(old_title).count(), 1);
        assert!(text.contains("2 occurrences") && text.contains("Cleared 01.01.1970 00:00:50 UTC"));
        assert!(text.contains("Close the other wallet window"));
        assert!(!text.contains(old_help) && !text.contains("private") && !text.contains("\n\n"));
        button(&app, "Copy report")?.invoke_accessible_default_action();
        assert_eq!(screen.clipboard.borrow().as_str(), text.as_str());
        button(&app, "Back")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(button(&app, "Error report").is_ok());
        crate::show_problems(&app, &Journal::default());
        assert!(app.get_problem_report_text().is_empty());
        app.hide()?;
    }
    Ok(())
}

#[test]
fn details_delivery_and_help_fit_with_the_seven_languages() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::details_delivery_and_help_fit_with_the_seven_languages");
    let screen = Screen::new()?;
    for width in [900, 360] {
        for lang in ["en", "ru", "de", "fr", "ja", "ko", "zh", "tr", "es"] {
            let app = screen.open(width)?;
            crate::set_language(&app, lang);
            app.global::<crate::ui::Settings>().set_detailed(true);
            app.global::<Glaux>().set_available(true);
            app.set_active_problems(12);
            screen.paint(width);
            let problems = problems_button(&app)?;
            screen.paint(width);
            let x = problems.absolute_position().x;
            assert!(x >= 0. && x + problems.size().width <= f32::from(width));
            assert!(problems.accessible_label().is_some_and(|label| label.ends_with("12")));
            // No Tor / By hand choice beside GlauxMail any more
            assert!(element(&app, "RequisitesCard::network-delivery").is_err());
            app.set_phone_tab(0);
            screen.paint(width);
            if width < 760 { element(&app, "PhoneBalance::my-details")?.invoke_accessible_default_action(); } else { assert!(crate::package01_tests::turn_card(&app)); }
            screen.paint(width);
            let glaux = button(&app, "GlauxMail")?;
            let minimum = if width == 360 { 44. } else { 36. };
            for control in [&glaux] {
                let x = control.absolute_position().x;
                assert!(x >= 0. && x + control.size().width <= f32::from(width), "{lang}: delivery button escapes a {width}px window");
                assert!(control.size().height >= minimum, "{lang}: delivery button is smaller than {minimum}px");
            }
            assert_eq!(glaux.accessible_role(), Some(AccessibleRole::Button));
            app.set_phone_tab(3);
            screen.paint(width);
            element(&app, "RequisitesCard::requisites-help")?.invoke_accessible_default_action();
            screen.paint(width);
            let help = app.global::<Help>();
            assert!(help.get_open());
            // 0.4.9 added the card button and the arrow button to the help
            assert_eq!(help.get_text().split("\n\n").count(), 9);
            let card = element(&app, "App::help-card")?;
            let words = element(&app, "App::help-words")?;
            assert!(words.size().width <= card.size().width + 1. && card.size().width <= f32::from(width));
            app.hide()?;
        }
    }
    Ok(())
}

/// The longest title of the help, as each language has it.
fn tr_topic(lang: &str) -> &'static str {
    match lang {
        "ru" => "Чат работает, но платежи контактам недоступны",
        "de" => "Der Chat funktioniert, Zahlungen an Kontakte sind aber nicht verfügbar",
        "es" => "El chat funciona, pero los pagos a contactos no están disponibles",
        "fr" => "La messagerie fonctionne, mais les paiements aux contacts sont indisponibles",
        "tr" => "Sohbet çalışıyor, ancak kişilere ödeme yapılamıyor",
        _ => "Chat works, but contact payments are unavailable",
    }
}

#[test]
fn help_opens_the_visual_guide_in_each_wallet_language() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::help_opens_the_visual_guide_in_each_wallet_language");
    use slint::Model;
    let screen = Screen::new()?;
    for width in [1280, 360] {
        let app = screen.open(width)?;
        for lang in ["en", "ru", "de", "fr", "ja", "ko", "zh", "tr", "es"] {
            crate::set_language(&app, lang);
            screen.paint(width);
            let id = if width == 360 { "PhoneMore::help-row" } else { "Dashboard::more-help" };
            if width != 360 {
                element(&app, "FlowRail::rail-more")?.invoke_accessible_default_action();
                screen.paint(width);
            }
            if width == 360 {
                app.set_phone_tab(3);
                screen.paint(width);
            }
            element(&app, id)?.invoke_accessible_default_action();
            screen.paint(width);
            let guide = app.global::<crate::ui::WalletGuideData>();
            assert!(guide.get_open());
            assert!(!app.global::<Help>().get_open());
            guide.set_chosen(0);
            // a title of two lines has room for both, a short one keeps the usual row
            if lang != "ja" && lang != "ko" && lang != "zh" {
                let long = button(&app, tr_topic(lang))?.size().height;
                assert!(long >= 46., "{lang} {width}: {long}");
            }
            // the first question: on a phone the list comes first, the answer after a press
            let first = guide.get_topics().row_data(0).checked()?;
            assert!(!first.title.is_empty() && !first.answer.is_empty(), "the topics speak {lang}");
            if width == 360 {
                button(&app, first.title.as_str())?.invoke_accessible_default_action();
                screen.paint(width);
            }
            let answer = element(&app, "TopicAnswer::guide-answer")?;
            assert_eq!(answer.accessible_label().map(|s| s.to_string()), Some(first.answer.to_string()));
            let position = answer.absolute_position();
            assert!(position.x >= 0. && position.x + answer.size().width <= f32::from(width));
            // its button takes the owner to the place it speaks of
            element(&app, "TopicAnswer::guide-show")?.invoke_accessible_default_action();
            screen.paint(width);
            assert!(!guide.get_open());
            assert_eq!(app.get_sheet(), first.go);
            app.set_sheet(0);
            screen.paint(width);
        }
        app.hide()?;
    }
    Ok(())
}

#[test]
fn conversation_compares_in_place_and_reports_the_phrase_result() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::conversation_compares_in_place_and_reports_the_phrase_result");
    let screen = Screen::new()?;
    for (width, page) in [(1280, 4), (360, 4)] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.set_page(page);
        app.set_chat_name("Boris".into());
        app.set_chat_index(1);
        let show_phase = |phrase, checked, peer_check_hint| {
            app.set_contacts(crate::model(vec![
                crate::ui::Contact { name: "Ana".into(), ..Default::default() },
                crate::ui::Contact {
                    name: "Boris".into(),
                    checked,
                    phrase,
                    peer_check_hint,
                    ..Default::default()
                },
            ]));
            screen.paint(width);
        };
        let compared = Rc::new(RefCell::new(Vec::new()));
        let report = compared.clone();
        app.on_contact_compare(move |index| report.borrow_mut().push(index));
        let edited = Rc::new(Cell::new(false));
        let report = edited.clone();
        let weak = app.as_weak();
        app.on_contact_edit(move |_| {
            report.set(true);
            if let Some(app) = weak.upgrade() { app.set_sheet(6); }
        });
        let code_opened = Rc::new(Cell::new(false));
        let report = code_opened.clone();
        app.on_contact_code_ask(move || report.set(true));
        let dismissed = Rc::new(Cell::new(-2));
        let report = dismissed.clone();
        app.on_dismiss_peer_check_hint(move |index| report.set(index));
        let owner_checked = Rc::new(Cell::new(false));
        let report = owner_checked.clone();
        app.on_contact_check(move |_| report.set(true));

        show_phase(0, true, false);
        button(&app, "Contact verified")?.invoke_accessible_default_action();
        assert_eq!(&*compared.borrow(), &[1]);
        assert_eq!(app.get_sheet(), 0);
        assert_eq!(app.get_page(), page);
        assert!(!edited.get());

        show_phase(1, false, false);
        let waiting = button(&app, "Checking the phrase…")?;
        assert_eq!(waiting.accessible_enabled(), Some(false));
        waiting.invoke_accessible_default_action();
        assert_eq!(&*compared.borrow(), &[1]);

        show_phase(2, false, false);
        // The shield tells that the details matched. The wallets have done it
        // themselves: the owner is asked nothing, and may still compare by hand
        let status = "Compare the check code";
        assert!(!ElementHandle::find_by_accessible_label(&app, "✓ Contact verified").any(|_| true));
        button(&app, status)?.invoke_accessible_default_action();
        assert_eq!(&*compared.borrow(), &[1, 1]);
        assert!(button(&app, "Confirm…").is_err() && button(&app, "Later").is_err());
        assert!(!edited.get());

        show_phase(3, false, false);
        button(&app, "check code does not match — check the address")?;
        assert!(button(&app, status).is_err());

        show_phase(6, false, false);
        let details = "Both wallets need a Nostr key and a Grin address. Save the contact’s two details before checking.";
        let hint = ElementHandle::find_by_accessible_label(&app, details)
            .find(|element| element.accessible_role() == Some(AccessibleRole::Text))
            .ok_or_else(|| TestFailure::new("the comparison requirements are visible"))?;
        let x = hint.absolute_position().x;
        assert!(x >= 0. && x + hint.size().width <= f32::from(width));

        show_phase(2, false, true);
        button(&app, "Close")?.invoke_accessible_default_action();
        assert_eq!(dismissed.get(), 1);
        button(&app, "Compare")?.invoke_accessible_default_action();
        assert!(edited.get() && code_opened.get());
        assert!(!owner_checked.get());
        assert_eq!(app.get_sheet(), 6);

        app.set_page(1);
        app.set_sheet(1);
        app.set_send_to(1);
        show_phase(3, false, false);
        let warning = element(&app, "SendSheet::check-code-warning")?;
        assert_eq!(warning.accessible_label().as_deref(), Some("The check code with this contact does not match. Check their Grin address before paying."));
        app.hide()?;
    }
    Ok(())
}

#[test]
fn the_newest_message_is_in_view_after_each_new_line() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::the_newest_message_is_in_view_after_each_new_line");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    app.set_page(4);
    app.set_chat_name("Харли".into());
    app.set_chat_can_write(true);
    let message = |i: usize| crate::ui::ChatLine {
        mine: i % 2 == 0, text: format!("message {i}").into(), when: "now".into(), state: "".into(), warn: false, kind: 0, link: Default::default(), mark: 0,
    };
    let mut lines: Vec<_> = (0..14).map(message).collect();
    app.set_chat_lines(crate::model(lines.clone()));
    screen.paint(1280);
    screen.paint(1280);
    // a new line arrives three times; each time the newest is fully visible
    for i in 14..17 {
        lines.push(message(i));
        app.set_chat_lines(crate::model(lines.clone()));
        screen.paint(1280);
        screen.paint(1280);
        let flick = element(&app, "ChatBox::flick")?;
        let newest = ElementHandle::find_by_element_id(&app, "ChatBox::message-bubble").last()
            .ok_or_else(|| TestFailure::new("missing newest bubble"))?;
        let bottom = flick.absolute_position().y + flick.size().height;
        let newest_bottom = newest.absolute_position().y + newest.size().height;
        assert!(newest_bottom <= bottom + 1. && newest_bottom >= bottom - 60.,
            "message {i}: its bottom {newest_bottom} is not at the end of the view {bottom}");
    }
    app.hide()?;
    Ok(())
}

#[test]
fn reading_older_messages_keeps_the_new_arrival_unread_until_scrolling_back() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::reading_older_messages_keeps_the_new_arrival_unread_until_scrolling_back");
    let screen = Screen::new()?;
    let width = 800;
    let app = screen.open(width)?;
    app.set_page(1);
    assert!(app.get_chat_pane_visible());
    let activity = app.global::<crate::ui::Activity>();
    activity.set_open(4);
    assert!(!app.get_chat_pane_visible());
    activity.set_open(-1);
    let connection = app.global::<crate::ui::ConnectionCheck>();
    app.global::<crate::ui::Settings>().set_detailed(true);
    connection.set_center_open(true);
    assert!(!app.get_chat_pane_visible());
    connection.set_center_open(false);
    assert!(app.get_chat_pane_visible());
    app.set_page(4);
    app.global::<crate::ui::Wallets>().set_renaming(true);
    assert!(!app.get_chat_pane_visible());
    app.global::<crate::ui::Wallets>().set_renaming(false);
    app.set_chat_name("Alice".into());
    app.set_chat_key("alice".into());
    let viewport = app.global::<crate::ui::ChatRead>();
    viewport.set_key("alice".into());
    let observed = Rc::new(Cell::new(0));
    let got = observed.clone();
    let weak = app.as_weak();
    viewport.on_displayed(move |key, watermark| {
        assert_eq!(key.as_str(), "alice");
        assert_eq!(watermark.as_str(), "1");
        got.set(got.get() + 1);
        if let Some(app) = weak.upgrade() { app.global::<crate::ui::ChatRead>().set_watermark("".into()); }
    });
    let message = |i| crate::ui::ChatLine {
        mine: false, text: format!("incoming {i}").into(), when: "now".into(), ..Default::default()
    };
    let mut lines: Vec<_> = (0..80).map(message).collect();
    app.set_chat_lines(crate::model(lines.clone()));
    screen.paint(width);
    screen.paint(width);
    std::thread::sleep(std::time::Duration::from_millis(650));
    screen.paint(width);
    assert!(app.get_chat_pane_visible(), "the full conversation is open without an overlay");
    let flick = element(&app, "ChatBox::flick")?;
    let list = element(&app, "ChatBox::list")?;
    let scroll = |delta_y| {
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(flick.absolute_position().x + 40., flick.absolute_position().y + 40.),
            delta_x: 0., delta_y,
        });
        screen.paint(width);
    };
    // The Slint element search skips clipped delegates: its last match is
    // only the last visible bubble. The full list exists across scrolling.
    let content_end = || list.absolute_position().y + list.size().height;
    let edge = flick.absolute_position().y + flick.size().height;
    let wait_for_tail = |in_view: bool| -> TestResult {
        // A real wheel event begins a physics animation. Pump frames until
        // the bubble crosses the clipping edge, with a bounded failure.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            screen.paint(width);
            let bottom = content_end();
            if (in_view && bottom <= edge + 1.) || (!in_view && bottom > edge + 50.) { return Ok(()); }
            if std::time::Instant::now() >= deadline {
                return Err(TestFailure::new(format_args!("scroll did not move the last bubble into the expected position: bottom {bottom}, edge {edge}, expected visible {in_view}")));
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    };
    scroll(4000.);
    wait_for_tail(false)?;
    lines.push(message(80));
    app.set_chat_lines(crate::model(lines));
    viewport.set_watermark("1".into());
    screen.paint(width);
    std::thread::sleep(std::time::Duration::from_millis(130));
    screen.paint(width);
    assert!(content_end() > edge + 50.);
    assert_eq!(observed.get(), 0, "the incoming row is still below the viewport");
    scroll(-20000.);
    wait_for_tail(true)?;
    assert!(ElementHandle::find_by_accessible_label(&app, "incoming 80").next().is_some(),
        "the newly arrived message is now on screen");
    std::thread::sleep(std::time::Duration::from_millis(130));
    screen.paint(width);
    assert_eq!(observed.get(), 1, "returning to the latest bubble acknowledges the same snapshot");
    app.hide()?;
    Ok(())
}

#[test]
fn a_long_word_does_not_move_chat_or_history_off_screen() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_long_word_does_not_move_chat_or_history_off_screen");
    let screen = Screen::new()?;
    let long = "2".repeat(300);
    for width in [360, 390, 430, 1280] {
        let app = screen.open(width)?;
        app.global::<Device>().set_phone(width < 500);
        app.set_page(4);
        app.set_chat_name(long.clone().into());
        app.set_chat_can_write(true);
        let message = |text: &str| crate::ui::ChatLine {
            mine: true, text: text.into(), when: "now".into(), state: "".into(), warn: false, kind: 0, link: Default::default(), mark: 0,
        };
        app.set_chat_lines(crate::model(vec![message(&long), message("Still here")]));
        screen.paint(width);
        let flick = element(&app, "ChatBox::flick")?;
        let list = element(&app, "ChatBox::list")?;
        assert_eq!(flick.size().width, list.size().width, "{width}px");
        let bubbles: Vec<_> = ElementHandle::find_by_element_id(&app, "ChatBox::message-bubble").collect();
        assert_eq!(bubbles.len(), 2);
        let newest = bubbles.last().ok_or_else(|| TestFailure::new("missing newest bubble"))?;
        let left = flick.absolute_position().x;
        let top = flick.absolute_position().y;
        assert!(newest.absolute_position().x >= left);
        assert!(newest.absolute_position().x + newest.size().width <= left + flick.size().width + 1.);
        assert!(newest.absolute_position().y >= top);
        assert!(newest.absolute_position().y + newest.size().height <= top + flick.size().height + 1.);

        app.set_all_ops(crate::model(vec![crate::ui::OpLine {
            who: long.clone().into(), sub: long.clone().into(), amount: "+1.00".into(),
            tone: 1, show: false, cancel: false, cancelled: false, block: "1".into(), incoming: true, contact: long.clone().into(),
            ..Default::default()
        }]));
        app.set_sheet(21);
        screen.paint(width);
        let ops = element(&app, "OpsPage::ops-scroll")?;
        let rows = element(&app, "OpsPage::col")?;
        assert_eq!(ops.size().width, rows.size().width, "operation history at {width}px");
        app.hide()?;
    }
    Ok(())
}

#[test]
fn chat_draft_waits_for_success_in_the_same_conversation() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::chat_draft_waits_for_success_in_the_same_conversation");
    let screen = Screen::new()?;
    let width = 360;
    let app = screen.open(width)?;
    crate::set_language(&app, "en");
    app.set_page(4);
    app.set_chat_name("Alex".into());
    app.set_chat_key("first-test-contact".into());
    app.set_chat_can_write(true);
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let received = seen.clone();
    let weak = app.as_weak();
    app.on_chat_send(move |text| {
        received.borrow_mut().push(text.to_string());
        if let Some(app) = weak.upgrade() {
            app.set_chat_busy(true);
        }
    });
    let paint = || {
        slint::platform::update_timers_and_animations();
        screen.paint(width);
    };
    let type_text = |letters: &str| -> TestResult {
        paint();
        let field = ElementHandle::find_by_accessible_label(&app, "Message")
            .find(|field| field.accessible_role() == Some(AccessibleRole::TextInput))
            .ok_or_else(|| TestFailure::new("expected the chat message field"))?;
        field.mock_single_click(PointerEventButton::Left);
        // The repeated mock click can select the whole word. Put the caret
        // at the end so this test exercises an append to the pending draft.
        app.window().dispatch_event(WindowEvent::KeyPressed { text: Key::End.into() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text: Key::End.into() });
        for letter in letters.chars() {
            let text = slint::SharedString::from(letter.to_string());
            app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window().dispatch_event(WindowEvent::KeyReleased { text });
        }
        Ok(())
    };

    type_text("draft")?;
    button(&app, "Send")?.invoke_accessible_default_action();
    app.set_chat_error("Test connection error".into());
    app.set_chat_busy(false);
    paint();
    button(&app, "Send")?.invoke_accessible_default_action();
    assert_eq!(&*seen.borrow(), &["draft", "draft"]);

    type_text("x")?;
    app.set_chat_sent(true);
    app.set_chat_busy(false);
    paint();
    button(&app, "Send")?.invoke_accessible_default_action();
    assert_eq!(&*seen.borrow(), &["draft", "draft", "draftx"]);

    app.set_chat_sent(false);
    app.set_chat_busy(false);
    paint();
    button(&app, "Send")?.invoke_accessible_default_action();
    assert_eq!(seen.borrow().len(), 3, "the accepted draft is cleared");

    type_text("old")?;
    button(&app, "Send")?.invoke_accessible_default_action();
    app.set_chat_key("second-test-contact".into());
    type_text("new")?;
    app.set_chat_sent(true);
    app.set_chat_busy(false);
    paint();
    button(&app, "Send")?.invoke_accessible_default_action();
    assert_eq!(&*seen.borrow(), &["draft", "draft", "draftx", "old", "new"]);
    app.hide()?;
    Ok(())
}

#[test]
fn desktop_conversation_spans_the_deck_and_all_contacts_remain_selectable() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::desktop_conversation_spans_the_deck_and_all_contacts_remain_selectable");
    let screen = Screen::new()?;
    let width = 1280;
    let app = screen.open(width)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.set_contacts(crate::model(["Ana", "Boris", "Chris"].into_iter().map(|name| crate::ui::Contact {
        name: name.into(),
        unread: if name == "Boris" { 2 } else { 0 },
        ..Default::default()
    }).collect()));
    let called = Rc::new(Cell::new(-1));
    let observed = called.clone();
    let weak = app.as_weak();
    app.on_open_chat(move |index| {
        observed.set(index);
        if let Some(app) = weak.upgrade() {
            app.set_chat_index(index);
            app.set_chat_can_write(true);
        }
    });
    screen.paint(width);
    button(&app, "Chris")?;
    assert!(element(&app, "Dashboard::flow-feed")?.absolute_position().y > 0.);
    button(&app, "Boris")?.invoke_accessible_default_action();
    assert_eq!(called.get(), 1);

    screen.paint(width);
    element(&app, "Dashboard::flow-picker")?.invoke_accessible_default_action();
    screen.paint(width);
    button(&app, "Contact list · Chris")?.invoke_accessible_default_action();
    assert_eq!(called.get(), 2);
    screen.paint(width);
    let chat = element(&app, "Dashboard::flow-conversation")?;
    let feed = element(&app, "Dashboard::flow-feed")?;
    assert!(feed.absolute_position().x + feed.size().width <= chat.absolute_position().x);
    button(&app, "Send GRIN")?;
    button(&app, "Open the conversation in a window of its own")?;
    // In the right column editing and deletion are under More.
    // the page has a "More" of its own on the left
    ElementHandle::find_by_accessible_label(&app, "More").last().checked()?.invoke_accessible_default_action();
    screen.paint(width);
    button(&app, "Change the contact's details")?;
    button(&app, "Delete the contact…")?;
    app.window().dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
    app.window().dispatch_event(WindowEvent::KeyReleased { text: slint::platform::Key::Escape.into() });
    screen.paint(width);

    let pending_action = Rc::new(Cell::new(None));
    let observed = pending_action.clone();
    app.on_act(move |i, accept| observed.set(Some((i, accept))));
    app.set_waiting(crate::model(vec![crate::ui::Waiting {
        who: "Chris".into(),
        what: "has sent you a payment".into(),
        action: "Accept payment".into(),
        second: "Decline payment".into(), ..Default::default() }]));
    screen.paint(width);
    crate::package01_tests::let_it_settle();
    // it is a line of the feed, with the answers on it; the bell tells only what has happened
    let line = element(&app, "DecisionRow::decision-what")?;
    assert!(line.absolute_position().y > element(&app, "Dashboard::flow-send")?.absolute_position().y);
    button(&app, "Decline payment: Chris")?.invoke_accessible_default_action();
    screen.paint(width);
    assert_eq!(pending_action.get(), None, "a refusal is asked about first");
    button(&app, "Decline payment: Chris")?.invoke_accessible_default_action();
    assert_eq!(pending_action.get(), Some((0, false)));
    screen.paint(width);
    button(&app, "Accept payment: Chris")?.invoke_accessible_default_action();
    assert_eq!(pending_action.get(), Some((0, true)));
    let events = app.global::<crate::ui::Activity>();
    app.global::<crate::ui::NoticeFeed>().set_lines(crate::model(vec![crate::ui::NoticeLine { sign: 6, who: "Chris".into(), text: "Declined · 2 GRIN".into(), when: "now".into(), ..Default::default() }]));
    events.set_open(4);
    screen.paint(width);
    assert!(ElementHandle::find_by_accessible_label(&app, "Chris · Declined · 2 GRIN").next().is_some());
    events.set_open(-1);
    assert_eq!(app.get_chat_index(), 2);
    app.set_waiting(crate::model(Vec::new()));
    screen.paint(width);
    events.set_open(-1);
    assert_eq!(app.get_chat_index(), 2);

    app.set_tor_on(true);
    screen.paint(width);
    crate::package01_tests::open_center(&app);
    screen.paint(width);
    button(&app, "All checks")?.invoke_accessible_default_action();
    screen.paint(width);
    // The header tabs have the same names as the square buttons on the card.
    let card = element(&app, "Dashboard::network-overview")?;
    let action = |label| -> TestResult<_> {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::Button)
                && e.absolute_position().y >= card.absolute_position().y)
            .ok_or_else(|| TestFailure::new(format_args!("missing card button {label}")))
    };
    let bridges = action("Tor bridges")?;
    let relays = action("Nostr relays")?;
    assert!((bridges.size().width - relays.size().width).abs() < 1.);
    assert!((bridges.absolute_position().y - relays.absolute_position().y).abs() < 1.);
    assert!(element(&app, "LinkCard::search-meter").is_err());
    app.set_search_progress(0.37);
    screen.paint(width);
    let meter = element(&app, "LinkCard::search-meter")?;
    assert!(meter.size().width > 200.);
    // The meter of the redrawn card is 6px
    assert_eq!(meter.size().height, 6.);
    app.set_search_progress(-1.);
    relays.invoke_accessible_default_action();
    screen.paint(width);
    button(&app, "Add relay")?;
    element(&app, "Dashboard::connection-window")?;
    Ok(())
}

#[test]
fn desktop_chat_starts_in_view_with_a_full_payment_history() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::desktop_chat_starts_in_view_with_a_full_payment_history");
    let screen = Screen::new()?;
    for width in [1280, 2240] {
        let app = screen.open(width)?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.set_storage_shared(true);
        app.set_short_password(true);
        assert!(app.global::<Settings>().get_requisites_collapsed());
        app.set_verified("Можно пользоваться. Публичные узлы подтвердили вершину. От входа до вершины: 9 с.".into());
        app.set_verified_good(true);
        app.set_sync_stages(crate::model(["Заголовки блоков", "Состояние сети", "Блоки", "Вершина", "Кошелёк"].into_iter().map(|label| crate::ui::SyncRow {
            label: label.into(), value: "проверено до 4 126 668".into(), tone: 1,
        }).collect()));
        app.set_all_ops(crate::model((0..6).map(|i| crate::ui::OpLine {
            who: "Входящий".into(), amount: "+8.04818687".into(),
            incoming: true, show: i == 0, ..Default::default()
        }).collect()));
        app.set_op_carded(crate::model(vec![false; 6]));
        app.set_ops(crate::model((0..6).map(|i| crate::ui::Op {
            who: "Входящий".into(),
            sub: "Получено · подтверждений: 1 364 · без записи о платеже".into(),
            amount: "+8.04818687".into(),
            tone: 1,
            show: i == 0,
            cancel: false, cancelled: false,
        }).collect()));
        app.set_contacts(crate::model(vec![crate::ui::Contact { name: "Ana".into(), ..Default::default() }]));
        app.set_chat_index(0);
        app.set_chat_name("Ana".into());
        screen.paint(width);
        let chat = element(&app, "Dashboard::flow-conversation")?;
        let feed = element(&app, "Dashboard::flow-feed")?;
        assert!(chat.absolute_position().x >= feed.absolute_position().x + feed.size().width);
        assert!(chat.absolute_position().y + 34. < 800.);
        assert!(chat.absolute_position().x + chat.size().width <= f32::from(width));
        assert_eq!(ElementHandle::find_by_element_id(&app, "FeedRow::feed-value").count(), 6);
        screen.window.set_size(PhysicalSize::new(740, HEIGHT.into()));
        screen.paint(740);
        assert_eq!(ElementHandle::find_by_element_id(&app, "FeedRow::feed-value").count(), 6);
        assert_eq!(ElementHandle::find_by_accessible_label(&app, "Показать текст Slatepack").count(), 1);

        let opened = Rc::new(Cell::new(-1));
        let observed = opened.clone();
        app.on_op_show(move |i| observed.set(i));
        button(&app, "Показать текст Slatepack")?.invoke_accessible_default_action();
        assert_eq!(opened.get(), 0);
        element(&app, "Dashboard::compact-journal")?.invoke_accessible_default_action();
        assert_eq!(app.get_page(), 1);
        assert_eq!(app.get_sheet(), 21);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn history_tabs_filter_without_changing_payment_actions() -> Result<(), Box<dyn std::error::Error>>
{
    crate::package01_tests::own_process!("card_tests::history_tabs_filter_without_changing_payment_actions");
    let screen = Screen::new()?;
    for (width, row_id) in [
        (360, "OpsPage::narrow-operation"),
        (1280, "OpsPage::wide-operation"),
    ] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.set_op_contacts(crate::model(vec!["Harley".into(), "Mira".into()]));
        let operations = [
            ("Mira", true, false, false),
            ("Harley", false, true, true),
            ("Harley", false, false, false),
            ("Harley", false, true, false),
        ];
        app.set_all_ops(crate::model(
            operations
                .into_iter()
                .map(|(contact, incoming, cancelled, show)| crate::ui::OpLine {
                    who: contact.into(),
                    sub: "Test payment".into(),
                    amount: "0.10".into(),
                    tone: 0,
                    show,
                    block: "—".into(),
                    incoming,
                    contact: contact.into(),
                    cancel: false,
                    cancelled,
                    ..Default::default()
                })
                .collect(),
        ));
        let payment = Rc::new(Cell::new(None));
        let observed = payment.clone();
        app.on_op_show(move |index| observed.set(Some(index)));
        app.set_sheet(21);
        screen.paint(width);

        let strip = element(&app, "OpsPage::history-filters")?;
        app.global::<crate::ui::OpCancel>().set_error("Cancellation refused".into());
        screen.paint(width);
        assert!(element(&app, "OpsPage::cancel-refusal")?.size().height > 0.);
        app.global::<crate::ui::OpCancel>().set_error("".into());
        screen.paint(width);
        let position = strip.absolute_position();
        let row_y = position.y;
        let scroll_filters = |delta_x| {
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(position.x + strip.size().width / 2., row_y + 10.),
                delta_x,
                delta_y: 0.,
            });
            screen.paint(width);
        };
        let row_count = || ElementHandle::find_by_element_id(&app, row_id).count();
        assert_eq!(row_count(), 4);
        let filter = |label: &str| -> TestResult<_> {
            ElementHandle::find_by_accessible_label(&app, label)
                .find(|tab| tab.accessible_role() == Some(AccessibleRole::RadioButton))
                .ok_or_else(|| TestFailure::new(format_args!("history filter {label}")))
        };
        for (label, count) in [("Incoming", 1), ("Outgoing", 3), ("Canceled", 2)] {
            if filter(label).is_err() {
                scroll_filters(-900.);
            }
            let tab = filter(label)?;
            assert_eq!(tab.accessible_role(), Some(AccessibleRole::RadioButton));
            assert_eq!(tab.absolute_position().y, row_y);
            if width == 360 {
                assert_eq!(tab.size().height, 44.);
            }
            tab.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(filter(label)?.accessible_checked(), Some(true));
            assert_eq!(row_count(), count, "{label} at {width}px");
        }
        button(&app, "Show the Slatepack text")?.invoke_accessible_default_action();
        assert_eq!(payment.get(), Some(1));
        if button(&app, "By contact").is_err() {
            scroll_filters(-900.);
        }
        button(&app, "By contact")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(row_count(), 3);
        button(&app, "Mira")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(row_count(), 1);
        if button(&app, "All").is_err() {
            scroll_filters(900.);
        }
        button(&app, "All")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(row_count(), 4);
        let close = element(&app, "OpsPage::history-close")?;
        assert!(close.size().width <= 160.);
        assert!(close.absolute_position().x > f32::from(width) * 0.55);
        close.invoke_accessible_default_action();
        assert_eq!(app.get_sheet(), 0);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn output_selection_stays_compact_and_separate_from_the_spending_mark() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::output_selection_stays_compact_and_separate_from_the_spending_mark");
    let screen = Screen::new()?;
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        let outputs = |selected| crate::model([
            ("1.20", true, false, selected),
            ("2.30", true, true, false),
            ("3.40", false, false, false),
        ].into_iter().map(|(amount, free, kept, picked)| crate::ui::OutLine {
            amount: amount.into(), block: "41".into(), state: "".into(), free, kept, picked,
            account: 0, held: !free, key: "".into(),
        }).collect());
        let selection = Rc::new(Cell::new(None));
        let observe = selection.clone();
        app.on_out_pick(move |index| observe.set(Some(index)));
        let mark = Rc::new(Cell::new(None));
        let observe = mark.clone();
        app.on_out_keep(move |index, keep| observe.set(Some((index, keep))));
        app.set_outs(outputs(false));
        app.set_sheet(13);
        screen.paint(width);

        let checkbox = |label: &str| ElementHandle::find_by_accessible_label(&app, label)
            .find(|item| item.accessible_role() == Some(AccessibleRole::Checkbox));
        let check = checkbox("Select output 1.20").checked()?;
        assert_eq!(check.accessible_checked(), Some(false));
        assert!((44. ..=46.).contains(&check.size().width));
        assert!((44. ..=46.).contains(&check.size().height));
        assert!(checkbox("Select output 2.30").is_none());
        assert!(checkbox("Select output 3.40").is_none());
        let mut amounts = ElementHandle::find_by_element_id(&app, "OutputsSheet::output-amount");
        let first_x = amounts.next().checked()?.absolute_position().x;
        assert!(first_x >= check.absolute_position().x + check.size().width);
        assert_eq!(amounts.count(), 2);
        for amount in ElementHandle::find_by_element_id(&app, "OutputsSheet::output-amount") {
            assert!((amount.absolute_position().x - first_x).abs() < 1.);
        }

        check.invoke_accessible_default_action();
        assert_eq!(selection.get(), Some(0));
        assert_eq!(mark.get(), None);
        app.set_outs(outputs(true));
        screen.paint(width);
        assert_eq!(checkbox("Select output 1.20").checked()?.accessible_checked(), Some(true));
        let control = button(&app, "Not to be spent")?;
        assert_eq!(control.accessible_checked(), Some(false));
        control.invoke_accessible_default_action();
        assert_eq!(mark.get(), Some((0, true)));
        app.set_collect_busy(true);
        screen.paint(width);
        let check = checkbox("Select output 1.20").checked()?;
        assert_eq!(check.accessible_enabled(), Some(false));
        selection.set(None);
        check.invoke_accessible_default_action();
        assert_eq!(selection.get(), None);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn desktop_overview_stays_in_place_across_sync_and_balance_changes() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::desktop_overview_stays_in_place_across_sync_and_balance_changes");
    let screen = Screen::new()?;
    for width in [1140, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.set_verified_good(false);
        app.set_balance("0.00".into());
        app.set_verified_chip("ПРОВЕРЯЕТСЯ".into());
        app.set_balance_note("можно тратить · в резерве 0.00 · созревает 0.00 · поиск ваших средств ещё идёт".into());
        app.set_sync_stages(crate::model([
            ("Заголовки блоков", "проверены до 4 126 725"),
            ("Состояние сети", "собрано и проверено"),
            ("Блоки", "до вершины, 4 126 725"),
            ("Вершина", "ждём подтверждения вершины публичными узлами"),
            ("Кошелёк", "на вершине, блок 4 126 725"),
            ("Поиск давних денег", "часть 1 696 из 4 597 · найдено 0"),
        ].into_iter().map(|(label, value)| crate::ui::SyncRow {
            label: label.into(), value: value.into(), tone: 3,
        }).collect()));
        screen.paint(width);
        let geometry = || -> TestResult<_> {
            [
            "Dashboard::flow-send",
            "Dashboard::flow-receive",
            ].into_iter().map(|id| element(&app, id).map(|card| (card.absolute_position(), card.size()))).collect::<TestResult<Vec<_>>>()
        };
        let initial = geometry()?;
        let button_y = button(&app, "Отправить")?.absolute_position().y;
        assert!(element(&app, "Dashboard::flow-feed")?.size().width > 0.);
        app.set_search_progress(0.7);
        app.set_balance("8.04818687".into());
        app.set_balance_note("можно тратить · резерв 0.00".into());
        app.set_incoming("Входит 0.06 GRIN · ждёт блока".into());
        app.set_verified_good(true);
        app.set_verified_chip("ПРОВЕРЕНО".into());
        app.set_sync_stages(crate::model(vec![crate::ui::SyncRow { label: "Кошелёк".into(), value: "на вершине".into(), tone: 1 }]));
        screen.paint(width);
        assert_eq!(geometry()?, initial);
        assert_eq!(button(&app, "Отправить")?.absolute_position().y, button_y);
        let send = element(&app, "Dashboard::flow-send")?;
        let receive = element(&app, "Dashboard::flow-receive")?;
        assert!(send.absolute_position().x + send.size().width <= receive.absolute_position().x);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn desktop_shows_every_sync_stage_without_inner_scrolling() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::desktop_shows_every_sync_stage_without_inner_scrolling");
    let screen = Screen::new()?;
    for width in [980, 1140, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.set_verified_good(false);
        app.set_verified_chip("SEARCHING".into());
        app.set_search_progress(0.81);
        app.set_sync_stages(crate::model([
            ("Block headers", "verified to 4 126 725"),
            ("Network state", "collected and checked"),
            ("Blocks", "to the tip, 4 126 725"),
            ("Tip", "confirmed by public nodes"),
            ("Wallet", "at the tip, block 4 126 725"),
            ("Looking for old funds", "part 1 696 of 4 597 · found 0"),
        ].into_iter().map(|(label, value)| crate::ui::SyncRow {
            label: label.into(), value: value.into(), tone: 3,
        }).collect()));
        screen.paint(width);
        crate::package01_tests::open_center(&app);
        screen.paint(width);
        button(&app, "All checks")?.invoke_accessible_default_action();
        screen.paint(width);
        let check_stages = || -> TestResult {
            let card = element(&app, "Dashboard::network-overview")?;
            let top = card.absolute_position().y;
            let bottom = top + card.size().height;
            let values: Vec<_> = ElementHandle::find_by_element_id(&app, "SyncStage::stage-value").collect();
            assert_eq!(values.len(), 6);
            for value in values {
                let position = value.absolute_position();
                assert!(position.y >= top && value.size().height >= 14.);
                assert!(position.y + value.size().height <= bottom - 8.,
                    "a sync value extends past the card at {width}px");
            }
            Ok(())
        };
        check_stages()?;
        button(&app, "Nostr relays")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Add relay")?;
        button(&app, "Back")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "All checks")?.invoke_accessible_default_action();
        screen.paint(width);
        check_stages()?;
        app.hide()?;
    }
    Ok(())
}

#[test]
fn access_warning_and_long_path_actions_fit_without_losing_the_path() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::access_warning_and_long_path_actions_fit_without_losing_the_path");
    let screen = Screen::new()?;
    let path = format!("C:\\GrinSight\\{}\\profile.json", "Имя_папки_без_пробелов".repeat(21));
    for (width, stacked) in [(360, true), (1280, false)] {
        let app = screen.open(width)?;
        app.set_page(0);
        crate::set_language(&app, "ru");
        app.set_storage_shared(true);
        app.set_short_password(true);
        screen.paint(width);
        assert!(button(&app, "Проверить файлы").is_err());
        app.set_page(1);
        let weak = app.as_weak();
        let reported_path = path.clone();
        app.on_check_storage(move || {
            if let Some(app) = weak.upgrade() {
                app.set_storage_check_rows(crate::model(vec![crate::ui::StorageAccessRow {
                    path: reported_path.as_str().into(),
                    caption: "Файл кошелька · Общий доступ".into(),
                }]));
                app.set_storage_check_open(true);
            }
        });
        screen.paint(width);

        assert!(button(&app, "Проверить файлы").is_err());
        problems_button(&app)?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_sheet(), 19);
        let caption = element(&app, if stacked {
            "StorageWarning::stacked-caption"
        } else {
            "StorageWarning::wide-caption"
        })?;
        let warning = button(&app, "Проверить файлы")?;
        let warning_x = warning.absolute_position().x;
        assert!(warning.size().width >= 120.);
        assert!(warning_x >= 0. && warning_x + warning.size().width <= f32::from(width));
        if stacked {
            assert!(warning.size().height >= 44.);
            assert!(warning.absolute_position().y >= caption.absolute_position().y + caption.size().height);
        } else {
            assert!(warning_x >= caption.absolute_position().x + caption.size().width);
        }
        warning.invoke_accessible_default_action();
        screen.paint(width);
        assert!(app.get_storage_check_open());
        let label = element(&app, "PathLine::path-label")?;
        let copy = element(&app, "PathLine::copy-icon")?;
        let label_x = label.absolute_position().x;
        let copy_x = copy.absolute_position().x;
        assert!(label_x >= 0. && label_x + label.size().width <= copy_x);
        assert!(copy_x + copy.size().width <= f32::from(width));
        assert!((34. ..=44.).contains(&copy.size().width));
        assert!(label.size().height > 24., "long path stayed on a single line");
        assert_eq!(label.accessible_label().as_deref(), Some(path.as_str()));
        copy.invoke_accessible_default_action();
        assert_eq!(screen.clipboard.borrow().as_str(), path);

        let check_again = element(&app, "StorageAccessSheet::check-again")?;
        let check_x = check_again.absolute_position().x;
        assert!(check_x >= 0. && check_x + check_again.size().width <= f32::from(width));
        app.set_storage_check_open(false);
        screen.paint(width);
        button(&app, "Сменить пароль")?.invoke_accessible_default_action();
        assert_eq!(app.get_sheet(), 7);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn instrument_keeps_the_connection_card_one_press_away() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_keeps_the_connection_card_one_press_away");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.global::<crate::ui::Gauge>().set_shown(true);
        screen.paint(width);
        screen.window.set_size(PhysicalSize::new(width.into(), if width == 360 { 850 } else { 900 }));
        screen.paint(width);
        // the main screen has no connection card, and no bridges button of its own
        assert!(element(&app, "Dashboard::network-overview").is_err());
        assert!(button(&app, "Tor bridges").is_err());
        crate::package01_tests::open_center(&app);
        screen.paint(width);
        element(&app, "Dashboard::connection-window")?;
        crate::set_language(&app, "ru");
        crate::event_log::wire(&app);
        let facts = crate::sync::Facts::default();
        let journal = app.global::<crate::ui::BearJournal>();
        app.set_sync_stages(crate::model(vec![crate::ui::SyncRow {
            label: "Grin".into(), value: "private.example".into(), tone: 2,
        }]));
        crate::event_log::observe_network(&app, &facts);
        let original = journal.get_text();
        crate::event_log::observe_network(&app, &facts);
        assert_eq!(journal.get_text(), original);
        journal.invoke_select(1);
        let export = crate::export::prepare("network", &journal.get_text()).ok_or("no journal")?;
        assert_eq!(export.name, "grinsight-network.txt");
        let safe = std::str::from_utf8(&export.bytes)?;
        assert!(safe.contains("Grin") && safe.contains("UTC"));
        assert!(!safe.contains("private.example") && !safe.contains(ADDRESS));
        journal.invoke_select(2);
        assert!(!journal.get_text().contains("Grin"));
        journal.invoke_select(3);
        assert!(journal.get_text().contains("Grin"));
        journal.invoke_select(0);
        app.set_sync_stages(crate::model(Vec::new()));
        crate::set_language(&app, "en");
        let check = app.global::<crate::ui::ConnectionCheck>();
        check.set_available(true);
        check.set_uses_tor(true);
        check.set_route_profile(2);
        check.set_nostr_direct(true);
        let lamps = app.global::<crate::ui::Lamps>();
        lamps.set_tor("Tor".into());
        lamps.set_tor_tone(1);
        lamps.set_nostr_configured("direct".into());
        lamps.set_nostr_route("direct".into());
        lamps.set_chain_running(true);
        lamps.set_chain_verified(true);
        lamps.set_nostr("3 / 3".into());
        lamps.set_nostr_tone(1);
        app.set_addr_tone(1);
        app.set_network("Testnet".into());
        app.set_verified_good(true);
        app.set_verified("4 146 809".into());
        // Pending Tor setup can expose a direct chain without enabling other routes.
        check.set_pending(true);
        check.set_uses_tor(false);
        check.set_temporary_sync(true);
        screen.paint(width);
        button(&app, "Sync 4 146 809 · Direct")?;
        button(&app, "Nostr · Groups Not checked")?;
        assert!(button(&app, "Sync · Direct").is_err());
        check.set_temporary_sync(false);
        screen.paint(width);
        button(&app, "Sync Not checked")?;
        assert!(button(&app, "Sync 4 146 809 · Direct").is_err());
        check.set_pending(false);
        check.set_uses_tor(true);
        app.set_sync_stages(crate::model(["Заголовки", "Состояние", "Блоки", "Вершина", "Кошелёк"]
            .into_iter().map(|label| crate::ui::SyncRow { label: label.into(), value: "OK".into(), tone: 1 }).collect()));
        app.global::<crate::ui::Theme>().set_tint(crate::ui::Tint::Honey);
        let market = app.global::<crate::ui::Marketplace>();
        market.set_board_available(true);
        market.set_board_enabled(true);
        market.set_board_phase("ready".into());
        market.set_board_route("direct".into());
        market.set_feed_state("ready".into());
        market.set_exchange_available(true);
        market.set_exchange_enabled(true);
        market.set_exchange_ready(true);
        market.set_exchange_route("direct".into());
        if width == 1280 {
            screen.window.set_size(PhysicalSize::new(width.into(), 620));
        }
        app.global::<crate::ui::Settings>().set_detailed(true);
        screen.paint(width);
        let settings = element(&app, if width == 360 { "CenterHeader::compact-setup" } else { "CenterHeader::wide-setup" })?;
        let header_y = settings.absolute_position().y;
        assert!(header_y >= 0. && header_y < 180.);
        let footer = button(&app, "All checks")?;
        assert!(footer.absolute_position().y + footer.size().height <= if width == 1280 { 620. } else { 850. } + 1.);
        if width == 1280 {
            let map = element(&app, "Dashboard::center-map")?;
            assert!(map.absolute_position().y + map.size().height <= footer.absolute_position().y);
        }
        button(&app, "Hide addresses")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Show addresses")?;
        footer.invoke_accessible_default_action();
        screen.paint(width);
        assert!(element(&app, "Dashboard::center-map").is_err());
        button(&app, "Back")?.invoke_accessible_default_action();
        screen.paint(width);
        element(&app, "Dashboard::center-map")?;
        let change = Rc::new(Cell::new(None));
        let report = change.clone();
        check.on_set_route_profile(move |id, accepted| {
            assert_eq!(accepted, id != 1);
            report.set(Some(id));
        });
        button(&app, "Sync · Direct")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(change.get(), None);
        let sync = Rc::new(Cell::new(None));
        let received = sync.clone();
        check.on_set_sync_over_tor(move |tor, accepted| {
            assert_ne!(tor, accepted);
            received.set(Some(tor));
        });
        button(&app, "Sync · Tor")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(sync.get(), Some(true));
        let reroute = Rc::new(Cell::new(None));
        let selected = reroute.clone();
        check.on_set_module_route(move |module, direct, accepted| {
            assert_eq!(direct, accepted);
            selected.set(Some((module, direct)));
        });
        for (title, module) in [("Board", 5), ("OrkoSwap", 2)] {
            let badge = ElementHandle::find_by_accessible_label(&app, &format!("{title} · Direct")).last().checked()?;
            let anchor = badge.absolute_position().y;
            badge.invoke_accessible_default_action();
            screen.paint(width);
            let tor = button(&app, &format!("{title} · Tor"))?;
            assert!((tor.absolute_position().y - anchor).abs() < 12.);
            tor.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(reroute.take(), Some((module, false)));
        }
        assert_eq!(change.get(), None);
        button(&app, "Tor except GlauxMail")?.invoke_accessible_default_action();
        assert_eq!(change.take(), Some(1));
        for (profile, label) in [(0, "Custom"), (2, "Address payments only")] {
            check.set_route_profile(1);
            screen.paint(width);
            button(&app, label)?.invoke_accessible_default_action();
            screen.paint(width);
            assert!(check.get_reviewing());
            button(&app, "Cancel")?.invoke_accessible_default_action();
            assert!(!check.get_reviewing());
            assert_eq!(change.get(), None);
            screen.paint(width);
            button(&app, label)?.invoke_accessible_default_action();
            screen.paint(width);
            button(&app, "Apply")?.invoke_accessible_default_action();
            assert_eq!(change.take(), Some(profile));
        }
        check.set_route_profile(2);
        check.set_managed(true);
        let editor = app.global::<crate::ui::BearTransport>();
        editor.set_mode(4);
        editor.set_helper(true);
        editor.on_bridge_list(|mode, _| crate::model(if mode == 4 {
            vec!["192.0.2.18:443".into(), "198.51.100.16:443".into()]
        } else { vec![] }));
        editor.set_relays(crate::model(["wss://relay.damus.io", "wss://nos.lol", "wss://relay.primal.net"]
            .into_iter().zip(1..).map(|(url, rank)| crate::ui::BearRelay {
                url: url.into(), enabled: true, pay: rank, chat: rank, state: 1, ms: 91 - rank * 11,
            }).collect()));
        let tools = app.global::<crate::ui::PeerTools>();
        tools.set_route("Tor".into());
        tools.set_phase("Dandelion++  ·  Stem 1  →  Fluff 0".into());
        tools.set_summary(".onion  1/2".into());
        let work = || {
            let (task, last) = sync::peer_work(&serde_json::json!({
                "work":"pibd","eligible":3,"recovery":"pibd","reason":"stalled"
            }));
            tools.set_work(task.into());
            tools.set_recovery(last.into());
        };
        work();
        let revealed = Rc::new(Cell::new(None));
        let first = revealed.clone();
        app.on_peer_refresh(move |_, reveal| first.set(Some(reveal)));
        app.set_peer_rows(crate::model(["192.0.2.17:3414", "198.51.100.42:3414", "203.0.113.8:3414", "192.0.2.64:3414"]
            .into_iter().zip(["headers", "sync", "bulk", "sync"]).map(|(addr, role)| crate::ui::PeerRow {
                address: addr.into(), role: role.into(), down: "168".into(), up: "23".into(), delay: "41 ms".into(),
                total_down: "672".into(), total_up: "92".into(), can_replace: true, state: "active".into(), ..Default::default()
            }).collect()));
        button(&app, "Show addresses")?.invoke_accessible_default_action();
        screen.paint(width);
        for (tab, label) in ["Map", "Tor bridges", "Nostr relays", "Nodes", "Logs"].iter().enumerate() {
            button(&app, label)?.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(settings.absolute_position().y, header_y);
            if tab == 1 {
                // Without a choice the wallet finds a way by itself, and the list opens
                // when it is asked for. A way that is chosen is shown at once.
                let chosen = editor.get_mode();
                assert_ne!(chosen, 0);
                assert!(button(&app, "By hand").is_err());
                editor.set_mode(0);
                screen.paint(width);
                assert!(button(&app, "By hand").is_ok());
                assert!(button(&app, "obfs4").is_err());
                editor.set_mode(chosen);
                screen.paint(width);
                let weak = app.as_weak();
                editor.on_choose_bridge(move |i| {
                    if let Some(app) = weak.upgrade() {
                        let view = app.global::<crate::ui::BearTransport>();
                        view.set_only(if view.get_only() == i { -1 } else { i });
                    }
                });
                let second = || ElementHandle::find_by_accessible_label(&app, "Use only this bridge #2")
                    .next().ok_or("missing WebTunnel checkbox");
                assert!(second()?.size().width >= 40. && second()?.size().height >= 40.);
                assert_eq!(second()?.accessible_checked(), Some(false));
                check.set_webtunnel_busy(true);
                screen.paint(width);
                second()?.invoke_accessible_default_action();
                screen.paint(width);
                assert_eq!(second()?.accessible_checked(), Some(true));
                second()?.invoke_accessible_default_action();
                screen.paint(width);
                assert_eq!(second()?.accessible_checked(), Some(false));
                check.set_webtunnel_busy(false);
                screen.paint(width);
            }
            if tab == 3 {
                assert_eq!(revealed.get(), Some(false));
                assert!(button(&app, ".onion  1/2").is_err());
                assert!(ElementHandle::find_by_accessible_label(&app, "Downloading PIBD segments · suitable sources: 3").next().is_some());
                assert!(ElementHandle::find_by_accessible_label(&app, "Response delayed. PIBD segment received from another peer.").next().is_some());
                button(&app, "Show addresses")?.invoke_accessible_default_action();
                screen.paint(width);
                assert_eq!(revealed.get(), Some(true));
                let swaps = Rc::new(Cell::new(0usize));
                let count = swaps.clone();
                app.on_peer_refresh(move |replace, _| { if replace { count.set(count.get() + 1); } });
                let before = button(&app, "Replace slow peers")?;
                let geometry = (before.absolute_position(), before.size());
                app.set_peer_busy(true);
                screen.paint(width);
                let during = button(&app, "Replace slow peers")?;
                assert_eq!(geometry, (during.absolute_position(), during.size()));
                during.invoke_accessible_default_action();
                during.invoke_accessible_default_action();
                assert_eq!(swaps.get(), 0);
                app.set_peer_busy(false);
                screen.paint(width);
                screen.paint(width);
                assert_eq!(swaps.get(), 1);
                button(&app, ".onion  1/2")?.invoke_accessible_default_action();
                screen.paint(width);
                button(&app, "Clear")?;
                button(&app, "Hide addresses")?.invoke_accessible_default_action();
                screen.paint(width);
                assert!(button(&app, ".onion  1/2").is_err());
                if let Some(dir) = std::env::var_os("GRIN_CENTER_IMAGES") {
                    crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("center-{width}-3-en.bmp")))?;
                }
            }
            if let Some(dir) = std::env::var_os("GRIN_CENTER_IMAGES") {
                crate::set_language(&app, "ru");
                work();
                screen.paint(width);
                crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("center-{width}-{tab}.bmp")))?;
                if tab == 0 {
                    let theme = app.global::<crate::ui::Theme>();
                    let previous = theme.get_tint();
                    for (tint, name, _) in PALETTES {
                        theme.set_tint(tint);
                        screen.paint(width);
                        let file = format!("{name}-center-{width}.bmp");
                        crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(file))?;
                    }
                    theme.set_tint(previous);
                }
                crate::set_language(&app, "en");
                work();
                screen.paint(width);
            }
            if tab == 3 {
                button(&app, "Show addresses")?.invoke_accessible_default_action();
                screen.paint(width);
            }
        }
        button(&app, "Back")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Show addresses")?;
        assert!(button(&app, ".onion  1/2").is_err(), "returning to Nodes hides peer addresses again");
        button(&app, "Close")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(element(&app, "Dashboard::connection-window").is_err());
        if width == 1280 {
            app.set_tor_on(false);
            let power = Rc::new(Cell::new(None));
            let observed = power.clone();
            app.on_switch_tor(move |on| observed.set(Some(on)));
            screen.paint(width);
            // The header has one way to the network center; Tor is switched there
            let tor_menu = |app: &App| -> Result<(), Box<dyn std::error::Error>> {
                crate::package01_tests::open_center(app);
                screen.paint(width);
                button(app, "Tor bridges")?.invoke_accessible_default_action();
                screen.paint(width);
                ElementHandle::find_by_accessible_label(app, "Tor").find(|e| e.accessible_role() == Some(AccessibleRole::Checkbox))
                    .ok_or("no Tor switch")?.invoke_accessible_default_action();
                Ok(())
            };
            tor_menu(&app)?;
            screen.paint(width);
            button(&app, "Automatically")?.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(power.take(), Some(true));
            tor_menu(&app)?;
            screen.paint(width);
            button(&app, "Choose manually")?.invoke_accessible_default_action();
            screen.paint(width);
            if let Some(dir) = std::env::var_os("GRIN_CENTER_IMAGES") {
                crate::set_language(&app, "ru");
                screen.paint(width);
                crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("tor-menu.bmp"))?;
                crate::set_language(&app, "en");
                screen.paint(width);
            }
            button(&app, "Snowflake")?.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(power.get(), None);
            assert_eq!(editor.get_mode(), 2);
            screen.paint(width);
            assert!(check.get_center_open() && check.get_managed());
            if let Some(dir) = std::env::var_os("GRIN_CENTER_IMAGES") {
                crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("tor-method.bmp"))?;
            }
            let submit = element(&app, "BearBridges::check-method")?;
            assert_eq!(submit.accessible_label().as_deref(), Some("Check Tor"));
            assert!(submit.absolute_position().y + submit.size().height <= 621.);
            let chosen = Rc::new(Cell::new(None));
            let captured = chosen.clone();
            editor.on_apply_bridges(move |mode, _| captured.set(Some(mode)));
            submit.invoke_accessible_default_action();
            assert_eq!(chosen.get(), Some(2));
            check.set_center_open(false);
        }
        app.set_page(0);
        screen.paint(width);
        assert!(journal.get_text().is_empty());
        app.hide()?;
    }
    Ok(())
}

#[test]
fn instrument_send_keeps_the_route_in_one_row_and_frames_the_fee() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_send_keeps_the_route_in_one_row_and_frames_the_fee");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.set_tor_on(true);
        app.set_tor_address(true);
        app.set_send_to(-1);
        app.set_sheet(1);
        // The row of ways is one press away; this test is of that row
        app.set_send_ways_open(true);
        screen.paint(width);
        let row: Vec<_> = ["SendSheet::route-contact", "SendSheet::route-address", "SendSheet::route-hand"].into_iter().map(|id| element(&app, id)).collect::<TestResult<_>>()?;
        for pair in row.windows(2) {
            let (a, b) = (pair.first().checked()?, pair.get(1).checked()?);
            assert!((a.absolute_position().y - b.absolute_position().y).abs() < 1., "one row at {width}px");
            assert!(a.absolute_position().x + a.size().width <= b.absolute_position().x + 1.);
        }
        element(&app, "SendSheet::route-hand")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(element(&app, "SendSheet::flow-outputs").is_err());
        element(&app, "SendSheet::more-options")?.invoke_accessible_default_action();
        screen.paint(width);
        let block = element(&app, "SendSheet::flow-outputs")?;
        let panel = element(&app, "Sheet::panel")?;
        assert!(block.absolute_position().x >= panel.absolute_position().x);
        assert!(block.absolute_position().x + block.size().width <= panel.absolute_position().x + panel.size().width);
        element(&app, "SendSheet::flow-auto-fee")?;
        element(&app, "SendSheet::flow-includes-fee")?;
        button(&app, "Choose the outputs to pay with")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Let the wallet choose the outputs")?;
        app.hide()?;
    }
    Ok(())
}

#[test]
fn flow_chat_chooses_a_contact_explicitly_and_folds_from_the_name() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::flow_chat_chooses_a_contact_explicitly_and_folds_from_the_name");
    let screen = Screen::new()?;
    let app = screen.open(1040)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    let theme = app.global::<crate::ui::Theme>();
    theme.set_name(crate::ui::ThemeName::Instrument);
    app.set_contacts(crate::model(["A", "B", "C", "D", "E", "F", "G"].into_iter()
        .map(|name| crate::ui::Contact { name: name.into(), ..Default::default() }).collect()));
    app.set_chat_index(1);
    app.set_chat_name("B".into());
    app.set_chat_key("peer-b".into());
    let opened = Rc::new(Cell::new(-1));
    let selected = opened.clone();
    app.on_open_chat(move |i| selected.set(i));
    let weak = app.as_weak();
    app.on_chat_closed(move || {
        if let Some(app) = weak.upgrade() {
            app.set_chat_index(-1);
            app.set_chat_key("".into());
        }
    });
    screen.paint(1040);
    assert!(button(&app, "Contact list · G").is_err());
    element(&app, "Dashboard::flow-picker")?.invoke_accessible_default_action();
    screen.paint(1040);
    assert_eq!(opened.get(), -1);
    button(&app, "Contact list · B")?.invoke_accessible_default_action();
    screen.paint(1040);
    assert_eq!(opened.get(), -1, "re-selecting the current chat keeps its editor");
    element(&app, "Dashboard::flow-picker")?.invoke_accessible_default_action();
    screen.paint(1040);
    let pos = button(&app, "Contact list · B")?.absolute_position();
    app.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(pos.x + 12., pos.y + 12.),
        delta_x: 0., delta_y: -600.,
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while button(&app, "Contact list · G").is_err() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(16));
        screen.paint(1040);
    }
    button(&app, "Contact list · G")?.invoke_accessible_default_action();
    assert_eq!(opened.get(), 6, "a contact beyond the first five is selectable");
    app.set_chat_index(6);
    app.set_chat_name("G".into());
    app.set_chat_key("peer-g".into());
    screen.paint(1040);
    assert!(button(&app, "Contact list · G").is_err());
    button(&app, "Collapse G")?.invoke_accessible_default_action();
    screen.paint(1040);
    assert_eq!(app.get_chat_index(), -1);
    assert!(element(&app, "Dashboard::flow-picker").is_err());
    button(&app, "B")?.invoke_accessible_default_action();
    assert_eq!(opened.get(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn flow_receive_switches_methods_and_opens_a_contact_request() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::flow_receive_switches_methods_and_opens_a_contact_request");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.global::<crate::ui::Theme>().set_tint(crate::ui::Tint::Honey);
        app.global::<Settings>().set_detailed(true);
        app.set_contact_names(crate::model(vec!["Анна".into(), "Макс".into(), "Саша".into()]));
        app.global::<crate::ui::InvoiceFor>().set_name("".into());
        screen.window.set_size(PhysicalSize::new(u32::from(width), 780));
        app.set_sheet(4);
        screen.paint(width);
        for (method, action, shot) in [
            ("Мой адрес", "QR-код в файл", "address"),
            ("Запросить GRIN", "Выставить счёт", "request"),
            ("Текст платежа", "Прочитать текст платежа", "text"),
        ] {
            button(&app, method)?.invoke_accessible_default_action();
            screen.paint(width);
            let visible = button(&app, action)?;
            assert!(visible.absolute_position().x + visible.size().width <= f32::from(width) + 1.);
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("receive-{width}-{shot}.bmp")))?;
            }
        }
        app.set_sheet(0);
        screen.paint(width);
        app.global::<crate::ui::InvoiceFor>().set_name("Анна".into());
        app.set_sheet(4);
        screen.paint(width);
        // no conversation and no address: only an invoice is possible, and it is offered by itself
        button(&app, "Выставить счёт")?;
        assert!(element(&app, "ReceiveSheet::other-way").is_err());
        element(&app, "ReceiveSheet::change-person")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.global::<crate::ui::InvoiceFor>().get_name(), "");
        assert_eq!(ElementHandle::find_by_element_id(&app, "ReceiveSheet::person").count(), 3);
        screen.paint(width);
        button(&app, "Выставить счёт")?;
        app.hide()?;
    }
    Ok(())
}

#[test]
fn instrument_receive_shows_one_of_three_at_a_time() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_receive_shows_one_of_three_at_a_time");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.global::<crate::ui::InvoiceFor>().set_name("".into());
        app.global::<Settings>().set_detailed(true);
        app.set_sheet(4);
        screen.paint(width);
        // the address first; the text and the invoice wait behind their tabs
        assert!(button(&app, "Read payment text").is_err());
        assert!(button(&app, "Make an invoice").is_err());
        button(&app, "Payment text")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Read payment text")?;
        button(&app, "Ask for GRIN")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Make an invoice")?;
        assert!(button(&app, "Read payment text").is_err());
        app.set_sheet(0);
        // «Ask for GRIN» next to a contact opens on the invoice
        app.global::<crate::ui::InvoiceFor>().set_name("Anna".into());
        app.global::<crate::ui::Commands>().set_invoice_amount("1".into());
        app.set_sheet(4);
        screen.paint(width);
        assert!(button(&app, "Create request").is_err());
        app.global::<crate::ui::InvoiceFor>().set_address(fly_safe_display::address_of_key(&[7; 32], true).into());
        screen.paint(width);
        assert_eq!(button(&app, "Create request")?.accessible_enabled(), Some(true));
        element(&app, "ReceiveSheet::other-way")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Make an invoice")?;
        // A phone opens a conversation on page 4, away from the dashboard.
        app.set_sheet(0);
        app.set_page(4);
        app.set_chat_name("Anna".into());
        app.global::<crate::ui::InvoiceFor>().set_by_chat(true);
        screen.paint(width);
        element(&app, "ChatPage::chat-more")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Ask for GRIN")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_sheet(), 4);
        button(&app, "Send the request")?;
        app.hide()?;
    }
    Ok(())
}

#[test]
fn instrument_send_to_a_contact_is_whom_how_much_and_send() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_send_to_a_contact_is_whom_how_much_and_send");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.set_contact_names(crate::model(vec!["Anna".into()]));
        app.set_tor_on(true);
        app.set_nostr_on(true);
        app.set_send_to(0);
        app.set_sheet(1);
        screen.paint(width);
        // the person is known already: nothing stands between them and the amount
        element(&app, "SendSheet::send-amount-field")?;
        element(&app, "SendSheet::send-check")?;
        element(&app, "SendSheet::copy-slatepack")?;
        assert!(element(&app, "SendSheet::route-bar").is_err());
        element(&app, "SendSheet::more-options")?.invoke_accessible_default_action();
        screen.paint(width);
        element(&app, "SendSheet::flow-auto-fee")?;
        app.hide()?;
    }
    Ok(())
}

#[test]
fn instrument_network_window_has_tor_and_nostr_as_tabs() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_network_window_has_tor_and_nostr_as_tabs");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    let weak = app.as_weak();
    app.on_open_tor(move || { if let Some(app) = weak.upgrade() { app.set_sheet(12); } });
    screen.paint(1280);
    // the gear by «Check» opens the network center, where all of it is
    assert!(crate::package01_tests::turn_card(&app));
    screen.paint(1280);
    element(&app, "RequisitesCard::requisites-network")?.invoke_accessible_default_action();
    screen.paint(1280);
    let center = app.global::<crate::ui::ConnectionCheck>();
    assert!(center.get_center_open() && app.get_sheet() == 0);
    center.set_center_open(false);
    app.invoke_open_tor();
    screen.paint(1280);
    assert_eq!(app.get_sheet(), 12);
    element(&app, "NetworkTabs::nostr-tab")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(app.get_sheet(), 20);
    element(&app, "NetworkTabs::tor-tab")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(app.get_sheet(), 12);
    app.hide()?;
    Ok(())
}

#[test]
fn hidden_authors_can_be_restored_from_a_narrow_or_wide_window() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::hidden_authors_can_be_restored_from_a_narrow_or_wide_window");
    let screen = Screen::new()?;
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        let m = app.global::<crate::ui::Marketplace>();
        m.set_board_available(true);
        m.set_board_enabled(false);
        let key = "a".repeat(64);
        m.set_hidden_open(true);
        m.set_hidden_total(17);
        m.set_hidden_offset(16);
        m.set_hidden_authors(crate::model(vec![crate::ui::Listing {
            id: key.clone().into(), title: "A long title ".repeat(9).into(),
            description: "aaaaaaaaaaaa…aaaaaaaa".into(), ..Default::default()
        }]));
        let calls = Rc::new(RefCell::new(Vec::new()));
        let sent = calls.clone();
        m.on_board_action(move |kind, id, ok| sent.borrow_mut().push((kind.to_string(), id.to_string(), ok)));
        screen.paint(width);
        button(&app, "Unhide")?.invoke_accessible_default_action();
        assert_eq!(calls.take(), vec![("unhide".to_owned(), key, false)]);
        assert!(!m.get_board_enabled());
        app.hide()?;
    }
    Ok(())
}

#[test]
fn one_ip_question_covers_explicit_choices_until_reset() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::one_ip_question_covers_explicit_choices_until_reset");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    let check = app.global::<crate::ui::ConnectionCheck>();
    check.set_uses_tor(true);
    check.set_route_revision("7".into());
    let weak = app.as_weak();
    check.on_remember_ip(move |v| {
        if let Some(app) = weak.upgrade() { app.global::<crate::ui::ConnectionCheck>().set_ip_acknowledged(v); }
    });
    let market = app.global::<crate::ui::Marketplace>();
    check.set_board_wants_direct(true);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let sent = calls.clone();
    check.on_set_nostr_direct(move |on, ok| sent.borrow_mut().push(("nostr".to_owned(), on, ok)));
    let sent = calls.clone();
    market.on_configure(move |name, on, ok| sent.borrow_mut().push((name.to_string(), on, ok)));
    screen.paint(1280);
    check.invoke_choose_nostr(true);
    screen.paint(1280);
    button(&app, "Cancel")?.invoke_accessible_default_action();
    assert!(!check.get_known_direct() && calls.borrow().is_empty());
    check.invoke_choose_nostr(true);
    screen.paint(1280);
    button(&app, "Direct connection")?.invoke_accessible_default_action();
    assert!(check.get_known_direct());
    assert_eq!(calls.take(), vec![("nostr".to_owned(), true, true)]);
    let opened = Rc::new(std::cell::Cell::new(0));
    let target = opened.clone();
    market.on_network_center(move |service| target.set(service));
    market.invoke_network_center(5);
    assert_eq!(opened.get(), 5);
    assert!(!check.get_reviewing() && calls.borrow().is_empty());
    check.invoke_remember_ip(false);
    market.invoke_network_center(2);
    assert_eq!(opened.get(), 2);
    assert!(!check.get_reviewing() && calls.borrow().is_empty());
    app.hide()?;
    Ok(())
}

#[test]
fn cancelling_a_route_in_the_main_window_never_dispatches_it() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::cancelling_a_route_in_the_main_window_never_dispatches_it");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    let check = app.global::<crate::ui::ConnectionCheck>();
    check.set_uses_tor(true);
    check.set_route_revision("7".into());
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_exchange_available(true);
    market.set_board_enabled(true);
    market.set_exchange_enabled(true);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let sent = calls.clone();
    check.on_set_nostr_direct(move |on, accepted| sent.borrow_mut().push(("nostr".to_owned(), on, accepted)));
    let sent = calls.clone();
    check.on_set_module_route(move |id, direct, accepted| sent.borrow_mut().push((id.to_string(), direct, accepted)));
    let sent = calls.clone();
    market.on_configure(move |name, enabled, accepted| sent.borrow_mut().push((name.to_string(), enabled, accepted)));
    screen.paint(1280);

    let review = |open: &dyn Fn(), apply: &str, expected: &str| -> TestResult {
        open();
        screen.paint(1280);
        assert!(check.get_review_current() && calls.borrow().is_empty());
        button(&app, "Cancel")?.invoke_accessible_default_action();
        screen.paint(1280);
        assert!(!check.get_reviewing() && calls.borrow().is_empty());
        open();
        screen.paint(1280);
        button(&app, apply)?.invoke_accessible_default_action();
        screen.paint(1280);
        assert!(!check.get_reviewing());
        assert_eq!(calls.take(), vec![(expected.to_owned(), true, true)]);
        Ok(())
    };
    review(&|| check.invoke_choose_nostr(true), "Direct connection", "nostr")?;
    review(&|| check.invoke_ask_module(5, true), "Switch to a direct connection", "5")?;
    review(&|| check.invoke_ask_module(2, true), "Switch to a direct connection", "2")?;
    market.set_exchange_enabled(false);
    check.set_exchange_wants_direct(true);
    market.invoke_network_center(2);
    assert!(!check.get_reviewing() && calls.borrow().is_empty());

    check.invoke_choose_nostr(true);
    screen.paint(1280);
    assert!(check.get_reviewing());
    app.set_page(0);
    screen.paint(1280);
    assert!(!check.get_reviewing() && calls.borrow().is_empty());
    app.hide()?;
    Ok(())
}

#[test]
fn the_chain_sync_switch_sits_in_the_tor_window_and_asks_the_wallet() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::the_chain_sync_switch_sits_in_the_tor_window_and_asks_the_wallet");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    let check = app.global::<crate::ui::ConnectionCheck>();
    check.set_managed(true);
    check.set_uses_tor(true);
    check.set_sync_over_tor(false);
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = asked.clone();
    check.on_set_sync_over_tor(move |on, accepted| {
        assert_ne!(on, accepted);
        seen.borrow_mut().push(on);
    });
    app.set_sheet(12);
    screen.paint(1280);
    let switch = element(&app, "TorSheet::chain-sync-tor")?;
    assert!(switch.size().height >= 30.0, "the chain sync switch has no room in the Tor window");
    switch.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(asked.borrow().as_slice(), &[true]);
    assert!(check.get_sync_over_tor());
    switch.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(check.get_reviewing() && check.get_sync_over_tor());
    button(&app, "Cancel")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(!check.get_reviewing() && check.get_sync_over_tor());
    assert_eq!(asked.borrow().as_slice(), &[true]);
    switch.invoke_accessible_default_action();
    screen.paint(1280);
    button(&app, "Apply")?.invoke_accessible_default_action();
    assert_eq!(asked.borrow().as_slice(), &[true, false]);
    // without Tor there is nothing to choose
    check.set_uses_tor(false);
    screen.paint(1280);
    assert!(element(&app, "TorSheet::chain-sync-tor").is_err());

    // Switching from custom obfs4 must not carry that draft into WebTunnel.
    check.set_has_webtunnel(true);
    check.on_saved_webtunnel(|_| "webtunnel saved".into());
    // the ways are shown to one who asks for them
    assert!(element(&app, "TorSheet::custom-mode").is_err());
    element(&app, "TorSheet::tor-by-hand")?.invoke_accessible_default_action();
    screen.paint(1280);
    element(&app, "TorSheet::custom-mode")?.invoke_accessible_default_action();
    app.set_tor_own_text("obfs4 draft".into());
    element(&app, "TorSheet::tunnel-mode")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(app.get_tor_own_text().as_str(), "webtunnel saved");
    app.set_tor_own_text("webtunnel edited".into());
    element(&app, "TorSheet::custom-mode")?.invoke_accessible_default_action();
    assert_eq!(app.get_tor_own_text().as_str(), "obfs4 draft");
    element(&app, "TorSheet::tunnel-mode")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(app.get_tor_own_text().as_str(), "webtunnel edited");
    element(&app, "TorSheet::use-saved")?.invoke_accessible_default_action();
    assert_eq!(app.get_tor_own_text().as_str(), "webtunnel saved");
    app.hide()?;
    Ok(())
}

#[test]
fn instrument_communication_sits_under_payments_with_tabs_on_its_frame() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_communication_sits_under_payments_with_tabs_on_its_frame");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    let market = app.global::<crate::ui::Marketplace>();
    market.set_board_available(true);
    market.set_exchange_available(true);
    app.set_contacts(crate::model(["Ana", "Boris"].into_iter().map(|name| crate::ui::Contact {
        name: name.into(),
        ..Default::default()
    }).collect()));
    screen.paint(1280);
    let feed = element(&app, "Dashboard::flow-feed")?;
    // a contact is open: its own-window button stays in view in the narrow block
    app.set_chat_index(0);
    app.set_chat_name("Ana".into());
    screen.paint(1280);
    let chat = element(&app, "Dashboard::flow-conversation")?;
    assert!(chat.absolute_position().x >= feed.absolute_position().x + feed.size().width);
    let apart = ElementHandle::find_by_accessible_label(&app, "Open the conversation in a window of its own")
        .find(|e| e.absolute_position().x >= chat.absolute_position().x)
        .ok_or_else(|| TestFailure::new("no own-window button in the right block"))?;
    assert!(apart.absolute_position().x + apart.size().width <= chat.absolute_position().x + chat.size().width);
    element(&app, "FlowRail::rail-board")?;
    element(&app, "FlowRail::rail-exchange")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(market.get_modules_open());
    assert_eq!(market.get_modules_shown(), 2);
    element(&app, "Dashboard::flow-conversation")?;
    let service = std::rc::Rc::new(std::cell::Cell::new(0));
    let target = service.clone();
    market.on_network_center(move |id| target.set(id));
    element(&app, "ExchangePanel::exchange-center")?.invoke_accessible_default_action();
    assert_eq!(service.get(), 2);
    assert!(!market.get_exchange_enabled());
    // Before signing in there is no Trade; Sign in opens the small
    // window, closed to screenshots, which goes away once signed in
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    screen.paint(1280);
    assert!(button(&app, "Trade").is_err());
    // A look at the market without an account, and where one is made
    button(&app, "Look at the market")?;
    button(&app, "Register")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(market.get_register_open() && !market.get_login_open());
    element(&app, "ExchangeRegisterSheet::copy-site")?;
    element(&app, "ExchangeRegisterSheet::register-sign-in")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(!market.get_register_open() && market.get_login_open());
    market.set_login_open(false);
    screen.paint(1280);
    element(&app, "ExchangePanel::exchange-sign-in")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(market.get_login_open());
    element(&app, "ExchangeLoginSheet::login-submit")?;
    element(&app, "ExchangeLoginSheet::login-account")?;
    assert!(app.get_secret_on_screen());
    market.set_signed_in(true);
    screen.paint(1280);
    assert!(!market.get_login_open());
    assert!(element(&app, "ExchangeLoginSheet::login-submit").is_err());
    button(&app, "Trade")?;
    market.set_signed_in(false);
    market.set_exchange_enabled(false);
    screen.paint(1280);
    element(&app, "SheetHeader::dismiss")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(!market.get_modules_open());
    element(&app, "Dashboard::flow-conversation")?;

    // The board opens in the modules window from its button
    market.set_price_line("0.0213 USDT".into());
    screen.paint(1280);
    assert!(button(&app, "Board and exchange").is_err(), "one button for each module");
    element(&app, "FlowRail::rail-board")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(market.get_modules_open());
    assert_eq!(market.get_modules_shown(), 1);
    assert_eq!(market.get_tab(), 1);
    assert_eq!(market.get_right(), 0);
    let window = element(&app, "App::modules-window")?;
    assert!(window.size().width >= 1200.);
    assert!(element(&app, "ModulesWindow::modules-swaps").is_err());
    market.set_modules_view(3);
    screen.paint(1280);
    assert_eq!(market.get_modules_shown(), 1);
    assert_eq!(market.get_tab(), 1);
    assert_eq!(market.get_right(), 0);
    market.set_board_available(false);
    screen.paint(1280);
    assert_eq!(market.get_modules_shown(), -1);
    market.set_board_available(true);
    screen.paint(1280);
    element(&app, "SheetHeader::dismiss")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(!market.get_modules_open());
    assert_eq!(market.get_tab(), 0);
    // a board opened from elsewhere comes up in the modules window
    market.set_tab(2);
    screen.paint(1280);
    assert!(market.get_modules_open());
    assert_eq!(market.get_modules_shown(), 1);
    app.hide()?;
    Ok(())
}

#[test]
fn instrument_payments_filter_in_place_and_open_in_full() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_payments_filter_in_place_and_open_in_full");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_detailed(true);
    app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
    let line = |who: &str, amount: &str, incoming: bool, contact: &str| crate::ui::OpLine {
        who: who.into(),
        sub: "sent · in block".into(),
        amount: amount.into(),
        tone: 0,
        show: false,
        block: "4 131 122".into(),
        incoming,
        contact: contact.into(),
        cancel: false, cancelled: false,
        ..Default::default()
    };
    app.set_all_ops(crate::model(vec![
        line("Ana", "-0.5", false, "Ana"),
        line("Incoming", "+2.0", true, ""),
        line("grin1qq…zz", "-1.0", false, ""),
    ]));
    screen.paint(1280);
    let shown = || ElementHandle::find_by_element_id(&app, "FeedRow::feed-value").count();
    assert_eq!(shown(), 3);
    for (filter, count) in [("Dashboard::feed-out", 2), ("Dashboard::feed-contacts", 1), ("Dashboard::feed-in", 1)] {
        element(&app, "Dashboard::feed-choice")?.invoke_accessible_default_action();
        screen.paint(1280);
        element(&app, filter)?.invoke_accessible_default_action();
        screen.paint(1280);
        assert_eq!(shown(), count, "{filter}");
        assert!(element(&app, filter).is_err(), "the kinds are put away once one is chosen");
    }
    element(&app, "Dashboard::feed-choice")?.invoke_accessible_default_action();
    screen.paint(1280);
    element(&app, "Dashboard::feed-in")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(shown(), 3, "a second press shows every payment again");

    button(&app, "Ana -0.5")?.invoke_accessible_default_action();
    screen.paint(1280);
    element(&app, "App::op-details")?;
    app.global::<crate::ui::OpCancel>().set_error("Cancellation refused".into());
    screen.paint(1280);
    assert!(element(&app, "App::detail-cancel-refusal")?.size().height > 0.);
    assert!(ElementHandle::find_by_accessible_label(&app, "4 131 122").next().is_some());
    app.set_sheet(0);
    screen.paint(1280);
    element(&app, "Dashboard::feed-choice")?.invoke_accessible_default_action();
    screen.paint(1280);
    element(&app, "Dashboard::feed-journal")?.invoke_accessible_default_action();
    assert_eq!(app.get_sheet(), 21);
    app.hide()?;
    Ok(())
}

#[test]
fn all_payments_open_the_filtered_record_and_its_identifiers() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::all_payments_open_the_filtered_record_and_its_identifiers");
    let screen = Screen::new()?;
    let kernel = format!("08{}", "ac".repeat(32));
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        let found = crate::ui::OpLine {
            who: "Found output".into(),
            amount: "+1".into(),
            incoming: true,
            output_commit: format!("09{}", "bc".repeat(32)).into(),
            ..Default::default()
        };
        let send = crate::ui::OpLine {
            who: "Ana".into(),
            amount: "−2.01".into(),
            fee: "0.01".into(),
            kernel_excess: kernel.as_str().into(),
            operation_id: "42".into(),
            ..Default::default()
        };
        app.set_all_ops(crate::model(vec![found, send]));
        // over a conversation: the main screen has a feed with the same lines
        app.set_page(4);
        app.set_sheet(21);
        screen.paint(width);
        button(&app, "Outgoing")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Ana −2.01")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_op_detail(), 1);
        assert!(ElementHandle::find_by_accessible_label(&app, &kernel).next().is_none());
        element(&app, "App::technical-toggle")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(ElementHandle::find_by_accessible_label(&app, &kernel).next().is_some());
        element(&app, "PathLine::copy-icon")?.invoke_accessible_default_action();
        assert_eq!(screen.clipboard.borrow().as_str(), kernel);
        // The sheet is on top of the history. Closing it keeps the selected filter.
        let close = ElementHandle::find_by_accessible_label(&app, "Close").last().ok_or("close details")?;
        close.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_op_detail(), -1);
        assert_eq!(button(&app, "Outgoing")?.accessible_checked(), Some(true));
        button(&app, "Incoming")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Found output +1")?.invoke_accessible_default_action();
        screen.paint(width);
        element(&app, "App::technical-toggle")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(ElementHandle::find_by_accessible_label(&app, "Kernel ID is unavailable for this record.").next().is_some());
        app.hide()?;
    }
    Ok(())
}

/// Audit 30 A1: under a filter of the journal each day is named over its
/// first line that is seen, so that no payment stands under another day.
#[test]
fn the_journal_names_the_day_of_every_line_left_by_a_filter() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::the_journal_names_the_day_of_every_line_left_by_a_filter");
    let screen = Screen::new()?;
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        crate::live::wire_qr(&app);
        let line = |who: &str, amount: &str, incoming: bool, day: &str, contact: &str, cancelled: bool| crate::ui::OpLine {
            who: who.into(), amount: amount.into(), incoming, day: day.into(), contact: contact.into(), cancelled,
            ..Default::default()
        };
        // the newest on top, as the wallet lists them
        app.set_all_ops(crate::model(vec![
            line("Ana", "−1", false, "Today", "Ana", false),
            line("Found output", "+2", true, "Today", "", false),
            line("Bo", "−3", false, "Yesterday", "Bo", true),
            line("Ana", "−4", false, "Yesterday", "Ana", false),
            line("Found output", "+5", true, "Yesterday", "", false),
            line("Bo", "+6", true, "9 December", "Bo", false),
        ]));
        app.set_op_contacts(crate::model(vec!["Ana".into(), "Bo".into()]));
        // over a conversation: the main screen has a feed with the same days
        app.set_page(4);
        app.set_sheet(21);
        screen.paint(width);
        // the days over the lines, from the top: each day once, over a line of its own
        let days = |app: &App| -> Vec<(String, String)> {
            let top = |label: &str| ElementHandle::find_by_accessible_label(app, label)
                .map(|e| e.absolute_position().y).fold(f32::NAN, f32::min);
            let mut heads: Vec<(f32, String)> = ["Today", "Yesterday", "9 December"].iter()
                .flat_map(|day| ElementHandle::find_by_accessible_label(app, day).map(|e| (e.absolute_position().y, (*day).to_owned())).collect::<Vec<_>>())
                .collect();
            heads.sort_by(|a, b| a.0.total_cmp(&b.0));
            // the first payment drawn under each head
            let rows = ["Ana −1", "Found output +2", "Bo −3", "Ana −4", "Found output +5", "Bo +6"];
            heads.into_iter().map(|(y, day)| {
                let under = rows.iter().map(|row| (top(row), *row)).filter(|(at, _)| *at > y)
                    .min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, row)| row.to_owned()).unwrap_or_default();
                (day, under)
            }).collect()
        };
        let pairs = |list: &[(&str, &str)]| list.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect::<Vec<_>>();
        assert_eq!(days(&app), pairs(&[("Today", "Ana −1"), ("Yesterday", "Bo −3"), ("9 December", "Bo +6")]), "all, {width}px");
        button(&app, "Incoming")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(days(&app), pairs(&[("Today", "Found output +2"), ("Yesterday", "Found output +5"), ("9 December", "Bo +6")]), "incoming, {width}px");
        button(&app, "Outgoing")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(days(&app), pairs(&[("Today", "Ana −1"), ("Yesterday", "Bo −3")]), "outgoing, {width}px");
        button(&app, "Canceled")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(days(&app), pairs(&[("Yesterday", "Bo −3")]), "cancelled, {width}px");
        if button(&app, "By contact").is_err() {
            let strip = element(&app, "OpsPage::history-filters")?;
            let p = strip.absolute_position();
            app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(p.x + strip.size().width / 2., p.y + 10.),
                delta_x: -900., delta_y: 0.,
            });
            screen.paint(width);
        }
        button(&app, "By contact")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(days(&app), pairs(&[("Today", "Ana −1"), ("Yesterday", "Ana −4")]), "by contact, {width}px");
        app.hide()?;
    }
    Ok(())
}

#[test]
fn instrument_payments_do_not_stretch_details_and_contacts() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::instrument_payments_do_not_stretch_details_and_contacts");
    let screen = Screen::new()?;
    for (width, height) in [(1100, 720), (1280, 900), (1600, HEIGHT)] {
        let app = screen.open(width)?;
        screen.window.set_size(PhysicalSize::new(u32::from(width), u32::from(height)));
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.global::<Settings>().set_requisites_collapsed(true);
        let market = app.global::<crate::ui::Marketplace>();
        market.set_board_available(true);
        market.set_board_enabled(true);
        market.set_board_route("direct".into());
        market.set_board_phase("consent".into());
        app.set_identity_made(true);
        screen.paint(width);
        assert!(crate::package01_tests::turn_card(&app));
        screen.paint(width);
        let geometry = || -> TestResult<_> {
            let left = element(&app, "Dashboard::flow-requisites")?;
            Ok((left.absolute_position(), left.size()))
        };
        let initial = geometry()?;
        let button = element(&app, "RequisitesCard::publish-contact")?;
        let wait = element(&app, "RequisitesCard::publish-wait")?;
        assert!(wait.absolute_position().y >= button.absolute_position().y + button.size().height - 1.);
        assert!(wait.size().width <= button.size().width + 1.);
        assert_eq!(button.accessible_enabled(), Some(true));
        for count in [1usize, 2, 0] {
            app.set_waiting(crate::model((0..count).map(|i| crate::ui::Waiting {
                who: format!("Chris {i}").into(),
                what: "has sent you a payment".into(),
                action: "Accept payment".into(),
                second: "Decline payment".into(), ..Default::default() }).collect()));
            app.set_contact_payments(crate::model((0..count).map(crate::live::sample_contact_payment).collect()));
            screen.paint(width);
            let (p,s) = geometry()?;
            assert!(// the decision at the top moves the whole page down, and nothing is stretched
                [(p.x-initial.0.x),(p.y-initial.0.y)+(s.height-initial.1.height),(s.width-initial.1.width)].iter().all(|d| d.abs() < 0.5), "{width}px with {count} active payments");
            let network = element(&app, "RequisitesCard::requisites-network")?;
            let details = element(&app, "Dashboard::flow-requisites")?;
            assert!(network.absolute_position().x + network.size().width <= details.absolute_position().x + details.size().width);
        }
        let service = std::rc::Rc::new(std::cell::Cell::new(0));
        let target = service.clone();
        market.on_network_center(move |id| target.set(id));
        button.invoke_accessible_default_action();
        assert_eq!(service.get(), 5);
        assert!(!market.get_modules_open());
        assert!(!market.get_direct_allowed() && market.get_own_contact() != "checking");
        app.hide()?;
    }
    Ok(())
}

/// Cancelling a waiting payment to a contact asks first. The
/// question stays with its payment while the list is refreshed under it,
/// and does not pass to another payment.
#[test]
fn cancelling_a_contact_payment_asks_first() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::cancelling_a_contact_payment_asks_first");
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    crate::set_language(&app, "en");
    let asked = Rc::new(RefCell::new(Vec::new()));
    let log = asked.clone();
    app.on_contact_payment_action(move |op, which| log.borrow_mut().push((op.to_string(), which)));
    let payment = |op: &str| crate::ui::ContactPayment {
        op: op.into(),
        who: "Anna".into(),
        status: "Waiting for the reply".into(),
        amount: "1.5".into(),
        can_cancel: true,
        ..Default::default()
    };
    app.set_contact_payments(crate::model(vec![payment("first")]));
    screen.paint(1280);
    app.global::<crate::ui::Activity>().set_open(3);
    screen.paint(1280);
    // Classic also shows the full payment card on the dashboard.
    button(&app, "Cancel the payment")?;
    assert!(asked.borrow().is_empty());
    assert!(button(&app, "Yes").is_err());
    button(&app, "Cancel the payment")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(asked.borrow().is_empty(), "one press cancels nothing");
    assert!(button(&app, "Cancel the payment").is_err());
    button(&app, "No")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert!(asked.borrow().is_empty() && button(&app, "Yes").is_err());

    button(&app, "Cancel the payment")?.invoke_accessible_default_action();
    screen.paint(1280);
    // the list is read anew under the question
    app.set_contact_payments(crate::model(vec![payment("first")]));
    screen.paint(1280);
    button(&app, "Yes")?;
    // another payment in its place is not the one that was asked about
    app.set_contact_payments(crate::model(vec![payment("second")]));
    screen.paint(1280);
    assert!(button(&app, "Yes").is_err());
    button(&app, "Cancel the payment")?.invoke_accessible_default_action();
    screen.paint(1280);
    button(&app, "Yes")?.invoke_accessible_default_action();
    screen.paint(1280);
    assert_eq!(*asked.borrow(), vec![("second".to_string(), 1)]);
    app.global::<crate::ui::Activity>().set_open(3);
    screen.paint(1280);
    let cancel = ElementHandle::find_by_accessible_label(&app, "Cancel the payment")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .last().checked()?;
    cancel.invoke_accessible_default_action();
    screen.paint(1280);
    button(&app, "No")?.invoke_accessible_default_action();
    assert_eq!(asked.borrow().len(), 1);
    app.hide()?;
    Ok(())
}

/// The question and its two answers fit the card on a phone in the wallet's languages.
#[test]
fn the_cancel_question_fits_a_phone() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::the_cancel_question_fits_a_phone");
    let screen = Screen::new()?;
    let app = screen.open(360)?;
    app.set_contact_payments(crate::model(vec![crate::ui::ContactPayment {
        op: "one".into(),
        who: "Anna".into(),
        status: "Waiting for the reply".into(),
        amount: "1.5".into(),
        can_cancel: true,
        ..Default::default()
    }]));
    for (language, cancel, question, yes, no) in [
        ("en", "Cancel the payment", "Cancel this payment?", "Yes", "No"),
        ("ru", "Отменить платёж", "Отменить этот платёж?", "Да", "Нет"),
        ("de", "Zahlung abbrechen", "Diese Zahlung abbrechen?", "Ja", "Nein"),
    ] {
        crate::set_language(&app, language);
        screen.paint(360);
        button(&app, cancel)?.invoke_accessible_default_action();
        screen.paint(360);
        let asked = ElementHandle::find_by_accessible_label(&app, question).next()
            .ok_or_else(|| TestFailure::new(format_args!("no question in {language}")))?;
        let (yes, no) = (button(&app, yes)?, button(&app, no)?);
        for (name, item) in [("question", &asked), ("yes", &yes), ("no", &no)] {
            let (x, width) = (item.absolute_position().x, item.size().width);
            assert!(x >= 0. && x + width <= 360. && width >= 24., "{language}: {name} at {x} is {width} wide");
        }
        assert!(asked.absolute_position().x + asked.size().width <= yes.absolute_position().x + 1., "{language}: the question runs under its answers");
        no.invoke_accessible_default_action();
        screen.paint(360);
    }
    app.hide()?;
    Ok(())
}

/// «back» returns to the window another one was opened from, but a
/// step of a payment is not such a window: the text of a payment, its signing
/// and an incoming payment, once closed, leave the main screen, and the form
/// before them does not come back.
#[test]
fn a_closed_step_of_a_payment_does_not_bring_the_form_back() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_closed_step_of_a_payment_does_not_bring_the_form_back");
    let screen = Screen::new()?;
    let width = 1280;
    let app = screen.open(width)?;
    crate::set_language(&app, "en");
    screen.paint(width);
    let walk = |steps: &[i32]| {
        for sheet in steps {
            app.set_sheet(*sheet);
            screen.paint(width);
        }
        app.set_sheet(0);
        screen.paint(width);
        screen.paint(width);
        app.get_sheet()
    };
    // sent: the form, then the text of the payment, closed
    assert_eq!(walk(&[1, 2]), 0, "Send, the text of the payment");
    // the reply pasted and signed
    assert_eq!(walk(&[1, 2, 3]), 0, "Send, the text, the signing");
    // received: the page, the incoming payment, the reply for the sender
    assert_eq!(walk(&[4, 5]), 0, "Receive, the incoming payment");
    assert_eq!(walk(&[4, 5, 2]), 0, "Receive, the incoming payment, the reply");
    // a window opened from another one still returns there
    assert_eq!(walk(&[14, 6]), 14, "the contacts, a new contact");
    app.set_sheet(0);
    screen.paint(width);
    assert_eq!(app.get_sheet(), 0);
    app.hide()?;
    Ok(())
}

#[test]
fn a_password_typed_at_once_never_lands_in_the_command_line() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_password_typed_at_once_never_lands_in_the_command_line");
    use slint::platform::{Key, WindowEvent};
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    let commands = app.global::<crate::ui::Commands>();
    let press = |text: slint::SharedString| {
        app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text });
    };
    let entered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    commands.on_switch_wallet_with({
        let entered = entered.clone();
        move |number, password| entered.borrow_mut().push((number, password.to_string()))
    });
    commands.set_switch_ask(2);
    screen.paint(1280);
    for key in ["s", "e", "c"] { press(key.into()); }
    assert!(commands.get_text().is_empty());
    press(Key::Return.into());
    assert_eq!(*entered.borrow(), [(2, "sec".to_string())], "the field had the focus from the start");
    app.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
    for key in ["k", "s", "r"] { press(key.into()); }
    app.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
    assert!(commands.get_text().is_empty());
    assert_eq!(app.get_sheet(), 0, "no window opens under the question");
    // a window over the page that has no field of its own
    commands.set_switch_ask(0);
    app.global::<crate::ui::NewWallet>().set_open(true);
    screen.paint(1280);
    press("z".into());
    assert!(commands.get_text().is_empty());
    app.hide()?;
    Ok(())
}

#[test]
fn center_owns_keyboard_until_escape() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::center_owns_keyboard_until_escape");
    use slint::platform::{Key, WindowEvent};
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    let theme = app.global::<crate::ui::Theme>();
    theme.set_name(crate::ui::ThemeName::Instrument);
    let center = app.global::<crate::ui::ConnectionCheck>();
    let commands = app.global::<crate::ui::Commands>();
    app.global::<crate::ui::Settings>().set_detailed(true);
    center.set_center_open(true);
    screen.paint(1280);
    let focus = commands.get_focus_ask();
    let press = |text: slint::SharedString| {
        app.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window().dispatch_event(WindowEvent::KeyReleased { text });
    };
    press("z".into());
    app.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
    for key in ["f", "k", "s", "r"] { press(key.into()); }
    app.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
    screen.paint(1280);
    assert!(commands.get_text().is_empty());
    assert_eq!(commands.get_focus_ask(), focus);
    assert_eq!(app.get_sheet(), 0);
    assert!(center.get_center_open());
    press(Key::Escape.into());
    for _ in 0..4 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(25));
        screen.paint(1280);
    }
    assert!(!center.get_center_open());
    app.hide()?;
    Ok(())
}

#[test]
fn balance_eye_keeps_the_wallet_usable_and_the_header_fits() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::balance_eye_keeps_the_wallet_usable_and_the_header_fits");
    let screen = Screen::new()?;
    for (width, flow) in [(360, false), (760, true), (1120, true), (1280, true)] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Settings>().set_detailed(true);
        let theme = app.global::<crate::ui::Theme>();
        theme.set_name(crate::ui::ThemeName::Instrument);
        app.set_active_problems(12);
        app.global::<crate::ui::Settings>().set_side_open(true);
        app.set_network("MAINNET".into());
        app.set_wallet_name("Wallet with a very long name to exercise compact headers".into());
        app.set_verified_chip("Waiting for the public nodes".into());
        app.set_balance("1234.5678901".into());
        screen.paint(width);
        if width == 360 {
            let lock = button(&app, "Lock the wallet")?;
            assert!(lock.absolute_position().x + lock.size().width <= f32::from(width),
                "the long sync status must leave room for locking");
        }
        if flow {
            app.set_all_ops(crate::model(["+0.01", "+12.23456789", "+0.000000001"].into_iter()
                .map(|value| crate::ui::OpLine {
                    amount: value.into(),
                    who: "Анна".into(),
                    sub: "Получено · в блоке".into(),
                    incoming: true,
                    ..Default::default()
                }).collect()));
            screen.paint(width);
            let positions: Vec<_> = ElementHandle::find_by_element_id(&app, "FeedRow::feed-value")
                .map(|row| row.absolute_position().x + row.size().width).collect();
            assert_eq!(positions.len(), 3);
            for x in &positions {
                assert!((x - positions.first().checked()?).abs() <= 1., "right edges at {width}px: {positions:?}");
            }
            let mut previous = 0.;
            for id in ["Dashboard::flow-send", "Dashboard::flow-receive"] {
                let action = element(&app, id)?;
                let left = action.absolute_position().x;
                let right = left + action.size().width;
                let chat = if width < 1100 { 300. } else { 420. };
                assert!(left >= previous && right <= f32::from(width) - chat, "{id} at {left}..{right} on {width}px");
                previous = right;
            }
            let mut previous = 0.;
            // With problems listed the header says so in one word
            for label in ["There are problems", "Lock"] {
                let action = button(&app, label)?;
                let left = action.absolute_position().x;
                let right = left + action.size().width;
                assert!(left >= previous && right <= f32::from(width),
                    "{label} at {left}..{right} conflicts with previous end {previous} or width {width}");
                previous = right;
            }
        }
        let money = app.global::<crate::ui::Money>();
        button(&app, "Hide balance")?.invoke_accessible_default_action();
        app.set_balance("0.125".into());
        screen.paint(width);
        assert!(money.get_concealed() && !app.get_private_screen());
        assert_eq!(app.get_balance().as_str(), "0.125");
        assert_eq!(money.invoke_display(app.get_balance()).as_str(), "••••••");
        button(&app, "Show balance")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(!money.get_concealed());
        assert_eq!(money.invoke_display(app.get_balance()).as_str(), "0.125");
        if let Some(dir) = std::env::var_os("GRIN_HEADER_IMAGES") {
            crate::set_language(&app, "ru");
            theme.set_tint(crate::ui::Tint::Aurora);
            screen.window.set_size(PhysicalSize::new(u32::from(width), 840));
            app.set_wallet_name("Основа (1)".into());
            app.set_tor_on(true);
            app.global::<crate::ui::Lamps>().set_tor_tone(1);
            app.set_verified_good(true);
            app.set_balance("1234.5678901".into());
            let market = app.global::<crate::ui::Marketplace>();
            market.set_board_available(true);
            market.set_board_enabled(true);
            market.set_board_phase("ready".into());
            market.set_board_route("tor".into());
            market.set_feed_state("ready".into());
            market.set_exchange_available(true);
            market.set_exchange_enabled(true);
            market.set_exchange_ready(true);
            market.set_exchange_route("tor".into());
            app.set_verified_chip("Синхронизировано за 15 с".into());
            screen.paint(width);
            crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("wallet-{width}.bmp")))?;
        }
        if flow {
            let logo = button(&app, "GrinSight")?;
            for _ in 0..3 { logo.invoke_accessible_default_action(); }
            assert!(app.global::<crate::ui::BearMark>().get_classic());
        }
        app.hide()?;
    }
    Ok(())
}

#[test]
fn privacy_keeps_the_wallet_open_and_paints_no_personal_data() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::privacy_keeps_the_wallet_open_and_paints_no_personal_data");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "ru");
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.global::<crate::ui::Theme>().set_name(crate::ui::ThemeName::Instrument);
        app.global::<crate::ui::Theme>().set_tint(crate::ui::Tint::Honey);
        app.set_balance("15.12345678".into());
        app.set_verified_chip("ПРОВЕРЕНО".into());
        app.set_verified_good(true);
        screen.window.set_size(PhysicalSize::new(u32::from(width), 780));
        let lamps = app.global::<crate::ui::Lamps>();
        lamps.set_chain_verified(true);
        lamps.set_tor("подключается".into());
        lamps.set_tor_tone(3);
        lamps.set_nostr("работает".into());
        lamps.set_nostr_tone(1);
        screen.paint(width);
        if width == 360 {
            // A finished check with nothing in Problems is one word on a phone
            button(&app, "Всё работает")?.invoke_accessible_default_action();
            assert!(app.get_phone_status());
            app.set_phone_status(false);
            screen.paint(width);
            let details = element(&app, "PhoneBalance::my-details")?;
            assert_eq!(details.accessible_label().as_deref(), Some("Моя визитка"));
            details.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(details.accessible_checked(), Some(true));
            // With the address and message key present the scan button can
            // be below the fold. Slint skips clipped elements during lookup.
            let scroll = |delta_y| {
                app.window().dispatch_event(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(170., 380.), delta_x: 0., delta_y,
                });
                screen.paint(width);
            };
            let visible = |label| -> TestResult<()> {
                let action = button(&app, label)?;
                let pos = action.absolute_position();
                let size = action.size();
                assert!(size.width >= 44. && pos.x >= 0. && pos.x + size.width <= 360., "{label}");
                assert!(pos.y >= 0. && pos.y + size.height <= 780., "{label}");
                Ok(())
            };
            scroll(-280.);
            visible("Найти монеты")?;
            scroll(280.);
            visible("Скрыть личные данные")?;
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join("privacy-entry.bmp"))?;
            }
        }
        if width != 360 {
            element(&app, "FlowRail::rail-more")?.invoke_accessible_default_action();
            screen.paint(width);
        }
        button(&app, "Скрыть личные данные")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(app.get_private_screen() && !app.get_chat_pane_visible() && !app.get_board_thread_visible());
        assert_eq!(app.get_page(), 1);
        let paint = || {
            crate::keys_tests::draw(&screen.window).into_iter().map(|p| [p.red, p.green, p.blue, p.alpha]).collect::<Vec<_>>()
        };
        let covered = paint();
        app.set_balance("0.123".into());
        app.set_address_full("changed".into());
        app.set_sheet(4);
        screen.paint(width);
        assert!(covered == paint(), "covered frame changed at {width}");
        if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
            crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("privacy-{width}.bmp")))?;
        }
        button(&app, "Показать личные данные")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(!app.get_private_screen() && app.get_sheet() == 4);
        assert_eq!(app.get_balance().as_str(), "0.123");
        if width > 360 {
            use slint::platform::{Key, WindowEvent};
            for text in [Key::Control.into(), Key::Shift.into(), slint::SharedString::from("H")] {
                app.window().dispatch_event(WindowEvent::KeyPressed { text });
            }
            for text in [slint::SharedString::from("H"), Key::Shift.into(), Key::Control.into()] {
                app.window().dispatch_event(WindowEvent::KeyReleased { text });
            }
            screen.paint(width);
            assert!(app.get_private_screen(), "hide while receiving");
            app.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Escape.into() });
            app.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Escape.into() });
            app.set_page(0);
            screen.paint(width);
            assert!(app.get_private_screen(), "lock and Escape must not expose the wallet");
        }
        app.hide()?;
    }
    Ok(())
}

pub(crate) use crate::language::PALETTES;

#[test]
fn aurora_is_selectable_and_reversible() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::aurora_is_selectable_and_reversible");
    use crate::ui::{Theme, ThemeName, Tint};
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "ru");
        let theme = app.global::<Theme>();
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(Tint::Honey);
        app.set_balance("7.50".into());
        app.set_wallet_name("Демо".into());
        app.set_network("TESTNET".into());
        screen.window.set_size(PhysicalSize::new(u32::from(width), if width == 360 { 780 } else { 900 }));
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.set_sheet(16);
        screen.paint(width);
        let capture = |colour: &str, name: &str| -> Result<(), String> {
            if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
                let file = format!("{colour}-{name}-{width}.bmp");
                crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(file))?;
            }
            Ok(())
        };
        let statuses = || (theme.get_state_ok(), theme.get_state_busy(), theme.get_state_alert(), theme.get_warn());
        let common = statuses();
        for (tint, name, label) in PALETTES {
            let tile = button(&app, label)?;
            assert!(tile.size().width >= 44. && tile.absolute_position().x + tile.size().width <= f32::from(width));
            tile.invoke_accessible_default_action();
            screen.paint(width);
            assert_eq!(theme.get_tint(), tint);
            // one meaning, one colour in the dark themes; the light one has its own
            assert_eq!(statuses() == common, tint != Tint::Day, "{name}");
            let luminance = |color: slint::Color| {
                let linear = |byte: u8| {
                    let x = f64::from(byte) / 255.0;
                    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
                };
                0.2126 * linear(color.red()) + 0.7152 * linear(color.green()) + 0.0722 * linear(color.blue())
            };
            let (accent, over) = (luminance(theme.get_accent()), luminance(theme.get_on_accent()));
            let contrast = (accent.max(over) + 0.05) / (accent.min(over) + 0.05);
            assert!(contrast >= 4.5, "{name}: {contrast}");
            capture(name, "settings")?;
        }
        button(&app, "ЧБ и мёд")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(theme.get_tint(), Tint::Honey);
        theme.set_tint(Tint::Forest);
        screen.paint(width);
        button(&app, "Сияние")?.invoke_accessible_default_action();
        assert_eq!(theme.get_tint(), Tint::Aurora);
        for (tint, name, _) in PALETTES {
            theme.set_tint(tint);
            app.set_sheet(0);
            screen.paint(width);
            capture(name, "classic")?;
            app.set_sheet(4);
            screen.paint(width);
            capture(name, "receive")?;
        }

        // The compact dashboard keeps every digit and the unit on screen.
        app.set_sheet(0);
        crate::fill_sample(&app);
        app.set_wallet_name("Демо".into());
        app.set_network("TESTNET".into());
        theme.set_name(ThemeName::Instrument);
        for amount in ["7.539730479", "123456789.123456789"] {
            app.set_balance(amount.into());
            screen.paint(width);
            let digits = element(&app, if width >= 760 { "Dashboard::flow-balance" } else { "BalanceAmount::digits" })?;
            let unit = element(&app, if width >= 760 { "Dashboard::flow-unit" } else { "BalanceAmount::unit" })?;
            assert!(digits.size().width > 0.);
            assert!(digits.absolute_position().x + digits.size().width <= unit.absolute_position().x);
            assert!(unit.absolute_position().x + unit.size().width <= f32::from(width) - 12.);
        }
        app.set_balance("24.137".into());
        use slint::Model;
        app.set_all_ops(crate::model(app.get_ops().iter().map(|op| crate::ui::OpLine {
            // Pending credits and debits share the same warning colour.
            incoming: op.amount.starts_with('+'), who: op.who, sub: op.sub, amount: op.amount,
            tone: op.tone, ..Default::default()
        }).collect()));
        for (tint, name, _) in PALETTES {
            theme.set_tint(tint);
            screen.paint(width);
            capture(name, "instrument")?;
        }
        app.hide()?;
    }
    Ok(())
}

#[test]
fn raised_button_keeps_its_target_and_opens_receive_on_release() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::raised_button_keeps_its_target_and_opens_receive_on_release");
    use crate::ui::{Theme, ThemeName, Tint};
    use slint::platform::{PointerEventButton, WindowEvent};
    let screen = Screen::new()?;
    let app = screen.open(1280)?;
    let theme = app.global::<Theme>();
    theme.set_name(ThemeName::Instrument);
    theme.set_tint(Tint::Aurora);
    screen.window.set_size(PhysicalSize::new(1280, 900));
    screen.paint(1280);
    let receive = element(&app, "Dashboard::flow-receive")?;
    let (origin, size) = (receive.absolute_position(), receive.size());
    let position = slint::LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.);
    app.window().dispatch_event(WindowEvent::PointerMoved { position });
    app.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    screen.paint(1280);
    assert_eq!(receive.absolute_position(), origin);
    assert_eq!(receive.size(), size);
    assert_eq!(app.get_sheet(), 0);
    app.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    screen.paint(1280);
    assert_eq!(app.get_sheet(), 4);
    app.hide()?;
    Ok(())
}

#[test]
fn deleting_a_contact_and_clearing_the_chat_keep_separate_confirmations() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::deleting_a_contact_and_clearing_the_chat_keep_separate_confirmations");
    let screen = Screen::new()?;
    for width in [360, 1280] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        app.set_contacts(crate::model(["Ana", "Boris"].into_iter().map(|name| crate::ui::Contact {
            name: name.into(),
            ..Default::default()
        }).collect()));
        let removed = Rc::new(Cell::new(None));
        let cleared = Rc::new(Cell::new(None));
        let observed = removed.clone();
        app.on_contact_remove(move |i| observed.set(Some(i)));
        let observed = cleared.clone();
        app.on_chat_clear(move |i, notify| observed.set(Some((i, notify))));
        let notice = "Tell the contact that you cleared the history";

        app.set_clear_asking(1);
        screen.paint(width);
        assert_eq!(button(&app, notice)?.accessible_checked(), Some(false));
        button(&app, notice)?.invoke_accessible_default_action();
        button(&app, "Clear")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_clear_asking(), -1);
        assert_eq!(cleared.take(), Some((1, true)));
        assert_eq!(removed.get(), None);

        app.set_remove_asking(0);
        screen.paint(width);
        assert!(button(&app, notice).is_err());
        button(&app, "Cancel")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(app.get_remove_asking(), -1);
        assert_eq!(removed.get(), None);
        app.set_remove_asking(1);
        screen.paint(width);
        button(&app, "Delete")?.invoke_accessible_default_action();
        screen.paint(width);
        assert_eq!(removed.get(), Some(1));
        assert_eq!(cleared.get(), None);
        assert_eq!(app.get_remove_asking(), -1);
        app.hide()?;
    }
    Ok(())
}

#[test]
fn a_new_contact_begins_with_three_ways_and_the_fields_come_when_asked() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::a_new_contact_begins_with_three_ways_and_the_fields_come_when_asked");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        let market = app.global::<crate::ui::Marketplace>();
        market.set_board_available(true);
        app.set_contact_v2_available(true);
        app.set_sheet(6);
        screen.paint(width);
        let top = |label: &str| -> TestResult<f32> { Ok(button(&app, label)?.absolute_position().y) };
        assert!(top("Find on the board")? < top("Paste contact card")? && top("Paste contact card")? < top("Enter a key or address")?);
        if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
            crate::set_language(&app, "ru");
            screen.paint(width);
            crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("new-contact-{width}.bmp")))?;
            crate::set_language(&app, "en");
            screen.paint(width);
        }
        for hidden in ["Save contact", "From a file", "Saved cards", "Move identity", "Signed requests via Nostr"] {
            assert!(button(&app, hidden).is_err(), "{hidden} at {width}px");
        }
        button(&app, "Other ways")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Saved cards")?;
        button(&app, "Enter a key or address")?.invoke_accessible_default_action();
        screen.paint(width);
        button(&app, "Save contact")?;
        app.set_sheet(0);
        screen.paint(width);
        app.set_sheet(6);
        screen.paint(width);
        market.set_board_enabled(true);
        button(&app, "Find on the board")?.invoke_accessible_default_action();
        assert_eq!((app.get_sheet(), app.get_page()), (0, 1));
        screen.paint(width);
        assert!(app.global::<crate::ui::People>().get_open() && !market.get_modules_open(), "the people of the board stand in the one list");
        app.hide()?;
    }
    Ok(())
}

#[test]
fn an_empty_list_of_people_offers_to_be_found_and_to_look_around() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("card_tests::an_empty_list_of_people_offers_to_be_found_and_to_look_around");
    let screen = Screen::new()?;
    for width in [1280u16, 360] {
        let app = screen.open(width)?;
        crate::set_language(&app, "en");
        // the simple view offers this in "Add a person"
        app.global::<crate::ui::Settings>().set_detailed(true);
        app.set_contacts(crate::model(Vec::new()));
        app.set_contact_names(crate::model(Vec::new()));
        app.set_live(true);
        let market = app.global::<crate::ui::Marketplace>();
        market.set_board_available(true);
        market.set_board_enabled(true);
        market.set_board_phase("ready".into());
        let keys = Rc::new(Cell::new(0));
        let made = keys.clone();
        app.on_make_identity(move || made.set(made.get() + 1));
        let asked = Rc::new(Cell::new(0));
        let seen = asked.clone();
        market.on_check_own_contact(move || seen.set(seen.get() + 1));
        app.set_identity_made(false);
        screen.paint(width);
        if let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") {
            crate::set_language(&app, "ru");
            screen.paint(width);
            crate::snapshot::draw(&screen.window, &std::path::Path::new(&dir).join(format!("no-people-{width}.bmp")))?;
            crate::set_language(&app, "en");
            screen.paint(width);
        }
        let shown: &[&str] = if width == 360 { &["Publish my contact", "See all published contacts"] }
            else { &["Publish my contact", "See all published contacts", "Add a contact"] };
        for &label in shown {
            let item = button(&app, label)?;
            assert!(item.absolute_position().x >= 0. && item.absolute_position().x + item.size().width <= f32::from(width), "{label} at {width}px");
        }
        // without a key there is nothing to publish yet: the key comes first
        element(&app, "BoardStart::start-publish")?.invoke_accessible_default_action();
        assert_eq!((keys.get(), asked.get()), (1, 0));
        app.set_identity_made(true);
        screen.paint(width);
        element(&app, "BoardStart::start-publish")?.invoke_accessible_default_action();
        assert_eq!((keys.get(), asked.get()), (1, 1), "the board is asked, nothing is sent");
        assert!(!market.get_compose());
        market.set_own_contact("yes".into());
        screen.paint(width);
        assert!(button(&app, "Show my contact").is_ok() && button(&app, "Publish my contact").is_err());
        element(&app, "BoardStart::start-browse")?.invoke_accessible_default_action();
        screen.paint(width);
        assert!(app.global::<crate::ui::People>().get_open() && !market.get_modules_open(), "one list of people");
        app.hide()?;
    }
    Ok(())
}
