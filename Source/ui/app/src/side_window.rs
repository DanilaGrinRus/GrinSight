//! The main window is as wide as what it shows: without the right part it is
//! narrower by that part. A window the owner made as large as the screen, or
//! one too narrow for the part, stays as it is.
use crate::ui::{App, Settings};
use slint::{ComponentHandle, LogicalSize};

/// Below this the main page has another layout; a folded window never gets there.
const LEAST: f32 = 840.;

/// The width of the right part in a window this wide, as `people-width` of the main page.
fn part(width: f32) -> f32 {
    if width < 1100. { 300. } else { (width * 0.34).clamp(420., 600.) }
}

fn folded(width: f32) -> f32 {
    if width <= LEAST { width } else { (width - part(width)).max(LEAST) }
}

/// The width that folds back to this one.
fn opened(width: f32) -> f32 {
    [width + 300., width + 420., width / 0.66, width + 600.].into_iter()
        .find(|open| (open - part(*open) - width).abs() < 0.5)
        // between the two layouts of the part no width is exact: the nearest wider one
        .unwrap_or(width + 420.)
}

fn resize(app: &App, to: impl Fn(f32) -> f32) {
    let window = app.window();
    if window.is_maximized() || window.is_fullscreen() || window.is_minimized() { return; }
    let now = window.size().to_logical(window.scale_factor());
    let width = to(now.width);
    if (width - now.width).abs() >= 1. {
        window.set_size(LogicalSize::new(width, now.height));
        // a wider window must not run over the edge of the screen
        #[cfg(windows)]
        crate::window_bounds::fit_on_open(window);
    }
}

/// Only the real main window follows the part: tests and pictures set their own sizes.
pub(crate) fn follow(app: &App) {
    let settings = app.global::<Settings>();
    if !settings.get_detailed() && !settings.get_side_open() { resize(app, folded); }
    let weak = app.as_weak();
    settings.on_side_turned(move |hidden| {
        // not from inside the change that is being laid out
        let weak = weak.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if let Some(app) = weak.upgrade() { resize(&app, if hidden { folded } else { opened }); }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_and_opening_give_the_same_width_back() {
        assert!((folded(1280.) - 844.8).abs() < 0.1);
        for width in [1160f32, 1200., 1240., 1280., 1500., 1700., 1920., 2560.] {
            // from 1261 up the part is a third, from 1765 it is 600
            if folded(width) > LEAST { assert!((opened(folded(width)) - width).abs() < 1., "{width}: {}", opened(folded(width))); }
        }
        for width in [360f32, 700., 780., 840.] { assert_eq!(folded(width), width, "a narrow window stays"); }
        for width in [850f32, 1000., 1100.] { assert_eq!(folded(width), LEAST); }
        for width in [840f32, 900., 1000., 1300., 2000.] { assert!(opened(width) > width && opened(width) <= width + 600.5, "{width}"); }
    }
}
