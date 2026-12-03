//! Plain limit orders, as the exchange's own client places them: an order
//! may rest in the book, is listed among the owner's open orders and can be
//! cancelled there.

use crate::{simple_id, Amount, Side};
use serde::{Deserialize, Serialize};

/// Fractional digits the exchange takes in a price and in a quantity of a
/// market. Its API does not publish them; these are the limits its own web
/// client checks an order against before sending it.
pub fn order_places(market: &str) -> Option<(u32, u32)> {
    let (base, quote) = market.split_once('-')?;
    let quantity = match base {
        "GRIN" => 9,
        _ => return None,
    };
    let price = match quote {
        "BTC" => 8,
        "USDT" => 6,
        _ => return None,
    };
    Some((price, quantity))
}

/// One limit order exactly as it is shown to the owner and then sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitOrder {
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub qty: Amount,
}

impl LimitOrder {
    /// An order that may be sent: a market with known limits, positive
    /// numbers and no more digits than the exchange takes.
    pub fn checked(market: &str, side: Side, price: Amount, qty: Amount) -> Option<Self> {
        let (price_places, quantity_places) = order_places(market)?;
        (simple_id(market)
            && price.is_positive()
            && qty.is_positive()
            && price.within_places(price_places)
            && qty.within_places(quantity_places))
        .then(|| Self {
            market: market.to_owned(),
            side,
            price,
            qty,
        })
    }

    pub fn valid(&self) -> bool {
        Self::checked(&self.market, self.side, self.price, self.qty).is_some()
    }

    /// Price times quantity in the quote asset, rounded up.
    pub fn total(&self) -> Option<Amount> {
        self.price.checked_mul_up(self.qty)
    }

    /// The asset the order takes from the available funds, and how much:
    /// the quote asset for a buy, the base asset for a sell.
    pub fn needs(&self) -> Option<(&str, Amount)> {
        let (base, quote) = self.market.split_once('-')?;
        match self.side {
            Side::Buy => Some((quote, self.total()?)),
            Side::Sell => Some((base, self.qty)),
        }
    }
}

/// What the exchange answered to a placed order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placed {
    /// The exchange's number of the order, when it named one.
    pub id: Option<String>,
    /// How much of the quantity was traded at once.
    pub filled: Amount,
    /// How much stays in the book, when the answer said so.
    pub resting: Option<Amount>,
}

/// An order of the owner that is still in the book.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenOrder {
    pub id: String,
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub qty_remaining: Amount,
    pub qty: Option<Amount>,
    pub time: Option<u64>,
}

/// A finished trade of the owner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnTrade {
    pub time: u64,
    pub market: String,
    pub side: Side,
    pub price: Amount,
    pub qty: Amount,
    pub total: Option<Amount>,
    pub fee: Option<Amount>,
    pub fee_asset: Option<String>,
    pub maker: Option<bool>,
}

/// An order number as the exchange writes it: short, digits and letters only.
pub fn order_id(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}
