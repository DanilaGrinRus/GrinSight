//! Puts one `View` into the window, and the notifications the host sent since the last one.

use super::*;

// Keep the original indices for details/retry, even when the first row
// of a day is hidden by the incoming/outgoing filter.
pub(super) fn mark_feed_days(lines: &mut [OpLine]) {
    let mut previous = [SharedString::new(), SharedString::new()];
    for line in lines {
        let last = &mut previous[usize::from(line.incoming)];
        line.continues_day = !line.day.is_empty() && *last == line.day;
        *last = line.day.clone();
    }
}

/// The journal's own filter, as `seen` of `OpsPage` has it (pages.slint).
fn journal_shows(line: &OpLine, filter: i32, who: &str, query: &str) -> bool {
    let kind = match filter {
        0 => true,
        1 => line.incoming,
        2 => !line.incoming,
        3 => line.cancelled,
        4 => !line.contact.is_empty() && line.contact == who,
        _ => false,
    };
    kind && (query.is_empty() || format!("{} {} {} {} {}", line.who, line.sub, line.amount, line.block, line.contact)
        .to_lowercase().contains(query.trim().to_lowercase().as_str()))
}

/// Audit 30 A1: whether no earlier line of the day of line `at` is seen
/// under the journal's filter, so that this line names the day. The lines
/// of one day stand together.
pub(super) fn heads_journal_day(lines: &slint::ModelRc<OpLine>, at: usize, filter: i32, who: &str, query: &str) -> bool {
    let Some(line) = lines.row_data(at) else { return false };
    (0..at).rev().map_while(|i| lines.row_data(i).filter(|earlier| earlier.day == line.day))
        .all(|earlier| !journal_shows(&earlier, filter, who, query))
}

fn visible_amount(available: u64, at_tip: bool, searching: bool) -> bool {
    available != 0 || (at_tip && !searching)
}

#[test]
fn checkpoint_unknown_balance_is_not_a_verified_zero() {
    assert!(!visible_amount(0, false, false));
    assert!(!visible_amount(0, true, true));
    assert!(visible_amount(0, true, false));
    assert!(visible_amount(7, false, true)); // previous amount, with a height
}

pub(super) fn apply(app: &App, view: View) {
    apply_with_history_cutoff(app, view, crate::history_hidden());
}

// One consistent visibility boundary for every row in this snapshot.
pub(super) fn apply_with_history_cutoff(app: &App, mut view: View, through: u64) {
    chat_requests::apply_poll(app, view.chat_requests.take());
    if view.history_loaded {
        expire_signed_notice(app, Instant::now(), &view.incoming);
    }
    if !view.contacts_known {
        view.contacts = with(|f| f.contacts.clone());
    }
    with(|f| HistoryCache::update(&mut f.history_cache, &mut view));
    app.set_history_stale(!view.history_loaded);
    if let Some(status) = view.connection.clone() {
        connection::update(app, status);
    }
    view.sync.legacy_bridges_unreadable = connection::bridge_import_warning();
    with(|f| steady_chain(&mut f.chain_seen, &mut view.sync, Instant::now()));
    let coming = with(|f| {
        let now = Instant::now();
        let coming = new_block(&mut f.tip_seen, &view.sync, now);
        f.block_coming = calm_block(coming, view.signing_wait, settling(&f.tip_seen, &view.sync, now));
        f.block_coming
    });
    app.set_signing_wait(view.signing_wait.words().into());
    // the wallet waits for the block; the owner need not
    app.set_signing_soon(coming && view.signing_wait != SigningWait::Ready);
    if let Some(deferred) = with(|f| f.deferred.clone()) {
        let sheet = app.get_sheet();
        if !with(|f| deferred.stands(sheet, f.send.as_ref(), f.invoice.as_ref())) {
            // another window, or the same window about another payment: nothing was agreed for it
            drop_deferred();
        } else if !with(|f| f.deferred_at.is_some_and(|given| given.fresh(Given::now()))) {
            // the same payment in the same window, but longer ago than the owner was told it would take
            drop_deferred();
            sheet_error(app, tr("The block took longer than expected, so nothing was signed. Agree again.", "Блок шёл дольше обычного, поэтому ничего не подписано. Подтвердите ещё раз."));
        } else if view.signing_wait == SigningWait::Ready {
            // taken before the wallet is asked, so a second look at the chain finds nothing to do again
            drop_deferred();
            app.set_sheet_busy(false);
            match deferred {
                Deferred::Sign { op, direct } => {
                    // the payment agreed to, by its own identity
                    if let Some(flow) = with(|f| f.send.clone()).filter(|shown| shown.op == op) {
                        sign_payment(app, flow, direct);
                    }
                }
                Deferred::Pay(flow) => pay_invoice(app, flow, false),
            }
        } else if !app.get_signing_soon() {
            // it is more than a block, or another reason: the window says what the wallet waits for
            drop_deferred();
            app.set_sheet_busy(false);
        }
    }
    if view.signing_wait == SigningWait::Ready && app.get_sheet() == 10 && !app.get_sheet_busy() {
        if let Some(invoice) = with(|f| f.invoice_pending.clone()) {
            open_invoice(app, invoice);
        }
    }
    if app.get_sheet() == 3 {
        let signing = with(|f| f.send.as_ref().map(|flow| flow.op.clone()));
        if let Some(row) = view.sends.iter().find(|row| Some(&row.op) == signing.as_ref()) {
            app.set_sign_can_cancel(row.state == "prepared" && !row.locked && !row.session_expired);
        }
    }
    if let Some(shared) = view.storage_shared {
        app.set_storage_shared(shared);
    }
    if let Some(short) = view.short_password {
        app.set_short_password(short);
    }
    glaux::show(app, view.glaux.as_ref());
    tor_step(app, &view);
    app.set_network(match view.testnet { Some(true) => "TESTNET", Some(false) => "MAINNET", None => tr("NETWORK UNKNOWN", "СЕТЬ НЕ ОПРЕДЕЛЕНА") }.into());
    // Use the same evidence as the connection centre. An old wallet snapshot
    // can still say at_tip while the chain process is unavailable or restarting.
    let current_balance = view.sync.verified_sync();
    // Only hide the amount. Keep the search indicator, holds and reservations.
    let visible_balance = view.balance.filter(|&(n, _, _, partial)| visible_amount(n, current_balance, partial));
    if let Some((spendable, reserved, immature, incomplete)) = visible_balance {
        app.set_balance(amount(spendable).into());
        let mut note = fill(tr("spendable · reserved {} · maturing {}", "можно тратить · в резерве {} · созревает {}"), &[&amount(reserved), &amount(immature)]);
        if !current_balance {
            let height = view.sync.wallet_height.map(|h| h.to_string()).unwrap_or_else(|| "—".into());
            note = fill(tr("Last recorded at block {} · reserved {} · maturing {}",
                           "По данным на блоке {} · в резерве {} · созревает {}"),
                        &[&height, &amount(reserved), &amount(immature)]);
        }
        if incomplete {
            note.push_str(tr(" · the search for your money is still running", " · поиск ваших денег ещё идёт"));
        }
        app.set_balance_note(note.into());
        with(|f| f.spendable = spendable);
    } else {
        app.set_balance("—".into());
        app.set_balance_note(tr("Balance unavailable", "Баланс недоступен").into());
        with(|f| f.spendable = 0);
    }
    show_money(app, visible_balance.map(|(spendable, reserved, immature, incomplete)| (spendable, reserved, immature, view.kept, incomplete)));
    // A zero balance can be hidden while discovery runs. Its progress belongs
    // to the current snapshot, independently of the amount we can display.
    let searching = matches!(view.balance, Some((_, _, _, true)));
    app.global::<crate::ui::Money>().set_searching(searching);
    // money that is the wallet's and cannot be spent now is said in a line of its own
    let held = view.balance.map(|(_, reserved, immature, _)| held_line(reserved, immature, view.kept)).unwrap_or_default();
    let changed = with(|f| {
        let before = f.picked.len();
        // what is gone or held meanwhile is not chosen any more
        f.picked.retain(|commit| view.outputs.iter().any(|o| &o.commit == commit && o.state == "spendable"));
        let marks_changed = view.outputs.iter().any(|o| {
            f.picked.contains(&o.commit)
                && !f.outputs.iter().any(|old| old.commit == o.commit && old.kept == o.kept)
        });
        f.outputs = view.outputs.clone();
        f.standard_ready = view.standard_ready;
        f.picked.len() != before || marks_changed
    });
    if changed {
        app.set_spend_kept(false);
    }
    show_outputs(app);
    app.set_incoming(held.into());
    let (groups, full): (Vec<SharedString>, String) = match view.address.as_deref().map(address) {
        Some(Ok(a)) => (a.groups.iter().cloned().map(SharedString::from).collect(), a.full),
        _ => (vec![tr("address unavailable", "адрес недоступен").into()], String::new()),
    };
    app.set_address_groups(model(groups));
    app.set_address_full(full.clone().into());
    app.set_phrase_label(tr("Message key", "Ключ Nostr").into());
    app.set_identity_made(view.npub.is_some());
    app.set_phrase(view.npub.as_deref().map(|n| foreign_line(n, 80).text).unwrap_or_else(|| tr("not made", "не создан").into()).into());
    let chain = view.sync.state.as_deref().map(|state| (state, view.sync.wallet_height, view.sync.selected_height));
    let chain = chain.filter(|(state, _, _)| *state != "at_tip" || (view.balance.is_some() && current_balance));
    let (chip, calm, line) = chain_chip(chain, view.sync.chain.configured, searching, coming);
    // NEW BLOCK can keep the progress gauge calm. It cannot certify readiness.
    let good = calm && current_balance;
    let (time, clock, timing) = with(|f| {
        let opened = *f.opened_at.get_or_insert_with(Instant::now);
        let since = opened.elapsed().as_secs();
        let (time, took) = opening_time(good, since, f.synced_after);
        f.synced_after = took;
        (time, span_words(took.unwrap_or(since)), took.is_none())
    });
    let gauge_ui = app.global::<crate::ui::Gauge>();
    gauge_ui.set_clock(clock.into());
    gauge_ui.set_timing(timing);
    gauge_ui.set_at_tip(good);
    app.set_verified_chip(chip.into());
    let scale = chain.and_then(|(state, wallet, selected)| {
        let at = wallet?;
        let tip = if state == "at_tip" { at.max(selected.unwrap_or(at)) } else { selected? };
        let start = with(|f| *f.gauge_start.get_or_insert(at));
        Some(gauge(start, at, tip))
    });
    show_gauge(app, scale, calm);
    checkpoint::show_status(app, &view.sync.checkpoint);
    app.set_verified_good(good);
    app.set_verified(format!("{line} · {time}").into());
    let settings = app.global::<crate::ui::Settings>();
    if view.sync.answered {
        settings.set_direct_chat(view.sync.direct_chat);
        settings.set_chat_proxy(view.transport_proxy.as_str().into());
        settings.set_payments_without_tor(view.sync.payments_without_tor);
        app.set_contact_transport_starting(view.sync.transport.configured
            && matches!(view.sync.transport.phase.as_str(), "starting" | "down"));
    }
    settings.set_host_non_tor(view.sync.socks_chat || view.sync.direct_chat);
    settings.set_active_payment_route(crate::sync::non_tor_payment_route(&view.sync).into());
    app.set_link_good(view.transport_ready);
    app.set_contact_tor_wait(view.sync.tor_delivery_failed()
        || (view.sync.answered && !view.sync.tor_off && !view.sync.nostr_off
            && !view.sync.direct_chat && !view.sync.socks_chat && view.sync.transport.phase == "starting"
            && !matches!(view.sync.onion.phase.as_str(), "up" | "listening")));
    let mut troubles = crate::sync::troubles(&view.sync);
    if connection::explicitly_offline() {
        troubles.push(crate::sync::Trouble { kind: crate::sync::Kind::OfflineConnection, detail: String::new() });
    }
    if connection::relay_fallback() {
        troubles.push(crate::sync::Trouble { kind: crate::sync::Kind::RelayProbeFallback, detail: String::new() });
    }
    let (journal, fresh) = with(|f| {
        f.journal.note_observed(unix_now(), &troubles, &view.sync);
        let fresh = f.journal.take_fresh();
        (f.journal.clone(), fresh)
    });
    // 0.5.1G: each trouble that began goes to Logs once, with its own words
    for trouble in fresh {
        let (title, _) = crate::sync::words(trouble.kind);
        let text = if trouble.detail.is_empty() { title.to_string() } else { format!("{title}: {}", trouble.detail) };
        crate::event_log::note(app, tr("Connection and sync", "Связь и синхронизация"), &text);
    }
    crate::show_sync(app, &view.sync, &journal);
    // 0.5.3B: once Tor works, WebTunnel bridges are put by for the day it is blocked
    if app.global::<crate::ui::Lamps>().get_tor_tone() == 1 {
        connection::tor_came_up(app);
    }
    slow_tor(app, !view.sync.tor_off && connection::snowflake_in_use());
    if view.sync.nostr_off && app.global::<crate::ui::Glaux>().get_enabled()
        && app.global::<crate::ui::Glaux>().get_route() == "direct" {
        app.set_tor_line(tr("Nostr is off. GlauxMail contacts use a direct connection.", "Nostr выключен. Связь с контактами GlauxMail идёт напрямую.").into());
    }
    if view.k_conf > 0 {
        app.set_confirmations(i32::try_from(view.k_conf).unwrap_or(i32::MAX));
    }
    app.set_gather(crate::gather());
    app.set_point_hint(crate::sync::point_hint(crate::sync::point_gap(&view.sync)).into());
    // O60: a doubt about Tor is said in the window to sign - unless the
    // owner already agreed that everything goes directly when Tor fails
    let tor_doubt = crate::sync::tor_doubt(&view.sync);
    let signing_doubt = if crate::direct() { None } else { tor_doubt };
    app.set_sign_tor_doubt(signing_doubt.map(sign_doubt_words).unwrap_or_default().into());
    app.set_sign_bridges_offered(tor_doubt.is_some() && connection::available());
    // where the files are (O40): the folder of the profile, and the guards;
    // both are this program's own words and are shown whole, to be copied
    app.set_files_path(own_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default().into());
    app.set_guard_path(view.guard_dir.clone().into());
    // a change that is on its way is not painted over by an older answer
    if !with(|f| f.auto_pending) {
        show_auto(app, view.auto_on);
    }
    let now = unix_now();
    // 0.5.3: the lines of payments follow the chain line of the instrument
    // panel. A block on its way in (`coming`: one or two blocks behind just
    // after the tip) is not "catching up", and a round whose history could not
    // be read keeps what the lines said before: otherwise every received
    // payment turned grey and back again with each block.
    let history_catching_up = with(|f| {
        if view.history_loaded {
            f.history_catching_up = !view.history_at_tip.unwrap_or(view.sync.state.as_deref() == Some("at_tip")) && !coming;
        }
        f.history_catching_up
    });
    let mut payments = plaques(&view.sends, view.history_tip, now);
    received_plaques(&mut payments, &view.received, &view.incoming, view.history_tip, view.k_conf, history_catching_up, now);
    // A cached history keeps the row visible, but cannot certify an ask as paid.
    if !view.history_loaded || history_catching_up {
        for row in payments.values_mut().flatten() { row.confirmed = false; }
    }
    with(|f| keep_chat_positions(&mut payments, &f.plaques));
    if let Some((key, lines)) = &view.chat {
        let open = with(|f| f.chat.as_deref() == Some(key.as_str()));
        if open {
            let pays = payments.get(key).map(Vec::as_slice).unwrap_or_default();
            let glaux = view.contacts.iter().any(|c| c.key == *key && c.glaux);
            app.set_chat_lines(model(chat_view(lines, pays, now, glaux)));
            pending_read(&app.global::<crate::ui::ChatRead>(), key, view.chat_received);
        }
    }
    let mut fresh_unread: Option<Vec<(String, String, i32, String)>> = None;
    with(|f| {
        f.testnet = view.testnet;
        f.my_address = full;
        if let Ok(index) = usize::try_from(app.get_send_to()) {
            // A refresh must not silently change the proof address or
            // turn a reviewed contact payment into a manual payment.
            fn destination(c: &ContactRec) -> (&str, Option<&str>, bool, bool, glaux::Route) {
                (&c.key, c.address.as_deref(), c.glaux, c.needs_signed_invite, c.glaux_route)
            }
            if app.get_sheet() == 1
                && f.contacts.get(index).map(destination) != view.contacts.get(index).map(destination)
            {
                app.set_send_to(-1);
                app.set_send_amount(SharedString::new());
                app.set_send_quote_ready(false);
                if !app.get_sheet_busy() {
                    app.set_sheet_error(tr("Choose the original contact to send this payment again.", "Чтобы отправить платёж заново, выберите того же получателя.").into());
                }
            }
        }
        if view.contacts_known {
            // Confirmations carry a list index. Never transfer one to a
            // different contact after imports, removals or reordering.
            let replaced = |index: i32| usize::try_from(index).is_ok_and(|i| {
                f.contacts.get(i).is_none_or(|old| view.contacts.get(i).is_none_or(|new| new.key != old.key))
            });
            if replaced(app.get_menu_for()) { app.set_menu_for(-1); }
            if replaced(app.get_remove_asking()) { app.set_remove_asking(-1); }
            if replaced(app.get_clear_asking()) {
                app.set_clear_asking(-1);
                app.set_clear_notify(false);
            }
            f.phrase_checks.reconcile(&f.contacts, &view.contacts,
                app.get_nostr_on() && contact_phrase::has_self_details(app), Instant::now());
        }
        f.contacts = view.contacts.clone();
        if app.get_sheet() == 6 {
            let stored = app.get_contact_stored_address();
            let editing = f.contacts.iter().find(|c| f.edit_key.as_deref() == Some(c.key.as_str())
                && c.address.as_deref().unwrap_or_default() == stored.as_str());
            contact_phrase::show_editor(app, editing, &f.phrase_checks);
        }
        if let Some(c) = f.chat.as_ref().and_then(|key| f.contacts.iter().find(|c| &c.key == key)) {
            let ready = glaux::can_chat(app, c);
            app.set_chat_can_write(ready);
            app.set_chat_note(name_note(c, ready).into());
        }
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
        // what waits at the wallet's address is what the wallet says waits
        // there now: a payment whose sender gave up is gone from the list
        f.onion = view.sync.onion.configured;
        app.set_tor_address(f.onion);
        let now = chat::unix_now();
        f.incoming.retain(|i| i.active_at(now) && (tor_ask(&i.id).is_none() || view.onion_asks.iter().any(|(id, _)| id == &i.id)));
        for (id, slate) in &view.onion_asks {
            if !f.incoming.iter().any(|i| &i.id == id) && f.incoming.len() < 16 {
                f.incoming.push(Incoming { id: id.clone(), slate: slate.clone(), from: String::new(), expires_at: None });
            }
        }
        waits.extend(f.incoming.iter().cloned().map(Wait::Incoming));
        let rows: Vec<Waiting> = waits
            .iter()
            .map(|w| match w {
                Wait::Sign(op) => {
                    let row = view.sends.iter().find(|s| &s.op == op);
                    let who = row.map_or_else(|| tr("Recipient", "Получатель").into(), |row| payee(f, row));
                    let value = row.map_or(0, |s| s.amount);
                    Waiting { who: who.into(), what: fill(tr("replied to the payment of {} GRIN — your signature is needed", "ответил на платёж {} GRIN — нужна ваша подпись"), &[&amount(value)]).into(), action: tr("Look", "Посмотреть").into(), second: "".into() }
                }
                Wait::Reply(op) => {
                    let value = view.sends.iter().find(|s| &s.op == op).map_or(0, |s| s.amount);
                    Waiting { who: tr("Payment", "Платёж").into(), what: fill(tr("{} GRIN waits for the recipient's reply", "{} GRIN ждёт ответа получателя"), &[&amount(value)]).into(), action: tr("Paste the reply", "Вставить ответ").into(), second: tr("Cancel", "Отменить").into() }
                }
                Wait::Sent(op) => {
                    let row = view.sends.iter().find(|s| &s.op == op);
                    let who = row.map_or_else(|| tr("Payment", "Платёж").into(), |row| payee(f, row));
                    let value = row.map_or(0, |s| s.amount);
                    Waiting { who: who.into(), what: fill(tr("has not replied to the payment of {} GRIN yet — the money is reserved", "ещё не ответил на платёж {} GRIN — деньги в резерве"), &[&amount(value)]).into(), action: tr("Cancel the payment", "Отменить платёж").into(), second: "".into() }
                }
                Wait::Locked { amount: value, session_expired, .. } => {
                    let what = if *session_expired {
                        tr("The signing session for {} GRIN ended. Review the payment before starting a new exchange.", "Сеанс подписи платежа на {} GRIN завершён. Проверьте операцию перед новым обменом.")
                    } else {
                        tr("of {} GRIN was prepared before the wallet was restored from an older copy — it cannot be signed, the money is reserved", "{} GRIN подготовлен до восстановления кошелька из старой копии — подписать его нельзя, деньги в резерве")
                    };
                    Waiting { who: tr("Payment", "Платёж").into(), what: fill(what, &[&amount(*value)]).into(), action: tr("Review payment", "Проверить платёж").into(), second: "".into() }
                }
                Wait::Point(gap) => Waiting { who: tr("Starting point", "Стартовая точка").into(), what: fill(tr("is {} blocks below the checked chain — with a new one the wallet opens faster next time", "на {} блоков ниже проверенной цепи — с новой кошелёк в следующий раз откроется быстрее"), &[&crate::sync::spaced(*gap)]).into(), action: tr("Make a new point", "Сделать новую точку").into(), second: "".into() },
                Wait::KernelHistory { op, bytes } => {
                    let who = view.sends.iter().find(|row| &row.op == op).map_or_else(
                        || tr("Payment", "Платёж").into(),
                        |row| format!("{} · {} GRIN", payee(f, row), amount(row.amount)),
                    );
                    Waiting {
                        who: who.into(),
                        what: fill(tr("Confirming this payment requires about {} MB of history.", "Чтобы подтвердить платёж, нужно скачать около {} МБ истории."), &[&crate::sync::spaced(bytes.div_ceil(1_000_000))]).into(),
                        action: tr("Download history", "Скачать историю").into(),
                        second: "".into(),
                    }
                }
                Wait::Unsent(op) => {
                    let value = view.sends.iter().find(|s| &s.op == op).map_or(0, |s| s.amount);
                    Waiting { who: tr("Payment", "Платёж").into(), what: fill(tr("of {} GRIN is signed, but Tor did not come up and it has not gone to the network — choose what to do", "{} GRIN подписан, но Tor не поднялся и в сеть он не ушёл — выберите, что делать"), &[&amount(value)]).into(), action: tr("What to do", "Что делать").into(), second: "".into() }
                }
                // through Tor nobody vouches for the sender, and their wallet
                // waits for the answer in an open connection: said in the row
                Wait::Incoming(inc) if tor_ask(&inc.id).is_some() => Waiting {
                    who: tr("Over Tor, sender unverified", "Через Tor, отправитель не подтверждён").into(),
                    what: tr("a payment to your address — the sender's wallet waits about 40 seconds: look and accept?", "платёж на ваш адрес — кошелёк отправителя ждёт около 40 секунд: посмотреть и принять?").into(),
                    action: tr("Look", "Посмотреть").into(),
                    second: tr("Decline", "Отклонить").into(),
                },
                Wait::Incoming(inc) => {
                    let who = contact_name(&f.contacts, &inc.from).unwrap_or_else(|| tr("Not one of your contacts", "Не из ваших контактов").into());
                    Waiting { who: who.into(), what: tr("sent a payment — look and accept?", "прислал платёж — посмотреть и принять?").into(), action: tr("Look", "Посмотреть").into(), second: tr("Decline", "Отклонить").into() }
                }
            })
            .collect();
        // 0.5.2B-ref: where each waiting item stands among the four steps of a
        // payment (sent or offered, the reply, the signature, the block), for the bar
        // under it; what is not a payment has no bar.
        let steps: Vec<crate::ui::WaitStep> = waits
            .iter()
            .map(|w| {
                let (step, broken) = match w {
                    Wait::Incoming(_) => (1, false),
                    Wait::Reply(_) | Wait::Sent(_) => (2, false),
                    Wait::Sign(_) => (3, false),
                    Wait::Locked { .. } => (3, true),
                    Wait::Unsent(_) => (4, false),
                    Wait::Point(_) | Wait::KernelHistory { .. } => (0, false),
                };
                crate::ui::WaitStep { step, broken }
            })
            .collect();
        f.waits = waits;
        app.set_waiting(model(rows));
        app.global::<crate::ui::WaitSteps>().set_list(model(steps));
        app.set_glaux_contacts(model(f.contacts.iter().map(|c| c.glaux).collect()));
        app.global::<crate::ui::Glaux>().set_blocked(model(
            f.contacts.iter().map(|c| c.glaux && !glaux::can_chat(app, c)).collect(),
        ));
        app.set_needs_signed_invite(model(f.contacts.iter().map(|c| c.needs_signed_invite).collect()));
        app.set_contact_names(model(f.contacts.iter().map(|c| SharedString::from(c.shown.as_str())).collect()));
        // O63: the contacts a payment to whom is in a block
        let paid: std::collections::BTreeSet<String> = view.sends.iter().filter(|row| row.state == "confirmed").filter_map(|row| row.to.clone()).collect();
        f.plaques = payments;
        if let Some(summaries) = view.summaries.take() {
            f.summaries = Some(summaries);
        }
        let (contacts, seen_map, open_chat, summaries) = (&f.contacts, &mut f.seen, &f.chat, f.summaries.as_deref());
        if view.contacts_known {
            seen_map.retain(|key, _| contacts.iter().any(|c| &c.key == key));
        }
        let mut activity = Vec::with_capacity(contacts.len());
        let rows: Vec<_> = contacts.iter().enumerate().map(|(index, c)| {
            let shown = foreign_line(&c.raw_name, NAME_CHARS);
            let summary = summaries.and_then(|rows| rows.iter().find(|s| s.key == c.key));
            let received = summary.map_or_else(|| summaries.map(|_| 0), |s| s.received);
            let unread = received.map_or(0, |count| unread(seen_map, &c.key, count));
            if let Ok(index) = i32::try_from(index) {
                activity.push((unread == 0, std::cmp::Reverse(summary.map(|s| s.last_at)), index));
            }
            let talk = summary.map(|s| fill(tr("{} messages", "сообщений: {}"), &[&s.count.to_string()]));
            let time = summary.map(|s| when(s.last_at, now)).unwrap_or_default();
            let last = if c.needs_signed_invite {
                glaux::renew_note().to_owned()
            } else if shown.changed {
                tr("name changed: it had hidden characters", "имя изменено: в нём были скрытые знаки").to_string()
            } else if shown.mixed_scripts {
                tr("look-alike letters in the name", "похожие буквы в имени").to_string()
            } else if c.glaux {
                match c.glaux_route {
                    glaux::Route::I2p => "GlauxMail · I2P",
                    glaux::Route::Auto => "GlauxMail · I2P + IP",
                    glaux::Route::Direct => "GlauxMail · IP",
                }.to_owned()
            } else if let Some(t) = talk {
                t
            } else if c.address.is_none() {
                tr("no address stored", "адрес не сохранён").to_string()
            } else {
                String::new()
            };
            Contact {
                initial: c.shown.chars().next().map(|ch| ch.to_string()).unwrap_or_default().into(),
                name: c.shown.clone().into(),
                last: last.into(),
                attention: shown.changed || shown.mixed_scripts || c.needs_signed_invite,
                traded: paid.contains(&c.key),
                checked: c.checked,
                mismatch: contact_phrase_mismatch(&f.contact_mismatches, c),
                phrase: contact_phrase::shown(app, c, &f.phrase_checks),
                peer_check_hint: f.phrase_checks.hint(c),
                time: time.into(),
                unread,
            }
        }).collect();
        app.set_unread_contacts(rows.iter().map(|c| c.unread).fold(0, i32::saturating_add));
        // 0.5.3B: a conversation with more unread than before is a notice
        if view.contacts_known {
            let seen: Vec<(String, String, i32, String)> = contacts.iter().zip(rows.iter())
                .map(|(c, row)| (c.key.clone(), row.name.to_string(), row.unread, row.last.to_string())).collect();
            fresh_unread = Some(seen);
        }
        app.set_contacts(model(rows));
        // 0.5.3B: the keys go with the list: the window must not read the state again from here
        address_book::set_keys(contacts);
        activity.sort_unstable();
        // More than ever fit: the card shows as many as it has room for.
        app.set_recent_contacts(model(activity.into_iter().take(8).map(|(_, _, index)| index).collect()));
        let chat_index = open_chat.as_ref()
            .and_then(|key| contacts.iter().position(|contact| &contact.key == key))
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1);
        app.set_chat_index(chat_index);
    });
    // Refresh the second window only after releasing the wallet state.
    address_book::refresh(app);
    if let Some(seen) = fresh_unread {
        notices::contacts(app, &seen);
    }
    apart::read(app);
    if view.contacts_known {
        contact_phrase::compare_when_free(app);
        contact_phrase::pump(app);
    }
    // 0.5.3 (N3): the groups, once the contacts are known
    if let Some(groups) = view.groups.take() {
        super::groups::show(app, groups);
    }
}

pub(super) fn update_approvals(requests: &mut Vec<Incoming>, event: &Value, now: u64) {
    let Some(id) = text(event, "id") else { return };
    let kind = event.get("kind").and_then(Value::as_str);
    if matches!(kind, Some("payment_answered" | "reply_window_expired" | "dropped"))
        || (kind == Some("reply_pending") && event.get("stored").and_then(Value::as_bool) == Some(true))
    {
        requests.retain(|request| request.id != id);
        return;
    }
    if kind != Some("needs_approval") { return; }
    let Some(slate) = text(event, "slate") else { return };
    requests.retain(|request| request.active_at(now));
    let expires_at = event.get("expires_at").and_then(Value::as_u64);
    if expires_at.is_some_and(|deadline| deadline <= now)
        || requests.iter().any(|i| i.id == id) || requests.len() >= 16
    {
        return;
    }
    requests.push(Incoming { id, slate, from: text(event, "from").unwrap_or_default(), expires_at });
}

/// Takes what the transport brought since the last refresh.
pub(crate) fn take_notes(app: &App, notes: &Mutex<VecDeque<HostNote>>) {
    let taken: Vec<HostNote> = match notes.lock() {
        Ok(mut q) => q.drain(..).collect(),
        Err(_) => return,
    };
    with(|f| {
        for note in taken {
            let Some(params) = note.data.get("params") else { continue };
            let event = field(params, "event");
            match params.get("source").and_then(Value::as_str) {
                Some("board") => {
                    if note.in_opening && note.data.get("method").and_then(Value::as_str) == Some("paycore.event") {
                        marketplace::reply_arrived(app, event);
                    }
                    continue;
                }
                Some("events") => {}
                _ => continue,
            }
            if event.get("kind").and_then(Value::as_str) == Some("dropped")
                && event.get("reason").and_then(Value::as_str) == Some("reply does not match what was sent")
            {
                if let Some(payment) = event.get("op").and_then(Value::as_str)
                    .and_then(|op| f.contact_payments.get_mut(op))
                {
                    payment.rejected = true;
                }
            }
            if note.in_opening && app.get_nostr_on() && matches!(app.get_page(), 1 | 4 | 5) {
                f.phrase_checks.event(event, note.received);
            }
            update_approvals(&mut f.incoming, event, chat::unix_now());
            if event.get("kind").and_then(Value::as_str) == Some("reply_window_expired") {
                app.global::<crate::ui::Glaux>().set_reply_window_expired(true);
            }
        }
    });
}
