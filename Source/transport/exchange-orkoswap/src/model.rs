use crate::http::{valid_token, Failure, Reply};
use fly_paycore_exchange_pipe::{
    order_id, simple_id, Amount, Asset, Availability, Level, LimitOrder, Market, OpenOrder,
    OwnTrade, Placed, PriceStatus, PublicTrade, Reserves, Secret, Side, WithdrawalOffer,
};
use serde_json::Value;
use serde::{
    de::{self, DeserializeOwned, MapAccess, Visitor},
    Deserialize, Deserializer,
};
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, marker::PhantomData};

const SECONDS_IN_DAY: u64 = 86_400;
const CLOCK_SKEW: u64 = 300;
const MAX_LIST: usize = 1_000;
const SHOWN_TRADES: usize = 40;

pub fn parse<T: DeserializeOwned>(reply: &Reply) -> Result<T, Failure> {
    serde_json::from_slice(&reply.body).map_err(|_| Failure::InvalidResponse)
}

fn distinct_assets<'de, D, T>(source: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Assets<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Assets<T> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("unique asset entries")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Self::Value, M::Error> {
            let mut assets = BTreeMap::new();
            while let Some((key, value)) = entries.next_entry::<String, T>()? {
                if assets.len() >= MAX_LIST
                    || !simple_id(&key)
                    || assets.insert(key, value).is_some()
                {
                    return Err(de::Error::custom("invalid asset entries"));
                }
            }
            Ok(assets)
        }
    }

    source.deserialize_map(Assets(PhantomData))
}

#[derive(Deserialize)]
struct Login {
    token: Secret,
    #[serde(rename = "totp_enabled")]
    _totp_enabled: bool,
}

pub fn token(reply: &Reply) -> Result<Secret, Failure> {
    let Login { token, .. } = parse(reply)?;
    if !valid_token(&token) {
        return Err(Failure::InvalidResponse);
    }
    Ok(token)
}

#[derive(Deserialize)]
struct Balances {
    balances: Vec<Balance>,
}

#[derive(Deserialize)]
struct Balance {
    asset: String,
    available: Amount,
    locked: Amount,
}

pub fn balances(reply: &Reply) -> Result<BTreeMap<String, Amount>, Failure> {
    funds(reply).map(|funds| funds.totals)
}

/// Every asset's whole balance and the part of it no open order holds.
pub struct Funds {
    pub totals: BTreeMap<String, Amount>,
    pub free: BTreeMap<String, Amount>,
}

pub fn funds(reply: &Reply) -> Result<Funds, Failure> {
    let Balances { balances } = parse(reply)?;
    if balances.len() > MAX_LIST {
        return Err(Failure::InvalidResponse);
    }
    let mut totals = BTreeMap::new();
    let mut free = BTreeMap::new();
    for entry in balances {
        let total = entry
            .available
            .checked_add(entry.locked)
            .ok_or(Failure::InvalidResponse)?;
        if !simple_id(&entry.asset) || totals.insert(entry.asset.clone(), total).is_some() {
            return Err(Failure::InvalidResponse);
        }
        free.insert(entry.asset, entry.available);
    }
    Ok(Funds { totals, free })
}

fn text<'a>(entry: &'a Value, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|name| entry.get(*name).and_then(Value::as_str))
}

fn number(entry: &Value, names: &[&str]) -> Option<Amount> {
    text(entry, names)?.parse().ok()
}

fn side(entry: &Value) -> Option<Side> {
    match text(entry, &["side"])? {
        "buy" => Some(Side::Buy),
        "sell" => Some(Side::Sell),
        _ => None,
    }
}

/// The exchange writes an order number as a number or as text.
fn order_number(entry: &Value) -> Option<String> {
    let value = entry.get("order_id").or_else(|| entry.get("id"))?;
    let number = value
        .as_u64()
        .map(|number| number.to_string())
        .or_else(|| value.as_str().map(str::to_owned))?;
    order_id(&number).then_some(number)
}

/// Seconds from the exchange's `time_ms`, or from a plain `time`.
fn seconds(entry: &Value) -> Option<u64> {
    entry
        .get("time_ms")
        .and_then(Value::as_u64)
        .and_then(|time| time.checked_div(1_000))
        .or_else(|| entry.get("time").and_then(Value::as_u64))
        .filter(|time| *time > 0)
}

/// What an accepted order's answer says. The order is placed whatever this
/// reads: an answer that cannot be understood only leaves the details out.
pub fn placed(reply: &Reply, order: &LimitOrder) -> Placed {
    let unknown = Placed {
        id: None,
        filled: Amount::ZERO,
        resting: None,
    };
    let Ok(answer) = parse::<Value>(reply) else {
        return unknown;
    };
    let id = order_number(&answer);
    let filled = answer
        .get("trades")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_LIST)
        .try_fold(Amount::ZERO, |sum, trade| {
            sum.checked_add(number(trade, &["qty"])?)
        });
    let resting = number(&answer, &["resting_qty"]);
    let (Some(filled), true) = (
        filled,
        resting.is_none_or(|resting| resting <= order.qty),
    ) else {
        return Placed { id, ..unknown };
    };
    if filled > order.qty {
        return Placed { id, ..unknown };
    }
    Placed {
        id,
        filled,
        resting,
    }
}

/// The owner's open orders. One unreadable entry fails the whole list: an
/// order must not silently go missing from it.
pub fn open_orders(reply: &Reply) -> Result<Vec<OpenOrder>, Failure> {
    let answer: Value = parse(reply)?;
    let list = answer
        .get("orders")
        .and_then(Value::as_array)
        .filter(|list| list.len() <= MAX_LIST)
        .ok_or(Failure::InvalidResponse)?;
    list.iter()
        .map(|entry| {
            let market = text(entry, &["market"]).filter(|market| simple_id(market))?;
            Some(OpenOrder {
                id: order_number(entry)?,
                market: market.to_owned(),
                side: side(entry)?,
                price: number(entry, &["price"]).filter(|price| price.is_positive())?,
                qty_remaining: number(entry, &["qty_remaining"])
                    .filter(|left| left.is_positive())?,
                qty: number(entry, &["qty", "original_qty"]),
                time: seconds(entry),
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(Failure::InvalidResponse)
}

/// The owner's latest trades, newest first.
pub fn own_trades(reply: &Reply) -> Result<Vec<OwnTrade>, Failure> {
    let answer: Value = parse(reply)?;
    let list = answer
        .get("trades")
        .and_then(Value::as_array)
        .filter(|list| list.len() <= MAX_LIST)
        .ok_or(Failure::InvalidResponse)?;
    let mut trades = list
        .iter()
        .map(|entry| {
            let market = text(entry, &["market"]).filter(|market| simple_id(market))?;
            Some(OwnTrade {
                time: seconds(entry)?,
                market: market.to_owned(),
                side: side(entry)?,
                price: number(entry, &["price"]).filter(|price| price.is_positive())?,
                qty: number(entry, &["qty"]).filter(|qty| qty.is_positive())?,
                total: number(entry, &["total"]),
                fee: number(entry, &["fee"]),
                fee_asset: text(entry, &["fee_asset"])
                    .filter(|asset| simple_id(asset))
                    .map(str::to_owned),
                maker: text(entry, &["role"]).map(|role| role == "maker"),
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(Failure::InvalidResponse)?;
    trades.sort_by_key(|trade| std::cmp::Reverse(trade.time));
    trades.truncate(200);
    Ok(trades)
}

pub fn slatepack(text: &Secret) -> bool {
    let text = text.expose();
    let trimmed = text.trim();
    (1..=16_000).contains(&text.len())
        && text.is_ascii()
        && trimmed.starts_with("BEGINSLATEPACK.")
        && trimmed.ends_with("ENDSLATEPACK.")
}

fn slate_id(text: &str) -> bool {
    let group_sizes = [8, 4, 4, 4, 12];
    let groups: Vec<_> = text.split('-').collect();
    groups.len() == group_sizes.len()
        && groups.iter().zip(group_sizes).all(|(group, size)| {
            group.len() == size && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

#[derive(Deserialize)]
pub struct DepositReply {
    pub amount: Amount,
    pub slatepack: Secret,
}

pub fn deposit(reply: &Reply, expected: Amount) -> Result<DepositReply, Failure> {
    let accepted: DepositReply = parse(reply)?;
    if accepted.amount != expected || !slatepack(&accepted.slatepack) {
        return Err(Failure::InvalidResponse);
    }
    Ok(accepted)
}

#[derive(Deserialize)]
struct Offer {
    amount: Amount,
    fee: Amount,
    receive: Amount,
    slate_id: String,
    slatepack: Secret,
    finish_key: Secret,
    expires_in_seconds: u64,
}

pub fn withdrawal(
    reply: &Reply,
    expected: Amount,
    sent_at: u64,
    now: u64,
) -> Result<WithdrawalOffer, Failure> {
    let offer: Offer = parse(reply)?;
    if !(1..=600).contains(&offer.expires_in_seconds)
        || !slate_id(&offer.slate_id)
        || !slatepack(&offer.slatepack)
        || !valid_token(&offer.finish_key)
    {
        return Err(Failure::InvalidResponse);
    }
    let offer = WithdrawalOffer {
        amount: offer.amount,
        fee: offer.fee,
        receive: offer.receive,
        slate_id: offer.slate_id,
        slatepack: offer.slatepack,
        finish_key: offer.finish_key,
        expires_at: sent_at
            .checked_add(offer.expires_in_seconds)
            .ok_or(Failure::InvalidResponse)?,
    };
    if !offer.terms_match(expected, now) {
        return Err(Failure::InvalidResponse);
    }
    Ok(offer)
}

#[derive(Deserialize)]
struct Offers {
    offers: Vec<ExistingOffer>,
}

#[derive(Deserialize)]
struct ExistingOffer {
    slate_id: String,
    status: Option<String>,
    amount: Amount,
    time_ms: u64,
}

pub fn current_offer(
    reply: &Reply,
    expected: &str,
    amount: Amount,
    now: u64,
) -> Result<bool, Failure> {
    let page: Offers = parse(reply)?;
    if page.offers.len() > MAX_LIST {
        return Err(Failure::InvalidResponse);
    }
    let mut open = page.offers.iter().filter(|offer| {
        let Some(created) = offer.time_ms.checked_div(1000) else {
            return false;
        };
        (offer.status.is_none() || offer.status.as_deref() == Some("open"))
            && created <= now
            && now < created.saturating_add(600)
    });
    let Some(offer) = open.next() else {
        return Ok(false);
    };
    Ok(open.next().is_none() && offer.slate_id == expected && offer.amount == amount)
}

#[derive(Deserialize)]
pub struct Submitted {
    pub withdrawal_id: u64,
    pub status: String,
    pub fee: Amount,
    pub receive: Amount,
}

pub fn submitted(reply: &Reply, fee: Amount, receive: Amount) -> Result<Submitted, Failure> {
    let value: Submitted = parse(reply)?;
    if value.withdrawal_id == 0
        || value.fee != fee
        || value.receive != receive
        || !matches!(
            value.status.as_str(),
            "requested" | "sending" | "sent" | "failed" | "needs_review"
        )
    {
        return Err(Failure::InvalidResponse);
    }
    Ok(value)
}

#[derive(Deserialize)]
struct Markets {
    markets: Vec<Market>,
}

pub fn markets(reply: &Reply) -> Result<Vec<Market>, Failure> {
    let Markets { markets } = parse(reply)?;
    let mut names = BTreeSet::new();
    if markets.len() > MAX_LIST
        || markets.iter().any(|market| {
            !simple_id(&market.name)
                || !simple_id(&market.base)
                || !simple_id(&market.quote)
                || market.name != format!("{}-{}", market.base, market.quote)
                || market.base == market.quote
                || !names.insert(market.name.as_str())
                || [market.best_bid, market.best_ask, market.last_price]
                    .into_iter()
                    .flatten()
                    .any(|n| !n.is_positive())
                || market
                    .best_bid
                    .zip(market.best_ask)
                    .is_some_and(|(bid, ask)| bid > ask)
        })
    {
        return Err(Failure::InvalidResponse);
    }
    Ok(markets)
}

#[derive(Deserialize)]
struct Status {
    #[serde(deserialize_with = "distinct_assets")]
    assets: BTreeMap<String, AssetStatus>,
    kill_switch: bool,
}

#[derive(Deserialize)]
struct AssetStatus {
    deposits: String,
    withdrawals: String,
}

#[derive(Deserialize)]
struct ReserveList {
    assets: Vec<Reserve>,
    generated_ms: u64,
}

#[derive(Deserialize)]
struct Reserve {
    asset: String,
    held: Amount,
    owed: Amount,
    status: String,
}

#[derive(Deserialize)]
struct Fees {
    #[serde(deserialize_with = "distinct_assets")]
    min_deposit: BTreeMap<String, Amount>,
    #[serde(deserialize_with = "distinct_assets")]
    min_withdrawal: BTreeMap<String, Amount>,
    zero_fee_trading: bool,
}

#[derive(Deserialize)]
struct WithdrawalFees {
    #[serde(deserialize_with = "distinct_assets")]
    withdraw_fixed: BTreeMap<String, Option<Amount>>,
    #[serde(deserialize_with = "distinct_assets")]
    withdraw_percent: BTreeMap<String, Amount>,
}

pub fn grin_withdrawal_fee(reply: &Reply, amount: Amount) -> Result<Amount, Failure> {
    let fees: WithdrawalFees = parse(reply)?;
    let nano = "0.000000001"
        .parse()
        .map_err(|_| Failure::InvalidResponse)?;
    let fixed = fees
        .withdraw_fixed
        .get("GRIN")
        .copied()
        .flatten()
        .filter(|fixed| fixed.on_step(nano))
        .ok_or(Failure::InvalidResponse)?;
    let rate = fees
        .withdraw_percent
        .get("GRIN")
        .ok_or(Failure::InvalidResponse)?;
    amount
        .checked_percent_fee(*rate, nano)
        .and_then(|part| part.checked_add(fixed))
        .filter(|total| *total < amount)
        .ok_or(Failure::InvalidResponse)
}

pub fn grin_ready(
    status: &Reply,
    fees: &Reply,
    withdrawal: bool,
    amount: Amount,
) -> Result<bool, Failure> {
    let status: Status = parse(status)?;
    let fees: Fees = parse(fees)?;
    let Some(grin) = status.assets.get("GRIN") else {
        return Ok(false);
    };
    let (availability, minimum) = if withdrawal {
        (&grin.withdrawals, &fees.min_withdrawal)
    } else {
        (&grin.deposits, &fees.min_deposit)
    };
    Ok(!status.kill_switch
        && availability == "ok"
        && amount.is_positive()
        && minimum
            .get("GRIN")
            .is_some_and(|minimum| amount >= *minimum))
}

pub fn assets(
    status: &Reply,
    fees: &Reply,
    reserves: &Reply,
) -> Result<(BTreeMap<String, Asset>, bool), Failure> {
    let status: Status = parse(status)?;
    let fees: Fees = parse(fees)?;
    let reserves: ReserveList = parse(reserves)?;
    if status.assets.len() > MAX_LIST
        || fees.min_deposit.len() > MAX_LIST
        || fees.min_withdrawal.len() > MAX_LIST
        || reserves.assets.len() > MAX_LIST
        || reserves.generated_ms == 0
    {
        return Err(Failure::InvalidResponse);
    }
    let mut reserve_statuses = BTreeMap::new();
    for reserve in reserves.assets {
        if !simple_id(&reserve.asset) {
            return Err(Failure::InvalidResponse);
        }
        let coverage = match reserve.status.as_str() {
            "covered" if reserve.held >= reserve.owed => Reserves::Covered,
            "not_covered" | "shortfall" if reserve.held < reserve.owed => Reserves::NotCovered,
            _ => Reserves::Unknown,
        };
        if reserve_statuses.insert(reserve.asset, coverage).is_some() {
            return Err(Failure::InvalidResponse);
        }
    }
    let names: BTreeSet<_> = status
        .assets
        .keys()
        .chain(fees.min_deposit.keys())
        .chain(fees.min_withdrawal.keys())
        .chain(reserve_statuses.keys())
        .collect();
    let mut result = BTreeMap::new();
    for name in names {
        if !simple_id(name) {
            return Err(Failure::InvalidResponse);
        }
        let entries = status.assets.get(name);
        let available = |entry: Option<&str>| {
            if status.kill_switch {
                return Availability::Closed;
            }
            match entry {
                Some("ok") => Availability::Open,
                Some("paused" | "delayed" | "disabled" | "closed") => Availability::Closed,
                _ => Availability::Unknown,
            }
        };
        result.insert(
            name.to_owned(),
            Asset {
                deposit: available(entries.map(|value| value.deposits.as_str())),
                withdrawal: available(entries.map(|value| value.withdrawals.as_str())),
                reserves: reserve_statuses
                    .get(name)
                    .copied()
                    .unwrap_or(Reserves::Unknown),
                min_deposit: fees.min_deposit.get(name).copied(),
                min_withdrawal: fees.min_withdrawal.get(name).copied(),
            },
        );
    }
    Ok((result, fees.zero_fee_trading))
}

#[derive(Deserialize)]
pub struct Depth {
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}

pub fn depth(reply: &Reply) -> Result<Depth, Failure> {
    let depth: Depth = parse(reply)?;
    if depth.bids.len() > MAX_LIST
        || depth.asks.len() > MAX_LIST
        || !depth.bids.windows(2).all(|pair| {
            pair.first()
                .zip(pair.last())
                .is_some_and(|(first, next)| first.price > next.price)
        })
        || !depth.asks.windows(2).all(|pair| {
            pair.first()
                .zip(pair.last())
                .is_some_and(|(first, next)| first.price < next.price)
        })
        || depth
            .bids
            .iter()
            .chain(depth.asks.iter())
            .any(|level| !level.qty.is_positive() || !level.price.is_positive())
        || depth
            .bids
            .first()
            .zip(depth.asks.first())
            .is_some_and(|(bid, ask)| bid.price > ask.price)
    {
        return Err(Failure::InvalidResponse);
    }
    Ok(depth)
}

#[derive(Deserialize)]
struct Trades {
    trades: Vec<Trade>,
    // Absence of explicit coverage does not prove that a short page is complete.
    #[serde(default)]
    complete_since: Option<u64>,
}

#[derive(Deserialize)]
struct Trade {
    id: u64,
    price: Amount,
    qty: Amount,
    side: Side,
    time: u64,
}

/// The newest public trades, newest first. `price` checks the same reply
/// and must have accepted it before the list is shown.
pub fn recent_trades(reply: &Reply) -> Result<Vec<PublicTrade>, Failure> {
    let Trades { mut trades, .. } = parse(reply)?;
    trades.sort_by_key(|trade| std::cmp::Reverse((trade.time, trade.id)));
    Ok(trades
        .into_iter()
        .take(SHOWN_TRADES)
        .map(|trade| PublicTrade {
            time: trade.time,
            side: trade.side,
            price: trade.price,
            qty: trade.qty,
        })
        .collect())
}

pub fn price(
    reply: &Reply,
    now: u64,
) -> Result<(PriceStatus, Option<u64>, Option<Amount>), Failure> {
    let Trades {
        trades,
        complete_since,
    } = parse(reply)?;
    let mut ids = BTreeSet::new();
    if trades.len() > MAX_LIST
        || trades.iter().any(|trade| {
            trade.id == 0
                || !ids.insert(trade.id)
                || trade.time == 0
                || trade.time > now.saturating_add(CLOCK_SKEW)
                || !trade.price.is_positive()
                || !trade.qty.is_positive()
        })
    {
        return Err(Failure::InvalidResponse);
    }
    let Some(date) = reply.date.filter(|date| date.abs_diff(now) <= CLOCK_SKEW) else {
        return Ok((PriceStatus::Unknown, None, None));
    };
    let cutoff = date.saturating_sub(SECONDS_IN_DAY);
    let newest = trades.iter().max_by_key(|trade| (trade.time, trade.id));
    if let Some(trade) = newest.filter(|trade| trade.time >= cutoff && trade.time <= date) {
        return Ok((PriceStatus::Recent, Some(trade.time), Some(trade.price)));
    }
    if complete_since.is_some_and(|time| time <= cutoff)
        || newest.is_some_and(|trade| trade.time < cutoff)
            && trades.windows(2).all(|pair| {
                pair.first()
                    .zip(pair.last())
                    .is_some_and(|(first, next)| first.time >= next.time)
            })
    {
        // The observed response is a latest-first list. If its newest trade
        // predates the cutoff, the list covers the gap to the response time.
        return Ok((PriceStatus::NoRecentTrades, None, None));
    }
    Ok((PriceStatus::Unknown, None, None))
}
