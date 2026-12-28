//! A new wallet made in a small window over the open one.
//!
//! The new wallet's own process is started beside the open wallet's, for
//! the next free folder; it makes the wallet, gives its words, takes three
//! of them back and is let go. The open wallet stays as it was. Going to the
//! new one then is the same switch as to any other wallet, with the password
//! just typed. A phone has one wallet process only: there the page of a new
//! wallet stays, as before.
use super::*;
use super::wallet_open::{password_problem, show_wallets, take_mnemonic, three_of};

/// The wallet being made: its process, number, password and words.
struct Making {
    host: Host,
    number: u32,
    password: Zeroizing<String>,
    phrase: Zeroizing<String>,
    ask: [usize; 3],
    name: String,
}

thread_local! {
    static MAKING: RefCell<Option<Making>> = const { RefCell::new(None) };
    /// The number and password of a wallet made and checked, until the
    /// owner goes to it or stays.
    static MADE: RefCell<Option<(u32, Zeroizing<String>)>> = const { RefCell::new(None) };
    /// The new wallet's process, ending; it is waited for before the switch.
    static ENDING: RefCell<Option<std::thread::JoinHandle<()>>> = const { RefCell::new(None) };
}

fn global(app: &App) -> crate::ui::NewWallet<'_> {
    app.global::<crate::ui::NewWallet>()
}

/// Everything secret let go, and the window closed: also when the open
/// wallet locks.
pub(super) fn close(app: &App) {
    // a wallet process still at work ends off the window's thread
    if let Some(making) = MAKING.with(|m| m.borrow_mut().take()) {
        std::thread::spawn(move || drop(making));
    }
    MADE.with(|m| m.borrow_mut().take());
    // O74: copied words stay on the clipboard for the minute promised on the
    // screen: the owner closes this window to paste them somewhere
    let window = global(app);
    window.set_words(model(Vec::new()));
    window.set_line(SharedString::new());
    window.set_ask(model(Vec::new()));
    window.set_error(SharedString::new());
    window.set_busy(false);
    window.set_step(0);
    window.set_open(false);
    if !app.get_words_line().is_empty() && app.get_page() == 1 && app.get_sheet() != 8 && app.get_sheet() != 25 {
        app.set_words_line(SharedString::new());
    }
}

/// The words of the wallet being made, on their step of the window.
fn show_words(window: &crate::ui::NewWallet<'_>, phrase: &str) {
    let words: Vec<SharedString> = phrase.split_whitespace().map(SharedString::from).collect();
    window.set_line(words.iter().map(SharedString::as_str).collect::<Vec<_>>().join(" ").into());
    window.set_words(model(words));
    window.set_step(1);
}

/// The wallet is made: its process and words are kept until the three
/// words come back, and the words are shown.
pub(super) fn made(app: &App, host: Host, number: u32, phrase: Zeroizing<String>, password: Zeroizing<String>, name: String) {
    let window = global(app);
    let count = phrase.split_whitespace().count();
    if !crate::words::whole(count) {
        return window.set_error(tr("The wallet sent no words", "Кошелёк не прислал слова").into());
    }
    let ask = three_of(count);
    window.set_ask(model(ask.iter().map(|n| i32::try_from(*n).unwrap_or(1)).collect()));
    show_words(&window, &phrase);
    MAKING.with(|m| *m.borrow_mut() = Some(Making { host, number, password, phrase, ask, name }));
}

/// Whether "another wallet" opens the small window here (not on a phone).
pub(super) fn offered() -> bool {
    !cfg!(target_os = "android")
}

pub(super) fn open(app: &App) {
    close(app);
    global(app).set_open(true);
}

pub(super) fn wire(app: &App) {
    let window = global(app);
    let weak = app.as_weak();
    window.on_cancel(move || { if let Some(app) = weak.upgrade() { if !global(&app).get_busy() { close(&app); } } });
    let weak = app.as_weak();
    window.on_by_words(move || {
        let Some(app) = weak.upgrade() else { return };
        close(&app);
        // A free folder, and there the page of restoring from the words
        with(|f| f.switch_to = Some((0, OpenMode::Restore)));
        app.invoke_leave();
    });
    let weak = app.as_weak();
    window.on_copy_words(move || {
        let Some(app) = weak.upgrade() else { return false };
        app.set_words_line(global(&app).get_line());
        app.invoke_copy_words()
    });
    let weak = app.as_weak();
    window.on_make(move |name, first, second, count, allow_short| {
        let Some(app) = weak.upgrade() else { return };
        let window = global(&app);
        if window.get_busy() || window.get_step() != 0 { return; }
        let first = Zeroizing::new(first.to_string());
        let mut second = second.to_string();
        let problem = password_problem(&first, &second, allow_short);
        second.zeroize();
        if let Some(problem) = problem {
            return window.set_error(problem.into());
        }
        let Some(start) = crate::wallets::first() else { return };
        let Some(number) = crate::wallets::free(&start) else {
            return window.set_error(tr("There is no room for another wallet", "Места для ещё одного кошелька нет").into());
        };
        let Some(profile) = crate::wallets::folder(&start, number) else { return };
        let settings = with(|f| f.network_settings.clone());
        let Ok(latest) = settings.read() else {
            return window.set_error(tr("Network settings could not be read", "Не удалось прочитать настройки сети").into());
        };
        let policy = latest.configuration.policy;
        let (program, mut base) = with(|f| (f.program.clone(), f.base_args.clone()));
        if !crate::wallets::point(&mut base, &profile) { return; }
        let args = crate::chosen_args(&base, policy.direct, policy.tor_off, policy.nostr_off);
        let network = if app.get_testnet() { "test" } else { "main" };
        // 12, 18 or 24 words, as on the page of a new wallet
        let count = match count { count @ (12 | 18 | 24) => count, _ => 24 };
        let name = name.trim().to_string();
        window.set_error(SharedString::new());
        window.set_busy(true);
        spawn(&app, move || -> Result<(Host, Zeroizing<String>, Zeroizing<String>), String> {
            let notes: Notes = Arc::new(Mutex::new(VecDeque::new()));
            let host = open_host(&program, &args, notes)?;
            let status = host.client().call("host.status", json!({}), QUICK).map_err(|e| e.to_string())?;
            if status.get("profile").and_then(Value::as_str) != Some("none") {
                return Err(tr("This folder already holds a wallet", "В этой папке уже есть кошелёк").into());
            }
            let answer = host.client().call_secret(
                "host.profile.create",
                json!({ "network": network, "allow_short_password": allow_short, "require_backup_confirmation": true, "word_count": count }),
                "password",
                &first,
                SLOW,
            ).map_err(|e| say(&e))?;
            Ok((host, take_mnemonic(answer), first))
        }, move |app, out| {
            let window = global(app);
            window.set_busy(false);
            if !window.get_open() { return; }
            match out {
                Ok((host, phrase, password)) => made(app, host, number, phrase, password, name),
                Err(why) => window.set_error(why.into()),
            }
        });
    });
    let weak = app.as_weak();
    window.on_written(move || {
        let Some(app) = weak.upgrade() else { return };
        let window = global(&app);
        // the words leave the window with their step; copied ones stay on the
        // clipboard for their minute (O74)
        window.set_words(model(Vec::new()));
        window.set_line(SharedString::new());
        window.set_error(SharedString::new());
        window.set_step(2);
    });
    let weak = app.as_weak();
    window.on_again(move || {
        let Some(app) = weak.upgrade() else { return };
        let window = global(&app);
        if window.get_busy() || window.get_step() != 2 { return; }
        // the words are kept for the check of the three; they are shown from there
        let Some(phrase) = MAKING.with(|m| m.borrow().as_ref().map(|making| making.phrase.clone())) else { return };
        window.set_error(SharedString::new());
        show_words(&window, &phrase);
    });
    let weak = app.as_weak();
    window.on_check(move |a, b, c| {
        let Some(app) = weak.upgrade() else { return };
        let window = global(&app);
        if window.get_busy() || window.get_step() != 2 { return; }
        let typed = [a.trim().to_string(), b.trim().to_string(), c.trim().to_string()];
        let checked = MAKING.with(|m| {
            let m = m.borrow();
            let making = m.as_ref()?;
            let words: Vec<&str> = making.phrase.split_whitespace().collect();
            let wrong = making.ask.iter().zip(&typed).find(|(n, typed)| {
                !words.get(n.saturating_sub(1)).is_some_and(|word| word.eq_ignore_ascii_case(typed))
            }).map(|(n, _)| *n);
            let [first, second, third] = making.ask;
            Some((wrong, making.host.client().clone(), making.password.clone(),
                Zeroizing::new(format!("{first} {} {second} {} {third} {}", typed[0], typed[1], typed[2]))))
        });
        let Some((wrong, client, password, numbered)) = checked else { return };
        if let Some(n) = wrong {
            return window.set_error(fill(tr("Word No. {} does not match. Check your copy or look at the words again.", "Слово № {} не совпало. Сверьтесь с записью или посмотрите слова ещё раз."), &[&n.to_string()]).into());
        }
        window.set_busy(true);
        spawn(&app, move || client.call_secrets("host.profile.complete_backup", json!({}), &[("password", &password), ("words", &numbered)], SLOW),
            |app, result| {
                let window = global(app);
                window.set_busy(false);
                if let Err(e) = result {
                    return window.set_error(say(&e).into());
                }
                // the new wallet's process is let go; the words with it
                let Some(making) = MAKING.with(|m| m.borrow_mut().take()) else { return };
                let Making { host, number, password, name, .. } = making;
                // it may take a few seconds to end: not on the window's thread
                let ending = std::thread::spawn(move || drop(host));
                ENDING.with(|e| *e.borrow_mut() = Some(ending));
                if let Some(first) = crate::wallets::first() {
                    if !name.is_empty() {
                        let _ = crate::wallets::rename(&first, number, &name);
                    }
                }
                show_wallets(app);
                window.set_title(app.global::<crate::ui::Wallets>().invoke_title(i32::try_from(number).unwrap_or(1)));
                MADE.with(|m| *m.borrow_mut() = Some((number, password)));
                window.set_error(SharedString::new());
                window.set_step(3);
            });
    });
    let weak = app.as_weak();
    window.on_stay(move || { if let Some(app) = weak.upgrade() { close(&app); } });
    let weak = app.as_weak();
    window.on_go(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some((number, password)) = MADE.with(|m| m.borrow_mut().take()) else { return close(&app) };
        close(&app);
        // the new wallet's own process must be gone before it is opened again
        if let Some(ending) = ENDING.with(|e| e.borrow_mut().take()) {
            let _ = ending.join();
        }
        // the same switch as to any other wallet, with the password just typed
        app.global::<crate::ui::Commands>().invoke_switch_wallet_with(i32::try_from(number).unwrap_or(0), password.as_str().into());
    });
}
