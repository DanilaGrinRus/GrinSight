//! A new wallet made in a small window over the open one.
//!
//! The new wallet's own process is started beside the open wallet's, for
//! the next free folder; it makes the wallet and is let go. The words it
//! gives are dropped at once: they are asked for at the first "Receive"
//! (ADR-079). The open wallet stays as it was. Going to the new one then is
//! the same switch as to any other wallet, with the password just typed. A
//! phone has one wallet process only: there the page of a new wallet stays,
//! as before.
use super::*;
use super::wallet_open::{password_problem, show_wallets, take_mnemonic};

/// The new wallet's process, ending: it may take a few seconds.
type Ending = std::thread::JoinHandle<()>;

thread_local! {
    /// The number and password of a wallet just made, until the owner goes
    /// to it or stays.
    static MADE: RefCell<Option<(u32, Zeroizing<String>)>> = const { RefCell::new(None) };
    /// It is waited for before the switch.
    static ENDING: RefCell<Option<Ending>> = const { RefCell::new(None) };
}

fn global(app: &App) -> crate::ui::NewWallet<'_> {
    app.global::<crate::ui::NewWallet>()
}

/// Everything secret let go, and the window closed: also when the open
/// wallet locks.
pub(super) fn close(app: &App) {
    MADE.with(|m| m.borrow_mut().take());
    let window = global(app);
    window.set_error(SharedString::new());
    window.set_busy(false);
    window.set_made(false);
    window.set_open(false);
}

/// The wallet is there: its name is kept, and the window asks whether to go to it.
pub(super) fn made(app: &App, ending: Ending, number: u32, password: Zeroizing<String>, name: &str) {
    ENDING.with(|e| *e.borrow_mut() = Some(ending));
    if let Some(first) = crate::wallets::first() {
        if !name.is_empty() {
            let _ = crate::wallets::rename(&first, number, name);
        }
    }
    show_wallets(app);
    let window = global(app);
    if !window.get_open() { return; }
    window.set_title(app.global::<crate::ui::Wallets>().invoke_title(i32::try_from(number).unwrap_or(1)));
    MADE.with(|m| *m.borrow_mut() = Some((number, password)));
    window.set_error(SharedString::new());
    window.set_made(true);
}

/// Whether "another wallet" opens the small window here (not on a phone).
pub(super) fn offered() -> bool {
    !cfg!(target_os = "android")
}

pub(super) fn open(app: &App) {
    close(app);
    global(app).set_testnet(app.get_testnet());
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
    window.on_make(move |name, first, second, count, allow_short| {
        let Some(app) = weak.upgrade() else { return };
        let window = global(&app);
        if window.get_busy() || window.get_made() { return; }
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
        spawn(&app, move || -> Result<(Ending, Zeroizing<String>), String> {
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
            drop(take_mnemonic(answer));
            // not waited for here: the window answers at once
            Ok((std::thread::spawn(move || drop(host)), first))
        }, move |app, out| {
            global(app).set_busy(false);
            match out {
                Ok((ending, password)) => made(app, ending, number, password, &name),
                Err(why) => global(app).set_error(why.into()),
            }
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
        // Nothing is asked of a new wallet: it takes the usual connection, or
        // everything through Tor as the one open now, gets
        // its message key and shows its first steps, as the first one does.
        let wizard = app.global::<crate::ui::Onboarding>();
        wizard.set_for_wallet(i32::try_from(number).unwrap_or(1));
        connection::for_a_new_wallet(&app);
        wizard.set_pending(true);
        wizard.set_key_due(true);
        app.global::<crate::ui::Settings>().set_first_steps_due(true);
        words_first::made(crate::wallets::first().and_then(|first| crate::wallets::folder(&first, number)), &password);
        // the same switch as to any other wallet, with the password just typed
        app.global::<crate::ui::Commands>().invoke_switch_wallet_with(i32::try_from(number).unwrap_or(0), password.as_str().into());
    });
}
