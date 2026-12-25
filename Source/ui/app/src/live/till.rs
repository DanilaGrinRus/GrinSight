//! 0.6.1: the page of the till: orders, the payment that comes for one and
//! what became of it. The orders are the host's; whether one is paid is read
//! from the wallet's own record of its payment each time.
use super::table::{csv, plain, save_table};
use super::*;
use crate::ui::{Till, TillOrder};

const SHEET: i32 = 29;
/// More rows than this are only in the file.
const SHOWN: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Order {
    id: String,
    number: u32,
    amount: u64,
    asked: u64,
    comment: String,
    at: u64,
    worth: String,
    slate_id: Option<String>,
    cancelled: bool,
    /// Payments the order was given up on; each may still have come.
    earlier: Vec<String>,
}

impl Order {
    fn read(v: &Value) -> Option<Self> {
        Some(Self {
            id: text(v, "id")?,
            number: u32::try_from(v.get("number")?.as_u64()?).ok()?,
            amount: v.get("amount")?.as_str()?.parse().ok()?,
            asked: v.get("asked")?.as_str()?.parse().ok()?,
            comment: foreign_line(&text(v, "comment").unwrap_or_default(), 200).text,
            at: v.get("at")?.as_u64()?,
            worth: foreign_line(&text(v, "worth").unwrap_or_default(), 200).text,
            slate_id: text(v, "slate_id"),
            cancelled: v.get("cancelled")?.as_bool()?,
            earlier: v.get("earlier").and_then(Value::as_array).into_iter().flatten()
                .filter_map(|id| id.as_str().map(str::to_owned)).collect(),
        })
    }
}

/// What the wallet said last, kept to show the orders again after an action.
#[derive(Default)]
struct Wallet {
    incoming: Vec<IncomingRow>,
    tip: Option<u64>,
    k_conf: u64,
    /// The payments that wait at the address: number and sum.
    waiting: Vec<(u64, u64)>,
}

#[derive(Default)]
struct Page {
    orders: Vec<Order>,
    current: String,
    wallet: Wallet,
    /// What the sound was already made for: the order and its state.
    heard: Option<(String, i32)>,
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::new(Page::default());
}

pub(super) fn open(app: &App) -> bool {
    app.get_sheet() == SHEET && matches!(app.get_page(), 1 | 4) && app.global::<crate::ui::Settings>().get_till_enabled()
}

pub(super) fn clear(app: &App) {
    PAGE.with_borrow_mut(|page| *page = Page::default());
    let till = app.global::<Till>();
    till.set_view(0);
    till.set_current(TillOrder::default());
    till.set_unit(SharedString::new());
    till.set_orders(model(Vec::new()));
    till.set_more(0);
    till.set_arrived(false);
    till.set_other(false);
    till.set_busy(false);
    till.set_auto(false);
    till.set_auto_ready(false);
    till.set_asking(false);
    for set in [Till::set_password, Till::set_amount, Till::set_comment, Till::set_error, Till::set_note] {
        set(&till, SharedString::new());
    }
}

/// A price in another money as GRIN, by the last trade of the exchange. The
/// sum is rounded up to what a buyer can type by hand: 0.01 GRIN, or 0.0001
/// for less than one GRIN.
fn in_grin(typed: &str, rate: &str) -> Option<u64> {
    let part = |text: &str| -> Option<(u128, u32)> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        if (whole.is_empty() && fraction.is_empty()) || whole.len() > 12 || fraction.len() > 12
            || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) { return None; }
        Some((format!("0{whole}{fraction}").parse().ok()?, u32::try_from(fraction.len()).ok()?))
    };
    let (price, price_places) = part(&typed.trim().replace(',', ".").replace([' ', '\u{202f}', '\u{a0}'], ""))?;
    let (rate, rate_places) = part(rate)?;
    if price == 0 || rate == 0 { return None; }
    let above = price.checked_mul(1_000_000_000)?.checked_mul(10u128.checked_pow(rate_places)?)?;
    let nano = above.div_ceil(rate.checked_mul(10u128.checked_pow(price_places)?)?);
    let step = if nano >= 1_000_000_000 { 10_000_000 } else { 100_000 };
    u64::try_from(nano.div_ceil(step).checked_mul(step)?).ok()
}

/// The sum in GRIN of what the seller typed, and the words about its rate.
/// A rate older than a quarter of an hour is not used.
fn worth(typed: &str, unit: &str, quotes: &slint::ModelRc<crate::ui::ExchangeQuote>) -> Option<(u64, String)> {
    use slint::Model;
    let quote = quotes.iter().find(|quote| quote.asset == unit && !quote.stale && !quote.rate.is_empty())?;
    let sum = in_grin(typed, &quote.rate)?;
    Some((sum, format!("{} {unit} · 1 GRIN ≈ {} {unit} · OrkoSwap · {}", typed.trim(), quote.rate, quote.at)))
}

pub(crate) fn counted(typed: &str, unit: &str, quotes: &slint::ModelRc<crate::ui::ExchangeQuote>) -> SharedString {
    worth(typed, unit, quotes).map_or_else(SharedString::new, |(sum, words)| format!("{} GRIN · {words}", amount(sum)).into())
}

/// The state of an order and its words. "Paid" is said of confirmations in
/// the chain and of nothing less.
fn stage(order: &Order, wallet: &Wallet) -> (i32, String) {
    if order.cancelled { return (4, tr("Closed with no payment", "Закрыт без оплаты").into()); }
    let Some(slate_id) = &order.slate_id else { return (0, tr("Waiting for the payment", "Ждём платёж").into()) };
    let Some(row) = wallet.incoming.iter().find(|row| &row.slate_id == slate_id) else {
        return (1, tr("The payment is being taken", "Платёж принимается").into());
    };
    if row.value != order.amount {
        // a record of another sum never pays this order
        return (5, tr("The payment did not come through.", "Платёж не состоялся.").into());
    }
    let Some(height) = row.kernel_height else {
        // Its block passed while the wallet was away, and the search found the money.
        if let Some(by) = row.found_by {
            return if row.found_settled {
                (3, fill(tr("Paid · in the chain by block {}", "Оплачен · в цепи к блоку {}"), &[&crate::sync::spaced(by)]))
            } else {
                (2, tr("In a block, being checked", "В блоке, проверяется").into())
            };
        }
        return if row.abandoned || row.key_reused || row.session_expired || row.signature_unknown {
            (5, tr("The payment did not come through.", "Платёж не состоялся.").into())
        } else {
            (1, tr("Accepted. Waiting for the buyer's wallet to sign and send it", "Принят. Ждём, пока кошелёк покупателя подпишет и отправит его").into())
        };
    };
    // a payment that was given up and came late is settled without that word
    if row.status == "confirmed" || row.found_settled {
        return (3, fill(tr("Paid · block {}", "Оплачен · блок {}"), &[&crate::sync::spaced(height)]));
    }
    match confirmations(Some(height), wallet.tip) {
        Some(have) if have < wallet.k_conf => (2, fill(tr("In a block · confirmations: {} of {}", "В блоке · подтверждений: {} из {}"), &[&have.to_string(), &wallet.k_conf.to_string()])),
        _ => (2, tr("In a block, being checked", "В блоке, проверяется").into()),
    }
}

/// A payment the order was given up on that is in the chain after all.
fn late<'a>(order: &Order, wallet: &'a Wallet) -> Option<&'a IncomingRow> {
    order.earlier.iter().find_map(|id| wallet.incoming.iter()
        .find(|row| &row.slate_id == id && (row.kernel_height.is_some() || row.found_by.is_some())))
}

/// The state with a word about money that came besides the payment of the
/// order: the seller has to know of it to give it back.
fn told(order: &Order, wallet: &Wallet) -> (i32, String) {
    let (state, mut words) = stage(order, wallet);
    if late(order, wallet).is_some() {
        if order.cancelled {
            return (state, tr("Closed, but its payment came later", "Закрыт, но оплата пришла позже").into());
        }
        words.push_str(" · ");
        words.push_str(tr("one more payment came for it", "по нему пришёл ещё один платёж"));
    }
    (state, words)
}

fn row(order: &Order, wallet: &Wallet) -> TillOrder {
    let (state, words) = told(order, wallet);
    TillOrder {
        id: order.id.as_str().into(),
        number: i32::try_from(order.number).unwrap_or(i32::MAX),
        amount: amount(order.amount).into(),
        comment: order.comment.as_str().into(),
        made: chat::civil_date(order.at).into(),
        worth: order.worth.as_str().into(),
        state,
        words: words.into(),
        moved: order.amount != order.asked,
        can_open: matches!(state, 1 | 5) && order.slate_id.is_some() && !order.cancelled,
    }
}

/// The payment that waits for exactly this order.
fn ask_of(order: &Order, wallet: &Wallet) -> Option<u64> {
    (order.slate_id.is_none() && !order.cancelled)
        .then(|| wallet.waiting.iter().find(|(_, sum)| *sum == order.amount).map(|(id, _)| *id)).flatten()
}

fn paint(app: &App) {
    let till = app.global::<Till>();
    let sound = PAGE.with_borrow_mut(|page| {
        let rows: Vec<_> = page.orders.iter().take(SHOWN).map(|order| row(order, &page.wallet)).collect();
        till.set_more(i32::try_from(page.orders.len().saturating_sub(rows.len())).unwrap_or(i32::MAX));
        till.set_orders(model(rows));
        let of_no_order = page.wallet.waiting.iter().any(|(_, sum)|
            !page.orders.iter().any(|o| o.slate_id.is_none() && !o.cancelled && o.amount == *sum));
        till.set_other(of_no_order);
        let Some(order) = page.orders.iter().find(|o| o.id == page.current) else {
            till.set_arrived(false);
            return false;
        };
        let shown = row(order, &page.wallet);
        let arrived = ask_of(order, &page.wallet).is_some();
        // heard once for a payment that came and once for a paid order
        let now = (order.id.clone(), if arrived { -1 } else { shown.state });
        let new = page.heard.as_ref() != Some(&now) && matches!(now.1, -1 | 3);
        page.heard = Some(now);
        till.set_current(shown);
        till.set_arrived(arrived);
        new
    });
    if sound && till.get_sound() && till.get_can_sound() && open(app) { chime(); }
}

#[cfg(windows)]
#[allow(unsafe_code)] // one call of the system with a constant
fn chime() {
    use windows::Win32::{System::Diagnostics::Debug::MessageBeep, UI::WindowsAndMessaging::MB_ICONASTERISK};
    // SAFETY: the call takes a number and touches no memory of ours
    let _ = unsafe { MessageBeep(MB_ICONASTERISK) };
}
/// The activity plays the sound (TillSound.java): it is asked by a file.
#[cfg(target_os = "android")]
fn chime() { crate::export_android::sound(); }
/// Linux has no call of its own for this: a player the desktop already has is asked.
#[cfg(target_os = "linux")]
fn chime() {
    let Some((program, args)) = player() else { return };
    let _ = std::thread::Builder::new().name("till-sound".into()).spawn(move || {
        use std::process::Stdio;
        let _ = std::process::Command::new(program).args(args)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    });
}
#[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
fn chime() {}

#[cfg(any(target_os = "linux", test))]
const SOUND: &str = "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga";
#[cfg(any(target_os = "linux", test))]
type Player = (&'static str, &'static [&'static str]);

/// The first player that is there. All but the first one need the sound file of the desktop.
#[cfg(any(target_os = "linux", test))]
fn player_among(there: impl Fn(&str) -> bool, sound: bool) -> Option<Player> {
    let players: [Player; 3] = [
        ("canberra-gtk-play", &["-i", "message-new-instant"]), ("pw-play", &[SOUND]), ("paplay", &[SOUND]),
    ];
    players.into_iter().find(|(program, args)| (sound || !args.contains(&SOUND)) && there(program))
}

#[cfg(target_os = "linux")]
fn player() -> Option<Player> {
    let path = std::env::var_os("PATH")?;
    player_among(
        |program| std::env::split_paths(&path).any(|dir| dir.is_absolute() && dir.join(program).is_file()),
        std::path::Path::new(SOUND).is_file(),
    )
}

/// Whether the till can be heard on this computer; without it no switch of the sound is shown.
fn can_sound() -> bool {
    #[cfg(target_os = "linux")]
    return player().is_some();
    #[cfg(not(target_os = "linux"))]
    cfg!(any(windows, target_os = "android"))
}

#[cfg(test)]
mod sound_tests {
    use super::*;

    #[test]
    fn a_player_is_asked_only_when_it_and_its_sound_are_there() {
        let named = |have: &[&str], sound| player_among(|program| have.contains(&program), sound).map(|(program, _)| program);
        assert_eq!(named(&["paplay", "pw-play"], true), Some("pw-play"));
        assert_eq!(named(&["paplay"], false), None, "no file to play");
        assert_eq!(named(&["paplay", "canberra-gtk-play"], false), Some("canberra-gtk-play"));
        assert_eq!(named(&[], true), None);
    }
}

/// Each reading of the wallet: the page follows it while it is open.
pub(super) fn show(app: &App, view: &View) {
    let till = app.global::<Till>();
    // a reading that failed says nothing
    if let (Some((on, ready)), false) = (view.till_auto, till.get_busy()) {
        till.set_auto(on);
        till.set_auto_ready(ready);
    }
    if !open(app) { return; }
    PAGE.with_borrow_mut(|page| page.wallet = Wallet {
        incoming: view.incoming.clone(),
        tip: view.history_tip,
        k_conf: view.k_conf,
        waiting: view.onion_sums.clone(),
    });
    paint(app);
    // the orders change with nobody at the screen
    if !till.get_busy() { read_orders(app, true); }
}

fn say_till(err: &CallError) -> String {
    let CallError::Rpc { name, .. } = err else { return say(err) };
    match name.as_str() {
        "till_unavailable" => tr("The orders could not be read. The wallet itself works.", "Заказы не удалось прочитать. Сам кошелёк работает."),
        "till_not_saved" => tr("The order could not be saved. Nothing was accepted.", "Заказ не удалось сохранить. Ничего не принято."),
        "till_full" => tr("The point of sale holds 5,000 orders and takes no more.", "В кассе 5000 заказов, больше она не принимает."),
        "till_same_sums" => tr("Too many open orders of this sum. Close some of them.", "Слишком много открытых заказов на эту сумму. Закройте часть из них."),
        "till_too_small" => tr("The smallest sum of an order is 0.001 GRIN.", "Наименьшая сумма заказа — 0,001 GRIN."),
        "till_gone" => tr("The buyer's wallet no longer waits. Ask them to send the payment again.", "Кошелёк покупателя больше не ждёт. Попросите отправить платёж ещё раз."),
        "till_other_sum" => tr("The sum of this payment is not the sum of the order.", "Сумма этого платежа не равна сумме заказа."),
        "till_paid" => tr("This order already has its payment or is closed.", "У этого заказа уже есть платёж, или он закрыт."),
        "till_old_payment" => tr("This payment was received before. It does not pay this order.", "Этот платёж уже был получен раньше. Заказ он не оплачивает."),
        "till_wallet_silent" => tr("The wallet did not answer. Try again.", "Кошелёк не ответил. Попробуйте ещё раз."),
        "till_not_accepted" => tr("The payment was not accepted. Ask the buyer to send it again.", "Платёж не принят. Попросите покупателя отправить его ещё раз."),
        _ => return say(err),
    }.to_string()
}

fn load(app: &App) {
    read_orders(app, false);
}

/// The orders of the host. `quiet`: read with nobody asking for it, so a
/// failure is not told and an action of the seller that runs is not ended.
fn read_orders(app: &App, quiet: bool) {
    let Some(client) = client() else { return };
    spawn(app, move || {
        let (mut rows, mut before) = (Vec::new(), Value::Null);
        loop {
            let mut page = client.call("host.till.list", json!({"before": before}), QUICK)?;
            if let Some(more) = page.get_mut("orders").and_then(Value::as_array_mut) { rows.append(more); }
            before = page.get("next").cloned().unwrap_or_default();
            if before.is_null() { return Ok(rows); }
        }
    }, move |app, reply: Result<Vec<Value>, CallError>| {
        let till = app.global::<Till>();
        if !quiet { till.set_busy(false); }
        if !open(app) { return; }
        match reply {
            Ok(rows) => {
                PAGE.with_borrow_mut(|page| page.orders = rows.iter().filter_map(Order::read).collect());
                paint(app);
            }
            Err(_) if quiet => {}
            Err(why) => till.set_error(say_till(&why).into()),
        }
    });
}

/// Switch the acceptance without pressing on with the password, or off.
fn by_itself(app: &App, password: Option<SharedString>) {
    let till = app.global::<Till>();
    if till.get_busy() { return; }
    let Some(client) = client() else { return };
    let on = password.is_some();
    till.set_error(SharedString::new());
    till.set_busy(true);
    spawn(app, move || match password {
        Some(password) => client.call_secret("host.till.auto", json!({"on": true}), "password", &password, SLOW),
        None => client.call("host.till.auto", json!({"on": false}), QUICK),
    }, move |app, reply| {
        let till = app.global::<Till>();
        till.set_busy(false);
        match reply {
            Ok(_) => {
                till.set_password(SharedString::new());
                till.set_asking(false);
            }
            Err(why) => {
                let unread = matches!(&why, CallError::Rpc { name, message, .. } if name == "refused" && message.contains("till"));
                till.set_error(if unread {
                    tr("The orders could not be read. The wallet itself works.", "Заказы не удалось прочитать. Сам кошелёк работает.").into()
                } else { super::miner::say_miner(&why).into() });
                // still on, as far as is known: the page with its button must not go away
                if till.get_auto() && !on {
                    let settings = app.global::<crate::ui::Settings>();
                    settings.set_till_enabled(true);
                    settings.invoke_save();
                }
            }
        }
        refresh(app);
    });
}

/// One change of the orders, then the whole list again.
fn change(app: &App, method: &'static str, params: Value, wait: Duration, done: impl FnOnce(&App, &Value) + Send + 'static) {
    let till = app.global::<Till>();
    if !open(app) || till.get_busy() { return; }
    let Some(client) = client() else { return };
    till.set_error(SharedString::new());
    till.set_note(SharedString::new());
    till.set_busy(true);
    spawn(app, move || client.call(method, params, wait), move |app, reply| {
        if !open(app) { return app.global::<Till>().set_busy(false); }
        match reply {
            Ok(reply) => done(app, &reply),
            Err(why) => app.global::<Till>().set_error(say_till(&why).into()),
        }
        load(app);
        refresh(app);
    });
}

fn table(orders: &[Order], wallet: &Wallet) -> String {
    let head = [tr("Order No.", "Заказ"), tr("Made (UTC)", "Создан (UTC)"), tr("Sum, GRIN", "Сумма, GRIN"), tr("Price and rate", "Цена и курс"), tr("What for", "За что"),
        tr("State", "Состояние"), tr("Block", "Блок"), tr("Payment ID", "Номер платежа")];
    csv(head, orders.iter().map(|order| {
        let paid = order.slate_id.as_ref().and_then(|id| wallet.incoming.iter().find(|row| &row.slate_id == id))
            .or_else(|| late(order, wallet).filter(|_| order.slate_id.is_none()));
        [order.number.to_string(), crate::report_time(order.at), plain(order.amount), order.worth.clone(), order.comment.clone(), told(order, wallet).1,
            paid.and_then(|row| row.kernel_height.or(row.found_by)).map(|h| h.to_string()).unwrap_or_default(),
            order.slate_id.clone().or_else(|| paid.map(|row| row.slate_id.clone())).unwrap_or_default()]
    }))
}

fn save(app: &App) {
    let till = app.global::<Till>();
    if !open(app) || till.get_busy() { return; }
    #[cfg(not(target_os = "android"))]
    till.set_note(SharedString::new());
    let bytes = PAGE.with_borrow(|page| table(&page.orders, &page.wallet)).into_bytes();
    save_table(app, "grinsight-sales.csv", bytes, |app, busy| app.global::<Till>().set_busy(busy), |app, words| app.global::<Till>().set_note(words));
}

pub(super) fn wire(app: &App) {
    let till = app.global::<Till>();
    till.set_can_sound(can_sound());
    till.on_counted(|typed, unit, quotes| counted(&typed, &unit, &quotes));
    let weak = app.as_weak();
    till.on_load(move || {
        let Some(app) = weak.upgrade() else { return };
        let till = app.global::<Till>();
        till.set_error(SharedString::new());
        // an action of the seller that runs is ended by its own answer only
        let busy = till.get_busy();
        till.set_busy(true);
        read_orders(&app, busy);
        refresh(&app);
    });
    let weak = app.as_weak();
    till.on_make(move |typed, comment| {
        let Some(app) = weak.upgrade() else { return };
        let unit = app.global::<Till>().get_unit();
        let (sum, worth) = if unit.is_empty() {
            match parse_amount(&typed) {
                Ok(sum) => (sum, String::new()),
                Err(why) => return app.global::<Till>().set_error(amount_error(why).into()),
            }
        } else {
            match worth(&typed, &unit, &app.global::<crate::ui::Marketplace>().get_quotes()) {
                Some(found) => found,
                None => return app.global::<Till>().set_error(tr("There is no fresh rate for this sum. Type the sum in GRIN.",
                    "Для этой суммы нет свежего курса. Введите сумму в GRIN.").into()),
            }
        };
        let comment = comment.trim();
        if comment.chars().count() > 200 {
            return app.global::<Till>().set_error(tr("The note is longer than 200 characters.", "Комментарий длиннее 200 знаков.").into());
        }
        change(&app, "host.till.open", json!({"amount": sum.to_string(), "comment": comment, "worth": worth}), QUICK, |app, made| {
            let Some(order) = Order::read(made) else { return };
            PAGE.with_borrow_mut(|page| {
                page.current.clone_from(&order.id);
                page.orders.insert(0, order);
            });
            paint(app);
            app.global::<Till>().set_view(1);
        });
    });
    let weak = app.as_weak();
    till.on_accept(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some((order, ask)) = PAGE.with_borrow(|page| {
            let order = page.orders.iter().find(|o| o.id == page.current)?;
            Some((order.id.clone(), ask_of(order, &page.wallet)?))
        }) else { return };
        change(&app, "host.till.accept", json!({"order": order, "ask": ask}), SIGN, |app, answer| {
            if answer.get("reply_queued").and_then(Value::as_bool) != Some(true) {
                app.global::<Till>().set_note(tr("The reply is saved, but Tor did not take it. Give it to the buyer from “All payments”.",
                    "Ответ сохранён, но Tor его не принял. Передайте его покупателю из «Всех платежей».").into());
            }
        });
    });
    let weak = app.as_weak();
    till.on_auto_on(move |password| {
        let Some(app) = weak.upgrade() else { return };
        if password.is_empty() {
            return app.global::<Till>().set_error(tr("Enter a password", "Введите пароль").into());
        }
        by_itself(&app, Some(password));
    });
    let weak = app.as_weak();
    till.on_auto_off(move || {
        if let Some(app) = weak.upgrade() { by_itself(&app, None); }
    });
    let weak = app.as_weak();
    till.on_release(move || {
        let Some(app) = weak.upgrade() else { return };
        let order = PAGE.with_borrow(|page| page.current.clone());
        change(&app, "host.till.release", json!({"order": order}), QUICK, |_, _| {});
    });
    let weak = app.as_weak();
    till.on_cancel(move || {
        let Some(app) = weak.upgrade() else { return };
        let order = PAGE.with_borrow(|page| page.current.clone());
        change(&app, "host.till.cancel", json!({"order": order}), QUICK, |_, _| {});
    });
    let weak = app.as_weak();
    till.on_show(move |id| {
        let Some(app) = weak.upgrade() else { return };
        let till = app.global::<Till>();
        if till.get_busy() { return; }
        PAGE.with_borrow_mut(|page| {
            page.current = id.to_string();
            // an order that was paid before is opened without the sound
            page.heard = page.orders.iter().find(|o| o.id == page.current).filter(|o| ask_of(o, &page.wallet).is_none())
                .map(|o| (o.id.clone(), row(o, &page.wallet).state));
        });
        till.set_error(SharedString::new());
        till.set_note(SharedString::new());
        paint(&app);
        till.set_view(1);
    });
    {
        let weak = app.as_weak();
        till.on_save(move || {
            if let Some(app) = weak.upgrade() { save(&app); }
        });
    }
}

/// The page with made-up orders, for the pictures and the layout.
#[cfg(test)]
pub(crate) fn sample(app: &App, orders: &Value, view: Value) {
    let rows = |v: &Value| v.as_array().map(|rows| rows.iter().filter_map(Order::read).collect()).unwrap_or_default();
    let incoming = view.get("incoming").and_then(Value::as_array).into_iter().flatten().map(|r| IncomingRow {
        slate_id: text(r, "slate_id").unwrap_or_default(), status: text(r, "status").unwrap_or_default(),
        kernel_height: r.get("height").and_then(Value::as_u64),
        // the payment of an order has its sum
        value: orders.as_array().into_iter().flatten().find(|o| o.get("slate_id") == r.get("slate_id"))
            .and_then(|o| o.get("amount")?.as_str()?.parse().ok()).unwrap_or_default(), ..IncomingRow::default()
    }).collect();
    let waiting = view.get("waiting").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|w| Some((w.get(0)?.as_u64()?, w.get(1)?.as_u64()?))).collect();
    PAGE.with_borrow_mut(|page| {
        page.orders = rows(orders);
        page.wallet = Wallet { incoming, tip: Some(4_150_130), k_conf: 10, waiting };
        page.current = text(&view, "current").unwrap_or_default();
    });
    paint(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(id: &str, amount: u64, slate: Option<&str>) -> Order {
        Order { id: id.into(), number: 7, amount, asked: 2_500_000_000, comment: "Кофе".into(), at: 1_797_950_000, worth: String::new(),
            slate_id: slate.map(str::to_owned), cancelled: false, earlier: Vec::new() }
    }

    fn row_of(slate: &str, status: &str, height: Option<u64>) -> IncomingRow {
        IncomingRow { slate_id: slate.into(), status: status.into(), kernel_height: height, value: 5, ..IncomingRow::default() }
    }

    #[test]
    fn a_closed_order_paid_later_is_told_and_filed_with_its_payment() {
        let mut closed = order("a", 5, None);
        closed.cancelled = true;
        closed.earlier = vec!["late".into()];
        let mut wallet = Wallet { tip: Some(200), k_conf: 10, ..Wallet::default() };
        let plain = told(&closed, &wallet).1;
        assert!(!table(std::slice::from_ref(&closed), &wallet).contains("late"));
        wallet.incoming = vec![row_of("late", "preliminary", Some(150))];
        let (state, words) = told(&closed, &wallet);
        assert_eq!(state, 4);
        assert!(words != plain && !words.contains(plain.as_str()), "{words}");
        let file = table(std::slice::from_ref(&closed), &wallet);
        assert!(file.contains("late") && file.contains("150"), "{file}");
    }

    /// "Paid" needs the chain; a rollback takes it back.
    #[test]
    fn a_price_in_other_money_is_counted_up_to_a_sum_a_buyer_can_type() {
        for (typed, rate, nano) in [("5", "0.015", Some(333_340_000_000u64)), ("0,01", "0.015", Some(666_700_000)), ("3", "0.015", Some(200_000_000_000)),
            ("1 000", "0.02", Some(50_000_000_000_000)), ("0.0001", "0.00000015", Some(666_670_000_000)), (".5", "1", Some(500_000_000)),
            ("0", "0.015", None), ("5", "0", None), ("", "1", None), ("1.2.3", "1", None), ("-5", "1", None), ("5", "", None),
            ("999999999999", "0.000000000001", None)] {
            assert_eq!(in_grin(typed, rate), nano, "{typed} at {rate}");
        }
        let quote = |stale| slint::ModelRc::new(slint::VecModel::from(vec![crate::ui::ExchangeQuote {
            asset: "USDT".into(), rate: "0.015".into(), at: "14:05 UTC".into(), stale, ..Default::default() }]));
        let (sum, words) = worth("5", "USDT", &quote(false)).unwrap_or_default();
        assert_eq!(sum, 333_340_000_000);
        assert!(words.contains("OrkoSwap") && words.contains("14:05 UTC") && words.contains("0.015"), "{words}");
        assert_eq!(worth("5", "USDT", &quote(true)), None, "an old rate is not used");
        assert_eq!(worth("5", "BTC", &quote(false)), None);
    }

    #[test]
    fn an_order_is_paid_only_by_the_chain_and_follows_it_back() {
        let bound = order("a", 5, Some("s"));
        let at = |rows: Vec<IncomingRow>, tip| stage(&bound, &Wallet { incoming: rows, tip: Some(tip), k_conf: 10, waiting: Vec::new() });
        assert_eq!(stage(&order("a", 5, None), &Wallet::default()).0, 0);
        assert_eq!(at(Vec::new(), 100).0, 1);
        assert_eq!(at(vec![row_of("other", "confirmed", Some(90))], 100).0, 1, "another payment pays nothing here");
        assert_eq!(at(vec![row_of("s", "waiting", None)], 100).0, 1);
        let (state, words) = at(vec![row_of("s", "preliminary", Some(98))], 100);
        assert!(state == 2 && words.contains("3 of 10"), "{words}");
        assert_eq!(at(vec![row_of("s", "confirmed", Some(90))], 100).0, 3);
        assert_eq!(at(vec![row_of("s", "waiting", None)], 91).0, 1, "the block was taken back");
        assert_eq!(at(vec![IncomingRow { value: 4, ..row_of("s", "confirmed", Some(90)) }], 100).0, 5, "a record of another sum");
        assert_eq!(plain(12_500_000_000_000), "12500.00");
        assert_eq!(at(vec![IncomingRow { abandoned: true, ..row_of("s", "waiting", None) }], 100).0, 5);
        assert_eq!(at(vec![IncomingRow { abandoned: true, ..row_of("s", "confirmed", Some(90)) }], 100).0, 3, "late, and in the chain");
        // the block came while the wallet was away: the search found the money
        let found = |settled| IncomingRow { abandoned: true, found_by: Some(90), found_settled: settled, ..row_of("s", "not_confirmed", None) };
        assert_eq!(at(vec![found(false)], 95).0, 2);
        let (state, words) = at(vec![found(true)], 100);
        assert!(state == 3 && words.contains("by block 90"), "{words}");
        assert_eq!(at(vec![IncomingRow { value: 4, ..found(true) }], 100).0, 5, "a record of another sum");
        assert_eq!(stage(&Order { cancelled: true, ..order("a", 5, None) }, &Wallet::default()).0, 4);
    }

    #[test]
    fn a_second_payment_of_an_order_is_told_to_the_seller() {
        let wallet = Wallet { incoming: vec![row_of("s", "confirmed", Some(90)), row_of("late", "confirmed", Some(95))], tip: Some(120), k_conf: 10, waiting: Vec::new() };
        let twice = Order { earlier: vec!["late".into()], ..order("a", 5, Some("s")) };
        let (state, words) = told(&twice, &wallet);
        assert!(state == 3 && words.contains("one more payment"), "{words}");
        let never = Order { earlier: vec!["never".into()], ..order("a", 5, Some("s")) };
        assert_eq!(told(&never, &wallet), stage(&never, &wallet));
        assert!(!row(&twice, &wallet).can_open);
        let late = Wallet { incoming: vec![IncomingRow { abandoned: true, found_settled: true, ..row_of("s", "preliminary", Some(90)) }], ..Wallet::default() };
        assert_eq!(stage(&order("a", 5, Some("s")), &late).0, 3, "given up, came late, and lies deep enough");
        assert!(row(&order("a", 5, Some("absent")), &wallet).can_open);
        assert!(!row(&order("a", 5, None), &wallet).can_open);
    }

    #[test]
    fn a_waiting_payment_is_of_the_order_with_exactly_its_sum() {
        let wallet = Wallet { waiting: vec![(1, 2_500_001_000), (2, 2_500_000_000)], ..Wallet::default() };
        assert_eq!(ask_of(&order("a", 2_500_000_000, None), &wallet), Some(2));
        assert_eq!(ask_of(&order("b", 2_500_001_000, None), &wallet), Some(1));
        assert_eq!(ask_of(&order("c", 2_500_002_000, None), &wallet), None);
        assert_eq!(ask_of(&order("a", 2_500_000_000, Some("s")), &wallet), None);
        assert_eq!(ask_of(&Order { cancelled: true, ..order("a", 2_500_000_000, None) }, &wallet), None);
    }

    #[test]
    fn the_file_of_sales_is_a_plain_table_and_no_formula() {
        let mut odd = order("a", 2_500_001_000, Some("abcd"));
        odd.comment = "=HYPERLINK(\"x\";1)".into();
        odd.worth = "5 USDT · 1 GRIN ≈ 0.015 USDT".into();
        let wallet = Wallet { incoming: vec![row_of("abcd", "confirmed", Some(4_150_123))], tip: Some(4_150_140), k_conf: 10, waiting: Vec::new() };
        let file = table(&[odd, order("b", 1, None)], &wallet);
        let lines: Vec<_> = file.trim_start_matches('\u{feff}').lines().collect();
        assert_eq!(lines.len(), 3);
        let first = lines.get(1).copied().unwrap_or_default();
        assert!(first.starts_with("\"7\";\"") && first.contains(";\"2.500001\";\"5 USDT · 1 GRIN ≈ 0.015 USDT\";\"'=HYPERLINK(\"\"x\"\";1)\";") && first.ends_with("\"4150123\";\"abcd\""), "{first}");
        assert!(lines.iter().all(|line| line.matches("\";\"").count() >= 7));
    }

    #[test]
    fn every_refusal_of_the_till_has_words() {
        let said = |name: &str| say_till(&CallError::Rpc { code: -32070, name: name.into(), message: "do-not-echo".into() });
        let known = ["till_unavailable", "till_not_saved", "till_full", "till_same_sums", "till_gone", "till_other_sum", "till_paid", "till_not_accepted", "till_too_small"];
        let words: std::collections::BTreeSet<_> = known.iter().map(|name| said(name)).collect();
        assert_eq!(words.len(), known.len());
        assert!(words.iter().all(|line| !line.contains("do-not-echo")));
    }
}
