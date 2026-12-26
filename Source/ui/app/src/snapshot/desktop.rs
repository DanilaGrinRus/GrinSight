//! QA only. Ask the actual window backend to draw synthetic data. The normal
//! --snapshot path stays deterministic and does not need a display.
use super::*;
use std::{cell::RefCell, time::Duration};

pub(super) fn capture(dir: &Path, renderer: &str) -> Result<(), Box<dyn std::error::Error>> {
    crate::desktop_renderer::select(renderer)?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    let lang = std::env::var("GRINSIGHT_SNAPSHOT_LANG").unwrap_or_else(|_| "ru".into());
    set_language(&app, language::known(&lang).ok_or("unknown preview language")?);
    fill_sample(&app);
    fill_sample_sheets(&app);
    app.set_page(1);
    app.set_sheet(0);
    // Sample profile names are user data, independent of the UI catalogue.
    let name = match lang.as_str() {
        "ru" => "Основной",
        "de" => "Hauptkonto",
        "fr" => "Principal",
        "ja" => "メイン",
        "ko" => "기본",
        "zh" => "主账户",
        "tr" => "Ana cüzdan",
        "es" => "Principal",
        _ => "Main",
    };
    app.set_wallet_name(name.into());
    app.set_network("TESTNET".into());
    app.global::<ui::Welcome>().set_open(false);
    app.global::<Settings>().set_first_steps_hidden(true);
    app.global::<Settings>().set_renderer_available(true);
    let tint = match std::env::var("GRINSIGHT_SNAPSHOT_TINT").as_deref() {
        Ok("emerald") => ui::Tint::Emerald,
        Ok("honey") => ui::Tint::Honey,
        Ok("forest") => ui::Tint::Forest,
        Ok("day") => ui::Tint::Day,
        Ok("aurora") | Err(_) => ui::Tint::Aurora,
        _ => return Err("unknown preview palette".into()),
    };
    app.global::<Theme>().set_tint(tint);
    app.show()?;
    let width = std::env::var("GRINSIGHT_SNAPSHOT_WIDTH").ok()
        .and_then(|s| s.parse::<u32>().ok()).unwrap_or(WIDTH).clamp(640, 2560);
    app.window().set_size(PhysicalSize::new(width, 820));
    let actual = crate::desktop_renderer::renderer_name(&app);
    if actual != renderer {
        return Err("requested renderer did not start".into());
    }
    eprintln!("renderer={actual} requested-width={width}");
    let output = Rc::new(RefCell::new(Err(String::from("window closed before capture"))));
    let result = output.clone();
    let weak = app.as_weak();
    let folder = dir.to_owned();
    let timer = slint::Timer::default();
    let mut screens = ["wallet", "groups", "send"].into_iter().peekable();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(400), move || {
        let shot = (|| {
            let window = weak.upgrade().ok_or("window closed")?;
            let name = screens.next().ok_or("missing screen")?;
            let image = window.window().take_snapshot().map_err(|err| err.to_string())?;
            let pixels: Vec<_> = image.as_slice().iter().map(|p| PremultipliedRgbaColor {
                red: p.r, green: p.g, blue: p.b, alpha: p.a,
            }).collect();
            write_bmp(&folder.join(format!("{name}.bmp")), image.width() as usize, image.height() as usize, &pixels)?;
            let groups = window.global::<ui::Groups>();
            match screens.peek() {
                Some(&"groups") => groups.set_open(true),
                Some(&"send") => {
                    groups.set_open(false);
                    window.set_sheet(1);
                }
                _ => (),
            }
            Ok::<_, String>(())
        })();
        if shot.is_err() || screens.peek().is_none() {
            *result.borrow_mut() = shot;
            let _ = slint::quit_event_loop();
        }
    });
    slint::run_event_loop()?;
    output.borrow().clone()?;
    Ok(())
}
