//! The chosen market as tables: the order book, the newest trades and a
//! price line. Everything here is display text made from what the exchange
//! module passed; nothing is sent anywhere.
use super::{field, safe_decimal};
use crate::tr;
use crate::ui::{BookLevel, MarketTrade};
use serde_json::Value;

/// The exchange pipe carries amounts with twelve places.
const PLACES: usize = 12;
const SCALE: u128 = 1_000_000_000_000;
/// Levels shown on each side of the book.
const LEVELS: usize = 12;
const TRADES: usize = 30;
const DAY: u64 = 86_400;
/// The price line is drawn in a box of this size.
const LINE_WIDTH: u128 = 600;
const LINE_TOP: u128 = 6;
const LINE_ROOM: u128 = 68;

pub(super) struct Book {
    /// Farthest from the last price first, as the book is read downwards.
    pub asks: Vec<BookLevel>,
    /// Nearest to the last price first.
    pub bids: Vec<BookLevel>,
    /// The share of the buy side in the whole book, in thousandths.
    pub buy_share: i32,
}

pub(super) struct Tape {
    pub rows: Vec<MarketTrade>,
    /// Path commands of the price line, oldest trade on the left.
    pub line: String,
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
pub(super) fn price_text(value: &str, asset: &str) -> Option<String> {
    let price = units(value)?;
    Some(fixed(price, price_places(asset, [price].into_iter()), false))
}

fn quantity(units: u128) -> String {
    fixed(units, 3, true)
}

fn brief(units: u128) -> String {
    if units.checked_div(SCALE).unwrap_or(0) >= 1_000 {
        fixed(units, 0, true)
    } else {
        fixed(units, 3, true)
    }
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

fn rows(levels: &[(u128, u128)], places: usize, widest: u128) -> Vec<BookLevel> {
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
            BookLevel {
                price: fixed(*price, places, false).into(),
                qty: quantity(*qty).into(),
                brief: brief(*qty).into(),
                sum: cost
                    .map(|sum| fixed(sum, places, false))
                    .unwrap_or_default()
                    .into(),
                share: thousandths(held, widest),
            }
        })
        .collect()
}

pub(super) fn book(detail: &Value, asset: &str) -> Option<Book> {
    let asks = levels(detail, "asks");
    let bids = levels(detail, "bids");
    if asks.is_empty() && bids.is_empty() {
        return None;
    }
    let places = price_places(asset, asks.iter().chain(&bids).map(|(price, _)| *price));
    let near = |side: &[(u128, u128)]| total(side.get(..LEVELS.min(side.len())).unwrap_or(side));
    let widest = near(&asks).max(near(&bids));
    let mut ask_rows = rows(&asks, places, widest);
    ask_rows.reverse();
    let bought = total(&bids);
    Some(Book {
        asks: ask_rows,
        bids: rows(&bids, places, widest),
        buy_share: thousandths(bought, bought.saturating_add(total(&asks))),
    })
}

fn clock(seconds: u64) -> String {
    let part = |unit: u64, wrap: u64| {
        seconds
            .checked_div(unit)
            .and_then(|value| value.checked_rem(wrap))
            .unwrap_or(0)
    };
    format!("{:02}:{:02}:{:02}", part(3_600, 24), part(60, 60), part(1, 60))
}

/// When something happened: the UTC clock within a day, otherwise how many
/// days ago.
pub(super) fn when(time: u64, now: u64) -> String {
    let age = now.saturating_sub(time);
    if age < DAY {
        clock(time)
    } else {
        let days = age.checked_div(DAY).unwrap_or(0);
        tr("{} d ago", "{} дн. назад").replace("{}", &days.to_string())
    }
}

fn line(prices: &[u128]) -> String {
    let (Some(low), Some(high)) = (prices.iter().min(), prices.iter().max()) else {
        return String::new();
    };
    let Some(steps) = u128::try_from(prices.len())
        .ok()
        .and_then(|count| count.checked_sub(1))
        .filter(|steps| *steps > 0)
    else {
        return String::new();
    };
    let spread = high.saturating_sub(*low);
    let mut path = String::new();
    for (index, price) in prices.iter().enumerate() {
        let across = u128::try_from(index)
            .ok()
            .and_then(|index| index.checked_mul(LINE_WIDTH))
            .and_then(|value| value.checked_div(steps))
            .unwrap_or(0);
        let below = high
            .saturating_sub(*price)
            .checked_mul(LINE_ROOM)
            .and_then(|value| value.checked_div(spread))
            .unwrap_or(LINE_ROOM.checked_div(2).unwrap_or(0));
        let down = LINE_TOP.saturating_add(below);
        path.push_str(if index == 0 { "M " } else { " L " });
        path.push_str(&format!("{across} {down}"));
    }
    path
}

pub(super) fn tape(detail: &Value, asset: &str, now: u64) -> Tape {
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
            MarketTrade {
                time: when(*time, now).into(),
                buy: *buy,
                price: fixed(*price, places, false).into(),
                qty: quantity(*qty).into(),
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
pub(super) fn order_total(price: &str, quantity: &str, asset: &str) -> String {
    let total = units(price)
        .zip(units(quantity))
        .and_then(|(price, quantity)| price.checked_mul(quantity)?.checked_add(SCALE - 1)?.checked_div(SCALE));
    total
        // Match LimitOrder::total. A total may need more places than the unit price.
        .map(|total| fixed(total, needed(total).max(price_places(asset, [total].into_iter())), false))
        .unwrap_or_default()
}

/// The quantity that spends this share of the funds: GRIN when selling, the
/// quote asset at this price when buying. Cut to six places, never rounded up.
pub(super) fn order_part(funds: &str, percent: i32, price: &str, buy: bool) -> String {
    let part = units(funds)
        .zip(u128::try_from(percent).ok())
        .filter(|(_, percent)| (1..=100).contains(percent))
        .and_then(|(funds, percent)| funds.checked_mul(percent)?.checked_div(100));
    let quantity = if buy {
        part.zip(units(price))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};
    use serde_json::json;

    fn market() -> Value {
        json!({
            "market": "GRIN-BTC",
            "asks": [{"price": "0.0000004", "qty": "4039.079332"}],
            "bids": [
                {"price": "0.00000018", "qty": "32942.555555"},
                {"price": "0.00000015", "qty": "14349.666666"},
            ],
            "trades": [
                {"time": 99_990, "side": "buy", "price": "0.00000027", "qty": "1234"},
                {"time": 99_000, "side": "sell", "price": "0.0000002", "qty": "29648.3"},
                {"time": 10, "side": "buy", "price": "0.0000003", "qty": "19765.533333"},
            ],
        })
    }

    #[test]
    fn the_book_shows_prices_sums_and_depth_as_on_the_exchange() -> TestResult {
        let book = book(&market(), "BTC").checked()?;
        let ask = book.asks.first().checked()?;
        assert_eq!(ask.price, "0.00000040");
        assert_eq!(ask.qty, "4\u{202f}039.079");
        assert_eq!(ask.sum, "0.00161563");
        let bids: Vec<_> = book
            .bids
            .iter()
            .map(|level| (level.price.as_str(), level.brief.as_str(), level.sum.as_str(), level.share))
            .collect();
        assert_eq!(
            bids,
            [
                ("0.00000018", "32\u{202f}942", "0.00592965", 696),
                ("0.00000015", "14\u{202f}349", "0.00808210", 1000),
            ]
        );
        assert_eq!(ask.share, 85);
        assert_eq!(book.buy_share, 921);
        assert!(super::book(&json!({"asks": [], "bids": []}), "BTC").is_none());
        Ok(())
    }

    #[test]
    fn asks_are_listed_towards_the_last_price() -> TestResult {
        let detail = json!({
            "asks": [{"price": "0.02", "qty": "1"}, {"price": "0.03", "qty": "3"}],
            "bids": [],
        });
        let book = book(&detail, "USDT").checked()?;
        let prices: Vec<_> = book.asks.iter().map(|level| level.price.as_str()).collect();
        assert_eq!(prices, ["0.0300", "0.0200"]);
        assert_eq!(book.asks.first().checked()?.share, 1000);
        assert_eq!(book.buy_share, 0);
        Ok(())
    }

    #[test]
    fn trades_keep_their_side_and_old_ones_say_how_old() -> TestResult {
        let tape = tape(&market(), "BTC", 100_000);
        let first = tape.rows.first().checked()?;
        assert_eq!(first.time, "03:46:30");
        assert!(first.buy);
        assert_eq!(first.price, "0.00000027");
        assert_eq!(first.qty, "1\u{202f}234.000");
        assert!(!tape.rows.get(1).checked()?.buy);
        assert!(tape.rows.get(2).checked()?.time.starts_with("1 "));
        assert_eq!(tape.line, "M 0 6 L 300 74 L 600 26");
        assert!(super::tape(&json!({}), "BTC", 1).line.is_empty());
        Ok(())
    }

    #[test]
    fn order_totals_keep_the_host_precision_even_for_small_btc_amounts() {
        assert_eq!(order_total("0.00000018", "0.01", "BTC"), "0.0000000018");
        assert_eq!(order_total("0.00000001", "0.000001", "BTC"), "0.000000000001");
        assert_eq!(order_total("0.00000012", "0.000101", "BTC"), "0.000000000013");
        assert_eq!(order_total("0.00000027", "1000", "BTC"), "0.00027000");
        assert_eq!(order_total("0.0162", "10.5", "USDT"), "0.1701");
        assert_eq!(order_total("", "10", "BTC"), "");
        assert_eq!(order_total("0.1", "x", "BTC"), "");
        assert_eq!(price_text("0.0000004", "BTC").as_deref(), Some("0.00000040"));
        assert_eq!(order_part("0.000081", 50, "0.00000027", true), "150");
        assert_eq!(order_part("300", 25, "", false), "75");
        assert_eq!(order_part("1", 100, "3", true), "0.333333");
        assert_eq!(order_part("300", 0, "", false), "");
        assert_eq!(order_part("300", 50, "0", true), "");
    }
}
