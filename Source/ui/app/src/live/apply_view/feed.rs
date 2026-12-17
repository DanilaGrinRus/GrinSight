//! The lines of the payments: made from one `View`, then put in order and shown.

use super::*;

/// The lines before they are put in order: the same index is the same payment in each list.
pub(super) struct Rows {
    pub(super) ops: Vec<Op>,
    pub(super) refs: Vec<OpRef>,
    pub(super) times: Vec<u64>,
    pub(super) details: Vec<OpLine>,
    pub(super) waits: Vec<Wait>,
    pub(super) contact_cards: Vec<crate::ui::ContactPayment>,
}

pub(super) fn rows(app: &App, f: &mut Flow, view: &View, now: u64, history_catching_up: bool) -> Rows {
    let mut ops = Vec::new();
    let mut refs: Vec<OpRef> = Vec::new();
    let mut times: Vec<u64> = Vec::new();
    let mut details = Vec::new();
    let mut waits = Vec::new();
    f.expired_contacts = view.sends.iter().filter(|row| row.state == "prepared" && row.session_expired)
        .filter_map(|row| Some((row.op.clone(), (row.to.clone()?, row.amount)))).collect();
    let contact_cards = contact_payment::cards(f, &view, now);
    if f.contact_cards != contact_cards {
        f.contact_cards.clone_from(&contact_cards);
        app.set_contact_payments(model(contact_cards.clone()));
    }
    let shown_as_card = |op: &str| contact_cards.iter().any(|card| card.op == op);
    let unsent = !view.sync.tor_off && crate::sync::not_sent(&view.sync).is_some();
    let own = to_self(&view.sends, &view.incoming);
    let russian = app.global::<crate::ui::Settings>().get_language() == "ru";
    for row in &view.sends {
        let (sub, tone) = outgoing_caption(row, view.history_tip);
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
            sub.to_string()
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
        ops.push(Op { who: who.into(), sub: sub.into(), amount: format!("−{}", amount(left)).into(), tone,
            show: false, cancel: false, cancelled: row.state == "cancelled" });
        times.push(op_time(row.exact_kernel_height(), row.made, matches!(row.state.as_str(), "prepared" | "finalized" | "unknown" | "awaiting_chain" | "contested")));
        details.push(OpLine {
            block: row.exact_kernel_height().map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
            block_progress: tx_observation::block_progress(row, view.history_tip, view.k_conf, history_catching_up, russian).into(),
            seen_by: row.kernel_height.filter(|_| row.kernel_height_bound).map(crate::sync::spaced).unwrap_or_default().into(),
            contact: row.to.as_deref().and_then(|key| contact_name(&f.contacts, key)).unwrap_or_default().into(),
            kernel_excess: row.kernel_excess.as_deref().unwrap_or_default().into(),
            operation_id: row.op.as_str().into(),
            can_close_signing: row.can_close_signing && row.state == "unknown" && row.kernel_height.is_none(),
            can_return: (row.invoice && row.state == "finalized" || row.can_return_interrupted)
                && row.replaced_by.is_none()
                && row.kernel_height.is_none() && !row.kernel_history_uncovered && !history_catching_up,
            slate_id: row.slate_id.as_str().into(),
            fee: amount(row.fee).into(),
            tor_failed,
            phase: payment_diagnostics::outgoing(row, tor_failed, history_catching_up, view.signing_wait),
            ..Default::default()
        });
        // the text of a payment that still waits for its reply can be shown again
        // O55: every payment that is not signed can be opened from its
        // line and cancelled there - one sent to a contact too
        refs.push(action);
        if !shown_as_card(&row.op) {
            waits.extend(wait_of(row));
        }
        if let Some(bytes) = row.kernel_history_bytes {
            waits.push(Wait::KernelHistory { op: row.op.clone(), bytes });
        }
        // signed, and the network check says it could not send: the owner is asked
        if unsent && matches!(outgoing_action(row), OpRef::Signed { waiting: true, .. }) && !shown_as_card(&row.op) {
            waits.push(Wait::Unsent(row.op.clone()));
        }
    }
    // O67: a starting point far below the chain - a new one is offered, once it has not been made in this opening
    if let Some(gap) = crate::sync::point_gap(&view.sync)
        .filter(|gap| *gap > crate::sync::POINT_OLD && f.point_made.is_none() && view.sync.checkpoint.permits_own_point()) {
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
        // 0.5.2B: not in a block yet: the wait can be given up (a payment
        // that still comes is found by the scan all the same)
        refs.push(if !row.abandoned && row.kernel_height.is_none() && !row.slate_id.is_empty() {
            OpRef::Waiting { slate: row.slate_id.clone(), reply: row.reply_kept, invoice: row.invoice }
        } else if !row.abandoned && row.reply_kept { OpRef::Reply(row.slate_id.clone()) } else { OpRef::None });
        let (label, tone) = incoming_words(row, view.history_tip, view.k_conf, history_catching_up);
        // 0.5.0: a payment a contact delivered carries the contact's name
        let sender = row.from.as_deref().and_then(|key| contact_name(&f.contacts, key)).filter(|name| !name.is_empty());
        ops.push(Op {
            who: if row.orkoswap { "OrkoSwap".to_string() } else { sender.clone().unwrap_or_else(|| tr("Incoming", "Входящий").to_string()) }.into(),
            sub: row.fee.map_or(label.clone(), |fee| format!("{label} · {}", fill(
                tr("Network fee {} GRIN", "Комиссия сети {} GRIN"),
                &[&amount(fee)],
            ))).into(),
            amount: format!("+{}", amount(row.value)).into(),
            tone,
            show: false,
            cancel: false, cancelled: row.abandoned && row.kernel_height.is_none(),
        });
        times.push(op_time(row.kernel_height, row.made, !row.abandoned));
        details.push(OpLine {
            block: row.kernel_height.map_or_else(|| "—".to_string(), crate::sync::spaced).into(),
            incoming: true,
            contact: sender.unwrap_or_default().into(),
            kernel_excess: row.kernel_excess.as_deref().unwrap_or_default().into(),
            slate_id: row.slate_id.as_str().into(),
            can_close_signing: row.can_close_signing && row.signature_unknown && row.kernel_height.is_none(),
            fee: row.fee.map(amount).unwrap_or_default().into(),
            phase: payment_diagnostics::incoming(row, history_catching_up),
            ..Default::default()
        });
    }
    // money that came with no record of a payment has its line too (K194)
    for row in &view.found {
        refs.push(OpRef::None);
        let (label, tone) = found_words(row, view.history_tip, view.k_conf, history_catching_up);
        ops.push(Op { who: tr("Incoming", "Входящий").into(), sub: label.into(), amount: format!("+{}", amount(row.value)).into(), tone, show: false, cancel: false, cancelled: false });
        times.push(op_time(Some(row.height), None, false));
        details.push(OpLine {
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
        refs.push(OpRef::None);
        ops.push(Op {
            who: tr("Spent outside GrinSight", "Потрачено вне GrinSight").into(),
            sub: fill(tr("in block {} · outputs: {}", "в блоке {} · выходов: {}"), &[&crate::sync::spaced(height), &outputs.to_string()]).into(),
            amount: format!("−{}", amount(value)).into(),
            tone: 1,
            show: false,
            cancel: false,
            cancelled: false,
        });
        times.push(op_time(Some(height), None, false));
        // One aggregate per block, without a slate, kernel or payment ID.
        // Include the raw totals so a revised aggregate closes stale details.
        details.push(OpLine {
            block: crate::sync::spaced(height).into(),
            external_spend_key: format!("{height}:{value}:{outputs}").into(),
            phase: payment_diagnostics::Phase::External,
            incoming: false,
            ..Default::default()
        });
    }
    Rows { ops, refs, times, details, waits, contact_cards }
}

pub(super) fn show(app: &App, f: &mut Flow, view: &View, through: u64, ops: Vec<Op>, refs: Vec<OpRef>, times: Vec<u64>, details: Vec<OpLine>, contact_cards: &[crate::ui::ContactPayment]) {
    f.history_tip = view.history_tip;
    // the newest on top, whatever kind it is (O49)
    let mut order: Vec<usize> = (0..ops.len()).collect();
    order.sort_by(|a, b| times.get(*b).cmp(&times.get(*a)).then(b.cmp(a)));
    // what the owner hid in this window is left out of both lists (O50)
    let all = order.len();
    order.retain(|at| times.get(*at).is_some_and(|time| !hidden(*time, through)));
    app.set_ops_hidden(i32::try_from(all.saturating_sub(order.len())).unwrap_or(i32::MAX));
    let ops: Vec<Op> = order.iter().filter_map(|at| ops.get(*at).cloned()).collect();
    let refs: Vec<OpRef> = order.iter().filter_map(|at| refs.get(*at).cloned()).collect();
    // 0.5.2B: the day of each line, from its block (a minute a block back from now)
    let now = unix_now();
    let day_of = |time: u64| -> SharedString {
        if time == u64::MAX { return tr("Under way", "В пути").into(); }
        match view.history_tip {
            Some(tip) if time <= tip => day_words(now.saturating_sub(tip.saturating_sub(time).saturating_mul(60)), now).into(),
            _ => SharedString::new(),
        }
    };
    let days: Vec<SharedString> = order.iter().map(|&at| times.get(at).map_or_else(SharedString::new, |t| day_of(*t))).collect();
    let mut lines: Vec<_> = order.iter().filter_map(|&at| details.get(at).cloned()).zip(&ops).zip(&refs).zip(&days)
        .map(|(((line, op), reference), day)| OpLine {
            day: day.clone(),
            who: op.who.clone(),
            sub: op.sub.clone(),
            tone: op.tone,
            cancelled: op.cancelled,
            cancel: reference.cancels(),
            show: reference.shows(),
            ..line
        }.with_feed_amount(op.amount.clone()))
        .collect();
    // 0.5.3B: the journal's tiles: the last 30 days in and out, what is under way
    let (mut came, mut went, mut under_way) = (0u64, 0u64, 0i32);
    for (line, &at) in lines.iter().zip(&order) {
        if line.cancelled { continue; }
        let time = times.get(at).copied().unwrap_or(0);
        if time == u64::MAX { under_way = under_way.saturating_add(1); continue; }
        let recent = view.history_tip.is_some_and(|tip| tip.saturating_sub(time) <= 30 * 1440);
        let value = parse_amount(line.amount.trim_start_matches(['+', '−', '-'])).unwrap_or(0);
        if recent && line.incoming { came = came.saturating_add(value); }
        if recent && !line.incoming { went = went.saturating_add(value); }
    }
    app.set_ops_came(format!("+{}", amount(came)).into());
    app.set_ops_went(format!("−{}", amount(went)).into());
    app.set_ops_under_way(under_way);
    app.set_ops_tor_failed(i32::try_from(lines.iter().filter(|l| l.tor_failed).count()).unwrap_or(i32::MAX));
    let mut names: Vec<SharedString> = Vec::new();
    for line in &lines {
        if !line.contact.is_empty() && !names.contains(&line.contact) {
            names.push(line.contact.clone());
        }
    }
    app.set_op_contacts(model(names));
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
    app.set_all_ops(model(lines));
    // 0.5.2: the terminal's own list: only the payments to OrkoSwap and from it
    let funding: Vec<crate::ui::FundingRow> = ops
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
    app.global::<crate::ui::Marketplace>().set_funding_ops(model(funding));
    // the latest few on the main screen, each with the same way back to its text
    let latest: Vec<Op> = ops.iter().zip(refs.iter()).take(6).map(|(o, r)| Op { show: r.shows(), cancel: r.cancels(), ..o.clone() }).collect();
    // 0.5.0: a payment with a card of its own on the main screen is stopped from the card, not from its line too
    let carded: Vec<bool> = refs.iter().map(|r| match r {
        OpRef::Send(op) | OpRef::Signed { op, .. } => contact_cards.iter().any(|card| card.op.as_str() == op.as_str()),
        _ => false,
    }).collect();
    app.set_op_carded(model(carded));
    // a question about one line is not carried over to another line that took its place
    if f.op_rows != refs {
        app.global::<crate::ui::OpCancel>().set_asked(-1);
    }
    f.op_rows = refs;
    app.set_ops(model(latest));
}
