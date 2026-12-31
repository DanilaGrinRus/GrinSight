//! The exchange as its module tells it: `host.exchange.status` in, what the
//! window draws out. `live/marketplace` of the Slint window is the pattern.
//!
//! Three rules hold here. What cannot be read whole cannot be agreed to, so an
//! order or a transfer with an unreadable number has no review. An answer that
//! was lost is `unknown`, never placed and never refused. And nothing of an
//! account is given out unless the module says that somebody is signed in.

use crate::calls::{flag, text, Answer};
use fly_safe_display::{amount, parse_amount, AmountError};
use fly_ui_rules::market::{self, market_name, safe_asset, safe_decimal};
use serde_json::{json, Map, Value};

const MOST: usize = 200;

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let said = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    match name {
        "view" => view(args),
        "total" => Ok(json!(market::order_total(said("price"), said("qty"), said("asset")))),
        "part" => {
            let percent = said("percent").parse::<i32>().map_err(|_| "bad_call")?;
            Ok(json!(market::order_part(said("funds"), percent, said("price"), flag(args, "buy"))))
        }
        "rate" => rate(args),
        "sweep" => sweep(args),
        "number" => number(text(args, "text")?),
        "grin" => grin(text(args, "text")?),
        "share" => share(said("available"), said("percent")),
        "code" => Ok(json!(code(text(args, "text")?))),
        _ => Err("unknown_call"),
    }
}

/// The price of the last trade of a market, when it is from the last quarter of
/// an hour; an older one is not used to count a price.
fn rate(args: &Value) -> Answer {
    let detail = args.get("status").and_then(|status| status.get("market")).ok_or("no_rate")?;
    let now = seconds(args, "now").ok_or("bad_call")?;
    let at = seconds(detail, "traded_at").filter(|at| *at > 0 && *at <= now && now.saturating_sub(*at) <= 900).ok_or("no_rate")?;
    if field(detail, "market") != text(args, "market")? || field(detail, "status") != "recent" { return Err("no_rate"); }
    let price = safe_decimal(field(detail, "price")).filter(|n| n.bytes().any(|b| matches!(b, b'1'..=b'9'))).ok_or("no_rate")?;
    Ok(json!({ "rate": price, "at": at }))
}

/// What so much GRIN, or so much money, comes to: by the whole order book that
/// was read, or at one price of the person's own. `state` is `all`, `thin` when
/// the book has less, `stale` without a fresh book, or null without a number.
fn sweep(args: &Value) -> Answer {
    let said = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    let asset = safe_asset(said("asset")).ok_or("bad_call")?;
    let (buy, money, typed) = (flag(args, "buy"), flag(args, "money"), said("typed"));
    let found = if let Some(price) = args.get("price").and_then(Value::as_str) {
        market::at_price(asset, buy, typed, money, price)
    } else {
        let now = seconds(args, "now").ok_or("bad_call")?;
        let Some(detail) = args.get("detail").filter(|detail| field(detail, "market") == said("market") && market::fresh_book(detail, now)) else {
            return Ok(json!({ "state": "stale" }));
        };
        if money { market::sweep_money(detail, asset, buy, typed) } else { market::sweep(detail, asset, buy, typed) }
    };
    let Some(it) = found else { return Ok(json!({ "state": null })) };
    Ok(json!({ "state": if it.enough { "all" } else { "thin" }, "held": it.held, "total": it.total, "average": it.average, "last": it.last, "shift": it.shift,
        "qty": it.order_qty, "price": it.order_price, "needs": it.order_needs, "steep": it.steep }))
}

/// A `grin1` address as the module gives it; anything else is not shown.
fn grin_address(text: &str) -> Option<&str> {
    (text.len() == 63 && text.starts_with("grin1") && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())).then_some(text)
}

/// Withdrawals over Tor (ADR-090): what is being agreed to, and how the
/// ordered ones stand. One without a readable sum or address is not shown.
fn by_tor(value: &Value) -> Value {
    if !value.is_object() { return Value::Null; }
    let sum = |row: &Value, key: &str| safe_decimal(field(row, key)).map(str::to_owned);
    let draft = value.get("draft").and_then(|draft| {
        let id = Some(field(draft, "draft_id")).filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let (fee, receive) = (sum(draft, "fee"), sum(draft, "receive"));
        Some(json!({ "id": id, "amount": sum(draft, "amount")?, "address": grin_address(field(draft, "address"))?, "own": flag(draft, "own"),
            "ready": flag(draft, "ready") && fee.is_some() && receive.is_some(), "fee": fee, "receive": receive }))
    });
    let list: Vec<Value> = value.get("list").and_then(Value::as_array).into_iter().flatten().take(12).filter_map(|one| {
        let key = Some(field(one, "key")).filter(|key| (1..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric()))?;
        Some(json!({ "key": key, "receive": sum(one, "receive")?, "address": grin_address(field(one, "address"))?, "own": flag(one, "own"),
            "stand": known(field(one, "stand"), &["requested", "sending", "needs_review", "sent", "failed", "absent"], "unknown"),
            "answered": flag(one, "answered"), "awaited": flag(one, "awaited"), "other": flag(one, "other"), "over": flag(one, "over"), "closable": flag(one, "closable") }))
    }).collect();
    json!({ "draft": draft, "list": list, "said": known(field(value, "said"), &["code", "refused", "session", "not_sent", "no_terms"], "") })
}

/// A price or a quantity as typed: a comma is a point, spaces are nothing.
fn number(typed: &str) -> Answer {
    let plain: String = typed.chars().filter(|c| !c.is_whitespace() && *c != '\u{202f}').map(|c| if c == ',' { '.' } else { c }).collect();
    let number = safe_decimal(&plain).filter(|n| n.split_once('.').is_none_or(|(_, places)| places.len() <= 12)).ok_or("characters")?;
    if !number.bytes().any(|b| matches!(b, b'1'..=b'9')) { return Err("zero"); }
    Ok(json!(number))
}

/// A sum of GRIN for the exchange: digits and a point, nothing between them.
fn grin(typed: &str) -> Answer {
    let nano = parse_amount(typed).map_err(|error| match error { AmountError::Zero => "zero", AmountError::Empty => "empty", _ => "characters" })?;
    Ok(json!(amount(nano).replace('\u{202f}', "")))
}

/// A part of the GRIN there is, cut to a nanogrin.
fn share(available: &str, percent: &str) -> Answer {
    let percent = percent.parse::<u128>().ok().filter(|p| (1..=100).contains(p)).ok_or("bad_call")?;
    let available = parse_amount(&available.replace('\u{202f}', "")).map_err(|_| "zero")?;
    let part = u128::from(available).checked_mul(percent).and_then(|n| n.checked_div(100)).and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0).ok_or("zero")?;
    Ok(json!(amount(part).replace('\u{202f}', "")))
}

/// Six digits, as the exchange asks for them.
fn code(typed: &str) -> bool { typed.len() == 6 && typed.bytes().all(|b| b.is_ascii_digit()) }

fn field<'a>(value: &'a Value, key: &str) -> &'a str { value.get(key).and_then(Value::as_str).unwrap_or_default() }
fn seconds(value: &Value, key: &str) -> Option<u64> { value.get(key).and_then(Value::as_u64) }

/// One of the words this window knows, or `other`.
fn known<'a>(word: &'a str, words: &[&str], other: &'a str) -> &'a str { if words.contains(&word) { word } else { other } }

fn pair(name: &str) -> Option<(&str, &str)> {
    let (base, quote) = name.split_once('-')?;
    Some((safe_asset(base)?, safe_asset(quote)?))
}

fn buying(value: &Value) -> Option<bool> {
    match field(value, "side") { "buy" => Some(true), "sell" => Some(false), _ => None }
}

/// `status`, `now` in seconds, `market` the one the owner looks at.
fn view(args: &Value) -> Answer {
    let status = args.get("status").ok_or("bad_call")?;
    let now = seconds(args, "now").ok_or("bad_call")?;
    let available = flag(status, "available");
    let enabled = available && flag(status, "enabled");
    let ready = enabled && field(status, "phase") == "ready";
    let signed_in = ready && flag(status, "signed_in");
    let nothing = Value::Null;
    let of = |key: &str, shown: bool| status.get(key).filter(|_| shown).unwrap_or(&nothing);
    let actions = of("actions", ready);
    let can = |name: &str| flag(actions, name);
    let mine = |name: &str| signed_in && flag(actions, name);
    let snapshot = of("snapshot", enabled);

    let markets: Vec<Value> = snapshot.get("markets").and_then(Value::as_array).into_iter().flatten().take(30).filter_map(|row| {
        let name = market_name(field(row, "name"))?;
        let (_, asset) = pair(name)?;
        if field(row, "base") != "GRIN" || field(row, "quote") != asset { return None; }
        let price = |key: &str| market::price_text(field(row, key), asset);
        Some(json!({ "name": name, "asset": asset, "last": price("last_price"), "bid": price("best_bid"), "ask": price("best_ask") }))
    }).collect();
    let listed = |name: &str| markets.iter().any(|row| row.get("name").and_then(Value::as_str) == Some(name));
    let wanted = args.get("market").and_then(Value::as_str).unwrap_or_default();
    let chosen = if listed(wanted) { wanted } else { markets.first().and_then(|row| row.get("name")).and_then(Value::as_str).unwrap_or_default() };
    let asset = pair(chosen).map_or("", |(_, asset)| asset);
    let detail = of("market", enabled);
    let detail = if !chosen.is_empty() && field(detail, "market") == chosen { detail } else { &nothing };
    let book = Some(detail).filter(|detail| market::fresh_book(detail, now)).and_then(|detail| market::book(detail, asset));
    let tape = if asset.is_empty() { market::Tape::default() } else { market::tape(detail, asset) };
    let levels = |side: &[market::Level]| side.iter().map(|level| json!({ "price": level.price, "qty": level.qty, "order_price": level.order_price, "order_qty": level.order_qty, "sum": level.sum, "share": level.share })).collect::<Vec<_>>();

    let funds = of("free", signed_in);
    let free = |asset: &str| funds.get(asset).and_then(Value::as_str).and_then(safe_decimal);
    let operation = operation(of("operation", signed_in), now);
    let reviews = |kind: &str| operation.get("review").is_some_and(|review| review.is_object()) && field(&operation, "kind") == kind;
    let order = order(of("order", signed_in));
    let retry = seconds(status, "retry_after_secs").filter(|wait| enabled && *wait > 0);
    let placed = of("placed", signed_in);
    let fee = of("withdraw_fee_change", enabled);
    let logout = of("logout", enabled).as_str().unwrap_or_default();

    // what the exchange is and does, apart from the account on it
    let mut seen = json!({
        "available": available, "enabled": enabled, "signed_in": signed_in, "busy": enabled && flag(status, "busy"),
        "phase": if enabled { known(field(status, "phase"), &["ready", "starting", "unavailable"], "off") } else { "off" },
        "reason": known(field(status, "reason"), &["exchange_storage", "exchange_transport", "exchange_direct_consent", "exchange_needs_tor"], ""),
        "route": if enabled { known(field(status, "route"), &["tor", "direct"], "offline") } else { "offline" },
        "remembered": enabled && flag(status, "remembered"), "logout": known(logout, &["pending", "confirmed", "unconfirmed", "forgotten"], ""),
        "retry": retry, "problem": problem(status, retry.is_some()).filter(|_| enabled),
        // whether orders cost nothing, as the exchange says; it names no size otherwise
        "free_trading": snapshot.get("zero_fee_trading").and_then(Value::as_bool),
    });
    let market = json!({
        "markets": markets, "market": chosen, "asset": asset, "snapshot_at": seconds(snapshot, "checked_at"), "book_at": seconds(detail, "checked_at"),
        "traded_at": seconds(detail, "traded_at").filter(|at| *at > 0 && *at <= now && now.saturating_sub(*at) <= 86_400),
        "book": book.map(|book| json!({ "asks": levels(&book.asks), "bids": levels(&book.bids), "buy_share": book.buy_share })),
        "tape": tape.rows.iter().map(|row| json!({ "time": row.time, "buy": row.buy, "price": row.price, "qty": row.qty })).collect::<Vec<_>>(),
        "assets": assets(snapshot),
    });
    let can = json!({
        "snapshot": can("snapshot"), "market": can("market"), "login": can("login") && !signed_in, "trade": mine("trade"), "orders": mine("orders"),
        "order": mine("order"), "confirm_order": mine("confirm_order") && order.is_some(),
        "deposit": mine("deposit"), "confirm_deposit": mine("confirm_deposit") && reviews("deposit"), "cancel_deposit": mine("cancel_deposit") && reviews("deposit"),
        "withdraw": mine("withdraw"), "confirm_withdraw": mine("confirm_withdraw") && reviews("withdrawal"), "cancel_withdraw": mine("cancel_withdraw") && reviews("withdrawal"),
        "address": mine("deposit_address"),
    });
    let account = json!({
        "balances": balances(of("balances", signed_in)), "free_grin": free("GRIN"), "free_quote": free(asset),
        "order": order, "placed": placement(placed), "close": close(of("order_close", signed_in)),
        "orders": rows(of("orders", signed_in).get("list"), open_order), "trades": rows(status.get("own_trades").filter(|_| signed_in), own_trade),
        "by_tor": by_tor(of("by_tor", signed_in)), "operation": operation, "minimum_deposit": safe_decimal(field(status, "minimum_deposit")),
        "funding": known(field(of("funding", signed_in), "reason"), &["operation", "other_account", "offline", "test_network", "no_snapshot", "closed", "deposit_closed", "withdrawal_closed"], ""),
        "fee_change": safe_decimal(field(fee, "expected")).zip(safe_decimal(field(fee, "offered")))
            .map(|(expected, offered)| json!({ "expected": expected, "offered": offered, "cancelled": flag(fee, "cancelled") })),
        "can": can,
        "address": address(of("deposit_result", signed_in && !matches!(logout, "pending" | "unconfirmed"))),
    });
    let fields = seen.as_object_mut().ok_or("internal")?;
    for part in [market, account] {
        if let Value::Object(part) = part { fields.extend(part); }
    }
    Ok(seen)
}

/// The exchange's reason, as one of the codes the window has words for.
fn problem(status: &Value, limited: bool) -> Option<&'static str> {
    Some(match status.get("problem")?.as_str().filter(|code| !code.is_empty())? {
        "rate_limited" => return limited.then_some("rate_limited"),
        "session_expired" => "session_expired",
        "unavailable" => "unavailable",
        "unsupported" => "unsupported",
        "outcome_unknown" => "outcome_unknown",
        "rejected" => "rejected",
        _ => "refused",
    })
}

fn rows(list: Option<&Value>, read: fn(&Value) -> Option<Value>) -> Value {
    list.and_then(Value::as_array).map_or(Value::Null, |list| Value::Array(list.iter().take(MOST).filter_map(read).collect()))
}

fn open_order(order: &Value) -> Option<Value> {
    let id = field(order, "id");
    let (base, quote) = pair(field(order, "market"))?;
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) { return None; }
    Some(json!({ "id": id, "market": format!("{base} / {quote}"), "asset": quote, "buy": buying(order)?,
        "price": market::price_text(field(order, "price"), quote)?, "left": safe_decimal(field(order, "qty_remaining"))? }))
}

fn own_trade(trade: &Value) -> Option<Value> {
    let (base, quote) = pair(field(trade, "market"))?;
    Some(json!({ "time": seconds(trade, "time")?, "market": format!("{base} / {quote}"), "asset": quote, "buy": buying(trade)?,
        "price": market::price_text(field(trade, "price"), quote)?, "qty": safe_decimal(field(trade, "qty"))? }))
}

/// The order the owner reads before it is sent: whole, or not at all.
fn order(order: &Value) -> Option<Value> {
    let (_, quote) = pair(market_name(field(order, "market"))?)?;
    let needs = order.get("needs")?;
    let id = field(order, "draft_id");
    if id.is_empty() { return None; }
    Some(json!({ "id": id, "market": field(order, "market").replace('-', " / "), "asset": quote, "buy": buying(order)?, "price": safe_decimal(field(order, "price"))?,
        "qty": safe_decimal(field(order, "qty"))?, "total": safe_decimal(field(order, "total"))?,
        "needs": format!("{} {}", safe_decimal(field(needs, "amount"))?, safe_asset(field(needs, "asset"))?) }))
}

/// How the last order ended. A state this window does not know is `unknown`:
/// neither placed nor refused may be read into it.
fn placement(placed: &Value) -> Option<Value> {
    let state = known(placed.get("state")?.as_str()?, &["placed", "absent", "closed_unproved", "rejected", "failed", "other_account"], "unknown");
    let part = |key: &str| safe_decimal(field(placed, key)).filter(|n| state == "placed" && n.bytes().any(|b| matches!(b, b'1'..=b'9')));
    Some(json!({ "state": state, "filled": part("filled"), "resting": part("resting") }))
}

/// An order whose answer was lost: what is missing before the owner may close
/// it here. What cannot be shown cannot be agreed to.
fn close(value: &Value) -> Option<Value> {
    let (_, quote) = pair(field(value, "market"))?;
    let (buy, qty, price) = (buying(value)?, safe_decimal(field(value, "qty"))?, safe_decimal(field(value, "price"))?);
    let wait = seconds(value, "wait").unwrap_or(0);
    let step = match field(value, "check") {
        "listed" => "listed",
        "clear" if flag(value, "complete") => "clear",
        "clear" => "cut",
        _ if wait > 0 => "wait",
        _ => "check",
    };
    Some(json!({ "step": step, "buy": buy, "qty": qty, "price": price, "asset": quote, "wait": (step == "wait").then_some(wait) }))
}

/// A deposit or a withdrawal: its state, and the numbers to agree to while it
/// is under review.
fn operation(value: &Value, now: u64) -> Value {
    let (kind, stage) = (field(value, "kind"), field(value, "stage"));
    if !matches!(kind, "deposit" | "withdrawal") || stage.is_empty() { return Value::Null; }
    let state = match stage {
        "submitted" => match field(value, "receipt") { "failed" => "receipt_failed", "needs_review" => "receipt_review", _ => "submitted" },
        "cancelled" if kind == "withdrawal" && flag(value, "closed") => "closed",
        stage => known(stage, &["review", "starting", "awaiting_chain", "unknown", "confirmed", "cancelled", "offered"], "unknown"),
    };
    let under_way = matches!(stage, "unknown" | "starting" | "offered" | "awaiting_chain" | "submitted") || state == "unknown";
    let left = seconds(value, "close_after").filter(|_| kind == "withdrawal");
    let unsigned = seconds(value, "unsigned_expires").filter(|_| kind == "withdrawal" && matches!(stage, "unknown" | "offered" | "starting")).map(|end| end.saturating_sub(now));
    json!({ "kind": kind, "state": state, "under_way": under_way, "amount": safe_decimal(field(value, "amount")), "review": review(value, now),
        "close_wait": left, "close_held": left == Some(0) && flag(value, "close_held"), "unsigned_left": unsigned })
}

fn review(value: &Value, now: u64) -> Option<Value> {
    if field(value, "stage") != "review" { return None; }
    let id = field(value, "draft_id");
    if id.is_empty() { return None; }
    let number = |key: &str| safe_decimal(field(value, key));
    let mut shown = Map::new();
    for (key, number) in [("amount", number("amount")?), ("fee", number("fee")?)] { shown.insert(key.into(), json!(number)); }
    shown.insert("id".into(), json!(id));
    if field(value, "kind") == "deposit" {
        shown.insert("debit".into(), json!(number("debit")?));
    } else {
        let expires = seconds(value, "expires_at").filter(|end| *end > now)?;
        shown.insert("receive".into(), json!(number("receive")?));
        shown.insert("left".into(), json!(expires.saturating_sub(now)));
    }
    Some(Value::Object(shown))
}

fn assets(snapshot: &Value) -> Vec<Value> {
    let gate = |word: &str| match word { "open" | "ok" => "open", "closed" | "disabled" => "closed", _ => "unknown" }.to_owned();
    snapshot.get("assets").and_then(Value::as_object).into_iter().flatten().take(30).filter_map(|(asset, data)| Some(json!({
        "asset": safe_asset(asset)?, "deposit": gate(field(data, "deposit")), "withdrawal": gate(field(data, "withdrawal")),
        "reserves": match field(data, "reserves") { "covered" => "covered", "shortfall" | "not_covered" => "short", _ => "unknown" },
    }))).collect()
}

/// Everything the exchange says it holds for the owner, the empty ones too.
fn balances(value: &Value) -> Option<Vec<Value>> {
    Some(value.as_object()?.iter().take(30).filter_map(|(asset, sum)| Some(json!({ "asset": safe_asset(asset)?, "value": safe_decimal(sum.as_str()?)? }))).collect())
}

/// An address for another coin, bound to the question it answers.
fn address(result: &Value) -> Option<Value> {
    let query = seconds(result, "query")?;
    if flag(result, "waiting") { return Some(json!({ "query": query, "waiting": true })); }
    let address = field(result, "address");
    let minimum = safe_decimal(field(result, "minimum")).filter(|n| n.bytes().any(|b| matches!(b, b'1'..=b'9')));
    let good = minimum.is_some() && (26..=108).contains(&address.len()) && address.bytes().all(|b| b.is_ascii_alphanumeric());
    Some(if good { json!({ "query": query, "asset": field(result, "asset"), "network": field(result, "network"), "address": address, "minimum": minimum }) } else { json!({ "query": query }) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    const NOW: u64 = 1_800_000_000;

    fn status() -> Value {
        json!({ "available": true, "enabled": true, "phase": "ready", "reason": "", "route": "tor", "signed_in": true, "busy": false,
            "snapshot": { "checked_at": NOW, "markets": [{ "name": "GRIN-BTC", "base": "GRIN", "quote": "BTC", "last_price": "0.0000003", "best_bid": "0.0000002", "best_ask": "0.0000004" }],
                "assets": { "GRIN": { "deposit": "open", "withdrawal": "tomorrow", "reserves": "covered" } } },
            "market": { "market": "GRIN-BTC", "checked_at": NOW, "asks": [{ "price": "0.0000004", "qty": "1" }], "bids": [], "trades": [] },
            "balances": { "GRIN": "10" }, "free": { "GRIN": "4", "BTC": "0.001" },
            "actions": { "order": true, "confirm_order": true, "trade": true, "orders": true, "deposit": true, "confirm_deposit": true, "cancel_deposit": true, "withdraw": true, "confirm_withdraw": true } })
    }

    fn see(status: Value) -> Value { ask("exchange.view", json!({ "status": status, "now": NOW, "market": "GRIN-BTC" })).unwrap_or(Value::Null) }

    #[test]
    fn nothing_of_the_account_is_shown_to_nobody() {
        let mut out = status();
        out["signed_in"] = json!(false);
        out["order"] = json!({ "draft_id": "d" });
        out["orders"] = json!({ "list": [] });
        let seen = see(out);
        for key in ["order", "placed", "orders", "trades", "operation", "balances", "free_grin", "address"] { assert_eq!(seen[key], Value::Null, "{key}"); }
        for key in ["order", "confirm_order", "deposit", "confirm_deposit", "withdraw", "confirm_withdraw", "trade"] { assert_eq!(seen["can"][key], false, "{key}"); }
        assert_eq!((seen["market"].as_str(), seen["book"].is_object()), (Some("GRIN-BTC"), true), "the market is public");
        let mut off = status();
        off["enabled"] = json!(false);
        let off = see(off);
        assert_eq!((off["phase"].as_str(), off["signed_in"].as_bool(), off["markets"].as_array().map(Vec::len)), (Some("off"), Some(false), Some(0)));
    }

    #[test]
    fn a_withdrawal_over_tor_is_agreed_to_only_with_its_terms_and_a_whole_address() {
        let address = format!("grin1{}", "q".repeat(58));
        let draft = json!({ "draft_id": "ab".repeat(16), "amount": "5000", "address": address, "own": true, "ready": true, "fee": "15.02", "receive": "4984.98" });
        let with = |draft: &Value| { let mut s = status(); s["by_tor"] = json!({ "draft": draft, "list": [
            { "key": "k1", "receive": "7", "address": address, "stand": "a_state_of_tomorrow", "closable": true }, { "key": "k2", "receive": "7", "address": "grin1short", "stand": "sent" }], "said": "code" }); see(s)["by_tor"].clone() };
        let seen = with(&draft);
        assert_eq!((seen["draft"]["ready"].as_bool(), seen["draft"]["receive"].as_str(), seen["said"].as_str()), (Some(true), Some("4984.98"), Some("code")));
        assert_eq!((seen["list"].as_array().map(Vec::len), seen["list"][0]["stand"].as_str()), (Some(1), Some("unknown")), "no answer is neither sent nor failed");
        for (key, bad) in [("fee", Value::Null), ("receive", json!("1e3"))] {
            let mut odd = draft.clone();
            odd[key] = bad;
            assert_eq!(with(&odd)["draft"]["ready"], false, "{key}");
        }
        for (key, bad) in [("address", json!("grin1short")), ("amount", json!("x")), ("draft_id", json!("d"))] {
            let mut odd = draft.clone();
            odd[key] = bad;
            assert_eq!(with(&odd)["draft"], Value::Null, "{key}");
        }
        let mut out = status();
        out["signed_in"] = json!(false);
        out["by_tor"] = json!({ "draft": draft, "list": [] });
        assert_eq!(see(out)["by_tor"], Value::Null);
    }

    #[test]
    fn the_calculator_counts_by_a_fresh_book_or_at_the_owners_price() {
        let count = |more: Value| {
            let mut args = json!({ "detail": status()["market"], "market": "GRIN-BTC", "asset": "BTC", "buy": true, "typed": "0.5", "now": NOW });
            if let (Some(args), Some(more)) = (args.as_object_mut(), more.as_object()) { args.extend(more.clone()); }
            ask("exchange.sweep", args).unwrap_or(Value::Null)
        };
        assert_eq!(count(json!({}))["state"], "all");
        assert_eq!((count(json!({ "typed": "5" }))["state"].as_str(), count(json!({ "typed": "5" }))["held"].as_str()), (Some("thin"), Some("1.000")));
        assert_eq!(count(json!({ "now": NOW + 86_400 }))["state"], "stale");
        assert_eq!(count(json!({ "market": "GRIN-USDT" }))["state"], "stale", "the book of another pair");
        assert_eq!(count(json!({ "typed": "x" }))["state"], Value::Null);
        assert_eq!(count(json!({ "price": "0.000001", "typed": "5" }))["total"], "0.00000500");
    }

    #[test]
    fn an_order_is_agreed_to_only_when_every_number_is_there() {
        let draft = json!({ "draft_id": "d", "market": "GRIN-BTC", "side": "buy", "price": "0.0000003", "qty": "10", "total": "0.000003", "needs": { "asset": "BTC", "amount": "0.000003" } });
        let with = |draft: Value| { let mut s = status(); s["order"] = draft; see(s) };
        let seen = with(draft.clone());
        assert_eq!((seen["order"]["needs"].as_str(), seen["can"]["confirm_order"].as_bool()), (Some("0.000003 BTC"), Some(true)));
        for (key, value) in [("draft_id", json!("")), ("side", json!("sideways")), ("price", json!("1e3")), ("qty", Value::Null), ("total", json!(3)), ("needs", json!({})), ("market", json!("BTC-GRIN"))] {
            let mut odd = draft.clone();
            odd[key] = value;
            let seen = with(odd);
            assert_eq!((&seen["order"], seen["can"]["confirm_order"].as_bool()), (&Value::Null, Some(false)), "{key}");
        }
    }

    #[test]
    fn an_order_without_a_clear_answer_is_neither_placed_nor_refused() {
        let with = |placed: Value| { let mut s = status(); s["placed"] = placed; see(s)["placed"].clone() };
        for word in ["unknown", "a_state_of_tomorrow", ""] { assert_eq!(with(json!({ "state": word, "filled": "5" })), json!({ "state": "unknown", "filled": null, "resting": null }), "{word}"); }
        assert_eq!(with(json!({ "state": "placed", "filled": "0", "resting": "5" })), json!({ "state": "placed", "filled": null, "resting": "5" }));
        assert_eq!(with(json!({ "state": "placed", "filled": null, "resting": "0" }))["state"], "placed");
    }

    #[test]
    fn a_transfer_is_agreed_to_with_its_fee_and_an_unknown_one_stays_unknown() {
        let with = |operation: Value| { let mut s = status(); s["operation"] = operation; see(s) };
        let deposit = json!({ "kind": "deposit", "stage": "review", "draft_id": "d", "amount": "5", "fee": "0.02", "debit": "5.02" });
        let seen = with(deposit.clone());
        assert_eq!((seen["operation"]["review"]["debit"].as_str(), seen["can"]["confirm_deposit"].as_bool(), seen["can"]["confirm_withdraw"].as_bool()), (Some("5.02"), Some(true), Some(false)));
        for key in ["fee", "amount", "debit", "draft_id"] {
            let mut odd = deposit.clone();
            odd[key] = Value::Null;
            assert_eq!(with(odd)["can"]["confirm_deposit"], false, "{key}");
        }
        let withdrawal = json!({ "kind": "withdrawal", "stage": "review", "draft_id": "d", "amount": "5", "fee": "0.1", "receive": "4.9", "expires_at": NOW + 60 });
        assert_eq!(with(withdrawal.clone())["operation"]["review"]["left"], 60);
        let mut late = withdrawal;
        late["expires_at"] = json!(NOW);
        assert_eq!(with(late)["can"]["confirm_withdraw"], false, "an offer that ran out");
        for (stage, state) in [("unknown", "unknown"), ("a_stage_of_tomorrow", "unknown"), ("submitted", "submitted"), ("confirmed", "confirmed")] {
            assert_eq!(with(json!({ "kind": "withdrawal", "stage": stage, "amount": "5" }))["operation"]["state"], state);
        }
        assert_eq!(with(json!({ "kind": "withdrawal", "stage": "submitted", "receipt": "failed" }))["operation"]["state"], "receipt_failed");
    }

    #[test]
    fn a_lost_order_is_closed_only_after_a_look() {
        let step = |close: Value| {
            let mut s = status();
            s["order_close"] = close;
            see(s)["close"]["step"].as_str().map(str::to_owned)
        };
        let close = |check: Value, complete: bool, wait: u64| json!({ "market": "GRIN-BTC", "side": "sell", "price": "1", "qty": "2", "check": check, "complete": complete, "wait": wait });
        assert_eq!(step(close(Value::Null, false, 30)).as_deref(), Some("wait"));
        assert_eq!(step(close(Value::Null, false, 0)).as_deref(), Some("check"));
        assert_eq!(step(close(json!("clear"), true, 0)).as_deref(), Some("clear"));
        assert_eq!(step(close(json!("clear"), false, 0)).as_deref(), Some("cut"));
        assert_eq!(step(close(json!("listed"), false, 0)).as_deref(), Some("listed"));
        assert_eq!(step(json!({ "market": "GRIN-BTC", "check": "clear" })), None, "terms that cannot be shown");
    }

    #[test]
    fn typed_numbers_reach_the_exchange_plain_or_not_at_all() {
        assert_eq!(ask("exchange.number", json!({ "text": " 1 000,50 " })), Ok(json!("1000.50")));
        for odd in ["", "1.", "-1", "1e3", "0.1234567890123", "1.2.3"] { assert_eq!(ask("exchange.number", json!({ "text": odd })), Err("characters"), "{odd}"); }
        assert_eq!(ask("exchange.number", json!({ "text": "0.000" })), Err("zero"));
        assert_eq!(ask("exchange.grin", json!({ "text": "1234567,5" })), Ok(json!("1234567.50")));
        assert_eq!(ask("exchange.share", json!({ "available": "1\u{202f}000.00", "percent": "25" })), Ok(json!("250.00")));
        assert_eq!(ask("exchange.share", json!({ "available": "10", "percent": "101" })), Err("bad_call"));
        assert_eq!((ask("exchange.code", json!({ "text": "123456" })), ask("exchange.code", json!({ "text": "12345a" }))), (Ok(json!(true)), Ok(json!(false))));
    }

    #[test]
    fn an_address_belongs_to_its_question() {
        let with = |result: Value| { let mut s = status(); s["deposit_result"] = result; see(s)["address"].clone() };
        let good = json!({ "query": 3, "asset": "BTC", "network": "", "address": "b".repeat(42), "minimum": "0.001" });
        assert_eq!(with(good.clone())["address"].as_str().map(str::len), Some(42));
        for (key, value) in [("minimum", json!("0")), ("address", json!("short")), ("address", json!("b c".repeat(14)))] {
            let mut odd = good.clone();
            odd[key] = value;
            assert_eq!(with(odd), json!({ "query": 3 }), "{key}");
        }
        assert_eq!(with(json!({ "query": 3, "waiting": true })), json!({ "query": 3, "waiting": true }));
    }
}
