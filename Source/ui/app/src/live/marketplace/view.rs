//! The chosen market as tables: the order book, the newest trades and a
//! price line. The numbers come from `ui/rules`; here they get their words and
//! the types of the window. Nothing is sent anywhere.
use crate::tr;
use crate::ui::{BookLevel, MarketTrade};
use fly_ui_rules::market;
pub(super) use fly_ui_rules::market::{order_part, order_total, price_text};
use serde_json::Value;

const DAY: u64 = 86_400;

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

fn levels(side: Vec<market::Level>) -> Vec<BookLevel> {
    side.into_iter().map(|level| BookLevel { price: level.price.into(), qty: level.qty.into(), order_price: level.order_price.into(), order_qty: level.order_qty.into(), sum: level.sum.into(), share: level.share }).collect()
}

pub(super) fn book(detail: &Value, asset: &str) -> Option<Book> {
    let book = market::book(detail, asset)?;
    Some(Book { asks: levels(book.asks), bids: levels(book.bids), buy_share: book.buy_share })
}

/// When something happened: the UTC clock within a day, otherwise how many
/// days ago.
pub(super) fn when(time: u64, now: u64) -> String {
    let age = now.saturating_sub(time);
    if age < DAY {
        crate::files::hms(time)
    } else {
        let days = age.checked_div(DAY).unwrap_or(0);
        tr("{} d ago", "{} дн. назад").replace("{}", &days.to_string())
    }
}

pub(super) fn tape(detail: &Value, asset: &str, now: u64) -> Tape {
    let tape = market::tape(detail, asset);
    let rows = tape.rows.into_iter()
        .map(|trade| MarketTrade { time: when(trade.time, now).into(), buy: trade.buy, price: trade.price.into(), qty: trade.qty.into() }).collect();
    let mut line = String::new();
    for (index, (across, down)) in tape.line.iter().enumerate() {
        line.push_str(if index == 0 { "M " } else { " L " });
        line.push_str(&format!("{across} {down}"));
    }
    Tape { rows, line }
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
            .map(|level| (level.price.as_str(), level.qty.as_str(), level.sum.as_str(), level.share))
            .collect();
        assert_eq!(
            bids,
            [
                ("0.00000018", "32\u{202f}942.555", "0.00592965", 696),
                ("0.00000015", "14\u{202f}349.666", "0.00808210", 1000),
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
