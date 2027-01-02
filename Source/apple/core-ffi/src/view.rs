//! What the screens show, put together from the wallet's own answers by the
//! shared rules. The answers go in as they came; the SwiftUI window takes out
//! codes, checked texts and amounts ready to be drawn.

use crate::calls::{address_view, flag, hex, hex32, list, nano, shown, text, Answer};
use fly_safe_display::{address, address_of_key, amount, foreign_line, recipient, Recipient, NAME_CHARS};
use fly_ui_rules::approval;
use fly_ui_rules::chain::{self, Behind, BlockWatch, Mark, Parts, SigningWait, Standing};
use fly_ui_rules::channel::Reach;
use fly_ui_rules::coverage::Coverage;
use fly_ui_rules::payment::{hidden, op_time, to_self, FoundRow, FoundState, IncomingRow, IncomingState, Need, PastRow, Return, SendRow, SendState, Tone};
use fly_ui_rules::send::InvoiceNumbers;
use fly_ui_rules::steps::{self, Way};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn number(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Plain => "plain",
        Tone::Good => "good",
        Tone::Open => "open",
    }
}

/// The rules measure time by a clock that only goes forward; the window gives
/// its own as milliseconds, counted from the same start in every call.
fn instant(ms: u64) -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    start.checked_add(Duration::from_millis(ms)).unwrap_or(start)
}

fn millis(at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(instant(0)).as_millis()).unwrap_or(u64::MAX)
}

/// What one look at the chain leaves for the next. The window keeps it as it
/// is and drops it with the session.
#[derive(Default)]
struct Memory {
    watch: BlockWatch,
    behind: Option<Behind>,
    checked_at: Option<Instant>,
    checked: Option<Value>,
    start: Option<u64>,
    synced: bool,
    /// A search for money from the beginning was seen in this opening.
    seeking: bool,
}

impl Memory {
    fn read(value: &Value) -> Self {
        let at = |value: &Value, key: &str| number(value, key).map(instant);
        let behind = value.get("behind").and_then(|b| Some(Behind {
            at: at(b, "at")?, wallet: number(b, "wallet"), selected: number(b, "selected"), time: number(b, "time"),
        }));
        Self {
            watch: BlockWatch { tip: at(value, "tip"), sure: at(value, "sure"), height: number(value, "height") },
            behind,
            checked_at: at(value, "checked_at"),
            checked: value.get("checked").filter(|v| v.is_object()).cloned(),
            start: number(value, "start"),
            synced: flag(value, "synced"),
            seeking: flag(value, "seeking"),
        }
    }

    fn write(&self) -> Value {
        json!({
            "tip": self.watch.tip.map(millis), "sure": self.watch.sure.map(millis), "height": self.watch.height,
            "behind": self.behind.map(|b| json!({ "at": millis(b.at), "wallet": b.wallet, "selected": b.selected, "time": b.time })),
            "checked_at": self.checked_at.map(millis), "checked": self.checked, "start": self.start, "synced": self.synced, "seeking": self.seeking,
        })
    }
}

fn read_parts(value: &Value) -> Option<Parts> {
    Some(Parts {
        spendable: nano(value, "spendable").ok()?,
        reserved: nano(value, "reserved").ok()?,
        immature: nano(value, "immature").ok()?,
        kept: nano(value, "kept").unwrap_or(0),
        incomplete: value.get("incomplete")?.as_bool()?,
    })
}

fn write_parts(parts: Parts) -> Value {
    json!({ "spendable": parts.spendable.to_string(), "reserved": parts.reserved.to_string(), "immature": parts.immature.to_string(),
        "kept": parts.kept.to_string(), "incomplete": parts.incomplete })
}

/// `status`: `host.status`; `chain`: `paycore.wallet.chain_status`;
/// `checkpoint`: `paycore.chain.checkpoint_control`, absent on the first look
/// of an opening; `search`: `paycore.search.status`; `now`: milliseconds of
/// the window's clock; `memory`: what the look before gave back.
pub(crate) fn home(args: &Value) -> Answer {
    let missing = Value::Null;
    let part = |key: &str| args.get(key).filter(|v| v.is_object());
    let (status, wallet, checkpoint) = (part("status"), part("chain"), part("checkpoint"));
    let now = instant(number(args, "now").ok_or("bad_call")?);
    let mut memory = Memory::read(args.get("memory").unwrap_or(&missing));

    let answer = wallet.unwrap_or(&missing);
    let mut said = Standing::read(answer);
    let status_answered = said.state.is_some();
    let mut wait = SigningWait::read(answer);
    let covers = |tip: Option<u64>| checkpoint.and_then(Coverage::read).is_none_or(|proofs| proofs.covers(tip));
    // the first, quick look can show local history, never readiness
    let coherent = checkpoint.is_some()
        && chain::coherent(answer.get("verified_cursor"), checkpoint.and_then(|c| c.get("verified_cursor")), &said);
    if !coherent || !covers(said.selected) {
        if said.state.as_deref() == Some("at_tip") { said.state = Some("behind".into()); }
        if wait == SigningWait::Ready { wait = SigningWait::CatchUp; }
    }
    chain::steady(&mut memory.behind, &mut said, now);
    let block = chain::new_block(&mut memory.watch, &said, now);
    // With its money locked the wallet reads no blocks, and this is no trouble:
    // the page stays as it was when the money was locked (ADR-098).
    let locked = status.and_then(|s| s.get("money_locked")).and_then(Value::as_bool) == Some(true);
    let coming = locked || chain::calm_block(block, wait, chain::settling(&memory.watch, &said, now));
    let layer = status.and_then(|s| s.get("chain")).unwrap_or(&missing);
    let configured = flag(layer, "configured");
    let ready = configured && layer.get("phase").and_then(Value::as_str) == Some("ready");
    let since_checked = memory.checked_at.map(|at| now.saturating_duration_since(at));
    let steady = memory.synced && (coming || chain::between_checks(&said, ready, covers(said.selected), since_checked, wait));
    let current = status.is_some() && status_answered && ready && said.at_tip() && covers(said.selected);

    let fresh = answer.get("balance").and_then(read_parts);
    let searching = fresh.is_some_and(|b| b.incomplete)
        || part("search").and_then(|s| s.get("state")).and_then(Value::as_str) == Some("reading");
    // the same rule as in the other window: a shown amount leaves only for another or for a checked zero
    memory.seeking = chain::still_seeking(memory.seeking, fresh, current);
    let past = chain::found_in_the_past(memory.seeking, current);
    let before = memory.checked.as_ref().and_then(read_parts);
    let balance = if past { before.or(fresh) } else { chain::money_shown(fresh, before, current) };
    if current && !searching && fresh.is_some() { memory.checked_at = Some(now); }
    let shown = balance.filter(|_| !past || before.is_some()).filter(|b| b.any() || chain::visible_amount(0, current, steady || memory.synced, searching));
    if let Some(shown) = shown { memory.checked = Some(write_parts(shown)); }
    let money = balance.map(|b| {
        let total = b.total();
        json!({
            "visible": shown.is_some(), "current": current, "height": said.wallet,
            "spendable": b.spendable.to_string(),
            "spendable_text": amount(b.spendable), "total_text": amount(total),
            "reserved_text": (b.reserved > 0).then(|| amount(b.reserved)),
            "immature_text": (b.immature > 0).then(|| amount(b.immature)),
            "kept_text": (b.kept > 0).then(|| amount(b.kept)),
        })
    });

    let quiet = coming || steady;
    let place = said.state.as_deref().map(|state| (state, said.wallet, said.selected))
        .filter(|(state, _, _)| *state != "at_tip" || (fresh.is_some() && current))
        .or_else(|| (quiet && !current).then_some(("behind", said.wallet, said.selected)));
    // a search by the owner's date: what is older was never looked at
    let search = |key: &str| part("search").and_then(|s| s.get(key)).and_then(Value::as_bool);
    let from = part("search").and_then(|s| s.get("from_month")).and_then(Value::as_u64).and_then(|month| u32::try_from(month).ok());
    let mark = Mark::of(place, configured || (quiet && status.is_none()), searching, quiet);
    let good = mark.calm() && current;
    memory.synced |= good;
    let scale = place.and_then(|(state, at, selected)| {
        let at = at?;
        let tip = if state == "at_tip" { at.max(selected.unwrap_or(at)) } else { selected? };
        Some(chain::gauge(*memory.start.get_or_insert(at), at, tip))
    });
    let (at, tip, left) = mark.numbers();
    Ok(json!({
        "network": status.and_then(|s| s.get("network")).and_then(Value::as_str).filter(|n| matches!(*n, "main" | "test")),
        "mark": { "code": mark.code(), "at": at, "tip": tip, "left": left },
        "good": good, "calm": mark.calm() && memory.synced && !searching, "searching": searching,
        "searched_from": from.map(fly_ui_rules::born::shown), "found_nothing": from.is_some() && search("empty") == Some(true) && !searching,
        "gauge": scale.map(|(from, to, share)| json!({ "from": from, "to": to, "share": share })),
        "balance": money,
        "wait": wait.code(), "soon": coming && wait != SigningWait::Ready && chain::signing_soon(&memory.watch, &said, now),
        "not_sent": layer.get("problem").and_then(Value::as_str).is_some_and(chain::not_sent),
        "height": said.wallet, "k_conf": number(answer, "k_conf"),
        "memory": memory.write(),
    }))
}

fn names(args: &Value) -> BTreeMap<&str, String> {
    list(args, "contacts").iter().filter_map(|c| {
        let key = c.get("key")?.as_str()?;
        Some((key, foreign_line(c.get("name")?.as_str()?, NAME_CHARS).text))
    }).collect()
}

/// `history`: `paycore.history`, its pages joined; `contacts`: key and name;
/// `tor_failed`: the operations Tor did not take; `catching_up`; `hidden`:
/// the block the history is hidden through; `now`: seconds.
pub(crate) fn history(args: &Value) -> Answer {
    let history = args.get("history").filter(|h| h.get("sends").is_some_and(Value::is_array)).ok_or("bad_call")?;
    let tip = number(history, "tip_height");
    let k_conf = number(history, "k_conf").unwrap_or(0);
    let through = number(args, "hidden").unwrap_or(0);
    let now = number(args, "now").ok_or("bad_call")?;
    let catching_up = flag(args, "catching_up");
    let names = names(args);
    let tor_failed: BTreeSet<&str> = list(args, "tor_failed").iter().filter_map(Value::as_str).collect();
    let sends: Vec<SendRow> = list(history, "sends").iter().map(SendRow::read).collect();
    let incoming: Vec<IncomingRow> = list(history, "incoming").iter().map(IncomingRow::read).collect();
    let own = to_self(&sends, &incoming);
    let mut rows: Vec<(u64, bool, Option<u64>, Value)> = Vec::new();
    let mut needs = Vec::new();

    for row in &sends {
        let (state, shade) = SendState::in_history(row, tip, k_conf);
        let (code, n) = state.code();
        let mine = own.contains(&row.slate_id);
        let debit = if mine { row.fee } else { row.amount.saturating_add(row.fee) };
        let open = row.state == "prepared" && !row.signed && !row.locked && !row.session_expired && !row.invoice;
        let failed = open && !row.held && row.to.is_none() && tor_failed.contains(row.op.as_str());
        let waiting = row.signed && !row.invoice && row.state == "finalized" && row.kernel_height.is_none() && row.replaced_by.is_none();
        let need = Need::of(row);
        let mut actions = Vec::new();
        if need == Some(Need::Confirm) { actions.push("confirm"); }
        if open { actions.extend(["show_request", "cancel"]); }
        if failed { actions.push("tor_retry"); }
        if row.signed && !row.invoice { actions.push("show_signed"); }
        if waiting { actions.push("resend"); }
        if row.state == "stopped" { actions.push("send_again"); }
        if need == Some(Need::Locked) { actions.push("release"); }
        // cut short by a lock before its reply: the same sum to the same contact anew
        if row.state == "prepared" && row.session_expired && row.to.is_some() { actions.push("retry"); }
        if row.can_return(catching_up) { actions.push("return"); }
        if row.closeable_interruption() { actions.push("close"); }
        let who = if row.orkoswap { "exchange" } else if mine && row.replaces.is_some() { "taking_back" }
            else if mine { "to_self" } else if row.invoice { "invoice" } else { "payment" };
        let moved = row.state == "confirmed" || row.kernel_height.is_some();
        if let Some(need) = need {
            needs.push(json!({
                "code": need.code(), "op": row.op, "amount_text": amount(row.amount), "contact": row.to,
                "name": row.to.as_deref().and_then(|key| names.get(key)), "until": row.delivery_until,
                "late": row.delivery_until.is_some_and(|until| until <= now), "session_ended": row.session_expired,
                "contested": row.state == "contested",
            }));
        }
        if let Some(bytes) = row.kernel_history_bytes {
            needs.push(json!({ "code": "kernel_history", "op": row.op, "amount_text": amount(row.amount), "bytes": bytes.to_string(),
                "megabytes": bytes.div_ceil(1_000_000) }));
        }
        rows.push((op_time(row.exact_kernel_height(), row.made, row.under_way()), false, moved.then_some(debit), json!({
            "id": format!("s:{}", row.op), "kind": "sent", "who": who, "op": row.op, "slate": row.slate_id,
            "contact": row.to, "name": row.to.as_deref().and_then(|key| names.get(key)),
            "state": code, "n": n, "of": null, "tone": tone(shade), "back": Return::of(row, &sends).map(Return::code), "tor_failed": failed,
            "sum_text": format!("\u{2212}{}", amount(debit)), "nano": row.amount.to_string(), "amount_text": amount(row.amount), "fee_text": amount(row.fee),
            "reserved_text": row.reserved.filter(|n| *n > 0).map(amount),
            "block": row.exact_kernel_height(), "by_block": row.kernel_height.filter(|_| row.kernel_height_bound),
            "excess": row.kernel_excess, "direct": row.direct, "cancelled": row.state == "cancelled", "actions": actions,
            "way": way(steps::outgoing(row, now).filter(|_| !failed && !mine && (!catching_up || row.settled))),
        })));
    }
    for row in incoming.iter().filter(|row| !own.contains(&row.slate_id)) {
        let (state, shade) = IncomingState::in_history(row, tip, k_conf, catching_up);
        let (code, n, of) = state.code();
        let waiting = !row.abandoned && !row.in_chain() && !row.slate_id.is_empty();
        let mut actions = Vec::new();
        if waiting && row.invoice { actions.push("show_invoice"); }
        if !row.abandoned && row.reply_kept { actions.push("show_reply"); }
        if !row.abandoned && row.request_kept { actions.push("show_sender"); }
        if waiting { actions.push("give_up"); }
        if row.can_close_signing && row.signature_unknown && !row.in_chain() { actions.push("close"); }
        rows.push((op_time(row.kernel_height, row.made, !row.abandoned && !row.in_chain()), true, Some(row.value), json!({
            "id": format!("i:{}", row.slate_id), "kind": "incoming", "who": if row.orkoswap { "exchange" } else if row.invoice { "own_invoice" } else { "incoming" },
            "op": null, "slate": row.slate_id, "contact": row.from, "name": row.from.as_deref().and_then(|key| names.get(key)),
            "state": code, "n": n, "of": of, "tone": tone(shade), "back": null, "tor_failed": false,
            "sum_text": format!("+{}", amount(row.value)), "nano": row.value.to_string(), "amount_text": amount(row.value), "fee_text": row.fee.map(amount),
            "reserved_text": null, "block": row.kernel_height, "by_block": row.found_by.filter(|_| row.kernel_height.is_none()),
            "excess": row.kernel_excess, "direct": false, "cancelled": row.abandoned && !row.in_chain(), "actions": actions,
            "way": way(steps::incoming(row, catching_up)),
        })));
    }
    // money that came with no record of a payment has its line too (K194)
    for row in list(history, "found").iter().map(FoundRow::read) {
        let (state, shade) = FoundState::in_history(&row, tip, k_conf, catching_up);
        let (code, n, of) = state.code();
        rows.push((op_time(Some(row.height), None, false), true, Some(row.value), json!({
            "id": format!("f:{}", row.commit), "kind": "found", "who": if row.coinbase { "reward" } else if row.payout { "payout" } else if row.from.is_some() { "incoming" } else { "no_record" },
            "op": null, "slate": "", "contact": row.from, "name": row.from.as_deref().and_then(|key| names.get(key)), "state": code, "n": n, "of": of, "tone": tone(shade), "back": null, "tor_failed": false,
            "sum_text": format!("+{}", amount(row.value)), "nano": row.value.to_string(), "amount_text": amount(row.value), "fee_text": null, "reserved_text": null,
            "block": (!row.by_search).then_some(row.height), "by_block": row.by_search.then_some(row.height),
            "excess": null, "direct": false, "cancelled": false, "actions": [],
        })));
    }
    // a contact's payment the wallet answered by itself: until it is in a block
    // nothing else tells of it. Only what waits, or did for its seven days.
    for got in list(history, "received_from") {
        let state = match (flag(got, "auto"), got.get("auto_state").or_else(|| got.get("auto_last")).and_then(Value::as_str)) {
            (true, Some("waiting")) => "auto_waiting",
            (true, Some("expired")) => "auto_expired",
            _ => continue,
        };
        let (Some(from), Some(value)) = (got.get("from").and_then(Value::as_str), nano(got, "amount").ok().filter(|value| *value > 0)) else { continue };
        let slate = got.get("slate_id").and_then(Value::as_str).unwrap_or_default();
        let waits = state == "auto_waiting";
        let age = number(got, "at").map_or(0, |at| now.saturating_sub(at) / 60);
        rows.push((if waits { u64::MAX } else { tip.unwrap_or(0).saturating_sub(age) }, true, waits.then_some(value), json!({
            "id": format!("a:{slate}"), "kind": "incoming", "who": "incoming", "op": null, "slate": slate,
            "contact": from, "name": names.get(from), "state": state, "n": null, "of": null, "tone": tone(Tone::Open), "back": null, "tor_failed": false,
            "sum_text": format!("+{}", amount(value)), "nano": value.to_string(), "amount_text": amount(value), "fee_text": null, "reserved_text": null,
            "block": null, "by_block": null, "excess": null, "direct": false, "cancelled": !waits, "actions": [],
        })));
    }
    // what the same words spent elsewhere: money does not leave without a trace
    for spent in list(history, "spent_elsewhere") {
        let (height, value, outputs) = (number(spent, "height").unwrap_or(0), nano(spent, "amount").unwrap_or(0), number(spent, "outputs").unwrap_or(0));
        rows.push((op_time(Some(height), None, false), false, Some(value), json!({
            "id": format!("x:{height}:{value}:{outputs}"), "kind": "elsewhere", "who": "elsewhere", "op": null, "slate": "", "contact": null, "name": null,
            "state": "spent_elsewhere", "n": height, "of": outputs, "tone": "plain", "back": null, "tor_failed": false,
            "sum_text": format!("\u{2212}{}", amount(value)), "amount_text": amount(value), "fee_text": null, "reserved_text": null,
            "block": height, "by_block": null, "excess": null, "direct": false, "cancelled": false, "actions": [],
        })));
    }
    // a record of the past: it waits for nothing and changes no balance
    for row in list(history, "past").iter().map(PastRow::read) {
        let value = if row.incoming { row.value } else { row.value.saturating_add(row.fee.unwrap_or(0)) };
        rows.push((op_time(row.height, None, false), row.incoming, Some(value), json!({
            "id": format!("p:{}:{}", row.op, row.slate_id), "kind": "past",
            "who": if row.incoming { "incoming" } else if row.invoice { "invoice" } else { "payment" },
            "op": row.op, "slate": row.slate_id, "contact": row.contact, "name": row.contact.as_deref().and_then(|key| names.get(key)),
            "state": "from_copy", "n": null, "of": null, "tone": "plain", "back": null, "tor_failed": false,
            "sum_text": format!("{}{}", if row.incoming { "+" } else { "\u{2212}" }, amount(value)), "nano": row.value.to_string(), "amount_text": amount(row.value),
            "fee_text": row.fee.map(amount), "reserved_text": null,
            "block": row.height.filter(|_| !row.height_bound), "by_block": row.height.filter(|_| row.height_bound),
            "excess": row.excess, "direct": false, "cancelled": false, "actions": [],
        })));
    }

    let all = rows.len();
    rows.retain(|(time, ..)| !hidden(*time, through));
    let hidden_rows = all.saturating_sub(rows.len());
    // a stable sort: payments of one block keep the wallet's order, the last first
    rows.reverse();
    rows.sort_by_key(|(time, ..)| std::cmp::Reverse(*time));
    let (mut came, mut went, mut under_way) = (0u64, 0u64, 0u64);
    let rows: Vec<Value> = rows.into_iter().map(|(time, is_incoming, moved, mut row)| {
        let open = time == u64::MAX;
        if open && row.get("cancelled") != Some(&Value::Bool(true)) { under_way = under_way.saturating_add(1); }
        // one block a minute: a day to stand under, not a time to rely on
        let ago = tip.and_then(|tip| tip.checked_sub(time)).filter(|_| !open);
        if ago.is_some_and(|blocks| blocks <= 30 * 1440) && row.get("cancelled") != Some(&Value::Bool(true)) {
            if let Some(value) = moved {
                let sum = if is_incoming { &mut came } else { &mut went };
                *sum = sum.saturating_add(value);
            }
        }
        if let Some(fields) = row.as_object_mut() {
            fields.insert("incoming".into(), json!(is_incoming));
            fields.insert("under_way".into(), json!(open));
            fields.insert("around".into(), json!(ago.map(|blocks| now.saturating_sub(blocks.saturating_mul(60)))));
        }
        row
    }).collect();
    Ok(json!({ "rows": rows, "needs": needs, "tip": tip, "k_conf": k_conf, "hidden": hidden_rows,
        "came_text": amount(came), "went_text": amount(went), "under_way": under_way }))
}

/// The steps of a payment, or nothing where its state is said in words alone.
fn way(way: Option<Way>) -> Value {
    way.map_or(Value::Null, |way| json!({ "note": way.note, "steps": way.steps.iter().map(|step|
        json!({ "code": step.code, "stand": step.stand.code(), "at": step.at })).collect::<Vec<_>>() }))
}

/// Names a payment's recipient by the very address stored for a contact; a
/// similar name or a similar address names nobody (О8).
fn whom(to: Option<&str>, args: &Value) -> Value {
    let Some(to) = to else { return json!({ "kind": "no_address" }) };
    let Ok(checked) = address(to) else { return json!({ "kind": "broken" }) };
    let known: Vec<(&str, String)> = list(args, "contacts").iter().filter_map(|c|
        Some((c.get("name")?.as_str()?, address_of_key(&hex32(c.get("address")?.as_str()?)?, checked.testnet)))).collect();
    match recipient(&checked, known.iter().map(|(name, address)| (*name, address.as_str()))) {
        Recipient::Contact(name) => json!({ "kind": "contact", "name": shown(name), "address": address_view(&checked.full) }),
        Recipient::Unknown => json!({ "kind": "unknown", "address": address_view(&checked.full) }),
    }
}

/// The review before a payment is confirmed: `review` is
/// `paycore.send.review`, `op` the payment the owner opened. All the numbers
/// are the wallet's own, and all of them are there or nothing is shown.
pub(crate) fn payment(args: &Value, testnet: bool) -> Answer {
    let review = args.get("review").ok_or("bad_call")?;
    let numbers = || {
        let (sent, fee) = (nano(review, "amount").ok()?, nano(review, "fee").ok()?);
        let to = match review.get("receiver_address")? {
            Value::Null => None,
            Value::String(key) => Some(address_of_key(&hex32(key)?, testnet)),
            _ => return None,
        };
        (review.get("op")?.as_str()? == args.get("op")?.as_str()? && sent > 0).then_some(())?;
        Some((sent, fee, sent.checked_add(fee)?, to))
    };
    let (sent, fee, total, to) = numbers().ok_or("review_mismatch")?;
    Ok(json!({ "amount_text": amount(sent), "fee_text": amount(fee), "total_text": amount(total),
        "who": whom(to.as_deref(), args), "can_cancel": flag(review, "can_cancel") }))
}

/// A text somebody gave: `read` is `paycore.slate.read`; `from` the contact
/// whose delivery brought it, if one did.
pub(crate) fn incoming(args: &Value, testnet: bool) -> Answer {
    let read = args.get("read").ok_or("bad_call")?;
    let stage = read.get("stage").and_then(Value::as_str).filter(|s| matches!(*s, "S1" | "S2" | "I1" | "I2")).ok_or("not_a_payment")?;
    let value = nano(read, "amount").ok().filter(|n| *n > 0);
    if stage == "S1" && value.is_none() { return Err("no_amount"); }
    let declared = read.get("sender_address").and_then(Value::as_str).and_then(hex32).map(|key| address_of_key(&key, testnet));
    let from = args.get("from").filter(|f| f.is_object());
    let saved = from.and_then(|f| f.get("address")).and_then(Value::as_str).and_then(hex32).map(|key| address_of_key(&key, testnet));
    let checked = from.is_some_and(|f| flag(f, "checked"));
    // O65: another address than the saved one is said aloud
    let note = match (&declared, &saved) {
        (None, _) => "none",
        (Some(said), Some(saved)) if said != saved && checked => "differs_from_checked",
        (Some(said), Some(saved)) if said != saved => "differs",
        (Some(_), Some(_)) if checked => "checked",
        _ => "declared",
    };
    Ok(json!({
        "stage": stage, "slate_id": read.get("slate_id").and_then(Value::as_str).filter(|id| !id.is_empty()),
        "amount_text": value.map(amount),
        "name": from.and_then(|f| f.get("name")).and_then(Value::as_str).map(|name| shown(foreign_line(name, NAME_CHARS))),
        "address": declared.as_deref().map(address_view), "address_note": note,
    }))
}

/// What paying an invoice takes: `review` is `paycore.invoice.review`.
pub(crate) fn invoice(args: &Value) -> Answer {
    let numbers = args.get("review").and_then(InvoiceNumbers::read).ok_or("review_mismatch")?;
    Ok(json!({ "amount": numbers.amount.to_string(), "fee": numbers.fee.to_string(),
        "amount_text": amount(numbers.amount), "fee_text": amount(numbers.fee), "total_text": amount(numbers.total),
        "until_block": (numbers.cutoff > 0).then_some(numbers.cutoff), "paid_op": numbers.paid_op }))
}

/// A signed payment request: `review` is `paycore.request.review`.
pub(crate) fn request(args: &Value, testnet: bool) -> Answer {
    let review = args.get("review").ok_or("bad_call")?;
    let read = || {
        let id = text(review, "request_id").ok().filter(|id| !id.is_empty())?;
        let to = address(text(review, "address").ok()?).ok().filter(|a| a.testnet == testnet)?;
        let value = nano(review, "amount").ok().filter(|n| *n > 0)?;
        let fee = nano(review, "fee").ok()?;
        let total = value.checked_add(fee)?;
        // paid already, or begun: the recorded operation is gone on with
        let (op, finished) = match (review.get("paid_op"), review.get("state")) {
            (None | Some(Value::Null), None | Some(Value::Null)) => (None, false),
            (Some(Value::String(op)), Some(Value::String(state))) if !op.is_empty() => (Some(op.clone()), state != "prepared"),
            _ => return None,
        };
        Some(json!({ "request_id": id, "address": address_view(&to.full), "existing_op": op, "finished": finished,
            "amount": value.to_string(), "fee": fee.to_string(),
            "amount_text": amount(value), "fee_text": amount(fee), "total_text": amount(total) }))
    };
    read().ok_or("review_mismatch")
}

/// How far the wallet knows the person: 4 the owner compared the six words, 3
/// and 2 the wallet proved it by a one-time code, 1 the card names this key and
/// address. The wallet says it; a word this program does not know is nothing.
fn level(contact: &Value) -> u64 {
    contact.get("level").and_then(Value::as_u64).filter(|level| *level <= 4).unwrap_or(0)
}

#[test]
fn the_level_is_the_one_the_wallet_says() {
    for (said, shown) in [(json!(0), 0), (json!(4), 4), (json!(5), 0), (json!("4"), 0), (json!(-1), 0), (Value::Null, 0)] {
        assert_eq!(level(&json!({ "level": said, "checked": true, "proof": "link" })), shown);
    }
}

/// `contacts`: `paycore.contacts.list`; `now`: seconds.
pub(crate) fn contacts(args: &Value, testnet: bool) -> Answer {
    let now = number(args, "now").unwrap_or(0);
    let rows: Vec<Value> = list(args, "contacts").iter().filter_map(|contact| {
        let key = text(contact, "key").ok().filter(|key| !key.is_empty())?;
        let glaux = match contact.get("transport") {
            None => false,
            Some(kind) if kind.as_str() == Some("nostr") => false,
            Some(kind) if kind.as_str() == Some("glaux") => true,
            // a channel this program does not know is not offered
            _ => return None,
        };
        let name = text(contact, "name").unwrap_or_default();
        let reach = Reach::read(contact, glaux).unwrap_or_default();
        let address = contact.get("address").and_then(Value::as_str).and_then(hex32);
        Some(json!({
            "key": key, "name": shown(foreign_line(name, NAME_CHARS)), "raw_name": name,
            // two names that read the same are told apart by nobody: for comparing only
            "reads": crate::names::name_as_read(name),
            "npub": contact.get("npub").and_then(Value::as_str).map(|npub| foreign_line(npub, 80).text),
            "address": address.map(|key| address_view(&address_of_key(&key, testnet))), "address_key": address.map(|key| hex(&key)),
            "glaux": glaux, "checked": flag(contact, "checked"), "level": level(contact), "automatic": flag(contact, "automatic"), "linked_key": contact.get("linked_key").and_then(Value::as_str), "left_address": flag(contact, "left_address"), "address_claimed": flag(contact, "address_claimed"),
            // Legacy records predate v2 permissions. A v2 endpoint needs an
            // explicit positive decision from the current profile.
            "active": match contact.get("channel_active") {
                None => contact.get("person_id").is_none(),
                Some(active) => active.as_bool() == Some(true),
            } && !(glaux && contact.get("needs_signed_invite").and_then(Value::as_bool) != Some(false)),
            "chat_cooling": reach.chat.cooling(now), "pay_cooling": reach.pay.cooling(now), "tor_cooling": reach.tor.cooling(now),
        }))
    }).collect();
    Ok(Value::Array(rows))
}

/// What gathering coins into one comes to: `plan` of `paycore.outputs.collect`,
/// `chosen` how many the owner ticked, or null for all of them.
pub(crate) fn collect(args: &Value) -> Answer {
    let plan = args.get("plan").ok_or("bad_call")?;
    let chosen = number(args, "chosen");
    let (count, into, fee) = (number(plan, "inputs").ok_or("no_plan")?, nano(plan, "amount").map_err(|_| "no_plan")?, nano(plan, "fee").map_err(|_| "no_plan")?);
    if into == 0 || count < if chosen.is_some() { 1 } else { 2 } || chosen.is_some_and(|chosen| chosen != count) { return Err("no_plan"); }
    Ok(json!({ "count": count, "amount_text": amount(into), "fee_text": amount(fee) }))
}

pub(crate) fn outputs(args: &Value) -> Answer {
    Ok(Value::Array(list(args, "outputs").iter().map(|out| json!({
        "commit": out.get("commit").and_then(Value::as_str).unwrap_or_default(),
        "nano": nano(out, "amount").unwrap_or(0).to_string(), "main_account": out.get("main_account").and_then(Value::as_bool), "path": number(out, "key_index"),
        "amount_text": amount(nano(out, "amount").unwrap_or(0)), "height": number(out, "height"),
        "state": match out.get("state").and_then(Value::as_str) {
            Some(state @ ("spendable" | "reserved" | "immature")) => state,
            _ => "held",
        },
        "kept": flag(out, "kept"), "returned": flag(out, "returned"),
    })).collect()))
}

/// The payments that wait for a yes or a no: `waiting` as it was given back
/// before, `events` of `paycore.event`, `now` in seconds.
pub(crate) fn approvals(args: &Value) -> Answer {
    let now = number(args, "now").ok_or("bad_call")?;
    let mut waiting: Vec<approval::Incoming> = list(args, "waiting").iter().filter_map(approval::Incoming::read).collect();
    waiting.retain(|request| request.active_at(now));
    for event in list(args, "events") { approval::update(&mut waiting, event, now); }
    Ok(Value::Array(waiting.iter().map(approval::Incoming::write).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    fn look(now: u64, state: &str, wallet: u64, selected: u64, memory: Value) -> Value {
        let cursor = json!([wallet, vec![7u8; 32]]);
        ask("view.home", json!({
            "now": now, "memory": memory,
            "status": {"network":"test", "chain":{"configured":true, "phase":"ready"}},
            "chain": {"state":state, "tip_height":wallet, "selected_height":selected, "confirmed_time":1, "signing_wait":null, "verified_cursor":cursor, "k_conf":10,
                "balance":{"spendable":"0", "reserved":"5", "immature":"0", "kept":"0", "incomplete":false}},
            "checkpoint": {"verified_cursor":cursor}, "search": {"state":"none"},
        })).unwrap_or(Value::Null)
    }

    #[test]
    fn verified_is_said_of_a_whole_look_only() {
        let whole = look(1_000, "at_tip", 42, 42, Value::Null);
        assert_eq!((whole["mark"]["code"].as_str(), whole["good"].as_bool(), whole["wait"].as_str()), (Some("verified"), Some(true), Some("")));
        assert_eq!((whole["balance"]["visible"].as_bool(), whole["balance"]["spendable_text"].as_str()), (Some(true), Some("0.00")));
        // the quick first look has no word of the chain process: nothing is ready
        let first = ask("view.home", json!({"now":1, "status":{"network":"main", "chain":{"configured":true, "phase":"ready"}},
            "chain":{"state":"at_tip", "tip_height":42, "selected_height":42, "confirmed_time":1, "signing_wait":null,
                "balance":{"spendable":"0", "reserved":"0", "immature":"0", "incomplete":false}}})).unwrap_or(Value::Null);
        assert_eq!((first["good"].as_bool(), first["wait"].as_str(), first["balance"]["visible"].as_bool()), (Some(false), Some("catch_up"), Some(false)));
        // no answer at all
        let none = ask("view.home", json!({"now":1})).unwrap_or(Value::Null);
        assert_eq!((none["mark"]["code"].as_str(), none["wait"].as_str(), &none["balance"]), (Some("no_data"), Some("connection"), &Value::Null));
    }

    /// As the other window has it: a coin of a state of days ago is not a balance.
    #[test]
    fn coins_of_an_old_state_are_not_called_a_balance() {
        let seen = |now: u64, state: &str, wallet: u64, sum: &str, incomplete: bool, memory: &Value| {
            let cursor = json!([wallet, vec![7u8; 32]]);
            let home = ask("view.home", json!({
                "now": now, "memory": memory, "status": {"network":"test", "chain":{"configured":true, "phase":"ready"}},
                "chain": {"state":state, "tip_height":wallet, "selected_height":3000, "confirmed_time":1, "signing_wait":null, "verified_cursor":cursor, "k_conf":10,
                    "balance":{"spendable":sum, "reserved":"0", "immature":"0", "kept":"0", "incomplete":incomplete}},
                "checkpoint": {"verified_cursor":cursor}, "search": {"state":"none"},
            })).unwrap_or(Value::Null);
            (home["balance"]["visible"].as_bool(), home["memory"].clone())
        };
        let (found, memory) = seen(1_000, "behind", 10, "6666000000000", true, &Value::Null);
        let (over, memory) = seen(2_000, "behind", 1500, "6666000000000", false, &memory);
        let (tip, memory) = seen(3_000, "at_tip", 3000, "1000000000", false, &memory);
        let (next, memory) = seen(4_000, "behind", 2999, "1000000000", false, &memory);
        let (anew, _) = seen(5_000, "behind", 10, "6666000000000", true, &memory);
        assert_eq!([found, over, tip, next, anew], [Some(false), Some(false), Some(true), Some(true), Some(true)]);
        assert_eq!(seen(1_000, "behind", 2900, "2000000000", false, &Value::Null).0, Some(true), "a wallet that only reopens");
    }

    #[test]
    fn a_new_block_changes_neither_the_money_nor_the_calm() {
        let whole = look(1_000, "at_tip", 42, 42, Value::Null);
        let next = look(6_000, "behind", 42, 43, whole["memory"].clone());
        assert_eq!((next["mark"]["code"].as_str(), next["calm"].as_bool(), next["good"].as_bool()), (Some("new_block"), Some(true), Some(false)));
        assert_eq!((next["balance"]["visible"].as_bool(), next["soon"].as_bool()), (Some(true), Some(true)), "it waits for this block and for nothing else");
        let far = look(7_000, "behind", 42, 90, whole["memory"].clone());
        assert_eq!((far["mark"]["code"].as_str(), far["mark"]["left"].as_u64(), far["calm"].as_bool()), (Some("catching_up"), Some(48), Some(false)));
        let late = look(400_000, "behind", 42, 43, whole["memory"].clone());
        assert_eq!(late["mark"]["code"].as_str(), Some("catching_up"));
    }

    #[test]
    fn the_history_names_its_states_and_what_can_be_done() {
        let history = json!({"tip_height":1000, "k_conf":10, "at_tip":true, "next_cursor":null,
            "sends":[
                {"op":"a", "state":"prepared", "amount":"1500000000", "fee":"23000000", "reserved":"2000000000", "slate_id":"1", "made_height":999},
                {"op":"b", "state":"prepared", "amount":"1000000000", "fee":"0", "reply_held":true, "reply_needs_signature":true, "deliver_to":"k", "slate_id":"2"},
                {"op":"c", "state":"confirmed", "amount":"7000000000", "fee":"20000000", "signed":true, "kernel_height":900, "slate_id":"3"},
                {"op":"d", "state":"a_state_of_tomorrow", "amount":"1", "fee":"0", "slate_id":"4", "made_height":950}],
            "incoming":[{"amount":"5000000000", "status":"preliminary", "slate_id":"5", "kernel_height":998, "reply_kept":true}],
            "found":[{"commit":"x", "amount":"60000000000", "height":100, "coinbase":true}, {"commit":"y", "amount":"0", "height":90, "from":"k"}], "received_from":[]});
        let view = ask("view.history", json!({"history":history, "now":1_800_000_000, "contacts":[{"key":"k", "name":"Anna"}], "tor_failed":["a"]})).unwrap_or(Value::Null);
        let row = |id: &str| view["rows"].as_array().into_iter().flatten().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null);
        assert_eq!(row("s:a")["actions"], json!(["show_request", "cancel", "tor_retry"]));
        assert_eq!((row("s:a")["sum_text"].as_str(), row("s:a")["reserved_text"].as_str()), (Some("\u{2212}1.523"), Some("2.00")));
        assert_eq!((row("s:b")["state"].as_str(), row("s:b")["name"].as_str(), &row("s:b")["actions"][0]), (Some("awaits_owner"), Some("Anna"), &json!("confirm")));
        assert_eq!((row("s:c")["state"].as_str(), row("s:c")["n"].as_u64(), row("s:c")["actions"].clone()), (Some("settled"), Some(900), json!(["show_signed"])));
        assert_eq!((row("s:d")["state"].as_str(), row("s:d")["tone"].as_str(), row("s:d")["actions"].clone()), (Some("unrecognised"), Some("open"), json!([])));
        assert_eq!((row("i:5")["state"].as_str(), row("i:5")["n"].as_u64(), row("i:5")["of"].as_u64()), (Some("gaining"), Some(3), Some(10)));
        assert_eq!((row("f:y")["name"].as_str(), row("f:y")["contact"].as_str(), row("f:y")["who"].as_str()), (Some("Anna"), Some("k"), Some("incoming")));
        assert_eq!(view["needs"].as_array().map(|n| n.iter().map(|n| n["code"].clone()).collect::<Vec<_>>()), Some(vec![json!("reply"), json!("confirm")]));
        assert_eq!((view["under_way"].as_u64(), view["came_text"].as_str(), view["went_text"].as_str()), (Some(2), Some("65.00"), Some("7.02")));
        let first = view["rows"][0]["under_way"].as_bool();
        assert_eq!(first, Some(true), "what is under way stands first");
        let cut = json!({"op":"e", "state":"prepared", "amount":"1", "fee":"0", "session_expired":true, "slate_id":"9"});
        let mut to = cut.clone();
        to["deliver_to"] = json!("k");
        for (row, again) in [(cut, false), (to, true)] {
            let view = ask("view.history", json!({"now":1, "history":{"sends":[row], "incoming":[], "found":[]}})).unwrap_or(Value::Null);
            assert_eq!(view["rows"][0]["actions"].as_array().is_some_and(|all| all.contains(&json!("retry"))), again);
        }
        let quiet = ask("view.history", json!({"history":history, "now":1, "hidden":950})).unwrap_or(Value::Null);
        assert_eq!((quiet["hidden"].as_u64(), quiet["rows"].as_array().map(Vec::len)), (Some(4), Some(3)));
        assert_eq!(ask("view.history", json!({"history":{}, "now":1})), Err("bad_call"));
    }

    /// An automatic reply is seen before the block, and not twice after it.
    #[test]
    fn an_automatic_reply_is_in_the_history_until_the_money_is() {
        let got = |state: &str, slate: &str| json!({"slate_id":slate, "from":"k", "amount":"1000000000", "at":1_799_999_000u64, "auto":true, "auto_state":state});
        let history = json!({"tip_height":1000, "k_conf":10, "at_tip":true, "sends":[], "incoming":[], "found":[],
            "received_from":[got("waiting", "1"), got("expired", "2"), got("observed", "3"), {"slate_id":"4", "from":"k", "amount":"5", "auto":false}]});
        let view = ask("view.history", json!({"history":history, "now":1_800_000_000, "contacts":[{"key":"k", "name":"Anna"}]})).unwrap_or(Value::Null);
        let rows: Vec<_> = view["rows"].as_array().into_iter().flatten().map(|r| (r["id"].clone(), r["state"].clone(), r["name"].clone(), r["under_way"].clone())).collect();
        assert_eq!(rows, [(json!("a:1"), json!("auto_waiting"), json!("Anna"), json!(true)), (json!("a:2"), json!("auto_expired"), json!("Anna"), json!(false))]);
        assert_eq!(view["came_text"], json!("0.00"), "it has not come yet");
    }

    #[test]
    fn a_review_shows_all_its_numbers_or_nothing() {
        let review = json!({"op":"a", "amount":"1000000000", "fee":"23000000", "receiver_address":"07".repeat(32), "can_cancel":true});
        let args = |review: &Value| json!({"review":review, "op":"a", "network":"test", "contacts":[{"name":"Anna", "address":"07".repeat(32)}]});
        let good = ask("review.payment", args(&review)).unwrap_or(Value::Null);
        assert_eq!((good["total_text"].as_str(), good["who"]["kind"].as_str(), good["who"]["name"]["text"].as_str()), (Some("1.023"), Some("contact"), Some("Anna")));
        for (key, bad) in [("op", json!("b")), ("amount", json!("0")), ("fee", Value::Null), ("receiver_address", json!("07")), ("amount", json!(u64::MAX.to_string()))] {
            let mut other = review.clone();
            if let Some(fields) = other.as_object_mut() { fields.insert(key.into(), bad); }
            assert_eq!(ask("review.payment", args(&other)), Err("review_mismatch"), "{key}");
        }
        let nobody = ask("review.payment", json!({"review":review, "op":"a", "network":"test", "contacts":[]})).unwrap_or(Value::Null);
        assert_eq!(nobody["who"]["kind"].as_str(), Some("unknown"));
    }

    #[test]
    fn a_declared_address_is_held_against_the_saved_one() {
        let read = |stage: &str| json!({"stage":stage, "slate_id":"s", "amount":"5", "sender_address":"07".repeat(32)});
        let note = |from: Value| ask("review.incoming", json!({"read":read("S1"), "network":"main", "from":from})).map(|v| v["address_note"].clone());
        assert_eq!(note(Value::Null), Ok(json!("declared")));
        assert_eq!(note(json!({"name":"A", "address":"07".repeat(32), "checked":true})), Ok(json!("checked")));
        assert_eq!(note(json!({"name":"A", "address":"08".repeat(32), "checked":false})), Ok(json!("differs")));
        assert_eq!(note(json!({"name":"A", "address":"08".repeat(32), "checked":true})), Ok(json!("differs_from_checked")));
        assert_eq!(ask("review.incoming", json!({"read":{"stage":"S9"}, "network":"main"})), Err("not_a_payment"));
        assert_eq!(ask("review.incoming", json!({"read":{"stage":"S1"}, "network":"main"})), Err("no_amount"));
    }

    #[test]
    fn a_request_names_its_recorded_payment() {
        let to = address_of_key(&[7; 32], true);
        let review = |op: Value, state: Value| json!({"address":to, "amount":"2000000000", "fee":"23000000", "request_id":"r", "paid_op":op, "state":state});
        let read = |review: Value, network: &str| ask("review.request", json!({"review":review, "network":network}));
        let fresh = read(review(Value::Null, Value::Null), "test").unwrap_or(Value::Null);
        assert_eq!((fresh["finished"].as_bool(), &fresh["existing_op"], fresh["total_text"].as_str()), (Some(false), &Value::Null, Some("2.023")));
        assert_eq!(read(review(json!("op"), json!("prepared")), "test").map(|v| (v["existing_op"].clone(), v["finished"].clone())), Ok((json!("op"), json!(false))));
        assert_eq!(read(review(json!("op"), json!("finalized")), "test").map(|v| v["finished"].clone()), Ok(json!(true)));
        assert_eq!(read(review(json!("op"), Value::Null), "test"), Err("review_mismatch"));
        assert_eq!(read(review(Value::Null, Value::Null), "main"), Err("review_mismatch"));
    }

    #[test]
    fn a_request_waits_until_it_is_answered_or_its_time_is_over() {
        let event = json!({"kind":"needs_approval", "id":"m", "slate":"S1", "from":"k", "expires_at":100});
        let waiting = ask("approvals.update", json!({"waiting":[], "events":[event], "now":50})).unwrap_or(Value::Null);
        assert_eq!(waiting.as_array().map(Vec::len), Some(1));
        assert_eq!(ask("approvals.update", json!({"waiting":waiting, "events":[], "now":100})), Ok(json!([])));
        assert_eq!(ask("approvals.update", json!({"waiting":waiting, "events":[{"kind":"payment_answered", "id":"m"}], "now":51})), Ok(json!([])));
    }

    #[test]
    fn a_contact_of_an_unknown_kind_is_not_offered() {
        let rows = ask("view.contacts", json!({"network":"test", "now":1, "contacts":[
            {"key":"a", "name":"An\u{202E}na", "npub":"npub1x", "address":"07".repeat(32), "checked":true},
            {"key":"b", "name":"B", "transport":"glaux"}, {"key":"c", "name":"C", "transport":"tomorrow"}]})).unwrap_or(Value::Null);
        assert_eq!(rows.as_array().map(Vec::len), Some(2));
        assert_eq!((rows[0]["name"]["text"].as_str(), rows[0]["active"].as_bool(), rows[1]["active"].as_bool()), (Some("Anna"), Some(true), Some(false)));
        assert!(rows[0]["address"]["full"].as_str().is_some_and(|a| a.starts_with("tgrin1")));
        let outs = ask("view.outputs", json!({"outputs":[{"commit":"x", "amount":"5", "state":"tomorrow"}]})).unwrap_or(Value::Null);
        assert_eq!(outs[0]["state"].as_str(), Some("held"));
    }

    #[test]
    fn a_plan_for_other_coins_is_no_plan() {
        let plan = |chosen: Value, inputs: u64| ask("view.collect", json!({"plan": {"inputs": inputs, "amount": "5000000000", "fee": "20000000"}, "chosen": chosen}));
        assert_eq!(plan(json!(2), 2).map(|read| read["fee_text"].clone()), Ok(json!("0.02")));
        assert_eq!((plan(json!(2), 3), plan(Value::Null, 1)), (Err("no_plan"), Err("no_plan")));
        assert_eq!(ask("amount.sum", json!({"nano": ["1000000000", "500000000"]})), Ok(json!("1.50")));
        assert_eq!(ask("amount.sum", json!({"nano": [u64::MAX.to_string(), "1"]})), Err("bad_call"));
        assert_eq!(ask("table.csv", json!({"rows": [["a", "1\u{202f}000.00"]], "sums": [1]})), Ok(json!("\u{feff}\"a\";\"1000.00\"\r\n")));
    }
}
