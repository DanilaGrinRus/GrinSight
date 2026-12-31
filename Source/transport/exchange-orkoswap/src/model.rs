use crate::http::{valid_token, Failure, Reply};
use fly_paycore_exchange_pipe::{
    order_id, simple_id, Amount, Asset, Availability, Level, LimitOrder, Market, OpenOrder,
    OwnTrade, Placed, PriceStatus, PublicTrade, Reserves, Secret, Side, WithdrawalOffer, WithdrawalRow, WithdrawalStatus,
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
const SHOWN_WITHDRAWALS: usize = 100;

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
    let decode = |value: &Value| -> Option<String> {
        let number = value
            .as_u64()
            .map(|number| number.to_string())
            .or_else(|| value.as_str().map(str::to_owned))?;
        order_id(&number).then_some(number)
    };
    let id = decode(entry.get("order_id").or_else(|| entry.get("id"))?)?;
    if entry.get("order_id").is_some() && entry.get("id").is_some_and(|other| decode(other).as_ref() != Some(&id)) {
        return None;
    }
    Some(id)
}

/// If both timestamps are present they must describe the same second.
fn seconds(entry: &Value) -> Option<u64> {
    let time = match entry.get("time_ms") {
        Some(ms) => ms.as_u64()?.checked_div(1_000)?,
        None => entry.get("time")?.as_u64()?,
    };
    (time > 0 && entry.get("time").is_none_or(|t| t.as_u64() == Some(time))).then_some(time)
}

fn consistent_time(entry: &Value) -> bool {
    (entry.get("time").is_none() && entry.get("time_ms").is_none()) || seconds(entry).is_some()
}

fn successful(answer: &Value) -> bool {
    answer.is_object()
        && answer.get("error").is_none_or(Value::is_null)
        && !matches!(answer.get("status").and_then(Value::as_str),
            Some("failed" | "failure" | "error" | "rejected"))
        && ["success", "ok"].iter().all(|key| {
            answer.get(*key).is_none_or(|flag| flag.as_bool() == Some(true))
        })
}

/// A truncated page cannot prove a missing order even if marked complete.
fn complete_page(answer: &Value) -> bool {
    answer.get("complete").and_then(Value::as_bool) == Some(true)
        && answer.get("has_more").is_none_or(|more| more.as_bool() == Some(false))
        && ["next", "next_cursor"].iter().all(|key| answer.get(*key).is_none_or(Value::is_null))
}

fn trade_number(entry: &Value) -> Option<u64> {
    let decode = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok());
    let id = decode(entry.get("id").or_else(|| entry.get("trade_id"))?)?;
    (id > 0 && entry.get("trade_id").is_none_or(|v| decode(v) == Some(id))).then_some(id)
}

/// DELETE may return an empty response or {}. If a receipt is supplied,
/// a refusal or a different order number cannot acknowledge this cancellation.
pub fn cancel_ack(reply: &Reply, expected_id: &str) -> Result<(), Failure> {
    if reply.body.is_empty() {
        return Ok(());
    }
    let answer: Value = parse(reply).map_err(|_| Failure::OutcomeUnknown)?;
    if !successful(&answer)
        || !answer.as_object().is_some_and(|obj| obj.is_empty()
            || ["success", "ok", "status", "cancelled", "canceled"].iter().any(|k| obj.contains_key(*k)))
        || ["cancelled", "canceled"].iter().any(|key| {
            answer.get(*key).is_some_and(|flag| flag.as_bool() != Some(true))
        })
        || answer.get("status").is_some_and(|status| {
            !matches!(status.as_str(), Some("ok" | "success" | "cancelled" | "canceled"))
        })
        || ((answer.get("id").is_some() || answer.get("order_id").is_some())
            && order_number(&answer).as_deref() != Some(expected_id))
    {
        return Err(Failure::OutcomeUnknown);
    }
    Ok(())
}

/// A successful POST can already have moved funds even if its receipt is unreadable.
pub fn order_reference(reply: &Reply, order: &LimitOrder) -> Option<String> {
    let answer: Value = parse(reply).ok()?;
    (successful(&answer) && consistent_time(&answer) && text(&answer, &["market"])? == order.market
        && side(&answer)? == order.side
        // an order that traded at once is answered with its trades, not with its terms
        && (answer.get("price").is_none() || number(&answer, &["price"]) == Some(order.price))
        && ["original_qty", "qty"].iter().all(|k| answer.get(*k).is_none() || number(&answer, &[*k]) == Some(order.qty)))
        .then(|| order_number(&answer)).flatten()
}

pub fn placed(reply: &Reply, order: &LimitOrder) -> Result<Placed, Failure> {
    let answer: Value = parse(reply).map_err(|_| Failure::OutcomeUnknown)?;
    let id = order_number(&answer).ok_or(Failure::OutcomeUnknown)?;
    let agrees = |value: &Value| {
        value.get("market").is_none_or(|m| m.as_str() == Some(&order.market))
            && (value.get("side").is_none() || side(value) == Some(order.side))
    };
    if !successful(&answer) || !consistent_time(&answer)
        || text(&answer, &["market"]) != Some(order.market.as_str()) || side(&answer) != Some(order.side)
        || ["qty", "original_qty"].iter().any(|k|
        answer.get(*k).is_some() && number(&answer, &[*k]) != Some(order.qty))
        || (answer.get("price").is_some() && number(&answer, &["price"]) != Some(order.price))
    {
        return Err(Failure::OutcomeUnknown);
    }
    let trades = answer.get("trades").and_then(Value::as_array)
        .filter(|rows| rows.len() <= MAX_LIST).ok_or(Failure::OutcomeUnknown)?;
    let mut ids = BTreeSet::new();
    let filled = trades.iter().try_fold(Amount::ZERO, |sum, trade| {
        // Trades may have no numbers. The sum below has to be the whole order
        // to the last digit, so a trade left out or told twice is refused.
        if trades.iter().any(|t| t.get("id").is_some() || t.get("trade_id").is_some())
            && !ids.insert(trade_number(trade)?)
        {
            return None;
        }
        (successful(trade) && consistent_time(trade)).then_some(())?;
        let price = number(trade, &["price"])?;
        let within = match order.side { Side::Buy => price <= order.price, Side::Sell => price >= order.price };
        (agrees(trade) && price.is_positive() && within).then_some(())?;
        sum.checked_add(number(trade, &["qty"]).filter(|q| q.is_positive())?)
    }).ok_or(Failure::OutcomeUnknown)?;
    let resting = number(&answer, &["resting_qty"]).ok_or(Failure::OutcomeUnknown)?;
    if filled.checked_add(resting) != Some(order.qty) {
        return Err(Failure::OutcomeUnknown);
    }
    Ok(Placed { id: Some(id), filled, resting: Some(resting) })
}

/// The owner's open orders. One unreadable entry fails the whole list: an
/// order must not silently go missing from it.
pub fn open_orders(reply: &Reply) -> Result<Vec<OpenOrder>, Failure> {
    let answer: Value = parse(reply)?;
    read_orders(&answer)
}

fn read_orders(answer: &Value) -> Result<Vec<OpenOrder>, Failure> {
    if !successful(answer) {
        return Err(Failure::InvalidResponse);
    }
    let list = answer
        .get("orders")
        .and_then(Value::as_array)
        .filter(|list| list.len() <= MAX_LIST)
        .ok_or(Failure::InvalidResponse)?;
    list.iter()
        .map(|entry| {
            let market = text(entry, &["market"]).filter(|market| simple_id(market))?;
            (successful(entry) && consistent_time(entry)).then_some(())?;
            let qty_remaining = number(entry, &["qty_remaining"]).filter(|left| left.is_positive())?;
            // Some servers expose only qty. Never prefer a contradictory
            // alias over original_qty when trying to find the sent intent.
            let qty = match (entry.get("original_qty"), entry.get("qty")) {
                (None, None) => None,
                _ => {
                    let original = number(entry, &["original_qty", "qty"])?;
                    (original >= qty_remaining && ["original_qty", "qty"].iter().all(|key| {
                        entry.get(*key).is_none() || number(entry, &[*key]) == Some(original)
                    })).then_some(())?;
                    Some(original)
                }
            };
            Some(OpenOrder {
                id: order_number(entry)?,
                market: market.to_owned(),
                side: side(entry)?,
                price: number(entry, &["price"]).filter(|price| price.is_positive())?,
                qty_remaining,
                qty,
                time: seconds(entry),
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(Failure::InvalidResponse)
}

/// The owner's latest trades, newest first.
pub fn own_trades(reply: &Reply) -> Result<Vec<OwnTrade>, Failure> {
    let answer: Value = parse(reply)?;
    if !successful(&answer) {
        return Err(Failure::InvalidResponse);
    }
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

// Coverage is an explicit statement by the exchange, never inferred from a short list.
pub fn recovery_orders(reply: &Reply, market: &str) -> Result<fly_paycore_exchange_pipe::OrderPage, Failure> {
    use fly_paycore_exchange_pipe::{CancelCandidate, OrderPage};
    let answer: Value = parse(reply)?;
    let rows = read_orders(&answer)?;
    let mut ids = BTreeSet::new();
    let mut orders = Vec::new();
    for row in rows.into_iter().filter(|row| row.market == market) {
        let id = row.id.parse::<u64>().ok().filter(|id| *id > 0 && ids.insert(*id))
            .ok_or(Failure::InvalidResponse)?;
        let original_qty = row.qty.filter(|qty| *qty >= row.qty_remaining).ok_or(Failure::InvalidResponse)?;
        orders.push(CancelCandidate { id, market: row.market, side: row.side, price: row.price,
            original_qty, qty_remaining: row.qty_remaining });
    }
    Ok(OrderPage { orders, complete: complete_page(&answer),
        checked_at: answer.get("checked_at").and_then(Value::as_u64).unwrap_or(0) })
}

pub fn recovery_trades(reply: &Reply, market: &str) -> Result<fly_paycore_exchange_pipe::TradePage, Failure> {
    use fly_paycore_exchange_pipe::{Fill, TradePage};
    let answer: Value = parse(reply)?;
    if !successful(&answer) {
        return Err(Failure::InvalidResponse);
    }
    let list = answer.get("trades").and_then(Value::as_array)
        .filter(|rows| rows.len() <= MAX_LIST).ok_or(Failure::InvalidResponse)?;
    let mut trades = Vec::new();
    let mut ids = BTreeSet::new();
    let mut numbered = true;
    for row in list {
        let name = text(row, &["market"]).filter(|s| simple_id(s)).ok_or(Failure::InvalidResponse)?;
        if name != market { continue; }
        if !successful(row) { return Err(Failure::InvalidResponse); }
        // Without a number it proves nothing, and the page is not whole.
        if row.get("id").is_none() && row.get("trade_id").is_none() {
            numbered = false;
            continue;
        }
        let fill = (|| Some(Fill { id: trade_number(row)?,
            market: name.into(), side: side(row)?, price: number(row, &["price"])?,
            qty: number(row, &["qty"])?, time: seconds(row)? }))().ok_or(Failure::InvalidResponse)?;
        if fill.id == 0 || !ids.insert(fill.id) || !fill.qty.is_positive() || !fill.price.is_positive() { return Err(Failure::InvalidResponse); }
        trades.push(fill);
    }
    let from = answer.get("from").and_then(Value::as_u64);
    let through = answer.get("through").and_then(Value::as_u64);
    let complete = numbered && complete_page(&answer)
        && from.zip(through).is_some_and(|(a, b)| a <= b && trades.iter().all(|fill| (a..=b).contains(&fill.time)));
    Ok(TradePage { trades, complete, from: from.unwrap_or(0), through: through.unwrap_or(0) })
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

/// How far the exchange's clock may run ahead of the computer's.
const OFFER_CLOCK_SLACK: u64 = 120;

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
        // `created` is the exchange's clock, `now` the computer's: an offer
        // stamped a little ahead of the computer is still this offer
        (offer.status.is_none() || offer.status.as_deref() == Some("open"))
            && created <= now.saturating_add(OFFER_CLOCK_SLACK)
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
struct WithdrawalList {
    withdrawals: Vec<ListedWithdrawal>,
}

#[derive(Deserialize)]
struct ListedWithdrawal {
    id: u64,
    asset: String,
    amount: Amount,
    #[serde(default)]
    address: Option<String>,
    status: String,
}

/// An address of a Grin wallet: bech32 of 32 bytes. The host checks its
/// checksum before the owner sees it.
pub fn grin_address(text: &str) -> bool {
    text.len() == 63 && text.starts_with("grin1")
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The GRIN withdrawals of the account, newest first, and the highest number
/// among all of them.
pub fn withdrawals(reply: &Reply) -> Result<(Vec<WithdrawalRow>, u64), Failure> {
    let WithdrawalList { withdrawals } = parse(reply)?;
    let mut seen = BTreeSet::new();
    if withdrawals.len() > MAX_LIST || withdrawals.iter().any(|row| row.id == 0 || !seen.insert(row.id)) {
        return Err(Failure::InvalidResponse);
    }
    let last = seen.last().copied().unwrap_or_default();
    let mut rows: Vec<_> = withdrawals.into_iter().filter(|row| row.asset == "GRIN").map(|row| {
        let address = row.address.unwrap_or_default().trim().to_ascii_lowercase();
        (row.id, row.amount, address, row.status)
    }).map(|(id, amount, address, status)| WithdrawalRow {
        id,
        amount,
        by_hand: address.starts_with("slatepack:"),
        address: Some(address).filter(|address| grin_address(address)).unwrap_or_default(),
        status: match status.as_str() {
            "requested" => WithdrawalStatus::Requested,
            "sending" => WithdrawalStatus::Sending,
            "sent" => WithdrawalStatus::Sent,
            "failed" => WithdrawalStatus::Failed,
            "needs_review" => WithdrawalStatus::NeedsReview,
            _ => WithdrawalStatus::Other,
        },
    }).collect();
    rows.sort_unstable_by_key(|row| std::cmp::Reverse(row.id));
    rows.truncate(SHOWN_WITHDRAWALS);
    Ok((rows, last))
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

// Keep the per-network fields separate from GRIN's funding preflight.
#[derive(Deserialize)]
struct DepositStatus {
    kill_switch: bool,
    #[serde(deserialize_with = "distinct_assets")]
    assets: BTreeMap<String, DepositService>,
}

#[derive(Deserialize)]
struct DepositService {
    deposits: String,
    #[serde(default, deserialize_with = "distinct_assets")]
    networks: BTreeMap<String, NetworkStatus>,
}

#[derive(Deserialize)]
struct NetworkStatus {
    deposits: String,
}

#[derive(Deserialize)]
struct DepositFees {
    #[serde(deserialize_with = "distinct_assets")]
    min_deposit: BTreeMap<String, Amount>,
    #[serde(default)]
    usdt_networks: Vec<DepositNetwork>,
}

#[derive(Deserialize)]
struct DepositNetwork {
    network: String,
    deposits: String,
    min_deposit: Amount,
}

pub fn deposit_minimum(
    status: &Reply,
    fees: &Reply,
    asset: &str,
    network: &str,
) -> Result<Amount, Failure> {
    let status: DepositStatus = parse(status)?;
    let key = if asset == "USDT" { "USDT-ETH" } else { asset };
    let service = status.assets.get(key).ok_or(Failure::Unavailable)?;
    if status.kill_switch || service.deposits != "ok" {
        return Err(Failure::Unavailable);
    }
    let fees: DepositFees = parse(fees)?;
    let minimum = if asset == "USDT" {
        if service.networks.get(network).is_none_or(|row| row.deposits != "ok") {
            return Err(Failure::Unavailable);
        }
        let mut candidates = fees.usdt_networks.iter().filter(|row| row.network == network);
        let row = candidates.next().ok_or(Failure::Unavailable)?;
        if candidates.next().is_some() {
            return Err(Failure::InvalidResponse);
        }
        if row.deposits != "ok" {
            return Err(Failure::Unavailable);
        }
        row.min_deposit
    } else {
        *fees.min_deposit.get(key).ok_or(Failure::InvalidResponse)?
    };
    if !minimum.is_positive() {
        return Err(Failure::InvalidResponse);
    }
    Ok(minimum)
}

// Refuse additional instructions such as a payment ID, tag or memo rather
// than silently giving the user an incomplete destination.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DepositAddress {
    asset: String,
    address: String,
    network: Option<String>,
    #[serde(rename = "network_label")]
    _network_label: Option<String>,
}

pub fn deposit_address(reply: &Reply, asset: &str, network: &str) -> Result<String, Failure> {
    let destination: DepositAddress = parse(reply)?;
    if destination.asset != asset
        || destination.network.as_deref().unwrap_or_default() != network
        || !fly_paycore_exchange_pipe::valid_deposit_address(asset, network, &destination.address)
    {
        return Err(Failure::InvalidResponse);
    }
    Ok(destination.address)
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

pub struct MarketTrades {
    pub status: PriceStatus,
    pub traded_at: Option<u64>,
    pub price: Option<Amount>,
    pub recent: Vec<PublicTrade>,
}

pub fn market_trades(reply: &Reply, now: u64) -> Result<MarketTrades, Failure> {
    let Trades { mut trades, complete_since } = parse(reply)?;
    // Day coverage depends on the server's original order. Validate every row
    // before filtering or sorting the subset displayed in the trade feed.
    let (status, traded_at, price) = price(&trades, complete_since, reply.date, now)?;
    if let Some(date) = reply.date {
        trades.retain(|trade| trade.time <= date);
    }
    trades.sort_by_key(|trade| std::cmp::Reverse((trade.time, trade.id)));
    let recent = trades
        .into_iter()
        .take(SHOWN_TRADES)
        .map(|trade| PublicTrade {
            time: trade.time,
            side: trade.side,
            price: trade.price,
            qty: trade.qty,
        })
        .collect();
    Ok(MarketTrades { status, traded_at, price, recent })
}

fn price(
    trades: &[Trade],
    complete_since: Option<u64>,
    date: Option<u64>,
    now: u64,
) -> Result<(PriceStatus, Option<u64>, Option<Amount>), Failure> {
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
    let Some(date) = date.filter(|date| date.abs_diff(now) <= CLOCK_SKEW) else {
        return Ok((PriceStatus::Unknown, None, None));
    };
    let cutoff = date.saturating_sub(SECONDS_IN_DAY);
    let newest = trades.iter().filter(|trade| trade.time <= date)
        .max_by_key(|trade| (trade.time, trade.id));
    if let Some(trade) = newest.filter(|trade| trade.time >= cutoff) {
        return Ok((PriceStatus::Recent, Some(trade.time), Some(trade.price)));
    }
    // A trade newer than the response clock leaves coverage uncertain.
    if trades.iter().any(|trade| trade.time > date) {
        return Ok((PriceStatus::Unknown, None, None));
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
