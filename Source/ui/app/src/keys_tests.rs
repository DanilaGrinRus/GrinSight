//! The keyboard under a Cyrillic layout: Ctrl+V arrives as Ctrl+«м», and a
//! text field must still paste (and select, copy and cut).

use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Clipboard, Key, Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, SharedString};
use std::cell::RefCell;
use std::rc::Rc;

slint::slint! {
    #[edition = "1.19"]
    import { Field, TextBox } from "../ui/flows.slint";
    export component KeysProbe inherits Window {
        in-out property <string> plain;
        in-out property <string> secret;
        in-out property <string> large;
        VerticalLayout {
            a := Field { text <=> root.plain; }
            b := Field { secret: true; text <=> root.secret; }
            c := TextBox { text <=> root.large; box-height: 60px; }
        }
        public function focus-plain() { a.focus-it(); }
        public function focus-secret() { b.focus-it(); }
    }
}

/// A window with nothing behind it, for tests that only read what is shown.
pub(crate) struct Plain(pub Rc<MinimalSoftwareWindow>);

impl Platform for Plain {
    fn duration_since_start(&self) -> std::time::Duration {
        BEGAN.with(std::time::Instant::elapsed) + SKIPPED.with(std::cell::Cell::get)
    }
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

/// The platform of a test with one window. It holds the window itself, so a
/// test that never draws may drop what this returns.
pub(crate) fn window() -> Result<Rc<MinimalSoftwareWindow>, slint::platform::SetPlatformError> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Plain(window.clone())))?;
    Ok(window)
}

/// Lets time pass for a window made by [`window`], without waiting for it.
pub(crate) fn skip(time: std::time::Duration) {
    SKIPPED.with(|skipped| skipped.set(skipped.get() + time));
    slint::platform::update_timers_and_animations();
}

/// Draws the whole window at its present size. Timers and `changed` handlers
/// do not run here: a test that needs them calls `paint`.
pub(crate) fn draw(window: &MinimalSoftwareWindow) -> Vec<PremultipliedRgbaColor> {
    let size = window.size();
    let width = size.width as usize;
    let mut frame = vec![PremultipliedRgbaColor::default(); width.saturating_mul(size.height as usize)];
    window.request_redraw();
    window.draw_if_needed(|renderer| { renderer.render(&mut frame, width); });
    frame
}

/// Timers and `changed` handlers first, as in the event loop, then `draw`.
#[cfg(feature = "layout-audit")]
pub(crate) fn paint(window: &MinimalSoftwareWindow) {
    slint::platform::update_timers_and_animations();
    draw(window);
}

/// A window of its own for every component, as on a computer.
pub(crate) struct Windows;

impl Platform for Windows {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

thread_local! {
    /// The windows `Drawn` has made on this thread, oldest first.
    pub(crate) static MADE: RefCell<Vec<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(Vec::new()) };
}

/// Like `Windows`, and keeps every window it makes to draw it.
pub(crate) struct Drawn;

impl Platform for Drawn {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        MADE.with_borrow_mut(|made| made.push(window.clone()));
        Ok(window)
    }
}

pub(crate) struct WithClipboard {
    pub(crate) window: Rc<MinimalSoftwareWindow>,
    pub(crate) held: Rc<RefCell<String>>,
}

thread_local! {
    // time a test has let pass at once
    static SKIPPED: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
    static BEGAN: std::time::Instant = std::time::Instant::now();
}

impl Platform for WithClipboard {
    fn duration_since_start(&self) -> std::time::Duration {
        BEGAN.with(std::time::Instant::elapsed) + SKIPPED.with(std::cell::Cell::get)
    }
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if matches!(clipboard, Clipboard::DefaultClipboard) {
            *self.held.borrow_mut() = text.to_string();
        }
    }
    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        matches!(clipboard, Clipboard::DefaultClipboard).then(|| self.held.borrow().clone())
    }
}

fn press(window: &MinimalSoftwareWindow, text: &str) {
    let text = SharedString::from(text);
    window.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn with_control(window: &MinimalSoftwareWindow, text: &str) {
    let control = SharedString::from(Key::Control);
    window.window().dispatch_event(WindowEvent::KeyPressed { text: control.clone() });
    press(window, text);
    window.window().dispatch_event(WindowEvent::KeyReleased { text: control });
}

/// Ctrl+«м» pastes, Ctrl+«ф» selects all, Ctrl+«с» copies and Ctrl+«ч» cuts,
/// in either case of the letter; the Latin keys work as before. A password
/// field pastes but gives nothing away to the clipboard.
#[test]
fn the_cyrillic_layout_pastes_copies_and_cuts() -> Result<(), Box<dyn std::error::Error>> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let held = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(WithClipboard { window: window.clone(), held: held.clone() }))?;
    let probe = KeysProbe::new()?;
    window.set_size(PhysicalSize::new(600, 400));
    probe.show()?;

    // paste
    *held.borrow_mut() = "one two three".into();
    probe.invoke_focus_plain();
    with_control(&window, "м");
    assert_eq!(probe.get_plain(), "one two three");
    with_control(&window, "М");
    assert_eq!(probe.get_plain(), "one two threeone two three");
    with_control(&window, "v");
    assert_eq!(probe.get_plain(), "one two threeone two threeone two three");

    // select all, cut: the field is empty and the clipboard holds it
    *held.borrow_mut() = String::new();
    with_control(&window, "ф");
    with_control(&window, "ч");
    assert_eq!(probe.get_plain(), "");
    assert_eq!(held.borrow().as_str(), "one two threeone two threeone two three");

    // copy leaves the text where it is
    *held.borrow_mut() = "abc".into();
    with_control(&window, "м");
    *held.borrow_mut() = String::new();
    with_control(&window, "ф");
    with_control(&window, "с");
    assert_eq!(probe.get_plain(), "abc");
    assert_eq!(held.borrow().as_str(), "abc");

    // without Ctrl the letters are letters
    press(&window, "м");
    assert_eq!(probe.get_plain(), "м");

    // a password field: pasting works, copying and cutting give nothing
    *held.borrow_mut() = "pass phrase".into();
    probe.invoke_focus_secret();
    with_control(&window, "м");
    assert_eq!(probe.get_secret(), "pass phrase");
    *held.borrow_mut() = "untouched".into();
    with_control(&window, "ф");
    with_control(&window, "с");
    with_control(&window, "ч");
    assert_eq!(held.borrow().as_str(), "untouched");
    assert_eq!(probe.get_secret(), "pass phrase");
    Ok(())
}

/// "Paste" in the main line opens what was copied; a password never stays in
/// sight. The text asked for by "Copy the Slatepack" is on the clipboard at once.
#[test]
fn what_was_copied_opens_by_one_press_and_the_made_text_is_copied() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::App;
    use i_slint_backend_testing::ElementHandle;
    crate::package01_tests::own_process!("keys_tests::what_was_copied_opens_by_one_press_and_the_made_text_is_copied");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let held = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(WithClipboard { window: window.clone(), held: held.clone() }))?;
    let app = App::new()?;
    crate::set_language(&app, "en");
    app.global::<crate::ui::Settings>().set_rail_open(true);
    crate::live::wire_commands(&app);
    app.set_page(1);
    app.show()?;
    let commands = app.global::<crate::ui::Commands>();
    for (width, height) in [(360, 1400), (1280, 900)] {
        app.global::<crate::ui::Device>().set_phone(width == 360);
        window.set_size(PhysicalSize::new(width, height));
        let settle = || { slint::platform::update_timers_and_animations(); draw(&window); };
        settle();
        let paste = || -> Result<(), Box<dyn std::error::Error>> {
            let button = ElementHandle::find_by_element_id(&app, if width < 760 { "CommandRow::command-paste" } else { "CommandLine::line-paste" }).next().ok_or("no Paste")?;
            assert!(button.absolute_position().x + button.size().width <= width as f32, "{width}");
            button.invoke_accessible_default_action();
            Ok(())
        };
        *held.borrow_mut() = "correct horse battery staple".into();
        paste()?;
        assert_eq!((commands.get_text().as_str(), app.get_sheet()), ("", 0), "{width}: a password does not stay in the line");
        assert!(commands.get_picture_note().contains("not an address"));
        // what was pasted cannot be undone back, and undoing does no harm
        ElementHandle::find_by_accessible_label(&app, "Find or do")
            .find(|field| field.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::TextInput)).ok_or("no line")?
            .mock_single_click(slint::platform::PointerEventButton::Left);
        press(&window, "x");
        for _ in 0..3 { with_control(&window, "z"); }
        with_control(&window, "y");
        assert!(!commands.get_text().contains("horse"), "{width}");
        commands.set_text("".into());
        *held.borrow_mut() = String::new();
        paste()?;
        assert!(commands.get_picture_note().contains("Nothing is copied"), "{width}");
        *held.borrow_mut() = "grinsight:ask?v=1&id=0123456789abcdef&a=1500000000".into();
        paste()?;
        assert!(commands.get_open() && app.get_sheet() == 0 && !commands.get_text().is_empty(), "{width}: an ask is only named");
        *held.borrow_mut() = format!(" {}\n", crate::SAMPLE_ADDRESS);
        paste()?;
        assert_eq!((app.get_sheet(), commands.get_text().as_str(), commands.get_picture_note().as_str()), (1, "", ""), "{width}");
        settle();
        assert!(ElementHandle::find_by_accessible_label(&app, "Recipient's address")
            .chain(ElementHandle::find_by_accessible_label(&app, "Recipient's address (optional)"))
            .any(|field| field.accessible_value().as_deref() == Some(crate::SAMPLE_ADDRESS)), "{width}: the address is in the form");
        app.set_sheet(0);
        settle();
    }
    // a text only shown is not copied; one asked for is
    *held.borrow_mut() = "mine".into();
    for (copied, expected) in [(false, "mine"), (true, "BEGINSLATEPACK. abc. ENDSLATEPACK.")] {
        app.set_out_text("BEGINSLATEPACK. abc. ENDSLATEPACK.".into());
        app.set_out_copied(copied);
        app.set_sheet(2);
        slint::platform::update_timers_and_animations();
        draw(&window);
        assert_eq!(held.borrow().as_str(), expected);
        app.set_sheet(0);
        draw(&window);
    }
    Ok(())
}

/// O74: "Copy the words" puts the words on the clipboard as one line; the
/// clipboard is emptied later only if it still holds them, never when the
/// owner has put something else there meanwhile.
#[test]
fn the_copied_words_leave_by_themselves_after_a_minute() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("keys_tests::the_copied_words_leave_by_themselves_after_a_minute");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let held = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(WithClipboard { window: window.clone(), held: held.clone() }))?;
    let app = crate::ui::App::new()?;
    window.set_size(PhysicalSize::new(900, 700));
    app.show()?;
    let pass = |seconds: u64| {
        slint::platform::update_timers_and_animations();
        SKIPPED.with(|skipped| skipped.set(skipped.get() + std::time::Duration::from_secs(seconds)));
        slint::platform::update_timers_and_animations();
        slint::platform::update_timers_and_animations();
    };
    let line = "one two three four";
    app.set_words_line(line.into());
    assert!(app.invoke_copy_words());
    pass(55);
    assert_eq!(held.borrow().as_str(), line, "the minute is not over");
    pass(6);
    assert_eq!(held.borrow().as_str(), " ", "nobody has to press anything");
    // a second copy begins its minute anew
    assert!(app.invoke_copy_words());
    pass(40);
    assert!(app.invoke_copy_words());
    pass(40);
    assert_eq!(held.borrow().as_str(), line);
    pass(21);
    assert_eq!(held.borrow().as_str(), " ");
    // a clipboard that cannot be read is tried again
    assert!(app.invoke_copy_words());
    let kept = held.replace(String::new());
    pass(61);
    *held.borrow_mut() = kept;
    pass(6);
    assert_eq!(held.borrow().as_str(), " ", "the next try takes them away");
    Ok(())
}

#[test]
fn the_words_go_to_the_clipboard_and_are_taken_back() -> Result<(), Box<dyn std::error::Error>> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let held = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(WithClipboard { window: window.clone(), held: held.clone() }))?;
    let app = crate::ui::App::new()?;
    window.set_size(PhysicalSize::new(900, 700));
    app.show()?;
    let line = "one two three four";
    app.set_words_line(line.into());
    app.invoke_copy_words();
    assert_eq!(held.borrow().as_str(), line);
    app.invoke_clear_copied_words();
    assert_eq!(held.borrow().as_str(), " ", "the words are gone from the clipboard");
    // copied, then the owner copies something of their own: that stays
    app.invoke_copy_words();
    *held.borrow_mut() = "something else".into();
    app.invoke_clear_copied_words();
    assert_eq!(held.borrow().as_str(), "something else");
    // nothing copied: nothing is touched
    *held.borrow_mut() = "untouched".into();
    app.invoke_clear_copied_words();
    assert_eq!(held.borrow().as_str(), "untouched");
    // no words shown: nothing to copy
    app.set_words_line("".into());
    app.invoke_copy_words();
    app.invoke_clear_copied_words();
    assert_eq!(held.borrow().as_str(), "untouched");
    // A failed protected copy never falls back to Slint, and an earlier
    // successful copy still has its own cleanup pending.
    app.set_words_line(line.into());
    assert!(app.invoke_copy_words());
    app.on_put_secret(|_| false);
    app.set_words_line("second fixture".into());
    assert!(!app.invoke_copy_words());
    assert_eq!(held.borrow().as_str(), line);
    app.invoke_clear_copied_words();
    assert_eq!(held.borrow().as_str(), " ");
    // a clipboard that cannot be read says nothing about the words: they are
    // not forgotten, and the next try takes them away
    app.on_put_secret({
        let held = held.clone();
        move |text| { *held.borrow_mut() = text.to_string(); true }
    });
    assert!(app.invoke_copy_words());
    let kept = held.replace(String::new());
    app.invoke_clear_copied_words();
    *held.borrow_mut() = kept;
    app.invoke_clear_copied_words();
    assert_eq!(held.borrow().as_str(), " ", "the second try takes them away");
    app.on_put_secret(|_| true);
    app.global::<crate::ui::Device>().set_phone(true);
    assert!(!app.invoke_copy_words());
    Ok(())
}
