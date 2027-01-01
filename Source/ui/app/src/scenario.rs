use super::*;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use slint::{EventLoopError, Model, PhysicalSize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

type Queue = Arc<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>>;

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    queue: Queue,
    /// Whether the main window has been handed out.
    given: std::cell::Cell<bool>,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        // the first window is the wallet's; a conversation in a window of
        // its own (O70) gets one of its own here too
        if self.given.replace(true) {
            return Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer));
        }
        Ok(self.window.clone())
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.queue.clone())))
    }
}

struct Proxy(Queue);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.0.lock().map_err(|_| EventLoopError::EventLoopTerminated)?.push_back(event);
        Ok(())
    }
}

/// A throwaway password for throwaway Testnet profiles.
const PASSWORD: &str = "scenario-only-not-a-wallet";
/// An invoice for 1.5 GRIN issued by a throwaway wallet of the core's
/// own tests; nobody holds its key.
const INVOICE: &str = "BEGINSLATEPACK. 2qUejGAHXXLSiuy 5Z3DMLkXyC21BdP EhnDjGnXn9GtwXQ PiXYjhmSAsdGRMo 4V3iHdWYaRvA8bm ZASzUNrSXmW6Jxz Khwqmh5c8txZe65 Yi6j4gfFuJhh1zU BbD1ZZraad7ZWtR 6K8AzC7UszUSLPe 79ZwcyB7k52ghun 8fUk3xV7Lyom6ET YqNMSLuvNcHZjE6 66t29GJ6hewhq. ENDSLATEPACK.";
/// A valid key for a contact: the x coordinate of the curve's generator.
const NPUB: &str = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d";
// two more keys that are message keys, for a list of contacts
const NPUB2: &str = "npub1ccz8l9zpa47k6vz9gphftsrumpw80rjt3nhnefat4symjhrsnmjs38mnyd";
const NPUB3: &str = "npub1lycg5qvjtrp3qjf5f7zl382j9x6nrjz9sdhenvyxq8c3808qxmus6gq266";
const SLOW: Duration = Duration::from_secs(150);
const QUICK: Duration = Duration::from_secs(30);

struct Run {
    queue: Queue,
    window: Rc<MinimalSoftwareWindow>,
    dir: PathBuf,
    lines: Vec<String>,
    failed: usize,
}

impl Run {
    /// Runs what the worker threads handed to the window's thread, and
    /// the timers, until `until` holds or the time is up.
    fn pump(&mut self, app: &App, limit: Duration, until: impl Fn(&App) -> bool) -> bool {
        let start = Instant::now();
        loop {
            let jobs: Vec<Box<dyn FnOnce() + Send>> = match self.queue.lock() {
                Ok(mut q) => q.drain(..).collect(),
                Err(_) => Vec::new(),
            };
            for job in jobs {
                job();
            }
            slint::platform::update_timers_and_animations();
            if until(app) {
                return true;
            }
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // Two separate clicks must not be coalesced into one child-sheet
    // transition. A nested dialog returns to its parent on the next tick.
    fn close_to_main(&mut self, app: &App) {
        for _ in 0..2 {
            let sheet = app.get_sheet();
            if sheet == 0 { break; }
            app.invoke_sheet_closed(sheet);
            app.set_sheet(0);
            self.pump(app, Duration::ZERO, |_| true);
        }
        self.check("back navigation returns to the wallet", app.get_sheet() == 0, &app.get_sheet().to_string());
    }

    fn check(&mut self, what: &'static str, ok: bool, seen: &str) {
        if std::env::var_os("GRINSIGHT_SCENARIO_TRACE").is_some() {
            eprintln!("{} {what}", if ok { "ok" } else { "FAIL" });
        }
        if !ok {
            self.failed = self.failed.saturating_add(1);
        }
        self.lines.push(format!("{} {what}{}", if ok { "ok  " } else { "FAIL" }, if seen.is_empty() { String::new() } else { format!(" — {seen}") }));
    }

    fn draw(&mut self, name: &str) {
        if let Err(e) = snapshot::draw(&self.window, &self.dir.join(format!("{name}.bmp"))) {
            self.lines.push(format!("     picture {name}: {e}"));
        }
    }
}

fn with_profile(args: &[String], sub: &str) -> Vec<String> {
    let mut out = args.to_vec();
    let mut it = out.iter_mut().peekable();
    while let Some(arg) = it.next() {
        if arg == "--profile" || arg == "--guard-dir" {
            if let Some(value) = it.next() {
                let mut path = Path::new(value.as_str()).join(sub);
                if arg == "--profile" { path.push("profile"); }
                *value = path.to_string_lossy().into_owned();
            }
        }
    }
    out
}

fn words_of(app: &App) -> Zeroizing<String> {
    let words: Vec<String> = app.get_words().iter().map(|w| w.to_string()).collect();
    Zeroizing::new(words.join(" "))
}

pub fn run(dir: &Path, args: &Args) -> Result<bool, String> {
    let program = args.host.as_ref().ok_or("--scenario needs --host")?;
    if !args.host_args.iter().any(|a| a == "--guard-dir") {
        return Err("--scenario needs --profile and --guard-dir".into());
    }
    let args_a = with_profile(&args.host_args, "a");
    let args_b = with_profile(&args.host_args, "b");
    for pair in [&args_a, &args_b] {
        if let Some(at) = pair.iter().position(|a| a == "--profile") {
            if let Some(p) = pair.get(at.saturating_add(1)) {
                if Path::new(p).exists() {
                    return Err(format!("{p} exists: the scenario needs fresh folders"));
                }
            }
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let queue: Queue = Arc::new(Mutex::new(VecDeque::new()));
    slint::platform::set_platform(Box::new(Headless { window: window.clone(), queue: queue.clone(), given: std::cell::Cell::new(false) })).map_err(|e| e.to_string())?;
    let app = App::new().map_err(|e| e.to_string())?;
    let preferences = dir.join("ui.txt");
    let network_settings = wire_settings(&app, Some(preferences.clone()));
    app.global::<Settings>().set_choose_language(false);
    window.set_size(PhysicalSize::new(snapshot::WIDTH, snapshot::HEIGHT));
    app.show().map_err(|e| e.to_string())?;
    let mut run = Run { queue, window, dir: dir.to_path_buf(), lines: Vec::new(), failed: 0 };
    // English first: the default of a new install
    live::Live::start(&app, program, &args_a, network_settings.clone()).map(drop)?;
    run.check("English by default", app.global::<Settings>().get_language() == "en", &app.global::<Settings>().get_language());
    // the checks below are written against the Russian wording
    set_language(&app, "ru");

    // ---- a new wallet
    let live = live::Live::start(&app, program, &args_a, network_settings.clone())?;
    run.check("no wallet yet: the login offers to create one", !app.get_has_profile(), &app.get_login_note());
    // ---- the options of the login screen
    app.invoke_open_own();
    app.invoke_save_own("http://plain.example.org".into());
    run.check("an own node without https is refused", app.get_sheet() == 9 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
    app.invoke_save_own("https://node.example.org:3413\n# a note\n".into());
    let own_dir = args_a.iter().position(|a| a == "--profile").and_then(|i| args_a.get(i.saturating_add(1))).and_then(|p| Path::new(p).parent().map(Path::to_path_buf)).unwrap_or_default();
    let saved = std::fs::read_to_string(own_dir.join("own-nodes.txt")).unwrap_or_default();
    run.check("node preferences are saved without installing a trust point", saved == "https://node.example.org:3413\n" && !own_dir.join("own-point.json").exists() && app.get_sheet_error().is_empty(), &app.get_security_note());
    app.set_sheet(0);
    let connection = app.global::<ui::ConnectionCheck>();
    connection.invoke_ask_direct();
    run.check("the offline managed host does not offer or enable a direct connection",
        connection.get_managed() && !connection.get_available() && !connection.get_open()
            && !direct() && live::answers(), "");

    let nostr = app.get_nostr_on();
    let before = std::fs::read(&preferences).map_err(|e| e.to_string())?;
    app.set_busy(true);
    app.invoke_switch_nostr(!nostr);
    run.check("unlocking ignores a concurrent network change", app.get_nostr_on() == nostr
        && std::fs::read(&preferences).is_ok_and(|contents| contents == before), "");
    app.set_busy(false);

    // The managed host has already mirrored its pending route in ui.txt.
    // Keep that file while a directory blocks the next preference write.
    let backup = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let saved_preferences = backup.path().join("ui.txt");
    std::fs::rename(&preferences, &saved_preferences).map_err(|e| e.to_string())?;
    std::fs::create_dir(&preferences).map_err(|e| e.to_string())?;
    connection.invoke_choose(true, false);
    run.check("a failed connection preference save keeps the pending route",
        !connection.get_error().is_empty() && !connection.get_blocked()
            && !direct() && live::answers(), &connection.get_error());
    std::fs::remove_dir(&preferences).map_err(|e| e.to_string())?;
    std::fs::rename(&saved_preferences, &preferences).map_err(|e| e.to_string())?;
    connection.invoke_choose(true, false);
    let kept = read_ui_preferences(&preferences).map_err(|e| e.to_string())?;
    run.check("retry saves the connection preference and keeps the pending route",
        connection.get_error().is_empty() && connection.get_blocked() && live::answers()
            && kept.get("tor_blocked").is_some_and(|value| value == "on")
            && kept.get("connection_way").is_some_and(|value| value == "pending")
            && !kept.contains_key("direct_consent"), &connection.get_error());
    connection.invoke_choose(false, false);
    app.set_testnet(true);
    app.invoke_go_create();
    run.check("create page opens", app.get_page() == 2, "");
    app.invoke_make("".into(), "".into(), false);
    run.check("an empty password is refused", app.get_page() == 2 && !app.get_flow_error().is_empty(), &app.get_flow_error());
    app.invoke_make(PASSWORD.into(), "other-password-here".into(), false);
    run.check("different passwords are refused", app.get_page() == 2 && !app.get_flow_error().is_empty(), &app.get_flow_error());
    app.set_flow_error("".into());
    // An option that cannot be applied: the wallet is made all the same, and
    // stays closed until the option is put right.
    let node_file = own_dir.join("own-nodes.txt");
    std::fs::remove_file(&node_file).map_err(|e| e.to_string())?;
    std::fs::create_dir(&node_file).map_err(|e| e.to_string())?;
    app.invoke_make(PASSWORD.into(), PASSWORD.into(), false);
    let made = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("the wallet is made", made && app.get_page() == 0 && app.get_has_profile() && app.get_flow_error().is_empty(), &app.get_flow_error());
    run.check("a new wallet still requires a valid chain configuration to unlock", !app.get_login_error().is_empty() && live::profile_locked_at_host(), "");
    let first_receive = app.global::<ui::WordsFirst>();
    run.check("making a wallet shows no words", app.get_words().row_count() == 0 && first_receive.get_words().row_count() == 0, "");
    std::fs::remove_dir(&node_file).map_err(|e| e.to_string())?;
    std::fs::write(node_file, saved.as_bytes()).map_err(|e| e.to_string())?;
    run.draw("live-login-after-create");

    connection.invoke_begin();
    run.check("a locked wallet cannot start a connection check or show setup", !connection.get_busy()
        && !connection.get_open() && connection.get_setup_stage() == ui::SetupStage::Hidden
        && live::profile_locked_at_host(), "");

    // The profile has a wallet instance before its first chain process starts.
    let profile = Path::new(args_a.iter().position(|a| a == "--profile")
        .and_then(|i| args_a.get(i.saturating_add(1))).ok_or("missing test profile")?);
    let instance = std::fs::read_dir(profile).map_err(|e| e.to_string())?
        .filter_map(Result::ok).filter_map(|e| e.file_name().to_str()?.strip_prefix("wallet-").map(str::to_owned))
        .next().ok_or("missing test wallet journal")?;
    let chain_dir = profile.join(format!("chain-{instance}"));
    app.invoke_enter("wrong-password".into());
    run.pump(&app, SLOW, |a| !a.get_busy() && !a.get_login_error().is_empty());
    run.check("a wrong password is refused without showing network setup", app.get_page() == 0
        && app.get_login_error() == "Не удалось открыть профиль. Проверьте кошелёк, раскладку и пробелы в пароле. Возможно, файл профиля повреждён." && connection.get_setup_stage() == ui::SetupStage::Hidden
        && live::profile_locked_at_host(), &app.get_login_error());
    app.set_login_error("".into());
    app.invoke_enter(PASSWORD.into());
    run.check("password check keeps the login page and starts the timer", app.get_page() == 0
        && app.get_busy() && !app.get_opening_loading() && !app.get_opening_elapsed().is_empty(), "");
    app.invoke_cancel_opening();
    let cancelled = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("cancel during the password check waits for the host to lock", cancelled
        && app.get_page() == 0 && !app.get_opening_loading() && app.get_opening_elapsed().is_empty()
        && app.get_login_error().is_empty() && live::profile_locked_at_host(), &app.get_login_error());
    app.invoke_enter(PASSWORD.into());
    // Hold UI callbacks across one timer unit so a timer restarted at the phase change is observable.
    std::thread::sleep(Duration::from_millis(1100));
    let loading = run.pump(&app, SLOW, |a| a.get_opening_loading() || !a.get_busy());
    run.check("wallet data loads on the login page with the timer running", loading && app.get_page() == 0
        && app.get_busy() && app.get_opening_loading() && !app.get_opening_elapsed().is_empty()
        && app.get_opening_elapsed() != live::span_words(0).as_str()
        && connection.get_setup_stage() == ui::SetupStage::Automatic, &app.get_login_error());
    app.invoke_cancel_opening();
    let cancelled = run.pump(&app, QUICK, |a| !a.get_busy());
    run.check("cancelling wallet data loading leaves the profile locked on the login page", cancelled
        && app.get_page() == 0 && !app.get_opening_loading() && app.get_opening_elapsed().is_empty()
        && connection.get_setup_stage() == ui::SetupStage::Hidden
        && app.get_login_error().is_empty() && live::profile_locked_at_host(), &app.get_login_error());
    app.invoke_enter(PASSWORD.into());
    let asked = run.pump(&app, SLOW, |a| a.get_opening_loading() && connection.get_setup_stage() == ui::SetupStage::Automatic);
    run.check("cancelling before an answer leaves the first setup question pending", asked && app.get_page() == 0
        && connection.get_pending() && !connection.get_direct_active(), &app.get_login_error());
    connection.invoke_automatic(true);
    run.check("yes asks separately about direct synchronisation before opening the dashboard",
        connection.get_setup_stage() == ui::SetupStage::Sync && app.get_page() == 0 && !connection.get_direct_active(), "");
    connection.invoke_sync_during_check(false);
    let opened = run.pump(&app, SLOW, |a| a.get_page() == 1 && connection.get_setup_stage() == ui::SetupStage::Failed);
    run.check("waiting without probe helpers opens the dashboard with an explicit failed check",
        opened && connection.get_pending() && !connection.get_direct_active(), &connection.get_error());
    connection.invoke_work_offline();
    let offline = run.pump(&app, QUICK, |_| connection.get_setup_stage() == ui::SetupStage::Offline);
    run.check("declining direct access keeps the wallet open and offline", offline && app.get_page() == 1
        && !connection.get_direct_active() && connection.get_pending(), &connection.get_error());
    let retry = run.pump(&app, QUICK, |a| a.get_problems().iter().any(|p| p.retry_connection && !p.open));
    // the owner's own choice keeps its way back and is not marked as a problem; this
    // wallet runs without a chain program, so the header names that instead
    run.check("the owner's offline choice offers another connection check and is not a problem", retry, app.get_state_note().as_str());
    run.check("unlock clears the elapsed indicator on the dashboard", app.get_opening_elapsed().is_empty()
        && !app.get_opening_loading() && !app.get_busy(), "");
    // ---- the words, asked for at the first "Receive"
    let due = run.pump(&app, QUICK, |_| first_receive.get_due());
    run.check("a new wallet gives no address before its words are written down", due && app.get_address_full().is_empty(), "");
    app.set_sheet(4);
    first_receive.invoke_show("wrong-password".into());
    run.pump(&app, SLOW, |_| !first_receive.get_busy());
    run.check("a wrong password shows no words", first_receive.get_step() == 0 && !first_receive.get_error().is_empty(), &first_receive.get_error());
    let shown_words = || Zeroizing::new(first_receive.get_words().iter().map(|w| w.to_string()).collect::<Vec<_>>().join(" "));
    first_receive.invoke_show(PASSWORD.into());
    run.pump(&app, SLOW, |_| !first_receive.get_busy());
    let mut words = shown_words();
    let count = words.split_whitespace().count();
    run.check("24 words for the password", first_receive.get_step() == 1 && count == 24 && app.get_secret_on_screen(), &count.to_string());
    run.close_to_main(&app);
    run.check("closing the sheet clears the words from the window", first_receive.get_step() == 0 && first_receive.get_words().row_count() == 0 && first_receive.get_line().is_empty(), "");
    app.set_sheet(4);
    first_receive.invoke_show(PASSWORD.into());
    run.pump(&app, SLOW, |_| !first_receive.get_busy());
    run.check("the sheet shows the same 24 words again", *shown_words() == *words, &first_receive.get_error());
    first_receive.invoke_written();
    run.check("the check step opens without the words", first_receive.get_step() == 2 && first_receive.get_words().row_count() == 0, "");
    let word_no = |n: i32| words.split_whitespace().nth(usize::try_from(n).unwrap_or(1).saturating_sub(1)).unwrap_or("").to_owned();
    let other = first_receive.get_choice().iter().find(|w| w.as_str() != word_no(first_receive.get_number())).unwrap_or_default();
    first_receive.invoke_touch(other);
    run.check("a wrong word is refused", first_receive.get_found() == 0 && !first_receive.get_error().is_empty(), &first_receive.get_error());
    let mut ask = Vec::new();
    for _ in 0..3 {
        ask.push(first_receive.get_number());
        first_receive.invoke_touch(word_no(first_receive.get_number()).into());
    }
    let distinct = ask.windows(2).all(|w| w.first() < w.get(1)) && ask.iter().all(|n| (1..=24).contains(n));
    run.check("three different word numbers are asked", distinct, &format!("{ask:?}"));
    let written = run.pump(&app, SLOW, |_| !first_receive.get_due() || !first_receive.get_error().is_empty());
    run.check("the right words open receiving, and are gone from the window", written && !first_receive.get_due() && app.get_sheet() == 4
        && first_receive.get_choice().row_count() == 0 && first_receive.get_step() == 0, &first_receive.get_error());
    run.close_to_main(&app);
    run.check("own nodes are in the chain folder before the unlock", std::fs::read_to_string(chain_dir.join("own-nodes.txt")).unwrap_or_default() == "https://node.example.org:3413\n", "");
    run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
    let mine = app.get_address_full().to_string();
    run.check("Testnet wallet with a tgrin1 address", app.get_network() == "TESTNET" && mine.starts_with("tgrin1"), &app.get_network());
    run.check("the main screen names the version", app.get_app_version() == format!("v{APP_VERSION}").as_str(), &app.get_app_version());
    let rows = app.get_sync_rows();
    let first = rows.row_data(0).map(|r| r.value.to_string()).unwrap_or_default();
    run.check("the path of synchronisation is shown; without a chain process it says so", rows.row_count() >= 5 && first == "не задана", &first);
    let trouble = app.get_problems().iter().find(|p| p.what == "Нет проверки сети")
        .map(|p| (p.what.to_string(), p.help.to_string(), p.open)).unwrap_or_default();
    run.check("the trouble is listed with a line of help", trouble.0 == "Нет проверки сети" && trouble.1.len() > 20 && trouble.2, &trouble.0);
    let report = app.get_problem_report_text();
    run.check("the error report explains the missing chain service once and omits the wallet address",
        report.matches("Нет проверки сети").count() == 1 && report.contains("UTC")
            && report.contains(trouble.1.as_str()) && !mine.is_empty() && !report.contains(&mine), "");
    run.check("the Tor for the address says where it stands", app.get_addr_line() == "Tor для вашего адреса: не настроен — платежи на адрес передаются вручную" && !app.get_addr_good(), &app.get_addr_line());
    // Slatepack text as a file of the wallet's own folder, next to the profile
    let files = app.global::<ui::Files>();
    let said = files.invoke_save("BEGINSLATEPACK. scenario. ENDSLATEPACK.".into());
    let listed = files.invoke_list();
    let back = files.invoke_load(0);
    run.check("a Slatepack text is saved to the wallet's folder and read back", said.starts_with("Сохранено: ") && said.contains("slatepack") && listed.row_count() == 1 && back == "BEGINSLATEPACK. scenario. ENDSLATEPACK.", &said);
    run.check("an empty text is not saved, a file that is not listed is not read", files.invoke_save("  ".into()) == "Нет текста для сохранения" && files.invoke_load(5).is_empty() && files.invoke_load(-1).is_empty(), "");
    // a QR code of the address; none of a text longer than a code holds
    let qr = app.global::<ui::Qr>();
    let code = qr.invoke_picture(mine.as_str().into()).size();
    let none = qr.invoke_picture("a".repeat(3000).into()).size();
    run.check("the address is drawn as a QR code; too long a text gives none", code.width >= 29 && code.width == code.height && none.width == 0, &code.width.to_string());
    run.draw("live-main");

    // ---- sending without money, and what is refused before the host
    app.set_sheet(1);
    app.invoke_send_prepare("1,0000000001".into(), -1, "".into(), false);
    run.check("finer than a nanogrin is refused", app.get_sheet_error() == "Не больше девяти знаков после точки", &app.get_sheet_error());
    app.invoke_send_prepare("1".into(), -1, "grin1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into(), false);
    run.check("a broken address is refused", app.get_sheet_error().starts_with("Адрес с ошибкой"), &app.get_sheet_error());
    let main_form = fly_safe_display::address(&mine).ok().as_ref().and_then(fly_safe_display::key_of_address).map(|k| fly_safe_display::address_of_key(&k, false)).unwrap_or_default();
    app.invoke_send_prepare("1".into(), -1, main_form.into(), false);
    run.check("a Mainnet address in a Testnet wallet is refused", app.get_sheet_error() == "Это адрес Mainnet, а кошелёк в Testnet", &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.set_send_amount("1".into());
    // Without a chain process the core refuses the read-only calculation.
    let refused = ["Не хватает средств с учётом комиссии", "Кошелёк ещё не принял первый блок. Дождитесь слова «Проверено» на главном экране."];
    run.pump(&app, QUICK, |a| refused.contains(&a.get_send_quote_note().as_str()));
    run.check("no money or no chain: the wallet refuses and says why", !app.get_send_quote_ready() && refused.contains(&app.get_send_quote_note().as_str()), &app.get_send_quote_note());
    // "over Tor, to an address" without an address asks for one before the wallet is asked
    app.set_sheet_error("".into());
    app.invoke_send_prepare("1".into(), -2, "".into(), false);
    run.check("over Tor without an address asks for the address", app.get_sheet_error() == "Впишите адрес получателя grin1…" && !app.get_sheet_busy(), &app.get_sheet_error());
    run.draw("live-send-no-money");
    run.close_to_main(&app);

    // ---- receiving a text that is not a payment
    app.set_sheet(4);
    app.set_sheet_error("".into());
    app.invoke_receive_read("BEGINSLATEPACK. not a payment. ENDSLATEPACK.".into());
    run.pump(&app, QUICK, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
    run.check("a text that is not a payment is refused", app.get_sheet() == 4 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
    run.draw("live-receive-refused");

    // ---- an invoice waits with its I1 intact while there is no chain
    app.set_sheet_error("".into());
    app.invoke_receive_read(INVOICE.into());
    run.pump(&app, QUICK, |a| !a.get_sheet_busy() && (!a.get_sheet_error().is_empty() || a.get_sheet() != 4));
    run.check("an invoice waits for the chain and says why", app.get_sheet() == 10 && !app.get_inv_reviewed() && !app.get_signing_wait().is_empty(), &app.get_signing_wait());
    app.invoke_invoice_pay();
    run.pump(&app, Duration::from_millis(300), |_| false);
    run.check("an invoice waiting for the chain cannot be signed", app.get_sheet() == 10 && !app.get_sheet_busy() && !app.get_inv_reviewed(), &app.get_signing_wait());
    run.draw("live-invoice-waiting");
    run.close_to_main(&app);

    // Exercise plain save first and automatic comparison after the key import.
    app.global::<Settings>().set_compare_new(false);
    app.set_sheet(6);
    app.set_sheet_error("".into());
    app.invoke_contact_add("Тест".into(), "npub1notakey".into(), "".into());
    run.pump(&app, QUICK, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
    run.check("a broken key is refused", app.get_sheet() == 6 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.invoke_contact_add("Тест".into(), NPUB.into(), mine.clone().into());
    let saved = run.pump(&app, QUICK, |a| a.get_sheet() == 0 || !a.get_sheet_error().is_empty());
    run.check("a contact is saved", saved && app.get_sheet() == 0, &app.get_sheet_error());
    let listed = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 1);
    run.check("the contact is listed", listed && app.get_contact_names().row_data(0).is_some_and(|n| n == "Тест"), "");
    run.draw("live-main-with-contact");

    // ---- the key for messages, a conversation, all payments
    app.invoke_make_identity();
    let made = run.pump(&app, QUICK, |a| a.get_identity_made());
    run.check("a message key is made", made && app.get_phrase().starts_with("npub1"), &app.get_phrase());
    app.invoke_open_chat(0);
    // O63: on a wide window it opens on the main screen, on a narrow one on a page of its own
    run.check("the conversation opens with the contact's name", (app.get_page() == 1) == app.get_chat_inline() && app.get_chat_name() == "Тест" && app.get_chat_can_write(), &app.get_chat_name());
    // the sign "on a page of its own"
    app.set_page(4);
    app.invoke_chat_send("Привет".into());
    run.pump(&app, QUICK, |a| !a.get_chat_busy() && !a.get_chat_error().is_empty());
    run.check("without delivery a message is refused and says why", app.get_chat_error() == "Не удалось подготовить сообщение. Проверьте «Неполадки» и настройки подключения чата, затем попробуйте снова.", &app.get_chat_error());
    run.draw("live-chat");
    app.invoke_chat_pay();
    run.check("«Send GRIN» from the conversation picks the contact", app.get_sheet() == 1 && app.get_send_to() == 0, "");
    app.set_sheet(0);
    app.global::<Settings>().set_by_hand(true);
    app.invoke_chat_pay();
    run.check("with «By hand» chosen the payment is not addressed to the contact", app.get_sheet() == 1 && app.get_send_to() == -1, "");
    app.global::<Settings>().set_by_hand(false);
    app.set_sheet(0);
    app.invoke_chat_closed();

    // ---- O63-O65: all contacts, a list of them, one changed, the check code
    app.set_page(1);
    let names = |a: &App| -> Vec<String> { a.get_contact_names().iter().map(|n| n.to_string()).collect() };
    let at = |a: &App, name: &str| a.get_contact_names().iter().position(|n| n == name).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1);
    let marked = |a: &App, name: &str| a.get_contacts().iter().find(|c| c.name == name).map(|c| c.checked);
    app.set_sheet(14);
    app.set_sheet_error("".into());
    app.invoke_contacts_add_list(format!("{NPUB2}\nnot a key").into(), "".into());
    run.check("a list with a wrong line names the line and adds nobody", app.get_sheet_error() == "Строка 2: ключ для сообщений начинается с npub1" && names(&app).len() == 1, &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.invoke_contacts_add_list(format!("{NPUB}\n{NPUB2}\n{NPUB3}").into(), format!("\n\n{mine}").into());
    let added = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 3 && !a.get_sheet_busy());
    run.check("a list of contacts is added, each named in turn", added && app.get_contacts_note() == "Добавлено: 2" && names(&app).contains(&"Контакт 2".to_string()) && names(&app).contains(&"Контакт 3".to_string()), &format!("{:?} {}", names(&app), app.get_sheet_error()));
    run.draw("live-contacts");
    run.close_to_main(&app);
    // one changed: the same window, with its name and address
    app.invoke_contact_edit(at(&app, "Тест"));
    run.check("a contact opens to be changed, with its name", app.get_sheet() == 6 && app.get_contact_editing() && app.get_contact_edit_name() == "Тест" && app.get_contact_edit_address() == mine.as_str(), &app.get_contact_edit_name());
    // The check dialog names the same saved key and address as the contact.
    run.check("contact check shows both saved details", app.get_contact_stored_key() == NPUB && app.get_contact_stored_address() == mine.as_str(), "");
    app.set_contact_edit_address("unsaved edit".into());
    app.invoke_contact_code_ask();
    run.check("unsaved contact details cannot be checked", app.get_contact_code().is_empty() && !app.get_sheet_error().is_empty(), "");
    app.set_contact_edit_address(mine.clone().into());
    // the check code: six words, and the owner's mark
    app.invoke_contact_code_ask();
    let coded = run.pump(&app, QUICK, |a| !a.get_contact_code().is_empty() || !a.get_sheet_error().is_empty());
    let code = app.get_contact_code().to_string();
    run.check("the check code is six words", coded && code.split(" – ").count() == 6 && code.chars().all(|c| c.is_ascii_lowercase() || c == ' ' || c == '–'), &format!("{code} {}", app.get_sheet_error()));
    run.draw("live-contact-check");
    app.invoke_contact_check(true);
    let checked = run.pump(&app, QUICK, |a| a.get_contact_checked() && marked(a, "Тест") == Some(true));
    run.check("«the words are the same» marks the contact as checked", checked, &app.get_sheet_error());
    // a new name keeps the mark; without the address there is nothing it was for
    app.invoke_contact_add("Тест 2".into(), "".into(), mine.clone().into());
    let renamed = run.pump(&app, QUICK, |a| a.get_sheet() == 0 && marked(a, "Тест 2") == Some(true));
    run.check("a changed name is saved and keeps the mark", renamed && names(&app).len() == 3 && !app.get_contact_editing(), &format!("{:?} {}", names(&app), app.get_sheet_error()));
    app.set_sheet(14);
    app.invoke_contacts_add_list(format!("{NPUB}\n{NPUB}").into(), "".into());
    let skipped = run.pump(&app, QUICK, |a| !a.get_sheet_busy() && a.get_contacts_note() == "Добавлено: 0");
    run.check("bulk import skips a checked contact and preserves its name and mark", skipped && marked(&app, "Тест 2") == Some(true) && names(&app).len() == 3, &app.get_contacts_note());
    run.close_to_main(&app);
    app.invoke_contact_edit(at(&app, "Тест 2"));
    run.check("bulk import preserves the saved wallet address", app.get_contact_stored_address().as_str() == mine, &app.get_sheet_error());
    app.invoke_contact_add("Тест 2".into(), "".into(), "".into());
    let unmarked = run.pump(&app, QUICK, |a| a.get_sheet() == 0 && marked(a, "Тест 2") == Some(false));
    run.check("with the address gone the mark is gone", unmarked, &app.get_sheet_error());
    app.invoke_contact_edit(at(&app, "Тест 2"));
    app.invoke_contact_code_ask();
    run.pump(&app, QUICK, |a| !a.get_sheet_error().is_empty() || !a.get_contact_code().is_empty());
    run.check("a contact without an address has no code, and the window says what to do", app.get_contact_code().is_empty() && app.get_sheet_error() == "Сверять пока нечего: сначала сохраните адрес кошелька контакта", &app.get_sheet_error());
    app.set_sheet(0);
    app.invoke_sheet_closed(6);
    // O70: conversations in windows of their own
    let apart = || live::apart::keys().len();
    app.invoke_chat_apart(at(&app, "Контакт 2"));
    run.check("a conversation opens in a window of its own and the main screen stays", apart() == 1 && app.get_page() == 1 && app.get_apart_note().is_empty(), &app.get_apart_note());
    app.invoke_chat_apart(at(&app, "Контакт 2"));
    run.check("one contact has one window", apart() == 1, &apart().to_string());
    #[cfg(feature = "layout-audit")]
    {
        let open = live::apart::keys();
        let contacts = names(&app);
        let refreshed = live::audit_contacts_list_timeout(&app);
        run.check("a contacts.list timeout keeps the book and detached chat open", refreshed && live::apart::keys() == open && names(&app) == contacts, "");
    }
    app.invoke_chat_apart(at(&app, "Контакт 3"));
    app.invoke_chat_apart(at(&app, "Тест 2"));
    app.invoke_chat_apart(-1);
    run.check("three windows at most, and none for nobody", apart() == live::apart::MOST, &apart().to_string());
    run.pump(&app, QUICK, |a| !a.get_busy());
    // the sign «send GRIN» of a contact, then one deleted, then all
    app.invoke_contact_pay(at(&app, "Контакт 3"));
    run.check("«send GRIN» next to a contact opens the send window with that contact", app.get_sheet() == 1 && app.get_send_to() == at(&app, "Контакт 3"), &app.get_send_to().to_string());
    app.set_send_amount("1.5".into());
    app.invoke_contact_pay(at(&app, "Тест 2"));
    run.check("another chat cannot replace the recipient in an existing payment form", app.get_send_to() == at(&app, "Контакт 3") && app.get_send_amount() == "1.5", "");
    app.set_sheet(0);
    app.invoke_contact_remove(at(&app, "Контакт 2"));
    let removed = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 2);
    run.check("a contact is deleted", removed && !names(&app).contains(&"Контакт 2".to_string()), &format!("{:?}", names(&app)));
    run.check("the window of a deleted contact closes", apart() == 2, &apart().to_string());
    app.invoke_contacts_remove_all();
    let none = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 0);
    run.check("all contacts are deleted", none, &format!("{:?}", names(&app)));
    run.check("with the contacts their windows go", apart() == 0, &apart().to_string());

    // ---- O61, 0.5.1: a QR code as a picture where the owner chooses (here: a folder of the run)
    let exports = std::env::temp_dir().join(format!("grinsight-scenario-exports-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&exports);
    #[cfg(not(target_os = "android"))]
    crate::export::use_folder(exports.clone());
    files.invoke_export("qr".into(), mine.as_str().into());
    let said = files.get_export_note().to_string();
    let picture = said.strip_prefix("Сохранено: ").map(|p| std::fs::read(p).unwrap_or_default()).unwrap_or_default();
    run.check("the QR code of the address is saved as a PNG picture", said.ends_with(".png") && picture.starts_with(&[0x89, b'P', b'N', b'G']), &said);
    files.invoke_export("qr".into(), "a".repeat(3000).into());
    run.check("no picture of a text too long for a code, and a picture is not offered as a text", files.get_export_note() == "Сохранять нечего" && files.invoke_list().row_count() == 1, &files.get_export_note());
    let _ = std::fs::remove_dir_all(&exports);

    // ---- K196 in the window: the outputs, collecting, small ones with payments
    app.set_sheet(13);
    app.set_sheet_error("".into());
    app.invoke_collect_ask();
    run.pump(&app, QUICK, |a| !a.get_sheet_error().is_empty() || !a.get_collect_plan().is_empty());
    run.check("with nothing to collect the wallet says so and asks nothing", app.get_collect_plan().is_empty() && app.get_sheet_error() == "Собирать нечего: сейчас можно потратить меньше двух выходов", &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.invoke_set_gather(true);
    let told = run.pump(&app, Duration::from_secs(8), |_| live::gather_at_host() == Some(true));
    run.check("«small ones go along» is switched on, and the wallet process is told", told && app.get_gather(), "");
    app.invoke_set_gather(false);
    let untold = run.pump(&app, Duration::from_secs(8), |_| live::gather_at_host() == Some(false));
    run.check("and switched off again", untold && !app.get_gather(), "");
    app.set_sheet(0);
    app.invoke_sheet_closed(13);

    // ---- O64: asking for GRIN from the window
    app.set_sheet(4);
    app.set_sheet_error("".into());
    app.invoke_invoice_make("много".into());
    run.check("an amount that is not a number makes no invoice", app.get_sheet() == 4 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.invoke_invoice_make("1.5".into());
    run.pump(&app, QUICK, |a| a.get_sheet() == 2 || !a.get_sheet_error().is_empty());
    let made = app.get_sheet() == 2 && app.get_out_text().starts_with("BEGINSLATEPACK.") && app.get_out_wants_reply();
    let vague = "Кошелёк сейчас этого не делает: например, цепь ещё не проверена или платёж уже закрыт";
    run.check("an invoice is made and shown to pass on, or the wallet says in its own words why not", made || (app.get_sheet() == 4 && !app.get_sheet_error().is_empty() && app.get_sheet_error() != vague), &format!("sheet {} {}", app.get_sheet(), app.get_sheet_error()));
    if made {
        app.invoke_out_reply("это не ответ".into());
        run.pump(&app, QUICK, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
        run.check("a text that is not the payer's answer is refused in the invoice's window", app.get_sheet() == 2 && !app.get_sheet_error().is_empty(), &app.get_sheet_error());
        run.draw("live-invoice-made");
    }
    app.set_sheet(0);
    app.invoke_sheet_closed(2);
    app.set_sheet(21);
    run.check("all payments open", app.get_sheet() == 21, "");
    app.set_sheet(0);
    app.invoke_set_auto(true);
    run.pump(&app, QUICK, |a| a.get_auto_receive() != "выключен: каждый платёж принимаете вы");
    run.pump(&app, Duration::from_secs(4), |_| false);
    run.check("auto-receive stays honestly off without a verified chain", !app.get_auto_on(), &app.get_auto_receive());

    // ---- the password and the words
    const NEW_PASSWORD: &str = "scenario-second-password";
    app.set_sheet(7);
    app.invoke_change_password("wrong-old-password".into(), NEW_PASSWORD.into(), NEW_PASSWORD.into());
    run.pump(&app, SLOW, |a| !a.get_sheet_busy() && !a.get_sheet_error().is_empty());
    run.check("a wrong current password changes nothing", app.get_sheet_error() == "Не удалось открыть профиль. Проверьте кошелёк, раскладку и пробелы в пароле. Возможно, файл профиля повреждён.", &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.invoke_change_password(PASSWORD.into(), NEW_PASSWORD.into(), NEW_PASSWORD.into());
    run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (!a.get_security_note().is_empty() || !a.get_sheet_error().is_empty()));
    run.check("the password is changed", app.get_security_note() == "Пароль изменён.", &app.get_sheet_error());
    app.invoke_show_words(NEW_PASSWORD.into());
    run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (a.get_sheet() == 8 || !a.get_sheet_error().is_empty()));
    let shown = words_of(&app);
    run.check("the words shown are the wallet's words", app.get_sheet() == 8 && shown.as_str() == words.as_str(), &app.get_sheet_error());
    app.invoke_words_closed();
    run.close_to_main(&app);
    run.check("closing drops the words from the window", app.get_words().row_count() == 0, "");
    // The message key for the password; brought back into the same wallet it changes nothing
    app.set_sheet(26);
    app.invoke_show_key("wrong-scenario-password".into());
    run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (a.get_sheet() == 25 || !a.get_sheet_error().is_empty()));
    run.check("a wrong password shows no message key", app.get_sheet() == 26 && app.get_sheet_error() == "Не удалось открыть профиль. Проверьте кошелёк, раскладку и пробелы в пароле. Возможно, файл профиля повреждён.", &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.invoke_show_key(NEW_PASSWORD.into());
    run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (a.get_sheet() == 25 || !a.get_sheet_error().is_empty()));
    let key = zeroize::Zeroizing::new(app.get_words_line().to_string());
    run.check("the message key is shown for the password", app.get_sheet() == 25 && key.starts_with("nsec1") && app.get_secret_on_screen(), &app.get_sheet_error());
    app.invoke_words_closed();
    app.set_sheet(26);
    run.check("closing drops the message key from the window", app.get_words_line().is_empty(), "");
    let public_before = app.get_phrase();
    app.invoke_import_key(NEW_PASSWORD.into(), key.as_str().into());
    run.pump(&app, SLOW, |a| !a.get_sheet_busy() && (!a.get_sheet_error().is_empty() || !a.get_security_note().is_empty()));
    run.check("the wallet's own key is not taken again",
        app.get_sheet_error().is_empty() && app.get_security_note() == "Этот кошелёк уже пользуется этим ключом"
            && public_before.starts_with("npub1") && app.get_phrase() == public_before, &app.get_sheet_error());
    app.set_sheet_error("".into());
    app.set_security_note("".into());
    run.close_to_main(&app);

    // A new contact is compared behind the scenes; the six words open only when asked for.
    app.global::<Settings>().set_compare_new(true);
    app.set_sheet(6);
    app.invoke_contact_add("Окно".into(), NPUB2.into(), "".into());
    let listed = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 1 && !a.get_sheet_busy() && !a.get_busy());
    run.check("adding only a message key leaves automatic comparison closed",
        listed && at(&app, "Окно") == 0 && app.get_sheet() == 0 && !app.get_contact_comparing(), "");
    app.invoke_contact_compare(at(&app, "Окно"));
    run.check("manual comparison asks for the missing address",
        app.get_sheet() == 6 && app.get_contact_comparing() && app.get_contact_stored_key() == NPUB2
            && app.get_contact_stored_address().is_empty() && app.get_contact_code().is_empty()
            && app.get_sheet_error() == "Сверять пока нечего: сначала сохраните адрес кошелька контакта", "");
    run.close_to_main(&app);
    app.set_sheet(6);
    app.invoke_contact_add("Сверка".into(), NPUB3.into(), mine.clone().into());
    let listed = run.pump(&app, QUICK, |a| a.get_contact_names().row_count() == 2 && !a.get_sheet_busy() && !a.get_busy());
    run.check("a new contact with both details is compared without a window",
        listed && app.get_sheet() == 0 && !app.get_contact_comparing(), &format!("sheet {}", app.get_sheet()));
    app.invoke_contact_compare(at(&app, "Сверка"));
    let compared = run.pump(&app, QUICK, |a| a.get_contact_comparing() && !a.get_sheet_busy() && !a.get_contact_code().is_empty());
    run.check("manual comparison of a complete contact shows the six words",
        compared && app.get_sheet() == 6 && app.get_contact_stored_key() == NPUB3
            && app.get_contact_stored_address() == mine.as_str() && app.get_sheet_error().is_empty()
            && app.get_contact_code().split(" – ").count() == 6, "");
    run.close_to_main(&app);

    // O70: a conversation open in a window of its own does not outlive the lock
    app.invoke_chat_apart(at(&app, "Окно"));
    let open_before = live::apart::keys().len();
    // Delayed IPC completions use exactly the same session fence as spawn().
    let delayed_failure = |kind| live::scoped_callback(move |app: App| {
        live::note_command(&app, kind, &Err::<(), _>(fly_host_link::CallError::Timeout));
    });
    let old_payment = delayed_failure(sync::Kind::PaymentCommand);
    let old_chat = delayed_failure(sync::Kind::MessageSend);
    // The failure writer uses no wallet arguments or RPC text.
    last_ui_failure::record(&own_dir.join("profile")).map_err(|err| err.to_string())?;
    let baseline = app.get_active_problems();
    delayed_failure(sync::Kind::MessageSend)(app.clone_strong());
    run.check("a diagnostic failure is visible in profile A with its separate chat open",
        open_before == 1 && app.get_active_problems() == baseline.saturating_add(1)
            && app.get_problem_report_text().contains(sync::words(sync::Kind::MessageSend).0), "");
    app.invoke_leave();
    let locked = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("leaving locks and shows the login", locked && app.get_page() == 0 && app.get_login_error().is_empty(), "");
    run.check("locking clears the report before another profile opens",
        app.get_problem_report_text().is_empty() && app.get_problem_report_rows().row_count() == 0, "");
    let open_after = live::apart::keys().len();
    run.check("locking closes the conversations in windows of their own",
        locked && open_before == 1 && open_after == 0, &format!("{locked} {open_before} {open_after}"));
    app.invoke_enter(PASSWORD.into());
    run.pump(&app, SLOW, |a| !a.get_busy() && !a.get_login_error().is_empty());
    run.check("the old password no longer opens it", app.get_page() == 0 && app.get_login_error() == "Не удалось открыть профиль. Проверьте кошелёк, раскладку и пробелы в пароле. Возможно, файл профиля повреждён.", &app.get_login_error());
    app.set_login_error("".into());
    app.invoke_save_own("".into());
    app.set_sheet(0);
    app.invoke_enter(NEW_PASSWORD.into());
    let opened = run.pump(&app, SLOW, |a| a.get_page() == 1);
    run.check("the new password opens the offline profile without asking about Tor again",
        opened && connection.get_setup_stage() == ui::SetupStage::Offline, &app.get_login_error());
    let crash_title = tr("Last wallet window failure", "Последний аварийный сбой окна кошелька");
    run.check("the reopened profile shows its one recorded window failure",
        app.get_problem_report_text().matches(crash_title).count() == 1, "");
    run.check("cleared options leave the chain folder too", !chain_dir.join("own-nodes.txt").exists() && !chain_dir.join("own-point.json").exists(), "");
    app.invoke_leave();
    drop(live);

    // ---- the same words restore the same wallet elsewhere
    let live = live::Live::start(&app, program, &args_b, network_settings)?;
    run.check("second folder: no wallet yet", !app.get_has_profile(), "");
    app.invoke_go_restore();
    app.invoke_restore("abandon ability able".into(), "1".into(), "1".into(), true);
    run.check("three words are refused", app.get_page() == 3 && !app.get_flow_error().is_empty(), &app.get_flow_error());
    app.set_flow_error("".into());
    app.invoke_restore(words.as_str().into(), "1".into(), "1".into(), false);
    run.check("a short restore password is refused by default", app.get_page() == 3 && !app.get_flow_error().is_empty(), &app.get_flow_error());
    app.set_flow_error("".into());
    app.invoke_restore(words.as_str().into(), "1".into(), "1".into(), true);
    let restored = run.pump(&app, SLOW, |a| a.get_page() == 0 || !a.get_flow_error().is_empty());
    run.check("the words restore a wallet with an explicitly approved short password", restored && app.get_page() == 0, &app.get_flow_error());
    words.zeroize();
    app.invoke_enter("1".into());
    let asked = run.pump(&app, SLOW, |a| a.get_opening_loading() && connection.get_setup_stage() == ui::SetupStage::Automatic);
    run.check("the restored profile gets its own connection question", asked && app.get_page() == 0
        && connection.get_pending() && !connection.get_direct_active(), &app.get_login_error());
    connection.invoke_automatic(false);
    run.pump(&app, SLOW, |a| a.get_page() == 1 || !a.get_login_error().is_empty());
    run.check("declining automatic setup shows the direct IP notice on the restored dashboard", app.get_page() == 1
        && connection.get_direct_active() && connection.get_setup_stage() == ui::SetupStage::DirectNotice
        && connection.get_offer().is_empty(), &connection.get_error());
    run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
    run.check("the restored wallet has the same address", app.get_address_full() == mine.as_str(), "");
    run.check("unlocking the restored wallet reports its short password", app.get_page() == 1 && app.get_short_password(), &app.get_login_error());
    let before = (app.get_active_problems(), app.get_problem_report_text());
    old_payment(app.clone_strong());
    old_chat(app.clone_strong());
    run.check("two late RPC failures from A leave B's problem count and copyable report untouched",
        app.get_active_problems() == before.0 && app.get_problem_report_text() == before.1
            && !before.1.contains(sync::words(sync::Kind::MessageSend).0)
            && !before.1.contains(crash_title) && live::apart::keys().is_empty(), "");
    run.draw("live-main-restored");
    app.invoke_leave();
    let locked = run.pump(&app, QUICK, |a| !a.get_busy());
    run.check("the restored direct profile locks", locked && live::profile_locked_at_host(), "");
    app.invoke_enter("1".into());
    let reopened = run.pump(&app, SLOW, |a| a.get_page() == 1 || connection.get_asking());
    run.check("a later unlock of the direct profile skips the questions and the one-time notice", reopened
        && app.get_page() == 1 && connection.get_setup_stage() == ui::SetupStage::Hidden && connection.get_direct_active(), "");

    // ---- nobody uses the window: it asks for the password, the wallet works on (ADR-083)
    run.pump(&app, QUICK, |a| !a.get_busy() && !a.get_address_full().is_empty());
    live::idle_lock::look_after(&app, 14);
    run.check("a window that was used a while ago stays open", app.get_page() == 1, "");
    live::idle_lock::look_after(&app, 15);
    let hidden = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("an unused window locks and says why", hidden && app.get_page() == 0 && app.get_login_error().is_empty()
        && app.get_login_note() == "Окном не пользовались 15 мин, и оно заперто. Кошелёк продолжает работать.", &app.get_login_note());
    run.check("the wallet itself refuses the locked window", live::profile_locked_at_host(), "");
    run.draw("live-idle-locked");
    app.invoke_enter("another password".into());
    let refused = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("another password does not open it", refused && app.get_page() == 0 && !app.get_login_error().is_empty(), "");
    app.invoke_enter("1".into());
    let resumed = run.pump(&app, SLOW, |a| a.get_page() == 1 || !a.get_login_error().is_empty());
    run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
    run.check("its own password brings the same wallet back", resumed && app.get_page() == 1 && app.get_login_note().is_empty()
        && app.get_address_full() == mine.as_str(), &app.get_login_error());
    app.global::<ui::Settings>().set_idle_lock(0);
    live::idle_lock::look_after(&app, 100_000);
    run.check("with \u{ab}Never\u{bb} the window stays open", app.get_page() == 1, "");
    app.global::<ui::Settings>().set_idle_lock(5);
    // the next part begins behind a window locked this way, not by the button
    live::idle_lock::look_after(&app, 5);

    // ---- several wallets side by side: the second lives next to the first, under its own password
    let locked = run.pump(&app, QUICK, |a| !a.get_busy() && a.get_page() == 0);
    let mut side = args_b.clone();
    crate::wallets::apply(&mut side, true);
    let beside = app.global::<ui::Wallets>();
    beside.invoke_refresh();
    run.check("one wallet is listed, and another can be added", locked && beside.get_list().row_count() == 1 && beside.get_current() == 1 && beside.get_can_add(), "");
    beside.invoke_add();
    let moved = run.pump(&app, SLOW, |a| !a.get_busy());
    let chosen = || crate::wallets::first().map(|first| crate::wallets::chosen(&first));
    let second = crate::wallets::first().and_then(|first| crate::wallets::folder(&first, 2));
    run.check("a new wallet gets the next folder, empty so far", moved && !app.get_has_profile() && beside.get_current() == 2
        && !beside.get_failed() && chosen() == Some(2), &app.get_login_note());
    app.set_testnet(true);
    app.invoke_go_create();
    app.invoke_make(NEW_PASSWORD.into(), NEW_PASSWORD.into(), false);
    let made = run.pump(&app, SLOW, |a| a.get_page() == 1 || a.get_opening_loading() || !a.get_flow_error().is_empty() || !a.get_login_error().is_empty());
    let finished = app.get_page() == 1 || app.get_opening_loading();
    app.invoke_leave();
    run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("the second wallet is made in its own folder and opens at once", made && finished && app.get_has_profile()
        && second.as_ref().is_some_and(|dir| dir.join("profile.json").is_file()), &app.get_flow_error());
    beside.invoke_refresh();
    run.check("both wallets are listed, the second is the open one", beside.get_list().row_count() == 2 && beside.get_current() == 2, "");
    app.invoke_enter("1".into());
    let refused = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("the first wallet's password does not open the second", refused && app.get_page() == 0 && !app.get_login_error().is_empty(), &app.get_login_error());
    beside.invoke_pick(1);
    let back = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("the first wallet is chosen again", back && app.get_has_profile() && beside.get_current() == 1 && chosen() == Some(1), "");
    app.invoke_enter(NEW_PASSWORD.into());
    let refused = run.pump(&app, SLOW, |a| !a.get_busy());
    run.check("the second wallet's password does not open the first", refused && app.get_page() == 0 && !app.get_login_error().is_empty(), &app.get_login_error());
    app.invoke_enter("1".into());
    let opened = run.pump(&app, SLOW, |a| a.get_page() == 1 || !a.get_login_error().is_empty());
    run.pump(&app, QUICK, |a| !a.get_address_full().is_empty());
    run.check("the first wallet opens with its own password and is the same wallet", opened && app.get_page() == 1 && app.get_address_full() == mine.as_str(), &app.get_login_error());
    app.invoke_leave();
    run.pump(&app, QUICK, |a| !a.get_busy());
    drop(live);

    let passed = run.lines.len().saturating_sub(run.failed);
    run.lines.push(format!("passed {passed}, failed {}", run.failed));
    let text = run.lines.join("\n");
    println!("{text}");
    std::fs::write(dir.join("scenario.log"), text).map_err(|e| e.to_string())?;
    Ok(run.failed == 0)
}
