//! The money is locked while the letters go on (ADR-098), by the owner's
//! choice in the settings. The wallet's process holds the state and refuses by
//! itself; here are the time without use, the words and the password.
use super::*;
use crate::ui::{LockedMoney, Settings};
use std::sync::atomic::{AtomicBool, Ordering};

/// Without use for so long the money is locked.
const UNUSED: Duration = Duration::from_secs(5 * 60);
/// A lock that was refused, for a payment under way, is tried again.
const AGAIN: Duration = Duration::from_secs(30);

/// Something was refused because the money is locked: the next tick asks for
/// the password. The words of a refusal are made far from any window.
static WANTED: AtomicBool = AtomicBool::new(false);
/// A payment came and waits for the password.
static WAITS: AtomicBool = AtomicBool::new(false);
/// The window was left, and the money could not be locked yet.
static OWED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TRIED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

pub(super) fn refused() { WANTED.store(true, Ordering::SeqCst); }
pub(crate) fn payment_waits() { WAITS.store(true, Ordering::SeqCst); }

/// The window is locked or left: there is nobody to use the money. Called on
/// the thread that told the wallet so.
pub(super) fn after_leaving(client: &Client, chosen: bool) {
    if chosen { OWED.store(client.call("host.money.lock", json!({}), QUICK).is_err(), Ordering::SeqCst); }
}

pub(super) fn chosen(app: &App) -> bool { app.global::<Settings>().get_money_locks() }

fn clock() -> String { chrono::Local::now().format("%H:%M").to_string() }

/// As the wallet says it.
pub(super) fn apply(app: &App, locked: bool) {
    let window = app.global::<LockedMoney>();
    if window.get_locked() == locked { return; }
    window.set_locked(locked);
    window.set_since(if locked { clock() } else { String::new() }.into());
    window.set_refused(SharedString::new());
    if locked {
        OWED.store(false, Ordering::SeqCst);
    } else {
        WAITS.store(false, Ordering::SeqCst);
        window.set_waiting(false);
        window.set_asked(false);
    }
}

/// The wallet is closed: the next one begins anew.
pub(super) fn forget(app: &App) {
    for flag in [&WANTED, &WAITS, &OWED] { flag.store(false, Ordering::SeqCst); }
    TRIED.set(None);
    apply(app, false);
    let window = app.global::<LockedMoney>();
    window.set_busy(false);
    window.invoke_leave();
}

/// Why the wallet did not lock, in words.
fn why_not(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, message, .. } if name == "refused" => match message.as_str() {
            "payments are taken by themselves" => tr("The till or miner payouts take money by themselves. Switch them off first.",
                "Касса или выплаты майнеру принимают деньги сами. Сначала выключите их."),
            "a withdrawal is on its way" => tr("A withdrawal from the exchange is on its way. The money locks when it has arrived.",
                "Идёт вывод с биржи. Деньги запрутся, когда он придёт."),
            _ => tr("A payment is under way. The money locks when it is finished.",
                "Платёж ещё не закончен. Деньги запрутся, когда он завершится."),
        }.into(),
        other => say(other),
    }
}

fn lock(app: &App, by_hand: bool) {
    let Some(client) = client() else { return };
    TRIED.set(Some(crate::clock::now()));
    spawn(app, move || client.call("host.money.lock", json!({}), QUICK), move |app, answer| match answer {
        Ok(_) => { apply(app, true); read_wallet(app, false); }
        Err(why) if by_hand => app.global::<LockedMoney>().set_refused(why_not(&why).into()),
        // tried again later; nobody asked for it now
        Err(_) => {}
    });
}

fn unlock(app: &App, password: Zeroizing<String>) {
    let window = app.global::<LockedMoney>();
    if window.get_busy() { return; }
    let Some(client) = client() else { return };
    window.set_busy(true);
    window.set_error(SharedString::new());
    spawn(app, move || client.call_secret("host.money.unlock", json!({}), "password", &password, SLOW), |app, answer| {
        app.global::<LockedMoney>().set_busy(false);
        match answer {
            Ok(_) => { WANTED.store(false, Ordering::SeqCst); apply(app, false); read_wallet(app, false); }
            Err(why) => app.global::<LockedMoney>().set_error(say(&why).into()),
        }
    });
}

pub(super) fn wire(app: &App) {
    let window = app.global::<LockedMoney>();
    let weak = app.as_weak();
    window.on_lock_now(move || if let Some(app) = weak.upgrade() { lock(&app, true); });
    let weak = app.as_weak();
    window.on_unlock(move |password| {
        let password = Zeroizing::new(password.to_string());
        if let Some(app) = weak.upgrade() { unlock(&app, password); }
    });
}

/// Called four times a second, whatever page is open.
pub(super) fn tick(app: &App) {
    let window = app.global::<LockedMoney>();
    let wanted = WANTED.swap(false, Ordering::SeqCst);
    if window.get_locked() {
        if wanted && !window.get_asked() { window.invoke_ask(); }
        window.set_waiting(WAITS.load(Ordering::SeqCst));
        return;
    }
    let now = crate::clock::now();
    let open = matches!(app.get_page(), 1 | 4) && !app.get_busy();
    if !open { idle_lock::begin_anew(); }
    let due = OWED.load(Ordering::SeqCst) || (open && chosen(app) && idle_lock::untouched() >= UNUSED);
    if due && TRIED.get().is_none_or(|at| now.saturating_duration_since(at) >= AGAIN) { lock(app, false); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_to_lock_is_explained() {
        let said = |message: &str| why_not(&CallError::Rpc { code: -32011, name: "refused".into(), message: message.into() });
        let (payment, till, exchange) = (said("a payment is under way"), said("payments are taken by themselves"), said("a withdrawal is on its way"));
        assert!(payment != till && till != exchange && exchange != payment);
        assert_eq!(said("a reply is on its way through Tor"), payment);
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn the_mark_and_the_question_follow_the_wallet() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::locked_money::tests::the_mark_and_the_question_follow_the_wallet");
        let _window = crate::keys_tests::window()?;
        let app = App::new()?;
        let window = app.global::<LockedMoney>();
        tick(&app);
        refused();
        tick(&app);
        assert!(!window.get_asked(), "an unlocked wallet asks nothing");
        apply(&app, true);
        assert_eq!(window.get_since().len(), 5);
        refused();
        payment_waits();
        tick(&app);
        assert!(window.get_asked() && window.get_waiting());
        window.invoke_leave();
        tick(&app);
        assert!(!window.get_asked(), "asked once for one refusal");
        apply(&app, false);
        assert!(!window.get_waiting() && window.get_since().is_empty());
        apply(&app, true);
        forget(&app);
        assert!(!window.get_locked() && !window.get_asked());
        Ok(())
    }
}
