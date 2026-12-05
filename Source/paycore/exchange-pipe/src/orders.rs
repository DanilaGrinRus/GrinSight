//! Exact order preparation, response verification and fail-closed recovery.

use crate::{simple_id, Amount, Level};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const RECOVERY_SECONDS: u64 = 120;
const MARK_CHOICES: u128 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
    Sell,
}

/// Only passed by the caller for a market with a confirmed order contract.
/// A public book's display precision does not establish either of its steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Precision {
    pub price_step: Amount,
    pub quantity_step: Amount,
    pub received_step: Amount,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepareOrder<'a> {
    pub market: &'a str,
    pub side: Side,
    pub limit_price: Amount,
    pub requested_qty: Amount,
    pub zero_fee_trading: bool,
    pub deadline: u64,
}

/// Proposed exact values must be confirmed by the owner and journaled before POST.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderIntent {
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub qty: Amount,
    pub minimum_received: Amount,
    pub expires_at: u64,
    /// The host sets this to the journal time immediately before the only POST.
    pub submitted_at: u64,
}

fn marked_quantity(requested: Amount, step: Amount, random: u16) -> Option<Amount> {
    if !requested.on_step(step) {
        return None;
    }
    let steps = requested.count(step)?;
    let block = steps.checked_div(MARK_CHOICES)?.checked_mul(MARK_CHOICES)?;
    let desired_mark = u128::from(random).checked_rem(MARK_CHOICES)?;
    let marked = block.checked_add(desired_mark)?;
    let marked = if marked <= steps && marked != 0 {
        marked
    } else {
        marked.checked_sub(MARK_CHOICES)?
    };
    (marked > 0).then_some(())?;
    Amount::steps(step, marked)
}

/// Mark a quantity within its existing limit, and compute the conservative
/// received amount using only executable depth and verified fee terms.
pub fn prepare_order(
    order: &PrepareOrder<'_>,
    precision: Option<Precision>,
    random_mark: u16,
    now: u64,
    bids: &[Level],
    asks: &[Level],
) -> Option<OrderIntent> {
    let rules = precision?;
    if !simple_id(order.market)
        || !order.limit_price.is_positive()
        || !order.limit_price.on_step(rules.price_step)
        || order.deadline <= now
    {
        return None;
    }
    let qty = marked_quantity(order.requested_qty, rules.quantity_step, random_mark)?;
    let depth = match order.side {
        Side::Buy => asks,
        Side::Sell => bids,
    };
    let available = depth
        .iter()
        .filter(|level| {
            level.qty.is_positive() && price_within(order.side, level.price, order.limit_price)
        })
        .try_fold(Amount::ZERO, |total, level| total.checked_add(level.qty))?;
    if available < qty {
        return None;
    }
    let gross = match order.side {
        Side::Buy => qty,
        Side::Sell => qty.checked_mul(order.limit_price)?,
    };
    let net = gross.net_after_trade_fee(order.zero_fee_trading)?;
    let minimum_received = Amount::steps(rules.received_step, net.count(rules.received_step)?)?;
    minimum_received.is_positive().then_some(())?;
    Some(OrderIntent {
        market: order.market.to_owned(),
        side: order.side,
        price: order.limit_price,
        qty,
        minimum_received,
        expires_at: order.deadline,
        submitted_at: 0,
    })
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderFill {
    pub id: Option<u64>,
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub original_qty: Amount,
    pub resting_qty: Amount,
    pub trades: Vec<Fill>,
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

/// Verify that the server acknowledged precisely the confirmed order.
pub fn check_order_result(intent: &OrderIntent, result: &OrderFill) -> Option<OrderStatus> {
    if intent.submitted_at == 0
        || intent.submitted_at >= intent.expires_at
        || result.market != intent.market
        || result.side != intent.side
        || result.price != intent.price
        || result.original_qty != intent.qty
        || result.id == Some(0)
        || (result.resting_qty.is_positive() && result.id.is_none())
    {
        return None;
    }
    let filled = fill_sum(&intent.market, intent.side, intent.price, &result.trades)?;
    if filled.checked_add(result.resting_qty)? != intent.qty {
        return None;
    }
    Some(OrderStatus {
        id: result.id,
        filled,
        remaining: result.resting_qty,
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

impl CancelCandidate {
    /// An independently verified current snapshot is required immediately
    /// before canceling a previously recognized exchange order.
    pub fn matches(&self, intent: &OrderIntent, expected_id: u64) -> bool {
        self.id == expected_id
            && self.id > 0
            && self.market == intent.market
            && self.side == intent.side
            && self.price == intent.price
            && self.original_qty == intent.qty
            && self.qty_remaining.is_positive()
            && self.qty_remaining <= intent.qty
    }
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

/// Reconcile a single sent intent. Page coverage must be established by
/// the API contract, not by a short response or by an empty array.
pub fn reconcile_order(
    intent: &OrderIntent,
    orders: &OrderPage,
    trades: &TradePage,
    now: u64,
    exclusive_window_confirmed: bool,
) -> Recovery {
    let order = crate::LimitOrder { market: intent.market.clone(), side: intent.side,
        price: intent.price, qty: intent.qty };
    reconcile_submitted_order(&order, intent.submitted_at, orders, trades, now, exclusive_window_confirmed)
}

pub fn reconcile_submitted_order(
    intent: &crate::LimitOrder, submitted_at: u64, orders: &OrderPage, trades: &TradePage,
    now: u64, exclusive_window_confirmed: bool,
) -> Recovery {
    if submitted_at == 0
        || orders.checked_at < submitted_at
        || orders.checked_at > now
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
    let matching: Vec<_> = trades
        .trades
        .iter()
        .filter(|fill| {
            fill.market == intent.market
                && fill.side == intent.side
                && fill.time >= submitted_at
                && fill.time <= now
        })
        .cloned()
        .collect();
    if !matching.is_empty() {
        return if trades.complete
            && orders.complete
            && exclusive_window_confirmed
            && trades.from <= submitted_at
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
        && orders.checked_at >= deadline
        && trades.from <= submitted_at
        && trades.through >= orders.checked_at
        && trades.through <= now
    {
        Recovery::Absent
    } else {
        Recovery::Unknown
    }
}
