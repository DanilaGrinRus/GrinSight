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

// Audit 16.12.2026: tests of the window that need the inside of `live`: a
// stage with every window on a surface of its own, a clipboard, a queue
// standing in for the event loop, and a fake wallet process on two pipes.
// They assert what the audit's fixes must keep.
#[cfg(feature = "layout-audit")]
mod sec_probe {
    use super::*;
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
    use slint::platform::{Clipboard, EventLoopProxy, Platform, WindowAdapter};
    use slint::{ComponentHandle, EventLoopError, PhysicalSize};
    use std::cell::RefCell;
    use std::io::{BufRead, Write};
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
            glaux, channel_active: true, needs_signed_invite: false, glaux_route: Default::default(), address: None, checked: false,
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
            stage.paint(1100, 760);
            assert_eq!(drawn(&app, "!  Other apps can read the clipboard. GrinSight clears it after one minute if the words are still there."), 1);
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

    // Task 0.5.4A, item 8 (audit 29 A2): the two passwords typed into the
    // small window of a new wallet leave it once the wallet is made, and the
    // three words typed back leave it once they are checked. They are private
    // properties of the sheet, read here the only way the window itself
    // reads them: the form is shown again and its button pressed. `make` and
    // `check` are stand-ins that do what the product does on success.
    #[test]
    fn the_new_wallet_window_forgets_its_passwords_and_typed_words() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::the_new_wallet_window_forgets_its_passwords_and_typed_words")? {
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
        let passwords = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
        let seen = passwords.clone();
        let weak = app.as_weak();
        new.on_make(move |_, first, second, _, _| {
            seen.borrow_mut().push((first.to_string(), second.to_string()));
            let Some(app) = weak.upgrade() else { return };
            let window = app.global::<crate::ui::NewWallet>();
            window.set_words(shared(&words()));
            window.set_ask(model(vec![3, 11, 20]));
            window.set_step(1);
        });
        let typed_back = Rc::new(RefCell::new(Vec::<[String; 3]>::new()));
        let seen = typed_back.clone();
        let weak = app.as_weak();
        new.on_check(move |a, b, c| {
            seen.borrow_mut().push([a.to_string(), b.to_string(), c.to_string()]);
            if let Some(app) = weak.upgrade() { app.global::<crate::ui::NewWallet>().set_step(3); }
        });
        new_wallet::open(&app);
        stage.paint(1100, 760);
        let typed = "probe-pass-not-a-wallet";
        for label in ["Password", "The password again"] {
            input(&app, label).ok_or("no password field")?.set_accessible_value(typed);
        }
        stage.paint(1100, 760);
        assert!(press(&app, "Make the wallet"));
        stage.paint(1100, 760);
        assert_eq!(new.get_step(), 1);
        assert_eq!(*passwords.borrow(), vec![(typed.to_owned(), typed.to_owned())], "the window gave the passwords to make()");
        // the wallet is made: the form shown again holds no password
        let enabled = |app: &App, label: &str| {
            ElementHandle::find_by_accessible_label(app, label)
                .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
                .find_map(|e| e.accessible_enabled())
        };
        new.set_step(0);
        stage.paint(1100, 760);
        let offered = enabled(&app, "Make the wallet");
        press(&app, "Make the wallet");
        stage.paint(1100, 760);
        let again: Vec<(String, String)> = passwords.borrow().iter().skip(1).cloned().collect();
        assert!(again.iter().all(|(first, second)| first.is_empty() && second.is_empty()), "the passwords were still in the window after the wallet was made");
        assert_eq!(offered, Some(false), "the button of the form is enabled only while both passwords are there");
        // the three words typed back
        new.set_step(2);
        stage.paint(1100, 760);
        for (label, word) in [("Word No. 3", "probeword03"), ("Word No. 11", "probeword11"), ("Word No. 20", "probeword20")] {
            input(&app, label).ok_or("no field of a word")?.set_accessible_value(word);
        }
        stage.paint(1100, 760);
        assert!(press(&app, "Check"));
        stage.paint(1100, 760);
        assert_eq!(new.get_step(), 3);
        assert_eq!(*typed_back.borrow(), vec![["probeword03".to_owned(), "probeword11".to_owned(), "probeword20".to_owned()]]);
        new.set_step(2);
        stage.paint(1100, 760);
        assert!(press(&app, "Check"));
        let again: Vec<[String; 3]> = typed_back.borrow().iter().skip(1).cloned().collect();
        assert_eq!(again, vec![[String::new(), String::new(), String::new()]], "the three words were still in the window after they were checked");
        new_wallet::close(&app);
        app.hide()?;
        Ok(())
    }

    /// Asks the wallet by `start` and waits until its answer stands in the
    /// window's queue, not taken yet: what is done before the next `pump`
    /// is done while the wallet works. The window has no wallet afterwards,
    /// so nothing else comes to the queue.
    fn answer_waits(
        stage: &Stage,
        answer: impl Fn(&str) -> Result<Value, (i64, &'static str)> + Send + 'static,
        start: impl FnOnce(),
    ) -> Res {
        let (client, _log) = fake_host(move |_, method, _| (Duration::ZERO, answer(method)))?;
        with(|f| f.client = Some(client));
        start();
        with(|f| f.client = None);
        let started = Instant::now();
        while stage.jobs.lock().map_or(true, |queue| queue.is_empty()) {
            if started.elapsed() > Duration::from_secs(10) {
                return Err("the wallet did not answer".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    /// The sheet is closed as its own button closes it.
    fn leave_sheet(app: &App) {
        app.invoke_sheet_closed(app.get_sheet());
        app.set_sheet(0);
        app.set_wait_note(SharedString::new());
        slint::platform::update_timers_and_animations();
    }

    fn sheets_stage() -> Result<(Stage, App), Box<dyn std::error::Error>> {
        let stage = Stage::new()?;
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.set_page(1);
        wire_sheets(&app);
        more::wire_more(&app);
        app.set_signing_wait(SharedString::new());
        Ok((stage, app))
    }

    const REFUSED: Result<Value, (i64, &'static str)> = Err((-32013, "conflict"));

    // The words and the message key come only to the window that asked for
    // them: not to the main screen once it is closed, and not to the same
    // window opened again, where the password was not typed.
    #[test]
    fn a_secret_does_not_open_after_its_window_was_closed() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_secret_does_not_open_after_its_window_was_closed")? {
            return Ok(());
        }
        let (stage, app) = sheets_stage()?;
        for (asks, shows) in [(7, 8), (26, 25)] {
            for (closed, again) in [(true, false), (true, true), (false, false)] {
                app.set_sheet(asks);
                answer_waits(&stage, |method| match method {
                    "host.profile.mnemonic" => Ok(json!({ "mnemonic": "probeword01 probeword02" })),
                    "host.identity.export" => Ok(json!({ "nsec": "nsec1fixture" })),
                    _ => REFUSED,
                }, || if asks == 7 { app.invoke_show_words("fixture".into()) } else { app.invoke_show_key("fixture".into()) })?;
                if closed { leave_sheet(&app); }
                if again { app.set_sheet(asks); }
                stage.pump();
                let expected = if again { asks } else if closed { 0 } else { shows };
                assert_eq!(app.get_sheet(), expected, "asked in {asks}, closed {closed}, again {again}");
                assert_eq!(app.get_words_line().is_empty(), closed);
                assert_eq!(slint::Model::row_count(&app.get_words()) > 0, !closed && asks == 7);
                app.invoke_words_closed();
                leave_sheet(&app);
            }
        }
        Ok(())
    }

    // The text sheet: what is said of one payment does not come under the
    // text of another opened meanwhile.
    #[test]
    fn a_late_answer_about_one_payment_does_not_come_under_the_text_of_another() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_late_answer_about_one_payment_does_not_come_under_the_text_of_another")? {
            return Ok(());
        }
        let (stage, app) = sheets_stage()?;
        for other in [true, false] {
            // sent to the network again
            show_out(&app, "Signed payment", "", "A", false);
            with(|f| f.resend = Some("a".into()));
            app.set_out_can_resend(true);
            answer_waits(&stage, |_| Ok(json!({ "outcome": "accepted" })), || app.invoke_out_resend(false))?;
            if other {
                leave_sheet(&app);
                show_out(&app, "Reply to the sender", "", "B", false);
            }
            stage.pump();
            assert_eq!(app.get_out_resend_note().is_empty(), other, "{}", app.get_out_resend_note());
            leave_sheet(&app);

            // sent over Tor, taken or refused
            for refused in [false, true] {
                with(|f| f.send = Some(SendFlow { op: "a".into(), slate_id: None }));
                show_out(&app, "Pass on to the recipient", "", "A", true);
                app.set_out_can_tor(true);
                answer_waits(&stage, move |_| if refused { REFUSED } else { Ok(json!({})) }, || app.invoke_out_tor())?;
                assert!(app.get_sheet_busy());
                if other {
                    leave_sheet(&app);
                    show_out(&app, "Reply to the sender", "", "B", false);
                }
                stage.pump();
                assert!(!app.get_sheet_busy());
                let sent = !other && !refused;
                assert_eq!(app.get_out_title().as_str() == "Payment sent over Tor", sent);
                assert_eq!((app.get_out_waiting(), with(|f| f.tor_wait.is_some())), (sent, sent));
                assert_eq!(app.get_sheet_error().is_empty(), other || !refused);
                leave_sheet(&app);
            }
        }
        Ok(())
    }

    // Signing, cancelling, releasing, asking in a chat and paying an
    // invoice: a late answer neither closes the sheet that is open by then
    // nor writes into it. A refusal is said above the payments instead.
    #[test]
    fn a_late_answer_leaves_the_sheet_of_another_payment_alone() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_late_answer_leaves_the_sheet_of_another_payment_alone")? {
            return Ok(());
        }
        let (stage, app) = sheets_stage()?;
        let send = |op: &str| with(|f| f.send = Some(SendFlow { op: op.into(), slate_id: None }));
        let invoice = |slate: &str| InvoiceFlow { request_id: None, existing_op: None, slate: slate.into(), amount: 1, fee: 1 };
        let cases = [("sign", 3), ("cancel", 3), ("release", 11), ("ask", 4), ("invoice", 10)];
        for (what, sheet) in cases {
            for refused in [false, true] {
                for other in [true, false] {
                    let said = format!("{what}, refused {refused}, another sheet {other}");
                    // what the sheet is about: "a" is asked for, "b" is opened after it
                    let show = |one: &str| {
                        send(one);
                        with(|f| {
                            f.release = Some(one.into());
                            f.invoice = Some(invoice(one));
                        });
                        app.set_sheet_error(SharedString::new());
                        app.set_sheet(sheet);
                    };
                    show("a");
                    answer_waits(&stage, move |_| if refused { REFUSED } else { Ok(json!({ "slate": "S2" })) }, || match what {
                        "sign" => app.invoke_sign(),
                        "cancel" => app.invoke_cancel_payment(),
                        "release" => app.invoke_release_payment(),
                        "ask" => payment_request::ask_in_chat(&app, "peer".into(), 1),
                        _ => app.invoke_invoice_pay(),
                    })?;
                    assert!(app.get_sheet_busy(), "{said}");
                    if other {
                        leave_sheet(&app);
                        show("b");
                        app.set_sheet_busy(true); // its own question to the wallet
                        app.set_sign_can_cancel(false);
                    }
                    stage.pump();
                    if other {
                        assert_eq!(app.get_sheet(), sheet, "{said}");
                        assert!(app.get_sheet_busy() && app.get_sheet_error().is_empty() && !app.get_sign_can_cancel(), "{said}");
                        assert!(with(|f| f.send.as_ref().is_some_and(|flow| flow.op == "b") && f.release.as_deref() == Some("b")
                            && f.invoice == Some(invoice("b"))), "{said}");
                        // the reply to an invoice still has to be passed on
                        assert_eq!(app.get_wait_note().is_empty(), !refused && what != "invoice", "{said}");
                    } else {
                        let next = if refused { sheet } else if what == "invoice" { 2 } else { 0 };
                        assert_eq!((app.get_sheet(), app.get_sheet_busy()), (next, false), "{said}");
                        assert_eq!(app.get_sheet_error().is_empty(), !refused, "{said}");
                        assert!(app.get_wait_note().is_empty(), "{said}");
                    }
                    leave_sheet(&app);
                }
            }
        }
        Ok(())
    }

    // The same for deleting the wallet, replacing the message key, adding
    // contacts and pasting the payer's answer: the sheet was closed and opened
    // again for something else, which has its own question to the wallet.
    #[test]
    fn a_late_answer_leaves_a_sheet_opened_again_alone() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_late_answer_leaves_a_sheet_opened_again_alone")? {
            return Ok(());
        }
        let (stage, app) = sheets_stage()?;
        with(|f| f.testnet = Some(true));
        let issued = |id: &str| with(|f| f.issued = Some(id.into()));
        let cases = [("delete", 7), ("key", 26), ("contact", 6), ("list", 14), ("reply", 2), ("request", 4)];
        for (what, sheet) in cases {
            for refused in [false, true] {
                // a deleted wallet closes everything: see the test below
                if what == "delete" && !refused { continue; }
                for other in [true, false] {
                    let said = format!("{what}, refused {refused}, opened again {other}");
                    app.set_sheet_error(SharedString::new());
                    app.set_security_note(SharedString::new());
                    app.set_signed_notice(SharedString::new());
                    issued("one");
                    app.set_sheet(sheet);
                    answer_waits(&stage, move |_| if refused { REFUSED } else {
                        Ok(json!({ "stage": "I2", "slate_id": "one", "slate": "S2", "added": true, "npub": KEY }))
                    }, || match what {
                        "delete" => app.invoke_delete_wallet("fixture".into()),
                        "key" => app.invoke_import_key("fixture".into(), "nsec1fixture".into()),
                        "contact" => app.invoke_contact_add("Alice".into(), KEY.into(), SharedString::new()),
                        "list" => app.invoke_contacts_add_list(KEY.into(), SharedString::new()),
                        "reply" => app.invoke_out_reply("I2".into()),
                        _ => app.invoke_receive_read("GRINSIGHT-REQUEST-S1-1:fixture".into()),
                    })?;
                    assert!(app.get_sheet_busy(), "{said}");
                    if other {
                        leave_sheet(&app);
                        issued("b");
                        app.set_sheet(sheet);
                        app.set_sheet_busy(true);
                    }
                    stage.pump();
                    let replied = what == "reply" && !refused;
                    assert_eq!(app.get_signed_notice().is_empty(), !replied, "{said}");
                    if other {
                        assert_eq!((app.get_sheet(), app.get_sheet_busy()), (sheet, true), "{said}");
                        assert!(app.get_sheet_error().is_empty() && app.get_security_note().is_empty(), "{said}");
                        assert_eq!(with(|f| f.issued.clone()).as_deref(), Some("b"), "{said}");
                        // a refusal, and that the key is replaced, are said above the payments
                        assert_eq!(app.get_wait_note().is_empty(), what == "request" || (!refused && what != "key"), "{said}");
                    } else {
                        let next = match what {
                            _ if refused => sheet,
                            "contact" | "reply" => 0,
                            "request" => 2,
                            _ => sheet,
                        };
                        assert_eq!((app.get_sheet(), app.get_sheet_busy()), (next, false), "{said}");
                        assert_eq!(app.get_sheet_error().is_empty(), !refused, "{said}");
                        assert_eq!(app.get_security_note().is_empty(), refused || what != "key", "{said}");
                        assert!(app.get_wait_note().is_empty(), "{said}");
                    }
                    leave_sheet(&app);
                }
            }
        }

        // the payer's answer pasted into "Receive": it is read first, then the invoice is finished
        for other in [true, false] {
            let (client, _log) = fake_host(|_, method, _| (Duration::ZERO, match method {
                "paycore.slate.read" => Ok(json!({ "stage": "I2", "slate_id": "one" })),
                "paycore.invoice.finalize" => Ok(json!({})),
                _ => REFUSED,
            }))?;
            app.set_signed_notice(SharedString::new());
            app.set_sheet_error(SharedString::new());
            app.set_sheet(4);
            with(|f| f.client = Some(client));
            app.invoke_receive_read("I2".into());
            if other {
                leave_sheet(&app);
                issued("b");
                app.set_sheet(2);
                app.set_sheet_busy(true);
            }
            assert!(stage.pump_until(Duration::from_secs(10), || !app.get_signed_notice().is_empty()), "opened again {other}");
            assert_eq!((app.get_sheet(), app.get_sheet_busy()), if other { (2, true) } else { (0, false) });
            assert!(app.get_sheet_error().is_empty());
            assert_eq!(with(|f| f.issued.clone()).as_deref(), other.then_some("b"));
            with(|f| f.client = None);
            // the refresh begun by the answer ends with its session
            end_session(Some(&app));
            leave_sheet(&app);
        }
        Ok(())
    }

    // A payment that came for one wallet and still stood in the queue when it
    // was deleted is not a payment to the wallet made or restored after it:
    // the wallet process and its queue are the same.
    #[test]
    fn a_deleted_wallet_leaves_no_requests_to_the_next() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_deleted_wallet_leaves_no_requests_to_the_next")? {
            return Ok(());
        }
        let (stage, app) = sheets_stage()?;
        wallet_open::wire_create(&app);
        let weak = app.as_weak();
        app.on_leave(move || end_session(weak.upgrade().as_ref()));
        let notes = Notes::default();
        with(|f| f.notes = Some(notes.clone()));
        let arrive = || notes.lock().map(|mut queue| queue.push_back(HostNote::from(json!({
            "method": "paycore.event",
            "params": { "source": "events", "event": { "kind": "needs_approval", "id": "old", "slate": "S1", "from": "peer" } },
        })))).is_ok();
        let waiting = || notes.lock().map_or(usize::MAX, |queue| queue.len());
        let password = || SharedString::from("fixture-password");

        app.set_has_profile(true);
        assert!(arrive());
        for refused in [true, false] {
            app.set_sheet(7);
            answer_waits(&stage, move |_| if refused { REFUSED } else { Ok(json!({})) }, || app.invoke_delete_wallet(password()))?;
            stage.pump();
            assert_eq!((waiting(), app.get_has_profile()), if refused { (1, true) } else { (0, false) });
            leave_sheet(&app);
        }

        app.set_page(0);
        app.invoke_go_create();
        assert!(arrive());
        answer_waits(&stage, |_| Ok(json!({ "mnemonic": words().join(" ") })), || app.invoke_make(password(), password(), false))?;
        stage.pump();
        assert_eq!((waiting(), app.get_has_profile()), (0, true));
        close_setup(&app);

        app.invoke_go_restore();
        assert!(arrive());
        answer_waits(&stage, |_| Ok(json!({})), || app.invoke_restore(words().join(" ").into(), password(), password(), false))?;
        stage.pump();
        assert_eq!((waiting(), app.get_page()), (0, 0));
        Ok(())
    }

    // An accepted payment whose window was closed: the answer leaves the
    // window of the next payment alone, and a reply that has to be passed on
    // by hand is kept and said above the payments.
    #[test]
    fn a_reply_to_pass_on_is_not_lost_with_its_window() -> Res {
        if !crate::package01_tests::in_layout_test_process("live::session_tests::sec_probe::a_reply_to_pass_on_is_not_lost_with_its_window")? {
            return Ok(());
        }
        let (stage, app) = sheets_stage()?;
        let flow = |id: Option<&str>, slate: &str| ReceiveFlow { slate: slate.into(), id: id.map(str::to_owned), tor_slate_id: None };
        // (through the transport, what the wallet says of the delivery, whether the reply is left to the owner)
        let cases = [(false, json!({}), true), (true, json!({ "stored": true }), true), (true, json!({ "sent": true }), false)];
        for (delivered, result, by_hand) in cases {
            for other in [true, false] {
                let said = format!("{result}, another sheet {other}");
                with(|f| {
                    f.replies.clear();
                    f.incoming = vec![Incoming { id: "a".into(), slate: "A".into(), from: "peer".into(), expires_at: None }];
                    f.receive = Some(flow(delivered.then_some("a"), "A"));
                });
                app.set_sheet_error(SharedString::new());
                app.set_sheet(5);
                let result = result.clone();
                answer_waits(&stage, move |method| match method {
                    "paycore.receive.draft" => Ok(json!({ "slate": "S2" })),
                    "paycore.delivery.reply" => Ok(result.clone()),
                    "paycore.slate.read" => Ok(json!({ "slate_id": "one" })),
                    _ => REFUSED,
                }, || app.invoke_incoming_accept())?;
                if other {
                    leave_sheet(&app);
                    with(|f| f.receive = Some(flow(Some("b"), "B")));
                    app.set_sheet(5);
                }
                stage.pump();
                assert_eq!(with(|f| f.replies.get("one").cloned()).as_deref(), Some("S2"), "{said}");
                assert_eq!(with(|f| f.incoming.is_empty()), delivered, "{said}");
                assert!(app.get_sheet_error().is_empty(), "{said}");
                if other {
                    assert_eq!(app.get_sheet(), 5, "{said}");
                    assert_eq!(with(|f| f.receive.as_ref().and_then(|shown| shown.id.clone())).as_deref(), Some("b"), "{said}");
                    assert_eq!(app.get_wait_note().contains("by hand"), by_hand, "{said}");
                } else {
                    assert_eq!(app.get_sheet(), if by_hand { 2 } else { 0 }, "{said}");
                    assert!(app.get_wait_note().is_empty(), "{said}");
                }
                leave_sheet(&app);
            }
        }
        Ok(())
    }
}
