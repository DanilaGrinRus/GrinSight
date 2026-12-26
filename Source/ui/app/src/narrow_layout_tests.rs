//! Narrow phones: nothing one can press goes past the edge of the screen.
use crate::keys_tests::draw;
use crate::package01_tests::own_process;
use crate::ui::{App, Device, Marketplace, Settings, Theme, ThemeName, Welcome};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, PhysicalSize};

fn pressed(item: &ElementHandle) -> bool {
    matches!(item.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton
        | AccessibleRole::Checkbox | AccessibleRole::Switch | AccessibleRole::Tab | AccessibleRole::TextInput))
}

#[test]
fn nothing_to_press_goes_past_the_edge_of_a_narrow_phone() -> Result<(), Box<dyn std::error::Error>> {
    own_process!("narrow_layout_tests::nothing_to_press_goes_past_the_edge_of_a_narrow_phone");
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    app.show()?;
    app.global::<Device>().set_phone(true);
    app.global::<Theme>().set_name(ThemeName::Instrument);
    app.global::<Welcome>().set_open(false);
    app.global::<Settings>().set_miner_enabled(true);
    app.global::<Settings>().set_till_enabled(true);
    app.global::<Marketplace>().set_board_available(true);
    app.global::<Marketplace>().set_exchange_available(true);
    let shots = std::env::var_os("GRINSIGHT_NARROW_DIR").map(std::path::PathBuf::from);
    let mut wrong = Vec::new();
    let mut seen = 0_usize;
    for lang in ["ru", "en"] {
        crate::set_language(&app, lang);
        crate::fill_sample(&app);
        crate::sample::fill_sample_sheets(&app);
        // page, tab, sheet: home, people, more, then the sheets of payments
        for (page, tab, sheet) in [(1, 0, 0), (1, 2, 0), (1, 3, 0), (1, 0, 1), (1, 0, 3), (1, 0, 4), (1, 0, 5), (1, 0, 10),
            (1, 0, 14), (1, 0, 19), (1, 0, 29), (1, 0, 30), (3, 0, 0), (4, 0, 0), (5, 0, 0)] {
            for width in [320_u16, 360, 390] {
                app.set_sheet(0);
                app.set_page(page);
                app.set_phone_tab(tab);
                app.set_sheet(sheet);
                window.set_size(PhysicalSize::new(u32::from(width), 760));
                for _ in 0..3 { slint::platform::update_timers_and_animations(); }
                draw(&window);
                let edge = f32::from(width);
                for item in ElementQuery::from_root(&app).match_descendants().match_predicate(pressed).find_all() {
                    let (at, size) = (item.absolute_position(), item.size());
                    if size.width <= 0. || size.height <= 0. { continue; }
                    // the filters of the history are a row one scrolls sideways
                    let chip = |name: &slint::SharedString| name == "FilterChip";
                    if item.type_name().iter().any(chip) || item.bases().is_some_and(|mut all| all.any(|name| chip(&name))) { continue; }
                    seen = seen.saturating_add(1);
                    if at.x < -0.5 || at.x + size.width > edge + 0.5 {
                        wrong.push(format!("{lang} {width} page {page} tab {tab} sheet {sheet}: {:?} {:?} {:.0}..{:.0}",
                            item.id(), item.accessible_label(), at.x, at.x + size.width));
                    }
                }
                if let Some(dir) = shots.as_ref().filter(|_| width == 320) {
                    std::fs::create_dir_all(dir)?;
                    crate::snapshot::draw(&window, &dir.join(format!("narrow-{lang}-{page}-{tab}-{sheet}.bmp")))?;
                }
            }
        }
    }
    wrong.sort();
    wrong.dedup();
    app.hide()?;
    assert!(seen > 500, "only {seen} controls were found");
    assert!(wrong.is_empty(), "{} of {seen}\n{}", wrong.len(), wrong.join("\n"));
    Ok(())
}
