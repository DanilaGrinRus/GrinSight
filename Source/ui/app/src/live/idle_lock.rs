//! The window locks when nobody has used it for a while (ADR-083). The wallet
//! goes on working behind it, as on a phone whose window was left: payments
//! under way are finished and new ones are received.
use super::*;
use std::time::SystemTime;

/// Minutes to choose from in the settings; 0 is "never".
pub(crate) const CHOICES: [i32; 5] = [5, 15, 30, 60, 0];
pub(crate) const USUAL: i32 = 15;

thread_local! {
    /// When a window of the program was used last, by both clocks: the first
    /// does not count the sleep of a computer everywhere.
    static USED: std::cell::Cell<Option<(Instant, SystemTime)>> = const { std::cell::Cell::new(None) };
    /// The time without use after which an open wallet is locked. `None`:
    /// never, or there is nothing to lock.
    static LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// The saved word, if it is one of the choices.
pub(crate) fn kept(word: &str) -> Option<i32> {
    if word == "off" { return Some(0); }
    word.parse().ok().filter(|minutes| *minutes != 0 && CHOICES.contains(minutes))
}

pub(crate) fn word(minutes: i32) -> Option<String> {
    match minutes {
        USUAL => None,
        0 => Some("off".into()),
        minutes => CHOICES.contains(&minutes).then(|| minutes.to_string()),
    }
}

fn limit(minutes: i32) -> Option<Duration> {
    u64::try_from(minutes).ok().filter(|m| *m > 0).and_then(|m| m.checked_mul(60)).map(Duration::from_secs)
}

/// The longer of the two: a sleep counts, a clock put back does not.
fn unused(last: (Instant, SystemTime), now: (Instant, SystemTime)) -> Duration {
    now.0.saturating_duration_since(last.0).max(now.1.duration_since(last.1).unwrap_or_default())
}

fn overdue(now: (Instant, SystemTime)) -> bool {
    match (LIMIT.get(), USED.get()) {
        (Some(limit), Some(last)) => unused(last, now) >= limit,
        _ => false,
    }
}

thread_local! {
    /// The last use of an open wallet, counted also where the window never locks.
    static TOUCHED: std::cell::Cell<Option<(Instant, SystemTime)>> = const { std::cell::Cell::new(None) };
}

/// How long nobody has used the open wallet.
pub(super) fn untouched() -> Duration { TOUCHED.get().map_or(Duration::ZERO, |last| unused(last, clocks())) }

/// There is no open wallet: its time begins with it.
pub(super) fn begin_anew() { TOUCHED.set(Some(clocks())); }

fn clocks() -> (Instant, SystemTime) { (crate::clock::now(), crate::clock::wall()) }

/// Somebody is here. `false`: too late, the window is about to lock, and what
/// was pressed must not reach it. A computer woken from sleep comes here first.
#[cfg(any(windows, target_os = "linux", test))]
fn used(now: (Instant, SystemTime)) -> bool {
    if overdue(now) { return false; }
    USED.set(Some(now));
    TOUCHED.set(Some(now));
    true
}

/// Counts the presses and the pointer of this window. Each window of the
/// program is watched: a conversation in its own window is use as well.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn watch(window: &slint::Window) {
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    let mut place = None;
    window.on_winit_window_event(move |_, event| {
        let here = match event {
            WindowEvent::KeyboardInput { is_synthetic, .. } => !is_synthetic,
            // the system repeats the same place when a window is drawn anew
            WindowEvent::CursorMoved { position, .. } => place.replace(*position) != Some(*position),
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::Touch(_) | WindowEvent::Ime(_) => true,
            _ => false,
        };
        if here && !used(clocks()) { EventResult::PreventDefault } else { EventResult::Propagate }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn watch(_: &slint::Window) {}

/// Called four times a second. A phone locks its window when it is left.
pub(super) fn tick(app: &App) {
    if cfg!(target_os = "android") { return; }
    tick_at(app, clocks());
}

/// A look at the window as it would be after so many minutes without use.
#[cfg(any(test, feature = "qa-tools"))]
pub(crate) fn look_after(app: &App, minutes: u64) {
    let now = clocks();
    USED.set(Some(now));
    let by = Duration::from_secs(minutes.saturating_mul(60));
    tick_at(app, (now.0.checked_add(by).unwrap_or(now.0), now.1.checked_add(by).unwrap_or(now.1)));
}

fn tick_at(app: &App, now: (Instant, SystemTime)) {
    let minutes = app.global::<crate::ui::Settings>().get_idle_lock();
    let opening = app.get_opening_loading();
    let open = !opening && suspend_action(app.get_page(), opening, app.get_busy(), app.get_opening_elapsed().is_empty()) == Suspend::Leave;
    let Some(limit) = limit(minutes).filter(|_| open) else {
        LIMIT.set(None);
        USED.set(Some(now));
        return;
    };
    LIMIT.set(Some(limit));
    if USED.get().is_none() { USED.set(Some(now)); }
    if !overdue(now) { return; }
    LIMIT.set(None);
    USED.set(Some(now));
    leave_suspended(app);
}

/// Said on the page of the password, unless the wallet had to be closed.
#[cfg(not(target_os = "android"))]
pub(super) fn note(app: &App, answer: &Value) {
    if !works_on(answer) { return; }
    let minutes = app.global::<crate::ui::Settings>().get_idle_lock();
    crate::forget_note();
    app.set_login_note(tr("The window was not used for {} min and is locked. The wallet goes on working.",
        "Окном не пользовались {} мин, и оно заперто. Кошелёк продолжает работать.").replace("{}", &minutes.to_string()).into());
}

/// The wallet stays open behind the window. One that does not answer is
/// closed altogether: the window must not stay open to anybody.
#[cfg(not(target_os = "android"))]
pub(super) fn suspend(client: &Client) -> Result<Value, CallError> {
    let answer = client.call("host.window.suspend", json!({"keep_payouts": true}), QUICK);
    if answer.as_ref().is_ok_and(works_on) { return answer; }
    client.call("host.lock", json!({}), SLOW).map(|_| Value::Null)
}

/// The answer of a wallet that stays open behind the locked window.
#[cfg(not(target_os = "android"))]
fn works_on(answer: &Value) -> bool { answer.get("profile").and_then(Value::as_str) == Some("locked") }

#[cfg(test)]
mod tests {
    use super::*;

    fn later(now: (Instant, SystemTime), secs: u64) -> (Instant, SystemTime) {
        let by = Duration::from_secs(secs);
        (now.0.checked_add(by).unwrap_or(now.0), now.1.checked_add(by).unwrap_or(now.1))
    }

    #[test]
    fn only_the_offered_times_are_kept() {
        for minutes in CHOICES {
            assert_eq!(word(minutes).map_or(Some(USUAL), |word| kept(&word)), Some(minutes));
        }
        for odd in ["", "0", "1", "-5", "1440", "never", "15 "] { assert_eq!(kept(odd), None, "{odd}"); }
        assert_eq!(word(7), None);
        assert_eq!((limit(0), limit(-1), limit(5)), (None, None, Some(Duration::from_secs(300))));
    }

    #[test]
    fn a_press_after_the_time_is_over_does_not_reach_the_window() {
        let start = clocks();
        LIMIT.set(Some(Duration::from_secs(300)));
        USED.set(Some(start));
        assert!(used(later(start, 299)), "in time: the count begins anew");
        assert!(used(later(start, 598)));
        assert!(!used(later(start, 898)));
        assert!(!used(later(start, 899)), "the late press did not begin it anew");
        LIMIT.set(None);
        assert!(used(later(start, 5000)), "nothing is locked: every press goes through");
    }

    #[test]
    fn a_sleep_counts_and_a_clock_put_back_does_not() {
        let start = clocks();
        let hour = Duration::from_secs(3600);
        let slept = (start.0, start.1.checked_add(hour).unwrap_or(start.1));
        assert_eq!(unused(start, slept), hour);
        let back = (start.0.checked_add(hour).unwrap_or(start.0), start.1.checked_sub(hour).unwrap_or(start.1));
        assert_eq!(unused(start, back), hour);
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn the_open_window_is_left_once_and_no_other_page_is() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::idle_lock::tests::the_open_window_is_left_once_and_no_other_page_is");
        let _window = crate::keys_tests::window()?;
        let app = App::new()?;
        let left = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let (seen, weak) = (left.clone(), app.as_weak());
        app.on_leave(move || {
            assert!(SUSPENDING.with(|flag| flag.get()), "the wallet is left open behind the window");
            seen.set(seen.get().saturating_add(1));
            if let Some(app) = weak.upgrade() { app.set_page(0); }
        });
        let settings = app.global::<crate::ui::Settings>();
        assert_eq!(settings.get_idle_lock(), USUAL);
        settings.set_idle_lock(5);
        let start = clocks();
        // the page of the password and the pages of a new wallet have nothing to lock
        for page in [0, 2, 3] {
            app.set_page(page);
            tick_at(&app, start);
            tick_at(&app, later(start, 4000));
            assert_eq!((left.get(), app.get_page()), (0, page));
        }
        // the time without use begins when the wallet is open, not before
        let open = later(start, 4000);
        for page in [1, 4] {
            app.set_page(page);
            left.set(0);
            tick_at(&app, open);
            USED.set(Some(open));
            tick_at(&app, later(open, 299));
            assert_eq!(left.get(), 0);
            tick_at(&app, later(open, 300));
            assert_eq!((left.get(), app.get_page()), (1, 0), "page {page}");
            tick_at(&app, later(open, 9000));
            assert_eq!(left.get(), 1);
        }
        // "never"
        app.set_page(1);
        settings.set_idle_lock(0);
        tick_at(&app, later(open, 90_000));
        tick_at(&app, later(open, 900_000));
        assert_eq!((left.get(), app.get_page()), (1, 1));
        Ok(())
    }

    /// Every time offered in the settings can be pressed, fits and is saved.
    #[cfg(feature = "layout-audit")]
    #[test]
    fn the_time_is_chosen_in_the_settings_of_the_computer_only() -> Result<(), Box<dyn std::error::Error>> {
        use i_slint_backend_testing::ElementHandle;
        crate::package01_tests::own_process!("live::idle_lock::tests::the_time_is_chosen_in_the_settings_of_the_computer_only");
        let window = crate::keys_tests::window()?;
        let app = App::new()?;
        app.show()?;
        let settings = app.global::<crate::ui::Settings>();
        let saved = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let count = saved.clone();
        settings.on_save(move || { count.set(count.get().saturating_add(1)); true });
        let shots = std::env::var_os("GRINSIGHT_IDLE_SHOTS").map(std::path::PathBuf::from);
        app.set_page(1);
        for lang in ["ru", "en", "de", "fr", "zh", "ko", "ja", "tr", "es"] {
            crate::set_language(&app, lang);
            for (width, height) in [(1280u32, 900u32), (700, 700)] {
                window.set_size(slint::PhysicalSize::new(width, height));
                app.global::<crate::ui::Device>().set_phone(false);
                app.set_sheet(0);
                app.global::<crate::ui::Commands>().set_settings_pane(1);
                app.set_sheet(16);
                crate::keys_tests::paint(&window);
                let options: Vec<_> = ElementHandle::find_by_element_id(&app, "IdleLockChoice::idle-option").collect();
                assert_eq!(options.len(), CHOICES.len(), "{lang}/{width}");
                for (at, (option, minutes)) in options.iter().zip(CHOICES).enumerate() {
                    let (x, wide) = (option.absolute_position().x, option.size().width);
                    assert!(x >= 0. && x + wide <= width as f32 && wide > 40., "{lang}/{width}: {at} at {x}, {wide} wide");
                    let before = saved.get();
                    option.invoke_accessible_default_action();
                    assert_eq!((settings.get_idle_lock(), saved.get()), (minutes, before + 1), "{lang}/{width}");
                }
                settings.set_idle_lock(USUAL);
                if let Some(dir) = &shots {
                    std::fs::create_dir_all(dir)?;
                    crate::snapshot::draw(&window, &dir.join(format!("{lang}-{width}.bmp")))?;
                }
            }
        }
        app.set_sheet(0);
        app.global::<crate::ui::Device>().set_phone(true);
        app.global::<crate::ui::Commands>().set_settings_pane(1);
        app.set_sheet(16);
        crate::keys_tests::paint(&window);
        assert!(ElementHandle::find_by_element_id(&app, "IdleLockChoice::idle-option").next().is_none(), "a phone locks when it is left");
        Ok(())
    }
}
