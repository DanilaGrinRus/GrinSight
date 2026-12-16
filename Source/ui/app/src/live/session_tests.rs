use super::*;

#[test]
fn diagnostic_reads_distinguish_empty_lists_failed_reads_and_a_locked_wallet() {
    fn read(host: bool, history: Result<Value, CallError>, contacts: Result<Value, CallError>) -> crate::sync::Facts {
        gather_from(None, None, false, |method, _| match method {
            "host.status" if host => Ok(json!({})),
            "paycore.contacts.list" => contacts.clone(),
            "paycore.history" => history.clone(),
            _ => Err(CallError::Gone),
        }).sync
    }
    let facts = read(true, Ok(json!({"sends":[]})), Ok(json!({"contacts":[]})));
    assert_eq!((facts.history_read, facts.contacts_read), (Some(true), Some(true)));
    let facts = read(true, Err(CallError::Timeout), Ok(json!({"contacts":null})));
    assert_eq!((facts.history_read, facts.contacts_read), (Some(false), Some(false)));
    for reason in ["locked", "busy"] {
        let err = CallError::Rpc { code: -1, name: reason.into(), message: String::new() };
        let facts = read(true, Err(err.clone()), Err(err));
        assert_eq!((facts.history_read, facts.contacts_read), (None, None));
    }
    let facts = read(false, Err(CallError::Gone), Err(CallError::Timeout));
    assert_eq!((facts.history_read, facts.contacts_read), (None, None));
}

#[test]
fn diagnostic_commands_ignore_input_and_waits_and_discard_error_text() {
    use crate::sync::Kind::{MessageSend, PaymentCommand};
    let rpc = |name: &str, message: &str| -> Result<(), CallError> {
        Err(CallError::Rpc { code: -1, name: name.into(), message: message.into() })
    };
    for kind in [MessageSend, PaymentCommand] {
        for normal in ["invalid_params", "locked", "insufficient_funds", "busy", "send_quote_changed", "transport_starting"] {
            assert_eq!(command_failed(kind, &rpc(normal, "ignored")), None);
        }
        assert_eq!(command_failed(kind, &rpc("storage", "private details")), Some(true));
        assert_eq!(command_failed(kind, &Err::<(), _>(CallError::Timeout)), Some(true));
        assert_eq!(command_failed(kind, &Ok(())), Some(false));
    }
    assert_eq!(command_failed(MessageSend, &rpc("refused", "reserved contact comparison message")), None);
    assert_eq!(command_failed(MessageSend, &rpc("refused", "the transport cannot seal now")), Some(true));
}

#[test]
fn diagnostic_journal_starts_empty_after_lock() {
    with(|f| f.journal.operation(123, crate::sync::Kind::PaymentCommand, true));
    assert_eq!(with(|f| f.journal.active_count()), 1);
    end_session(None);
    assert_eq!(with(|f| f.journal.len()), 0);
}

#[test]
fn old_answer_cannot_update_a_reopened_window() {
    let shown = Arc::new(AtomicBool::new(false));
    let marker = shown.clone();
    let late = scoped_callback(move |()| marker.store(true, Ordering::SeqCst));
    end_session(None); // Leave, even when the host lock receipt is unavailable.
    let attempted = std::cell::Cell::new(false);
    let failed = enter_after_lock(true, || Err("lock unavailable"), || { attempted.set(true); Ok(()) });
    assert_eq!(failed, Err("lock unavailable"));
    assert!(!attempted.get());
    let next = enter_after_lock(true, || Ok::<_, &str>(()), || { attempted.set(true); Ok(()) });
    assert!(next.is_ok() && attempted.get());
    end_session(None); // The replacement session.
    late(());
    assert!(!shown.load(Ordering::SeqCst));
    scoped_callback(|()| shown.store(true, Ordering::SeqCst))(());
    assert!(shown.load(Ordering::SeqCst));
}

// SECURITY PROBE (audit 16.12.2026): probes of the window that need the
// inside of `live`: a stage with every window on a surface of its own, a
// clipboard, a queue standing in for the event loop, and a fake wallet
// process on two pipes. They print what happens; they repair nothing.
#[cfg(feature = "layout-audit")]
mod sec_probe {
    use super::*;
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
    use slint::platform::{Clipboard, EventLoopProxy, Platform, WindowAdapter};
    use slint::{ComponentHandle, EventLoopError, PhysicalSize};
    use std::cell::RefCell;
    use std::io::{BufRead, Write};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::rc::Rc;

    type Res = Result<(), Box<dyn std::error::Error>>;
    type Jobs = Arc<Mutex<std::collections::VecDeque<Box<dyn FnOnce() + Send>>>>;
    type Log = Arc<Mutex<Vec<String>>>;

    const KEY: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
    const OTHER: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
    const THIRD: &str = "npub1lycg5qvjtrp3qjf5f7zl382j9x6nrjz9sdhenvyxq8c3808qxmus6gq266";

    struct Stage {
        windows: Rc<RefCell<Vec<Rc<MinimalSoftwareWindow>>>>,
        clipboard: Rc<RefCell<String>>,
        jobs: Jobs,
    }

    struct StagePlatform {
        windows: Rc<RefCell<Vec<Rc<MinimalSoftwareWindow>>>>,
        clipboard: Rc<RefCell<String>>,
        jobs: Jobs,
    }

    impl Platform for StagePlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            self.windows.borrow_mut().push(window.clone());
            Ok(window)
        }
        fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
            if matches!(clipboard, Clipboard::DefaultClipboard) {
                *self.clipboard.borrow_mut() = text.to_string();
            }
        }
        fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
            matches!(clipboard, Clipboard::DefaultClipboard).then(|| self.clipboard.borrow().clone())
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            Some(Box::new(Proxy(self.jobs.clone())))
        }
    }

    struct Proxy(Jobs);

    impl EventLoopProxy for Proxy {
        fn quit_event_loop(&self) -> Result<(), EventLoopError> {
            Ok(())
        }
        fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
            self.0.lock().map_err(|_| EventLoopError::EventLoopTerminated)?.push_back(event);
            Ok(())
        }
    }

    impl Stage {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let stage = Stage { windows: Rc::default(), clipboard: Rc::default(), jobs: Jobs::default() };
            slint::platform::set_platform(Box::new(StagePlatform {
                windows: stage.windows.clone(),
                clipboard: stage.clipboard.clone(),
                jobs: stage.jobs.clone(),
            }))?;
            Ok(stage)
        }

        /// Timers and `changed` handlers, then every window drawn.
        fn paint(&self, width: u32, height: u32) {
            slint::platform::update_timers_and_animations();
            let windows: Vec<_> = self.windows.borrow().clone();
            for window in windows {
                window.set_size(PhysicalSize::new(width, height));
                let mut frame = vec![PremultipliedRgbaColor::default(); (width as usize).saturating_mul(height as usize)];
                window.request_redraw();
                window.draw_if_needed(|renderer| {
                    renderer.render(&mut frame, width as usize);
                });
            }
        }

        /// What the worker threads handed to the window's thread.
        fn pump(&self) {
            let jobs: Vec<Box<dyn FnOnce() + Send>> = match self.jobs.lock() {
                Ok(mut queue) => queue.drain(..).collect(),
                Err(_) => Vec::new(),
            };
            for job in jobs {
                job();
            }
            slint::platform::update_timers_and_animations();
        }

        fn pump_until(&self, limit: Duration, done: impl Fn() -> bool) -> bool {
            let started = Instant::now();
            loop {
                self.pump();
                if done() {
                    return true;
                }
                if started.elapsed() > limit {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn clip(&self) -> String {
            self.clipboard.borrow().clone()
        }
    }

    /// The lines of a probe that runs in a process of its own (its output
    /// is not seen): printed and written to a file in out/sec.
    struct Out(RefCell<std::fs::File>);

    impl Out {
        fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
            Ok(Out(RefCell::new(std::fs::File::create(format!("C:/DHW/GrinSight/out/sec/{name}"))?)))
        }
        fn line(&self, line: String) {
            println!("{line}");
            let _ = writeln!(self.0.borrow_mut(), "{line}");
        }
    }

    macro_rules! say {
        ($out:expr, $($arg:tt)*) => { $out.line(format!($($arg)*)) };
    }

    fn press(app: &impl ComponentHandle, label: &str) -> bool {
        let found = ElementHandle::find_by_accessible_label(app, label)
            .find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::RadioButton | AccessibleRole::Checkbox)));
        match found {
            Some(button) => {
                button.invoke_accessible_default_action();
                true
            }
            None => false,
        }
    }

    fn drawn(app: &impl ComponentHandle, label: &str) -> usize {
        ElementHandle::find_by_accessible_label(app, label).count()
    }

    fn input(app: &impl ComponentHandle, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(app, label).find(|e| e.accessible_role() == Some(AccessibleRole::TextInput))
    }

    fn words() -> Vec<String> {
        (1..=24).map(|n| format!("probeword{n:02}")).collect()
    }

    fn shared(words: &[String]) -> slint::ModelRc<SharedString> {
        model(words.iter().map(SharedString::from).collect())
    }

    fn rec(name: &str, glaux: bool) -> ContactRec {
        ContactRec {
            key: name.into(), npub: String::new(), shown: name.into(), raw_name: name.into(),
            glaux, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false,
            phrase: contact_phrase::Phrase::Unavailable,
        }
    }

    /// A wallet process that is not one: it writes down what it was asked
    /// (never a secret value) and answers what `answer` says, after a wait.
    fn fake_host(
        answer: impl Fn(usize, &str, &Value) -> (Duration, Result<Value, (i64, &'static str)>) + Send + 'static,
    ) -> Result<(Arc<Client>, Log), Box<dyn std::error::Error>> {
        let (to_host_r, to_host_w) = std::io::pipe()?;
        let (from_host_r, mut from_host_w) = std::io::pipe()?;
        let log = Log::default();
        let seen = log.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            let mut lines = std::io::BufReader::new(to_host_r);
            let mut line = Vec::new();
            let mut number = 0usize;
            while lines.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                if let Ok(request) = serde_json::from_slice::<Value>(&line) {
                    let method = request.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
                    let params = request.get("params").cloned().unwrap_or(Value::Null);
                    let (wait, out) = answer(number, &method, &params);
                    number = number.saturating_add(1);
                    let got = started.elapsed().as_millis();
                    std::thread::sleep(wait);
                    let detail = match method.as_str() {
                        "paycore.contacts.add" => format!(" name={}", params.get("name").and_then(Value::as_str).unwrap_or("-")),
                        "paycore.messages.send" => format!(" text={:?}", params.get("text").and_then(Value::as_str).unwrap_or("-")),
                        "host.identity.import" | "host.book.open" => format!(
                            " (parameters named: {})",
                            params.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>().join(",")).unwrap_or_default()
                        ),
                        _ => String::new(),
                    };
                    let said = match &out { Ok(_) => "ok".to_owned(), Err((code, name)) => format!("error {name} ({code})") };
                    if let Ok(mut log) = seen.lock() {
                        log.push(format!("{method}{detail} [came {got} ms, done {} ms] -> {said}", started.elapsed().as_millis()));
                    }
                    let id = request.get("id").cloned().unwrap_or(Value::Null);
                    let reply = match out {
                        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                        Err((code, name)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": name, "data": {"name": name}}}),
                    };
                    let _ = writeln!(from_host_w, "{reply}");
                    let _ = from_host_w.flush();
                }
                line.clear();
            }
        });
        let client = Client::start(Box::new(from_host_r), Box::new(to_host_w), Box::new(|_| {}));
        Ok((client, log))
    }

    fn of(log: &Log, part: &str) -> Vec<String> {
        log.lock().map(|l| l.iter().filter(|line| line.contains(part)).cloned().collect()).unwrap_or_default()
    }

    /// What `suspend_android_window` (live.rs:932-947) decides, line for
    /// line. The function itself exists on Android only.
    fn suspend_decision(app: &App) -> &'static str {
        if app.get_page() == 0 && !app.get_opening_loading() {
            if app.get_busy() && !app.get_opening_elapsed().is_empty() {
                return "page 0: only cancel_opening()";
            }
            return "page 0: returns, nothing done";
        }
        if !matches!(app.get_page(), 1 | 4 | 5) && !app.get_opening_loading() {
            return "RETURNS: leave() is not called, nothing is closed";
        }
        "calls leave(): the wallet is locked"
    }

    // SECURITY PROBE (audit 16.12.2026), report-23 A1: which pages with the
    // wallet's words does the Android pause leave open. The pause function is
    // compiled for Android only, so its decision is repeated here line for
    // line against the real pages; the words are put on the page by the
    // product's own `show_backup`.
    #[test]
    fn sec_probe_android_pause_and_the_pages_with_words() -> Res {
        // one process a probe: a platform with an event-loop queue is set once per process
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::sec_probe_android_pause_and_the_pages_with_words")? {
            return Ok(());
        }
        let out = Out::new("probe-ui-pause.txt")?;
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Device>().set_phone(true);
        app.global::<crate::ui::Theme>().set_flow(false);
        wallet_open::wire_create(&app);
        app.show()?;
        let source = include_str!("../live.rs");
        say!(out, 
            "PROBE pause: live.rs has the line `if !matches!(app.get_page(), 1 | 4 | 5) && !app.get_opening_loading() {{ return; }}`: {}; the function is compiled here: {}",
            source.contains("if !matches!(app.get_page(), 1 | 4 | 5) && !app.get_opening_loading() { return; }"),
            cfg!(target_os = "android")
        );
        let words = words();
        let on_screen = |app: &App| words.iter().filter(|w| drawn(app, w) > 0).count();

        app.invoke_go_create();
        stage.paint(360, 1600);
        say!(out, 
            "PROBE pause: new wallet, the form of its password: page={} step={} secret-on-screen={} -> {}",
            app.get_page(), app.get_create_step(), app.get_secret_on_screen(), suspend_decision(&app)
        );

        wallet_open::show_backup(&app, Zeroizing::new(words.join(" ")), Zeroizing::new("probe-password".to_owned()));
        stage.paint(360, 1600);
        let before = on_screen(&app);
        let decision = suspend_decision(&app);
        // the pause would run here; by its own lines it returns
        stage.paint(360, 1600);
        let (phrase, password) = with(|f| (f.phrase.len(), f.backup_password.len()));
        say!(out, 
            "PROBE pause: the words of a new wallet: page={} step={} words drawn before the pause={before} of 24 -> {decision}",
            app.get_page(), app.get_create_step()
        );
        say!(out, 
            "PROBE pause: after it: page={} words in the window's model={} words-line chars={} words drawn={} of 24; kept by the program: the phrase {} chars, the wallet password {} chars; secret-on-screen={}",
            app.get_page(), slint::Model::row_count(&app.get_words()), app.get_words_line().len(), on_screen(&app), phrase, password, app.get_secret_on_screen()
        );

        app.invoke_back_to_login();
        app.invoke_go_restore();
        stage.paint(360, 1600);
        say!(out, 
            "PROBE pause: restoring from the words: page={} secret-on-screen={} -> {}",
            app.get_page(), app.get_secret_on_screen(), suspend_decision(&app)
        );
        for (page, sheet, what) in [
            (1, 8, "the sheet of the words"),
            (1, 25, "the sheet of the message key (nsec)"),
            (1, 26, "the sheet that takes a message key"),
            (1, 7, "the security sheet (asks the password for the words)"),
            (4, 8, "the sheet of the words over a conversation"),
            (5, 8, "the sheet of the words over all payments"),
        ] {
            app.set_page(page);
            app.set_sheet(sheet);
            say!(out, "PROBE pause: {what}: page={page} sheet={sheet} secret-on-screen={} -> {}", app.get_secret_on_screen(), suspend_decision(&app));
        }
        say!(out, "PROBE pause: the small window of a new wallet is offered on this system: {} (on Android: false, new_wallet.rs `offered`)", new_wallet::offered());
        app.hide()?;
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026), report-28 A2: the words copied to
    // the clipboard, and what empties it: closing the sheet, the steps of the
    // main window's close handler (lib.rs:1755-1763, without the timed exit),
    // the end of the session, the small window of a new wallet.
    #[test]
    fn sec_probe_copied_words_and_what_empties_the_clipboard() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::sec_probe_copied_words_and_what_empties_the_clipboard")? {
            return Ok(());
        }
        let out = Out::new("probe-ui-clipboard.txt")?;
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        app.set_live(true);
        more::wire_more(&app);
        new_wallet::wire(&app);
        app.show()?;
        let words = words();
        let line = words.join(" ");
        let held = |stage: &Stage| {
            let clip = stage.clip();
            if clip == line { "THE 24 WORDS".to_owned() } else { format!("{clip:?}") }
        };
        let copy = |stage: &Stage| {
            *stage.clipboard.borrow_mut() = String::new();
            app.set_sheet(0);
            stage.paint(1100, 760);
            app.set_page(1);
            app.set_words(shared(&words));
            app.set_words_line(line.as_str().into());
            app.set_sheet(8);
            stage.paint(1100, 760);
            press(&app, "Copy the words")
        };

        say!(out, "PROBE clipboard: «Copy the words» pressed on the sheet of the words: {}; clipboard = {}", copy(&stage), held(&stage));
        let closed = press(&app, "Close");
        stage.paint(1100, 760);
        say!(out, 
            "PROBE clipboard: sheet closed by its button ({closed}): sheet={} words-line empty={} ; clipboard = {}",
            app.get_sheet(), app.get_words_line().is_empty(), held(&stage)
        );

        say!(out, "PROBE clipboard: copied again: {}; clipboard = {}", copy(&stage), held(&stage));
        // the close handler of the main window, lib.rs:1755-1763
        app.global::<crate::ui::ReleaseNews>().invoke_update_cancel();
        apart::close_all();
        // end_within(CLOSE_GRACE) is left out: it ends the process in 12 s
        say!(out, "PROBE clipboard: after the steps of the close handler (update_cancel, apart::close_all): clipboard = {}", held(&stage));
        app.hide()?;
        // what `Drop for Live` does when the event loop has ended
        connection::leave(None);
        end_session(None);
        say!(out, "PROBE clipboard: after hide() and the steps of Drop for Live (connection::leave, end_session(None)): clipboard = {}", held(&stage));

        app.show()?;
        say!(out, "PROBE clipboard: window shown again, copied again: {}; clipboard = {}", copy(&stage), held(&stage));
        end_session(Some(&app));
        stage.paint(1100, 760);
        say!(out, "PROBE clipboard: after end_session(Some(app)) alone: clipboard = {}", held(&stage));

        app.set_sheet(0);
        app.set_words(model(Vec::new()));
        app.set_words_line(SharedString::new());
        *stage.clipboard.borrow_mut() = String::new();
        new_wallet::open(&app);
        let new = app.global::<crate::ui::NewWallet>();
        new.set_line(line.as_str().into());
        new.set_words(shared(&words));
        new.set_step(1);
        stage.paint(1100, 760);
        say!(out, "PROBE clipboard: small window of a new wallet, «Copy the words» pressed: {}; clipboard = {}", press(&app, "Copy the words"), held(&stage));
        let written = press(&app, "I wrote them down");
        stage.paint(1100, 760);
        say!(out, "PROBE clipboard: «I wrote them down» ({written}), step={}: clipboard = {}", new.get_step(), held(&stage));
        new_wallet::close(&app);
        stage.paint(1100, 760);
        say!(out, "PROBE clipboard: the small window closed (new_wallet::close), open={}: clipboard = {}", new.get_open(), held(&stage));

        app.invoke_clear_copied_words();
        say!(out, "PROBE clipboard: control, clear-copied-words called by hand: clipboard = {}", held(&stage));
        app.hide()?;
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026), report-29 A1 and A2: the small
    // window of a new wallet after «I wrote them down»: what «Show the words
    // again» shows, and whether the two passwords are still in the window.
    // The making of the wallet itself needs a wallet process, so `make` is a
    // stand-in that does what the product does on success (new_wallet.rs:
    // 136-146); `written`, `copy-words` and `cancel` are the product's.
    #[test]
    fn sec_probe_new_wallet_window_after_the_words() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::sec_probe_new_wallet_window_after_the_words")? {
            return Ok(());
        }
        let out = Out::new("probe-ui-new-wallet.txt")?;
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        app.set_live(true);
        more::wire_more(&app);
        new_wallet::wire(&app);
        app.show()?;
        let new = app.global::<crate::ui::NewWallet>();
        let words = words();
        let got = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
        let seen = got.clone();
        let weak = app.as_weak();
        let given = words.clone();
        new.on_make(move |_, first, second, _, _| {
            seen.borrow_mut().push((first.to_string(), second.to_string()));
            let Some(app) = weak.upgrade() else { return };
            let window = app.global::<crate::ui::NewWallet>();
            window.set_line(given.join(" ").into());
            window.set_words(shared(&given));
            window.set_ask(model(vec![3, 11, 20]));
            window.set_step(1);
        });
        new_wallet::open(&app);
        stage.paint(1100, 760);
        let typed = "probe-pass-not-a-wallet";
        for label in ["Password", "The password again"] {
            match input(&app, label) {
                Some(field) => field.set_accessible_value(typed),
                None => say!(out, "PROBE new wallet: no field {label:?}"),
            }
        }
        stage.paint(1100, 760);
        let made = press(&app, "Make the wallet");
        stage.paint(1100, 760);
        let on_screen = |app: &App| words.iter().filter(|w| drawn(app, w) > 0).count();
        say!(out, 
            "PROBE new wallet: «Make the wallet» pressed ({made}): the window gave make() the typed password twice: {}; step={} words drawn={} of 24",
            got.borrow().last().is_some_and(|(a, b)| a == typed && b == typed), new.get_step(), on_screen(&app)
        );
        let written = press(&app, "I wrote them down");
        stage.paint(1100, 760);
        say!(out, 
            "PROBE new wallet: «I wrote them down» ({written}): step={} words in the model={} line chars={}",
            new.get_step(), slint::Model::row_count(&new.get_words()), new.get_line().len()
        );
        let again = press(&app, "Show the words again");
        stage.paint(1100, 760);
        *stage.clipboard.borrow_mut() = "untouched".into();
        let copied = press(&app, "Copy the words");
        say!(out, 
            "PROBE new wallet: «Show the words again» ({again}): step={} words in the model={} words drawn={} of 24; «I wrote them down» is offered again: {}; «Copy the words» ({copied}) leaves the clipboard = {:?}",
            new.get_step(), slint::Model::row_count(&new.get_words()), on_screen(&app), drawn(&app, "I wrote them down") > 0, stage.clip()
        );
        // The passwords are private properties of the sheet. They are read
        // here the only way the window itself reads them: the form of step 0
        // is shown again (by the probe) and its button pressed.
        for step in [2, 3] {
            new.set_step(step);
            stage.paint(1100, 760);
        }
        let before = got.borrow().len();
        new.set_step(0);
        stage.paint(1100, 760);
        let enabled = ElementHandle::find_by_accessible_label(&app, "Make the wallet").find_map(|e| e.accessible_enabled());
        let pressed = press(&app, "Make the wallet");
        let still = {
            let calls = got.borrow();
            calls.len() > before && calls.last().is_some_and(|(a, b)| a == typed && b == typed)
        };
        say!(out, 
            "PROBE new wallet: after steps 1, 2 and 3 the form is shown again by the probe: its button is enabled={enabled:?} (it is enabled only while both passwords are non-empty), pressed={pressed}; make() got the password typed at the start, twice: {still}"
        );
        // the product's own way out
        new.set_step(0);
        stage.paint(1100, 760);
        new.invoke_cancel();
        say!(out, "PROBE new wallet: cancel(): open={}", new.get_open());
        app.hide()?;
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026), report-23 A2: a sealed book with a
    // message key and contacts, brought in with the wallet's password; the
    // wallet process refuses the second contact. What the process was asked,
    // in order, and what the window says. Second case: a card marked `self`
    // that is not the owner's, and 500 more.
    #[test]
    fn sec_probe_book_import_replaces_the_key_before_the_contacts() -> Res {
        // one process a probe: a platform with an event-loop queue is set once per process
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::sec_probe_book_import_replaces_the_key_before_the_contacts")? {
            return Ok(());
        }
        let out = Out::new("probe-ui-book.txt")?;
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        book::wire(&app);
        let card = |name: &str, key: &str| crate::contact_card::card_text(name, key, "", false).ok_or("card");
        let mine = card("Owner", KEY)?;
        let friend = card("Friend", OTHER)?;
        let third = card("Third", THIRD)?;
        let cases = [
            ("the second contact is refused", format!("grinsight-book 1\nkey nsec1fixture\nself {mine}\n{friend}\n{third}\n")),
            ("a foreign card marked self and 500 more", format!("grinsight-book 1\nkey nsec1fixture\nself {friend}\n{}", format!("{third}\n").repeat(500))),
        ];
        for (what, plain) in cases {
            let (client, log) = fake_host(move |_, method, params| {
                let out = match method {
                    "host.book.open" => Ok(json!({ "text": plain })),
                    "host.identity.import" => Ok(json!({ "npub": KEY })),
                    "paycore.contacts.add" if params.get("name").and_then(Value::as_str) == Some("Third") => Err((-32013, "conflict")),
                    "paycore.contacts.add" => Ok(json!({ "added": true })),
                    _ => Err((-32601, "method_not_found")),
                };
                (Duration::ZERO, out)
            })?;
            with(|f| {
                f.testnet = Some(false);
                f.client = Some(client.clone());
            });
            app.set_contact_book_note(SharedString::new());
            app.invoke_contacts_add_book("grinsight-book-sealed 1\nsealed-piece\n".into(), "password of the file".into(), "password of the wallet".into(), false);
            let started = app.get_contact_book_busy();
            let ended = stage.pump_until(Duration::from_secs(20), || !app.get_contact_book_busy());
            std::thread::sleep(Duration::from_millis(300));
            stage.pump();
            say!(out, "PROBE book [{what}]: import started={started} ended={ended}");
            for (n, line) in log.lock().map_err(|_| "log")?.iter().filter(|l| !l.contains("method_not_found")).enumerate() {
                say!(out, "PROBE book [{what}]: request {}: {line}", n.saturating_add(1));
            }
            say!(out, 
                "PROBE book [{what}]: the window: good={} note={:?}; the note names the message key: {}",
                app.get_contact_book_good(), app.get_contact_book_note().as_str(),
                app.get_contact_book_note().to_lowercase().contains("key")
            );
            say!(out, 
                "PROBE book [{what}]: requests that change the message key after the first one (a way back to the old key): {}; other requests after the failure: {:?}",
                of(&log, "host.identity.").len().saturating_sub(1),
                log.lock().map_err(|_| "log")?.iter().skip_while(|l| !l.contains("host.identity.import")).skip(1)
                    .filter(|l| !l.contains("paycore.contacts.add")).map(|l| l.split(' ').next().unwrap_or("").to_owned()).collect::<Vec<_>>()
            );
            with(|f| f.client = None);
        }
        end_session(Some(&app));
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026), report-30 A4: a chat message whose
    // answer does not come within the wait (10 s): what the window says,
    // whether the draft stays, and what the wallet process has carried out
    // after the owner presses «Send» again.
    #[test]
    fn sec_probe_chat_message_sent_twice_after_a_late_answer() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::sec_probe_chat_message_sent_twice_after_a_late_answer")? {
            return Ok(());
        }
        let out = Out::new("probe-ui-chat.txt")?;
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        more::wire_more(&app);
        app.show()?;
        apply(&app, View { contacts_known: true, contacts: vec![rec("Alice", false)], npub: Some(KEY.into()), testnet: Some(false), ..Default::default() });
        let (client, log) = fake_host(|_, method, _| match method {
            "paycore.messages.send" => (Duration::ZERO, Ok(json!({ "sent": true }))),
            // the refresh of the window must go on seeing the message key
            "paycore.identity.get" => (Duration::ZERO, Ok(json!({ "npub": KEY }))),
            // the process is busy with something else for 11.5 s
            "probe.busy" => (Duration::from_millis(11_500), Ok(json!({}))),
            _ => (Duration::ZERO, Err((-32601, "method_not_found"))),
        })?;
        with(|f| f.client = Some(client.clone()));
        app.invoke_open_chat(0);
        stage.paint(1100, 760);
        say!(out, "PROBE chat: conversation open: page={} key={:?} can-write={}", app.get_page(), app.get_chat_key().as_str(), app.get_chat_can_write());
        let text = "probe: pay me back 5 GRIN";
        // the reading of the wallet that opening a conversation starts
        stage.pump_until(Duration::from_secs(5), || of(&log, "host.chat_requests").len() > 0);
        std::thread::sleep(Duration::from_millis(200));
        for _ in 0..3 {
            stage.pump();
            stage.paint(1100, 760);
        }
        let field = input(&app, "Message");
        if let Some(field) = &field {
            field.set_accessible_value(text);
        }
        for _ in 0..3 {
            stage.paint(1100, 760);
        }
        let roles = |label: &str| ElementHandle::find_by_accessible_label(&app, label).map(|e| format!("{:?}", e.accessible_role())).collect::<Vec<_>>();
        say!(out, "PROBE chat: typed; the field holds {:?}", input(&app, "Message").and_then(|f| f.accessible_value()).map(|v| v.to_string()));
        let busy_client = client.clone();
        let slow = std::thread::spawn(move || busy_client.call("probe.busy", json!({}), Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(300));
        let pressed = press(&app, "Send");
        if !pressed {
            app.invoke_chat_send(text.into());
        }
        say!(out, "PROBE chat: «Send» pressed in the window: {pressed} (field found: {}); busy={}", field.is_some(), app.get_chat_busy());
        let ended = stage.pump_until(Duration::from_secs(14), || !app.get_chat_busy());
        stage.paint(1100, 760);
        let draft = input(&app, "Message").and_then(|f| f.accessible_value()).map(|v| v.to_string()).unwrap_or_default();
        say!(out, 
            "PROBE chat: first send ended={ended}: the window says {:?}; the draft still in the field: {:?}",
            app.get_chat_error().as_str(), draft
        );
        say!(out, "PROBE chat: before the second «Send»: page={} sheet={} key={:?} conversation kept by the program={:?} busy={}; elements named Send: {:?}, named Message: {:?}, named Alice: {:?}; private-screen={} window visible={} error text drawn={} can-write={} identity-made={}", app.get_page(), app.get_sheet(), app.get_chat_key().as_str(), with(|f| f.chat.clone()), app.get_chat_busy(), roles("Send"), roles("Message"), roles("Alice"), app.get_private_screen(), app.window().is_visible(), drawn(&app, app.get_chat_error().as_str()), app.get_chat_can_write(), app.get_identity_made());
        let again = press(&app, "Send");
        if !again {
            app.invoke_chat_send(text.into());
        }
        say!(out, "PROBE chat: second «Send» pressed in the window: {again}; busy={}", app.get_chat_busy());
        let ended = stage.pump_until(Duration::from_secs(14), || !app.get_chat_busy());
        stage.paint(1100, 760);
        stage.paint(1100, 760);
        let _ = slow.join();
        std::thread::sleep(Duration::from_millis(300));
        stage.paint(1100, 760);
        let draft = input(&app, "Message").and_then(|f| f.accessible_value()).map(|v| v.to_string()).unwrap_or_default();
        say!(out, 
            "PROBE chat: second «Send» ({again}) ended={ended}: the window says {:?}; the draft now: {:?}",
            app.get_chat_error().as_str(), draft
        );
        let sends = of(&log, "paycore.messages.send");
        say!(out, "PROBE chat: the wallet process carried out paycore.messages.send {} time(s):", sends.len());
        for line in sends {
            say!(out, "PROBE chat:   {line}");
        }
        with(|f| f.client = None);
        end_session(Some(&app));
        app.hide()?;
        Ok(())
    }

    fn panic_words(out: std::thread::Result<()>) -> String {
        match out {
            Ok(()) => "no panic".to_owned(),
            Err(why) => format!(
                "PANIC: {}",
                why.downcast_ref::<String>().cloned().or_else(|| why.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_else(|| "(no words)".into())
            ),
        }
    }

    // SECURITY PROBE (audit 16.12.2026): can Slint call the handlers that
    // take the wallet's state (card_ui.rs:6 contact-card-link; live.rs Files
    // list/load/save) while the state is held by `with`? The owner's card is
    // on the screen (its link is a binding that calls contact-card-link) and
    // the wallet is refreshed (`apply`, whose `with` at apply_view.rs:280
    // sets properties while holding the state). First with the product's
    // handler (a second taking of the state is a panic), then with a counting
    // handler that says when Slint called it and whether the state was held.
    #[test]
    fn sec_probe_state_is_not_asked_twice_while_the_window_is_refreshed() -> Res {
        // one process a probe: a platform with an event-loop queue is set once per process
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::sec_probe_state_is_not_asked_twice_while_the_window_is_refreshed")? {
            return Ok(());
        }
        let out = Out::new("probe-ui-state.txt")?;
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        app.set_live(true);
        more::wire_more(&app); // wire_qr -> card_ui::wire_owner: the product's contact-card-link
        wire_files(&app);
        app.show()?;
        let view = |n: u8| View {
            contacts_known: true,
            contacts: (0..=n % 3).map(|i| rec(&format!("Contact{i}"), i == 1)).collect(),
            npub: Some(if n % 2 == 0 { KEY } else { OTHER }.into()),
            address: Some(fly_safe_display::address_of_key(&[n.saturating_add(1); 32], false)),
            testnet: Some(n % 4 < 2),
            history_loaded: true,
            ..Default::default()
        };
        let held = || FLOW.with(|flow| flow.try_borrow_mut().is_err());

        // 1. the product's handler
        let caught = catch_unwind(AssertUnwindSafe(|| {
            apply(&app, view(0));
            for sheet in [23, 27, 23] {
                app.set_sheet(sheet);
                stage.paint(1100, 900);
                for n in 0..6u8 {
                    apply(&app, view(n));
                    stage.paint(1100, 900);
                }
            }
        }));
        say!(out, 
            "PROBE state: the product's handlers, the owner's card (sheets 23 and 27) drawn, 18 refreshes with a new key, address and network each: {}",
            panic_words(caught)
        );

        // 2. a counting handler in place of the product's
        let calls = Rc::new(RefCell::new((0usize, 0usize)));
        let count = calls.clone();
        app.on_contact_card_link(move |_, key, _| {
            let mut c = count.borrow_mut();
            c.0 = c.0.saturating_add(1);
            if FLOW.with(|flow| flow.try_borrow_mut().is_err()) {
                c.1 = c.1.saturating_add(1);
            }
            format!("grinsight:probe?{key}").into()
        });
        app.set_sheet(23);
        stage.paint(1100, 900);
        let at = |calls: &Rc<RefCell<(usize, usize)>>| *calls.borrow();
        let mut during_apply = 0usize;
        let mut during_paint = 0usize;
        for n in 0..6u8 {
            let before = at(&calls).0;
            apply(&app, view(n));
            let mid = at(&calls).0;
            stage.paint(1100, 900);
            during_apply = during_apply.saturating_add(mid.saturating_sub(before));
            during_paint = during_paint.saturating_add(at(&calls).0.saturating_sub(mid));
        }
        say!(out, 
            "PROBE state: counting handler, 6 refreshes with the card drawn: Slint called contact-card-link {during_apply} time(s) inside apply() and {during_paint} time(s) while drawing; calls made while the state was held: {}",
            at(&calls).1
        );
        // the inputs of the binding are set while the state is held
        let before = at(&calls).0;
        let was_held = with(|_| {
            app.set_address_full(fly_safe_display::address_of_key(&[9; 32], false).into());
            app.set_phrase(THIRD.into());
            app.set_wallet_name("another name".into());
            app.set_identity_made(true);
            app.set_sheet(0);
            app.set_sheet(27);
            app.set_sheet(23);
            held()
        });
        let mid = at(&calls).0;
        stage.paint(1100, 900);
        say!(out, 
            "PROBE state: the card's inputs and the sheet set inside with() (state held: {was_held}): calls during the setters={}, calls at the next drawing={}, calls while held so far={}",
            mid.saturating_sub(before), at(&calls).0.saturating_sub(mid), at(&calls).1
        );
        // the card made anew inside with(): its `init` asks for the link
        app.set_sheet(0);
        stage.paint(1100, 900);
        let before = at(&calls).0;
        with(|_| app.set_sheet(23));
        let mid = at(&calls).0;
        stage.paint(1100, 900);
        say!(out, 
            "PROBE state: the card's sheet opened inside with(): calls before drawing={}, at drawing={}, while held so far={}",
            mid.saturating_sub(before), at(&calls).0.saturating_sub(mid), at(&calls).1
        );

        // 3. what such a call would do, were it ever made while the state is
        //    held: made here by hand, with the product's handlers back
        card_ui::wire_owner(&app);
        let caught = catch_unwind(AssertUnwindSafe(|| with(|_| {
            let _ = app.invoke_contact_card_link("n".into(), KEY.into(), "".into());
        })));
        say!(out, "PROBE state: by hand, contact-card-link invoked inside with(): {}", panic_words(caught));
        let files = app.global::<crate::ui::Files>();
        let caught = catch_unwind(AssertUnwindSafe(|| with(|_| {
            let _ = files.invoke_load(0);
        })));
        say!(out, "PROBE state: by hand, Files.load invoked inside with(): {}", panic_words(caught));
        say!(out, "PROBE state: the state is free afterwards: {}", !held());

        // 4. end_session while the state is held does not wipe it
        with(|f| f.phrase = Zeroizing::new("probe words not of a wallet".to_owned()));
        let caught = catch_unwind(AssertUnwindSafe(|| with(|_| end_session(None))));
        say!(out, 
            "PROBE state: by hand, end_session(None) inside with(): {}; the words kept by the program afterwards: {} chars",
            panic_words(caught), with(|f| f.phrase.len())
        );
        end_session(None);
        say!(out, "PROBE state: end_session(None) outside with(): the words kept afterwards: {} chars", with(|f| f.phrase.len()));
        app.hide()?;
        Ok(())
    }
}
