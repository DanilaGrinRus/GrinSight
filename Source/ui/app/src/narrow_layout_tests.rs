//! Narrow phones: nothing one can press goes past the edge of the screen.
use crate::checked::{TestFailure, TestResult};
use crate::keys_tests::draw;
use crate::package01_tests::own_process;
use crate::ui::{App, Commands, ConnectionCheck, Device, Listing, Marketplace, Onboarding, People, Settings, Theme, ThemeName, Welcome};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::{ComponentHandle, PhysicalSize};

fn pressed(item: &ElementHandle) -> bool {
    matches!(item.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton
        | AccessibleRole::Checkbox | AccessibleRole::Switch | AccessibleRole::Tab | AccessibleRole::TextInput))
}

/// What stands past the edge, screen by screen, and how much was looked at.
struct Look<'a> {
    app: &'a App,
    window: &'a std::rc::Rc<MinimalSoftwareWindow>,
    shots: Option<std::path::PathBuf>,
    lang: &'static str,
    seen: usize,
    wrong: Vec<String>,
}

impl Look<'_> {
    fn settle(&self, width: u16) {
        self.window.set_size(PhysicalSize::new(u32::from(width), 760));
        for _ in 0..3 { slint::platform::update_timers_and_animations(); }
        draw(self.window);
    }

    /// The screen shown now, at the three widths of narrow phones. It must
    /// hold an element of `part`: a screen that did not open proves nothing.
    fn at(&mut self, screen: &str, part: &str) -> TestResult<()> {
        for width in [320_u16, 360, 390] {
            self.settle(width);
            if ElementQuery::from_root(self.app).match_descendants().match_inherits(part).find_first().is_none() {
                return Err(TestFailure::new(format_args!("{screen}: no {part} at {width}")));
            }
            let edge = f32::from(width);
            for item in ElementQuery::from_root(self.app).match_descendants().match_predicate(pressed).find_all() {
                let (at, size) = (item.absolute_position(), item.size());
                if size.width <= 0. || size.height <= 0. { continue; }
                // the filters of a list are a row one scrolls sideways
                let chip = |name: &slint::SharedString| name == "FilterChip";
                if item.type_name().iter().any(chip) || item.bases().is_some_and(|mut all| all.any(|name| chip(&name))) { continue; }
                self.seen = self.seen.saturating_add(1);
                if at.x < -0.5 || at.x + size.width > edge + 0.5 {
                    self.wrong.push(format!("{} {width} {screen}: {:?} {:?} {:.0}..{:.0}", self.lang,
                        item.id(), item.accessible_label(), at.x, at.x + size.width));
                }
            }
            if let Some(dir) = self.shots.as_ref().filter(|_| width == 320) {
                std::fs::create_dir_all(dir).map_err(|e| TestFailure::new(format_args!("{e}")))?;
                crate::snapshot::draw(self.window, &dir.join(format!("narrow-{}-{}.bmp", self.lang, screen.replace(' ', "-"))))
                    .map_err(|e| TestFailure::new(format_args!("{e}")))?;
            }
        }
        Ok(())
    }

    /// Presses the tab of the Network center by its place: the labels are translated.
    fn center_tab(&self, index: usize) -> TestResult<()> {
        self.settle(320);
        let tabs = ElementQuery::from_root(self.app).match_descendants().match_type_name("HeaderAction").find_all();
        tabs.get(index).ok_or_else(|| TestFailure::new(format_args!("no tab {index} among {}", tabs.len())))?
            .invoke_accessible_default_action();
        Ok(())
    }
}

#[test]
fn nothing_to_press_goes_past_the_edge_of_a_narrow_phone() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("narrow_layout_tests::nothing_to_press_goes_past_the_edge_of_a_narrow_phone");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    crate::live::wire_composer_helpers(&app);
    app.show()?;
    app.global::<Device>().set_phone(true);
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.global::<Welcome>().set_open(false);
    let settings = app.global::<Settings>();
    settings.set_miner_enabled(true);
    settings.set_till_enabled(true);
    let market = app.global::<Marketplace>();
    market.set_board_available(true);
    market.set_board_enabled(true);
    market.set_board_phase("ready".into());
    market.set_exchange_available(true);
    market.set_exchange_enabled(true);
    let (people, center, setup) = (app.global::<People>(), app.global::<ConnectionCheck>(), app.global::<Onboarding>());
    let shots = std::env::var_os("GRINSIGHT_NARROW_DIR").map(std::path::PathBuf::from);
    let mut look = Look { app: &app, window: &window, shots, lang: "", seen: 0, wrong: Vec::new() };
    for lang in ["ru", "en"] {
        look.lang = lang;
        crate::set_language(&app, lang);
        crate::fill_sample(&app);
        crate::sample::fill_sample_sheets(&app);
        market.set_feed(crate::model(vec![Listing {
            id: "01".repeat(32).into(), title: "Lamp".into(), description: "A desk lamp".into(), category: "sell".into(),
            price: "1".into(), place: "Oslo".into(), search: "Lamp".into(), ..Default::default()
        }]));
        // page, part of the phone's bar, sheet: the wallet, "More", then the sheets of payments
        for (page, tab, sheet, part) in [(1, 0, 0, "PhoneNav"), (1, 3, 0, "PhoneMore"), (1, 0, 1, "SendSheet"), (1, 0, 3, "SignSheet"),
            (1, 0, 4, "ReceiveSheet"), (1, 0, 5, "IncomingSheet"), (1, 0, 10, "InvoiceSheet"), (1, 0, 14, "ContactsSheet"),
            (1, 0, 19, "Sheet"), (1, 0, 21, "OpsPage"), (1, 0, 29, "TillSheet"), (1, 0, 30, "MinerSheet"), (3, 0, 0, "RestorePage"),
            (4, 0, 0, "ChatPage")] {
            app.set_sheet(0);
            app.set_page(page);
            app.set_phone_tab(tab);
            app.set_sheet(sheet);
            look.at(&format!("page {page} tab {tab} sheet {sheet}"), part)?;
        }
        app.set_sheet(0);
        app.set_page(1);
        app.set_phone_tab(0);

        for (tab, name) in [(0, "people chats"), (1, "people book")] {
            people.set_tab(tab);
            people.set_open(true);
            look.at(name, "PeoplePage")?;
            people.set_open(false);
        }
        people.set_tab(0);

        market.invoke_open_service(1);
        for (tab, drawer, name) in [(1, 0, "board feed"), (1, 1, "board filters"), (1, 2, "board settings"), (2, 0, "board mine"),
            (4, 0, "board replies")] {
            market.invoke_pick(tab);
            look.settle(320);
            market.set_board_drawer(drawer);
            look.at(name, "BoardPanel")?;
        }
        market.set_board_drawer(0);
        market.invoke_pick(1);
        market.set_modules_open(false);

        settings.set_detailed(false);
        center.set_center_open(true);
        look.at("center brief", "FourStates")?;
        center.set_center_open(false);
        look.settle(320);
        settings.set_detailed(true);
        center.set_center_open(true);
        for (tab, part) in ["BearMap", "BearBridges", "BearRelays", "BearPeers", "BearLog", "GszkrPanel"].into_iter().enumerate() {
            look.center_tab(tab)?;
            look.at(&format!("center {part}"), part)?;
        }
        center.set_center_open(false);
        look.settle(320);

        for detailed in [false, true] {
            settings.set_detailed(detailed);
            for pane in -1..=5 {
                app.global::<Commands>().set_settings_pane(pane);
                app.set_sheet(16);
                look.at(&format!("settings detailed {detailed} pane {pane}"), "SettingsSheet")?;
                app.set_sheet(0);
                look.settle(320);
            }
        }
        settings.set_detailed(false);

        app.set_page(0);
        setup.set_open(true);
        for (tour, step, card, mode) in [(true, 2, 0, 0), (true, 2, 1, 0), (true, 2, 2, 0), (false, 3, 0, 0), (false, 3, 0, 2), (false, 3, 0, 3)] {
            setup.set_tour(tour);
            setup.set_step(step);
            setup.set_card(card);
            setup.set_mode(mode);
            look.at(&format!("setup step {step} card {card} mode {mode}"), "OnboardingWindow")?;
        }
        setup.set_open(false);
        setup.set_tour(false);
        app.set_page(1);
    }
    let (seen, mut wrong) = (look.seen, look.wrong);
    wrong.sort();
    wrong.dedup();
    app.hide()?;
    assert!(seen > 500, "only {seen} controls were found");
    assert!(wrong.is_empty(), "{} of {seen}\n{}", wrong.len(), wrong.join("\n"));
    Ok(())
}
