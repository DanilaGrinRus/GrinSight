//! The till, the deals of the board and the payouts of a pool, each with the
//! state its payment is in. `history`: the wallet's own answer to
//! `paycore.history`, the only thing a "paid" is read from.

use crate::calls::{flag, list, nano, text, Answer};
use fly_safe_display::{amount, foreign_line, parse_amount, AmountError, NANO};
use fly_ui_rules::{asks, mining};
use fly_ui_rules::payment::{FoundRow, FoundState, IncomingRow, SendRow, Tone};
use fly_ui_rules::sale::{in_grin, pays_by, Deal, Order, Standing};
use fly_ui_rules::table::plain;
use serde_json::{json, Value};

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "orders" => orders(args),
        // a price in another money, by a rate no older than a quarter of an hour
        "price" => {
            let sum = in_grin(text(args, "typed")?, text(args, "rate")?).ok_or("no_rate")?;
            Ok(json!({ "nano": sum.to_string(), "text": amount(sum) }))
        }
        "deals" => deals(args),
        "pays_by" => Ok(json!(pays_by(text(args, "category")?, flag(args, "own")))),
        "payouts" => payouts(args),
        "income" => income(args),
        "rig" => Ok(json!(mining::rig_kept(text(args, "text")?))),
        // the smallest payout taken by itself: one GRIN at least
        "least" => {
            let sum = parse_amount(text(args, "text")?).map_err(|error| match error { AmountError::Zero => "least", AmountError::Empty => "empty", _ => "characters" })?;
            if sum < NANO { return Err("least"); }
            Ok(json!({ "nano": sum.to_string(), "text": plain(&amount(sum)) }))
        }
        "chat" => chat(args),
        // a request for GRIN in a conversation, and the answer to one
        "ask" => {
            let value = nano(args, "nano")?;
            if value == 0 { return Err("zero"); }
            Ok(json!(asks::ask_link(&asks::new_id(text(args, "key")?, value), value)))
        }
        "ask_answer" => {
            let said = match text(args, "said")? { "declined" => "declined", "cancelled" => "cancelled", _ => return Err("bad_call") };
            Ok(json!(asks::answer_link(&asks::read_ask(text(args, "text")?).ok_or("bad_call")?.id, said)))
        }
        _ => Err("unknown_call"),
    }
}

/// The requests among the lines of a conversation: for each line null, `false`
/// for one that is not shown, or its card.
fn chat(args: &Value) -> Answer {
    let at = |row: &Value| row.get("at").and_then(Value::as_u64).unwrap_or(0);
    let lines: Vec<asks::Line<'_>> = list(args, "lines").iter().map(|row| asks::Line {
        mine: flag(row, "mine"), at: at(row), text: row.get("text").and_then(Value::as_str).unwrap_or_default(), archived: flag(row, "archived") }).collect();
    let paid: Vec<asks::Transfer> = list(args, "transfers").iter().filter_map(|row| Some(asks::Transfer {
        at: at(row), value: nano(row, "nano").ok()?, incoming: flag(row, "incoming"), confirmed: flag(row, "confirmed") })).collect();
    Ok(Value::Array(asks::shown(&lines, &paid).into_iter().map(|shown| match shown {
        asks::Shown::Text => Value::Null,
        asks::Shown::Hidden => json!(false),
        asks::Shown::Card(ask, stand) => json!({ "amount_text": amount(ask.value), "exact": asks::exact(ask.value), "stand": stand.code() }),
    }).collect()))
}

struct Record { sends: Vec<SendRow>, incoming: Vec<IncomingRow>, tip: Option<u64>, k_conf: u64 }

fn record(args: &Value) -> Record {
    let nothing = Value::Null;
    let history = args.get("history").unwrap_or(&nothing);
    let number = |key: &str| history.get(key).and_then(Value::as_u64);
    Record {
        sends: list(history, "sends").iter().map(SendRow::read).collect(), incoming: list(history, "incoming").iter().map(IncomingRow::read).collect(),
        tip: number("tip_height"), k_conf: number("k_conf").unwrap_or(0),
    }
}

fn standing(row: &mut serde_json::Map<String, Value>, standing: Standing) {
    let (code, n, of) = standing.code();
    for (key, value) in [("state", json!(code)), ("n", json!(n)), ("of", json!(of))] { row.insert(key.into(), value); }
}

/// `waiting`: the payments at the address, each its number and its sum.
fn orders(args: &Value) -> Answer {
    let record = record(args);
    let orders: Vec<Order> = list(args, "orders").iter().filter_map(Order::read).collect();
    let waiting: Vec<(u64, u64)> = list(args, "waiting").iter().filter_map(|row| Some((row.get("id")?.as_u64()?, nano(row, "amount").ok()?))).collect();
    let strange = waiting.iter().any(|(_, sum)| !orders.iter().any(|order| order.slate_id.is_none() && !order.cancelled && order.amount == *sum));
    Ok(json!({ "strange": strange, "orders": orders.iter().map(|order| {
        let now = order.standing(&record.incoming, record.tip, record.k_conf);
        let late = order.late(&record.incoming);
        let paid = order.slate_id.as_ref().and_then(|id| record.incoming.iter().find(|row| &row.slate_id == id)).or(late.filter(|_| order.slate_id.is_none()));
        let mut row = json!({
            "id": order.id, "number": order.number, "amount": order.amount.to_string(), "amount_text": amount(order.amount), "comment": order.comment, "at": order.at, "worth": order.worth,
            "moved": order.amount != order.asked, "late": late.is_some(), "ask": order.ask(&waiting),
            "can_open": matches!(now.state(), 1 | 5) && order.slate_id.is_some() && !order.cancelled,
            "block": paid.and_then(|row| row.kernel_height.or(row.found_by)), "payment": order.slate_id.clone().or_else(|| paid.map(|row| row.slate_id.clone())),
        });
        if let Some(fields) = row.as_object_mut() { standing(fields, now); }
        row
    }).collect::<Vec<_>>() }))
}

fn deals(args: &Value) -> Answer {
    let record = record(args);
    let deals: Vec<Deal> = list(args, "deals").iter().filter_map(Deal::read).collect();
    Ok(Value::Array(deals.iter().map(|deal| {
        let offers = if deal.payment.is_none() && !deal.closed { deal.offers(&deals, &record.sends, &record.incoming) } else { Vec::new() };
        let mut row = json!({
            "id": deal.id, "number": deal.number, "listing": deal.listing, "thread": deal.thread, "title": deal.title, "terms": deal.terms, "amount": deal.amount.to_string(), "amount_text": amount(deal.amount),
            "pays": deal.pays, "at": deal.at, "payment": deal.payment,
            "offers": offers.iter().map(|offer| json!({ "id": offer.id, "made": offer.made, "block": offer.block })).collect::<Vec<_>>(),
        });
        if let Some(fields) = row.as_object_mut() { standing(fields, deal.standing(&record.sends, &record.incoming, record.tip, record.k_conf)); }
        row
    }).collect()))
}

/// `at_tip`: what the window knows. A block on its way in is no reason to
/// take the totals away: the window says "at the tip" for that moment too.
fn payouts(args: &Value) -> Answer {
    let nothing = Value::Null;
    let history = args.get("history").unwrap_or(&nothing);
    let now = args.get("now").and_then(Value::as_u64).ok_or("bad_call")?;
    let (tip, k_conf) = (history.get("tip_height").and_then(Value::as_u64), history.get("k_conf").and_then(Value::as_u64).unwrap_or(0));
    let current = history.get("at_tip").and_then(Value::as_bool).unwrap_or(false) || flag(args, "at_tip");
    let mut rows: Vec<FoundRow> = list(history, "found").iter().map(FoundRow::read).filter(|row| row.payout && !row.coinbase).collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.height));
    let dated = tip.filter(|_| current);
    let total = |days| current.then(|| amount(mining::within(&rows, dated, days)));
    Ok(json!({ "day": total(1), "month": total(30), "rows": rows.iter().map(|row| {
        let (state, tone) = FoundState::in_history(row, tip, k_conf, !current);
        let (code, n, of) = state.code();
        json!({ "amount_text": amount(row.value), "at": mining::came(row, dated, now), "state": code, "n": n, "of": of, "good": tone == Tone::Good,
            "settled": mining::settled(row, tip, k_conf, current), "block": (!row.by_search).then_some(row.height), "commit": row.commit })
    }).collect::<Vec<_>>() }))
}

/// An estimate to look at; nothing is paid by it.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn income(args: &Value) -> Answer {
    let difficulty = args.get("difficulty").and_then(Value::as_u64).unwrap_or(0) as f64;
    let said = |key: &str| foreign_line(args.get(key).and_then(Value::as_str).unwrap_or_default(), 32).text;
    let told = mining::income(&said("speed"), &said("watts"), &said("kwh"), &said("price"), difficulty);
    let network = (mining::graphs_a_block(difficulty) / 60.0).round() as u64;
    Ok(json!({ "wrong": told.wrong, "day": told.grin_day, "month": told.grin_month, "power": told.power_day, "break_even": told.break_even, "result": told.result, "loss": told.loss,
        "network": (network > 0).then_some(network) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    fn history() -> Value {
        json!({ "tip_height": 100, "k_conf": 10, "at_tip": true, "sends": [], "found": [{ "commit": "c", "amount": "2000000000", "height": 95, "automatic": true }],
            "incoming": [{ "slate_id": "s", "amount": "5000000000", "status": "confirmed", "kernel_height": 90 }] })
    }

    fn order(more: Value) -> Value {
        let mut order = json!({ "id": "o", "number": 1, "amount": "5000000000", "asked": "5000000000", "comment": "", "at": 1, "slate_id": null, "cancelled": false });
        if let (Some(order), Some(more)) = (order.as_object_mut(), more.as_object()) { order.extend(more.clone()); }
        order
    }

    #[test]
    fn an_order_takes_the_payment_of_exactly_its_sum() {
        let see = |order: Value, waiting: Value| ask("sale.orders", json!({ "orders": [order], "history": history(), "waiting": waiting })).unwrap_or(Value::Null);
        let open = see(order(json!({})), json!([{ "id": 7, "amount": "5000000000" }]));
        assert_eq!((&open["orders"][0]["ask"], &open["strange"], &open["orders"][0]["state"]), (&json!(7), &json!(false), &json!("open")));
        let other = see(order(json!({})), json!([{ "id": 7, "amount": "5000000001" }]));
        assert_eq!((&other["orders"][0]["ask"], &other["strange"]), (&Value::Null, &json!(true)));
        let paid = see(order(json!({ "slate_id": "s" })), json!([]));
        assert_eq!((&paid["orders"][0]["state"], &paid["orders"][0]["n"], &paid["orders"][0]["can_open"]), (&json!("paid"), &json!(90), &json!(false)));
        let closed = see(order(json!({ "cancelled": true, "earlier": ["s"] })), json!([]));
        assert_eq!((&closed["orders"][0]["state"], &closed["orders"][0]["late"], &closed["orders"][0]["payment"]), (&json!("closed"), &json!(true), &json!("s")));
    }

    #[test]
    fn payouts_have_no_day_while_the_wallet_catches_up() {
        let mut behind = history();
        behind["at_tip"] = json!(false);
        let see = |history: Value| ask("sale.payouts", json!({ "history": history, "now": 1_000_000 })).unwrap_or(Value::Null);
        assert_eq!((&see(history())["day"], &see(history())["rows"][0]["at"], &see(history())["rows"][0]["state"]), (&json!("2.00"), &json!(999_700), &json!("gaining")));
        assert_eq!((&see(behind.clone())["day"], &see(behind)["rows"][0]["at"]), (&Value::Null, &Value::Null));
        assert_eq!((ask("sale.least", json!({ "text": "0.5" })), ask("sale.least", json!({ "text": "50,5" })).map(|read| read["text"].clone())), (Err("least"), Ok(json!("50.50"))));
    }

    #[test]
    fn a_request_is_one_card() {
        let link = ask("sale.ask", json!({ "key": "k", "nano": "2500000000" })).unwrap_or(Value::Null);
        let answer = ask("sale.ask_answer", json!({ "text": link, "said": "declined" })).unwrap_or(Value::Null);
        let see = ask("sale.chat", json!({ "lines": [{ "at": 5, "text": link }, { "at": 6, "text": "hello" }, { "at": 7, "text": answer, "mine": true }] }));
        assert_eq!(see, Ok(json!([{ "amount_text": "2.50", "exact": "2.5", "stand": "declined" }, null, false])));
    }

    #[test]
    fn a_price_needs_a_rate() {
        assert_eq!(ask("sale.price", json!({ "typed": "5", "rate": "0.015" })), Ok(json!({ "nano": "333340000000", "text": "333.34" })));
        assert_eq!(ask("sale.price", json!({ "typed": "5", "rate": "" })), Err("no_rate"));
    }
}
