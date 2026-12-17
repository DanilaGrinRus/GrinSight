//! The balance, the address, the chain line and the connection, as one `View` has them.

use super::*;

/// Returns whether the balance is of the current chain, and whether the search for money still runs.
pub(super) fn show_balance(app: &App, view: &View) -> (bool, bool) {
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
    (current_balance, searching)
}

/// Returns the wallet's address in full.
pub(super) fn show_address(app: &App, view: &View) -> String {
    let (groups, full): (Vec<SharedString>, String) = match view.address.as_deref().map(address) {
        Some(Ok(a)) => (a.groups.iter().cloned().map(SharedString::from).collect(), a.full),
        _ => (vec![tr("address unavailable", "адрес недоступен").into()], String::new()),
    };
    app.set_address_groups(model(groups));
    app.set_address_full(full.clone().into());
    app.set_phrase_label(tr("Message key", "Ключ Nostr").into());
    app.set_identity_made(view.npub.is_some());
    app.set_phrase(view.npub.as_deref().map(|n| foreign_line(n, 80).text).unwrap_or_else(|| tr("not made", "не создан").into()).into());
    full
}

pub(super) fn show_chain(app: &App, view: &View, current_balance: bool, searching: bool, coming: bool) {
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
}

pub(super) fn show_connection(app: &App, view: &View) {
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
}
