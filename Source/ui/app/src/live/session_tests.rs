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

// Audit 16.12.2026, report-23 A1: what the loss of the screen does on Android,
// page by page. The pages with words are never left as they are.
#[test]
fn the_pause_leaves_no_page_with_words_open() {
    // (page, a wallet opening, busy, no opening shown) -> what is done
    assert_eq!(suspend_action(0, false, false, true), Suspend::Nothing);
    assert_eq!(suspend_action(0, false, true, true), Suspend::Nothing);
    assert_eq!(suspend_action(0, false, true, false), Suspend::CancelOpening);
    assert_eq!(suspend_action(0, true, true, false), Suspend::Leave);
    for busy in [false, true] {
        for elapsed_empty in [false, true] {
            for page in [2, 3] {
                assert_eq!(suspend_action(page, false, busy, elapsed_empty), Suspend::CloseSetup, "page {page}");
                assert_eq!(suspend_action(page, true, busy, elapsed_empty), Suspend::Leave, "page {page}");
            }
            for page in [1, 4, 5] {
                for loading in [false, true] {
                    assert_eq!(suspend_action(page, loading, busy, elapsed_empty), Suspend::Leave, "page {page}");
                }
            }
        }
    }
    // a page this function does not know is closed the strict way
    assert_eq!(suspend_action(6, false, false, true), Suspend::Leave);
}

// SECURITY PROBE (audit 16.12.2026): tests and probes of the window that
// need the inside of `live`: a stage with every window on a surface of its
// own, a clipboard, a queue standing in for the event loop, and a fake wallet
// process on two pipes. The `sec_probe_*` ones print what happens and repair
// nothing; the others assert what the audit's fixes must keep.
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

    // Audit 16.12.2026, report-23 A1: when Android takes the screen away,
    // the pages that hold the words of a new wallet (2) and the words typed
    // to restore one (3) are closed and what they held is wiped. The pause
    // function itself is compiled for Android only; what it decides
    // (`suspend_action`) and what it does to these pages (`close_setup`) are
    // the product's own and run here. Not run on a device.
    #[test]
    fn the_pause_closes_the_pages_with_words() -> Res {
        // one process a test: a platform with an event-loop queue is set once per process
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::the_pause_closes_the_pages_with_words")? {
            return Ok(());
        }
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.global::<crate::ui::Device>().set_phone(true);
        app.global::<crate::ui::Theme>().set_flow(false);
        wallet_open::wire_create(&app);
        app.show()?;
        let source = include_str!("../live.rs");
        assert!(source.contains("match suspend_action(app.get_page(), app.get_opening_loading(), app.get_busy(), app.get_opening_elapsed().is_empty()) {"));
        assert!(source.contains("Suspend::CloseSetup => close_setup(&app),"));
        let decide = |app: &App| suspend_action(app.get_page(), app.get_opening_loading(), app.get_busy(), app.get_opening_elapsed().is_empty());
        let words = words();
        let on_screen = |app: &App| words.iter().filter(|w| drawn(app, w) > 0).count();
        let kept = || with(|f| (f.phrase.len(), f.backup_password.len(), f.ask));

        // the form of the password of a new wallet
        app.invoke_go_create();
        stage.paint(360, 1600);
        assert_eq!((app.get_page(), app.get_create_step()), (2, 0));
        assert_eq!(decide(&app), Suspend::CloseSetup);
        close_setup(&app);
        assert_eq!(app.get_page(), 0);

        // the words of a new wallet, shown
        wallet_open::show_backup(&app, Zeroizing::new(words.join(" ")), Zeroizing::new("fixture-password".to_owned()));
        stage.paint(360, 1600);
        assert_eq!((app.get_page(), app.get_create_step(), on_screen(&app)), (2, 1, 24));
        assert_eq!(decide(&app), Suspend::CloseSetup);
        close_setup(&app);
        stage.paint(360, 1600);
        assert_eq!(app.get_page(), 0);
        assert_eq!((slint::Model::row_count(&app.get_words()), app.get_words_line().len(), on_screen(&app)), (0, 0, 0));
        assert_eq!(kept(), (0, 0, [0; 3]));
        assert!(app.get_has_profile(), "the wallet is there: its password shows the words again");

        // the three questions about the words
        wallet_open::show_backup(&app, Zeroizing::new(words.join(" ")), Zeroizing::new("fixture-password".to_owned()));
        app.invoke_check(SharedString::new(), SharedString::new(), SharedString::new());
        assert_eq!((app.get_page(), app.get_create_step()), (2, 2));
        assert_eq!(decide(&app), Suspend::CloseSetup);
        close_setup(&app);
        assert_eq!(app.get_page(), 0);
        assert_eq!((slint::Model::row_count(&app.get_words()), kept()), (0, (0, 0, [0; 3])));

        // restoring from the words: the page and what was typed on it go
        app.invoke_go_restore();
        stage.paint(360, 1600);
        assert_eq!(app.get_page(), 3);
        let restore_page = |app: &App| ElementHandle::find_by_element_id(app, "RestorePage::restore-title").count();
        assert_eq!(restore_page(&app), 1);
        assert_eq!(decide(&app), Suspend::CloseSetup);
        close_setup(&app);
        stage.paint(360, 1600);
        assert_eq!(app.get_page(), 0);
        assert_eq!(restore_page(&app), 0, "the page is gone, and with it the words and passwords typed on it");

        // the wallet is still being made when the screen goes: its words do
        // not come to the closed page; the password asks for them again
        let (client, log) = fake_host(|_, method, _| match method {
            "host.profile.create" => (Duration::from_millis(400), Ok(json!({ "mnemonic": (1..=24).map(|n| format!("probeword{n:02}")).collect::<Vec<_>>().join(" ") }))),
            _ => (Duration::ZERO, Err((-32601, "method_not_found"))),
        })?;
        with(|f| f.client = Some(client.clone()));
        app.set_has_profile(false);
        app.invoke_go_create();
        app.invoke_make("fixture-password".into(), "fixture-password".into(), false);
        assert!(app.get_busy());
        assert_eq!(decide(&app), Suspend::CloseSetup);
        close_setup(&app);
        assert_eq!(app.get_page(), 0);
        assert!(stage.pump_until(Duration::from_secs(20), || !app.get_busy()));
        stage.paint(360, 1600);
        assert_eq!(of(&log, "host.profile.create").len(), 1);
        assert_eq!((app.get_page(), slint::Model::row_count(&app.get_words()), app.get_words_line().len(), on_screen(&app)), (0, 0, 0, 0));
        assert_eq!(kept(), (0, 0, [0; 3]));
        assert!(app.get_has_profile());
        with(|f| f.client = None);

        // the sheets with the words and the keys are on the pages that lock
        for (page, sheet) in [(1, 8), (1, 25), (1, 26), (1, 7), (4, 8), (5, 8)] {
            app.set_page(page);
            app.set_sheet(sheet);
            assert_eq!(decide(&app), Suspend::Leave, "page {page} sheet {sheet}");
        }
        app.hide()?;
        Ok(())
    }

    // Audit 16.12.2026, report-28 A2: the words (or the message key) the
    // wallet put on the clipboard leave it when what showed them closes: the
    // sheet, the page or the small window of a new wallet, the session, the
    // main window. What the owner copied meanwhile is never touched.
    #[test]
    fn copied_words_leave_the_clipboard_with_what_showed_them() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::copied_words_leave_the_clipboard_with_what_showed_them")? {
            return Ok(());
        }
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        app.set_live(true);
        more::wire_more(&app);
        new_wallet::wire(&app);
        wallet_open::wire_create(&app);
        app.show()?;
        let words = words();
        let line = words.join(" ");
        const EMPTIED: &str = " ";
        let copy = |stage: &Stage, sheet: i32, secret: &str| {
            *stage.clipboard.borrow_mut() = String::new();
            app.set_sheet(0);
            stage.paint(1100, 760);
            app.set_page(1);
            app.set_words(shared(&words));
            app.set_words_line(secret.into());
            app.set_sheet(sheet);
            stage.paint(1100, 760);
            let pressed = press(&app, if sheet == 25 { "Copy the key" } else { "Copy the words" });
            assert!(pressed, "the button that copies, sheet {sheet}");
            assert_eq!(stage.clip(), secret, "copied, sheet {sheet}");
        };

        // the sheet of the words, closed by its button
        copy(&stage, 8, &line);
        assert!(press(&app, "Close"));
        stage.paint(1100, 760);
        assert_eq!(app.get_sheet(), 0);
        assert_eq!(stage.clip(), EMPTIED, "the sheet of the words closed");

        // the sheet of the message key (nsec) uses the same clipboard
        let key = "nsec1fixturefixturefixturefixture";
        copy(&stage, 25, key);
        assert!(press(&app, "Close"));
        stage.paint(1100, 760);
        assert_eq!(stage.clip(), EMPTIED, "the sheet of the message key closed");

        // what the owner copied after the words stays
        copy(&stage, 8, &line);
        *stage.clipboard.borrow_mut() = "the owner's own text".into();
        assert!(press(&app, "Close"));
        stage.paint(1100, 760);
        assert_eq!(stage.clip(), "the owner's own text");
        crate::main_window_closing(&app);
        end_session(Some(&app));
        assert_eq!(stage.clip(), "the owner's own text");

        // the main window closes with the sheet still open
        copy(&stage, 8, &line);
        crate::main_window_closing(&app);
        assert_eq!(stage.clip(), EMPTIED, "the main window closed");

        // the session ends (lock, another wallet, restart)
        copy(&stage, 8, &line);
        end_session(Some(&app));
        assert_eq!(stage.clip(), EMPTIED, "the session ended");

        // the small window of a new wallet: «I wrote them down», and closing it
        app.set_sheet(0);
        app.set_words(model(Vec::new()));
        app.set_words_line(SharedString::new());
        let new = app.global::<crate::ui::NewWallet>();
        let offer = |stage: &Stage| {
            *stage.clipboard.borrow_mut() = String::new();
            new_wallet::open(&app);
            new.set_line(line.as_str().into());
            new.set_words(shared(&words));
            new.set_step(1);
            stage.paint(1100, 760);
            assert!(press(&app, "Copy the words"));
            assert_eq!(stage.clip(), line);
        };
        offer(&stage);
        assert!(press(&app, "I wrote them down"));
        stage.paint(1100, 760);
        assert_eq!(new.get_step(), 2);
        assert_eq!(stage.clip(), EMPTIED, "the words left the small window");
        offer(&stage);
        new_wallet::close(&app);
        stage.paint(1100, 760);
        assert!(!new.get_open());
        assert_eq!(stage.clip(), EMPTIED, "the small window closed");

        // the page of a new wallet: the words leave it for the three questions, or by «Back»
        let page = |stage: &Stage| {
            *stage.clipboard.borrow_mut() = String::new();
            wallet_open::show_backup(&app, Zeroizing::new(line.clone()), Zeroizing::new("fixture-password".to_owned()));
            stage.paint(1100, 760);
            assert_eq!((app.get_page(), app.get_create_step()), (2, 1));
            app.invoke_copy_words();
            assert_eq!(stage.clip(), line);
        };
        page(&stage);
        app.invoke_check(SharedString::new(), SharedString::new(), SharedString::new());
        assert_eq!(app.get_create_step(), 2);
        assert_eq!(stage.clip(), EMPTIED, "the words left the page");
        page(&stage);
        app.invoke_back_to_login();
        assert_eq!(app.get_page(), 0);
        assert_eq!(stage.clip(), EMPTIED, "the page of the words closed");
        app.hide()?;
        Ok(())
    }

    // Audit 16.12.2026, report-29 A1: «Show the words again» in the small
    // window of a new wallet shows the words again: they are kept for the
    // check of the three words anyway. The making of the wallet needs a
    // wallet process, so `make` is a stand-in that hands the product's own
    // `made` a process that ends at once; the rest is the product's.
    #[test]
    fn the_new_wallet_window_shows_its_words_again() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::the_new_wallet_window_shows_its_words_again")? {
            return Ok(());
        }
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
        let line = words.join(" ");
        let weak = app.as_weak();
        let given = line.clone();
        new.on_make(move |_, first, _, _, _| {
            let Some(app) = weak.upgrade() else { return };
            let Ok(program) = std::env::current_exe() else { return };
            let Ok(host) = Host::spawn(&program, &["--exact".to_owned(), "no-such-test".to_owned()], Box::new(|_| {})) else { return };
            new_wallet::made(&app, host, 9, Zeroizing::new(given.clone()), Zeroizing::new(first.to_string()), String::new());
        });
        new_wallet::open(&app);
        stage.paint(1100, 760);
        for label in ["Password", "The password again"] {
            input(&app, label).ok_or("no password field")?.set_accessible_value("probe-pass-not-a-wallet");
        }
        stage.paint(1100, 760);
        assert!(press(&app, "Make the wallet"));
        stage.paint(1100, 760);
        let on_screen = |app: &App| words.iter().filter(|w| drawn(app, w) > 0).count();
        let rows = || slint::Model::row_count(&new.get_words());
        assert_eq!((new.get_step(), rows(), on_screen(&app)), (1, 24, 24), "the words of the new wallet");
        assert!(press(&app, "I wrote them down"));
        stage.paint(1100, 760);
        assert_eq!((new.get_step(), rows(), new.get_line().len(), on_screen(&app)), (2, 0, 0, 0), "the words left the window for the three questions");
        // a word of the copy does not match: the owner looks at the words again
        assert!(press(&app, "Show the words again"));
        stage.paint(1100, 760);
        assert_eq!((new.get_step(), rows(), on_screen(&app)), (1, 24, 24), "«Show the words again» shows an empty sheet");
        assert!(drawn(&app, "I wrote them down") > 0);
        assert!(press(&app, "Copy the words"));
        assert_eq!(stage.clip(), line);
        // and they leave again, the clipboard too
        assert!(press(&app, "I wrote them down"));
        stage.paint(1100, 760);
        assert_eq!((new.get_step(), rows(), new.get_line().len(), on_screen(&app)), (2, 0, 0, 0));
        assert_eq!(stage.clip(), " ");
        // nothing is shown once the window let the wallet go
        new_wallet::close(&app);
        new.set_open(true);
        new.set_step(2);
        new.invoke_again();
        assert_eq!((new.get_step(), rows(), new.get_line().len()), (2, 0, 0));
        new_wallet::close(&app);
        app.hide()?;
        Ok(())
    }

    // SECURITY PROBE (audit 16.12.2026), report-29 A2: the small window of a
    // new wallet after «I wrote them down»: whether the two passwords are
    // still in the window. (A1, «Show the words again», is the test above.)
    // The making of the wallet itself needs a wallet process, so `make` is a
    // stand-in that does what the product does on success;
    // `written` and `cancel` are the product's.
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

    // Audit 16.12.2026, report-23 A2: a sealed book with a message key and
    // contacts, brought in with the wallet's password. The key is put in
    // place before the contacts; when the import fails after that, the window
    // says that the key is already replaced and how many contacts came in.
    #[test]
    fn a_failed_book_import_says_that_the_message_key_is_already_replaced() -> Res {
        // one process a test: a platform with an event-loop queue is set once per process
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_failed_book_import_says_that_the_message_key_is_already_replaced")? {
            return Ok(());
        }
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        book::wire(&app);
        let card = |name: &str, key: &str| crate::contact_card::card_text(name, key, "", false).ok_or("card");
        let mine = card("Owner", KEY)?;
        let friend = card("Friend", OTHER)?;
        let third = card("Third", THIRD)?;
        const REPLACED: &str = "The message key from the book has already replaced this wallet's message key.";
        // (the book, whether it carries a key, contacts added before the failure)
        let cases = [
            ("the second contact is refused", format!("grinsight-book 1\nkey nsec1fixture\nself {mine}\n{friend}\n{third}\n"), true, 1),
            ("a foreign card marked self and 500 more", format!("grinsight-book 1\nkey nsec1fixture\nself {friend}\n{}", format!("{third}\n").repeat(500)), true, 0),
            ("no key in the book, the second contact is refused", format!("grinsight-book 1\n{friend}\n{third}\n"), false, 1),
        ];
        for (what, plain, with_key, added) in cases {
            let (client, log) = fake_host(move |_, method, params| {
                let out = match method {
                    "host.book.open" => Ok(json!({ "text": plain })),
                    "host.identity.import" | "paycore.identity.get" => Ok(json!({ "npub": KEY })),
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
            assert!(app.get_contact_book_busy(), "{what}: started");
            assert!(stage.pump_until(Duration::from_secs(20), || !app.get_contact_book_busy()), "{what}: ended");
            let note = app.get_contact_book_note().to_string();
            assert!(!app.get_contact_book_good(), "{what}: {note}");
            assert_eq!(of(&log, "host.identity.import").len(), usize::from(with_key), "{what}");
            assert_eq!(of(&log, "paycore.contacts.add").iter().filter(|line| line.ends_with("-> ok")).count(), added, "{what}");
            if with_key {
                assert!(note.contains(REPLACED), "{what}: {note}");
                assert!(note.ends_with(&format!("Contacts added: {added}.")), "{what}: {note}");
            } else {
                assert!(!note.contains("message key"), "{what}: {note}");
            }
            with(|f| f.client = None);
        }
        end_session(Some(&app));
        Ok(())
    }

    // Audit 16.12.2026, report-30 A4: a chat message whose answer does not
    // come within the wait (10 s) may still be sent by the wallet later. The
    // owner presses «Send» again with the draft that stayed: the window first
    // reads the conversation and does not send the same words a second time.
    #[test]
    fn a_message_not_answered_in_time_is_not_sent_twice() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_message_not_answered_in_time_is_not_sent_twice")? {
            return Ok(());
        }
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        more::wire_more(&app);
        app.show()?;
        apply(&app, View { contacts_known: true, contacts: vec![rec("Alice", false)], npub: Some(KEY.into()), testnet: Some(false), ..Default::default() });
        // the wallet's conversation: what it sent, in its order
        let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
        let kept = sent.clone();
        let refuse = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let refused = refuse.clone();
        let (client, log) = fake_host(move |_, method, params| match method {
            "paycore.messages.send" if refused.load(std::sync::atomic::Ordering::SeqCst) => (Duration::ZERO, Err((-32013, "conflict"))),
            "paycore.messages.send" => {
                if let Ok(mut all) = kept.lock() {
                    all.push(json!({ "dir": "out", "at": unix_now(), "text": params.get("text").cloned().unwrap_or(Value::Null), "state": "queued" }));
                }
                (Duration::ZERO, Ok(json!({ "sent": true })))
            }
            "paycore.messages.list" => (Duration::ZERO, Ok(json!({ "messages": kept.lock().map(|all| all.clone()).unwrap_or_default() }))),
            // the refresh of the window must go on seeing the message key
            "paycore.identity.get" => (Duration::ZERO, Ok(json!({ "npub": KEY }))),
            // the process is busy with something else for 11.5 s
            "probe.busy" => (Duration::from_millis(11_500), Ok(json!({}))),
            _ => (Duration::ZERO, Err((-32601, "method_not_found"))),
        })?;
        with(|f| f.client = Some(client.clone()));
        app.invoke_open_chat(0);
        stage.paint(1100, 760);
        assert!(app.get_chat_can_write());
        // the reading of the wallet that opening a conversation starts
        stage.pump_until(Duration::from_secs(5), || of(&log, "host.chat_requests").len() > 0);
        std::thread::sleep(Duration::from_millis(200));
        for _ in 0..3 {
            stage.pump();
            stage.paint(1100, 760);
        }
        let draft = |app: &App| input(app, "Message").and_then(|f| f.accessible_value()).map(|v| v.to_string()).unwrap_or_default();
        let send = |stage: &Stage, text: &str| {
            if let Some(field) = input(&app, "Message") {
                field.set_accessible_value(text);
            }
            for _ in 0..3 {
                stage.paint(1100, 760);
            }
            if !press(&app, "Send") {
                app.invoke_chat_send(text.into());
            }
            assert!(app.get_chat_busy());
            assert!(stage.pump_until(Duration::from_secs(14), || !app.get_chat_busy()));
            for _ in 0..3 {
                stage.pump();
                stage.paint(1100, 760);
            }
        };
        let text = "probe: pay me back 5 GRIN";
        let busy_client = client.clone();
        let slow = std::thread::spawn(move || busy_client.call("probe.busy", json!({}), Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(300));
        send(&stage, text);
        assert_eq!(app.get_chat_error().as_str(), "The wallet did not answer in time");
        assert_eq!(draft(&app), text, "the draft stays for another try");
        // the owner presses «Send» again
        send(&stage, text);
        let _ = slow.join();
        assert_eq!(app.get_chat_error().as_str(), "");
        assert_eq!(draft(&app), "", "the message is in the conversation: the draft is done");
        assert_eq!(of(&log, "paycore.messages.send").len(), 1, "the wallet sent the same message twice: {:?}", of(&log, "paycore.messages.send"));
        assert!(with(|f| f.unanswered_message.is_none()));

        // the same words on purpose, after an answer: sent as always
        send(&stage, text);
        assert_eq!(of(&log, "paycore.messages.send").len(), 2);
        assert_eq!(draft(&app), "");

        // a message the wallet refused in the end is sent when asked again
        refuse.store(true, std::sync::atomic::Ordering::SeqCst);
        let busy_client = client.clone();
        let slow = std::thread::spawn(move || busy_client.call("probe.busy", json!({}), Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(300));
        let other = "probe: another message";
        send(&stage, other);
        assert_eq!(app.get_chat_error().as_str(), "The wallet did not answer in time");
        let _ = slow.join();
        assert!(stage.pump_until(Duration::from_secs(5), || of(&log, "error conflict").len() == 1), "the wallet got to the message and refused it");
        refuse.store(false, std::sync::atomic::Ordering::SeqCst);
        send(&stage, other);
        assert_eq!(draft(&app), "");
        assert_eq!(sent.lock().map(|all| all.iter().filter(|m| m["text"] == other).count()).unwrap_or(0), 1);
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
