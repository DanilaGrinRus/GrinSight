//! Exact order preparation, response verification and fail-closed recovery.

use crate::Amount;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const RECOVERY_SECONDS: u64 = 120;
/// The exchange stamps its pages and trades with its own clock, the wallet
/// stamps the submission with the computer's. A page whose time is further
/// than this from the computer's proves no absence.
const CLOCK_DOUBT: u64 = 120;
/// Slack for every comparison of an exchange time with a local one: the
/// doubt above plus the time the following request may take.
const CLOCK_MARGIN: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
    Sell,
}

fn price_within(side: Side, actual: Amount, limit: Amount) -> bool {
    actual.is_positive()
        && match side {
            Side::Buy => actual <= limit,
            Side::Sell => actual >= limit,
        }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub id: u64,
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub qty: Amount,
    pub time: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderStatus {
    pub id: Option<u64>,
    pub filled: Amount,
    pub remaining: Amount,
}

fn valid_fill(market: &str, side: Side, price: Amount, fill: &Fill) -> bool {
    fill.id > 0
        && fill.market == market
        && fill.side == side
        && fill.qty.is_positive()
        && price_within(side, fill.price, price)
}

fn fill_sum(market: &str, side: Side, price: Amount, fills: &[Fill]) -> Option<Amount> {
    let mut seen = BTreeSet::new();
    fills.iter().try_fold(Amount::ZERO, |sum, fill| {
        if valid_fill(market, side, price, fill) && seen.insert(fill.id) {
            sum.checked_add(fill.qty)
        } else {
            None
        }
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelCandidate {
    pub id: u64,
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub original_qty: Amount,
    pub qty_remaining: Amount,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderPage {
    pub complete: bool,
    pub checked_at: u64,
    pub orders: Vec<CancelCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradePage {
    pub complete: bool,
    pub from: u64,
    pub through: u64,
    pub trades: Vec<Fill>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Unknown,
    Recognized(OrderStatus),
    Absent,
}

/// Reconcile a single sent order. Page coverage must be established by
/// the API contract, not by a short response or by an empty array.
pub fn reconcile_submitted_order(
    intent: &crate::LimitOrder, submitted_at: u64, orders: &OrderPage, trades: &TradePage,
    now: u64, exclusive_window_confirmed: bool,
) -> Recovery {
    if submitted_at == 0
        || orders.checked_at.saturating_add(CLOCK_MARGIN) < submitted_at
        || orders.checked_at > now.saturating_add(CLOCK_MARGIN)
    {
        return Recovery::Unknown;
    }
    let mut candidates = orders
        .orders
        .iter()
        .filter(|order| order.id > 0 && order.market == intent.market && order.side == intent.side
            && order.price == intent.price && order.original_qty == intent.qty
            && order.qty_remaining.is_positive() && order.qty_remaining <= intent.qty);
    if let Some(order) = candidates.next() {
        if !orders.complete || candidates.next().is_some() {
            return Recovery::Unknown;
        }
        let Some(filled) = intent.qty.checked_sub(order.qty_remaining) else {
            return Recovery::Unknown;
        };
        return Recovery::Recognized(OrderStatus {
            id: Some(order.id),
            filled,
            remaining: order.qty_remaining,
        });
    }
    // No order ID in the trades feed. Any potentially related execution in
    // a non-exclusive window prevents a negative answer or a positive guess.
    // The window opens earlier than the local submission time by the margin:
    // a computer ahead of the exchange sees its own fill as an earlier one.
    let matching: Vec<_> = trades
        .trades
        .iter()
        .filter(|fill| {
            fill.market == intent.market
                && fill.side == intent.side
                && fill.time.saturating_add(CLOCK_MARGIN) >= submitted_at
        })
        .cloned()
        .collect();
    if !matching.is_empty() {
        return if trades.complete
            && orders.complete
            && exclusive_window_confirmed
            && trades.from.saturating_add(CLOCK_MARGIN) <= submitted_at
            && trades.through >= orders.checked_at
            && fill_sum(&intent.market, intent.side, intent.price, &matching) == Some(intent.qty)
        {
            Recovery::Recognized(OrderStatus {
                id: None,
                filled: intent.qty,
                remaining: Amount::ZERO,
            })
        } else {
            Recovery::Unknown
        };
    }
    let deadline = submitted_at.saturating_add(RECOVERY_SECONDS);
    if orders.complete
        && trades.complete
        && now >= deadline
        && orders.checked_at.abs_diff(now) <= CLOCK_DOUBT
        && orders.checked_at >= deadline.saturating_add(CLOCK_MARGIN)
        && trades.from.saturating_add(CLOCK_MARGIN) <= submitted_at
        && trades.through >= orders.checked_at
        && trades.through <= now.saturating_add(CLOCK_MARGIN)
    {
        Recovery::Absent
    } else {
        Recovery::Unknown
    }
}
