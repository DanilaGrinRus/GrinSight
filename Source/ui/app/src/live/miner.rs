//! The page of a miner: payouts of a pool taken with nobody at the screen
//! (ADR-068), and the list of what came. Whether they are on is read from the
//! wallet each time: it switches them off by itself when it is locked.
use super::table::{csv, plain, save_table};
use super::*;
use crate::ui::{Miner, MinerIncome, MinerPayout, Settings};

/// More rows than this are only in the file.
const SHOWN: usize = 100;
/// Blocks of a day: one a minute.
const DAY: u64 = 1440;
const GRIN: u64 = 1_000_000_000;
/// The pages the window may open, in the order of its buttons.
const PAGES: [&str; 6] = [
    "https://grin.2miners.com/help",
    "https://grinium.com/",
    "https://grin.lepool.lol/payouts.html",
    "https://github.com/aeeravsar/G2Pool",
    "https://github.com/Lolliedieb/lolMiner-releases/releases",
    "https://github.com/develsoftware/GMinerRelease/releases",
];

#[derive(Default)]
struct Page {
    /// Newest first.
    rows: Vec<FoundRow>,
    tip: Option<u64>,
    k_conf: u64,
    /// The wallet has read up to the tip. Without it a block of long ago looks
    /// like today's, and what a reorganisation did is not known.
    current: bool,
}

impl Page {
    /// The tip days are counted from.
    fn dated_tip(&self) -> Option<u64> {
        self.tip.filter(|_| self.current)
    }
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::new(Page::default());
}

/// The smallest payout as it is kept in the settings: a sum of at least 1 GRIN.
pub(crate) fn least_kept(typed: &str) -> Option<String> {
    parse_amount(typed).ok().filter(|sum| *sum >= GRIN).map(plain)
}

/// A number as people type it: digits with a point or a comma.
fn number(typed: &str) -> Option<f64> {
    let typed = typed.trim();
    // "2,800" and "2.800" may be two thousand eight hundred or less than three: not guessed
    if typed.split_once([',', '.']).is_some_and(|(whole, rest)| rest.len() == 3 && !matches!(whole, "" | "0")) {
        return None;
    }
    digits(typed)
}

/// A number whose point is known to be a point: the rate of the exchange.
fn digits(typed: &str) -> Option<f64> {
    let typed = typed.trim().replace(',', ".").replace([' ', '\u{202f}', '\u{a0}'], "");
    let plain = !typed.is_empty() && typed.len() <= 16 && typed.bytes().any(|b| b.is_ascii_digit())
        && typed.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    typed.parse::<f64>().ok().filter(|n| plain && n.is_finite())
}

/// The device as it is kept in the settings: three numbers or empty places.
pub(crate) fn rig_kept(text: &str) -> Option<String> {
    let parts: Vec<_> = text.split(';').map(str::trim).collect();
    (parts.len() == 3 && parts.iter().any(|p| !p.is_empty()) && parts.iter().all(|p| p.is_empty() || number(p).is_some()))
        .then(|| parts.join(";"))
}

fn show_rig(app: &App) {
    let miner = app.global::<Miner>();
    let rig = app.global::<Settings>().get_miner_rig();
    let mut parts = rig.split(';');
    for set in [Miner::set_speed, Miner::set_watts, Miner::set_kwh] {
        set(&miner, parts.next().unwrap_or_default().into());
    }
}

/// Graphs one block takes on average: a graph holds a cycle of 42 edges once
/// in 42, and a cycle found in Cuckatoo32 counts for its weight of 16384
/// (`consensus::C32_GRAPH_WEIGHT`).
fn graphs_a_block(difficulty: f64) -> f64 {
    difficulty * 42.0 / 16384.0
}

/// A sum of money or coins: two places, four for a small one, and three
/// digits that say something for a very small one (a price in BTC).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // bounded below
fn sum(n: f64) -> String {
    if n != 0.0 && n.abs() < 0.01 {
        let places = (2.0 - n.abs().log10().floor()).clamp(4.0, 12.0) as usize;
        return format!("{n:.places$}");
    }
    if n.abs() < 1.0 { format!("{n:.4}") } else { format!("{n:.2}") }
}

/// What a device brings in a day of 86,400 seconds with 60 GRIN a block, and
/// what its electricity costs. Empty fields leave their lines out.
fn income(speed: &str, watts: &str, kwh: &str, price: &str, difficulty: f64) -> MinerIncome {
    let mut told = MinerIncome::default();
    let mut read = |typed: &str, as_number: fn(&str) -> Option<f64>| {
        let n = as_number(typed);
        told.wrong |= n.is_none() && !typed.trim().is_empty();
        n
    };
    let (speed, watts, kwh, price) = (read(speed, number), read(watts, number), read(kwh, number), read(price, digits));
    let Some(speed) = speed.filter(|n| *n > 0.0 && !told.wrong && difficulty > 0.0) else { return told };
    let coins = speed * 86_400.0 / graphs_a_block(difficulty) * 60.0;
    told.grin_day = sum(coins).into();
    told.grin_month = sum(coins * 30.0).into();
    let Some(power) = watts.zip(kwh).map(|(watts, kwh)| watts * 24.0 / 1000.0 * kwh) else { return told };
    told.power_day = sum(power).into();
    if power > 0.0 { told.break_even = sum(power / coins).into(); }
    if let Some(price) = price {
        let left = coins * price - power;
        told.loss = left < 0.0;
        told.result = sum(left.abs()).into();
    }
    told
}

pub(super) fn clear(app: &App) {
    PAGE.with_borrow_mut(|page| *page = Page::default());
    let miner = app.global::<Miner>();
    miner.set_view(0);
    miner.set_on(false);
    miner.set_ready(false);
    miner.set_busy(false);
    miner.set_more(0);
    miner.set_link_failed(false);
    miner.set_payouts(model(Vec::new()));
    for set in [Miner::set_least, Miner::set_password, Miner::set_error, Miner::set_note, Miner::set_day, Miner::set_month, Miner::set_price, Miner::set_network] {
        set(&miner, SharedString::new());
    }
    miner.set_difficulty(0.0);
}

/// When a payout came. One found by the search is known only to be older than
/// the block it is told with, so it has no day and is in no sum.
fn came(row: &FoundRow, tip: Option<u64>, now: u64) -> Option<u64> {
    (!row.by_search).then(|| moment(row.height, tip, now)).flatten()
}

/// The moment of a block, counted back from the tip by a block a minute.
fn moment(height: u64, tip: Option<u64>, now: u64) -> Option<u64> {
    now.checked_sub(tip?.checked_sub(height)?.checked_mul(60)?)
}

/// What came in the blocks of the last `days`.
fn within(rows: &[FoundRow], tip: Option<u64>, days: u64) -> u64 {
    let Some(tip) = tip else { return 0 };
    rows.iter().filter(|row| !row.by_search && tip.saturating_sub(row.height) < days.saturating_mul(DAY))
        .fold(0, |sum, row| sum.saturating_add(row.value))
}

fn settled(row: &FoundRow, page: &Page) -> bool {
    row.by_search || page.current && confirmations(Some(row.height), page.tip).is_some_and(|have| have >= page.k_conf)
}

fn words(row: &FoundRow, page: &Page) -> String {
    if row.by_search || !page.current {
        return found_words(row, page.tip, page.k_conf, !page.current).0;
    }
    let have = confirmations(Some(row.height), page.tip).unwrap_or(0);
    if settled(row, page) {
        fill(tr("Received · block {}", "Получена · блок {}"), &[&crate::sync::spaced(row.height)])
    } else {
        fill(tr("In a block · confirmations: {} of {}", "В блоке · подтверждений: {} из {}"), &[&have.to_string(), &page.k_conf.to_string()])
    }
}

fn paint(app: &App) {
    let miner = app.global::<Miner>();
    let now = chat::unix_now();
    PAGE.with_borrow(|page| {
        let tip = page.dated_tip();
        let shown: Vec<_> = page.rows.iter().take(SHOWN).map(|row| {
            MinerPayout {
                amount: amount(row.value).into(),
                made: came(row, tip, now).map(|at| format!("≈ {}", chat::civil_date(at))).unwrap_or_default().into(),
                words: words(row, page).into(),
                settled: settled(row, page),
            }
        }).collect();
        miner.set_more(i32::try_from(page.rows.len().saturating_sub(shown.len())).unwrap_or(i32::MAX));
        miner.set_payouts(model(shown));
        let total = |days| if page.current { amount(within(&page.rows, tip, days)) } else { "…".into() };
        miner.set_day(total(1).into());
        miner.set_month(total(30).into());
    });
}

/// Each reading of the wallet. The word of the main screen follows it also
/// while the page is closed.
pub(super) fn show(app: &App, view: &View) {
    let miner = app.global::<Miner>();
    // a reading that failed says nothing: what was known before stays
    if let (Some((on, least, ready)), false) = (view.payouts, miner.get_busy()) {
        miner.set_on(on);
        miner.set_ready(ready);
        if on { miner.set_least(plain(least).into()); }
    }
    if let Some(difficulty) = view.difficulty { show_difficulty(&miner, difficulty); }
    let mut rows: Vec<_> = view.found.iter().filter(|row| row.payout && !row.coinbase).cloned().collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.height));
    let current = view.history_at_tip.unwrap_or(view.sync.state.as_deref() == Some("at_tip"));
    PAGE.with_borrow_mut(|page| *page = Page { rows, tip: view.history_tip, k_conf: view.k_conf, current });
    paint(app);
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)] // an estimate for showing
fn show_difficulty(miner: &Miner, difficulty: u64) {
    miner.set_difficulty(difficulty as f32);
    miner.set_network(crate::sync::spaced((graphs_a_block(difficulty as f64) / 60.0).round() as u64).into());
}

pub(super) fn say_miner(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "wrong_password" => tr("Wrong password", "Неверный пароль").into(),
        CallError::Rpc { name, message, .. } if name == "refused" && message.contains("till") =>
            tr("The orders of the point of sale cannot be read. Payouts stay off so that no order is taken for a payout.",
                "Заказы кассы не читаются. Автоприём остаётся выключен, чтобы оплата заказа не ушла в выплаты.").into(),
        CallError::Rpc { name, message, .. } if name == "refused" && message.contains("range proofs") =>
            tr("The wallet has not checked the chain yet. Try again in a few minutes.",
                "Кошелёк ещё не проверил цепь. Попробуйте через несколько минут.").into(),
        _ => say(err),
    }
}

fn turn(app: &App, least: Option<u64>, password: SharedString) {
    let miner = app.global::<Miner>();
    if miner.get_busy() { return; }
    let Some(client) = client() else { return };
    miner.set_error(SharedString::new());
    miner.set_busy(true);
    spawn(app, move || match least {
        Some(least) => client.call_secret("host.miner.payouts", json!({"on": true, "min_amount": least.to_string()}), "password", &password, SLOW),
        None => client.call("host.miner.payouts", json!({"on": false}), QUICK),
    }, move |app, reply| {
        let miner = app.global::<Miner>();
        miner.set_busy(false);
        match reply {
            Ok(_) => miner.set_password(SharedString::new()),
            Err(why) => {
                miner.set_error(say_miner(&why).into());
                // still on, as far as is known: the page with its button must not go away
                if miner.get_on() && least.is_none() {
                    let settings = app.global::<Settings>();
                    settings.set_miner_enabled(true);
                    settings.invoke_save();
                }
            }
        }
        refresh(app);
    });
}

fn table(page: &Page, now: u64) -> String {
    let head = [tr("Sum, GRIN", "Сумма, GRIN"), tr("About when (UTC)", "Примерно когда (UTC)"), tr("Block", "Блок"),
        tr("Found by the search", "Найдена поиском"), tr("State", "Состояние"), tr("Output", "Выход"), "", ""];
    csv(head, page.rows.iter().map(|row| [
        plain(row.value), came(row, page.dated_tip(), now).map(chat::civil_date).unwrap_or_default(), if row.by_search { String::new() } else { row.height.to_string() },
        if row.by_search { tr("yes", "да") } else { "" }.to_string(), words(row, page), row.commit.clone(),
        String::new(), String::new(),
    ]))
}

pub(super) fn wire(app: &App) {
    let miner = app.global::<Miner>();
    show_rig(app);
    miner.on_income(|speed, watts, kwh, price, difficulty| income(&speed, &watts, &kwh, &price, f64::from(difficulty)));
    let weak = app.as_weak();
    miner.on_keep_rig(move || {
        let Some(app) = weak.upgrade() else { return };
        let (miner, settings) = (app.global::<Miner>(), app.global::<Settings>());
        // a field that cannot be read loses only itself
        let typed = [miner.get_speed(), miner.get_watts(), miner.get_kwh()]
            .map(|text| if number(&text).is_some() { text.trim().to_owned() } else { String::new() });
        let rig = rig_kept(&typed.join(";")).unwrap_or_default();
        if settings.get_miner_rig() != rig.as_str() {
            settings.set_miner_rig(rig.into());
            settings.invoke_save();
        }
    });
    let weak = app.as_weak();
    miner.on_turn_on(move |least, password| {
        let Some(app) = weak.upgrade() else { return };
        let miner = app.global::<Miner>();
        match parse_amount(&least) {
            Err(why) => miner.set_error(amount_error(why).into()),
            Ok(sum) if sum < GRIN => miner.set_error(tr("The smallest payout is 1 GRIN.", "Наименьшая выплата — 1 GRIN.").into()),
            Ok(_) if password.is_empty() => miner.set_error(tr("Enter a password", "Введите пароль").into()),
            Ok(sum) => {
                let settings = app.global::<Settings>();
                settings.set_miner_least(plain(sum).into());
                settings.invoke_save();
                turn(&app, Some(sum), password);
            }
        }
    });
    let weak = app.as_weak();
    miner.on_turn_off(move || {
        let Some(app) = weak.upgrade() else { return };
        turn(&app, None, SharedString::new());
    });
    let weak = app.as_weak();
    miner.on_save(move || {
        let Some(app) = weak.upgrade() else { return };
        let bytes = PAGE.with_borrow(|page| table(page, chat::unix_now())).into_bytes();
        save_table(&app, "grinsight-payouts.csv", bytes, |app, busy| app.global::<Miner>().set_busy(busy), |app, words| app.global::<Miner>().set_note(words));
    });
    let weak = app.as_weak();
    miner.on_open_page(move |number| {
        let Some(app) = weak.upgrade() else { return };
        let Some(url) = usize::try_from(number).ok().and_then(|n| PAGES.get(n)) else { return };
        app.global::<Miner>().set_link_failed(false);
        spawn(&app, move || crate::release_news::open_browser(url), |app, opened| app.global::<Miner>().set_link_failed(!opened));
    });
}

/// The page with made-up payouts, for the pictures and the layout.
#[cfg(test)]
pub(crate) fn sample(app: &App, sums: &[(u64, u64)]) {
    PAGE.with_borrow_mut(|page| *page = Page {
        rows: sums.iter().map(|(value, height)| FoundRow { value: *value, height: *height, payout: true, ..FoundRow::default() }).collect(),
        tip: Some(4_150_130), k_conf: 10, current: true,
    });
    let miner = app.global::<Miner>();
    miner.on_income(|speed, watts, kwh, price, difficulty| income(&speed, &watts, &kwh, &price, f64::from(difficulty)));
    show_difficulty(&miner, 84_753_289);
    paint(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_income_agrees_with_the_network_and_with_the_bill() {
        // 24 December 2026: difficulty 84,753,289; a pool showed 3,654 graphs a second
        let network = graphs_a_block(84_753_289.0) / 60.0;
        assert!((3_600.0..3_660.0).contains(&network), "{network}");
        // the whole network gets the whole reward of a day
        let all = income(&format!("{network:.6}"), "", "", "", 84_753_289.0);
        assert_eq!((all.grin_day.as_str(), all.power_day.as_str()), ("86400.00", ""));
        let one = income("1", "300", "0,1", "0.015", 84_753_289.0);
        assert_eq!(one.grin_day, "23.86");
        assert_eq!(one.power_day, "0.7200");
        assert_eq!(one.break_even, "0.0302");
        assert!(one.loss && one.result == "0.3621", "{one:?}");
        assert!(!income("1", "300", "0.1", "0.04", 84_753_289.0).loss);
        assert_eq!(income("1", "300", "0", "", 84_753_289.0).break_even, "", "free power has no limit");
        for (speed, wrong) in [("", false), ("0", false), ("x", true), ("1.2.3", true), ("-1", true), ("2,800", true), ("2.800", true), ("1e9", true), (".", true)] {
            let told = income(speed, "", "", "", 84_753_289.0);
            assert_eq!((told.wrong, told.grin_day.as_str()), (wrong, ""), "{speed}");
        }
        assert_eq!(income("1", "", "", "", 0.0).grin_day, "");
        assert!(!income("1", "300", "0.1", "1.234", 84_753_289.0).wrong, "the rate comes with a point");
        assert_eq!((sum(0.000000312), sum(0.0302), sum(0.0)), ("0.000000312".into(), "0.0302".into(), "0.0000".into()));
        assert_eq!((number("0,015"), number("2 800"), number("36,5")), (Some(0.015), Some(2800.0), Some(36.5)));
    }

    #[test]
    fn the_device_is_kept_as_numbers_only() {
        assert_eq!(rig_kept("36;2800;0,1").as_deref(), Some("36;2800;0,1"));
        assert_eq!(rig_kept("36;;").as_deref(), Some("36;;"));
        for text in ["", ";;", "1;2", "1;2;3;4", "a;1;1", "1;1\nlang=xx;1"] {
            assert_eq!(rig_kept(text), None, "{text}");
        }
    }

    fn row(value: u64, height: u64) -> FoundRow {
        FoundRow { value, height, payout: true, commit: "08ab".into(), ..FoundRow::default() }
    }

    #[test]
    fn a_day_and_a_month_are_counted_in_blocks() {
        let rows = [row(5, 10_000), row(7, 10_000 - DAY + 1), row(11, 10_000 - DAY), row(13, 1)];
        assert_eq!(within(&rows, Some(10_000), 1), 12);
        assert_eq!(within(&rows, Some(10_000), 30), 36);
        assert_eq!(within(&rows, Some(1 + 30 * DAY), 30), 23, "the thirtieth day ends");
        assert_eq!(within(&rows, None, 30), 0);
        // found by the search after the words were typed in: an old payout, not today's
        let old = FoundRow { by_search: true, ..row(17, 10_000) };
        let page = Page { rows: vec![old.clone()], tip: Some(10_000), k_conf: 10, current: true };
        assert_eq!((within(&page.rows, page.tip, 30), came(&old, page.tip, 1_797_950_000)), (0, None));
        assert!(settled(&old, &page) && words(&old, &page).contains("10"));
        assert_eq!(moment(90, Some(100), 10_000), Some(9_400));
        assert_eq!(moment(110, Some(100), 10_000), None, "a block above the tip has no time");
    }

    #[test]
    fn the_smallest_payout_kept_is_never_below_one_grin() {
        assert_eq!(least_kept("1").as_deref(), Some("1.00"));
        assert_eq!(least_kept("50,5").as_deref(), Some("50.50"));
        for typed in ["", "0", "0.999999999", "-3", "x"] {
            assert_eq!(least_kept(typed), None, "{typed}");
        }
    }

    #[test]
    fn the_file_holds_every_payout() {
        let mut page = Page { rows: vec![row(51 * GRIN, 95), row(GRIN, 10)], tip: Some(100), k_conf: 10, current: true };
        // behind the tip nothing is dated and nothing is final
        let dated = chat::civil_date(1_797_950_000);
        assert!(table(&page, 1_797_950_000).contains(&dated) && settled(&page.rows[1], &page));
        page.current = false;
        assert!(!table(&page, 1_797_950_000).contains(&dated) && !settled(&page.rows[1], &page));
        page.current = true;
        let file = table(&page, 1_797_950_000);
        assert_eq!(file.lines().count(), 3);
        assert!(file.contains("\"51.00\"") && file.contains("\"95\"") && file.contains("08ab"), "{file}");
    }

    #[test]
    fn every_page_is_https_and_has_a_button() {
        let slint = include_str!("../../ui/miner.slint");
        for (n, url) in PAGES.iter().enumerate() {
            assert!(url.starts_with("https://"));
            assert!(slint.contains(&format!("open-page({n})")) || slint.contains(&format!("page: {n};")), "{n}");
        }
    }
}
