//! The exchange's numbers: prices, the order book, what an order comes to.
//! Text in, text out, in whole steps of twelve places. A share of the funds is
//! cut, a cost is taken up to the next step. Nothing here sends an order. The exchange and the wallet process have
//! their own checks of what the owner confirms.
use serde_json::Value;

/// The exchange pipe carries amounts with twelve places.
const PLACES: usize = 12;
const SCALE: u128 = 1_000_000_000_000;
/// Levels shown on each side of the book.
const LEVELS: usize = 12;
const TRADES: usize = 30;
/// The price line is drawn in a box of this width.
pub const LINE_WIDTH: u128 = 600;
const LINE_TOP: u128 = 6;
const LINE_ROOM: u128 = 68;
/// The height of that box.
pub const LINE_HEIGHT: u128 = 80;

/// One level of the book, as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Level {
    /// The price of one GRIN.
    pub price: String,
    /// GRIN at this price.
    pub qty: String,
    /// The price an order takes this level with: no more digits than the
    /// exchange allows, up for an ask and down for a bid. Empty when none is left.
    pub order_price: String,
    /// The whole quantity as an order writes it, not cut for the table.
    pub order_qty: String,
    /// What everything up to this level costs.
    pub sum: String,
    /// The depth up to this level, in thousandths of the deeper side.
    pub share: i32,
}

/// The order book of one market.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Book {
    /// Farthest from the last price first, as the book is read downwards.
    pub asks: Vec<Level>,
    /// Nearest to the last price first.
    pub bids: Vec<Level>,
    /// The share of the buy side in the whole book, in thousandths.
    pub buy_share: i32,
}

/// One trade on the exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trade {
    /// In seconds.
    pub time: u64,
    /// GRIN was bought.
    pub buy: bool,
    /// The price of one GRIN.
    pub price: String,
    /// GRIN traded.
    pub qty: String,
}

/// The newest trades, and the points of a price line: the oldest on the left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tape {
    /// The newest first.
    pub rows: Vec<Trade>,
    /// Points inside [`LINE_WIDTH`] by [`LINE_HEIGHT`], from the top left corner.
    pub line: Vec<(u128, u128)>,
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str { value.get(key).and_then(Value::as_str).unwrap_or_default() }

/// A plain decimal number of the exchange, or nothing.
pub fn safe_decimal(value: &str) -> Option<&str> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if value.len() > 32
        || whole.is_empty()
        || (value.contains('.') && fraction.is_empty())
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(value)
}

/// The short name of an asset, or nothing.
pub fn safe_asset(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 12
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
    .then_some(value)
}

/// A market of GRIN against another asset, or nothing.
pub fn market_name(value: &str) -> Option<&str> {
    let (base, quote) = value.split_once('-')?;
    safe_asset(base)?;
    safe_asset(quote)?;
    (base == "GRIN" && quote != "GRIN").then_some(value)
}

fn units(value: &str) -> Option<u128> {
    let value = safe_decimal(value)?;
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let pad = PLACES.checked_sub(fraction.len())?;
    format!("{whole}{fraction}{}", "0".repeat(pad)).parse().ok()
}

fn grouped(whole: &str) -> String {
    let mut out = String::new();
    for (index, digit) in whole.chars().enumerate() {
        let left = whole.len().saturating_sub(index);
        if index > 0 && left.checked_rem(3) == Some(0) {
            out.push('\u{202f}');
        }
        out.push(digit);
    }
    out
}

/// Units as text with exactly `keep` places: cut, never rounded up.
fn fixed(units: u128, keep: usize, group: bool) -> String {
    let whole = units.checked_div(SCALE).unwrap_or(0).to_string();
    let rest = units.checked_rem(SCALE).unwrap_or(0);
    let fraction = format!("{rest:012}");
    let shown = fraction.get(..keep.min(PLACES)).unwrap_or("");
    let whole = if group { grouped(&whole) } else { whole };
    if shown.is_empty() {
        whole
    } else {
        format!("{whole}.{shown}")
    }
}

fn needed(units: u128) -> usize {
    let rest = units.checked_rem(SCALE).unwrap_or(0);
    format!("{rest:012}").trim_end_matches('0').len()
}

/// Places a price of this market is shown with: eight for BTC, as on the
/// exchange, otherwise as many as its prices need, from four to eight.
fn price_places(asset: &str, prices: impl Iterator<Item = u128>) -> usize {
    if asset == "BTC" {
        return 8;
    }
    prices.map(needed).max().unwrap_or(0).clamp(4, 8)
}

/// A price of the market as plain text that can go back into a form.
pub fn price_text(value: &str, asset: &str) -> Option<String> {
    let price = units(value)?;
    Some(fixed(price, price_places(asset, [price].into_iter()), false))
}

fn quantity(units: u128) -> String {
    fixed(units, 3, true)
}

fn thousandths(part: u128, whole: u128) -> i32 {
    let share = part
        .checked_mul(1_000)
        .and_then(|value| value.checked_div(whole))
        .unwrap_or(0)
        .min(1_000);
    i32::try_from(share).unwrap_or(0)
}

fn levels(detail: &Value, key: &str) -> Vec<(u128, u128)> {
    detail
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(1_000)
        .filter_map(|level| Some((units(field(level, "price"))?, units(field(level, "qty"))?)))
        .filter(|(price, qty)| *price > 0 && *qty > 0)
        .collect()
}

fn total(levels: &[(u128, u128)]) -> u128 {
    levels
        .iter()
        .fold(0u128, |sum, (_, qty)| sum.saturating_add(*qty))
}

/// Units as an order writes them; empty for zero.
fn ordered(units: u128, keep: usize) -> String {
    let text = fixed(units, keep, false);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if units == 0 || text == "0" || text.is_empty() { String::new() } else { text.to_owned() }
}

/// As `order_places` of the exchange: a price in USDT has six places, in BTC
/// eight. Up when buying and down when selling, so that the level is reached.
fn order_price(price: u128, asset: &str, buy: bool) -> String {
    let keep = if asset == "BTC" { 8 } else { 6 };
    if buy { raised(price, keep).map_or_else(String::new, |price| ordered(price, keep)) } else { ordered(price, keep) }
}

fn rows(levels: &[(u128, u128)], asset: &str, ask: bool, places: usize, widest: u128) -> Vec<Level> {
    let mut held = 0u128;
    let mut cost = Some(0u128);
    levels
        .iter()
        .take(LEVELS)
        .map(|(price, qty)| {
            held = held.saturating_add(*qty);
            cost = cost.and_then(|sum| {
                price
                    .checked_mul(*qty)?
                    .checked_div(SCALE)?
                    .checked_add(sum)
            });
            Level {
                price: fixed(*price, places, false),
                qty: quantity(*qty),
                order_price: order_price(*price, asset, ask),
                order_qty: ordered(*qty, 9),
                sum: cost
                    .map(|sum| fixed(sum, places, false))
                    .unwrap_or_default(),
                share: thousandths(held, widest),
            }
        })
        .collect()
}

/// The book as `host.exchange.market` gave it; `None` for an empty one.
pub fn book(detail: &Value, asset: &str) -> Option<Book> {
    let asks = levels(detail, "asks");
    let bids = levels(detail, "bids");
    if asks.is_empty() && bids.is_empty() {
        return None;
    }
    let places = price_places(asset, asks.iter().chain(&bids).map(|(price, _)| *price));
    let near = |side: &[(u128, u128)]| total(side.get(..LEVELS.min(side.len())).unwrap_or(side));
    let widest = near(&asks).max(near(&bids));
    let mut ask_rows = rows(&asks, asset, true, places, widest);
    ask_rows.reverse();
    let bought = total(&bids);
    Some(Book {
        asks: ask_rows,
        bids: rows(&bids, asset, false, places, widest),
        buy_share: thousandths(bought, bought.saturating_add(total(&asks))),
    })
}

/// What buying or selling this many GRIN at once takes from the book.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sweep {
    /// The book has as many GRIN as asked. Otherwise the rest is said of what it has.
    pub enough: bool,
    /// GRIN on that side of the book.
    pub held: String,
    /// Paid when buying, received when selling, in the quote asset, before fees.
    pub total: String,
    /// The mean price of one GRIN.
    pub average: String,
    /// The price of the last level it reaches.
    pub last: String,
    /// How far that is from the best price, in percent; empty when it is the best.
    pub shift: String,
    /// GRIN counted here, as an order writes them.
    pub order_qty: String,
    /// The price that reaches the last of these levels, as an order writes it.
    pub order_price: String,
    /// What such an order takes from the free funds when that is noticeably more
    /// than the total: all of it is counted at the last price. Empty otherwise.
    pub order_needs: String,
    /// The last price is a tenth or more away from the best one.
    pub steep: bool,
    /// How many levels it takes from, the last one maybe in part.
    pub reached: usize,
}

/// Units taken up to a whole step of `keep` places.
fn raised(units: u128, keep: usize) -> Option<u128> {
    let step = 10u128.checked_pow(u32::try_from(PLACES.checked_sub(keep)?).ok()?)?;
    units.checked_add(step.checked_sub(1)?)?.checked_div(step)?.checked_mul(step)
}

/// Walks the whole book that was read, not only the levels on the screen: the
/// asks when buying, the bids when selling. A cost is never told too low and
/// proceeds never too high. `None` without a quantity or without that side.
pub fn sweep(detail: &Value, asset: &str, buy: bool, amount: &str) -> Option<Sweep> {
    let asked = fly_safe_display::parse_amount(amount).ok().map(u128::from)?.checked_mul(1_000)?;
    walk(&levels(detail, if buy { "asks" } else { "bids" }), asset, buy, asked)
}

/// The same from the other end: how many GRIN this much of the quote asset
/// buys, or how many must be sold to get it. Never more than the money when
/// buying, never less when selling.
pub fn sweep_money(detail: &Value, asset: &str, buy: bool, money: &str) -> Option<Sweep> {
    walk_money(&levels(detail, if buy { "asks" } else { "bids" }), asset, buy, money)
}

/// The same at one price of the person's own, whatever the book holds.
pub fn at_price(asset: &str, buy: bool, typed: &str, by_money: bool, price: &str) -> Option<Sweep> {
    let price = units(&plain(price)).filter(|price| *price > 0)?;
    // no person has as many, and the products still fit
    let side = [(price, u128::MAX.checked_div(price)?.checked_div(2)?)];
    let found = if by_money { walk_money(&side, asset, buy, typed)? }
        else { walk(&side, asset, buy, fly_safe_display::parse_amount(typed).ok().map(u128::from)?.checked_mul(1_000)?)? };
    found.enough.then_some(Sweep { reached: 0, ..found })
}

/// Whether a comma in a typed number may stand between thousands as well as
/// before a fraction: "1,000". An order is not placed on a guess.
pub fn ambiguous(text: &str) -> bool {
    let number = text.trim().replace([' ', '\u{a0}', '\u{202f}'], "");
    number.split_once(',').is_some_and(|(whole, rest)|
        rest.len() == 3 && rest.bytes().all(|b| b.is_ascii_digit()) && whole.bytes().any(|b| matches!(b, b'1'..=b'9')))
}

#[test]
fn a_comma_that_may_part_thousands_is_told() {
    for text in ["1,000", " 12,500", "1\u{a0}000,250"] { assert!(ambiguous(text), "{text}"); }
    for text in ["0,125", "1,5", "1,2345", "1000", "1.000", ",125"] { assert!(!ambiguous(text), "{text}"); }
}

/// A typed number without the marks between its digits, with a point.
pub fn plain(text: &str) -> String {
    text.trim().replace([' ', '\u{a0}', '\u{202f}'], "").replace(',', ".")
}

fn walk_money(side: &[(u128, u128)], asset: &str, buy: bool, money: &str) -> Option<Sweep> {
    let step = 10u128.checked_pow(u32::try_from(PLACES.checked_sub(sum_places(asset))?).ok()?)?;
    // a digit the sum is not shown with is not counted
    let mut left = units(&plain(money))?.checked_div(step)?.checked_mul(step)?;
    let mut asked = 0u128;
    for (price, qty) in side {
        if left == 0 { break; }
        let product = price.checked_mul(*qty)?;
        let all = if buy { product.checked_add(SCALE - 1)? } else { product }.checked_div(SCALE)?;
        if all <= left {
            asked = asked.checked_add(*qty)?;
            left = left.checked_sub(all)?;
        } else {
            let part = left.checked_mul(SCALE)?;
            // whole billionths of a GRIN: down for the money there is, up for the money wanted
            let part = if buy { part.checked_div(*price)?.checked_div(1_000)?.checked_mul(1_000)? }
                else { raised(part.checked_add(price.checked_sub(1)?)?.checked_div(*price)?, 9)? };
            asked = asked.checked_add(part.min(*qty))?;
            left = 0;
        }
    }
    let mut found = walk(side, asset, buy, asked)?;
    found.enough = left == 0;
    Some(found)
}

fn sum_places(asset: &str) -> usize {
    if asset == "BTC" { 8 } else { 4 }
}

fn walk(side: &[(u128, u128)], asset: &str, buy: bool, asked: u128) -> Option<Sweep> {
    let best = side.first()?.0;
    let held = total(side);
    // the mean is of the exact products: one of a rounded sum is far off for a small amount
    let (mut left, mut sum, mut exact, mut last, mut reached) = (asked, 0u128, 0u128, best, 0usize);
    for (price, qty) in side {
        if left == 0 { break; }
        let taken = left.min(*qty);
        let product = price.checked_mul(taken)?;
        exact = exact.checked_add(product)?;
        sum = sum.checked_add(if buy { product.checked_add(SCALE - 1)? } else { product }.checked_div(SCALE)?)?;
        left = left.checked_sub(taken)?;
        last = *price;
        reached = reached.saturating_add(1);
    }
    let taken = asked.checked_sub(left)?;
    let mean = exact.checked_div(taken)?;
    let places = sum_places(asset);
    let shown = if buy { raised(sum, places)? } else { sum };
    let moved = last.abs_diff(best).checked_mul(1_000)?.checked_div(best)?;
    let order_price = order_price(last, asset, buy);
    let needs = units(&order_price).filter(|_| buy)
        .and_then(|price| raised(price.checked_mul(taken)?.checked_add(SCALE - 1)?.checked_div(SCALE)?, places))
        // a rounded last digit is not worth a warning
        .filter(|needs| needs.saturating_sub(shown) > shown.checked_div(1_000).unwrap_or(0));
    Some(Sweep {
        order_qty: ordered(taken, 9),
        order_price,
        order_needs: needs.map(|needs| fixed(needs, places, true)).unwrap_or_default(),
        steep: moved >= 100,
        reached,
        enough: left == 0,
        held: quantity(held),
        total: fixed(shown, places, true),
        average: fixed(mean, price_places(asset, [mean].into_iter()).saturating_add(2).min(PLACES), false),
        last: fixed(last, price_places(asset, [last].into_iter()), false),
        shift: if moved == 0 { String::new() } else {
            format!("{}{}.{}%", if buy { "+" } else { "−" }, moved.checked_div(10)?, moved.checked_rem(10)?)
        },
    })
}

fn line(prices: &[u128]) -> Vec<(u128, u128)> {
    let (Some(low), Some(high)) = (prices.iter().min(), prices.iter().max()) else { return Vec::new() };
    let Some(steps) = u128::try_from(prices.len()).ok().and_then(|count| count.checked_sub(1)).filter(|steps| *steps > 0) else { return Vec::new() };
    let spread = high.saturating_sub(*low);
    prices.iter().enumerate().map(|(index, price)| {
        let across = u128::try_from(index).ok().and_then(|index| index.checked_mul(LINE_WIDTH)).and_then(|value| value.checked_div(steps)).unwrap_or(0);
        let below = high.saturating_sub(*price).checked_mul(LINE_ROOM).and_then(|value| value.checked_div(spread))
            .unwrap_or(LINE_ROOM.checked_div(2).unwrap_or(0));
        (across, LINE_TOP.saturating_add(below))
    }).collect()
}

/// The newest trades as `host.exchange.market` gave them.
pub fn tape(detail: &Value, asset: &str) -> Tape {
    let trades: Vec<(u64, bool, u128, u128)> = detail
        .get("trades")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(TRADES)
        .filter_map(|trade| {
            let side = match field(trade, "side") {
                "buy" => true,
                "sell" => false,
                _ => return None,
            };
            let time = trade.get("time").and_then(Value::as_u64)?;
            Some((
                time,
                side,
                units(field(trade, "price"))?,
                units(field(trade, "qty"))?,
            ))
        })
        .filter(|(time, _, price, qty)| *time > 0 && *price > 0 && *qty > 0)
        .collect();
    let places = price_places(asset, trades.iter().map(|(_, _, price, _)| *price));
    let rows = trades
        .iter()
        .map(|(time, buy, price, qty)| {
            Trade {
                time: *time,
                buy: *buy,
                price: fixed(*price, places, false),
                qty: quantity(*qty),
            }
        })
        .collect();
    let oldest_first: Vec<u128> = trades.iter().rev().map(|(_, _, price, _)| *price).collect();
    Tape {
        rows,
        line: line(&oldest_first),
    }
}

/// What an order of this price and quantity costs or brings, in the quote
/// asset. Empty until both numbers are valid.
pub fn order_total(price: &str, quantity: &str, asset: &str) -> String {
    let total = units(&plain(price))
        .zip(units(&plain(quantity)))
        .and_then(|(price, quantity)| price.checked_mul(quantity)?.checked_add(SCALE - 1)?.checked_div(SCALE));
    total
        // Match LimitOrder::total. A total may need more places than the unit price.
        .map(|total| fixed(total, needed(total).max(price_places(asset, [total].into_iter())), false))
        .unwrap_or_default()
}

/// The quantity that spends this share of the funds: GRIN when selling, the
/// quote asset at this price when buying. Cut to six places, never rounded up.
pub fn order_part(funds: &str, percent: i32, price: &str, buy: bool) -> String {
    let part = units(funds)
        .zip(u128::try_from(percent).ok())
        .filter(|(_, percent)| (1..=100).contains(percent))
        .and_then(|(funds, percent)| funds.checked_mul(percent)?.checked_div(100));
    let quantity = if buy {
        part.zip(units(&plain(price)))
            .and_then(|(funds, price)| funds.checked_mul(SCALE)?.checked_div(price))
    } else {
        part
    };
    let Some(quantity) = quantity.filter(|quantity| *quantity > 0) else {
        return String::new();
    };
    let text = fixed(quantity, 6, false);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A price in GRIN by the last trade, in the quote asset: at most eight places,
/// cut. Empty when either is not a number.
pub fn worth(price: &str, rate: &str) -> String {
    let count = || {
        let rate = safe_decimal(rate)?;
        let (whole, fraction) = rate.split_once('.').unwrap_or((rate, ""));
        let coefficient = format!("{whole}{fraction}").parse::<u128>().ok()?;
        let product = u128::from(fly_safe_display::parse_amount(price).ok()?).checked_mul(coefficient)?;
        let places = fraction.len().saturating_add(9);
        let digits = format!("{product:0width$}", width = places.saturating_add(1));
        let (whole, fraction) = digits.split_at_checked(digits.len().saturating_sub(places))?;
        let shown = fraction.get(..fraction.len().min(8))?.trim_end_matches('0');
        Some(if shown.is_empty() { whole.to_owned() } else { format!("{whole}.{shown}") })
    };
    count().unwrap_or_default()
}

/// What an amount of GRIN is worth, for a person to read: two places from one
/// unit up and three digits that count below it. BTC keeps its eight places.
pub fn worth_words(amount: &str, rate: &str, asset: &str) -> String {
    let amount = plain(amount);
    if amount.contains('0') && amount.chars().all(|c| matches!(c, '0' | '.')) { return "0".into(); }
    let rate = plain(rate);
    if rate.contains('0') && rate.chars().all(|c| matches!(c, '0' | '.')) { return "0".into(); }
    let sum = worth(&amount, &rate);
    if sum == "0" { return "< 0.00000001".into(); }
    let Some((whole, fraction)) = sum.split_once('.') else { return if sum.is_empty() { sum } else { grouped(&sum) } };
    let places = if asset == "BTC" { fraction.len() }
        else if whole != "0" { 2 }
        else { fraction.len().saturating_sub(fraction.trim_start_matches('0').len()).saturating_add(3) };
    let shown = fraction.get(..places.min(fraction.len())).unwrap_or(fraction).trim_end_matches('0');
    if shown.is_empty() { grouped(whole) } else { format!("{}.{shown}", grouped(whole)) }
}

/// Whether a book read at `checked_at` may still be shown: a minute between
/// two reads, and time for a slow answer.
pub fn fresh_book(detail: &Value, now: u64) -> bool {
    detail.get("checked_at").and_then(Value::as_u64).is_some_and(|at| at != 0 && at <= now && now.saturating_sub(at) <= 90)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_order_from_the_book_reaches_its_level_with_the_digits_the_exchange_takes() -> Result<(), Box<dyn std::error::Error>> {
        let detail = json!({
            "asks": [{"price": "0.0498999999", "qty": "1100"}, {"price": "5", "qty": "14.814046"}],
            "bids": [{"price": "0.0113000009", "qty": "0.0004"}, {"price": "0.0000001", "qty": "10"}],
        });
        let order = |level: &Level| (level.order_price.clone(), level.order_qty.clone());
        let usdt = book(&detail, "USDT").ok_or("no book")?;
        let asks: Vec<_> = usdt.asks.iter().rev().map(order).collect();
        // an ask is not reached by a lower price, a bid not by a higher one
        assert_eq!(asks, [("0.0499".to_owned(), "1100".to_owned()), ("5".to_owned(), "14.814046".to_owned())]);
        let bids: Vec<_> = usdt.bids.iter().map(order).collect();
        assert_eq!(bids, [("0.0113".to_owned(), "0.0004".to_owned()), (String::new(), "10".to_owned())]);
        let btc = book(&json!({"asks": [{"price": "0.00000028", "qty": "1"}], "bids": []}), "BTC").ok_or("no book")?;
        assert_eq!(btc.asks.first().map(order), Some(("0.00000028".to_owned(), "1".to_owned())));
        Ok(())
    }

    #[test]
    fn a_share_never_exceeds_the_funds_and_a_cost_is_never_shown_too_low() {
        assert_eq!(order_part("0.000081", 100, "0.00000028", true), "289.285714");
        assert_eq!(order_total("0.00000028", "289.285714", "BTC"), "0.00008100");
        // a comma and spaces are read as the calculator reads them
        assert_eq!((order_total("0,05", "1 000", "USDT"), order_part("5", 100, "0,05", true)), (order_total("0.05", "1000", "USDT"), "100".into()));
        assert_eq!((order_part("1", 101, "", false), order_part("x", 50, "", false)), (String::new(), String::new()));
        for odd in ["", ".5", "1.", "-1", "1e3", "1,5,0", "0.1234567890123"] { assert_eq!(order_total(odd, "1", "BTC"), "", "{odd}"); }
    }

    #[test]
    fn a_sweep_walks_the_whole_book_and_says_when_it_is_too_thin() -> Result<(), Box<dyn std::error::Error>> {
        let detail = json!({
            "asks": [{"price": "0.00000020", "qty": "400"}, {"price": "0.00000030", "qty": "100"}, {"price": "0.00000050", "qty": "1000"}],
            "bids": [{"price": "0.00000018", "qty": "100"}, {"price": "0.00000009", "qty": "100"}],
        });
        let one = sweep(&detail, "BTC", true, "450").ok_or("a sweep")?;
        // 400 * 20 + 50 * 30 = 9500 satoshi
        assert_eq!((one.enough, one.total.as_str(), one.last.as_str(), one.shift.as_str()), (true, "0.00009500", "0.00000030", "+50.0%"));
        assert_eq!(one.average, "0.0000002111");
        let first = sweep(&detail, "BTC", true, "0,5").ok_or("a sweep")?;
        assert_eq!((first.total.as_str(), first.shift.as_str(), first.average.as_str()), ("0.00000010", "", "0.0000002000"));
        // a cost goes up to a whole satoshi, proceeds are cut
        assert_eq!(sweep(&detail, "BTC", true, "0.01").ok_or("a sweep")?.total, "0.00000001");
        assert_eq!(sweep(&detail, "BTC", false, "0.01").ok_or("a sweep")?.total, "0.00000000");
        let thin = sweep(&detail, "BTC", false, "500").ok_or("a sweep")?;
        assert_eq!((thin.enough, thin.held.as_str(), thin.total.as_str(), thin.shift.as_str()), (false, "200.000", "0.00002700", "−50.0%"));
        assert_eq!(sweep(&detail, "BTC", false, "200").map(|it| it.enough), Some(true), "all there is, and no more");
        for odd in ["", "0", "x", "-1", "1e3", "99999999999999999999"] { assert_eq!(sweep(&detail, "BTC", true, odd), None, "{odd}"); }
        assert_eq!(sweep(&json!({"asks": [], "bids": []}), "BTC", true, "1"), None);
        // more levels than the screen shows
        let deep = json!({"asks": (1..=40).map(|i| json!({"price": format!("0.{i:02}"), "qty": "1"})).collect::<Vec<_>>()});
        let deep = sweep(&deep, "USDT", true, "40").ok_or("a sweep")?;
        assert_eq!((deep.enough, deep.total.as_str(), deep.last.as_str()), (true, "8.2000", "0.4000"));
        Ok(())
    }

    #[test]
    fn money_and_grin_are_counted_the_same_from_both_ends() -> Result<(), Box<dyn std::error::Error>> {
        let detail = json!({
            "asks": [{"price": "0.0498999999", "qty": "1100"}, {"price": "0.0499", "qty": "14.814046"}, {"price": "0.95", "qty": "480"}],
            "bids": [{"price": "0.0113", "qty": "8.849557"}, {"price": "0.0109", "qty": "9.174311"}],
        });
        let bought = sweep_money(&detail, "USDT", true, "100").ok_or("no sweep")?;
        assert_eq!((bought.enough, bought.reached, bought.order_price.as_str()), (true, 3, "0.95"));
        let one = sweep_money(&detail, "USDT", true, "10").ok_or("no sweep")?;
        assert_eq!((one.reached, one.order_price.as_str(), one.total.as_str()), (1, "0.0499", "10.0000"));
        for buy in [true, false] {
            for money in ["0.01", "0.1", "0,15", "0.1777"] {
                let found = sweep_money(&detail, "USDT", buy, money).ok_or("no sweep")?;
                let back = sweep(&detail, "USDT", buy, &found.order_qty).ok_or("no way back")?;
                assert_eq!((&found.total, &found.last, found.reached), (&back.total, &back.last, back.reached), "{buy} {money}");
                let (paid, typed) = (units(&found.total).ok_or("sum")?, units(&money.replace(',', ".")).ok_or("sum")?);
                assert!(if buy { paid <= typed } else { paid >= typed }, "{buy} {money}: {}", found.total);
            }
        }
        // more money than the book holds: all of it, and it is said
        let thin = sweep_money(&detail, "USDT", false, "5").ok_or("no sweep")?;
        assert_eq!((thin.enough, thin.order_qty.as_str(), thin.reached), (false, "18.023868", 2));
        assert_eq!(sweep_money(&detail, "USDT", true, "1\u{202f}000").map(|it| it.enough), Some(false), "a grouped sum is read");
        // an order for 10 USDT at the last price takes more than 10 USDT
        let far = json!({"asks": [{"price": "0.0499", "qty": "14.814046"}, {"price": "0.95", "qty": "480"}], "bids": []});
        let far = sweep_money(&far, "USDT", true, "10").ok_or("no sweep")?;
        assert_eq!((far.order_qty.as_str(), far.total.as_str(), far.order_needs.as_str(), far.steep), ("24.562234531", "10.0000", "23.3342", true));
        assert_eq!((one.order_needs.as_str(), one.steep), ("", false), "one price: nothing more is needed");
        for odd in ["", "0", "x", "-1", "1e3", "0.00001"] { assert_eq!(sweep_money(&detail, "USDT", true, odd), None, "{odd}"); }
        Ok(())
    }

    #[test]
    fn a_price_of_ones_own_counts_both_ways_without_a_book() -> Result<(), Box<dyn std::error::Error>> {
        let one = at_price("USDT", true, "100", false, "0,05").ok_or("no sum")?;
        assert_eq!((one.total.as_str(), one.order_qty.as_str(), one.order_price.as_str(), one.reached), ("5.0000", "100", "0.05", 0));
        assert_eq!((one.order_needs.as_str(), one.shift.as_str(), one.steep), ("", "", false));
        for buy in [true, false] {
            let back = at_price("USDT", buy, "5", true, "0.05").ok_or("no amount")?;
            assert_eq!((back.order_qty.as_str(), back.total.as_str()), ("100", "5.0000"));
        }
        assert_eq!(at_price("BTC", false, "1000000000", false, "0.00000018").map(|it| it.total), Some("180.00000000".into()));
        for (typed, price) in [("", "1"), ("0", "1"), ("1", ""), ("1", "0"), ("1", "x"), ("1", "-1"), ("99999999999999999999", "1")] {
            for money in [true, false] {
                if typed.len() < 9 || !money { assert_eq!(at_price("USDT", true, typed, money, price), None, "{typed} {price}"); }
            }
        }
        Ok(())
    }

    #[test]
    fn worth_is_said_in_digits_that_count() {
        for (amount, rate, asset, words) in [
            ("24.137", "0.0139", "USDT", "0.335"), ("0.023", "0.0139", "USDT", "0.000319"), ("1", "0.0139", "USDT", "0.0139"),
            ("1\u{202f}000", "0,0139", "USDT", "13.9"), ("100000000", "0.0139", "USDT", "1\u{202f}390\u{202f}000"),
            ("24.137", "0.00000018", "BTC", "0.00000434"), ("0.001", "0.00000018", "BTC", "< 0.00000001"),
            ("0", "0.0139", "USDT", "0"), ("0.00", "0.0139", "USDT", "0"),
        ] { assert_eq!(worth_words(amount, rate, asset), words, "{amount} {rate}"); }
        for (amount, rate) in [("", "1"), ("x", "1"), ("1", ""), ("1", "-2"), ("1", "1e9"), (".", "1"), ("99999999999999999999", "1")] {
            assert_eq!(worth_words(amount, rate, "USDT"), "", "{amount} {rate}");
        }
    }

    #[test]
    fn an_old_book_and_an_unknown_market_are_not_shown() {
        assert!(fresh_book(&json!({"checked_at": 100}), 190) && !fresh_book(&json!({"checked_at": 100}), 191));
        assert!(!fresh_book(&json!({"checked_at": 100}), 99) && !fresh_book(&json!({}), 1));
        assert_eq!(market_name("GRIN-BTC"), Some("GRIN-BTC"));
        for odd in ["BTC-GRIN", "GRIN-GRIN", "GRIN", "GRIN-btc", "GRIN-BTC-X"] { assert_eq!(market_name(odd), None, "{odd}"); }
    }

    #[test]
    fn the_line_goes_from_the_oldest_trade_to_the_newest() {
        let detail = json!({"trades": [{"time": 3, "side": "buy", "price": "3", "qty": "1"}, {"time": 2, "side": "sell", "price": "1", "qty": "1"}, {"time": 1, "side": "sideways", "price": "1", "qty": "1"}]});
        let tape = tape(&detail, "USDT");
        assert_eq!((tape.rows.len(), tape.line), (2, vec![(0, 74), (600, 6)]));
        let one = json!({"trades": [{"time": 3, "side": "buy", "price": "3", "qty": "1"}]});
        assert!(super::tape(&one, "USDT").line.is_empty());
    }
}
