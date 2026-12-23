//! 0.6.1: the page of the till: orders, the payment that comes for one and
//! what became of it. The orders are the host's; whether one is paid is read
//! from the wallet's own record of its payment each time.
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
    slate_id: Option<String>,
    cancelled: bool,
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
            slate_id: text(v, "slate_id"),
            cancelled: v.get("cancelled")?.as_bool()?,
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

fn open(app: &App) -> bool {
    app.get_sheet() == SHEET && matches!(app.get_page(), 1 | 4) && app.global::<crate::ui::Settings>().get_till_enabled()
}

pub(super) fn clear(app: &App) {
    PAGE.with_borrow_mut(|page| *page = Page::default());
    let till = app.global::<Till>();
    till.set_view(0);
    till.set_current(TillOrder::default());
    till.set_orders(model(Vec::new()));
    till.set_more(0);
    till.set_arrived(false);
    till.set_other(false);
    till.set_busy(false);
    for set in [Till::set_amount, Till::set_comment, Till::set_error, Till::set_note] {
        set(&till, SharedString::new());
    }
}

/// The state of an order and its words. "Paid" is said of confirmations in
/// the chain and of nothing less.
fn stage(order: &Order, wallet: &Wallet) -> (i32, String) {
    if order.cancelled { return (4, tr("Closed with no payment", "Закрыт без оплаты").into()); }
    let Some(slate_id) = &order.slate_id else { return (0, tr("Waiting for the payment", "Ждём платёж").into()) };
    let Some(row) = wallet.incoming.iter().find(|row| &row.slate_id == slate_id) else {
        return (1, tr("The payment is being taken", "Платёж принимается").into());
    };
    let Some(height) = row.kernel_height else {
        return if row.abandoned || row.key_reused || row.session_expired || row.signature_unknown {
            (5, tr("The payment did not come through. Make a new order.", "Платёж не состоялся. Создайте новый заказ.").into())
        } else {
            (1, tr("Accepted. Waiting for the buyer's wallet to sign and send it", "Принят. Ждём, пока кошелёк покупателя подпишет и отправит его").into())
        };
    };
    if row.status == "confirmed" {
        return (3, fill(tr("Paid · block {}", "Оплачен · блок {}"), &[&crate::sync::spaced(height)]));
    }
    match confirmations(Some(height), wallet.tip) {
        Some(have) if have < wallet.k_conf => (2, fill(tr("In a block · confirmations: {} of {}", "В блоке · подтверждений: {} из {}"), &[&have.to_string(), &wallet.k_conf.to_string()])),
        _ => (2, tr("In a block, being checked", "В блоке, проверяется").into()),
    }
}

fn row(order: &Order, wallet: &Wallet) -> TillOrder {
    let (state, words) = stage(order, wallet);
    TillOrder {
        id: order.id.as_str().into(),
        number: i32::try_from(order.number).unwrap_or(i32::MAX),
        amount: amount(order.amount).into(),
        comment: order.comment.as_str().into(),
        made: chat::civil_date(order.at).into(),
        state,
        words: words.into(),
        moved: order.amount != order.asked,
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
#[cfg(not(windows))]
fn chime() {}

/// Each reading of the wallet: the page follows it while it is open.
pub(super) fn show(app: &App, view: &View) {
    if !open(app) { return; }
    PAGE.with_borrow_mut(|page| page.wallet = Wallet {
        incoming: view.incoming.clone(),
        tip: view.history_tip,
        k_conf: view.k_conf,
        waiting: view.onion_sums.clone(),
    });
    paint(app);
}

fn say_till(err: &CallError) -> String {
    let CallError::Rpc { name, .. } = err else { return say(err) };
    match name.as_str() {
        "till_unavailable" => tr("The orders could not be read. The wallet itself works.", "Заказы не удалось прочитать. Сам кошелёк работает."),
        "till_not_saved" => tr("The order could not be saved. Nothing was accepted.", "Заказ не удалось сохранить. Ничего не принято."),
        "till_full" => tr("The till holds 5,000 orders and takes no more.", "В кассе 5000 заказов, больше она не принимает."),
        "till_same_sums" => tr("Too many open orders of this sum. Close some of them.", "Слишком много открытых заказов на эту сумму. Закройте часть из них."),
        "till_gone" => tr("The buyer's wallet no longer waits. Ask them to send the payment again.", "Кошелёк покупателя больше не ждёт. Попросите отправить платёж ещё раз."),
        "till_other_sum" => tr("The sum of this payment is not the sum of the order.", "Сумма этого платежа не равна сумме заказа."),
        "till_paid" => tr("This order already has its payment or is closed.", "У этого заказа уже есть платёж, или он закрыт."),
        "till_not_accepted" => tr("The payment was not accepted. Ask the buyer to send it again.", "Платёж не принят. Попросите покупателя отправить его ещё раз."),
        _ => return say(err),
    }.to_string()
}

fn load(app: &App) {
    let Some(client) = client() else { return };
    spawn(app, move || client.call("host.till.list", json!({}), QUICK), |app, reply| {
        if !open(app) { return; }
        let till = app.global::<Till>();
        till.set_busy(false);
        match reply {
            Ok(reply) => {
                let orders = reply.get("orders").and_then(Value::as_array).map(|rows| rows.iter().filter_map(Order::read).collect());
                PAGE.with_borrow_mut(|page| page.orders = orders.unwrap_or_default());
                paint(app);
            }
            Err(why) => till.set_error(say_till(&why).into()),
        }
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
        if !open(app) { return; }
        match reply {
            Ok(reply) => done(app, &reply),
            Err(why) => app.global::<Till>().set_error(say_till(&why).into()),
        }
        load(app);
        refresh(app);
    });
}

/// A cell of the file: quoted, and never taken for a formula by a table.
pub(super) fn cell(text: &str) -> String {
    let guard = if text.starts_with(['=', '+', '-', '@', '\t']) { "'" } else { "" };
    format!("\"{guard}{}\"", text.replace('"', "\"\""))
}

fn table(orders: &[Order], wallet: &Wallet) -> String {
    let head = [tr("Order No.", "Заказ"), tr("Made (UTC)", "Создан (UTC)"), tr("Sum, GRIN", "Сумма, GRIN"), tr("What for", "За что"),
        tr("State", "Состояние"), tr("Block", "Блок"), tr("Payment ID", "Номер платежа")];
    let mut out = String::from("\u{feff}");
    out.push_str(&head.map(cell).join(";"));
    out.push_str("\r\n");
    for order in orders {
        let paid = order.slate_id.as_ref().and_then(|id| wallet.incoming.iter().find(|row| &row.slate_id == id));
        let cells = [order.number.to_string(), crate::report_time(order.at), amount(order.amount), order.comment.clone(), stage(order, wallet).1,
            paid.and_then(|row| row.kernel_height).map(|h| h.to_string()).unwrap_or_default(), order.slate_id.clone().unwrap_or_default()];
        out.push_str(&cells.map(|text| cell(&text)).join(";"));
        out.push_str("\r\n");
    }
    out
}

#[cfg(not(target_os = "android"))]
fn save(app: &App) {
    let till = app.global::<Till>();
    if !open(app) || till.get_busy() { return; }
    till.set_note(SharedString::new());
    let bytes = PAGE.with_borrow(|page| table(&page.orders, &page.wallet)).into_bytes();
    let export = crate::export::Export {
        bytes, name: "grinsight-sales.csv", ending: "csv",
        #[cfg(test)]
        mime: "text/csv",
        #[cfg(windows)]
        kind_words: "CSV",
    };
    if crate::export::fixed_folder().is_some() || crate::export::ON_MAIN_THREAD {
        return till.set_note(crate::export::run(&export).into());
    }
    till.set_busy(true);
    spawn(app, move || crate::export::run(&export), |app, said| {
        let till = app.global::<Till>();
        till.set_busy(false);
        till.set_note(said.into());
    });
}

pub(super) fn wire(app: &App) {
    let till = app.global::<Till>();
    till.set_can_sound(cfg!(windows));
    let weak = app.as_weak();
    till.on_load(move || {
        let Some(app) = weak.upgrade() else { return };
        app.global::<Till>().set_error(SharedString::new());
        load(&app);
        refresh(&app);
    });
    let weak = app.as_weak();
    till.on_make(move |typed, comment| {
        let Some(app) = weak.upgrade() else { return };
        let sum = match parse_amount(&typed) {
            Ok(sum) => sum,
            Err(why) => return app.global::<Till>().set_error(amount_error(why).into()),
        };
        let comment = comment.trim();
        if comment.chars().count() > 200 {
            return app.global::<Till>().set_error(tr("The note is longer than 200 characters.", "Комментарий длиннее 200 знаков.").into());
        }
        change(&app, "host.till.open", json!({"amount": sum.to_string(), "comment": comment}), QUICK, |app, made| {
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
        PAGE.with_borrow_mut(|page| page.current = id.to_string());
        till.set_error(SharedString::new());
        till.set_note(SharedString::new());
        paint(&app);
        till.set_view(1);
    });
    #[cfg(not(target_os = "android"))]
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
        kernel_height: r.get("height").and_then(Value::as_u64), ..IncomingRow::default()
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
        Order { id: id.into(), number: 7, amount, asked: 2_500_000_000, comment: "Кофе".into(), at: 1_797_950_000,
            slate_id: slate.map(str::to_owned), cancelled: false }
    }

    fn row_of(slate: &str, status: &str, height: Option<u64>) -> IncomingRow {
        IncomingRow { slate_id: slate.into(), status: status.into(), kernel_height: height, ..IncomingRow::default() }
    }

    /// "Paid" needs the chain; a rollback takes it back.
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
        assert_eq!(at(vec![IncomingRow { abandoned: true, ..row_of("s", "waiting", None) }], 100).0, 5);
        assert_eq!(at(vec![IncomingRow { abandoned: true, ..row_of("s", "confirmed", Some(90)) }], 100).0, 3, "late, and in the chain");
        assert_eq!(stage(&Order { cancelled: true, ..order("a", 5, None) }, &Wallet::default()).0, 4);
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
        let wallet = Wallet { incoming: vec![row_of("abcd", "confirmed", Some(4_150_123))], tip: Some(4_150_140), k_conf: 10, waiting: Vec::new() };
        let file = table(&[odd, order("b", 1, None)], &wallet);
        let lines: Vec<_> = file.trim_start_matches('\u{feff}').lines().collect();
        assert_eq!(lines.len(), 3);
        let first = lines.get(1).copied().unwrap_or_default();
        assert!(first.starts_with("\"7\";\"") && first.contains(";\"2.500001\";\"'=HYPERLINK(\"\"x\"\";1)\";") && first.ends_with("\"4150123\";\"abcd\""), "{first}");
        assert!(lines.iter().all(|line| line.matches("\";\"").count() >= 6));
    }

    #[test]
    fn every_refusal_of_the_till_has_words() {
        let said = |name: &str| say_till(&CallError::Rpc { code: -32070, name: name.into(), message: "do-not-echo".into() });
        let known = ["till_unavailable", "till_not_saved", "till_full", "till_same_sums", "till_gone", "till_other_sum", "till_paid", "till_not_accepted"];
        let words: std::collections::BTreeSet<_> = known.iter().map(|name| said(name)).collect();
        assert_eq!(words.len(), known.len());
        assert!(words.iter().all(|line| !line.contains("do-not-echo")));
    }
}
