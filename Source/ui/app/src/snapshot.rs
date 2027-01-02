use super::*;
use super::sample::{fill_sample_sheets, sample_facts, sample_journal};
use fly_safe_display::amount;
use ui::{ChatLine, Op};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{Model, PhysicalSize};

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 960;
/// Pixels to a point in the pictures: 1, or 2 for pictures that go
/// into print (`GRINSIGHT_SNAPSHOT_SCALE=2`).
static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn scale() -> u32 {
    SCALE.load(std::sync::atomic::Ordering::Relaxed)
}
/// Height of the pictures in points: the window's own, or enough for
/// the whole main screen (`GRINSIGHT_SNAPSHOT_TALL`).
static TALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn height() -> u32 {
    if TALL.load(std::sync::atomic::Ordering::Relaxed) {
        1500
    } else {
        HEIGHT
    }
}

fn phone_width() -> u32 {
    std::env::var("GRINSIGHT_SNAPSHOT_PHONE").ok()
        .and_then(|w| w.parse::<u32>().ok())
        .filter(|w| (280..=600).contains(w))
        .unwrap_or(430)
}

fn contact_cards(window: &Rc<MinimalSoftwareWindow>, app: &App, dir: &Path, prefix: &str) -> Result<(), String> {
    const OWNER: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
    const CONTACT: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    let key = app.get_phrase();
    let has_key = app.get_identity_made();
    let previous_address = app.get_address_full();
    let address = fly_safe_display::address_of_key(&[1; 32], false);
    app.set_page(1);
    app.set_phrase(OWNER.into());
    app.set_identity_made(true);
    app.set_address_full(address.as_str().into());
    app.set_sheet(23);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join(format!("{prefix}my-contact-card.bmp")))?;
    app.set_sheet(0);
    app.set_phrase(key);
    app.set_identity_made(has_key);
    app.set_address_full(previous_address);

    app.set_contact_card_filled(true);
    app.set_contact_edit_name(tr("Paul", "Павел").into());
    app.set_contact_edit_npub(CONTACT.into());
    app.set_contact_edit_address(address.into());
    app.set_sheet(6);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join(format!("{prefix}contact-card-preview.bmp")))?;
    app.set_sheet(0);
    app.set_contact_card_filled(false);
    app.set_contact_edit_name(SharedString::new());
    app.set_contact_edit_npub(SharedString::new());
    app.set_contact_edit_address(SharedString::new());
    Ok(())
}

fn contact_payments(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path, prefix: &str) -> Result<(), String> {
    app.set_page(1);
    app.set_sheet(0);
    let pictures = [
        "contact-payment-replying", "contact-payment-signed",
        "contact-payment-expired", "contact-payment-tor",
    ];
    for (state, name) in pictures.into_iter().enumerate() {
        app.set_contact_payments(model(vec![live::sample_contact_payment(state)]));
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}{name}.bmp")))?;
    }
    app.set_contact_payments(model(Vec::new()));
    app.set_tor_on(true);
    app.set_nostr_on(true);
    app.set_sheet(1);
    app.set_send_to(0);
    app.set_send_amount("1.5".into());
    app.set_send_quote_ready(true);
    app.set_send_quote_line(fill(tr("Network fee {} GRIN · recipient gets {} · total debit {}", "Комиссия сети {} GRIN · получатель получит {} · спишется {}"), &["0.023", "1.5", "1.523"]).into());
    for (retry, name) in [(false, "contact-send"), (true, "contact-payment-retry")] {
        app.set_send_contact_retry(retry);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}{name}.bmp")))?;
    }
    app.set_send_contact_retry(false);
    app.set_sheet(0);
    app.set_send_to(-1);
    Ok(())
}

fn opening_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
    app.set_page(0);
    app.set_live(true);
    app.set_has_profile(true);
    app.set_busy(true);
    app.show().map_err(|e| e.to_string())?;
    for language in ["ru", "en", "zh"] {
        set_language(app, language);
        for (width, height) in [(360, 800), (390, 844), (WIDTH, HEIGHT)] {
            app.global::<Device>().set_phone(width < WIDTH);
            window.set_size(PhysicalSize::new(width, height));
            for (loading, label, seconds) in [(false, "checking", 1), (true, "loading", 3)] {
                app.set_opening_loading(loading);
                app.set_opening_elapsed(live::span_words(seconds).into());
                slint::platform::update_timers_and_animations();
                draw(window, &dir.join(format!("login-{language}-{width}-{label}.bmp")))?;
            }
        }
    }
    Ok(())
}

fn setup_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
    use ui::SetupStage::{Automatic, DirectNotice, Failed, Hidden, Running, Success, Sync};
    let check = app.global::<ui::ConnectionCheck>();
    app.set_live(true);
    app.set_has_profile(true);
    app.global::<ui::ReleaseNews>().set_available(true);
    app.set_testnet(true);
    app.set_network("TESTNET".into());
    app.set_wallet_name("Test".into());
    app.set_balance(amount(0).into());
    app.show().map_err(|e| e.to_string())?;
    for language in ["ru", "en", "zh"] {
        set_language(app, language);
        fill_common(app);
        check.set_elapsed("0:37".into());
        check.set_attempt(fill(tr("Trying: {}", "Пробуем: {}"), &[tr("obfs4 bridges", "мосты obfs4")]).into());
        check.set_setup_way("Snowflake".into());
        check.set_relay_answered(2);
        check.set_relay_total(3);
        for (width, height) in [(360, 800), (390, 844), (WIDTH, HEIGHT)] {
            app.global::<Device>().set_phone(width < WIDTH);
            window.set_size(PhysicalSize::new(width, height));
            for (stage, name) in [(Hidden, "options"), (Automatic, "automatic-help"), (Sync, "sync"),
                (Running, "checking"), (Success, "success"), (Failed, "failed"), (DirectNotice, "direct-notice")] {
                let question = matches!(stage, Automatic | Sync);
                app.set_tor_on(stage == Success);
                check.set_direct_active(stage == DirectNotice);
                check.set_pending(!matches!(stage, DirectNotice | Success));
                app.set_page(if question || stage == Hidden { 0 } else { 1 });
                app.set_options_open(stage == Hidden);
                app.set_busy(question);
                app.set_opening_loading(question);
                app.set_opening_elapsed(if question { live::span_words(1).into() } else { SharedString::new() });
                check.set_setup_stage(stage);
                check.set_setup_help(stage == Automatic);
                slint::platform::update_timers_and_animations();
                draw(window, &dir.join(format!("setup-{language}-{width}-{name}.bmp")))?;
            }
        }
    }
    Ok(())
}

/// The first start before any wallet (`GRINSIGHT_SNAPSHOT_FIRST=1`):
/// the page of the password, the three cards and the choices, wide and on a
/// phone. Russian unless another language is asked for.
fn first_start_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
    let language = std::env::var("GRINSIGHT_SNAPSHOT_LANG").unwrap_or_else(|_| "ru".into());
    set_language(app, &language);
    app.set_page(0);
    app.set_live(true);
    app.set_has_profile(false);
    app.show().map_err(|e| e.to_string())?;
    let onboarding = app.global::<ui::Onboarding>();
    for (width, height) in [(WIDTH, HEIGHT), (390, 844)] {
        app.global::<Device>().set_phone(width < WIDTH);
        window.set_size(PhysicalSize::new(width.saturating_mul(scale()), height.saturating_mul(scale())));
        onboarding.set_open(false);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("first-{width}-login.bmp")))?;
        onboarding.set_open(true);
        let screens: [(i32, i32, i32, &str); 5] = [(2, 0, 0, "card-addresses"),
            (2, 1, 0, "card-privacy"), (2, 2, 0, "card-ways"), (3, 0, 0, "setup"), (3, 0, 2, "setup-by-service")];
        for (step, card, mode, name) in screens {
            onboarding.set_step(step);
            onboarding.set_tour(step == 2);
            onboarding.set_card(card);
            onboarding.set_mode(mode);
            slint::platform::update_timers_and_animations();
            draw(window, &dir.join(format!("first-{width}-{name}.bmp")))?;
        }
    }
    // after the first unlock: the three ways on the new wallet
    onboarding.set_open(false);
    onboarding.set_ways_open(true);
    fill_sample(app);
    app.set_page(1);
    app.set_sheet(0);
    for (width, height) in [(WIDTH, HEIGHT), (390, 844)] {
        app.global::<Device>().set_phone(width < WIDTH);
        window.set_size(PhysicalSize::new(width.saturating_mul(scale()), height.saturating_mul(scale())));
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("first-{width}-ways.bmp")))?;
    }
    Ok(())
}

/// The sheet at the first "Receive": the password, the words, one of them
/// touched. The words are made up.
fn words_first_screens(app: &App, shot: impl Fn(&str) -> Result<(), String>) -> Result<(), String> {
    let asked = app.global::<ui::WordsFirst>();
    asked.set_due(true);
    asked.set_step(0);
    app.set_page(1);
    app.set_sheet(4);
    // the sheet starts its scrolled part anew at each step, on the next turn
    let turn = || for _ in 0..3 { slint::platform::update_timers_and_animations(); };
    turn();
    shot("0-password")?;
    asked.set_words(model(super::sample::SAMPLE_WORDS.iter().map(|w| SharedString::from(*w)).collect()));
    asked.set_step(1);
    turn();
    shot("1-words")?;
    asked.set_words(model(Vec::new()));
    asked.set_number(11);
    asked.set_found(1);
    asked.set_choice(model(["eleven", "five", "nine", "seventeen", "twenty", "wallet"].into_iter().map(SharedString::from).collect()));
    asked.set_step(2);
    turn();
    shot("2-touch")?;
    app.set_sheet(0);
    turn();
    asked.set_due(false);
    asked.set_step(0);
    asked.set_found(0);
    asked.set_choice(model(Vec::new()));
    Ok(())
}

/// The phone alone (`GRINSIGHT_SNAPSHOT_PHONE_ONLY=1`): the parts of the
/// wallet page the bar at the bottom picks, the opened mark of the
/// header, and three windows. Russian unless another language is asked for.
fn phone_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
    app.show().map_err(|e| e.to_string())?;
    window.set_size(PhysicalSize::new(phone_width().saturating_mul(scale()), 930u32.saturating_mul(scale())));
    app.global::<Device>().set_phone(true);
    app.global::<Theme>().set_name(ThemeName::Instrument);
    let asked = std::env::var("GRINSIGHT_SNAPSHOT_LANG").ok();
    set_language(app, asked.as_deref().and_then(crate::language::known).unwrap_or("ru"));
    fill_sample(app);
    fill_sample_sheets(app);
    app.set_page(1);
    // the modules a release carries, so the row of ways shows all four
    app.global::<ui::Marketplace>().set_board_available(true);
    app.global::<ui::Marketplace>().set_exchange_available(true);
    let shots = [
        (0, 0, "phone-wallet"),
        (2, 0, "phone-tab-people"),
        (3, 0, "phone-tab-more"),
        (0, 1, "phone-send"),
        (0, 4, "phone-receive"),
        (0, 16, "phone-settings"),
    ];
    for (tab, sheet, what) in shots {
        // the bar opens People over the wallet part
        app.global::<ui::People>().set_open(tab == 2);
        app.set_phone_tab(if tab == 2 { 0 } else { tab });
        app.set_sheet(sheet);
        std::thread::sleep(std::time::Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{what}.bmp")))?;
    }
    // payments that are not finished: the way out on the line itself
    app.set_phone_tab(0);
    app.set_sheet(0);
    app.set_waiting(model(Vec::new()));
    app.set_ops(model(vec![
        Op { who: name(tr("Anna", "Аня")), sub: tr("waiting for you to confirm", "ждёт вашего подтверждения").into(), amount: "−0.50".into(), tone: 2, show: true, cancel: true, cancelled: false },
        Op { who: name(tr("Paul", "Павел")), sub: tr("in the network, waiting for a block", "в сети, ждёт блока").into(), amount: "−2.00".into(), tone: 2, show: true, cancel: false, cancelled: false },
        Op { who: tr("Incoming", "Входящий").into(), sub: tr("in block 4 118 590", "в блоке 4 118 590").into(), amount: "+0.06".into(), tone: 1, show: false, cancel: false, cancelled: false },
    ]));
    app.set_verified_chip(tr("NEW BLOCK", "НОВЫЙ БЛОК").into());
    app.set_verified_good(true);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join("phone-ops-cancel.bmp"))?;
    app.global::<ui::OpCancel>().set_asked(0);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join("phone-ops-cancel-asked.bmp"))?;
    app.global::<ui::OpCancel>().set_asked(-1);
    // the page of the password with two wallets side by side
    let wallets = app.global::<ui::Wallets>();
    wallets.set_list(model(vec![
        ui::WalletSlot { number: 1, testnet: false, current: true, unavailable: false },
        ui::WalletSlot { number: 2, testnet: true, current: false, unavailable: false },
    ]));
    wallets.set_available(true);
    wallets.set_can_add(true);
    wallets.set_open(true);
    app.set_sheet(0);
    app.set_has_profile(true);
    app.set_live(true);
    app.set_page(0);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join("phone-login-wallets.bmp"))?;
    // wallet words on the phone: the wallet's own keys, not the phone's keyboard
    crate::words::wire(app);
    wallets.set_open(false);
    app.set_page(3);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join("phone-words-restore.bmp"))?;
    Ok(())
}

/// The main screen, the help and the finds of the line and
/// the four steps of the first window, in four languages and three widths.
fn flow_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
    app.show().map_err(|e| e.to_string())?;
    live::wire_composer_helpers(app);
    live::wire_commands(app);
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.global::<Theme>().set_tint(ui::Tint::Honey);
    app.global::<Device>().set_phone(false);
    let market = app.global::<ui::Marketplace>();
    market.set_board_available(true);
    market.set_exchange_available(true);
    let commands = app.global::<ui::Commands>();
    let welcome = app.global::<ui::Welcome>();
    for language in ["en", "ru", "de", "ja", "tr", "es"] {
        set_language(app, language);
        fill_sample(app);
        app.set_sheet(0);
        app.set_page(1);
        for (width, height) in [(900, 760), (WIDTH, HEIGHT), (1440, 900)] {
            window.set_size(PhysicalSize::new(width, height));
            let shot = |name: &str| {
                slint::platform::update_timers_and_animations();
                draw(window, &dir.join(format!("flow-{language}-{width}-{name}.bmp")))
            };
            welcome.set_open(false);
            commands.set_open(false);
            commands.set_text("".into());
            shot("home")?;
            // The feed by days, and the chain being checked
            let gauge = app.global::<ui::Gauge>();
            let line = |who: &str, amount: &str, incoming: bool, day: &str| ui::OpLine {
                who: who.into(), sub: tr("in a block", "в блоке").into(), amount: amount.into(),
                incoming, day: day.into(), block: "4 134 300".into(), ..Default::default()
            };
            let (way, today, earlier) = (tr("Under way", "В пути"), tr("Today", "Сегодня"), tr("Yesterday", "Вчера"));
            app.set_all_ops(model(vec![
                line(tr("Anna", "Аня"), "−0.50", false, way),
                line(tr("Pavel", "Павел"), "+2.00", true, today),
                line(tr("Incoming", "Входящий"), "+0.06", true, today),
                line("«Coffee»", "−1.20", false, earlier),
            ]));
            gauge.set_shown(true);
            gauge.set_from("4 134 220".into());
            gauge.set_to("4 196 870".into());
            gauge.set_at(0.62);
            gauge.set_good(true);
            shot("feed")?;
            gauge.set_shown(false);
            app.set_all_ops(model(Vec::new()));
            commands.set_open(true);
            shot("line-help")?;
            commands.set_text(if language == "ru" { "мосты" } else { "tor" }.into());
            shot("line-tor")?;
            commands.set_text(if language == "ru" { "заплатить 1.5" } else { "pay 1.5" }.into());
            shot("line-pay")?;
            commands.set_text("zzz".into());
            shot("line-nothing")?;
            commands.set_open(false);
            commands.set_text("".into());
            welcome.set_open(true);
            for (step, name) in [(0, "welcome-1"), (1, "welcome-2"), (2, "welcome-3"), (3, "welcome-4"), (4, "welcome-5")] {
                welcome.set_step(step);
                shot(name)?;
            }
            welcome.set_open(false);
            welcome.set_step(0);
        }
    }
    Ok(())
}

fn marketplace_screens(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path) -> Result<(), String> {
    use slint::platform::WindowEvent;
    use slint::LogicalPosition;

    app.show().map_err(|e| e.to_string())?;
    live::wire_composer_helpers(app);
    // The wallet draws only Прибор now, in its tints
    app.global::<Theme>().set_name(ThemeName::Instrument);
    // This build draws the stream, in black and white
    app.global::<Theme>().set_tint(ui::Tint::Honey);
    let market = app.global::<ui::Marketplace>();
    let id = SharedString::from("01".repeat(32));
    for language in ["en", "ru"] {
        set_language(app, language);
        fill_sample(app);
        app.set_sheet(0);
        app.set_page(1);
        app.set_testnet(true);
        app.set_network("TESTNET".into());
        app.set_waiting(model(Vec::new()));
        app.set_wait_note("".into());
        app.set_ops(model(Vec::new()));
        for (width, height) in [(360, 800), (390, 844), (440, 844), (WIDTH, HEIGHT), (1440, 1191)] {
            app.global::<Device>().set_phone(width < WIDTH);
            window.set_size(PhysicalSize::new(width, height));
            let shot = |name: &str| {
                let height = if width == 1440 {
                    match name {
                        "board-enablement" | "exchange-enablement" => 820,
                        "exchange-atomic" | "exchange-board" => 1752,
                        "new-listing" | "proof-of-work" => 1480,
                        "exchange-progress" | "my-listings" | "my-listings-list" => 800,
                        _ => height,
                    }
                } else { height };
                window.set_size(PhysicalSize::new(width, height));
                slint::platform::update_timers_and_animations();
                draw(window, &dir.join(format!("marketplace-{language}-{width}-{name}.bmp")))
            };

            market.set_board_available(true);
            market.set_exchange_available(true);
            market.set_board_enabled(false);
            market.set_exchange_enabled(false);
            market.set_tab(0);
            market.invoke_open_service(1);
            shot("board-enablement")?;
            market.invoke_open_service(2);
            shot("exchange-enablement")?;
            market.set_modules_open(false);

            market.set_board_enabled(true);
            market.set_board_phase("ready".into());
            market.set_board_route("tor".into());
            let listing = ui::Listing { marked_sold: false, reads_links: false, way: "".into(), tags: "".into(),
                author: Default::default(),
                id: id.clone(),
                title: tr("Office lamp", "Настольная лампа").into(),
                description: tr("Working lamp with an adjustable arm.", "Рабочая лампа с регулируемой стойкой.").into(),
                category: "sell".into(),
                price: "0.50".into(),
                place: tr("Moscow", "Москва").into(),
                place_tag: "moscow".into(),
                search: "office lamp".into(),
                icon: "other".into(), legacy_photos: false,
                bookmarked: false, created: Default::default(),
                own: false,
                archived: false,
                publication_pending: false,
                publication_working: false,
                retryable_publication: false,
                expired: false,
                sold: false,
                notifications: false,
                external: false,
                unseen: 0,
            };
            market.set_feed(model(vec![listing.clone()]));
            market.set_personal(model(vec![ui::Listing { own: true, notifications: true, unseen: 2, ..listing }]));
            market.set_unseen(2);
            // the main screen as it opens, nothing on top of it
            market.set_tab(0);
            shot("home")?;
            market.set_tab(1);
            shot("dashboard")?;
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(160., 640.),
                delta_x: 0.,
                delta_y: if width < WIDTH { -650. } else { -920. },
            });
            shot("feed")?;
            market.set_compose(true);
            shot("new-listing")?;
            market.set_publish_state("working".into());
            shot("proof-of-work")?;
            market.set_publish_state("".into());
            market.set_compose(false);
            market.set_tab(2);
            if width == 1440 { window.set_size(PhysicalSize::new(width, 800)); }
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(160., 640.),
                delta_x: 0.,
                delta_y: -1200.,
            });
            shot("my-listings-list")?;
            market.set_thread_listing(id.clone());
            market.set_thread_id(id.clone());
            market.set_thread_title(tr("Office lamp", "Настольная лампа").into());
            market.set_messages(model(vec![ui::BoardMessage {
                id: id.clone(),
                delivery: "".into(),
                text: tr("Can we meet on Friday?", "Можем встретиться в пятницу?").into(),
                kind: "text".into(),
                incoming: true,
                unseen: false,
                reviewed: false,
            }]));
            shot("my-listings")?;
            shot("listing-thread")?;
            market.invoke_close_thread();
            market.set_board_route("direct".into());
            market.set_direct_allowed(true);
            market.set_pending_action("extend".into());
            market.set_pending_id(id.clone());
            shot("direct-warning")?;
            market.set_pending_action("".into());
            market.set_pending_id("".into());

            market.set_exchange_enabled(true);
            market.set_exchange_ready(true);
            market.set_exchange_phase("ready".into());
            market.set_signed_in(true);
            market.set_can_snapshot(true);
            market.set_can_deposit(true);
            market.set_can_withdraw(true);
            market.set_can_trade(true);
            market.set_can_order(true);
            market.set_can_orders(true);
            market.set_exchange_route("tor".into());
            market.set_orders_known(true);
            market.set_orders(model(vec![ui::OpenOrderRow {
                id: "77".into(),
                market: "GRIN / BTC".into(),
                buy: false,
                price: "0.00000040".into(),
                left: "75.5".into(),
            }]));
            market.set_minimum_deposit("0.10".into());
            market.set_withdraw_fee("0.01".into());
            sample_market(&market);
            // the exchange is drawn in the theme its tab lives in
            app.global::<Theme>().set_name(ThemeName::Instrument);
            shot("exchange-summary")?;
            // The price tile and the modules window
            market.set_price_line("0.0213 USDT".into());
            market.set_modules_open(true);
            market.set_modules_view(1);
            shot("modules-board")?;
            // The board in its window: the feed with its filters,
            // the owner's listings, a reply thread and a new listing
            market.set_tab(1);
            market.set_feed(model(vec![
                ui::Listing {
                    id: SharedString::from("02".repeat(32)),
                    title: tr("Trading GRIN for BTC", "Меняю GRIN на BTC").into(),
                    description: tr("Up to 1000 GRIN at the market rate. Meeting in person in Bangkok or a payment by turns: you first send a part, then I do. I answer in the evenings, write here. No exchanges, no third parties.",
                        "До 1000 GRIN по рыночному курсу. Встреча в Бангкоке или оплата по частям: сначала вы часть, потом я. Отвечаю по вечерам, пишите сюда. Без бирж и посредников.").into(),
                    category: "trade".into(),
                    price: "".into(),
                    place: tr("Bangkok", "Бангкок").into(),
                    place_tag: "bangkok".into(),
                    search: "grin btc".into(),
                    ..Default::default()
                },
                ui::Listing {
                    id: id.clone(),
                    title: tr("Office lamp", "Настольная лампа").into(),
                    description: tr("Working lamp with an adjustable arm.", "Рабочая лампа с регулируемой стойкой.").into(),
                    category: "sell".into(),
                    price: "0.50".into(),
                    place: tr("Moscow", "Москва").into(),
                    place_tag: "moscow".into(),
                    search: "office lamp".into(),
                    ..Default::default()
                },
                ui::Listing {
                    id: SharedString::from("04".repeat(32)),
                    title: tr("Anna", "Анна").into(),
                    description: tr("Honey from my own bees. I answer in the evening.", "Мёд со своей пасеки. Отвечаю по вечерам.").into(),
                    category: "people".into(),
                    search: "anna".into(),
                    ..Default::default()
                },
            ]));
            shot("modules-feed")?;
            // The board while Tor is still starting, with the button
            // that asks the relays again; and the board switched off
            let feed = market.get_feed();
            market.set_feed(model(Vec::new()));
            market.set_feed_state("unavailable".into());
            market.set_board_diag(fill(tr("last read: no relay answered, {} s ago", "последнее чтение: ни один релей не ответил, {} с назад"), &["12"]).into());
            // the board goes through Tor, and Tor is not up yet
            let route = market.get_board_route();
            market.set_board_route("offline".into());
            market.set_tor_waiting(true);
            shot("modules-waiting-tor")?;
            market.set_tor_waiting(false);
            market.set_board_route(route);
            shot("modules-relays-silent")?;
            let enabled = market.get_board_enabled();
            market.set_board_enabled(false);
            shot("modules-board-off")?;
            market.set_board_enabled(enabled);
            market.set_board_diag(SharedString::new());
            market.set_feed_state("ready".into());
            market.set_feed(feed);
            // The address book of the board and a contact for it
            market.set_compose_kind("people".into());
            market.set_compose(true);
            shot("modules-people-compose")?;
            market.set_compose(false);
            market.set_compose_kind("".into());
            market.set_tab(2);
            shot("modules-mine")?;
            market.set_compose(true);
            shot("modules-compose")?;
            market.set_compose(false);
            market.set_thread_listing(id.clone());
            market.set_thread_id(id.clone());
            market.set_thread_title(tr("Office lamp", "Настольная лампа").into());
            market.set_messages(model(vec![
                ui::BoardMessage { id: id.clone(), delivery: "".into(), text: tr("Can we meet on Friday?", "Можем встретиться в пятницу?").into(), kind: "text".into(), incoming: true, unseen: false, reviewed: false },
                ui::BoardMessage { id: SharedString::from("03".repeat(32)), delivery: tr("delivered", "доставлено").into(), text: tr("Yes, after six.", "Да, после шести.").into(), kind: "text".into(), incoming: false, unseen: false, reviewed: false },
            ]));
            shot("modules-thread")?;
            market.invoke_close_thread();
            market.set_tab(1);
            market.set_modules_open(false);
            shot("price-tile")?;
            // Before signing in: Sign in, Have a look and Make an
            // account; the compact sign-in window; How it works
            market.set_signed_in(false);
            market.set_can_login(true);
            shot("exchange-signed-out")?;
            market.set_login_open(true);
            shot("exchange-login")?;
            market.set_login_open(false);
            market.set_explain_open(true);
            shot("exchange-how")?;
            market.set_explain_open(false);
            market.set_signed_in(true);
            market.set_can_login(false);
            // GlauxMail finding its own address: the router opened a
            // port, then only the local network is found.
            {
                let glaux = app.global::<ui::Glaux>();
                glaux.set_available(true);
                glaux.set_known(true);
                glaux.set_enabled(true);
                glaux.set_auto(true);
                glaux.set_listen("0.0.0.0:41873".into());
                glaux.set_reach("router".into());
                glaux.set_advertise("203.0.113.7:41873".into());
                glaux.set_also("[2a01:4f8:c0c:1::7]:41873".into());
                glaux.set_punch("ready".into());
                glaux.set_outside_udp("203.0.113.7:52011".into());
                // A direct channel offered from a conversation, one that
                // came in it, and the invitation as a card of the conversation
                glaux.set_channel_name(tr("Anna", "Анна").into());
                glaux.set_channel_ask(true);
                shot("direct-offer-out")?;
                glaux.set_channel_ask(false);
                glaux.set_offer_invite("glaux4:sample".into());
                glaux.set_offer_name(tr("Anna", "Анна").into());
                glaux.set_offer_endpoint("198.51.100.24:41873".into());
                glaux.set_offer_save_name(tr("Anna · GlauxMail", "Анна · GlauxMail").into());
                glaux.set_offer_reply(true);
                shot("direct-offer-in")?;
                glaux.set_offer_invite("".into());
                let lines = app.get_chat_lines();
                app.set_chat_lines(model(vec![
                    ui::ChatLine { mine: false, text: tr("Shall we connect directly?", "Соединимся напрямую?").into(), when: "18:02".into(), state: "".into(), warn: false, kind: 0, link: Default::default(), mark: 0 },
                    ui::ChatLine { mine: false, text: "glaux4:sample".into(), when: "18:03".into(), state: "".into(), warn: false, kind: 3, link: Default::default(), mark: 0 },
                    ui::ChatLine { mine: true, text: "glaux4:sample".into(), when: "18:04".into(), state: tr("Relay accepted the message", "Релей принял сообщение").into(), warn: false, kind: 3, link: Default::default(), mark: 0 },
                ]));
                app.set_page(4);
                shot("direct-chat")?;
                app.set_page(1);
                app.set_chat_lines(lines);
                app.set_sheet(18);
                shot("glaux-router")?;
                glaux.set_reach("local".into());
                glaux.set_advertise("192.168.1.20:41873".into());
                glaux.set_also("".into());
                glaux.set_carrier_nat(true);
                shot("glaux-local")?;
                // opened anew with reception off: the first step
                app.set_sheet(0);
                glaux.set_enabled(false);
                glaux.set_auto(false);
                glaux.set_carrier_nat(false);
                glaux.set_listen("".into());
                app.set_sheet(18);
                shot("glaux-off")?;
                app.set_sheet(0);
            }
            market.set_exchange_open(true);
            shot("exchange")?;
            market.set_book_folded(true);
            market.set_tape_folded(true);
            shot("exchange-folded")?;
            market.set_book_folded(false);
            market.set_tape_folded(false);
            market.set_has_draft(true);
            market.set_can_confirm_order(true);
            market.set_draft(ui::OrderDraft {
                market: "GRIN-BTC".into(),
                buy: true,
                price: "0.00000027".into(),
                qty: "150".into(),
                total: "0.0000405".into(),
                asset: "BTC".into(),
                needs: "0.0000405 BTC".into(),
            });
            shot("exchange-order")?;
            market.set_has_draft(false);
            market.set_can_confirm_order(false);
            market.set_placed_state("placed".into());
            market.set_placed_filled("50".into());
            market.set_placed_resting("100".into());
            market.set_exchange_route("direct".into());
            shot("exchange-placed-direct")?;
            market.set_placed_state("".into());
            market.set_exchange_route("tor".into());
            market.set_exchange_focus(1);
            shot("exchange-deposit")?;
            market.set_signed_in(false);
            market.set_can_login(true);
            market.set_exchange_balances(model(Vec::new()));
            market.set_exchange_focus(3);
            shot("exchange-sign-in")?;
            market.set_signed_in(true);
            market.set_can_login(false);
            market.set_exchange_focus(0);
            market.set_exchange_open(false);
            app.global::<Theme>().set_name(ThemeName::Instrument);
            market.set_tab(0);
            market.set_exchange_operation(tr("Checking order outcome", "Проверяем исход заявки").into());
            market.set_exchange_progress(2);
            market.set_exchange_deposit_confirmed(true);
            slint::platform::update_timers_and_animations();
            app.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(160., 640.),
                delta_x: 0.,
                delta_y: 1200.,
            });
            shot("exchange-progress")?;
            market.set_exchange_operation("".into());
            market.set_exchange_progress(0);
            market.set_exchange_deposit_confirmed(false);
        }
    }
    Ok(())
}

/// A market as the exchange module would describe it, for the sample screens.
fn sample_market(market: &ui::Marketplace<'_>) {
    let level = |price: &str, qty: &str, sum: &str, share: i32| ui::BookLevel {
        price: price.into(),
        qty: qty.into(),
        sum: sum.into(),
        share,
        ..Default::default()
    };
    let trade = |time: &str, buy: bool, price: &str, qty: &str| ui::MarketTrade {
        time: time.into(),
        buy,
        price: price.into(),
        qty: qty.into(),
    };
    let quote = |asset: &str, last: &str, bid: &str, ask: &str| ui::ExchangeQuote {
        market: format!("GRIN-{asset}").into(),
        asset: asset.into(),
        message: format!("≈ {last} {asset} · OrkoSwap · 05:16 UTC").into(),
        stale: false,
        rate: last.into(),
        at: "05:16 UTC".into(),
        last: last.into(),
        bid: bid.into(),
        ask: ask.into(),
        checked: "09:15 UTC".into(),
    };
    let chosen = quote("BTC", "0.00000027", "0.00000018", "0.00000040");
    market.set_quotes(model(vec![chosen.clone(), quote("USDT", "0.0162", "0.0150", "0.0190")]));
    market.set_market_name(chosen.market.clone());
    market.set_chosen(chosen);
    market.set_book_known(true);
    market.set_book_asks(model(vec![level("0.00000040", "4\u{202f}039.079", "0.00161563", 85)]));
    market.set_book_bids(model(vec![
        level("0.00000018", "32\u{202f}942.555", "0.00592965", 696),
        level("0.00000015", "14\u{202f}349.666", "0.00808210", 1000),
    ]));
    market.set_book_buy_share(921);
    market.set_tape(model(vec![
        trade("05:16:51", true, "0.00000027", "1\u{202f}234.000"),
        trade("22:07:51", true, "0.00000027", "5\u{202f}490.425"),
        trade("22:07:22", true, "0.00000030", "3\u{202f}984.996"),
        trade("22:07:14", true, "0.00000030", "19\u{202f}765.533"),
        trade("22:06:59", false, "0.00000020", "29\u{202f}648.300"),
        trade("22:06:43", true, "0.00000030", "19\u{202f}765.533"),
        trade("22:06:38", true, "0.00000028", "1\u{202f}161.348"),
        trade("22:06:32", true, "0.00000028", "21\u{202f}177.357"),
    ]));
    market.set_tape_line("M 0 19 L 85 19 L 171 6 L 257 74 L 342 6 L 428 6 L 514 26 L 600 26".into());
    market.set_exchange_balances(model(vec![
        ui::ExchangeLine { asset: "BTC".into(), value: "0.000081".into(), stale: false },
        ui::ExchangeLine { asset: "GRIN".into(), value: "300".into(), stale: false },
    ]));
    market.set_funds_base("300".into());
    market.set_funds_quote("0.000081".into());
}

pub fn run(dir: &Path, args: &Args) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    if let Some(name) = &args.snapshot_renderer {
        return desktop::capture(dir, name).map_err(|err| err.to_string());
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).map_err(|e| e.to_string())?;
    let app = App::new().map_err(|e| e.to_string())?;
    if std::env::var("GRINSIGHT_SNAPSHOT_OPENING").as_deref() == Ok("1") {
        return opening_screens(&app, &window, dir);
    }
    if std::env::var("GRINSIGHT_SNAPSHOT_FIRST").as_deref() == Ok("1") {
        return first_start_screens(&app, &window, dir);
    }
    if std::env::var("GRINSIGHT_SNAPSHOT_SETUP").as_deref() == Ok("1") {
        return setup_screens(&app, &window, dir);
    }
    if std::env::var("GRINSIGHT_SNAPSHOT_FLOW").as_deref() == Ok("1") {
        return flow_screens(&app, &window, dir);
    }
    if std::env::var("GRINSIGHT_SNAPSHOT_MARKETPLACE").as_deref() == Ok("1") {
        return marketplace_screens(&app, &window, dir);
    }
    if std::env::var("GRINSIGHT_SNAPSHOT_PHONE_ONLY").as_deref() == Ok("1") {
        return phone_screens(&app, &window, dir);
    }
    // Kept until the pictures are drawn, then dropped: the host locks.
    // the pictures are English unless asked otherwise: the guides are
    // made in both languages from the same sample
    let language = std::env::var("GRINSIGHT_SNAPSHOT_LANG").ok()
        .and_then(|s| language::known(&s))
        .unwrap_or(if std::env::var_os("GRINSIGHT_SNAPSHOT_RU").is_some() { "ru" } else { "en" });
    set_language(&app, language);
    let _host = match &args.host {
        Some(host) => Some(live::snapshot_fill(&app, host, &args.host_args)?),
        None => {
            fill_sample(&app);
            if std::env::var_os("GRINSIGHT_SNAPSHOT_WALLET_GUIDE").is_some() {
                app.global::<crate::ui::ReleaseNews>().set_available(true);
                app.global::<crate::ui::Glaux>().set_available(true);
                app.set_storage_shared(true);
                app.set_short_password(true);
            }
            None
        }
    };
    TALL.store(std::env::var_os("GRINSIGHT_SNAPSHOT_TALL").is_some(), std::sync::atomic::Ordering::Relaxed);
    if std::env::var("GRINSIGHT_SNAPSHOT_SCALE").as_deref() == Ok("2") {
        SCALE.store(2, std::sync::atomic::Ordering::Relaxed);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
    }
    window.set_size(PhysicalSize::new(WIDTH.saturating_mul(scale()), height().saturating_mul(scale())));
    app.show().map_err(|e| e.to_string())?;
    // Прибор is the only theme; its colours are drawn below
    let tag = if args.host.is_some() { "live-" } else { "" };
    if args.host.is_none() {
        fill_sample_sheets(&app);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        draw_connection_check(&app, &window, dir, "")?;
        let mut shots: Vec<(i32, i32, &str)> = vec![(2, 0, "create"), (3, 0, "restore")];
        for (sheet, what) in [(1, "send"), (2, "slatepack"), (3, "sign"), (4, "receive"), (5, "incoming"), (6, "contact"), (7, "security"), (10, "invoice"), (11, "release"), (13, "outputs"), (14, "contacts"), (8, "words"), (16, "settings"), (20, "nostr"), (21, "ops-dialog")] {
            shots.push((1, sheet, what));
        }
        shots.push((4, 0, "chat"));
        // the window for Tor bridges, as it stands on the login screen
        app.set_tor_mode(1);
        app.set_tor_program(true);
        shots.push((0, 12, "tor"));
        shots.push((5, 0, "ops"));
        for (page, sheet, what) in shots {
            app.set_page(page);
            app.set_sheet(sheet);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join(format!("{what}.bmp")))?;
        }
        words_first_screens(&app, |name| draw(&window, &dir.join(format!("words-first-{name}.bmp"))))?;
        contact_payments(&app, &window, dir, "")?;
        // a contact being changed, with its check code shown (O64, O65)
        app.set_page(1);
        app.set_contact_editing(true);
        app.set_contact_edit_name(tr("Paul", "Павел").into());
        app.set_contact_edit_address(SAMPLE_ADDRESS.into());
        app.set_contact_code("able – bird – cabin – delay – eagle – fabric".into());
        app.set_sheet(6);
        std::thread::sleep(std::time::Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("contact-edit.bmp"))?;
        app.set_contact_editing(false);
        app.set_contact_edit_name(SharedString::new());
        app.set_contact_edit_address(SharedString::new());
        app.set_contact_code(SharedString::new());
        app.set_sheet(0);
        contact_cards(&window, &app, dir, "")?;
        // a phone-sized window: the same screens must fit 430 px
        // `GRINSIGHT_SNAPSHOT_PHONE`: another width, for a narrower phone
        let phone = phone_width();
        window.set_size(PhysicalSize::new(phone.saturating_mul(scale()), 930u32.saturating_mul(scale())));
        app.global::<Device>().set_phone(true);
        app.set_has_profile(false);
        let phone_language = if std::env::var_os("GRINSIGHT_SNAPSHOT_LANG").is_some() { language } else { "ru" };
        set_language(&app, phone_language);
        fill_sample(&app);
        fill_sample_sheets(&app);
        draw_connection_check(&app, &window, dir, "phone-")?;
        let phone_shots = [
            (0, 0, "phone-login"),
            (1, 0, "phone-main"),
            (1, 1, "phone-send"),
            (1, 2, "phone-slatepack"),
            (1, 3, "phone-sign"),
            (1, 4, "phone-receive"),
            (1, 5, "phone-incoming"),
            (1, 6, "phone-contact"),
            (1, 7, "phone-security"),
            (1, 8, "phone-show-words"),
            (1, 10, "phone-invoice"),
            (1, 11, "phone-release"),
            (1, 12, "phone-tor"),
            (1, 13, "phone-outputs"),
            (1, 14, "phone-contacts"),
            (1, 16, "phone-settings"),
            (1, 19, "phone-problems"),
            (1, 20, "phone-nostr"),
            (1, 21, "phone-ops-dialog"),
            (1, 22, "phone-output-scan"),
            (2, 0, "phone-create"),
            (3, 0, "phone-restore"),
            (4, 0, "phone-chat"),
            (5, 0, "phone-ops"),
        ];
        for (page, sheet, what) in phone_shots {
            app.set_page(page);
            app.set_sheet(sheet);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join(format!("{what}.bmp")))?;
        }
        words_first_screens(&app, |name| draw(&window, &dir.join(format!("phone-words-first-{name}.bmp"))))?;
        contact_cards(&window, &app, dir, "phone-")?;
        contact_payments(&app, &window, dir, "phone-")?;
        app.set_page(0);
        app.set_options_open(true);
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("phone-login-options.bmp"))?;
        app.set_options_open(false);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        let news = app.global::<ui::ReleaseNews>();
        let available = news.get_available();
        app.set_page(1);
        app.set_sheet(0);
        news.set_available(true);
        news.set_version("0.4.9".into());
        news.set_github_url("https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.9".into());
        news.set_telegram_url("https://t.me/grinsightwallet".into());
        news.set_site_url("https://danilagrinrus.github.io/GrinSight/".into());
        news.set_site_en_url("https://danilagrinrus.github.io/GrinSight/en/".into());
        // The program does not update itself: the release page by hand
        news.set_menu_open(true);
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("phone-update-manual.bmp"))?;
        news.set_menu_open(false);
        news.set_version(SharedString::new());
        news.set_available(available);
        app.set_sheet(0);
        app.set_page(0);
        app.set_has_profile(true);
        app.global::<Device>().set_phone(false);
        set_language(&app, language);
        fill_sample(&app);
        fill_sample_sheets(&app);
        window.set_size(PhysicalSize::new(WIDTH.saturating_mul(scale()), height().saturating_mul(scale())));
        // Sync details
        app.set_page(1);
        app.set_sheet(15);
        std::thread::sleep(std::time::Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("main-details.bmp"))?;
        // O73: what a "?" says, over the main screen
        app.set_sheet(0);
        let help = app.global::<crate::ui::Help>();
        help.set_title(tr("Make my own starting point", "Сделать свою стартовую точку").into());
        help.set_text(tr("The wallet starts checking the network from a starting point built into the program. It can make one of its own from the chain it has checked itself — a block well below the tip.", "Кошелёк начинает проверять сеть со стартовой точки, вшитой в программу. Он может сделать свою — из цепи, которую проверил сам, на блоке заметно ниже вершины.").into());
        help.set_open(true);
        std::thread::sleep(std::time::Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("help.bmp"))?;
        help.set_open(false);
        let wallet_guide = app.global::<crate::ui::WalletGuideData>();
        wallet_guide.set_open(true);
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("wallet-guide.bmp"))?;
        for (topic, name) in [(2, "receive"), (4, "delivery"), (10, "till"), (11, "miners")] {
            wallet_guide.set_chosen(topic);
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join(format!("wallet-guide-{name}.bmp")))?;
        }
        wallet_guide.set_chosen(0);
        wallet_guide.set_open(false);
        app.set_sheet(0);
        // with Tor switched off by the owner (O42): the main screen and the options
        let off = sync::Facts { tor_off: true, transport: sync::Part::default(), onion: sync::Part::default(), ..sample_facts() };
        show_sync(&app, &off, &sample_journal());
        for (page, what) in [(1, "main-tor-off"), (0, "login-tor-off")] {
            app.set_page(page);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join(format!("{what}.bmp")))?;
        }
        show_sync(&app, &sample_facts(), &sample_journal());
    }
    app.global::<Theme>().set_name(ThemeName::Instrument);
    for (page, what) in [(0, "login"), (1, "main")] {
        app.set_page(page);
        std::thread::sleep(std::time::Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join(format!("{tag}{what}-instrument.bmp")))?;
    }
    // Прибор in its other colours
    for (tint, name) in [(ui::Tint::Honey, "honey"), (ui::Tint::Aurora, "aurora"), (ui::Tint::Day, "day"), (ui::Tint::Forest, "forest")] {
        app.global::<Theme>().set_tint(tint);
        for (page, sheet, what) in [(0, 0, "login"), (1, 0, "main"), (1, 1, "send"), (1, 16, "settings")] {
            app.set_page(page);
            app.set_sheet(sheet);
            std::thread::sleep(std::time::Duration::from_millis(50));
            slint::platform::update_timers_and_animations();
            draw(&window, &dir.join(format!("{tag}{what}-instrument-{name}.bmp")))?;
        }
    }
    app.set_sheet(0);
    app.global::<Theme>().set_tint(ui::Tint::Forest);
    // «Ask for GRIN» next to a contact, and «Send GRIN» with a contact chosen
    app.set_page(1);
    app.global::<ui::InvoiceFor>().set_name(tr("Anna", "Аня").into());
    app.set_sheet(4);
    slint::platform::update_timers_and_animations();
    draw(&window, &dir.join(format!("{tag}receive-for-contact.bmp")))?;
    app.global::<ui::InvoiceFor>().set_name(SharedString::new());
    let before = app.get_send_to();
    app.set_send_to(0);
    app.set_sheet(1);
    slint::platform::update_timers_and_animations();
    draw(&window, &dir.join(format!("{tag}send-to-contact.bmp")))?;
    app.set_send_to(before);
    app.set_sheet(0);
    // Tor through Snowflake while Nostr is still connecting
    if args.host.is_none() {
        let lamps = app.global::<ui::Lamps>();
        lamps.set_nostr_tone(3);
        lamps.set_nostr_hint(SharedString::new());
        live::slow_tor(&app, Some("Snowflake"));
        slint::platform::update_timers_and_animations();
        draw(&window, &dir.join("main-snowflake.bmp"))?;
        live::slow_tor(&app, None);
        show_sync(&app, &sample_facts(), &sample_journal());
    }
    if args.host.is_none() {
        chat_examples(&app, &window, dir, language)?;
    }
    Ok(())
}

fn chat_examples(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path, language: &str) -> Result<(), String> {
    let long_message = std::env::var_os("GRINSIGHT_SNAPSHOT_LONGMSG").is_some();
    let compare = std::env::var_os("GRINSIGHT_SNAPSHOT_CONTACT_CHECK").is_some();
    if !long_message && !compare { return Ok(()); }
    app.global::<Theme>().set_name(ThemeName::Instrument);
    for (phone, width, height, prefix) in [(false, WIDTH, height(), ""), (true, phone_width(), 930, "phone-")] {
        let chosen_language = if phone && std::env::var_os("GRINSIGHT_SNAPSHOT_LANG").is_none() { "ru" } else { language };
        set_language(app, chosen_language);
        app.global::<Device>().set_phone(phone);
        window.set_size(PhysicalSize::new(width.saturating_mul(scale()), height.saturating_mul(scale())));
        fill_sample(app);
        fill_sample_sheets(app);
        app.set_page(4);
        app.set_sheet(0);
        app.set_chat_index(0);
        let shot = |name: &str| {
            slint::platform::update_timers_and_animations();
            draw(window, &dir.join(format!("{prefix}{name}.bmp")))
        };
        let contacts: Vec<_> = app.get_contacts().iter().collect();
        if compare {
            for (phase, checked, peer_hint, name) in [
                (0, true, false, "chat-code-checked"),
                (2, false, false, "chat-code-keys-agree"),
                (3, false, false, "chat-code-mismatch"),
                (2, false, true, "chat-code-peer-hint"),
            ] {
                let mut example = contacts.clone();
                if let Some(contact) = example.first_mut() {
                    contact.phrase = phase;
                    contact.checked = checked;
                    contact.peer_check_hint = peer_hint;
                }
                app.set_contacts(model(example));
                shot(name)?;
            }
        }
        if long_message {
            let long = "242".repeat(100);
            let message = |text: String| ChatLine {
                mine: true, text: text.into(), when: "12:00".into(), state: SharedString::new(), warn: false, kind: 0, link: Default::default(), mark: 0,
            };
            let mut example = contacts;
            if let Some(contact) = example.first_mut() { contact.name = long.clone().into(); }
            app.set_contacts(model(example));
            app.set_chat_name(long.clone().into());
            app.set_chat_lines(model(vec![message(long.clone()), message(String::from("OK"))]));
            shot("chat-long-word")?;
            app.set_page(1);
            app.set_sheet(if phone { 14 } else { 0 });
            shot("contacts-long-name")?;
            app.set_sheet(0);
            if let Some(mut payment) = app.get_all_ops().row_data(0) {
                payment.who = long.into();
                app.set_all_ops(model(vec![payment]));
            }
            app.set_sheet(21);
            shot("operations-long-name")?;
        }
    }
    Ok(())
}

fn draw_connection_check(app: &App, window: &Rc<MinimalSoftwareWindow>, dir: &Path, prefix: &str) -> Result<(), String> {
    use crate::ui::{ConnectionCheck, ConnectionStage};
    let check = app.global::<ConnectionCheck>();
    app.set_page(1);
    app.set_sheet(0);
    check.set_available(true);
    check.set_open(true);
    check.set_attempt(fill(tr("Trying: {}", "Пробуем: {}"), &[tr("obfs4 bridges", "мосты obfs4")]).into());
    check.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &["32", "90"]).into());
    check.set_progress(0.36);
    check.set_result(tr("No Grin node replied through the tested Tor routes.", "Ни один узел Grin не ответил через проверенные маршруты Tor.").into());
    for (stage, name) in [
        (ConnectionStage::Question, "question"),
        (ConnectionStage::Running, "running"),
        (ConnectionStage::Failed, "no-reply"),
        (ConnectionStage::ConfirmDirect, "direct-consent"),
    ] {
        check.set_stage(stage);
        slint::platform::update_timers_and_animations();
        draw(window, &dir.join(format!("{prefix}connection-{name}.bmp")))?;
    }
    check.set_stage(ConnectionStage::Question);
    check.set_migrated_without_tor(true);
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join(format!("{prefix}connection-migrated-without-tor.bmp")))?;
    check.set_migrated_without_tor(false);
    check.set_open(false);
    check.set_direct_active(true);
    check.set_offer(fill(
        tr("Tor is available again via {}. Back to Tor?", "Tor снова доступен через {}. Вернуться на Tor?"),
        &[tr("obfs4 bridges", "мосты obfs4")],
    ).into());
    slint::platform::update_timers_and_animations();
    draw(window, &dir.join(format!("{prefix}connection-return.bmp")))?;
    check.set_offer("".into());
    check.set_direct_active(false);
    check.set_available(false);
    Ok(())
}

pub fn draw(window: &Rc<MinimalSoftwareWindow>, path: &Path) -> Result<(), String> {
    let size = window.size();
    let w = usize::try_from(size.width).map_err(|e| e.to_string())?;
    let h = usize::try_from(size.height).map_err(|e| e.to_string())?;
    let mut pixels = vec![PremultipliedRgbaColor::default(); w.saturating_mul(h)];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w);
    });
    write_bmp(path, w, h, &pixels)
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod desktop;

/// 24-bit BMP, rows bottom up, each padded to four bytes.
fn write_bmp(path: &Path, w: usize, h: usize, pixels: &[PremultipliedRgbaColor]) -> Result<(), String> {
    let row = (w.saturating_mul(3).saturating_add(3) / 4).saturating_mul(4);
    let data = row.saturating_mul(h);
    let file = data.saturating_add(54);
    let mut out = Vec::with_capacity(file);
    let u32le = |v: usize| u32::try_from(v).map(u32::to_le_bytes).map_err(|e| e.to_string());
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&u32le(file)?);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&u32le(w)?);
    out.extend_from_slice(&u32le(h)?);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&u32le(data)?);
    out.extend_from_slice(&[0; 16]);
    for y in (0..h).rev() {
        let start = y.saturating_mul(w);
        let line = pixels.get(start..start.saturating_add(w)).ok_or("short buffer")?;
        for p in line {
            out.extend_from_slice(&[p.blue, p.green, p.red]);
        }
        out.resize(out.len().saturating_add(row.saturating_sub(w.saturating_mul(3))), 0);
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_auto_receive_status_is_distinct_from_both_known_settings() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        let setting = |v| crate::live::auto_receive_fixture(&app, v);
        setting(Some(serde_json::json!({"auto_receive_since": null})));
        let off = app.get_auto_receive();
        setting(Some(serde_json::json!({"auto_receive_since": 0})));
        let on = app.get_auto_receive();
        assert_ne!(on, off);
        for missing in [None, Some(serde_json::json!({})), Some(serde_json::json!({"auto_receive_since": "bad"}))] {
            setting(missing);
            assert_ne!(app.get_auto_receive(), off, "missing status must not promise manual receipt");
            assert_ne!(app.get_auto_receive(), on, "missing status must not promise automatic receipt");
        }
        Ok(())
    }

    #[test]
    fn auto_receive_control_requires_a_known_setting() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        assert!(!app.get_auto_known());
        for (info, known, enabled) in [
            (Some(serde_json::json!({"auto_receive_since": null})), true, false),
            (Some(serde_json::json!({"auto_receive_since": 42})), true, true),
            (None, false, false),
        ] {
            crate::live::auto_receive_fixture(&app, info);
            assert_eq!((app.get_auto_known(), app.get_auto_on()), (known, enabled));
        }
        Ok(())
    }

    #[test]
    fn a_missing_balance_keeps_the_amount_shown_before() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        crate::live::refresh_balance_fixture(&app, true);
        assert!(app.get_balance().contains("123"));
        crate::live::refresh_balance_fixture(&app, false);
        assert!(app.get_balance().contains("123"));
        assert!(!app.get_verified_good() && !app.get_balance_note().is_empty());
        Ok(())
    }

    #[test]
    fn missing_host_never_opens_a_sample_wallet() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        missing_host(&app);
        app.invoke_enter("synthetic".into());
        assert_eq!(app.get_page(), 0);
        assert!(app.get_balance().is_empty());
        assert!(!app.get_verified_good());
        assert!(!app.get_login_note().is_empty());
        Ok(())
    }
}

/// Review the recovery stages in the actual sheets with synthetic data only.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_sync_progress() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let mark = |ms: u64| serde_json::json!({"elapsed_ms":ms,"p2p_payload_bytes":0,"peers":8});
    let phases = serde_json::json!({"peer":mark(600), "headers":mark(7400), "state":mark(44000),
        "blocks":mark(159900), "quorum":mark(160800), "wallet":null, "now_ms":274000});
    for lang in ["ru", "en", "de", "fr", "zh", "ja", "ko", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        app.set_page(1);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        app.global::<Theme>().set_tint(ui::Tint::Aurora);
        let mut facts = sample_facts();
        facts.sync_steps = sync::phase_steps(&phases);
        facts.sync_phases = sync::phase_summary(&phases);
        facts.search = Some(sync::Search { state: "reading".into(), next: Some(2384), pieces: 4616, ..Default::default() });
        crate::show_sync(&app, &facts, &sync::Journal::default());
        app.global::<ui::Money>().set_searching(true);
        app.global::<ui::Gauge>().set_timing(true);
        app.global::<ui::Gauge>().set_clock(crate::live::span_words(274).into());
        app.global::<ui::Gauge>().set_elapsed(crate::live::span_words(274).into());
        app.global::<ui::Gauge>().set_stage(tr("Search for old money", "Поиск старых монет").into());
        app.set_verified_good(false);
        app.set_verified_chip(tr("SEARCHING", "ИДЁТ ПОИСК").into());
        for (width, height) in [(360, 800), (1000, 760)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            for (name, sheet) in [("home", 0), ("details", 15)] {
                app.set_sheet(sheet);
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-{width}-{name}.bmp")))?;
            }
            app.set_sheet(0);
            app.set_verified_good(true);
            app.set_verified_chip(tr("VERIFIED", "ПРОВЕРЕНО").into());
            app.global::<ui::Money>().set_searching(false);
            app.global::<ui::Gauge>().set_timing(false);
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
            draw(&window, &dir.join(format!("{lang}-{width}-ready.bmp")))?;
            app.set_verified_good(false);
            app.set_verified_chip(tr("SEARCHING", "ИДЁТ ПОИСК").into());
            app.global::<ui::Money>().set_searching(true);
            app.global::<ui::Gauge>().set_timing(true);
        }
    }
    Ok(())
}

/// The payment details window shows the way of the payment in steps.
/// Pictures of three moments, with synthetic data and no host.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_payment_steps() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let theme = app.global::<Theme>();
    let step = |text: &str, state: i32| ui::PaymentStep { text: text.into(), state };
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name(tr("Main", "Основной").into());
        app.set_network("Testnet".into());
        let line = |sub: &str, steps: [ui::PaymentStep; 5], note: &str, cancel: bool, reserved: &str| {
            let [step_1, step_2, step_3, step_4, step_5] = steps;
            ui::OpLine {
                who: tr("Anna", "Аня").into(), sub: sub.into(), amount: "−1.512".into(), tone: 2,
                day: tr("Under way", "В пути").into(), block: "—".into(), reserved: reserved.into(), cancel,
                has_steps: true, step_1, step_2, step_3, step_4, step_5, steps_note: note.into(), operation_id: "op".into(),
                ..Default::default()
            }
        };
        let moments = [
            ("steps-waiting", line(
                tr("prepared, waiting for the reply", "подготовлен, ждёт ответа"),
                [step(tr("Sent to the recipient", "Отправлено получателю"), 1),
                 step(tr("Waiting for a reply until 29.12 14:30. The recipient has to open their wallet", "Ждём ответа до 29.12 14:30. Получателю нужно открыть кошелёк"), 3),
                 step(tr("Confirming the reply", "Подтверждение ответа"), 0),
                 step(tr("The Grin network", "Сеть Grin"), 0),
                 step(tr("In a block", "В блоке"), 0)],
                tr("2.00 GRIN is in reserve. Until the payment is confirmed by you or by the wallet, you can cancel it.", "В резерве 2.00 GRIN. Пока платёж не подтвердили вы или сам кошелёк, его можно отменить."),
                true, "2.00")),
            ("steps-yours", line(
                tr("waiting for you to confirm", "ждёт вашего подтверждения"),
                [step(tr("Sent to the recipient", "Отправлено получателю"), 1),
                 step(tr("The recipient replied", "Получатель ответил"), 1),
                 step(tr("You need to confirm", "Нужно ваше подтверждение"), 2),
                 step(tr("The Grin network", "Сеть Grin"), 0),
                 step(tr("In a block", "В блоке"), 0)],
                tr("2.00 GRIN is in reserve. Until the payment is confirmed by you or by the wallet, you can cancel it.", "В резерве 2.00 GRIN. Пока платёж не подтвердили вы или сам кошелёк, его можно отменить."),
                true, "2.00")),
            ("steps-network", line(
                tr("On its way · in the network", "В пути · в сети"),
                [step(tr("Sent to the recipient", "Отправлено получателю"), 1),
                 step(tr("The recipient replied", "Получатель ответил"), 1),
                 step(tr("Reply confirmed", "Ответ подтверждён"), 1),
                 step(tr("Handed to the Grin network", "Передано в сеть Grin"), 1),
                 step(tr("On its way. It usually takes a few minutes", "В пути. Обычно это несколько минут"), 3)],
                tr("2.00 GRIN is in reserve until the payment is in a block.", "В резерве 2.00 GRIN, пока платёж не попадёт в блок."),
                false, "2.00")),
            ("steps-expired", line(
                tr("prepared, waiting for the reply", "подготовлен, ждёт ответа"),
                [step(tr("Sent to the recipient", "Отправлено получателю"), 1),
                 step(tr("The recipient did not reply by 29.12 14:30", "Получатель не ответил до 29.12 14:30"), 4),
                 step(tr("Confirming the reply", "Подтверждение ответа"), 0),
                 step(tr("The Grin network", "Сеть Grin"), 0),
                 step(tr("In a block", "В блоке"), 0)],
                tr("2.00 GRIN is in reserve. Until the payment is confirmed by you or by the wallet, you can cancel it.", "В резерве 2.00 GRIN. Пока платёж не подтвердили вы или сам кошелёк, его можно отменить."),
                true, "2.00")),
            ("steps-incoming", ui::OpLine {
                incoming: true, amount: "+1.50".into(), cancel: false,
                ..line(
                    tr("not in a block yet", "ещё не в блоке"),
                    [step(tr("You replied to the payment", "Вы ответили на платёж"), 1),
                     step(tr("Waiting for the sender to confirm the payment and hand it to the network", "Ждём, пока отправитель подтвердит платёж и передаст его в сеть"), 3),
                     step(tr("In a block", "В блоке"), 0),
                     ui::PaymentStep::default(), ui::PaymentStep::default()],
                    tr("The money arrives when the payment is in a block.", "Деньги придут, когда платёж попадёт в блок."),
                    false, "")
            }),
        ];
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            app.set_sheet(0);
            // a change of the window under way closes the open payment: let it pass first
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
            for (name, row) in &moments {
                app.set_all_ops(model(vec![row.clone()]));
                app.set_op_detail(0);
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))?;
                let shown = |text: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, text).next().is_some();
                assert!(shown(row.step_3.text.as_str()) && shown(row.steps_note.as_str()), "{lang} {width} {name}");
                // the review before signing is offered only where the move is the owner's
                assert_eq!(shown(tr("Review and confirm", "Проверить и подтвердить")), *name == "steps-yours", "{lang} {width} {name}");
            }
            app.set_op_detail(-1);
        }
    }
    Ok(())
}

/// The main screen on a phone says the whole state in one word.
/// Pictures of the three states, with synthetic data and no host.
/// Six screens in each theme, on a phone and on a computer
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_themes() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    // icons and buttons as the wallet shows them, from ready pictures
    crate::glyphs::wire(&app.global());
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.show()?;
    set_language(&app, "ru");
    fill_sample(&app);
    fill_sample_sheets(&app);
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.global::<ui::Welcome>().set_open(false);
    app.global::<ui::Settings>().set_first_steps_hidden(true);
    app.set_wallet_name("Основной".into());
    app.set_network("Testnet".into());
    app.set_address_full(crate::SAMPLE_ADDRESS.into());
    app.set_page(1);
    app.set_verified_good(true);
    app.set_verified_chip("Синхронизирован".into());
    app.set_tor_on(true);
    app.set_nostr_on(true);
    app.set_addr_good(true);
    app.set_addr_tone(1);
    app.set_link_good(true);
    app.set_waiting(model(vec![ui::Waiting { who: "Аня".into(), what: "5 GRIN".into(), action: "Проверить".into(), second: "".into(), ..Default::default() }]));
    app.set_all_ops(model([("Борис", "+12.00"), ("Аня", "−1.50"), ("Вера", "+0.75")].into_iter().map(|(who, amount)| ui::OpLine {
        who: who.into(), sub: "В блоке".into(), amount: amount.into(), incoming: amount.starts_with('+'), day: "Сегодня".into(),
        ..Default::default()
    }).collect()));
    let lamps = app.global::<ui::Lamps>();
    lamps.set_tor("Подключено".into());
    lamps.set_tor_tone(1);
    lamps.set_nostr("Подключено".into());
    lamps.set_nostr_tone(1);
    lamps.set_nostr_configured("direct".into());
    lamps.set_nostr_route("direct".into());
    lamps.set_chain_running(true);
    lamps.set_chain_verified(true);
    let check = app.global::<ui::ConnectionCheck>();
    check.set_available(true);
    check.set_uses_tor(true);
    check.set_route_profile(2);
    check.set_nostr_direct(true);
    let market = app.global::<ui::Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    market.set_board_phase("ready".into());
    market.set_board_route("tor".into());
    market.set_feed_state("ready".into());
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    market.set_exchange_ready(true);
    market.set_exchange_phase("ready".into());
    market.set_exchange_route("direct".into());
    market.set_signed_in(true);
    market.set_can_trade(true);
    market.set_can_order(true);
    market.set_can_deposit(true);
    market.set_can_withdraw(true);
    sample_market(&market);
    market.set_price_line("0.0139 USDT".into());
    market.set_price_btc("0.00000018 BTC".into());
    market.set_last_usdt("0.0139".into());
    market.set_last_btc("0.00000018".into());
    market.set_last_at("05:16 UTC".into());
    market.on_worth_words(|amount, rate, asset| fly_ui_rules::market::worth_words(&amount, &rate, &asset).into());
    crate::live::show_money(&app, Some((24_137_000_000, 0, 0, 0, false)));
    market.on_book_sweep(|_, asset, buy, amount, money, own, price, _| {
        if own { return fly_ui_rules::market::at_price(&asset, buy, &amount, money, &price).map(crate::live::sweep_shown).unwrap_or_default(); }
        let level = |price: &str, qty: &str| serde_json::json!({"price": price, "qty": qty});
        let book = serde_json::json!({"asks": [level("0.00000040", "4039.079"), level("0.00000047", "9000")],
            "bids": [level("0.00000018", "32942.555"), level("0.00000015", "14349.666")]});
        let count = if money { fly_ui_rules::market::sweep_money } else { fly_ui_rules::market::sweep };
        count(&book, &asset, buy, &amount).map(crate::live::sweep_shown).unwrap_or_default()
    });
    let listing = |id: &str, title: &str, text: &str, category: &str, price: &str, place: &str| ui::Listing {
        id: id.repeat(32).into(), title: title.into(), description: text.into(), category: category.into(),
        price: price.into(), place: place.into(), search: title.into(), ..Default::default()
    };
    market.set_feed(model(vec![
        listing("02", "Меняю GRIN на BTC", "До 1000 GRIN по рыночному курсу.", "trade", "", "Бангкок"),
        listing("03", "Настольная лампа", "Рабочая лампа с регулируемой стойкой.", "sell", "0.50", "Москва"),
        listing("04", "Ремонт велосипедов", "Приеду со своим инструментом.", "services", "12", "Казань"),
    ]));
    for (name, tint) in [("aurora", ui::Tint::Aurora), ("forest", ui::Tint::Forest), ("day", ui::Tint::Day)] {
        app.global::<Theme>().set_tint(tint);
        for (width, height) in [(360, 800), (1280, 860)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            let shot = |what: &str| {
                // the switches and the marks reach their colours
                for _ in 0..6 {
                    slint::platform::update_timers_and_animations();
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                draw(&window, &dir.join(format!("{name}-{width}-{what}.bmp")))
            };
            // an open conversation keeps the right part open: here it is closed
            app.set_chat_picked_at_start(-1);
            shot("1-main")?;
            app.global::<ui::Settings>().set_rate_btc(true);
            for _ in 0..6 { shot("1-main-btc")?; }
            app.global::<ui::Settings>().set_rate_btc(false);
            market.set_worth_open(true);
            shot("1-main-worth")?;
            market.set_worth_open(false);
            // the first check of an empty wallet: a zero, the words and the face with the magnifier
            let (sum, note) = (app.get_balance(), app.get_balance_note());
            crate::live::show_money(&app, None);
            app.set_balance(amount(0).into());
            app.set_balance_note(tr("Looking for your GRIN", "Ищем ваши GRIN").into());
            app.global::<ui::Money>().set_looking(true);
            let scene = app.global::<ui::Scene>();
            for (act, step) in [(1, 8), (1, 20), (1, 31), (1, 42), (1, 44), (1, 64), (2, 3), (3, 2), (3, 8), (3, 16), (3, 30)] {
                scene.set_frozen_act(act);
                scene.set_frozen(step);
                shot(&format!("scene-{act}-{step:02}"))?;
            }
            scene.set_peers(4);
            for (stage, steps) in [(1, [4, 14, 30]), (2, [6, 27, 70]), (3, [12, 33, 60]), (4, [8, 37, 72]), (5, [10, 26, 62])] {
                scene.set_frozen_act(1);
                scene.set_frozen_stage(stage);
                for step in steps {
                    scene.set_frozen(step);
                    shot(&format!("stage-{stage}-{step:02}"))?;
                }
            }
            scene.set_frozen_stage(0);
            for step in [4, 11, 20, 28] {
                scene.set_frozen_act(4);
                scene.set_frozen(step);
                shot(&format!("stage-6-{step:02}"))?;
            }
            let page = app.get_page();
            app.set_page(0);
            app.set_has_profile(false);
            for step in [3, 9, 40, 68] {
                scene.set_frozen(step);
                shot(&format!("start-{step:02}"))?;
            }
            app.set_has_profile(true);
            app.set_page(page);
            for pose in [0, 10, 20, 100, 101] {
                scene.set_frozen_act(5);
                scene.set_frozen(pose);
                shot(&format!("idle-{pose:03}"))?;
            }
            // a long amount leaves no room beside it
            let zero = app.get_balance();
            app.set_balance("123 456.123456789".into());
            for (act, step) in [(5, 0), (1, 31), (3, 8)] {
                scene.set_frozen_act(act);
                scene.set_frozen(step);
                shot(&format!("long-{act}-{step:02}"))?;
            }
            app.set_balance(zero);
            let check = app.global::<ui::ConnectionCheck>();
            let (stage, attempt, time) = (check.get_stage(), check.get_attempt(), check.get_elapsed());
            check.set_stage(ui::ConnectionStage::Running);
            check.set_attempt(format!("{} · Tor 45 %", fill(tr("Trying: {}", "Пробуем: {}"), &["WebTunnel"])).into());
            check.set_elapsed(fill(tr("{} s of {} s", "{} с из {} с"), &["37", "180"]).into());
            check.set_progress(0.36);
            check.set_relays_asked(5);
            check.set_relays_answered(3);
            check.set_open(true);
            for (picture, steps) in [(1, [10, 30, 58]), (2, [16, 44, 80]), (3, [8, 28, 64]), (4, [12, 34, 60]),
                (5, [20, 60, 90]), (6, [20, 56, 78]), (7, [4, 40, 70]), (8, [6, 27, 70])] {
                check.set_scene(picture);
                for step in steps {
                    scene.set_frozen(step);
                    shot(&format!("tor-{picture}-{step:02}"))?;
                }
            }
            check.set_open(false);
            check.set_scene(0);
            check.set_stage(stage);
            check.set_attempt(attempt);
            check.set_elapsed(time);
            scene.set_frozen_act(0);
            scene.set_frozen(-1);
            app.global::<ui::Money>().set_looking(false);
            app.set_balance(sum);
            app.set_balance_note(note);
            crate::live::show_money(&app, Some((24_137_000_000, 0, 0, 0, false)));
            app.global::<ui::Settings>().set_can_open_places(width != 360);
            app.set_files_path("C:\\GrinSight\\data".into());
            app.set_guard_path("C:\\GrinSight\\guard".into());
            app.set_storage_check_rows(model(vec![ui::StorageAccessRow { path: "C:\\GrinSight\\data\\profile.json".into(), caption: "Файл кошелька · Общий доступ".into() }]));
            app.set_storage_check_open(true);
            shot("8-files")?;
            app.set_storage_check_open(false);
            app.set_chat_picked_at_start(0);
            app.global::<ui::Settings>().set_side_open(true);
            shot("1-main-open")?;
            app.global::<ui::Settings>().set_side_open(false);
            // a window opened over another returns to it: each is closed first
            for (sheet, what) in [(1, "2-send"), (4, "3-receive"), (16, "7-settings")] {
                app.set_sheet(sheet);
                shot(what)?;
                app.set_sheet(0);
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                assert_eq!(app.get_sheet(), 0, "{name} {width} {what}");
            }
            app.global::<crate::ui::Settings>().set_rail_open(true);
            app.set_sheet(16);
            shot("8-settings-detailed")?;
            app.set_sheet(0);
            check.set_center_open(true);
            shot("4-map")?;
            check.set_center_open(false);
            market.set_modules_open(true);
            market.set_modules_view(1);
            market.set_tab(1);
            shot("5-board")?;
            check.invoke_ask_module(5, false);
            shot("9-ask-tor")?;
            check.invoke_cancel_review();
            market.set_tab(0);
            market.set_modules_open(false);
            market.set_exchange_open(true);
            shot("6-exchange")?;
            market.set_exchange_open(false);
            market.set_modules_open(true);
            market.set_modules_view(2);
            shot("6-exchange-card")?;
            market.set_modules_open(false);
            market.set_modules_view(1);
            app.global::<crate::ui::Settings>().set_rail_open(false);
        }
    }
    Ok(())
}

#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_home() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.show()?;
    let theme = app.global::<Theme>();
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name(tr("Main", "Основной").into());
        app.set_network("Testnet".into());
        app.set_all_ops(model([("Boris", "Борис", "+12.00"), ("Anna", "Аня", "−1.50"), ("Vera", "Вера", "+0.75")].into_iter().map(|(en, ru, amount)| ui::OpLine {
            who: tr(en, ru).into(), sub: tr("In a block", "В блоке").into(),
            amount: amount.into(), incoming: amount.starts_with('+'), day: tr("Today", "Сегодня").into(),
            ..Default::default()
        }).collect()));
        app.set_page(1);
        app.set_sheet(0);
        for (width, height) in [(360, 800), (600, 850)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            let shot = |name: &str| {
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))
            };
            let label = |text: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, text).next().is_some();
            app.set_verified_good(true);
            app.set_verified_chip(tr("Synced", "Синхронизирован").into());
            app.set_active_problems(0);
            shot("home-good")?;
            assert!(label(tr("Everything works", "Всё работает")), "{lang} {width}");
            app.set_tor_on(true);
            app.set_nostr_on(true);
            app.set_addr_good(true);
            app.set_link_good(true);
            app.global::<ui::Lamps>().set_tor_tone(1);
            app.global::<ui::Lamps>().set_nostr_tone(1);
            app.set_active_problems(1);
            shot("home-partly")?;
            // a problem is named, not hinted at
            app.set_state_note(crate::sync::words(crate::sync::Kind::DeliveryFailing).0.into());
            shot("home-partly")?;
            assert!(label(crate::sync::words(crate::sync::Kind::DeliveryFailing).0), "{lang} {width}");
            app.set_link_good(false);
            app.global::<ui::Lamps>().set_nostr_tone(2);
            app.set_link_good(true);
            app.global::<ui::Lamps>().set_nostr_tone(1);
            app.set_verified_good(false);
            app.set_state_note("".into());
            shot("home-problems")?;
            assert!(label(tr("There are problems", "Есть неполадки")), "{lang} {width}");
            // while the check runs and nothing is wrong, its own words stay
            app.set_active_problems(0);
            app.set_verified_chip(tr("Checking the chain", "Сверяется с сетью").into());
            shot("home-checking")?;
            assert!(label(tr("Checking the chain", "Сверяется с сетью")) && !label(tr("Everything works", "Всё работает")), "{lang} {width}");
        }
        // The same word in the header of a wide window
        app.global::<Device>().set_phone(false);
        window.set_size(PhysicalSize::new(1440, 900));
        for (name, good, problems, word) in [
            ("home-good", true, 0, tr("Everything works", "Всё работает")),
            ("home-partly", true, 1, crate::sync::words(crate::sync::Kind::DeliveryFailing).0),
            ("home-problems", false, 2, tr("There are problems", "Есть неполадки")),
            ("home-checking", false, 0, tr("Checking the chain", "Сверяется с сетью")),
        ] {
            app.set_verified_good(good);
            app.set_verified_chip(if good { tr("Synced", "Синхронизирован") } else { tr("Checking the chain", "Сверяется с сетью") }.into());
            app.set_active_problems(problems);
            app.set_state_note(if name == "home-partly" { word } else { "" }.into());
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
            draw(&window, &dir.join(format!("{lang}-aurora-1440-{name}.bmp")))?;
            assert!(i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, word).next().is_some(), "{lang} 1440 {name}");
        }
    }
    Ok(())
}

/// The three pictures of the website and the README, on sample data: the
/// wallet on a computer, the first step of Send, and the wallet on a phone,
/// drawn twice as sharp.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_website() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    app.show()?;
    let theme = app.global::<Theme>();
    let market = app.global::<ui::Marketplace>();
    // the other themes in English only, under names of their own
    for (lang, tint, mark) in [("ru", ui::Tint::Aurora, ""), ("en", ui::Tint::Aurora, ""), ("tr", ui::Tint::Aurora, ""), ("es", ui::Tint::Aurora, ""), ("de", ui::Tint::Aurora, ""),
        ("en", ui::Tint::Forest, "-forest"), ("en", ui::Tint::Honey, "-honey"), ("en", ui::Tint::Day, "-day")] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(tint);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name(tr("Main", "Основной").into());
        app.set_network("Testnet".into());
        app.set_all_ops(model([("Boris", "Борис", "+12.00"), ("Anna", "Аня", "−1.50"), ("Vera", "Вера", "+0.75"), ("Coffee shop", "Кофейня", "−0.12")]
            .into_iter().map(|(en, ru, amount)| ui::OpLine {
                who: tr(en, ru).into(), sub: tr("In a block", "В блоке").into(),
                amount: amount.into(), incoming: amount.starts_with('+'), day: tr("Today", "Сегодня").into(),
                ..Default::default()
            }).collect()));
        app.set_verified_good(true);
        app.set_verified_chip(tr("Synced", "Синхронизирован").into());
        app.set_active_problems(0);
        market.set_board_enabled(true);
        market.set_board_phase("ready".into());
        market.set_board_available(true);
        market.set_board_route("tor".into());
        market.set_exchange_available(true);
        market.set_exchange_enabled(true);
        market.set_exchange_ready(true);
        market.set_exchange_route("tor".into());
        for (width, height, scale, sheet, name) in // the computer in the size of the first window (side_window.rs)
            [(890_u32, 960_u32, 2_u32, 0, "flow"), (890, 960, 2, 1, "main"), (412, 912, 2, 0, "phone"), (360, 780, 2, 0, "narrow"), (360, 780, 2, 0, "more")] {
            app.global::<Device>().set_phone(width < 760);
            app.global::<ui::Commands>().set_can_picture(width >= 760); // as on Android
            window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if scale == 2 { 2.0 } else { 1.0 } });
            window.set_size(PhysicalSize::new(width.saturating_mul(scale), height.saturating_mul(scale)));
            app.set_page(1);
            app.set_phone_tab(if name == "more" { 3 } else { 0 });
            app.set_sheet(sheet);
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
            draw(&window, &dir.join(format!("shot-{name}-{lang}{mark}.bmp")))?;
            app.set_sheet(0);
        }
    }
    Ok(())
}

/// The screens of a phone in English for a post about the wallet, on sample data.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_post() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    // icons and buttons as the wallet shows them, from ready pictures
    crate::glyphs::wire(&app.global());
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.global::<ui::Find>().on_matches(|name, part| name.to_lowercase().contains(&part.to_lowercase()));
    app.show()?;
    set_language(&app, "en");
    app.global::<Theme>().set_name(ThemeName::Instrument);
    let market = app.global::<ui::Marketplace>();
    let listing = |id: &str, title: &str, text: &str, category: &str, price: &str, place: &str| ui::Listing {
        id: id.repeat(32).into(), title: title.into(), description: text.into(), category: category.into(),
        price: price.into(), place: place.into(), search: title.into(), ..Default::default()
    };
    let tints = [("aurora", ui::Tint::Aurora), ("forest", ui::Tint::Forest), ("honey", ui::Tint::Honey), ("day", ui::Tint::Day)];
    for (phone, (name, tint)) in [true, false].into_iter().flat_map(|phone| tints.map(|tint| (phone, tint))) {
        app.global::<Device>().set_phone(phone);
        app.global::<ui::Commands>().set_can_picture(!phone); // as on Android
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(824, 1824) } else { PhysicalSize::new(1920, 1290) });
        fill_sample(&app);
        fill_sample_sheets(&app);
        app.global::<Theme>().set_tint(tint);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name("Main".into());
        app.set_network("Testnet".into());
        // nobody holds this key, and it is an address of the test network: no reader can lose coins to a picture
        let address = fly_safe_display::address(&fly_safe_display::address_of_key(&[7; 32], true)).map_err(|e| format!("{e:?}"))?;
        app.set_address_groups(model(address.groups.iter().map(|group| group.as_str().into()).collect()));
        app.set_address_full(address.full.as_str().into());
        app.set_verified_good(true);
        app.set_active_problems(0);
        app.set_tor_on(true);
        app.set_addr_good(true);
        app.set_addr_tone(1);
        app.set_waiting(model(vec![ui::Waiting { who: "Anna".into(), what: "5 GRIN".into(), action: "Review".into(), second: "".into(), ..Default::default() }]));
        app.set_all_ops(model([("Boris", "+12.00"), ("Anna", "−1.50"), ("Vera", "+0.75"), ("Coffee shop", "−0.12")].into_iter().map(|(who, amount)| ui::OpLine {
            who: who.into(), sub: "In a block".into(), amount: amount.into(), incoming: amount.starts_with('+'), day: "Today".into(), ..Default::default()
        }).collect()));
        market.set_board_available(true);
        market.set_board_enabled(true);
        market.set_board_phase("ready".into());
        market.set_board_route("tor".into());
        market.set_feed_state("ready".into());
        market.set_exchange_available(true);
        market.set_exchange_enabled(true);
        market.set_exchange_ready(true);
        market.set_exchange_phase("ready".into());
        market.set_exchange_route("tor".into());
        market.set_signed_in(true);
        market.set_can_trade(true);
        market.set_can_order(true);
        market.set_can_deposit(true);
        market.set_can_withdraw(true);
        sample_market(&market);
        market.on_board_rows(|rows, _, _, _, _, _, _, _| rows);
        let shot = |what: &str| {
            for _ in 0..6 {
                slint::platform::update_timers_and_animations();
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            draw(&window, &dir.join(format!("post-{}{name}-{what}.bmp", if phone { "" } else { "wide-" })))
        };
        app.set_page(1);
        shot("1-main")?;
        let check = app.global::<ui::ConnectionCheck>();
        check.set_stage(ui::ConnectionStage::Running);
        check.set_attempt("Trying: meek · Tor 45 %".into());
        check.set_elapsed("37 s of 180 s".into());
        check.set_progress(0.36);
        check.set_scene(5);
        app.global::<ui::Scene>().set_frozen(20);
        check.set_open(true);
        shot("7-tor")?;
        check.set_open(false);
        check.set_scene(0);
        check.set_stage(ui::ConnectionStage::Idle);
        app.global::<ui::Scene>().set_frozen(-1);
        for (sheet, what) in [(1, "2-send"), (4, "3-receive")] {
            app.set_sheet(sheet);
            shot(what)?;
            app.set_sheet(0);
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
        }
        app.set_chat_index(0);
        app.set_chat_lines(model(app.get_chat_lines().iter().filter(|line| !line.warn).map(|mut line| {
            if line.text.contains("https") { line.text = "Hi! Can you send 0.5 for lunch?".into(); }
            if line.state.contains("waiting") { line.state = "Relay accepted the message".into(); }
            line
        }).collect()));
        app.set_page(4);
        shot("4-chat")?;
        app.set_page(1);
        market.set_feed(model(vec![
            listing("02", "Desk lamp", "Adjustable arm, warm light. Works well.", "sell", "0.50", "Lisbon"),
            listing("03", "Bicycle repair", "I come to you with my own tools.", "services", "12", "Berlin"),
            listing("04", "Vinyl for books", "A box of jazz records for science fiction.", "trade", "", "Prague"),
        ]));
        market.set_modules_open(true);
        market.set_modules_view(1);
        market.set_tab(1);
        shot("5-board")?;
        market.set_tab(0);
        market.set_modules_open(false);
        market.set_exchange_open(true);
        shot("6-exchange")?;
        market.set_exchange_open(false);
    }
    Ok(())
}

/// The details window names what an owner reads; the numbers of the
/// proofs and the checkpoint files wait behind a button each.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_details() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    use crate::sync::{split_rows, Row};
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let theme = app.global::<Theme>();
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.set_network("Mainnet".into());
        app.set_live(true);
        app.set_testnet(false);
        app.set_point_import(true);
        app.set_previous_chain("".into());
        let row = |label: &str, value: &str, tone| Row { label: label.into(), value: value.into(), tone };
        let rows = vec![
            row(tr("Until verified", "До «Проверено»"), "7 s", 1),
            row(tr("Headers verified", "Заголовки проверены"), "✓ 3 s", 1),
            row(tr("Network check", "Проверка сети"), "ready", 1),
            row("M5 · kernels", "4 149 868", 1),
            row(tr("Wallet", "Кошелёк"), tr("at the tip, block 4 162 240", "на вершине, блок 4 162 240"), 1),
            row(tr("Confirmation", "Подтверждение"), tr("after 10 blocks", "через 10 блоков"), 0),
            row(tr("Message delivery", "Доставка сообщений"), tr("working", "работает"), 1),
        ];
        let put = |rows: &[Row], timeline: usize| {
            let lines = |rows: Vec<Row>| model(rows.into_iter().map(|r| ui::SyncRow { label: r.label.into(), value: r.value.into(), tone: r.tone }).collect::<Vec<_>>());
            let (main, rest) = split_rows(rows, timeline);
            app.set_sync_main(lines(main));
            app.set_sync_technical(lines(rest));
            app.set_sync_rows(lines(rows.to_vec()));
            app.set_sync_timeline_length(i32::try_from(timeline).unwrap_or_default());
        };
        put(&rows, 2);
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            let shot = |name: &str| {
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))
            };
            let press = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
                ElementHandle::find_by_accessible_label(&app, name)
                    .find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::Checkbox | AccessibleRole::RadioButton)))
                    .ok_or(format!("no {name}"))?.invoke_accessible_default_action();
                Ok(())
            };
            app.set_verified_good(true);
            app.set_verified_chip(tr("VERIFIED", "ПРОВЕРЕНО").into());
            app.set_sheet(15);
            shot("details")?;
            let has = |text: &str| ElementHandle::find_by_accessible_label(&app, text).next().is_some();
            assert!(!has("M5 · kernels") && !has(tr("Choose a point file", "Выбрать файл точки")), "{lang} {width}");
            press(tr("For experts", "Для опытных"))?;
            press(tr("What the program reports", "Что сообщает программа"))?;
            shot("details-technical")?;
            assert!(has("M5 · kernels"), "{lang} {width}");
            press(tr("Hide what the program reports", "Скрыть, что сообщает программа"))?;
            press(tr("Point of the chain", "Точка цепи"))?;
            shot("details-files")?;
            assert!(has(tr("Choose a point file", "Выбрать файл точки")), "{lang} {width}");
            app.set_sheet(0);
            shot("closed")?;
            app.set_verified_good(false);
            app.set_verified_chip(tr("CATCHING UP", "ДОГОНЯЕТ").into());
            app.set_sheet(15);
            shot("details-checking")?;
            app.set_sheet(0);
            shot("closed")?;
        }
    }
    Ok(())
}

/// The transfer file window saves a copy or checks one. Pictures of
/// both modes and of what a check shows, with synthetic data and no host.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_transfer_check() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let theme = app.global::<Theme>();
    let lines = |words: &[&str]| model(words.iter().map(|line| slint::SharedString::from(*line)).collect::<Vec<_>>());
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name(tr("Main", "Основной").into());
        app.set_network("Testnet".into());
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            let shot = |name: &str| {
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))
            };
            app.set_page(1);
            app.set_transfer_system_picker(false);
            app.set_transfer_mode(0);
            app.set_transfer_found(lines(&[]));
            app.set_transfer_found_other(false);
            app.set_transfer_path("".into());
            app.set_sheet_error("".into());
            app.set_security_note("".into());
            app.set_transfer_last(crate::copy_note(0, 1_798_000_000).into());
            // the copy the wallet renews by itself: asked once, no folder yet, a folder, and a problem with it
            let copy = app.global::<ui::CopyItself>();
            copy.set_available(true);
            copy.set_remind(true);
            shot("copy-reminder")?;
            copy.set_remind(false);
            copy.set_folder("".into());
            copy.set_problem("".into());
            app.set_sheet(28);
            shot("copy-itself-none")?;
            copy.set_folder(r"D:\OneDrive\GrinSight".into());
            copy.set_last(crate::fill(tr("Last renewed: {}", "Обновлена: {}"), &[tr("today", "сегодня")]).into());
            shot("copy-itself")?;
            copy.set_problem(tr("The folder cannot be reached now. The copy goes on when it is back, or choose another folder.",
                "Папка сейчас недоступна. Когда она появится, копия продолжится. Или выберите другую.").into());
            shot("copy-itself-problem")?;
            app.set_transfer_mode(0);
            shot("copy-save")?;
            app.set_transfer_last(crate::copy_note(1_797_950_000, 1_798_986_800).into());
            app.set_transfer_mode(1);
            app.set_transfer_path(r"C:\Users\anna\Documents\grinsight-profile.gst".into());
            app.set_security_note(tr("Transfer file saved. Keep its password separate. Enter the file password once more to check that the copy can be read.",
                "Файл переноса сохранён. Храните пароль отдельно. Введите пароль файла ещё раз, чтобы проверить, что копия читается.").into());
            shot("copy-saved")?;
            app.set_security_note("".into());
            let made = crate::fill(tr("Made {}", "Создана {}"), &[&crate::report_time(1_797_950_000)]);
            let counts = crate::fill(tr("Contacts: {} · messages: {} · payments: {} · groups: {}", "Контактов: {} · сообщений: {} · платежей: {} · групп: {}"), &["3", "12", "5", "1"]);
            let coins = tr("Coins are not in the file: they are restored from the recovery words.", "Монет в файле нет: они восстанавливаются по словам восстановления.");
            app.set_transfer_found(lines(&[tr("The copy can be read. It is of this wallet.", "Копия читается. Она от этого кошелька."), &made, &counts, coins]));
            shot("copy-own")?;
            let grown = crate::fill(tr("New since the copy: contacts {} · messages {} · payments {} · groups {}", "Новое после копии: контактов {} · сообщений {} · платежей {} · групп {}"), &["1", "4", "1", "0"]);
            let edits = crate::fill(tr("Since the copy: edited {} · removed {}", "После копии: изменено {} · удалено {}"), &["2", "1"]);
            app.set_transfer_found(lines(&[tr("The copy can be read. It is of this wallet.", "Копия читается. Она от этого кошелька."), &made, &counts, &grown, &edits,
                tr("The messaging key in this wallet is not the one in the copy.", "Ключ для сообщений в этом кошельке не тот, что в копии."),
                tr("These changes are not in the file. Save a new copy to keep them.", "Этих изменений в файле нет. Чтобы сохранить их, сделайте новую копию."), coins]));
            shot("copy-grown")?;
            app.set_transfer_found(lines(&[tr("The copy can be read, but it is of another wallet.", "Копия читается, но она от другого кошелька."), &made, &counts, coins]));
            app.set_transfer_found_other(true);
            shot("copy-other")?;
            app.set_transfer_found(lines(&[]));
            app.set_transfer_found_other(false);
            app.set_sheet_error(tr("The file did not open: the password is wrong or the file was changed. The two cannot be told apart.",
                "Файл не открылся: неверный пароль или файл изменён. Отличить одно от другого нельзя.").into());
            shot("copy-refused")?;
            // closing the window leaves nothing for the next opening
            app.set_sheet(0);
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
            assert_eq!((app.get_transfer_mode(), app.get_transfer_path().is_empty()), (0, true), "{lang} {width}");
            // The file goes in on the page of the words
            let copy = app.global::<ui::CopyIn>();
            app.set_page(3);
            shot("restore-words")?;
            copy.set_open(true);
            copy.set_path(r"C:\Users\anna\Documents\grinsight-profile.gst".into());
            copy.set_password("a file passphrase".into());
            app.set_flow_error(tr("This copy is of another wallet: it does not fit these words. No wallet was made.",
                "Это копия другого кошелька: она не подходит к этим словам. Кошелёк не создан.").into());
            shot("restore-copy")?;
            app.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(width as f32 / 2., height as f32 / 2.), delta_x: 0., delta_y: -4000.,
            });
            shot("restore-copy-end")?;
            assert!(i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, tr("File password", "Пароль файла")).next().is_some(), "{lang} {width}");
            // a phone: the system's window copies the file, before the words are typed
            app.set_flow_error("".into());
            copy.set_system_picker(true);
            for (name, path, said) in [
                ("restore-phone-choose", "", tr("Choose the file first. While you choose, this page closes and forgets what was typed; then it comes back by itself.",
                    "Сначала выберите файл. Пока вы выбираете, эта страница закроется и забудет набранное, затем вернётся сама.")),
                ("restore-phone-chosen", "/data/x.gst", tr("The file is chosen.", "Файл выбран.")),
            ] {
                copy.set_path(path.into());
                shot(name)?;
                assert!(i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, said).next().is_some(), "{lang} {width} {name}");
            }
            copy.set_system_picker(false);
            copy.set_path("".into());
            copy.set_open(false);
            app.set_flow_error("".into());
            app.set_page(1);
        }
    }
    Ok(())
}

/// How two people meet: giving oneself, opening a link, being added, the one
/// question. Made-up people and keys.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_meeting() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    use i_slint_backend_testing::ElementHandle;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let theme = app.global::<Theme>();
    let meet = app.global::<ui::Meet>();
    app.global::<ui::ChatRequests>().on_valid_sender(|name| !name.trim().is_empty());
    crate::people_filter::wire(&app);
    let link = format!("grinsight:contact?v=2&d={}&i={}", "Ab3".repeat(110), "x".repeat(22));
    for lang in ["ru", "en", "de", "ja"] {
        set_language(&app, lang);
        fill_sample(&app);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        let (boris, clara) = (tr("Boris", "Борис"), tr("Clara", "Клара"));
        app.global::<ui::Settings>().set_card_name(boris.into());
        for (width, height, phone) in [(360, 800, true), (1440, 900, false)] {
            theme.set_name(ThemeName::Instrument);
            theme.set_tint(if phone { ui::Tint::Aurora } else { ui::Tint::Forest });
            app.global::<Device>().set_phone(phone);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            app.set_sheet(0);
            app.set_nostr_on(true);
            let shot = |name: &str| {
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-{width}-meet-{name}.bmp")))
            };
            let seen = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
            meet.set_newcomers(model(Vec::new()));
            meet.set_link("".into());
            meet.set_error("".into());
            meet.set_view(0);
            meet.set_open(true);
            shot("1-share")?;
            assert!(seen(tr("A link for one person", "Ссылка для одного человека")) || lang != "en");
            meet.set_view(1);
            shot("2-name")?;
            meet.set_link(link.as_str().into());
            meet.set_view(2);
            shot("2b-link")?;
            meet.set_left(581);
            meet.set_view(3);
            shot("6-screen")?;
            meet.set_claimants(model(vec![ui::Newcomer { key: "a".into(), name: boris.into(), held: true }, ui::Newcomer { key: "b".into(), name: clara.into(), held: false }]));
            meet.set_held(boris.into());
            meet.set_view(4);
            shot("7-doubt")?;
            meet.set_open(false);
            // a card opened from a link, then a request of a stranger
            app.set_contact_v2_id("a".repeat(64).into());
            app.set_contact_v2_name(tr("Anna", "Анна").into());
            app.set_contact_v2_details("Nostr".into());
            app.set_contact_v2_invite(true);
            app.set_contact_v2_open(true);
            app.set_sheet(6);
            shot("3-add")?;
            app.set_contact_v2_ask_name(true);
            shot("3b-add-name")?;
            app.set_contact_v2_ask_name(false);
            app.set_contact_v2_incoming(1);
            shot("8-stranger")?;
            app.set_contact_v2_incoming(0);
            app.set_contact_v2_open(false);
            app.set_sheet(0);
            // the people: one who has just come, and what is known of each
            let routes = app.global::<ui::ContactRoutes>();
            let rows: Vec<_> = app.get_contacts().iter().enumerate().map(|(i, c)| ui::ContactEndpoint {
                key: format!("{i:064}").into(), nostr: i != 0, available: true, peer: -1, route: "tor".into(),
                level: [2, 1, 4, 3, 0][i % 5], address: "grin1sample".into(), preview: c.last, ..Default::default()
            }).collect();
            routes.set_rows(model(rows));
            routes.set_count(-1);
            app.set_auto_on(true);
            meet.set_newcomers(model(vec![ui::Newcomer { key: "0".repeat(64).into(), name: boris.into(), held: false }]));
            app.global::<ui::People>().set_tab(0);
            app.global::<ui::People>().set_open(true);
            shot("4-people")?;
            let first = app.get_contacts().row_data(0).ok_or("a contact")?.name;
            i_slint_backend_testing::ElementQuery::from_root(&app).match_descendants()
                .match_predicate(move |e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
                    && e.accessible_label().is_some_and(|label| label.starts_with(&format!("{first} · "))))
                .find_first().ok_or("the row")?.invoke_accessible_default_action();
            shot("5-person")?;
            app.global::<ui::People>().set_open(false);
        }
    }
    app.hide()?;
    Ok(())
}

/// The first run: the page of the password without a wallet, the password of
/// a new one, its main screen, and its words at the first "Receive".
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_first_run() -> Result<(), Box<dyn std::error::Error>> {
    let label = |app: &App, text: &str| i_slint_backend_testing::ElementHandle::find_by_accessible_label(app, text).next().is_some();
    let tr = language::shown;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_live(true);
    app.show()?;
    let theme = app.global::<Theme>();
    let settings = app.global::<Settings>();
    let connection = app.global::<ui::ConnectionCheck>();
    for lang in ["ru", "de", "ja", "en"] {
        set_language(&app, lang);
        for (width, height, phone) in [(360, 800, true), (1440, 900, false)] {
            theme.set_name(ThemeName::Instrument);
            theme.set_tint(if phone { ui::Tint::Aurora } else { ui::Tint::Forest });
            app.global::<Device>().set_phone(phone);
            window.set_size(PhysicalSize::new(width, height));
            let shot = |name: &str| -> Result<(), String> {
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-{width}-first-{name}.bmp")))
            };
            app.set_sheet(0);
            // the lines the page of the password shares with the wallet are said in this language too
            fill_sample(&app);
            app.global::<ui::Lamps>().set_tor_way(tr("Tor without bridges", "Tor без мостов").into());
            app.set_has_profile(false);
            app.set_login_note(SharedString::new());
            app.set_page(0);
            shot("1-login")?;
            app.set_options_open(true);
            shot("2-login-more")?;
            app.set_options_open(false);
            app.set_page(2);
            shot("3-password")?;
            // the wallet as it opens: nothing in it, and nothing asked yet
            app.set_has_profile(true);
            app.set_contacts(model(Vec::new()));
            app.set_ops(model(Vec::new()));
            app.set_all_ops(model(Vec::new()));
            app.set_waiting(model(Vec::new()));
            app.set_identity_made(false);
            app.set_balance(amount(0).into());
            app.set_balance_note(SharedString::new());
            app.set_incoming(SharedString::new());
            connection.set_managed(true);
            connection.set_uses_tor(true);
            connection.set_sync_over_tor(false);
            settings.set_first_steps_hidden(false);
            settings.set_first_steps_due(true);
            app.global::<ui::WordsFirst>().set_due(true);
            app.set_page(1);
            shot("4-main")?;
            words_first_screens(&app, |name| shot(&format!("5-words-{name}")))?;
            // the search for Tor: on the main screen, looked at, and what it can come to
            settings.set_first_steps_hidden(true);
            connection.set_searching(true);
            connection.set_stage(ui::ConnectionStage::Running);
            connection.set_scene(4);
            connection.set_attempt(format!("{} · Tor 45 %", tr("Trying: {}", "Пробуем: {}").replace("{}", "Snowflake")).into());
            connection.set_progress(0.45);
            shot("6-tor-search")?;
            // the other languages of a text of the window are not in this list
            let known = matches!(lang, "ru" | "en");
            assert!(!known || label(&app, tr("Looking for Tor", "Ищу Tor")), "{lang} {width}");
            connection.set_open(true);
            shot("7-tor-scene")?;
            connection.set_open(false);
            connection.set_searching(false);
            connection.set_stage(ui::ConnectionStage::Idle);
            for (word, name) in [(3, "8-tor-blocked"), (1, "9-no-internet"), (2, "9-wrong-clock")] {
                connection.set_tor_word(word);
                shot(name)?;
                assert!(!known || label(&app, tr("Keep looking", "Продолжать искать")) == (word == 3), "{lang} {width} {name}");
            }
            connection.set_tor_word(0);
            settings.set_first_steps_due(false);
            connection.set_managed(false);
        }
    }
    app.hide()?;
    Ok(())
}

/// "Download the update": before, on the way, checked, and refused.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_update() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    let news = app.global::<ui::ReleaseNews>();
    for lang in ["ru", "de", "ja", "en"] {
        set_language(&app, lang);
        fill_sample(&app);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        app.global::<Theme>().set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            news.set_available(true);
            news.set_enabled(true);
            news.set_version("0.6.8".into());
            news.set_can_download(true);
            news.set_route_known(true);
            news.set_direct(true);
            news.set_menu_open(true);
            for (stage, name, note) in [
                (ui::DownloadStage::Idle, "1-offer", String::new()),
                (ui::DownloadStage::Running, "2-running", crate::fill(tr("{} of {} MB", "{} из {} МБ"), &["41", "93"])),
                (ui::DownloadStage::Ready, "3-ready", String::new()),
                (ui::DownloadStage::Failed, "4-untrusted", tr("The signature or the sum of the package does not fit. The file is deleted. Do not install this release and tell the authors.",
                    "Подпись или контрольная сумма пакета не сошлась. Файл удалён. Не ставьте этот выпуск и сообщите авторам.").to_string()),
            ] {
                news.set_untrusted(stage == ui::DownloadStage::Failed);
                news.set_stage(stage);
                news.set_share(0.44);
                news.set_download_note(note.into());
                news.set_file(r"C:\Users\anna\Downloads\GrinSight-0.6.8-windows-x64-setup.exe".into());
                news.set_download_how(tr("Close GrinSight, open this file and install it over this version. The wallet data stays.",
                    "Закройте GrinSight, откройте этот файл и установите поверх этой версии. Данные кошелька останутся.").into());
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-{width}-update-{name}.bmp")))?;
            }
            news.set_menu_open(false);
        }
    }
    app.hide()?;
    Ok(())
}

/// Deals in a conversation of the board, with made-up payments.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_deals() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    app.show()?;
    let theme = app.global::<Theme>();
    let market = app.global::<ui::Marketplace>();
    live::deals::wire(&app);
    live::wire_composer_helpers(&app);
    market.on_reply_fits(|_| true);
    let (listing, thread) = ("a".repeat(64), "b".repeat(64));
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.global::<ui::Settings>().set_card_name(tr("Boris", "Борис").into());
        let bike = tr("Road bike, 54 cm", "Шоссейный велосипед, 54 см");
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            app.set_sheet(0);
            market.set_board_available(true);
            market.set_board_enabled(true);
            market.set_board_phase("ready".into());
            market.invoke_close_thread();
            market.set_personal(model(vec![ui::Listing { id: listing.as_str().into(), title: bike.into(), category: "sell".into(), price: "120".into(), ..Default::default() }]));
            market.set_thread_listing(listing.as_str().into());
            market.set_thread_id(thread.as_str().into());
            market.set_thread_title(bike.into());
            let deal = |n: u32, terms: &str, payment: Option<&str>, closed: bool| serde_json::json!({"id": format!("d{n}"), "number": n,
                "listing": listing, "thread": thread, "title": bike, "terms": terms, "amount": "120000000000", "pays": true, "at": 1, "payment": payment, "closed": closed});
            let by_post = tr("Sent by post on Friday", "Отправка почтой в пятницу");
            let deals = serde_json::json!([deal(3, by_post, None, false), deal(2, "", Some("o2"), false), deal(1, "", Some("o1"), false)]);
            let sends = serde_json::json!([{"op": "o1", "state": "confirmed", "amount": 120_000_000_000u64, "height": 4_150_100u64},
                {"op": "o2", "state": "finalized", "amount": 120_000_000_000u64, "made": 4_150_120u64},
                {"op": "0f3a9c217b", "state": "finalized", "amount": 120_000_000_000u64, "made": 4_150_126u64}]);
            live::deals::sample(&app, &serde_json::json!([]), &sends, 4_150_127);
            let shot = |name: &str| {
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))
            };
            let seen = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
            let press = |label: &str| -> Result<(), Box<dyn std::error::Error>> {
                ElementHandle::find_by_accessible_label(&app, label).find(|e| e.accessible_role() == Some(AccessibleRole::Button))
                    .ok_or(format!("no {label}"))?.invoke_accessible_default_action();
                Ok(())
            };
            shot("deal-none")?;
            assert!(!seen(tr("Send my card", "Отправить мою визитку")), "{lang} {width}");
            press(tr("Make a deal", "Оформить сделку"))?;
            assert_eq!((market.get_deal_sum().as_str(), market.get_deal_pays()), ("120", true), "the listing fills the deal in");
            shot("deal-new")?;
            market.set_deal_form(false);
            live::deals::sample(&app, &deals, &sends, 4_150_127);
            shot("deal-list")?;
            assert!(seen(&tr("Paid · block {}", "Оплачен · блок {}").replace("{}", "4\u{202f}150\u{202f}100"))
                || market.get_deals().iter().any(|row| row.state == 3), "{lang} {width}");
            // the actions of one deal end above the next deal
            let place = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next()
                .map(|e| (e.absolute_position().y, e.size().height)).ok_or(format!("no {label}"));
            press(tr("More options", "Дополнительно"))?;
            slint::platform::update_timers_and_animations();
            let (last, height) = place(tr("Close the deal", "Закрыть сделку"))?;
            let (next, _) = place(&tr("Deal {}", "Сделка {}").replace("{}", "2"))?;
            assert!(last + height < next, "{lang} {width}: {last} + {height}, {next}");
            press(tr("Put the terms into the reply", "Вставить условия в ответ"))?;
            assert!(market.get_thread_draft().contains(by_post) && market.get_thread_draft().contains("120"), "{}", market.get_thread_draft());
            // paying opens the ordinary send window with the exact sum
            // the wallet has a payment of this sum with no deal: it is told first
            press(tr("Pay", "Оплатить"))?;
            assert!(app.get_sheet() == 0 && !market.get_deal_error().is_empty(), "{lang} {width}");
            shot("deal-same-sum")?;
            press(tr("Pay", "Оплатить"))?;
            assert!(market.get_deal_error().is_empty(), "{lang} {width}");
            shot("deal-pay")?;
            assert_eq!((app.get_sheet(), app.get_send_amount().as_str(), app.get_send_to()), (1, "120", -1), "{lang} {width}");
            app.set_sheet(0);
            shot("closed")?;
            // the conversation was drawn anew: what is seldom needed is folded again
            if !seen(tr("Link the payment", "Привязать платёж")) { press(tr("More options", "Дополнительно"))?; }
            slint::platform::update_timers_and_animations();
            press(tr("Link the payment", "Привязать платёж"))?;
            shot("deal-link")?;
            // one payment is free: the other two of the same sum belong to their deals
            assert_eq!(market.get_deal_offers().row_count(), 1, "{lang} {width}");
            market.invoke_close_thread();
            // every deal in one place
            market.set_tab(2);
            market.set_deals_open(true);
            shot("deals-all")?;
            assert_eq!(market.get_all_deals().row_count(), 3, "{lang} {width}");
            assert!(seen(tr("Save the deals to a file", "Сохранить сделки в файл")), "{lang} {width}");
            market.set_deals_open(false);
            // a search kept, two new listings, a look at them
            let ad = |n: u32, title: &str, created: u32| ui::Listing { id: format!("{n:064}").into(), title: title.into(), search: title.to_lowercase().into(),
                category: "sell".into(), price: "5".into(), created: created.to_string().into(), ..Default::default() };
            market.set_feed(model(vec![ad(1, bike, 100)]));
            market.set_board_search(bike.split(' ').next().unwrap_or_default().into());
            market.invoke_search_keep();
            assert_eq!(market.get_searches().row_data(0).map(|s| s.fresh), Some(0), "what is on screen is not new");
            market.set_feed(model(vec![ad(1, bike, 100), ad(2, bike, 101), ad(3, bike, 102), ad(4, tr("Lamp", "Лампа"), 103)]));
            live::deals::show_searches(&market);
            assert_eq!(market.get_searches().row_data(0).map(|s| s.fresh), Some(2), "{lang} {width}");
            market.set_board_search("".into());
            market.set_tab(1);
            market.set_modules_view(1);
            app.set_phone_tab(0);
            market.set_modules_open(true);
            shot("searches")?;
            for name in [tr("Filters", "Фильтры"), tr("Feed", "Лента")] {
                let tall = ElementHandle::find_by_accessible_label(&app, name).map(|e| e.size().height).fold(0., f32::max);
                assert!(tall > 0. && tall <= 48., "{lang} {width}: {name} is {tall} high");
            }
            market.invoke_search_use(0);
            assert_eq!((market.get_searches().row_data(0).map(|s| s.fresh), market.get_board_results().row_count()), (Some(0), 3), "{lang} {width}");
            shot("search-used")?;
            market.set_modules_open(false);
            market.invoke_search_drop(0);
            assert_eq!(market.get_searches().row_count(), 0);
            market.set_board_search("".into());
            // an own listing: sold, then published again
            let own = ui::Listing { id: listing.as_str().into(), title: bike.into(), description: tr("Light, new tyres.", "Лёгкий, новые шины.").into(),
                category: "sell".into(), price: "120".into(), own: true, tags: "bike,road".into(), ..Default::default() };
            market.set_board_route("tor".into());
            market.set_personal(model(vec![own.clone()]));
            market.set_detail_id(listing.as_str().into());
            shot("sold-offer")?;
            let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
            let seen_action = asked.clone();
            market.on_board_action(move |action, id, _| seen_action.borrow_mut().push(format!("{action} {}", id.len())));
            press(tr("Sold: take it off the board", "Продано: снять с доски"))?;
            assert_eq!(asked.borrow().as_slice(), ["sold 64"], "{lang} {width}");
            assert!(market.get_personal().row_data(0).is_some_and(|row| !row.marked_sold), "no mark before the host took the withdrawal");
            market.invoke_mark_sold(listing.as_str().into(), true);
            assert!(market.get_personal().row_data(0).is_some_and(|row| row.marked_sold), "{lang} {width}");
            market.set_personal(model(vec![ui::Listing { archived: true, marked_sold: true, ..own }]));
            shot("sold-archived")?;
            press(tr("Publish again", "Опубликовать снова"))?;
            shot("sold-again")?;
            assert!(market.get_compose() && !market.get_compose_again(), "{lang} {width}");
            press(tr("Preview", "Предпросмотр"))?;
            shot("sold-again-preview")?;
            assert!(seen(bike) && seen("120 GRIN") && seen("#bike") && seen("#road"), "{lang} {width}: everything of the old listing");
            market.set_compose(false);
            shot("closed")?;
            assert!(!market.get_compose() && market.get_listing_draft().title.is_empty(), "publishing again keeps no draft");
            // a listing begun and left is there the next time
            market.set_listing_draft(ui::ListingDraft { title: tr("Desk lamp", "Настольная лампа").into(), text: "x".into(), category: "sell".into(), price: "3".into(), ..Default::default() });
            market.set_compose_kind("".into());
            market.set_compose(true);
            shot("draft")?;
            press(tr("Start afresh", "Начать заново"))?;
            shot("draft-cleared")?;
            assert!(market.get_listing_draft().title.is_empty(), "{lang} {width}: the draft is cleared");
            market.set_compose(false);
        }
    }
    Ok(())
}

/// The page of the till in each of its states, with made-up orders.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_till() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    use i_slint_backend_testing::ElementHandle;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.show()?;
    let theme = app.global::<Theme>();
    let till = app.global::<ui::Till>();
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_address_full(crate::SAMPLE_ADDRESS.into());
        app.set_addr_good(true);
        // an option for sellers: without it the wallet shows nothing of the till
        let settings = app.global::<ui::Settings>();
        live::wire_commands(&app);
        let found = || app.global::<ui::Commands>().invoke_search(tr("till", "касса").into()).iter().any(|hit| hit.id == "till");
        let seen = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
        app.global::<Device>().set_phone(false);
        window.set_size(PhysicalSize::new(1440, 900));
        app.set_page(1);
        app.global::<ui::InvoiceFor>().set_name("".into());
        for on in [false, true] {
            settings.set_till_enabled(on);
            till.set_view(0);
            app.global::<ui::Commands>().set_invoice_amount("1".into());
            app.set_sheet(4);
            draw(&window, &dir.join(format!("{lang}-aurora-1440-receive-till-{on}.bmp")))?;
            assert_eq!((found(), seen(tr("Open the point of sale", "Открыть кассу"))), (on, on), "{lang}");
            app.set_sheet(29);
            draw(&window, &dir.join("till-gate.bmp"))?;
            assert_eq!(seen(tr("Show to the buyer", "Показать покупателю")), on, "{lang}");
            app.set_sheet(0);
            app.global::<ui::Commands>().set_settings_pane(3);
            app.set_sheet(16);
            app.set_live(true);
            draw(&window, &dir.join(format!("{lang}-aurora-1440-settings-till-{on}.bmp")))?;
            let name = tr("Turn on point of sale mode", "Включить режим кассы");
            let switch = || ElementHandle::find_by_accessible_label(&app, name).find(|item| item.accessible_checkable() == Some(true));
            assert_eq!(switch().ok_or("the switch of the till")?.accessible_checked(), Some(on), "{lang}");
            assert_eq!(seen(tr("Open the point of sale", "Открыть кассу")), on, "{lang}: the way to the till");
            switch().ok_or("the switch of the till")?.invoke_accessible_default_action();
            assert_eq!(settings.get_till_enabled(), !on, "{lang}: a press changes it");
            settings.set_till_enabled(on);
            app.set_live(false);
            app.set_sheet(0);
        }
        app.global::<ui::Commands>().set_invoice_amount("".into());
        let order = |n: u32, amount: u64, comment: &str, slate: Option<&str>, cancelled: bool| serde_json::json!({
            "id": format!("o{n}"), "number": n, "amount": amount.to_string(), "asked": "2500000000", "comment": comment,
            "at": 1_797_950_000u64, "slate_id": slate, "cancelled": cancelled});
        let coffee = tr("Coffee and a bun", "Кофе и булочка");
        let orders = serde_json::json!([order(12, 2_500_001_000, coffee, None, false), order(11, 2_500_000_000, coffee, None, false),
            order(10, 12_000_000_000, tr("Book", "Книга"), Some("s10"), false), order(9, 2_500_000_000, coffee, Some("s9"), false),
            order(8, 700_000_000, "", Some("s8"), false), order(7, 1_000_000_000, tr("Tea", "Чай"), None, true)]);
        let incoming = serde_json::json!([{"slate_id": "s10", "status": "waiting"}, {"slate_id": "s9", "status": "preliminary", "height": 4_150_127u64},
            {"slate_id": "s8", "status": "confirmed", "height": 4_150_100u64}]);
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            app.set_sheet(29);
            // a price in other money, with its rate, source and time
            let market = app.global::<ui::Marketplace>();
            market.set_exchange_enabled(true);
            market.set_quotes(model(vec![ui::ExchangeQuote { asset: "USDT".into(), rate: "0.015".into(), at: "14:05 UTC".into(), ..Default::default() },
                ui::ExchangeQuote { asset: "BTC".into(), rate: "0.00000015".into(), at: "09:10 UTC".into(), stale: true, ..Default::default() }]));
            till.on_counted(|typed, unit, quotes| live::till::counted(&typed, &unit, &quotes));
            till.set_view(0);
            till.set_unit("USDT".into());
            till.set_amount("5".into());
            for _ in 0..3 { slint::platform::update_timers_and_animations(); }
            draw(&window, &dir.join(format!("{lang}-aurora-{width}-till-rate.bmp")))?;
            assert!(ElementHandle::find_by_accessible_label(&app, "333.34 GRIN · 5 USDT · 1 GRIN ≈ 0.015 USDT · OrkoSwap · 14:05 UTC").next().is_some(), "{lang} {width}");
            till.set_unit("".into());
            till.set_amount("".into());
            market.set_exchange_enabled(false);
            let arrived = tr("Payment arrived: accept {} GRIN", "Платёж пришёл: принять {} GRIN").replace("{}", "2.500001");
            for (name, view, current, waiting, shown) in [
                ("till-new", 0, "", serde_json::json!([]), tr("Show to the buyer", "Показать покупателю")),
                ("till-order", 1, "o12", serde_json::json!([]), tr("Waiting for the payment", "Ждём платёж")),
                ("till-other", 1, "o12", serde_json::json!([[3, 9_000_000_000u64]]), tr("Waiting for the payment", "Ждём платёж")),
                ("till-arrived", 1, "o12", serde_json::json!([[3, 2_500_001_000u64]]), arrived.as_str()),
                ("till-accepted", 1, "o10", serde_json::json!([]), tr("Next order", "Следующий заказ")),
                ("till-paid", 1, "o8", serde_json::json!([]), tr("Next order", "Следующий заказ")),
                ("till-auto-ask", 0, "", serde_json::json!([]), tr("Accept without pressing", "Принимать без нажатия")),
                ("till-auto-on", 0, "", serde_json::json!([]), tr("Turn off", "Выключить")),
                ("till-sales", 2, "o8", serde_json::json!([]), tr("Save the sales to a file", "Сохранить продажи в файл")),
            ] {
                live::till::sample(&app, &orders, serde_json::json!({"incoming": incoming, "current": current, "waiting": waiting}));
                till.set_can_sound(true);
                till.set_asking(name == "till-auto-ask");
                till.set_auto(name == "till-auto-on");
                till.set_auto_ready(true);
                till.set_amount(if view == 0 { "2.5".into() } else { "".into() });
                till.set_comment(if view == 0 { coffee.into() } else { "".into() });
                till.set_view(view);
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))?;
                assert!(ElementHandle::find_by_accessible_label(&app, shown).next().is_some(), "{lang} {width} {name}: {shown}");
                // a buyer looks at this page: the balance is not on it
                assert_eq!(till.get_arrived(), name == "till-arrived", "{lang} {width} {name}");
                assert_eq!(till.get_other(), name == "till-other", "{lang} {width} {name}");
            }
            app.set_sheet(0);
        }
    }
    Ok(())
}

/// The page of a miner in each of its views, with made-up payouts.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_miner() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    use i_slint_backend_testing::ElementHandle;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.show()?;
    let miner = app.global::<ui::Miner>();
    let settings = app.global::<ui::Settings>();
    for lang in std::env::var("GRINSIGHT_REVIEW_LANGS").as_deref().unwrap_or("ru en de es fr ja ko tr zh").split(' ') {
        set_language(&app, lang);
        fill_sample(&app);
        app.global::<Theme>().set_name(ThemeName::Instrument);
        app.global::<Theme>().set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        settings.set_first_steps_hidden(true);
        app.set_address_full(crate::SAMPLE_ADDRESS.into());
        app.set_addr_good(true);
        live::wire_commands(&app);
        let found = || app.global::<ui::Commands>().invoke_search("asic".into()).iter().any(|hit| hit.id == "miner");
        let seen = |label: &str| ElementHandle::find_by_accessible_label(&app, label).next().is_some();
        // the other languages are looked at; their labels are not in the table of this test
        let told = matches!(lang, "ru" | "en");
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            app.set_page(1);
            for (name, view, on, ready, sums) in [
                ("off", 0, false, false, &[][..]),
                ("on", 0, true, true, &[(51_230_000_000u64, 4_150_128u64), (50_000_000_000, 4_149_300), (50_400_000_000, 4_120_000)][..]),
                ("wait", 0, true, false, &[][..]),
                ("pools", 1, false, false, &[][..]),
                ("programs", 2, false, false, &[][..]),
                ("income", 3, false, false, &[][..]),
                ("testnet", 3, false, false, &[][..]),
            ] {
                // nothing of it is shown before the owner asks for it
                settings.set_miner_enabled(false);
                app.set_sheet(30);
                draw(&window, &dir.join("miner-gate.bmp"))?;
                assert!(!found() && !seen(tr("Pools", "Пулы")), "{lang} {name}");
                app.set_sheet(0);
                settings.set_miner_enabled(true);
                assert!(found(), "{lang}");
                miner.set_on(on);
                miner.set_ready(ready);
                miner.set_least("50.00".into());
                live::miner::sample(&app, sums);
                app.set_testnet(name == "testnet");
                miner.set_speed("36".into());
                miner.set_watts("2800".into());
                miner.set_kwh("0.1".into());
                miner.set_price("0.015".into());
                if view == 0 && on {
                    for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                    app.set_addr_good(false);
                    draw(&window, &dir.join(format!("{lang}-aurora-{width}-home-{name}-away.bmp")))?;
                    app.set_addr_good(true);
                    draw(&window, &dir.join(format!("{lang}-aurora-{width}-home-{name}.bmp")))?;
                    let word = if ready { tr("Payouts are accepted by themselves", "Выплаты принимаются сами") }
                        else { tr("Payouts will be accepted after the chain check", "Выплаты начнут приниматься после проверки цепи") };
                    assert!(!told || seen(word), "{lang} {width} {name}: the main screen says it");
                }
                app.set_sheet(30);
                miner.set_view(view);
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-miner-{name}.bmp")))?;
                assert!(!told || seen(tr("Pools", "Пулы")), "{lang} {width} {name}");
                assert!(!told || seen(tr("Turn off", "Выключить")) == on, "{lang} {width} {name}");
                app.set_sheet(0);
            }
            miner.set_on(false);
        }
    }
    Ok(())
}

/// A text pasted into the command line is named in one row, and
/// picking the row opens the window that reads it. Pictures for review and
/// the checks of what opens, with synthetic data and no host.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_pasted_line() -> Result<(), Box<dyn std::error::Error>> {
    let tr = language::shown;
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.show()?;
    live::wire_commands(&app);
    let theme = app.global::<Theme>();
    let commands = app.global::<ui::Commands>();
    let pasted = app.global::<ui::Pasted>();
    let slatepack = "BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY GWmtgsneoXf7N4D uVWuyZSamPhfF1u AHRaYWvhF7jQvKx wNJAc7qmVm9JVcm NJLEw4k5BU7jY6S eb. ENDSLATEPACK.";
    for lang in ["ru", "en", "tr", "es"] {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        theme.set_tint(ui::Tint::Aurora);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name(tr("Main", "Основной").into());
        app.set_network("Testnet".into());
        app.set_address_full(crate::SAMPLE_ADDRESS.into());
        app.set_tor_address(true);
        for (width, height) in [(360, 800), (1440, 900)] {
            app.global::<Device>().set_phone(width == 360);
            window.set_size(PhysicalSize::new(width, height));
            let settle = || for _ in 0..3 { slint::platform::update_timers_and_animations(); };
            let shot = |name: &str| {
                settle();
                draw(&window, &dir.join(format!("{lang}-aurora-{width}-{name}.bmp")))
            };
            app.set_page(1);
            app.set_sheet(0);
            for (name, text, id) in [
                ("paste-address", crate::SAMPLE_ADDRESS, "paste"),
                ("paste-card", "grinsight:contact?v=2&d=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "paste"),
                ("paste-payment", slatepack, "paste"),
                ("paste-invite", "glaux3:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "paste"),
                ("paste-ask", "grinsight:ask?v=1&id=0123456789abcdef&a=1500000000", "paste-note"),
            ] {
                commands.set_text(text.into());
                commands.set_open(true);
                commands.set_selected(0);
                let hits: Vec<_> = commands.invoke_search(text.into()).iter().collect();
                assert_eq!(hits.iter().map(|hit| hit.id.to_string()).collect::<Vec<_>>(), [id], "{lang} {width} {name}");
                shot(name)?;
            }
            // a text that only means something in a conversation opens nothing and stays in the line
            commands.invoke_pick("paste-note".into());
            settle();
            assert_eq!(app.get_sheet(), 0);
            assert!(!commands.get_text().is_empty());
            // A code from a picture. What the wallet knows is in the line, not opened;
            // words that would be a command, and what is no code, are only told
            #[cfg(not(any(target_os = "android", target_os = "macos")))]
            {
                let folder = tempfile::tempdir()?;
                crate::export::use_folder(folder.path().to_path_buf());
                let card = format!("grinsight:contact?v=2&d={}", "A1b2C3d4".repeat(40));
                for (name, held, taken) in [("qr-address", Some(crate::SAMPLE_ADDRESS), true), ("qr-card", Some(card.as_str()), true),
                    ("qr-words", Some("pay Anna 5"), false), ("qr-none", None, false)] {
                    let png = match held {
                        Some(text) => crate::qr::grid(text).and_then(|g| g.png(6)).ok_or("code")?,
                        None => b"no picture".to_vec(),
                    };
                    std::fs::write(folder.path().join("qr.png"), png)?;
                    commands.set_text("".into());
                    commands.set_open(false);
                    settle();
                    let guide = || i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, tr("What the line can do", "Что умеет строка")).next()
                        .map(|button| button.absolute_position().x + button.size().width).ok_or("the line's button");
                    let before = guide()?;
                    commands.invoke_picture();
                    assert!(!commands.get_picture_busy());
                    assert_eq!(commands.get_text().as_str(), if taken { held.unwrap_or_default() } else { "" }, "{lang} {width} {name}");
                    assert_eq!((commands.get_picture_note().is_empty(), app.get_sheet(), commands.get_open()), (taken, 0, true), "{lang} {width} {name}");
                    shot(name)?;
                    let right = guide()?;
                    assert!(right <= width as f32 && (right - before).abs() < 1., "{lang} {width} {name}: the text pushed the buttons from {before} to {right}");
                }
            }
            // an address: "Send" opens with it, the line is emptied, and the hand-over is used once
            commands.set_text(crate::SAMPLE_ADDRESS.into());
            commands.invoke_pick("paste".into());
            assert_eq!((app.get_sheet(), commands.get_text().is_empty()), (1, true), "{lang} {width}");
            assert_eq!(pasted.get_address().as_str(), crate::SAMPLE_ADDRESS);
            shot("paste-send")?;
            assert!(pasted.get_address().is_empty(), "{lang} {width}: the send window took the address");
            app.set_sheet(0);
            settle();
            // the reply to a request: "Receive" opens on the text, and nothing is read yet
            commands.set_text("GRINSIGHT-REQUEST-S1-1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into());
            commands.invoke_pick("paste".into());
            assert_eq!(app.get_sheet(), 4, "{lang} {width}");
            shot("paste-reply")?;
            assert!(pasted.get_payment().is_empty(), "{lang} {width}: the receive window took the text");
            app.set_sheet(0);
            settle();
            // opened the usual way afterwards, both windows start empty
            app.set_sheet(1);
            shot("send-after")?;
            app.set_send_ways_open(true);
            shot("send-ways")?;
            app.set_sheet(0);
            commands.set_open(false);
            commands.set_text("".into());
            settle();
        }
    }
    Ok(())
}

/// Opt-in review of the actual wallet layout with synthetic data and no host.
#[cfg(all(test, feature = "layout-audit"))]
#[test]
#[ignore = "run in its own process with GRINSIGHT_REVIEW_DIR"]
fn review_responsive_wallet() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.global::<ui::Qr>().on_picture(|text| crate::live::qr_picture(&text));
    app.show()?;
    let theme = app.global::<Theme>();
    let market = app.global::<ui::Marketplace>();
    let people = app.global::<ui::People>();
    // the longest of these tests: the languages can be drawn by several processes at once
    let only = std::env::var("GRINSIGHT_REVIEW_LANGS").ok();
    let langs: Vec<_> = ["ru", "en", "de", "fr", "zh", "ja", "ko", "tr", "es"].into_iter()
        .filter(|lang| only.as_ref().is_none_or(|only| only.split(',').any(|one| one == *lang))).collect();
    assert!(!langs.is_empty(), "no such language");
    for lang in langs {
        set_language(&app, lang);
        fill_sample(&app);
        theme.set_name(ThemeName::Instrument);
        app.set_page(1);
        app.set_sheet(0);
        app.global::<ui::Welcome>().set_open(false);
        app.global::<ui::Settings>().set_first_steps_hidden(true);
        app.set_wallet_name(tr("Main", "Основной").into());
        app.set_network("Testnet".into());
        app.set_address_full(crate::SAMPLE_ADDRESS.into());
        app.set_tor_address(true);
        app.set_nostr_on(true);
        let glaux = app.global::<ui::Glaux>();
        glaux.set_available(true);
        glaux.set_enabled(true);
        glaux.set_known(true);
        glaux.set_route("i2p".into());
        glaux.set_i2p_state("ready".into());
        glaux.set_i2p("test-contact.b32.i2p".into());
        app.global::<ui::Lamps>().set_nostr(tr("Connected", "Подключено").into());
        app.global::<ui::Lamps>().set_tor(tr("Connected", "Подключено").into());
        let routes = app.global::<ui::ContactRoutes>();
        let mut contacts: Vec<_> = app.get_contacts().iter().collect();
        if let Some(first) = contacts.first_mut() {
            first.checked = true;
            first.time = "16:42".into();
            first.unread = 2;
        }
        app.set_contacts(model(contacts));
        app.set_addr_good(true);
        app.global::<ui::Lamps>().set_tor_tone(1);
        app.global::<ui::Lamps>().set_nostr_tone(1);
        app.global::<ui::Lamps>().set_nostr_route("direct".into());
        routes.set_count(3);
        crate::people_filter::wire(&app);
        app.global::<ui::Groups>().set_list(model(vec![ui::GroupRow {
            name: tr("Hike", "Поход").into(), members: "3".into(), ..Default::default()
        }]));
        let mut endpoints = vec![
            ui::ContactEndpoint { key: "anna".into(), preview: tr("See you!", "До встречи!").into(),
                route: "direct".into(), short_address: "tgrin1…x9".into(), verified: true, address_verified: true, peer: 3, nostr: true, available: true, pay_ready: true, tor_ready: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
            ui::ContactEndpoint { key: "paul".into(), preview: tr("Thank you!", "Спасибо!").into(), peer: -1, verified: true, nostr: true, available: true, pay_ready: true, ..Default::default() },
            ui::ContactEndpoint { key: "coffee".into(), peer: -1, glaux: true, available: false, i2p: true, ..Default::default() },
            ui::ContactEndpoint { key: "anna-mail".into(), peer: 0, glaux: true, available: true, i2p: true, pay_ready: true, tor_ready: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
        ];
        crate::people_filter::coverage(&mut endpoints);
        routes.set_rows(model(endpoints));
        app.set_verified_good(true);
        app.set_verified_chip(tr("Synced", "Синхронизирован").into());
        app.set_waiting(model(vec![ui::Waiting {
            who: tr("Anna", "Аня").into(), what: "5 GRIN".into(),
            action: tr("Review", "Проверить").into(), second: "".into(), ..Default::default() }]));
        market.set_board_available(true);
        market.set_exchange_available(true);
        market.set_board_enabled(true);
        market.set_exchange_enabled(true);
        market.set_board_phase("ready".into());
        market.set_exchange_phase("ready".into());
        market.set_board_route("tor".into());
        market.set_exchange_route("tor".into());
        app.set_all_ops(model([("Boris", "Борис", "+12.00"), ("Anna", "Аня", "−1.50"), ("Vera", "Вера", "+0.75")].into_iter().map(|(en,ru,amount)| ui::OpLine {
            who: tr(en,ru).into(), sub: tr("In a block","В блоке").into(),
            amount: amount.into(), incoming: amount.starts_with('+'), day: tr("Today","Сегодня").into(),
            ..Default::default()
        }).collect()));
        for (scheme,tint) in [("aurora",ui::Tint::Aurora), ("forest",ui::Tint::Forest), ("day",ui::Tint::Day), ("honey",ui::Tint::Honey)] {
            theme.set_tint(tint);
            for (width,height) in [(360,800),(600,850),(760,850),(1000,850),(1440,900)] {
                app.global::<Device>().set_phone(width == 360);
                window.set_size(PhysicalSize::new(width,height));
                let shot = |page: &str| {
                    for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                    draw(&window,&dir.join(format!("{lang}-{scheme}-{width}-{page}.bmp")))
                };
                let close_sheet = || {
                    app.set_sheet(0);
                    for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                    assert_eq!(app.get_sheet(), 0, "{lang} {scheme} {width} sheet back stack");
                };
                assert_eq!(app.get_sheet(), 0);
                shot("wallet")?;
                if width >= 760 {
                    let lock = i_slint_backend_testing::ElementHandle::find_by_element_id(
                        &app, "WalletActions::lock-action"
                    ).next().ok_or("wallet lock missing")?;
                    let right = lock.absolute_position().x + lock.size().width;
                    assert!(right <= width as f32, "{lang}/{scheme}/{width}: lock ends at {right}");
                }
                {
                    let activate = |id: &str| -> Result<(), String> {
                        i_slint_backend_testing::ElementHandle::find_by_element_id(&app, id)
                            .next().ok_or_else(|| format!("{lang} {width}: {id}"))?
                            .invoke_accessible_default_action();
                        Ok(())
                    };
                    if width < 760 { activate("PhoneBalance::my-details")?; } else if !crate::package01_tests::turn_card(&app) { return Err(format!("{lang} {width}: the card").into()); }
                    shot("details")?;
                    if width < 760 { activate("PhoneBalance::my-details")?; } else if !crate::package01_tests::turn_card(&app) { return Err(format!("{lang} {width}: the card").into()); }
                    slint::platform::update_timers_and_animations();
                    people.set_tab(0);
                    people.set_open(true);
                    shot("chats")?;
                    activate("BookHead::book-more")?;
                    shot("rare")?;
                    activate("PeoplePage::close-popover-button")?;
                    // the contact that has an address alone opens the page of the person
                    let mut rows: Vec<_> = routes.get_rows().iter().collect();
                    let before = rows.clone();
                    for row in &mut rows { row.nostr = false; row.glaux = false; }
                    routes.set_rows(model(rows));
                    slint::platform::update_timers_and_animations();
                    activate("BookList::contact-entry")?;
                    routes.set_rows(model(before));
                    shot("contact")?;
                    let mut right = 0.;
                    for id in ["PeoplePage::write-contact","PeoplePage::payment-methods","PeoplePage::request-contact"] {
                        let mut actions = i_slint_backend_testing::ElementHandle::find_by_element_id(&app,id);
                        let action = actions.next().ok_or_else(|| format!("{lang} {width}: missing {id}"))?;
                        let left = action.absolute_position().x;
                        assert!(actions.next().is_none() && left >= right, "{lang} {width} {id} duplicate or overlaps");
                        right = left + action.size().width;
                        assert!(right <= width as f32 + 1., "{lang} {width} {id} clipped at {right}");
                    }
                    activate("PeoplePage::channel-choice")?;
                    shot("channel")?;
                    activate("PeoplePage::close-popover-button")?;
                    activate("PeoplePage::contact-more")?;
                    shot("more")?;
                    activate("PeoplePage::close-popover-button")?;
                    activate("PeoplePage::payment-methods")?;
                    assert_eq!(app.get_sheet(), 115);
                    shot("methods")?;
                    close_sheet();
                    people.set_open(false);
                }
                {
                    app.set_contact_v2_available(true);
                    app.set_sheet(23);
                    app.set_contact_v2_tool(1);
                    app.set_contact_v2_relays(model(vec!["wss://relay.test".into()]));
                    app.set_contact_v2_name("Alice".into());
                    app.set_contact_v2_card_state("ready".into());
                    app.set_contact_v2_card_mode("card".into());
                    // Synthetic fixture for layout only. No live invitation or wallet.
                    app.set_contact_v2_issued(format!("grinsight:contact?v=2&d={}&i={}", "A".repeat(555), "B".repeat(22)).into());
                    app.set_contact_v2_invite(true);
                    app.set_contact_v2_count(1);
                    app.set_contact_v2_i2p(true);
                    app.set_contact_v2_grin("Included".into());
                    shot("card")?;
                    app.set_contact_v2_issued("".into());
                    app.set_contact_v2_invite(false);
                    app.set_contact_v2_card_state("".into());
                    app.set_contact_v2_tool(0);
                    close_sheet();
                }
            }
        }
    }
    Ok(())
}

/// The network center on a phone and on a computer, in the states it has to tell.
#[test]
#[ignore = "pictures for a look"]
fn review_center() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{Center, CenterPage as At, ConnectionCheck, Glaux, Lamps, Marketplace};
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    crate::event_log::wire(&app);
    app.show()?;
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.set_live(true);
    set_language(&app, "ru");
    fill_sample(&app);
    app.set_page(1);
    app.set_network("Testnet".into());
    let (center, check, lamps, mail, market) = (app.global::<Center>(), app.global::<ConnectionCheck>(), app.global::<Lamps>(), app.global::<Glaux>(), app.global::<Marketplace>());
    check.set_available(true);
    check.set_uses_tor(true);
    check.set_route_profile(2);
    app.set_tor_on(true);
    app.set_nostr_on(true);
    lamps.set_nostr_configured("direct".into());
    market.set_board_available(true);
    market.set_board_enabled(true);
    market.set_board_phase("ready".into());
    market.set_board_route("direct".into());
    market.set_feed_state("ready".into());
    market.set_exchange_available(true);
    check.set_managed(true);
    let transport = app.global::<crate::ui::BearTransport>();
    transport.set_helper(true);
    transport.on_bridge_list(|mode, _| crate::model(if mode == 1 { (1..=4).map(|n| format!("obfs4 192.0.2.{n}:443").into()).collect() } else { Vec::new() }));
    transport.set_relays(crate::model([("wss://relay.damus.io", 1, 1, true, 1, 84), ("wss://nos.lol", 2, 2, true, 1, 126), ("wss://relay.primal.net", 3, 0, true, -1, 0), ("wss://relay.snort.social", 0, 3, false, 0, 0)]
        .into_iter().map(|(url, pay, chat, enabled, state, ms)| crate::ui::BearRelay { url: url.into(), pay, chat, enabled, state, ms }).collect()));
    let part = |phase: &str| sync::Part { configured: true, phase: phase.into(), ..Default::default() };
    let good = sync::Facts { answered: true, status_answered: true, chain: part("ready"), transport: part("ready"), onion: part("listening"),
        wallet_height: Some(4_196_870), selected_height: Some(4_196_870),
        peer_discovery: Some(sync::PeerDiscovery { connected: 8, known: 60, pending: 0, resolving: false, tor: false, last_failure: None, clock_wrong: false, addresses: Vec::new() }),
        ..Default::default() };
    let rows: Vec<serde_json::Value> = (1..=8u64).map(|i| serde_json::json!({"address": format!("#{i}"), "delay": 90 + i * 18, "height": 4_196_870 - u64::from(i == 8) * 31 + u64::from(i < 3),
        "down": i * 21_000, "up": 3_000, "age": i * 700, "role": if i > 6 { "bulk" } else { "sync" }, "state": if i == 8 { "rate" } else { "active" }, "window": 60, "received": i * 900_000, "sent": 90_000})).collect();
    let spans: Vec<i64> = (0..120i64).map(|i| 12 + (i * 7919) % 97 + if i % 17 == 0 { 120 } else { 0 }).collect();
    let watch = serde_json::json!({"switches": {"since": 1_798_800_000u64, "total": 2, "deepest": 6, "last": [
        {"number": 2, "seen": 1_798_804_000u64, "shared": 4_196_840u64, "removed": 6, "added": 7}, {"number": 1, "seen": 1_798_801_000u64, "shared": 4_196_790u64, "removed": 1, "added": 2}]},
        "pace": {"from": 4_196_750u64, "to": 4_196_870u64, "time": 1_798_804_300u64, "spans": spans, "difficulty": 1_234_567u64}});
    for (look, phone, width, height, scale) in [("phone", true, 390u16, 844u16, 2.0f32), ("small", true, 320, 568, 2.0), ("wide", false, 1280, 844, 1.5), ("middle", false, 760, 640, 1.5)] {
        app.global::<Device>().set_phone(phone);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        window.set_size(PhysicalSize::new((f32::from(width) * scale) as u32, (f32::from(height) * scale) as u32));
        let shot = |name: &str| -> Result<(), String> {
            for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
            draw(&window, &dir.join(format!("{look}-{name}.bmp")))
        };
        let tell = |facts: &sync::Facts, tor: i32, post: i32| {
            lamps.set_chain_running(true);
            lamps.set_tor_known(true);
            lamps.set_tor_tone(tor);
            lamps.set_tor(if tor == 1 { "Готов" } else { "Нет связи" }.into());
            lamps.set_nostr_tone(post);
            mail.set_available(true);
            mail.set_known(true);
            mail.set_enabled(true);
            mail.set_route("i2p".into());
            mail.set_i2p("a.b32.i2p".into());
            mail.set_i2p_state(if post == 1 { "ready" } else { "error" }.into());
            app.set_addr_tone(tor);
            app.set_verified_calm(facts.wallet_height == facts.selected_height);
            lamps.set_chain_verified(facts.wallet_height == facts.selected_height);
            crate::event_log::observe_network(&app, facts);
            crate::center::observe(&app, facts);
            crate::center::settle(&app);
        };
        tell(&good, 1, 1);
        crate::center::watch(&app, &watch);
        crate::center::nodes(&app, &rows);
        crate::center::countries(&app, &serde_json::json!({"dated": "2026-12-02", "nodes": {"DE": 3, "CA": 1, "FI": 1, "JP": 1, "BR": 1}, "onion": 1, "local": 0, "unknown": 0}));
        app.set_peer_rows(crate::model(fly_ui_rules::peers::sorted(&rows, 0).into_iter().map(|p| crate::ui::PeerRow {
            address: p.address.into(), down_level: crate::live::peers::level(&p.down), up_level: crate::live::peers::level(&p.up), down: p.down.into(), up: p.up.into(), delay: p.delay.map(|ms| format!("{ms} мс")).unwrap_or_default().into(), role: p.role.into(), state: p.state.into(),
            can_replace: true, total_down: "738.3".into(), total_up: "23.4".into(), height_label: "4196870".into(), ..Default::default()
        }).collect()));
        check.set_center_open(true);
        for (page, name) in [(At::Overview, "01-connection"), (At::Grin, "02-network"), (At::Chain, "04-chain"), (At::Forks, "05-forks"), (At::Tor, "09-tor"), (At::Nostr, "10-nostr"),
            (At::Checks, "12-checks"), (At::Points, "13-points"), (At::Quality, "14-quality"), (At::Report, "15-report"), (At::Geography, "16-geography")] {
            center.invoke_go(page);
            shot(name)?;
        }
        // a way with bridges, and the relays as they are after a check
        center.invoke_go(At::Tor);
        transport.set_mode(1);
        shot("17-obfs4")?;
        transport.set_mode(0);
        center.invoke_go(At::Nostr);
        if let Some(eye) = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, "Показать адреса").next() { eye.invoke_accessible_default_action(); }
        shot("18-relays")?;
        center.invoke_reset();
        tell(&sync::Facts { wallet_height: Some(4_196_852), ..good.clone() }, 1, 1);
        shot("21-behind")?;
        tell(&sync::Facts { onion: part("failed"), ..good.clone() }, 2, 1);
        shot("22-no-tor")?;
        tell(&good, 1, 2);
        shot("23-no-contacts")?;
        center.set_returned(true);
        tell(&good, 1, 1);
        shot("24-returned")?;
        center.set_returned(false);
        tell(&sync::Facts { peer_discovery: good.peer_discovery.clone().map(|p| sync::PeerDiscovery { connected: 0, last_failure: Some(sync::PeerFailure::Timeout), ..p }), ..good.clone() }, 1, 1);
        shot("25-no-nodes")?;
        tell(&good, 1, 1);
        for (tint, name) in [(ui::Tint::Forest, "31-forest"), (ui::Tint::Day, "32-day"), (ui::Tint::Honey, "33-honey")] {
            app.global::<Theme>().set_tint(tint);
            shot(name)?;
        }
        app.global::<Theme>().set_tint(ui::Tint::Aurora);
        check.set_center_open(false);
        shot("40-wallet")?;
    }
    Ok(())
}

/// The start page as a person without a wallet sees it.
#[test]
#[ignore = "pictures for a look"]
fn review_start() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    app.show()?;
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.set_page(0);
    app.set_live(true);
    app.set_start_point("Default: the release starting point.".into());
    app.set_own_nodes("None".into());
    app.set_has_profile(false);
    app.set_app_version("GrinSight 0.6.8".into());
    app.global::<ui::Lamps>().set_tor_way("Tor без мостов".into());
    let setup = app.global::<ui::Onboarding>();
    for (phone, lang, tint, look) in [(false, "ru", ui::Tint::Aurora, "aurora"), (false, "en", ui::Tint::Day, "day"), (true, "ru", ui::Tint::Aurora, "phone"), (true, "de", ui::Tint::Forest, "phone-forest")] {
        set_language(&app, lang);
        app.global::<Device>().set_phone(phone);
        app.global::<Theme>().set_tint(tint);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1560, 1290) });
        for (name, open, plain, testnet) in [("1-start", false, false, false), ("2-more", true, false, false), ("3-no-tor-testnet", true, true, true)] {
            app.set_options_open(open);
            app.set_testnet(testnet);
            setup.invoke_without_tor(plain, false, 1);
            for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
            draw(&window, &dir.join(format!("{look}-{name}.bmp")))?;
        }
    }
    for (phone, lang, name) in [(false, "ru", "restore"), (true, "ru", "phone-restore")] {
        set_language(&app, lang);
        app.global::<Device>().set_phone(phone);
        app.global::<Theme>().set_tint(ui::Tint::Aurora);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 2700) } else { PhysicalSize::new(1560, 1800) });
        app.set_page(3);
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{name}.bmp")))?;
    }
    // the address before the words are written down
    set_language(&app, "ru");
    app.set_testnet(false);
    fill_sample(&app);
    app.set_page(1);
    app.global::<ui::Settings>().set_side_open(true);
    app.global::<ui::Settings>().set_rail_open(true);
    app.global::<ui::WordsFirst>().set_due(true);
    app.global::<Theme>().set_tint(ui::Tint::Aurora);
    app.global::<Device>().set_phone(false);
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.5 });
    window.set_size(PhysicalSize::new(1920, 1290));
    draw(&window, &dir.join("address-before-words.bmp"))?;
    if !crate::package01_tests::turn_card(&app) { return Err("details".into()); }
    for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
    draw(&window, &dir.join("address-before-words.bmp"))?;
    // the wallet finds its way to Tor by itself; the choice stands behind "By hand"
    let check = app.global::<ui::ConnectionCheck>();
    check.set_managed(true);
    check.set_available(true);
    check.set_uses_tor(true);
    app.global::<ui::WordsFirst>().set_due(false);
    app.set_tor_program(true);
    for (name, by_hand) in [("tor-by-itself", false), ("tor-by-hand", true)] {
        check.set_by_hand(by_hand);
        app.set_sheet(12);
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{name}.bmp")))?;
    }
    app.set_sheet(0);
    // Tor is lost: what the network center says, before the wallet's own search and in it
    let lamps = app.global::<ui::Lamps>();
    let before = (app.global::<ui::Settings>().get_rail_open(), app.get_tor_on(), app.get_nostr_on(), lamps.get_tor_tone(), lamps.get_nostr_tone());
    app.global::<ui::Settings>().set_rail_open(true);
    app.set_tor_on(true);
    app.set_nostr_on(true);
    lamps.set_tor_tone(2);
    lamps.set_tor(tr("unavailable", "недоступен").into());
    lamps.set_tor_hint(tr("Tor cannot connect. Press “Check the connection”: the wallet will try the other ways to reach Tor.",
        "Tor не может подключиться. Нажмите «Проверить подключение»: кошелёк попробует другие пути к Tor.").into());
    lamps.set_nostr_tone(2);
    lamps.set_nostr(tr("not working", "не работает").into());
    lamps.set_nostr_hint(tr("Messages wait for Tor. They start again as soon as Tor connects.", "Сообщения ждут Tor. Они заработают сами, как только он подключится.").into());
    window.set_size(PhysicalSize::new(1230, 1290));
    check.set_center_open(true);
    for (name, searching) in [("center-tor-lost", false), ("center-tor-search", true)] {
        check.set_searching(searching);
        check.set_busy(searching);
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{name}.bmp")))?;
    }
    check.set_searching(false);
    check.set_busy(false);
    check.set_center_open(false);
    app.global::<ui::Settings>().set_rail_open(before.0);
    app.set_tor_on(before.1);
    app.set_nostr_on(before.2);
    lamps.set_tor_tone(before.3);
    lamps.set_nostr_tone(before.4);
    window.set_size(PhysicalSize::new(1920, 1290));
    // a new wallet asks about the words
    let asked = app.global::<ui::WordsFirst>();
    asked.set_due(true);
    asked.set_question(true);
    for (phone, look) in [(false, "words-question"), (true, "phone-words-question")] {
        app.global::<Device>().set_phone(phone);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1920, 1290) });
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{look}.bmp")))?;
    }
    asked.set_question(false);
    asked.set_due(false);
    // adding a person, and what waits for the owner, on a computer and on a phone
    crate::package01_tests::turn_card(&app);
    app.global::<ui::Settings>().set_rail_open(false);
    app.global::<ui::Settings>().set_side_open(false);
    app.set_identity_made(true);
    app.global::<ui::People>().set_found(model(vec![
        ui::PersonFound { id: "1".into(), name: "Nevermind".into(), words: "#1a2b3c4d · grin grin".into(), state: "".into(), note: tr("Several people go by this name. Ask yours for a link: it leads only to them.", "Под этим именем несколько человек. Попросите у своего ссылку: она ведёт только к нему.").into() },
        ui::PersonFound { id: "2".into(), name: "Вера".into(), words: "Меняю книги на грины".into(), state: "asked".into(), note: "".into() },
    ]));
    crate::people_filter::wire(&app);
    app.global::<ui::Marketplace>().set_board_enabled(true);
    app.global::<ui::Marketplace>().set_board_available(true);
    let decision = |second: &str| model(vec![
        ui::Waiting { who: "Борис".into(), what: tr("sent you {} GRIN", "переводит вам {} GRIN").replace("{}", "1 000").into(), action: tr("Accept", "Принять").into(), second: second.into(), ..Default::default() },
        ui::Waiting { who: "Аня".into(), what: tr("found you by name and wants to add you", "хочет добавить вас в контакты").into(), action: tr("Look", "Посмотреть").into(), second: "".into(), person: true, ..Default::default() },
    ]);
    // the cells on the left and the part on the right, each by itself
    app.global::<Device>().set_phone(false);
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.5 });
    window.set_size(PhysicalSize::new(1920, 1290));
    if i_slint_backend_testing::ElementHandle::find_by_element_id(&app, "Dashboard::flow-requisites").next().is_some() { crate::package01_tests::turn_card(&app); }
    for (rail, side, name) in [(false, false, "sides-folded"), (true, false, "sides-cells"), (false, true, "sides-people"), (true, true, "sides-both")] {
        app.global::<ui::Settings>().set_rail_open(rail);
        app.global::<ui::People>().set_open(side);
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{name}.bmp")))?;
    }
    // somebody else took the owner's name
    let meet = app.global::<ui::Meet>();
    app.global::<ui::Marketplace>().set_board_enabled(true);
    meet.set_findable("on".into());
    meet.set_found_as("DanilaBear".into());
    for (own, name) in [("", "meet-found"), ("#1a2b3c4d", "meet-namesake")] {
        meet.set_own_mark(own.into());
        meet.set_view(0);
        meet.set_open(true);
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{name}.bmp")))?;
        meet.set_open(false);
    }
    app.global::<ui::Settings>().set_rail_open(false);
    app.global::<ui::People>().set_open(false);
    app.global::<Theme>().set_tint(ui::Tint::Day);
    check.set_center_open(true);
    for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
    draw(&window, &dir.join("center-day.bmp"))?;
    check.set_center_open(false);
    app.global::<Theme>().set_tint(ui::Tint::Aurora);
    for (phone, look) in [(false, "simple"), (true, "phone-simple")] {
        app.global::<Device>().set_phone(phone);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1920, 1290) });
        let settle = || for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); };
        app.set_waiting(model(Vec::new()));
        // as the wallet opens for the first time: without the right part, 890 by 960
        if !phone { window.set_size(PhysicalSize::new(1335, 1440)); }
        settle();
        draw(&window, &dir.join(format!("{look}-home.bmp")))?;
        app.set_waiting(decision(tr("Decline", "Отклонить")));
        app.global::<ui::Decisions>().set_money(1);
        app.global::<ui::Decisions>().set_people(1);
        settle();
        draw(&window, &dir.join(format!("{look}-home-asks.bmp")))?;
        for (name, tint) in [("forest", ui::Tint::Forest), ("honey", ui::Tint::Honey), ("day", ui::Tint::Day)] {
            app.global::<Theme>().set_tint(tint);
            draw(&window, &dir.join(format!("{look}-home-{name}.bmp")))?;
        }
        app.global::<Theme>().set_tint(ui::Tint::Aurora);
        if !phone { window.set_size(PhysicalSize::new(1920, 1290)); }
        app.global::<ui::People>().set_open(true);
        settle();
        draw(&window, &dir.join(format!("{look}-people.bmp")))?;
        app.set_waiting(model(Vec::new()));
        app.global::<ui::Meet>().invoke_show();
        settle();
        draw(&window, &dir.join(format!("{look}-add.bmp")))?;
        app.global::<ui::Meet>().set_open(false);
        app.global::<ui::People>().set_open(false);
        let more = if phone { "PhoneNav::nav-more" } else { "FlowRail::rail-more" };
        i_slint_backend_testing::ElementHandle::find_by_element_id(&app, more).next().ok_or("more")?.invoke_accessible_default_action();
        settle();
        draw(&window, &dir.join(format!("{look}-more.bmp")))?;
        if !phone { crate::package01_tests::button(&app, tr("Close", "Закрыть"))?.invoke_accessible_default_action(); settle(); }
        // Tor in its mark and the small window of it; then the contact card
        app.set_phone_tab(0);
        if !phone { window.set_size(PhysicalSize::new(1335, 1440)); }
        lamps.set_tor_tone(1);
        lamps.set_tor(tr("working", "работает").into());
        lamps.set_tor_hint("".into());
        settle();
        lamps.set_tor_open(false);
        i_slint_backend_testing::ElementHandle::find_by_element_type_name(&app, "TorMark").next().ok_or("mark of Tor")?.invoke_accessible_default_action();
        settle();
        draw(&window, &dir.join(format!("{look}-tor.bmp")))?;
        lamps.set_tor_open(false);
        if !phone {
            window.set_size(PhysicalSize::new(1920, 1290));
            settle();
            crate::package01_tests::turn_card(&app);
            settle();
            draw(&window, &dir.join(format!("{look}-card.bmp")))?;
            crate::package01_tests::turn_card(&app);
        }
    }
    // the conversation with a payment in it, and the window of the bell
    for (phone, look) in [(false, "simple"), (true, "phone-simple")] {
        app.global::<Device>().set_phone(phone);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1920, 1290) });
        let settle = || for _ in 0..8 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); };
        let say = |mine: bool, text: &str, when: &str, mark: i32| ui::ChatLine { mine, text: text.into(), when: when.into(), mark, ..Default::default() };
        let paid = |mine: bool, text: &str, state: &str| ui::ChatLine { mine, kind: 1, text: text.into(), state: state.into(), when: "14:21".into(), ..Default::default() };
        app.set_chat_lines(model(vec![
            ui::ChatLine { kind: 2, text: tr("Today", "Сегодня").into(), ..Default::default() },
            say(false, "Привет! Скинешь за обед?", "14:18", 0),
            say(true, "Да, сейчас", "14:19", 3),
            paid(true, "Вы отправили 12.5 GRIN", "Отправлено"),
            say(false, "Пришло, спасибо 🙂", "14:25", 0),
            paid(false, "Вам переводят 3 GRIN", "Подтверждается: 4 из 10"),
            say(true, "Вижу, жду подтверждений", "14:40", 2),
            say(true, "Завтра в то же время?", "14:41", 1),
        ]));
        app.set_chat_name("Борис".into());
        app.set_chat_key("boris".into());
        app.set_waiting(model(vec![ui::Waiting { who: "Борис".into(), what: tr("sent you {} GRIN", "переводит вам {} GRIN").replace("{}", "5").into(),
            action: tr("Accept", "Принять").into(), second: tr("Decline", "Отклонить").into(), peer: "boris".into(), ..Default::default() }]));
        app.set_chat_can_write(true);
        if phone {
            app.set_page(4);
            settle();
            draw(&window, &dir.join(format!("{look}-chat.bmp")))?;
        } else {
            // on a computer the conversation stands beside the money, at any width of the window
            let routes = app.global::<ui::ContactRoutes>();
            routes.set_rows(model(app.get_contacts().iter().enumerate().map(|(i, _)| ui::ContactEndpoint {
                key: if i == 0 { "boris".into() } else { format!("{i}").into() }, nostr: true, available: true, level: 2, peer: -1, ..Default::default()
            }).collect()));
            app.set_chat_index(0);
            app.global::<ui::People>().set_open(true);
            for width in [1920u32, 1530, 1170] {
                window.set_size(PhysicalSize::new(width, 1290));
                settle();
                draw(&window, &dir.join(format!("{look}-chat-{width}.bmp")))?;
            }
            // the card of the person behind the name of the conversation
            if let Some(name) = i_slint_backend_testing::ElementHandle::find_by_element_id(&app, "PeoplePage::chat-person").next() {
                name.invoke_accessible_default_action();
                settle();
                draw(&window, &dir.join(format!("{look}-person.bmp")))?;
                app.global::<ui::People>().set_tab(0);
            }
            window.set_size(PhysicalSize::new(1920, 1290));
            app.global::<ui::People>().set_open(false);
            app.set_chat_index(-1);
            app.set_chat_key("".into());
        }
        app.set_page(1);
        let line = |sign: i32, who: &str, text: &str, when: &str| ui::NoticeLine { token: sign, sign, who: who.into(), text: text.into(), when: when.into(), leads: sign < 5 };
        app.global::<ui::NoticeFeed>().set_lines(model(vec![
            line(1, "Борис", "Вам переводят 3 GRIN", "14:39"),
            line(5, "Борис", "Принято · 3 GRIN", "14:39"),
            line(0, "Вера", "Теперь вы в контактах", "13:02"),
            line(2, "Объявления", "Новые ответы на доске: 2", "12:40"),
            line(4, "Связь", "Связь с пирами восстановлена", "12:05"),
        ]));
        app.global::<ui::Activity>().set_open(4);
        settle();
        draw(&window, &dir.join(format!("{look}-events.bmp")))?;
        app.global::<ui::Activity>().set_open(-1);
    }
    // the board, drawn like the list of people
    {
        let m = app.global::<ui::Marketplace>();
        m.set_board_phase("ready".into());
        m.set_board_route("tor".into());
        crate::live::wire_board_rows(&m);
        let listing = |id: &str, title: &str, words: &str, category: &str, price: &str, own: bool| ui::Listing {
            id: id.repeat(64).into(), title: title.into(), description: words.into(), category: category.into(), price: price.into(),
            place: "Осло".into(), search: title.into(), own, ..Default::default()
        };
        m.set_feed(model(vec![
            listing("1", "Настольная лампа", "Почти новая, самовывоз", "sell", "12", false),
            listing("2", "Ищу книги по Rust", "Можно на английском", "buy", "", false),
            listing("3", "Сайт под ключ", "Пишите, обсудим", "services", "150", true),
        ]));
        for (phone, look) in [(false, "simple"), (true, "phone-simple")] {
            app.global::<Device>().set_phone(phone);
            window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
            window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1920, 1290) });
            m.invoke_open_service(1);
            m.invoke_pick(1);
            for _ in 0..8 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
            draw(&window, &dir.join(format!("{look}-board.bmp")))?;
            m.set_modules_open(false);
        }
    }
    // the detailed page of a computer, and the line that "Find" opens
    app.global::<Device>().set_phone(false);
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.5 });
    window.set_size(PhysicalSize::new(1392, 1417));
    app.global::<ui::Settings>().set_rail_open(true);
    app.global::<ui::Marketplace>().set_exchange_enabled(true);
    app.set_verified_good(true);
    for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
    draw(&window, &dir.join("detailed-home.bmp"))?;
    app.global::<ui::Commands>().set_open(true);
    for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
    draw(&window, &dir.join("detailed-find.bmp"))?;
    app.global::<ui::Commands>().set_open(false);
    app.global::<ui::Settings>().set_rail_open(true);
    // a payment as a text: the sum, the fee and both ways on one page
    app.set_tor_address(true);
    app.set_send_amount("1.5".into());
    app.set_send_quote_ready(true);
    app.set_send_quote_line("Комиссия сети 0.023 GRIN · получатель получит 1.5 · спишется 1.523".into());
    app.set_contact_names(model(vec!["Аня".into(), "Борис".into()]));
    app.global::<ui::ContactRoutes>().set_rows(model(vec![
        ui::ContactEndpoint { key: "a".into(), peer: -1, nostr: true, verified: true, pay_ready: true, address: crate::SAMPLE_ADDRESS.into(), ..Default::default() },
        ui::ContactEndpoint { key: "b".into(), peer: -1, nostr: true, ..Default::default() },
    ]));
    app.set_tor_on(true);
    app.set_nostr_on(true);
    app.set_out_title("Передайте получателю".into());
    app.set_out_note("Текст скопирован. Отправьте его получателю любым способом. Он вставит его в свой кошелёк и пришлёт ответ, вставьте ответ ниже.".into());
    app.set_out_text("BEGINSLATEPACK. 4H1qx1wHe668tFW yC2gfL8PPd8kSgv pcXQhyRkHbyKHZg GN75o7uWoT3dkib R2tj1fFGN2FoRLY. ENDSLATEPACK.".into());
    app.set_out_wants_reply(true);
    app.set_out_copied(true);
    for (phone, look) in [(false, "send"), (true, "phone-send")] {
        app.global::<Device>().set_phone(phone);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1920, 1290) });
        for (name, sheet, to) in [("main", 0, -2), ("nobody", 1, -2), ("contact", 1, 0), ("text", 2, -2)] {
            app.set_sheet(0);
            app.set_send_to(to);
            app.set_sheet(sheet);
            app.set_send_amount("1.5".into());
            app.set_send_quote_ready(true);
            for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
            draw(&window, &dir.join(format!("{look}-{name}.bmp")))?;
        }
        app.set_sheet(0);
    }
    // the board before a relay answered: the listings of the last time
    let market = app.global::<ui::Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    market.set_board_phase("starting".into());
    market.set_board_route("tor".into());
    market.set_tor_waiting(true);
    market.on_board_rows(|rows, _, _, _, _, _, _, _| rows);
    app.set_page(1);
    market.set_modules_open(true);
    for (phone, look) in [(false, "board-kept"), (true, "phone-board-kept")] {
        app.global::<Device>().set_phone(phone);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1560, 1290) });
        market.invoke_pick(1);
        market.set_feed_state("loading".into());
        market.set_feed_kept("12 мин назад".into());
        market.set_feed(model(vec![ui::Listing {
            id: SharedString::from("03".repeat(32)), title: "Лампа".into(), description: "Рабочая лампа с регулируемой стойкой.".into(),
            category: "sell".into(), price: "0.50".into(), place: "Москва".into(), search: "лампа".into(), ..Default::default()
        }]));
        for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); }
        draw(&window, &dir.join(format!("{look}.bmp")))?;
    }
    app.hide()?;
    Ok(())
}

/// The money is locked: the sum of that moment, the question and the setting.
#[cfg(feature = "layout-audit")]
#[test]
#[ignore = "draws pictures for a person to look at"]
fn review_locked_money() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::PathBuf::from(std::env::var_os("GRINSIGHT_REVIEW_DIR").ok_or("review directory")?);
    std::fs::create_dir_all(&dir)?;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    app.show()?;
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.set_live(true);
    let money = app.global::<ui::LockedMoney>();
    let settle = || for _ in 0..6 { slint::platform::update_timers_and_animations(); std::thread::sleep(std::time::Duration::from_millis(40)); };
    for (phone, lang, tint, look) in [(false, "ru", ui::Tint::Aurora, "pc-ru"), (false, "de", ui::Tint::Day, "pc-de"), (true, "ru", ui::Tint::Aurora, "phone-ru"), (true, "de", ui::Tint::Forest, "phone-de")] {
        set_language(&app, lang);
        app.global::<Device>().set_phone(phone);
        app.global::<Theme>().set_tint(tint);
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: if phone { 2.0 } else { 1.5 } });
        window.set_size(if phone { PhysicalSize::new(780, 1688) } else { PhysicalSize::new(1560, 1290) });
        fill_sample(&app);
        app.set_page(1);
        app.set_sheet(0);
        money.set_locked(true);
        money.set_since("12:40".into());
        for (name, waiting, asked) in [("locked", false, false), ("waiting", true, false), ("question", false, true)] {
            money.set_waiting(waiting);
            money.set_asked(asked);
            settle();
            draw(&window, &dir.join(format!("money-{look}-{name}.bmp")))?;
        }
        money.set_asked(false);
        money.set_locked(false);
        app.global::<ui::Settings>().set_money_locks(true);
        money.set_refused(crate::language::tr("A payment is under way. The money locks when it is finished.", "Платёж ещё не закончен. Деньги запрутся, когда он завершится.").into());
        app.set_sheet(16);
        settle();
        draw(&window, &dir.join(format!("money-{look}-changed.bmp")))?;
        // the page of security is a press away on a computer
        if let Some(row) = i_slint_backend_testing::ElementHandle::find_by_element_id(&app, "SettingsSheet::simple-idle-lock").next() { row.invoke_accessible_default_action(); }
        settle();
        draw(&window, &dir.join(format!("money-{look}-settings.bmp")))?;
        app.global::<ui::Settings>().set_money_locks(false);
    }
    Ok(())
}
