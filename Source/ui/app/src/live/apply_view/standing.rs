//! The balance, the address, the chain line and the connection, as one `View` has them.

use super::*;
use fly_ui_rules::chain::Parts;

/// The first check of this opening is under way. A round in which nobody answered knows nothing of the setup.
fn looks_for_money(view: &View, checked_once: bool) -> bool {
    !checked_once && (view.sync.chain.configured || !view.sync.answered) && !connection::explicitly_offline()
}

/// Returns whether the balance is of the current chain, and whether the search for money still runs.
pub(super) fn show_balance(app: &App, view: &View, steady: bool) -> (bool, bool) {
    // Use the same evidence as the connection centre. An old wallet snapshot
    // can still say at_tip while the chain process is unavailable or restarting.
    let current_balance = view.sync.verified_sync();
    // The search RPC is read after the balance. A rescan can start between
    // these observations; neither one alone may end the search indicator.
    let searching = matches!(view.balance, Some((_, _, _, true)))
        || view.sync.search.as_ref().is_some_and(|search| search.state == "reading");
    // The amount never leaves the screen of an open wallet. A block being checked,
    // a round without an answer or a search begun anew keep the one last known.
    let said = view.balance.map(|(spendable, reserved, immature, incomplete)| Parts { spendable, reserved, immature, kept: view.kept, incomplete });
    let before = with(|f| f.known_balance);
    let checked_once = with(|f| f.synced_after.is_some());
    let seeking = with(|f| {
        f.seeking = fly_ui_rules::chain::still_seeking(f.seeking, said, current_balance);
        f.seeking
    });
    let past = !connection::explicitly_offline() && fly_ui_rules::chain::found_in_the_past(seeking, current_balance);
    let balance = if past { before } else { fly_ui_rules::chain::money_shown(said, before, current_balance) };
    let visible_balance = balance.filter(|parts| parts.any()
        || visible_amount(0, current_balance, steady || checked_once, searching));
    if current_balance && !searching && view.balance.is_some() {
        with(|f| f.checked_at = Some(crate::clock::now()));
    }
    if visible_balance.is_some() { with(|f| f.known_balance = visible_balance); }
    if let Some(Parts { spendable, reserved, immature, .. }) = visible_balance {
        app.set_balance(amount(spendable).into());
        let mut note = fill(tr("spendable · reserved {} · maturing {}", "можно тратить · в резерве {} · созревает {}"), &[&amount(reserved), &amount(immature)]);
        if !current_balance {
            let height = view.sync.wallet_height.map(|h| h.to_string()).unwrap_or_else(|| "—".into());
            note = fill(tr("Last recorded at block {} · reserved {} · maturing {}",
                           "По данным на блоке {} · в резерве {} · созревает {}"),
                        &[&height, &amount(reserved), &amount(immature)]);
        }
        if searching {
            note.push_str(tr(" · the search for your money is still running", " · поиск ваших денег ещё идёт"));
        }
        app.set_balance_note(note.into());
        with(|f| f.spendable = spendable);
    } else if (searching && !connection::explicitly_offline()) || looks_for_money(view, checked_once) {
        // nothing found yet: a zero, with the words and the face that say the search goes on
        app.set_balance(amount(0).into());
        app.set_balance_note(tr("Looking for your GRIN", "Ищем ваши GRIN").into());
        with(|f| f.spendable = 0);
    } else {
        // nobody looks: offline, or without the program of the chain
        app.set_balance(if view.balance.is_some() { amount(0) } else { "—".into() }.into());
        app.set_balance_note(tr("Balance unavailable", "Баланс недоступен").into());
        with(|f| f.spendable = 0);
    }
    show_money(app, visible_balance.map(|p| (p.spendable, p.reserved, p.immature, p.kept, searching)));
    // A zero balance can be hidden while discovery runs. Its progress belongs
    // to the current snapshot, independently of the amount we can display.
    app.global::<crate::ui::Money>().set_searching(searching);
    // money that is the wallet's and cannot be spent now is said in a line of its own
    let held = balance.map(|p| held_line(p.reserved, p.immature, p.kept)).unwrap_or_default();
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
    app.set_phrase_label(tr("Message key", "Ключ Nostr").into());
    // a wallet that was busy said nothing: what it said before stands
    if view.identity_read || !app.get_identity_made() {
        app.set_identity_made(view.npub.is_some());
        app.set_phrase(view.npub.as_deref().map(|n| foreign_line(n, 80).text).unwrap_or_else(|| tr("not made", "не создан").into()).into());
    }
    if !view.address_read && !app.get_address_full().is_empty() { return app.get_address_full().into(); }
    app.set_address_groups(model(groups));
    app.set_address_full(full.clone().into());
    full
}

// Milestones only describe the first pass. They can all be set while a
// subsequent block, a new search or a lost confirmation prevents readiness.
fn balance_stage(facts: &crate::sync::Facts, searching: bool, coming: bool, chip: &'static str) -> &'static str {
    // A restored profile requests a scan on opening, well before a single
    // archive segment can be scanned. Keep the live chain step until then.
    if searching && (facts.search.as_ref().is_some_and(|s| s.state == "reading" && s.pieces > 0)
        || facts.state.as_deref() == Some("at_tip")) {
        return tr("Search for old money", "Поиск старых монет");
    }
    if coming || !facts.answered || !facts.chain.configured {
        return chip;
    }
    if facts.chain.phase != "ready" {
        return tr("Network check", "Проверка сети");
    }
    if facts.peer_discovery.as_ref().is_some_and(|p| p.connected == 0) {
        return tr("Nodes", "Поиск пиров");
    }
    match facts.sync_steps.as_ref().and_then(|steps| steps.marks.iter().position(Option::is_none)) {
        Some(0) => tr("Nodes", "Поиск пиров"),
        Some(1) => tr("Block headers", "Проверка заголовков"),
        Some(2) => tr("Network state", "Сбор состояния сети"),
        Some(3) => tr("Blocks", "Загрузка блоков"),
        Some(4) => tr("checking the chain tip", "Сверка вершины"),
        Some(5) => tr("Wallet", "Сверка кошелька"),
        _ if facts.status_answered && (facts.selected_height.is_none() || facts.confirmed_time.is_none()) =>
            tr("checking the chain tip", "Сверка вершины"),
        _ => chip,
    }
}

/// The scene for what the first check is busy with; the same order as [`balance_stage`].
fn scene_stage(facts: &crate::sync::Facts, searching: bool) -> i32 {
    const WALLET: i32 = 6;
    if searching && (facts.search.as_ref().is_some_and(|s| s.state == "reading" && s.pieces > 0)
        || facts.state.as_deref() == Some("at_tip")) {
        return WALLET;
    }
    if facts.chain.phase != "ready" || facts.peer_discovery.as_ref().is_some_and(|p| p.connected == 0) { return 1; }
    match facts.sync_steps.as_ref().and_then(|steps| steps.marks.iter().position(Option::is_none)) {
        Some(step @ 0..=5) => i32::try_from(step).map_or(WALLET, |step| step.saturating_add(1)),
        _ if facts.status_answered && (facts.selected_height.is_none() || facts.confirmed_time.is_none()) => 5,
        _ => WALLET,
    }
}

#[test]
fn every_stage_has_its_scene() {
    use crate::sync::{Facts, Part, PeerDiscovery, Search, Steps};
    let at = |done: usize| Facts {
        answered: true,
        chain: Part { configured: true, phase: "ready".into(), ..Part::default() },
        sync_steps: Some(Steps { marks: std::array::from_fn(|i| (i < done).then_some(1)), now_ms: Some(9) }),
        ..Facts::default()
    };
    for done in 0..6 { assert_eq!(scene_stage(&at(done), false), i32::try_from(done).unwrap_or(9) + 1); }
    assert_eq!(scene_stage(&at(6), false), 6);
    let mut alone = at(3);
    alone.peer_discovery = Some(PeerDiscovery { connected: 0, known: 9, pending: 0, resolving: false, tor: false, clock_wrong: false, last_failure: None, addresses: Vec::new() });
    assert_eq!(scene_stage(&alone, false), 1, "without nodes the torch comes out again");
    let mut found = at(3);
    found.search = Some(Search { state: "reading".into(), pieces: 4, ..Search::default() });
    assert_eq!(scene_stage(&found, true), 6);
    let mut unnamed = at(6);
    unnamed.status_answered = true;
    assert_eq!(scene_stage(&unnamed, false), 5, "the tip is not agreed on yet");
}

#[test]
fn balance_sync_follows_the_chain_until_the_archive_is_available() {
    use crate::sync::{Facts, Part, Search, Steps};
    let mut facts = Facts {
        answered: true,
        chain: Part { configured: true, phase: "ready".into(), ..Part::default() },
        sync_steps: Some(Steps { marks: [Some(500), Some(600), None, None, None, None], now_ms: Some(900) }),
        search: Some(Search { state: "reading".into(), next: Some(0), ..Search::default() }),
        ..Facts::default()
    };
    assert_eq!(balance_stage(&facts, true, false, "CHECKING"), "Network state");
    facts.search = Some(Search { state: "reading".into(), next: Some(12), pieces: 400, ..Search::default() });
    assert_eq!(balance_stage(&facts, true, false, "CHECKING"), "Search for old money");
}

pub(super) fn show_chain(app: &App, view: &View, current_balance: bool, searching: bool, coming: bool) {
    let chain = view.sync.state.as_deref().map(|state| (state, view.sync.wallet_height, view.sync.selected_height));
    let chain = chain.filter(|(state, _, _)| *state != "at_tip" || (view.balance.is_some() && current_balance))
        // the words for a block on its way in serve the other short gaps too
        .or_else(|| (coming && !current_balance).then_some(("behind", view.sync.wallet_height, view.sync.selected_height)));
    let (chip, calm, line) = chain_chip(chain,
        // a round in which nobody answered knows nothing about the setup either
        view.sync.chain.configured || (coming && !view.sync.answered), searching, coming);
    // NEW BLOCK can keep the progress gauge calm. It cannot certify readiness.
    let good = calm && current_balance;
    let (time, clock, timing, elapsed, settled) = with(|f| {
        // Include unlocking and the first snapshot in the displayed duration.
        let opened = *f.opened_at.get_or_insert_with(|| f.opening_started.unwrap_or_else(crate::clock::now));
        let since = crate::clock::since(opened).as_secs();
        let (time, took) = opening_time(good, since, f.synced_after);
        f.synced_after = took;
        let clock = span_words(took.unwrap_or(since));
        let elapsed = if good { String::new() } else if took.is_none() { clock.clone() } else { span_words(since) };
        (time, clock, took.is_none(), elapsed, took.is_some())
    });
    let gauge_ui = app.global::<crate::ui::Gauge>();
    gauge_ui.set_clock(clock.into());
    gauge_ui.set_timing(timing);
    let stage = match view.local_read_at {
        _ if good => SharedString::new(),
        Some(at) if !searching && view.sync.chain.configured =>
            fill(tr("Checking · read at {}", "Сверяется · прочитано в {}"), &[&crate::sync::clock(at)]).into(),
        _ => balance_stage(&view.sync, searching, coming, chip).into(),
    };
    gauge_ui.set_stage(stage);
    gauge_ui.set_elapsed(elapsed.into());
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
    // a block that has found its place: said by the scene beside the amount, and by nothing else
    if good && settled && !searching {
        let seen = view.sync.selected_height;
        let before = with(|f| std::mem::replace(&mut f.block_seen, seen));
        if before.is_some() && seen > before {
            let scene = app.global::<crate::ui::Scene>();
            scene.set_block_turn(scene.get_block_turn().wrapping_add(1));
        }
    }
    let scene = app.global::<crate::ui::Scene>();
    scene.set_stage(scene_stage(&view.sync, searching));
    scene.set_peers(view.sync.peer_discovery.as_ref().map_or(0, |p| i32::try_from(p.connected).unwrap_or(i32::MAX)));
    // the first check of this opening, or a search for money: not a new block
    let money = app.global::<crate::ui::Money>();
    let looking = (searching && !connection::explicitly_offline()) || looks_for_money(view, settled);
    if money.get_looking() && !looking && good {
        // only a finished check is a reason to be glad, not one that was given up
        scene.set_found_turn(scene.get_found_turn().wrapping_add(1));
    }
    money.set_looking(looking);
    // A block being added after the first finished check changes nothing for
    // the owner: the word of the header and the row under the balance stay.
    app.set_verified_calm(calm && settled && !searching);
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
    let offline = connection::explicitly_offline();
    troubles.extend(with(|f| f.watch.observe(unix_now(), &view.sync, offline)));
    if offline {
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
    // Each trouble that began goes to Logs once, with its own words
    for trouble in fresh {
        let (title, _) = crate::sync::words(trouble.kind);
        let text = if trouble.detail.is_empty() { title.to_string() } else { format!("{title}: {}", trouble.detail) };
        crate::event_log::note(app, tr("Connection and sync", "Связь и синхронизация"), &text);
    }
    crate::show_sync(app, &view.sync, &journal);
    // Once Tor works, WebTunnel bridges are put by for the day it is blocked
    if app.global::<crate::ui::Lamps>().get_tor_tone() == 1 {
        connection::tor_came_up(app);
    }
    slow_tor(app, connection::slow_bridge().filter(|_| !view.sync.tor_off));
    if view.sync.nostr_off && app.global::<crate::ui::Glaux>().get_enabled()
        && app.global::<crate::ui::Glaux>().get_route() == "direct" {
        app.set_tor_line(tr("Nostr is off. GlauxMail contacts use a direct connection.", "Nostr выключен. Связь с контактами GlauxMail идёт напрямую.").into());
    }
    if view.k_conf > 0 {
        app.set_confirmations(i32::try_from(view.k_conf).unwrap_or(i32::MAX));
    }
    app.set_gather(crate::gather());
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
