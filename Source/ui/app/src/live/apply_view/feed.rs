//! The lines of the payments: made from one `View`, then put in order and shown.

use super::*;
use slint::{ModelNotify, ModelRc, ModelTracker};
use std::collections::HashSet;

// VecModel exposes rows only by cloning them. Compare the actual rows in
// place, including edits made by sheets::set_tor_retry between snapshots.
struct FeedModel<T> {
    rows: RefCell<Vec<T>>,
    notify: ModelNotify,
}

impl<T: Clone + 'static> Model for FeedModel<T> {
    type Data = T;

    fn row_count(&self) -> usize { self.rows.borrow().len() }
    fn row_data(&self, index: usize) -> Option<T> { self.rows.borrow().get(index).cloned() }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn model_tracker(&self) -> &dyn ModelTracker { &self.notify }

    fn set_row_data(&self, index: usize, value: T) {
        let mut rows = self.rows.borrow_mut();
        let Some(row) = rows.get_mut(index) else { return };
        *row = value;
        drop(rows);
        self.notify.row_changed(index);
    }
}

/// A list that holds what it held keeps its rows on the screen as they are.
pub(crate) fn publish<T: Clone + PartialEq + 'static>(old: ModelRc<T>, rows: Vec<T>, set: impl FnOnce(ModelRc<T>)) {
    if rows.is_empty() && old.row_count() == 0 { return; }
    if old.as_any().downcast_ref::<FeedModel<T>>().is_some_and(|m| *m.rows.borrow() == rows) {
        return;
    }
    set(ModelRc::new(FeedModel { rows: RefCell::new(rows), notify: ModelNotify::default() }));
}

// Sort only the small index. The action travels with the payment through
// sorting and filtering, and the full line moves into the result once.
struct Position {
    time: u64,
    index: usize,
    action: OpRef,
    /// The money moved, so it belongs in the totals. A payment that failed
    /// or was let go keeps its line, but its money never left.
    moved: bool,
}

struct Rows {
    order: Vec<Position>,
    details: Vec<OpLine>,
    waits: Vec<Wait>,
}

fn rows(app: &App, f: &mut Flow, view: &View, now: u64, history_catching_up: bool) -> Rows {
    let detailed = app.global::<crate::ui::Settings>().get_detailed();
    let count = view.sends.len().saturating_add(view.incoming.len())
        .saturating_add(view.found.len()).saturating_add(view.spent_elsewhere.len())
        .saturating_add(view.past.len());
    let mut order = Vec::with_capacity(count);
    let mut details = Vec::with_capacity(count);
    let mut add = |time, action, moved, line| {
        order.push(Position { time, index: details.len(), action, moved });
        details.push(line);
    };
    let mut waits = Vec::new();
    f.expired_contacts = view.sends.iter().filter(|row| row.state == "prepared" && row.session_expired)
        .filter_map(|row| Some((row.op.clone(), (row.to.clone()?, row.amount)))).collect();
    let contact_cards = contact_payment::cards(f, view, now);
    if f.contact_cards != contact_cards {
        f.contact_cards.clone_from(&contact_cards);
        app.set_contact_payments(model(contact_cards));
    }
    let shown_as_card = |op: &str| f.contact_cards.iter().any(|card| card.op == op);
    let unsent = !view.sync.tor_off && crate::sync::not_sent(&view.sync).is_some();
    let own = to_self(&view.sends, &view.incoming);
    let russian = app.global::<crate::ui::Settings>().get_language() == "ru";
    for row in &view.sends {
        let (sub, tone) = outgoing_caption(row, view.history_tip, view.k_conf);
        // paid to itself: the money stayed, only the fee left (K196)
        let own_one = own.contains(&row.slate_id);
        let sub = back_words(row, &view.sends).map(str::to_string).unwrap_or(sub);
        let who = if own_one && row.replaces.is_some() {
            tr("To yourself: taking a payment back", "Себе: отзыв платежа").into()
        } else if own_one {
            tr("To yourself: outputs collected", "Себе: сбор выходов").into()
        } else if row.invoice {
            tr("Invoice payment", "Оплата счёта").into()
        } else {
            payee(f, row)
        };
        let left = if own_one { row.fee } else { row.amount.saturating_add(row.fee) };
        let sub = if own_one {
            sub
        } else {
            format!("{sub} · {}", recipient_and_fee(row.amount, row.fee))
        };
        // A transport failure may outlive the preparation (e.g. the reply
        // was pasted by hand). Offer retry only while S1 can still be posted.
        let action = outgoing_action(row);
        let tor_failed = matches!(action, OpRef::Send(_)) && !row.held && row.to.is_none()
            && row.kernel_height.is_none()
            && view.onion_sends.iter().any(|(sent, failed, _)| sent == &row.op && *failed);
        let sub = if tor_failed { format!("{} · {sub}", tr("Did not get through Tor", "Не дошёл через Tor")) } else { sub };
        let pending_post = matches!(action, OpRef::Signed { waiting: true, .. });
        // A payment to itself has no recipient to wait for, and one that did not get through Tor waits for a retry.
        let way = if own_one || tor_failed || (history_catching_up && !row.settled) { None } else { payment_steps::outgoing(row, now, detailed) };
        let step = |i: usize| way.as_ref().and_then(|way| way.steps.get(i)).map(|(text, state)| crate::ui::PaymentStep { text: text.into(), state: *state }).unwrap_or_default();
        let time = op_time(row.exact_kernel_height(), row.made, matches!(row.state.as_str(), "prepared" | "finalized" | "unknown" | "awaiting_chain" | "contested" | "stopped"));
        add(time, action, row.state == "confirmed" || row.kernel_height.is_some(), OpLine {
            who: who.into(), sub: sub.into(), amount: format!("−{}", amount(left)).into(), tone,
            cancelled: row.state == "cancelled",
            block: row.exact_kernel_height().map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
            block_progress: tx_observation::block_progress(row, view.history_tip, view.k_conf, history_catching_up, russian).into(),
            seen_by: row.kernel_height.filter(|_| row.kernel_height_bound).map(crate::sync::spaced).unwrap_or_default().into(),
            contact: row.to.as_deref().and_then(|key| contact_name(&f.contacts, key)).unwrap_or_default().into(),
            kernel_excess: row.kernel_excess.as_deref().unwrap_or_default().into(),
            operation_id: row.op.as_str().into(),
            can_close_signing: row.closeable_interruption(),
            reserved: row.reserved.filter(|n| *n > 0).map(amount).unwrap_or_default().into(),
            can_return: (row.invoice && row.state == "finalized" || row.can_return_interrupted)
                && row.replaced_by.is_none()
                && row.kernel_height.is_none() && !row.kernel_history_uncovered && !history_catching_up,
            slate_id: row.slate_id.as_str().into(),
            fee: amount(row.fee).into(),
            tor_failed,
            phase: payment_diagnostics::outgoing(row, tor_failed, history_catching_up, view.signing_wait),
            has_steps: way.is_some(),
            step_1: step(0), step_2: step(1), step_3: step(2), step_4: step(3), step_5: step(4),
            steps_note: way.as_ref().map(|way| way.note.clone()).unwrap_or_default().into(),
            ..Default::default()
        });
        let card = shown_as_card(&row.op);
        if !card {
            waits.extend(wait_of(row));
        }
        if let Some(bytes) = row.kernel_history_bytes {
            waits.push(Wait::KernelHistory { op: row.op.clone(), bytes });
        }
        // signed, and the network check says it could not send: the owner is asked
        if unsent && pending_post && !card {
            waits.push(Wait::Unsent(row.op.clone()));
        }
    }
    // O67: a starting point far below the chain - a new one is offered, once it has not been made in this opening
    if let Some(gap) = crate::sync::point_gap(&view.sync)
        .filter(|gap| *gap > crate::sync::POINT_OLD && !f.point_made && view.sync.checkpoint.permits_own_point()) {
        waits.push(Wait::Point(gap));
    }
    f.direct_ops = view.sends.iter().filter(|row| row.direct).map(|row| row.op.clone()).collect();
    f.requests = view.incoming.iter().filter(|row| row.request_kept && !row.abandoned).map(|row| row.slate_id.clone()).collect();
    for row in &view.incoming {
        // its line is the line of the payment (K196)
        if own.contains(&row.slate_id) {
            continue;
        }
        // the reply made to it is kept by the wallet and can be shown again
        // Not in a block yet: the wait can be given up (a payment
        // that still comes is found by the scan all the same)
        let action = if !row.abandoned && !row.in_chain() && !row.slate_id.is_empty() {
            OpRef::Waiting { slate: row.slate_id.clone(), reply: row.reply_kept, invoice: row.invoice }
        } else if !row.abandoned && row.reply_kept { OpRef::Reply(row.slate_id.clone()) } else { OpRef::None };
        let (label, tone) = incoming_words(row, view.history_tip, view.k_conf, history_catching_up);
        // A payment a contact delivered carries the contact's name
        let sender: SharedString = row.from.as_deref().and_then(|key| contact_name(&f.contacts, key)).unwrap_or_default().into();
        let sub = if let Some(fee) = row.fee {
            format!("{label} · {}", fill(
                tr("Network fee {} GRIN", "Комиссия сети {} GRIN"),
                &[&amount(fee)],
            ))
        } else { label };
        let way = payment_steps::incoming(row, history_catching_up, detailed);
        let step = |i: usize| way.as_ref().and_then(|way| way.steps.get(i)).map(|(text, state)| crate::ui::PaymentStep { text: text.into(), state: *state }).unwrap_or_default();
        add(op_time(row.kernel_height, row.made, !row.abandoned && !row.in_chain()), action, true, OpLine {
            who: if row.orkoswap { "OrkoSwap".into() } else if sender.is_empty() { tr("Incoming", "Входящий").into() } else { sender.clone() },
            sub: sub.into(),
            amount: format!("+{}", amount(row.value)).into(),
            tone,
            cancelled: row.abandoned && !row.in_chain(),
            block: row.kernel_height.map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
            seen_by: row.found_by.filter(|_| row.kernel_height.is_none()).map(crate::sync::spaced).unwrap_or_default().into(),
            incoming: true,
            contact: sender,
            kernel_excess: row.kernel_excess.as_deref().unwrap_or_default().into(),
            slate_id: row.slate_id.as_str().into(),
            can_close_signing: row.can_close_signing && row.signature_unknown && !row.in_chain(),
            fee: row.fee.map(amount).unwrap_or_default().into(),
            phase: payment_diagnostics::incoming(row, history_catching_up),
            has_steps: way.is_some(),
            step_1: step(0), step_2: step(1), step_3: step(2),
            steps_note: way.as_ref().map(|way| way.note.as_str()).unwrap_or_default().into(),
            ..Default::default()
        });
    }
    // money that came with no record of a payment has its line too (K194)
    for row in &view.found {
        let (label, tone) = found_words(row, view.history_tip, view.k_conf, history_catching_up);
        // one a contact sent and the wallet took by itself
        let sender: SharedString = row.from.as_deref().and_then(|key| contact_name(&f.contacts, key)).unwrap_or_default().into();
        add(op_time(Some(row.height), None, false), OpRef::None, true, OpLine {
            who: if sender.is_empty() { tr("Incoming", "Входящий").into() } else { sender.clone() }, contact: sender, sub: label.into(), amount: format!("+{}", amount(row.value)).into(), tone,
            block: if row.by_search { "—".into() } else { crate::sync::spaced(row.height).into() },
            seen_by: if row.by_search { crate::sync::spaced(row.height).into() } else { SharedString::new() },
            incoming: true,
            output_commit: row.commit.as_str().into(),
            phase: payment_diagnostics::Phase::Found,
            ..Default::default()
        });
    }
    // 0.5.2B-ref: what the same words spent elsewhere (grin-wallet, another
    // copy): one line a block, so that money does not leave without a trace
    for &(height, value, outputs) in &view.spent_elsewhere {
        add(op_time(Some(height), None, false), OpRef::None, true, OpLine {
            who: tr("Spent outside GrinSight", "Потрачено вне GrinSight").into(),
            sub: fill(tr("in block {} · outputs: {}", "в блоке {} · выходов: {}"), &[&crate::sync::spaced(height), &outputs.to_string()]).into(),
            amount: format!("−{}", amount(value)).into(),
            tone: 1,
            block: crate::sync::spaced(height).into(),
            // No payment ID. A revised aggregate must close stale details.
            external_spend_key: format!("{height}:{value}:{outputs}").into(),
            phase: payment_diagnostics::Phase::External,
            incoming: false,
            ..Default::default()
        });
    }
    // What a transfer file brought. A record of the past: it waits for
    // nothing, changes no balance and has no action.
    for row in &view.past {
        let sender = row.contact.as_deref().and_then(|key| contact_name(&f.contacts, key)).unwrap_or_default();
        let who = if !sender.is_empty() { sender.clone() }
            else if row.incoming { tr("Incoming", "Входящий").to_string() }
            else if row.invoice { tr("Invoice payment", "Оплата счёта").to_string() }
            else { tr("Outgoing", "Исходящий").to_string() };
        let mark = tr("From the copy", "Из копии");
        let (sub, value) = if row.incoming { (mark.to_string(), row.value) } else {
            let fee = row.fee.unwrap_or_default();
            (format!("{mark} · {}", recipient_and_fee(row.value, fee)), row.value.saturating_add(fee))
        };
        let exact = row.height.filter(|_| !row.height_bound);
        add(op_time(row.height, None, false), OpRef::None, true, OpLine {
            who: who.into(),
            sub: sub.into(),
            amount: format!("{}{}", if row.incoming { "+" } else { "−" }, amount(value)).into(),
            tone: 1,
            block: exact.map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
            seen_by: row.height.filter(|_| row.height_bound).map(crate::sync::spaced).unwrap_or_default().into(),
            contact: sender.into(),
            kernel_excess: row.excess.as_deref().unwrap_or_default().into(),
            operation_id: row.op.as_str().into(),
            slate_id: row.slate_id.as_str().into(),
            fee: row.fee.map(amount).unwrap_or_default().into(),
            phase: payment_diagnostics::Phase::Copied,
            incoming: row.incoming,
            ..Default::default()
        });
    }
    Rows { order, details, waits }
}

pub(super) fn show(
    app: &App, f: &mut Flow, view: &View, through: u64, now: u64, history_catching_up: bool,
) -> Vec<Wait> {
    let Rows { mut order, mut details, waits } = rows(app, f, view, now, history_catching_up);
    f.history_tip = view.history_tip;
    let all = order.len();
    order.retain(|row| !hidden(row.time, through));
    app.set_ops_hidden(i32::try_from(all.saturating_sub(order.len())).unwrap_or(i32::MAX));
    // The original index breaks ties between payments in the same block.
    order.sort_unstable_by_key(|row| std::cmp::Reverse((row.time, row.index)));
    // Estimate the day using one minute per block.
    let day_of = |time: u64| -> SharedString {
        if time == u64::MAX { return tr("Under way", "В пути").into(); }
        match view.history_tip {
            Some(tip) if time <= tip => day_words(now.saturating_sub(tip.saturating_sub(time).saturating_mul(60)), now).into(),
            _ => SharedString::new(),
        }
    };
    let mut lines = Vec::with_capacity(order.len());
    let mut refs = Vec::with_capacity(order.len());
    // The journal's tiles: the last 30 days in and out, what is under way
    let (mut came, mut went, mut under_way) = (0u64, 0u64, 0i32);
    for Position { time, index, action, moved } in order {
        let Some(line) = details.get_mut(index) else { continue };
        line.day = day_of(time);
        line.cancel = action.cancels();
        line.show = action.shows();
        if !line.cancelled {
            if time == u64::MAX {
                under_way = under_way.saturating_add(1);
            } else if moved && view.history_tip.is_some_and(|tip| tip.saturating_sub(time) <= 30 * 1440) {
                let value = parse_amount(line.amount.trim_start_matches(['+', '−', '-'])).unwrap_or(0);
                if line.incoming { came = came.saturating_add(value); }
                else { went = went.saturating_add(value); }
            }
        }
        refs.push(action);
        lines.push(std::mem::take(line));
    }
    drop(details);
    app.set_ops_came(format!("+{}", amount(came)).into());
    app.set_ops_went(format!("−{}", amount(went)).into());
    app.set_ops_under_way(under_way);
    app.set_ops_tor_failed(i32::try_from(lines.iter().filter(|l| l.tor_failed).count()).unwrap_or(i32::MAX));
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for line in &lines {
        if !line.contact.is_empty() && seen.insert(line.contact.as_str()) {
            names.push(line.contact.clone());
        }
    }
    publish(app.get_op_contacts(), names, |rows| app.set_op_contacts(rows));
    // Preserve the open record across a refresh that inserts or removes rows.
    if let Ok(index) = usize::try_from(app.get_op_detail()) {
        let selected = app.get_all_ops().row_data(index);
        let next = selected.and_then(|old| lines.iter().position(|new| same_history_record(&old, new)));
        app.set_op_detail(next.and_then(|i| i.try_into().ok()).unwrap_or(-1));
    }
    if !f.tor_retries.is_empty() {
        let mut retries = std::mem::take(&mut f.tor_retries);
        for line in lines.iter_mut().filter(|l| l.tor_failed) {
            if let Some(state) = retries.remove(line.operation_id.as_str()) {
                sheets::show_tor_retry(line, Some(&state));
                f.tor_retries.insert(line.operation_id.to_string(), state);
            }
        }
    }
    mark_feed_days(&mut lines);
    // The terminal's own list: only the payments to OrkoSwap and from it
    let funding: Vec<crate::ui::FundingRow> = lines
        .iter()
        .filter(|op| op.who.as_str() == "OrkoSwap")
        .take(40)
        .map(|op| crate::ui::FundingRow {
            deposit: op.amount.starts_with('\u{2212}'),
            amount: op.amount.trim_start_matches(['\u{2212}', '+']).into(),
            state: op.sub.clone(),
            cancelled: op.cancelled,
        })
        .collect();
    // the latest few on the main screen, each with the same way back to its text
    let latest = lines.iter().take(6).map(|line| Op {
        who: line.who.clone(), sub: line.sub.clone(), amount: line.amount.clone(), tone: line.tone,
        show: line.show, cancel: line.cancel, cancelled: line.cancelled,
    }).collect();
    publish(app.get_all_ops(), lines, |rows| app.set_all_ops(rows));
    let market = app.global::<crate::ui::Marketplace>();
    publish(market.get_funding_ops(), funding, |rows| market.set_funding_ops(rows));
    // Payments with a separate card have their cancel button on that card.
    let carded: Vec<bool> = refs.iter().map(|r| match r {
        OpRef::Send(op) | OpRef::Signed { op, .. } => f.contact_cards.iter().any(|card| card.op.as_str() == op.as_str()),
        _ => false,
    }).collect();
    publish(app.get_op_carded(), carded, |rows| app.set_op_carded(rows));
    // A pending cancellation belongs to the original row.
    if f.op_rows != refs {
        app.global::<crate::ui::OpCancel>().set_asked(-1);
        f.op_rows = refs;
    }
    publish(app.get_ops(), latest, |rows| app.set_ops(rows));
    waits
}

#[test]
fn reserve_stays_with_its_operation_and_disappears_on_release() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let mut flow = Flow::default();
    let mut view = View::default();
    let held = SendRow { op: "a".into(), amount: 100, fee: 2, state: "prepared".into(), reserved: Some(1_000_000_000), ..Default::default() };
    let other = SendRow { op: "b".into(), reserved: None, ..held.clone() };
    view.sends = vec![held.clone(), other.clone()];
    show(&app, &mut flow, &view, 0, 0, false);
    let reserve = |key: &str| app.get_all_ops().iter().find(|r| r.operation_id == key).map(|r| r.reserved.to_string());
    assert_eq!(reserve("a"), Some(amount(1_000_000_000)));
    assert_eq!(reserve("b"), Some(String::new()));
    view.sends = vec![other, SendRow { state: "cancelled".into(), reserved: Some(0), ..held }];
    show(&app, &mut flow, &view, 0, 0, false);
    assert_eq!(reserve("a"), Some(String::new()));
    Ok(())
}

/// The owner's complaint of 31.12.2026: with every new block the payments of
/// long ago turned "preliminary" and back.
#[test]
fn a_block_on_its_way_in_changes_no_line_of_a_settled_payment() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let mut flow = Flow::default();
    // the same wallet at the tip, and a moment later with a block to check
    let snapshot = |at_tip: bool| {
        let (status, rule) = if at_tip { ("confirmed", "S8") } else { ("preliminary", "S2") };
        let (state, proof) = if at_tip { ("confirmed", json!(17)) } else { ("finalized", Value::Null) };
        View {
            incoming: vec![
                IncomingRow::read(&json!({"slate_id":"in", "amount":"4", "kernel_height":90, "status":status, "status_rule":rule, "settled":true, "reply_kept":true})),
                // its own block passed while the wallet was away
                IncomingRow::read(&json!({"slate_id":"late", "amount":"5", "found_by_height":80, "found_settled":at_tip, "status":"not_confirmed", "settled":true})),
            ],
            sends: vec![
                SendRow::read(&json!({"op":"old", "slate_id":"1", "amount":"6", "fee":"1", "signed":true, "state":state, "kernel_height":proof,
                    "kernel_from_history":at_tip, "proved_height":17, "settled":true})),
                SendRow::read(&json!({"op":"new", "slate_id":"2", "amount":"7", "fee":"1", "signed":true, "state":"confirmed", "kernel_height":95, "settled":true})),
            ],
            found: vec![FoundRow::read(&json!({"commit":"c", "amount":"8", "height":70, "settled":true, "automatic":true}))],
            history_tip: Some(120), k_conf: 10, ..View::default()
        }
    };
    show(&app, &mut flow, &snapshot(true), 0, 1_700_000_000, false);
    let (all, latest) = (app.get_all_ops(), app.get_ops());
    assert_eq!(all.row_count(), 5);
    assert!(all.iter().filter(|line| line.incoming).all(|line| line.tone == shade(fly_ui_rules::payment::Tone::Good)));
    for catching_up in [false, true] {
        show(&app, &mut flow, &snapshot(false), 0, 1_700_000_000, catching_up);
        for (was, is) in all.iter().zip(app.get_all_ops().iter()) { assert_eq!(is, was, "catching up: {catching_up}"); }
        assert!(all == app.get_all_ops() && latest == app.get_ops(), "nothing is drawn anew");
    }
    Ok(())
}

#[test]
fn unchanged_feed_keeps_models_and_changed_rows_replace_only_affected_lists() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let mut flow = Flow::default();
    let market = app.global::<crate::ui::Marketplace>();
    let mut poll = |id: &str, value| {
        let view = View {
            incoming: vec![IncomingRow {
                slate_id: id.into(), value, orkoswap: true, kernel_height: Some(10),
                status: "confirmed".into(), ..IncomingRow::default()
            }],
            history_tip: Some(40), k_conf: 10, ..View::default()
        };
        show(&app, &mut flow, &view, 0, 1_700_000_000, false)
    };
    poll("a", 4);
    let first = app.get_all_ops();
    let latest = app.get_ops();
    let funding = market.get_funding_ops();
    let carded = app.get_op_carded();
    assert_eq!((first.row_count(), latest.row_count(), funding.row_count(), carded.row_count()), (1, 1, 1, 1));
    app.set_op_detail(0);
    poll("a", 4);
    assert!(first == app.get_all_ops() && latest == app.get_ops());
    assert!(funding == market.get_funding_ops() && carded == app.get_op_carded());
    assert_eq!(app.get_op_detail(), 0);

    poll("b", 4);
    assert!(first != app.get_all_ops() && latest == app.get_ops());
    assert_eq!(app.get_op_detail(), -1);
    assert!(funding == market.get_funding_ops());
    poll("b", 8);
    assert!(latest != app.get_ops() && funding != market.get_funding_ops());
    assert!(carded == app.get_op_carded());
    Ok(())
}

/// "Sent in 30 days" counts what left the wallet: an invoice payment taken
/// back, or a reserve let go, keeps its line but not its amount.
#[test]
fn a_payment_that_never_left_is_not_counted_as_sent() -> crate::checked::TestResult {
    use crate::checked::Checked;
    crate::keys_tests::window().checked()?;
    let app = App::new().checked()?;
    let mut flow = Flow::default();
    let sent = SendRow { op: "sent".into(), slate_id: "1".into(), amount: 7_000_000_000, fee: 20_000_000,
        state: "confirmed".into(), made: Some(95), kernel_height: Some(96), ..Default::default() };
    let returned = SendRow { op: "invoice".into(), slate_id: "2".into(), amount: 50_000_000_000, fee: 20_000_000,
        invoice: true, state: "dead".into(), made: Some(90), ..Default::default() };
    let back = SendRow { op: "back".into(), slate_id: "3".into(), amount: 49_000_000_000, fee: 20_000_000,
        replaces: Some("invoice".into()), state: "confirmed".into(), made: Some(91), kernel_height: Some(92), ..Default::default() };
    let released = SendRow { op: "let go".into(), slate_id: "4".into(), amount: 3_000_000_000, fee: 20_000_000,
        state: "released".into(), made: Some(93), ..Default::default() };
    let own = IncomingRow { slate_id: "3".into(), value: 49_000_000_000, kernel_height: Some(92),
        status: "confirmed".into(), ..Default::default() };
    let view = View { sends: vec![sent, returned, back, released], incoming: vec![own],
        history_tip: Some(100), k_conf: 10, ..View::default() };
    show(&app, &mut flow, &view, 0, 1_700_000_000, false);
    assert_eq!(app.get_all_ops().row_count(), 4, "every payment keeps its line");
    // the payment with its fee, and only the fee of the return to itself
    assert_eq!(app.get_ops_went().as_str(), format!("−{}", amount(7_040_000_000)));
    assert_eq!(app.get_ops_under_way(), 0);
    Ok(())
}
