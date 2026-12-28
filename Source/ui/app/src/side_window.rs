//! The size of the main window. Without the right part it is narrower by that
//! part, and the size the owner gave it outlives a restart. A window as large
//! as the screen keeps its size, and so does one too narrow for the part.
use crate::ui::{App, Scene, Settings};
use slint::{ComponentHandle, LogicalSize, Timer, TimerMode};
use std::{cell::RefCell, path::PathBuf, time::Duration};

/// The first window, without the right part.
const FIRST: (f32, f32) = (890., 960.);
/// Folding never makes the window narrower than this: below it the page has another layout.
const LEAST: f32 = 840.;
/// Narrower windows have no right part beside the page.
const BESIDE: f32 = 760.;
const WATCH: Duration = Duration::from_secs(2);

/// The width of the right part in a window this wide, as `people-width` of the main page.
fn part(width: f32) -> f32 {
    if width < 1100. { 300. } else { (width * 0.34).clamp(420., 600.) }
}

fn folded(width: f32) -> f32 {
    if width <= LEAST { width } else { (width - part(width)).max(LEAST) }
}

/// The width that folds back to this one.
fn opened(width: f32) -> f32 {
    if width < BESIDE { return width; }
    [width + 300., width + 420., width / 0.66, width + 600.].into_iter()
        .find(|open| (open - part(*open) - width).abs() < 0.5)
        // between the two layouts of the part no width is exact: the nearest wider one
        .unwrap_or(width + 420.)
}

/// What is written down: `890x960`, then `+` with the right part and `m` for the whole screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Kept { width: f32, height: f32, part: bool, whole: bool }

impl Kept {
    fn word(self) -> String {
        format!("{:.0}x{:.0}{}{}", self.width, self.height, if self.part { "+" } else { "" }, if self.whole { "m" } else { "" })
    }

    fn read(word: &str) -> Option<Self> {
        let (word, whole) = word.strip_suffix('m').map_or((word, false), |rest| (rest, true));
        let (word, part) = word.strip_suffix('+').map_or((word, false), |rest| (rest, true));
        let (width, height) = word.split_once('x')?;
        let side = |text: &str, least: u16| text.parse::<u16>().ok().filter(|it| (least..=10_000).contains(it)).map(f32::from);
        Some(Self { width: side(width, 340)?, height: side(height, 430)?, part, whole })
    }

    /// The same window with or without the right part.
    fn with_part(self, part: bool) -> Self {
        let width = if part == self.part { self.width } else if part { opened(self.width) } else { folded(self.width) };
        Self { width, part, ..self }
    }
}

/// A good word of the file, or nothing: a damaged one gives the first size.
pub(crate) fn kept_word(word: &str) -> Option<String> { Kept::read(word).map(Kept::word) }

struct Watch {
    now: Kept,
    // the width before the last turn and after it: turned back, the window is as it was
    turn: Option<(f32, f32)>,
    // the file of the settings; without one nothing is written
    file: Option<PathBuf>,
    _timer: Timer,
}

thread_local! { static WATCH_STATE: RefCell<Option<Watch>> = const { RefCell::new(None) }; }

fn wanted(app: &App) -> Kept {
    let settings = app.global::<Settings>();
    let part = settings.get_detailed() || settings.get_side_open();
    Kept::read(settings.get_window_size().as_str())
        .unwrap_or(Kept { width: FIRST.0, height: FIRST.1, part: false, whole: false })
        .with_part(part)
}

/// Before the window is on the screen: it opens in its size and does not jump.
pub(crate) fn open(app: &App) {
    let kept = wanted(app);
    app.window().set_size(LogicalSize::new(kept.width, kept.height));
    if kept.whole { app.window().set_maximized(true); }
}

/// Reads the size of the window; that of the whole screen is not a size to come back to.
fn look(app: &App) -> Option<Kept> {
    let window = app.window();
    WATCH_STATE.with_borrow_mut(|state| {
        let watch = state.as_mut()?;
        if window.is_minimized() || window.is_fullscreen() { return Some(watch.now); }
        watch.now.whole = window.is_maximized();
        if !watch.now.whole {
            let size = window.size().to_logical(window.scale_factor());
            if Kept::read(&Kept { width: size.width, height: size.height, ..watch.now }.word()).is_some() {
                (watch.now.width, watch.now.height) = (size.width, size.height);
            }
        }
        Some(watch.now)
    })
}

/// Writes the size down when it has changed. It is not a choice of the owner: it answers
/// no question for them, and a file busy with something else is only a reason to try again.
pub(crate) fn remember(app: &App) {
    let Some(word) = look(app).map(Kept::word) else { return };
    let settings = app.global::<Settings>();
    if settings.get_choose_language() || settings.get_window_size() == word.as_str() { return; }
    let path = WATCH_STATE.with_borrow(|state| state.as_ref().and_then(|watch| watch.file.clone()));
    if path.is_none_or(|path| crate::save_window_size(&path, &word).is_ok()) {
        settings.set_window_size(word.into());
    }
}

fn turned(app: &App, part: bool) {
    let Some(now) = look(app) else { return };
    if now.part == part { return; }
    let back = WATCH_STATE.with_borrow(|state| state.as_ref().and_then(|watch| watch.turn))
        .filter(|(_, after)| (after - now.width).abs() < 2.).map(|(before, _)| before);
    let mut next = now.with_part(part);
    if let Some(before) = back { next.width = before; }
    let window = app.window();
    if !now.whole && !window.is_fullscreen() && !window.is_minimized() && (next.width - now.width).abs() >= 1. {
        // a wider window must not run over the edge of the screen
        #[cfg(windows)]
        {
            let scale = window.scale_factor();
            next.width = crate::window_bounds::fit(window, LogicalSize::new(next.width, now.height).to_physical(scale)).to_logical(scale).width;
        }
        #[cfg(not(windows))]
        window.set_size(LogicalSize::new(next.width, now.height));
    }
    WATCH_STATE.with_borrow_mut(|state| if let Some(watch) = state {
        watch.turn = Some((now.width, next.width));
        watch.now = next;
    });
}

/// Only the real main window is watched: tests and pictures set their own sizes.
pub(crate) fn follow(app: &App, file: Option<PathBuf>) {
    let timer = Timer::default();
    let weak = app.as_weak();
    // a drag of the edge is written once, when the size has stood still
    let last = RefCell::new(None);
    timer.start(TimerMode::Repeated, WATCH, move || {
        let Some(app) = weak.upgrade() else { return };
        // nothing moves in a window that nobody sees
        app.global::<Scene>().set_asleep(app.window().is_minimized());
        let now = look(&app);
        if last.replace(now) == now { remember(&app); }
    });
    WATCH_STATE.set(Some(Watch { now: wanted(app), turn: None, file, _timer: timer }));
    let weak = app.as_weak();
    app.global::<Settings>().on_side_turned(move |hidden| {
        // not from inside the change that is being laid out
        let weak = weak.clone();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(app) = weak.upgrade() { turned(&app, !hidden); }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_and_opening_give_the_same_width_back() {
        assert!((folded(1280.) - 844.8).abs() < 0.1);
        for width in [1300f32, 1348., 1500., 1700., 1920., 2560.] {
            assert!((opened(folded(width)) - width).abs() < 1., "{width}: {}", opened(folded(width)));
        }
        for width in [360f32, 700., 780., 840.] { assert_eq!(folded(width), width, "a narrow window stays"); }
        for width in [850f32, 1000., 1100.] { assert_eq!(folded(width), LEAST); }
        for width in [360f32, 700.] { assert_eq!(opened(width), width, "nothing opens beside a narrow page"); }
        for width in [780f32, 840., 890., 1000., 1300., 2000.] { assert!(opened(width) > width && opened(width) <= width + 600.5, "{width}"); }
    }

    #[test]
    fn a_size_is_read_back_and_an_odd_one_is_not() {
        for word in ["890x960", "1348x960+", "1200x700m", "1348x960+m"] {
            assert_eq!(kept_word(word).as_deref(), Some(word));
        }
        for odd in ["", "x", "890", "890x", "x960", "0x0", "10x10", "99999x960", "-890x960", "890.5x960", "890x960mm", "890x960m+", "NaNx960", "890x960 "] {
            assert_eq!(kept_word(odd), None, "{odd}");
        }
        // kept with the part and opened without it: narrower by the part, and the other way round
        let Some(open) = Kept::read("1348x960+") else { panic!("a good word") };
        assert_eq!(open.with_part(true), open);
        assert_eq!(open.with_part(false).word(), "890x960");
        assert_eq!(open.with_part(false).with_part(true).word(), "1348x960+");
    }
}
