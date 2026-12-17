#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use fly_paycore_exchange_pipe::{
    order_id, order_places, reconcile_submitted_order, Amount, CancelCandidate, Config, Fill,
    LimitOrder, OrderPage, OrderStatus, Recovery, Request, Response, Secret, Side, TradePage,
    WithdrawalOffer,
};
use std::{io, path::PathBuf};

fn amount(value: &str) -> io::Result<Amount> {
    value.parse().map_err(io::Error::other)
}

#[test]
fn decimal_and_config_do_not_silently_coerce() -> io::Result<()> {
    assert_eq!(amount("5.000000000001")?.to_string(), "5.000000000001");
    for rejected in ["", "-1", "+1", "1e-3", ".12", "1.", "1.0000000000001"] {
        assert!(rejected.parse::<Amount>().is_err());
    }
    assert!(serde_json::from_str::<Amount>("1").is_err());
    // the direct route is a yes or a no, never a place to connect to
    for route in [r#""yes""#, "1", r#""orkoswap.io""#, "null"] {
        let text = format!(
            r#"{{"data_dir":"fixture","tor_bridges":"","start_timeout_secs":90,"direct":{route}}}"#
        );
        assert!(serde_json::from_str::<Config>(&text).is_err(), "{route}");
    }
    assert!(serde_json::from_str::<Request>(
        r#"{"kind":"public_snapshot","foreground":false,"origin":"http://127.0.0.1/"}"#
    )
    .is_err());
    Ok(())
}

#[test]
fn unknown_order_stays_unknown_without_complete_post_deadline_pages() -> io::Result<()> {
    let order = LimitOrder { market: "GRIN-BTC".into(), side: Side::Sell, price: amount("3")?,
        qty: amount("4.000000014")? };
    let check = |orders: &OrderPage, trades: &TradePage, exclusive| {
        reconcile_submitted_order(&order, 1000, orders, trades, 1430, exclusive)
    };
    let mut orders = OrderPage {
        complete: true,
        checked_at: 1419,
        orders: Vec::new(),
    };
    let mut trades = TradePage {
        complete: true,
        from: 700,
        through: 1430,
        trades: Vec::new(),
    };
    assert_eq!(check(&orders, &trades, false), Recovery::Unknown);
    orders.checked_at = 1420;
    assert_eq!(check(&orders, &trades, false), Recovery::Absent);
    orders.complete = false;
    assert_eq!(check(&orders, &trades, false), Recovery::Unknown);
    orders.complete = true;
    trades.through = 1419;
    assert_eq!(check(&orders, &trades, false), Recovery::Unknown);
    trades.through = 1430;
    trades.from = 701;
    assert_eq!(check(&orders, &trades, false), Recovery::Unknown);
    trades.from = 700;
    trades.trades.push(Fill {
        id: 1,
        market: order.market.clone(),
        side: order.side,
        price: order.price,
        qty: order.qty,
        time: 1012,
    });
    assert_eq!(check(&orders, &trades, false), Recovery::Unknown);
    assert!(matches!(
        check(&orders, &trades, true),
        Recovery::Recognized(OrderStatus {
            id: None,
            remaining: Amount::ZERO,
            ..
        })
    ));
    let candidate = CancelCandidate {
        id: 42,
        market: order.market.clone(),
        side: order.side,
        price: order.price,
        original_qty: order.qty,
        qty_remaining: amount("1")?,
    };
    orders.orders = vec![
        candidate.clone(),
        CancelCandidate {
            id: 43,
            ..candidate
        },
    ];
    assert_eq!(check(&orders, &trades, true), Recovery::Unknown);
    Ok(())
}

#[test]
fn withdrawal_rejects_wrong_sum_fee_or_time() -> io::Result<()> {
    let mut offer = WithdrawalOffer {
        slate_id: "2e601064-cd99-45fa-b594-aa2ed20300dd".into(),
        amount: amount("2")?,
        fee: amount("0.02")?,
        receive: amount("1.98")?,
        expires_at: 901,
        slatepack: Secret::new("synthetic offer".into()),
        finish_key: Secret::new("synthetic secret".into()),
    };
    assert!(!offer.matches(amount("2")?, amount("0.02")?, 300));
    offer.expires_at = 900;
    assert!(!offer.matches(amount("2")?, amount("0.02")?, 900));
    assert!(!offer.matches(amount("1.9")?, amount("0.02")?, 899));
    assert!(!offer.matches(amount("2")?, amount("0.019")?, 899));
    assert!(offer.matches(amount("2")?, amount("0.02")?, 899));
    assert!(offer.matches(amount("2")?, amount("0.03")?, 899));
    Ok(())
}

#[test]
fn the_route_is_a_flag_and_never_a_destination() -> io::Result<()> {
    let config = Config {
        data_dir: PathBuf::from("fixture"),
        tor_bridges: "".into(),
        start_timeout_secs: 1,
        direct: false,
    };
    let raw = serde_json::to_value(config)?;
    assert_eq!(raw.get("direct"), Some(&serde_json::Value::Bool(false)));
    for destination in ["origin", "host", "url", "address"] {
        assert!(raw.get(destination).is_none());
    }
    // a host that says nothing about the route means Tor
    let old: Config = serde_json::from_str(
        r#"{"data_dir":"fixture","tor_bridges":"","start_timeout_secs":1}"#,
    )?;
    assert!(!old.direct);
    assert!(serde_json::from_str::<Config>(
        r#"{"data_dir":"fixture","tor_bridges":"","start_timeout_secs":1,"origin":"x"}"#
    )
    .is_err());
    Ok(())
}

#[test]
fn a_limit_order_takes_only_the_digits_the_exchange_takes() -> io::Result<()> {
    assert_eq!(order_places("GRIN-BTC"), Some((8, 9)));
    assert_eq!(order_places("GRIN-USDT"), Some((6, 9)));
    assert_eq!(order_places("WOW-BTC"), None);
    assert_eq!(order_places("GRIN-XMR"), None);
    let order = |market, price, qty| -> io::Result<Option<LimitOrder>> {
        Ok(LimitOrder::checked(market, Side::Buy, amount(price)?, amount(qty)?))
    };
    assert!(order("GRIN-BTC", "0.00000027", "150.123456789")?.is_some());
    assert!(order("GRIN-BTC", "0.000000271", "150")?.is_none());
    assert!(order("GRIN-BTC", "0.00000027", "150.1234567891")?.is_none());
    assert!(order("GRIN-USDT", "0.012345", "1")?.is_some());
    assert!(order("GRIN-USDT", "0.0123456", "1")?.is_none());
    assert!(order("GRIN-BTC", "0", "1")?.is_none());
    assert!(order("GRIN-BTC", "0.00000027", "0")?.is_none());
    assert!(order("BTC-USDT", "78000", "1")?.is_none());
    Ok(())
}

#[test]
fn an_order_needs_the_quote_asset_to_buy_and_grin_to_sell() -> io::Result<()> {
    let buy = LimitOrder::checked("GRIN-BTC", Side::Buy, amount("0.00000027")?, amount("150")?)
        .ok_or_else(|| io::Error::other("buy"))?;
    assert_eq!(buy.needs(), Some(("BTC", amount("0.0000405")?)));
    let sell = LimitOrder::checked("GRIN-USDT", Side::Sell, amount("0.0153")?, amount("75.5")?)
        .ok_or_else(|| io::Error::other("sell"))?;
    assert_eq!(sell.needs(), Some(("GRIN", amount("75.5")?)));
    assert_eq!(sell.total(), Some(amount("1.15515")?));
    // a total that does not fit twelve places is rounded against the owner
    let fine = LimitOrder::checked("GRIN-BTC", Side::Buy, amount("0.00000001")?, amount("0.000000001")?)
        .ok_or_else(|| io::Error::other("fine"))?;
    assert_eq!(fine.total(), Some(amount("0.000000000001")?));
    Ok(())
}

#[test]
fn order_numbers_are_short_and_plain() {
    assert!(order_id("42") && order_id("a1B2c3"));
    for bad in ["", "4 2", "4/2", "../orders", "4?x=1", &"9".repeat(65)] {
        assert!(!order_id(bad), "{bad:?}");
    }
}

#[test]
fn balances_from_an_older_helper_carry_no_available_part() -> io::Result<()> {
    let old: Response = serde_json::from_str(r#"{"kind":"balances","assets":{"GRIN":"5"}}"#)?;
    let Response::Balances { assets, available } = old else {
        return Err(io::Error::other("balances"));
    };
    assert_eq!(assets.get("GRIN"), Some(&amount("5")?));
    assert!(available.is_empty());
    Ok(())
}

fn sell_four() -> io::Result<LimitOrder> {
    LimitOrder::checked("GRIN-BTC", Side::Sell, amount("0.0000003")?, amount("4")?)
        .ok_or_else(|| io::Error::other("order"))
}

/// The submission is stamped by the computer's clock; pages and trades by
/// the exchange's. A computer 30 seconds ahead placed the order at its own
/// 1000, which the exchange filled at its 972.
#[test]
fn a_clock_ahead_of_the_exchange_never_proves_a_filled_order_absent() -> io::Result<()> {
    let order = sell_four()?;
    let fill = Fill { id: 1, market: order.market.clone(), side: order.side, price: order.price,
        qty: order.qty, time: 972 };
    let orders = OrderPage { complete: true, checked_at: 1470, orders: Vec::new() };
    let listed = TradePage { complete: true, from: 600, through: 1470, trades: vec![fill] };
    assert_eq!(reconcile_submitted_order(&order, 1000, &orders, &listed, 1500, false), Recovery::Unknown);
    // the same fill just before a history that starts at the local submission time
    let cut = TradePage { complete: true, from: 990, through: 1470, trades: Vec::new() };
    assert_eq!(reconcile_submitted_order(&order, 1000, &orders, &cut, 1500, false), Recovery::Unknown);
    Ok(())
}

/// A computer some seconds behind the exchange still gets an answer; clocks
/// too far apart to compare give none.
#[test]
fn a_clock_behind_the_exchange_does_not_hold_the_answer_for_ever() -> io::Result<()> {
    let order = sell_four()?;
    let orders = OrderPage { complete: true, checked_at: 1528, orders: Vec::new() };
    let trades = TradePage { complete: true, from: 600, through: 1528, trades: Vec::new() };
    assert_eq!(reconcile_submitted_order(&order, 1000, &orders, &trades, 1500, false), Recovery::Absent);
    for apart in [1000u64, 2000] {
        let orders = OrderPage { complete: true, checked_at: apart, orders: Vec::new() };
        let trades = TradePage { complete: true, from: 0, through: apart, trades: Vec::new() };
        assert_eq!(reconcile_submitted_order(&order, 1000, &orders, &trades, 1500, false), Recovery::Unknown);
    }
    Ok(())
}
