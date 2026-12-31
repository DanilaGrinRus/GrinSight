//! The colours of the themes: words must read on every surface, and no window
//! may bring a colour of its own past `ui/theme.slint`.
use crate::ui::{App, Theme, Tint};
use slint::{Color, ComponentHandle};

fn luminance(color: Color) -> f64 {
    let linear = |byte: u8| {
        let x = f64::from(byte) / 255.0;
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(color.red()) + 0.7152 * linear(color.green()) + 0.0722 * linear(color.blue())
}

fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
    if a > b { a / b } else { b / a }
}

#[test]
fn words_read_on_every_surface() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("theme_tests::words_read_on_every_surface");
    crate::keys_tests::window()?;
    let app = App::new()?;
    let theme = app.global::<Theme>();
    let mut poor = Vec::new();
    for tint in [Tint::Aurora, Tint::Forest, Tint::Day, Tint::Honey] {
        theme.set_tint(tint);
        // the two ends of the page behind the cards, where words lie too
        let slint::Brush::LinearGradient(page) = theme.get_backdrop() else { return Err("the page is a gradient".into()) };
        let ends: Vec<_> = page.stops().map(|stop| stop.color).collect();
        let (Some(low), Some(high)) = (ends.first(), ends.last()) else { return Err("a gradient with no colours".into()) };
        let mut surfaces = vec![("bg", theme.get_bg()), ("card", theme.get_card()), ("low", *low), ("high", *high)];
        // the light theme fills its buttons and chosen rows with one warm colour
        if tint == Tint::Day { surfaces.push(("button", theme.get_button_fill())); }
        let words = [
            ("text", theme.get_text()), ("muted", theme.get_muted()), ("accent", theme.get_accent()),
            ("state-ok", theme.get_state_ok()), ("state-busy", theme.get_state_busy()), ("state-alert", theme.get_state_alert()),
            ("outgoing", theme.get_outgoing()), ("failure", theme.get_failure()), ("danger-text", theme.get_danger_text()),
            ("route-tor", theme.get_route_tor()), ("route-direct", theme.get_route_direct()),
            ("module-board", theme.get_module_board()), ("module-swap", theme.get_module_swap()),
            ("kind-services", theme.get_kind_services()), ("kind-jobs", theme.get_kind_jobs()),
            ("market-sell", theme.get_market_sell()), ("brand", theme.get_brand()),
        ];
        // "B/W and Honey" keeps the look it has had: its frames are fainter
        let marks = if tint == Tint::Honey { vec![] } else { vec![("line-strong", theme.get_line_strong())] };
        let pairs = surfaces.iter().flat_map(|on| {
            // the kinds of listings stand on cards, not on the glow of the page
            words.iter().filter(|word| !word.0.starts_with("kind-") || matches!(on.0, "bg" | "card"))
                .map(move |word| (word, on, 4.5)).chain(marks.iter().map(move |mark| (mark, on, 3.0)))
        });
        for (what, on, least) in pairs {
            let ratio = contrast(what.1, on.1);
            if ratio < least { poor.push(format!("{tint:?}: {} on {} is {ratio:.2}, needs {least}", what.0, on.0)); }
        }
        if tint != Tint::Honey {
            let ratio = contrast(theme.get_disabled_fg(), theme.get_disabled_bg());
            if ratio < 3.0 { poor.push(format!("{tint:?}: a disabled button is {ratio:.2}, needs 3")); }
        }
        for (what, over, under) in [
            ("on-fill", theme.get_on_fill(), theme.get_accent_fill()),
            ("on-accent", theme.get_on_accent(), theme.get_accent()),
            ("on-danger", theme.get_on_danger(), theme.get_danger_fill()),
            ("state-alert on warn-well", theme.get_state_alert(), theme.get_warn_well()),
        ] {
            let ratio = contrast(over, under);
            if ratio < 4.5 { poor.push(format!("{tint:?}: {what} is {ratio:.2}, needs 4.5")); }
        }
    }
    assert!(poor.is_empty(), "{}", poor.join("\n"));
    Ok(())
}

#[test]
fn windows_take_their_colours_from_the_theme() -> Result<(), Box<dyn std::error::Error>> {
    // The QR code and the contact card are printed the same in every theme
    let allowed = [("contact-card.slint", 5), ("flows.slint", 1)];
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() { folders.push(path); continue; }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            if !name.ends_with(".slint") || name == "theme.slint" { continue; }
            let count = std::fs::read_to_string(&path)?.lines().filter(|line| {
                let code = line.split("//").next().unwrap_or_default();
                let hex = code.split('#').skip(1).any(|rest| {
                    let digits = rest.chars().take_while(char::is_ascii_hexdigit).count();
                    matches!(digits, 3 | 4 | 6 | 8) && !rest[digits..].starts_with(|c: char| c.is_alphanumeric())
                });
                hex || [": white", ": black", "? white", "? black"].iter().any(|word| code.contains(word))
            }).count();
            if count > 0 { found.insert(name, count); }
        }
    }
    let allowed: std::collections::BTreeMap<_, _> = allowed.into_iter().map(|(name, count)| (name.to_owned(), count)).collect();
    assert_eq!(found, allowed, "a new fixed colour: give it a role in ui/theme.slint");
    Ok(())
}
