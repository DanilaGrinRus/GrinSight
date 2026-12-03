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
    check_order_result, order_id, order_places, prepare_order, reconcile_order, Amount,
    CancelCandidate, Config, Fill, Level, LimitOrder, OrderFill, OrderIntent, OrderPage,
    OrderStatus, Precision, PrepareOrder, Recovery, Request, Response, Secret, Side, TradePage,
    WithdrawalOffer,
};
use std::{io, path::PathBuf};

fn amount(value: &str) -> io::Result<Amount> {
    value.parse().map_err(io::Error::other)
}

fn intent() -> io::Result<OrderIntent> {
    Ok(OrderIntent {
        market: "GRIN-BTC".into(),
        side: Side::Sell,
        price: amount("3")?,
        qty: amount("4.000000014")?,
        minimum_received: amount("11.97600004")?,
        expires_at: 500,
        submitted_at: 100,
    })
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
fn order_requires_rules_depth_and_step_before_showing_exact_terms() -> io::Result<()> {
    let params = PrepareOrder {
        market: "GRIN-BTC",
        side: Side::Sell,
        limit_price: amount("3")?,
        requested_qty: amount("4.000000017")?,
        zero_fee_trading: false,
        deadline: 500,
    };
    let rules = Precision {
        price_step: amount("0.00000001")?,
        quantity_step: amount("0.000000001")?,
        received_step: amount("0.00000001")?,
    };
    let depth = [Level {
        price: amount("3.5")?,
        qty: amount("5")?,
    }];
    assert!(prepare_order(&params, None, 14, 100, &depth, &[]).is_none());
    assert!(prepare_order(&params, Some(rules), 14, 100, &[], &depth).is_none());
    let checked = prepare_order(&params, Some(rules), 14, 100, &depth, &[])
        .ok_or_else(|| io::Error::other("order"))?;
    assert_eq!(checked.qty, amount("4.000000014")?);
    assert_eq!(checked.minimum_received, amount("11.97600004")?);
    let buy = PrepareOrder {
        side: Side::Buy,
        zero_fee_trading: true,
        ..params
    };
    let asks = [Level {
        price: amount("2.9")?,
        qty: amount("5")?,
    }];
    let checked = prepare_order(&buy, Some(rules), 14, 100, &[], &asks)
        .ok_or_else(|| io::Error::other("order"))?;
    assert_eq!(checked.minimum_received, amount("4.00000001")?);
    Ok(())
}

#[test]
fn verifies_partial_execution_and_rejects_changed_terms() -> io::Result<()> {
    let intent = intent()?;
    let mut fill = OrderFill {
        id: Some(42),
        market: intent.market.clone(),
        side: intent.side,
        price: intent.price,
        original_qty: intent.qty,
        resting_qty: amount("2.000000014")?,
        trades: vec![Fill {
            id: 10,
            market: intent.market.clone(),
            side: Side::Sell,
            price: amount("3.1")?,
            qty: amount("2")?,
            time: 302,
        }],
    };
    assert_eq!(
        check_order_result(&intent, &fill),
        Some(OrderStatus {
            id: Some(42),
            filled: amount("2")?,
            remaining: amount("2.000000014")?,
        })
    );
    fill.side = Side::Buy;
    assert!(check_order_result(&intent, &fill).is_none());
    fill.side = Side::Sell;
    fill.price = amount("2.9")?;
    assert!(check_order_result(&intent, &fill).is_none());
    fill.price = intent.price;
    fill.original_qty = amount("4")?;
    assert!(check_order_result(&intent, &fill).is_none());
    fill.original_qty = intent.qty;
    fill.resting_qty = amount("2")?;
    assert!(check_order_result(&intent, &fill).is_none());
    Ok(())
}

#[test]
fn unknown_order_stays_unknown_without_complete_post_deadline_pages() -> io::Result<()> {
    let intent = intent()?;
    let mut orders = OrderPage {
        complete: true,
        checked_at: 219,
        orders: Vec::new(),
    };
    let mut trades = TradePage {
        complete: true,
        from: 100,
        through: 230,
        trades: Vec::new(),
    };
    assert_eq!(
        reconcile_order(&intent, &orders, &trades, 230, false),
        Recovery::Unknown
    );
    orders.checked_at = 220;
    assert_eq!(
        reconcile_order(&intent, &orders, &trades, 230, false),
        Recovery::Absent
    );
    orders.complete = false;
    assert_eq!(
        reconcile_order(&intent, &orders, &trades, 230, false),
        Recovery::Unknown
    );
    orders.complete = true;
    trades.through = 219;
    assert_eq!(
        reconcile_order(&intent, &orders, &trades, 230, false),
        Recovery::Unknown
    );
    trades.through = 230;
    trades.trades.push(Fill {
        id: 1,
        market: intent.market.clone(),
        side: intent.side,
        price: intent.price,
        qty: intent.qty,
        time: 112,
    });
    assert_eq!(
        reconcile_order(&intent, &orders, &trades, 230, false),
        Recovery::Unknown
    );
    assert!(matches!(
        reconcile_order(&intent, &orders, &trades, 230, true),
        Recovery::Recognized(OrderStatus {
            id: None,
            remaining: Amount::ZERO,
            ..
        })
    ));
    let candidate = CancelCandidate {
        id: 42,
        market: intent.market.clone(),
        side: intent.side,
        price: intent.price,
        original_qty: intent.qty,
        qty_remaining: amount("1")?,
    };
    assert!(candidate.matches(&intent, 42));
    assert!(!candidate.matches(&intent, 43));
    orders.orders = vec![
        candidate.clone(),
        CancelCandidate {
            id: 43,
            ..candidate
        },
    ];
    assert_eq!(
        reconcile_order(&intent, &orders, &trades, 230, true),
        Recovery::Unknown
    );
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
