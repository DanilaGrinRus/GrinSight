use super::*;
use crate::checked::{Checked, TestResult};

#[test]
fn hidden_authors_use_full_keys_and_invalidate_both_views() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    let key = "a".repeat(64);
    let other = format!("{}b", "a".repeat(63));
    let ad = listing(&json!({"id":"1".repeat(64),"author":key,"title":"Shop"})).checked()?;
    let card = listing(&json!({"id":"2".repeat(64),"author":key,"title":"Alice","category":"people"})).checked()?;
    let keep = listing(&json!({"id":"3".repeat(64),"author":other,"title":"Alice","category":"people"})).checked()?;
    m.set_feed(model(vec![ad.clone(), card, keep.clone()]));
    m.set_bookmarks(model(vec![ad]));
    STATE.with_borrow_mut(|state| { state.feed_pending = true; state.people_pending = true; });
    visibility_changed(&app, &key);
    assert_eq!(m.get_feed().row_count(), 1);
    assert_eq!(m.get_feed().row_data(0).checked()?.id, keep.id);
    assert_eq!(m.get_bookmarks().row_count(), 0);
    assert!(STATE.with_borrow(|s| s.feed_invalidated && s.people_invalidated));
    m.set_hidden_open(true);
    show_hidden(&m, &json!({"hidden":[{"id":key,"title":"Alice"},{"id":other,"title":other}],"total":2}));
    assert_eq!(m.get_hidden_authors().row_data(0).checked()?.id, key);
    assert_eq!(m.get_hidden_authors().row_data(1).checked()?.id, other);
    clear(&app);
    assert!(!m.get_hidden_open());
    assert_eq!(m.get_hidden_authors().row_count(), 0);
    Ok(())
}

#[test]
fn opening_an_offline_exchange_respects_the_background_poll_without_blocking_address_reads() {
    use std::time::{Duration, Instant};
    let mut state = State::default();
    let now = Instant::now();
    let snapshot = "host.exchange.snapshot";
    assert!(state.allow_public_read(snapshot, false, now));
    assert!(!state.allow_public_read(snapshot, true, now + Duration::from_secs(6)));
    assert!(state.allow_public_read("host.exchange.deposit_address", true, now + Duration::from_secs(6)));
    assert!(state.allow_public_read("host.exchange.market", true, now + Duration::from_secs(6)));
    assert!(state.allow_public_read(snapshot, true, now + Duration::from_secs(11)));
    assert!(!state.allow_public_read(snapshot, true, now + Duration::from_secs(15)));
    assert!(state.allow_public_read(snapshot, true, now + Duration::from_secs(17)));
}

#[test]
fn deposit_destination_is_private_and_bound_to_the_selected_request() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_page(1);
    let m = app.global::<Marketplace>();
    let address = format!("0x{}", "a".repeat(40));
    let mut status = json!({
        "enabled":true, "available":true, "signed_in":true, "phase":"ready",
        "actions":{"deposit_address":true},
        "deposit_result":{"query":1,"asset":"USDT","network":"polygon","address":address,"minimum":"5"}
    });
    show_exchange(&app, &status);
    assert!(m.get_can_address() && m.get_address_value().is_empty());
    m.set_address_open(true);
    m.invoke_address_select("USDT".into(), "polygon".into());
    m.set_address_query("1".into());
    show_exchange(&app, &status);
    assert_eq!(m.get_address_value(), address.as_str());
    assert_eq!(m.get_address_minimum(), "5");
    assert!(app.get_secret_on_screen());
    m.invoke_address_select("USDT".into(), "ethereum".into());
    m.set_address_query("2".into());
    show_exchange(&app, &status);
    assert!(m.get_address_value().is_empty() && m.get_address_minimum().is_empty());
    assert!(!m.get_address_failed());
    status["deposit_result"]["query"] = json!(2);
    show_exchange(&app, &status);
    assert!(m.get_address_failed() && m.get_address_value().is_empty());
    m.invoke_address_select("USDT".into(), "polygon".into());
    m.set_address_query("3".into());
    status["deposit_result"]["query"] = json!(3);
    show_exchange(&app, &status);
    assert_eq!(m.get_address_value(), address.as_str());
    status["signed_in"] = json!(false);
    show_exchange(&app, &status);
    assert!(!m.get_address_open() && !app.get_secret_on_screen());
    assert!(m.get_address_query().is_empty() && m.get_address_value().is_empty());
    status["signed_in"] = json!(true);
    show_exchange(&app, &status);
    assert!(m.get_address_value().is_empty());
    Ok(())
}

#[test]
fn switching_board_conversation_clears_rows_and_restores_only_its_draft() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    let listing = "aa".repeat(32);
    let next = "bb".repeat(32);
    m.set_thread_listing(listing.clone().into());
    m.set_thread_id("cc".repeat(32).into());
    m.set_messages(model(vec![BoardMessage::default()]));
    m.set_thread_has_older(true);
    m.set_glaux_confirm(true);
    m.set_pending_action("reply".into());
    STATE.with_borrow_mut(|s| {
        s.thread_before = Some(40);
        s.drafts.insert((listing, next.clone()), "new draft".into());
    });
    select_thread(&app, &next);
    assert_eq!(m.get_messages().row_count(), 0);
    assert_eq!(m.get_thread_draft().as_str(), "new draft");
    assert!(!m.get_thread_has_older() && !m.get_glaux_confirm());
    assert!(m.get_pending_action().is_empty());
    assert_eq!(STATE.with_borrow(|s| s.thread_before), None);
    m.set_messages(model(vec![BoardMessage::default()]));
    select_thread(&app, &next);
    assert_eq!(m.get_messages().row_count(), 1);
    Ok(())
}

/// Audit 25 A2: «Ask the relays again» and «Ask the board again» are
/// switched off while the wallet is asked. A session that ends before the
/// answer never gets it; the buttons come back with the next session.
#[test]
fn a_session_ended_during_a_question_gives_the_ask_again_buttons_back() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    // what the two buttons set before they ask the wallet
    m.set_relays_asked(true);
    m.set_names_busy(true);
    crate::live::end_session(Some(&app));
    assert!(!m.get_relays_asked(), "«Ask the relays again» stays switched off");
    assert!(!m.get_names_busy(), "«Ask the board again» stays switched off");
    Ok(())
}

/// The saved and the new names of one wallet's contacts leave with it.
#[test]
fn names_of_contacts_are_not_shown_in_the_next_wallet() -> TestResult {
    crate::keys_tests::window().checked()?;
    let app = App::new().checked()?;
    let m = app.global::<Marketplace>();
    m.set_names_asked(true);
    m.set_contact_updates(model(vec![crate::ui::ContactUpdate { key: "ab".repeat(32).into(), name: "Alice".into(), now: "Alicia".into() }]));
    crate::live::end_session(Some(&app));
    assert_eq!(slint::Model::row_count(&m.get_contact_updates()), 0);
    assert!(!m.get_names_asked());
    Ok(())
}

#[test]
fn switching_wallets_clears_backup_logs_and_late_exports() -> Result<(), Box<dyn std::error::Error>> {
    use crate::live::{begin_export, end_session, finish_export, scoped_callback};
    use crate::ui::{BearJournal, ConnectionCheck, Files};
    crate::keys_tests::window()?;
    let app = App::new()?;
    app.set_page(1);
    let backup = app.global::<Marketplace>();
    let journal = app.global::<BearJournal>();
    let files = app.global::<Files>();
    let center = app.global::<ConnectionCheck>();
    let old = json!({"enabled":true, "found":13, "state":"found", "found_at":42});
    show_backup(&app, &old);
    assert!(backup.get_backup_on() && backup.get_backup_available());
    assert_eq!(backup.get_backup_found(), 13);
    assert!(!backup.get_backup_note().is_empty());
    crate::event_log::note(&app, "A", "old error");
    crate::event_log::wss(&app, 1, 1);
    assert!(app.get_problem_log_text().contains("old error"));
    assert!(!journal.get_text().is_empty());
    journal.set_filter(2);
    journal.set_include_peers(false);
    center.set_masked(true);
    let request = begin_export(&app, "network".into());
    let latest = begin_export(&app, "network".into());
    finish_export(&app, latest, "latest".into());
    finish_export(&app, request, "stale".into());
    assert_eq!(files.get_export_note().as_str(), "latest");
    files.invoke_clear_export();
    finish_export(&app, latest, "closed".into());
    assert!(files.get_export_note().is_empty());
    let pending = begin_export(&app, "network".into());
    finish_export(&app, pending, "saved".into());
    let late = scoped_callback(move |app: &App| {
        show_backup(app, &old);
        finish_export(app, pending, "wrong session".into());
    });

    end_session(Some(&app));
    app.set_page(0);
    app.set_page(1);
    late(&app);
    assert!(!backup.get_backup_on() && !backup.get_backup_available() && !backup.get_backup_failed());
    assert_eq!(backup.get_backup_found(), 0);
    assert!(backup.get_backup_note().is_empty());
    assert!(app.get_problem_log_text().is_empty() && app.get_problem_log_rows().row_count() == 0);
    assert!(journal.get_history().row_count() == 0 && journal.get_rows().row_count() == 0);
    assert!(journal.get_text().is_empty() && journal.get_export_text().is_empty());
    assert!(journal.get_filter() == 0 && journal.get_include_peers());
    assert!(!center.get_masked());
    assert!(files.get_export_note().is_empty() && files.get_export_kind().is_empty());
    crate::event_log::note(&app, "B", "new error");
    assert_eq!(app.get_problem_log_rows().row_count(), 1);
    assert!(!app.get_problem_log_text().contains("old error"));
    backup_call(&app, "restore", false);
    assert_eq!(STATE.with_borrow(|state| state.backup_request), 0);
    backup_call(&app, "status", false); // no host
    assert!(backup.get_backup_failed() && !backup.get_backup_available());
    show_backup(&app, &json!({"enabled":false,"found":0,"state":"off"}));
    assert!(!backup.get_backup_failed() && backup.get_backup_available() && !backup.get_backup_on());
    Ok(())
}

#[test]
fn a_retry_keeps_its_token_but_requires_the_current_route() {
    let original = json!({"publication_token":"abc", "direct_confirmed":false});
    assert!(retry_params(original.clone(), "direct", true, false).is_none());
    assert!(retry_params(original.clone(), "direct", false, true).is_none());
    assert!(retry_params(original.clone(), "offline", true, false).is_none());
    let direct = json!({"publication_token":"abc", "direct_confirmed":true});
    assert_eq!(retry_params(original.clone(), "direct", true, true), Some(direct.clone()));
    assert!(retry_params(direct.clone(), "tor", true, true).is_none());
    assert_eq!(retry_params(direct, "tor", false, false), Some(original));
}

#[test]
fn only_a_confirmed_current_contact_counts_as_published() -> TestResult {
    let mut raw = json!({"id":"a".repeat(64),"category":"people","title":"Test","own":true});
    assert!(published_contact(&[listing(&raw).checked()?]));
    for name in ["publication_pending", "publication_working", "expired", "sold", "archived"] {
        raw.as_object_mut().checked()?.insert(name.into(), json!(true));
        assert!(!published_contact(&[listing(&raw).checked()?]));
        raw.as_object_mut().checked()?.remove(name);
    }
    Ok(())
}

#[test]
fn working_directly_allows_a_service_once_and_never_turns_one_on() {
    // on, already allowed, asks for the permission, busy
    assert_eq!(direct_step(true, false, true, false), (false, true));
    assert_eq!(direct_step(true, false, true, true), (true, false), "a busy service is asked again later");
    assert_eq!(direct_step(true, false, false, false), (true, false), "the old route is still being left");
    assert_eq!(direct_step(true, true, false, false), (false, false));
    for asks in [false, true] {
        assert_eq!(direct_step(false, false, asks, false), (false, false), "a service that is off stays off");
    }
}

#[test]
fn direct_grant_requires_both_the_explicit_button_and_the_current_route() {
    let ordinary = json!({"enabled":true, "confirmed":true});
    assert_eq!(module_enable(true, false, false, true), Some(ordinary));
    assert_eq!(module_enable(true, true, false, true), None);
    assert_eq!(module_enable(true, false, true, true), None);
    assert_eq!(module_enable(true, true, true, false), None);
    assert_eq!(module_enable(true, false, false, false), None);
    assert_eq!(module_enable(true, true, true, true),
               Some(json!({"enabled":true, "confirmed":true, "direct_allowed":true})));
    assert_eq!(module_enable(false, false, true, false), Some(json!({"enabled":false, "confirmed":false})));
}

#[test]
fn reply_receipt_is_specific_to_the_submitted_draft_and_conversation() {
    let a = ("listing".to_owned(), "alice".to_owned());
    let b = ("listing".to_owned(), "bob".to_owned());
    let mut s = State::default();
    s.drafts.insert(a.clone(), "first".into());
    s.drafts.insert(b.clone(), "other".into());
    let sending = || SentDraft { owner:a.clone(), text:"first".into(), ticket:"receipt".into() };
    s.sent_draft = Some(sending());
    assert!(!s.finish_draft("stale", "accepted"));
    assert!(!s.finish_draft("receipt", "refused"));
    assert_eq!(s.drafts.len(), 2);
    s.sent_draft = Some(sending());
    s.drafts.insert(a.clone(), "edited".into());
    assert!(!s.finish_draft("receipt", "accepted"));
    s.drafts.insert(a.clone(), "first".into());
    s.sent_draft = Some(sending());
    assert!(s.finish_draft("receipt", "accepted"));
    assert!(!s.drafts.contains_key(&a));
    assert_eq!(s.drafts.get(&b).map(String::as_str), Some("other"));
}

#[test]
fn a_manual_refresh_reads_the_snapshot_then_the_book_once() {
    let mut state = State {
        markets: vec!["GRIN-BTC".to_owned()],
        refresh: Refresh::Snapshot,
        ..Default::default()
    };
    assert!(state.next_refresh("GRIN-BTC", 100, true) == Refresh::Snapshot);
    assert!(state.next_refresh("GRIN-BTC", 101, true) == Refresh::Book);
    assert!(state.next_refresh("GRIN-BTC", 102, true) == Refresh::Idle);
    let detail = json!({"checked_at": 102});
    assert!(fresh_book(&detail, 103));
    assert!(!fresh_book(&detail, 101));
    assert!(!fresh_book(&detail, 193));
    assert!(!fresh_book(&json!({}), 103));
    state.market_details.insert("GRIN-BTC".to_owned(), detail);
    state.exchange_snapshot_at = 101;
    state.refresh = Refresh::Snapshot;
    assert!(state.next_refresh("GRIN-BTC", 103, true) == Refresh::Idle);
}

#[test]
fn a_sweep_is_counted_only_from_a_fresh_book() {
    let now = unix_now();
    let put = |at: u64| STATE.with_borrow_mut(|state| {
        state.market_details.insert("GRIN-BTC".to_owned(), json!({"checked_at": at, "asks": [{"price": "0.00000020", "qty": "400"}], "bids": []}));
    });
    let sweep = |buy: bool, amount: &str| super::exchange_view::book_sweep("GRIN-BTC", "BTC", buy, amount, false, None);
    assert_eq!(sweep(true, "100").state, 3, "no book");
    put(now);
    let one = sweep(true, "100");
    assert_eq!((one.state, one.total.as_str(), one.last.as_str()), (1, "0.00002000", "0.00000020"));
    assert_eq!((sweep(true, "500").state, sweep(true, "500").held.as_str()), (2, "400.000"));
    assert_eq!((sweep(true, "").state, sweep(false, "100").state), (0, 0));
    put(now.saturating_sub(120));
    assert_eq!(sweep(true, "100").state, 3, "an old book");
    STATE.with_borrow_mut(|state| state.market_details.clear());
}

#[test]
fn all_deposit_spellings_deduct_the_fee_from_the_amount() {
    for typed in ["100", "100.0", "100,0", "100.000000000"] {
        assert!(funding_all(typed));
    }
    for typed in ["", "99.999999999", "101", "100.000000001", "invalid"] {
        assert!(!funding_all(typed));
    }
}

/// The exchange is offered when the wallet process says it can be used:
/// a yes or a no. The funds no order holds come under a key of their own.
#[test]
fn whether_the_exchange_can_be_used_is_not_read_from_its_funds() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    m.set_login_open(true);
    m.set_register_open(true);
    show_exchange(&app, &json!({"available":true,"enabled":true,"phase":"ready","signed_in":true,"free":{"GRIN":"4"}}));
    assert!(!m.get_login_open() && !m.get_register_open());
    assert!(m.get_exchange_available() && m.get_signed_in());
    assert_eq!(STATE.with_borrow(|s| s.free.get("GRIN").cloned()).as_deref(), Some("4"));
    assert_eq!(funding_share(&app, 2, "25"), amount(fly_safe_display::NANO));
    assert!(funding_share(&app, 2, "101").is_empty());
    let mut status = json!({
        "available":true, "enabled":true, "phase":"ready", "signed_in":true,
        "actions":{"confirm_deposit":true, "cancel_deposit":true},
        "operation":{"kind":"deposit","stage":"review","amount":"2","fee":"0.02","debit":"2.02"},
        "snapshot":{"markets":[{"name":"GRIN-BTC","base":"GRIN","quote":"BTC"}]},
        "balances":{"GRIN":"4"}
    });
    status["problem"] = json!("rate_limited");
    status["retry_after_secs"] = json!(9);
    show_exchange(&app, &status);
    assert_eq!(m.get_exchange_error(), "rate_limited");
    status["problem"] = Value::Null;
    status["retry_after_secs"] = Value::Null;
    show_exchange(&app, &status);
    assert!(m.get_exchange_error().is_empty() && m.get_exchange_retry().is_empty());
    assert!(m.get_funds_base().is_empty(), "total balance is not spendable balance");
    assert!(!m.get_can_confirm_deposit() && !m.get_can_cancel_deposit());
    status["operation"]["draft_id"] = json!("current");
    show_exchange(&app, &status);
    assert!(m.get_can_confirm_deposit() && m.get_can_cancel_deposit());
    assert_eq!(m.get_funding_draft_id(), "current");
    exchange_action(&app, "deposit_confirm", "old", "", "");
    assert_eq!(m.get_exchange_error(), "invalid");
    for stage in ["starting","offered","submitted","awaiting_chain","unknown"] {
        status["operation"] = json!({"kind":"withdrawal","stage":stage});
        show_exchange(&app, &status);
        assert!(m.get_can_recheck_funding() && m.get_funding_draft_id().is_empty());
        assert!(!m.get_can_confirm_deposit() && !m.get_can_cancel_deposit());
    }
    let mut told = std::collections::BTreeSet::new();
    for receipt in [Value::Null, json!("failed"), json!("needs_review")] {
        status["operation"] = json!({"kind":"withdrawal","stage":"submitted","receipt":receipt});
        show_exchange(&app, &status);
        told.insert(m.get_exchange_operation().to_string());
    }
    assert_eq!(told.len(), 3, "a failed withdrawal is not shown as one on its way");
    show_exchange(&app, &json!({"available":true}));
    assert!(m.get_exchange_available() && !m.get_signed_in());
    assert!(STATE.with_borrow(|s| s.free.is_empty()));
    show_exchange(&app, &json!({"available":{"GRIN":"4"},"enabled":true}));
    assert!(!m.get_exchange_available() && !m.get_exchange_enabled());
    Ok(())
}

/// A withdrawal or an order without an answer can be closed only when the
/// wallet process says so, and the window tells what is missing until then.
#[test]
fn an_unanswered_request_is_closed_only_when_the_host_allows_it() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    let mut status = json!({"available":true,"enabled":true,"phase":"ready","signed_in":true,
        "placed":{"state":"unknown"},
        "operation":{"kind":"withdrawal","stage":"unknown","close_after":61},
        "order_close":{"market":"GRIN-BTC","side":"sell","price":"0.0000003","qty":"4","check":null,"complete":null,"wait":61}});
    let refused = |status: &Value, action: &str| {
        m.set_exchange_error("".into());
        m.set_exchange_requesting(false);
        show_exchange(&app, status);
        exchange_action(&app, action, "", "", "");
        m.get_exchange_error() == "invalid"
    };
    assert!(refused(&status, "funding_close") && refused(&status, "order_close"));
    assert!(!m.get_can_close_funding() && !m.get_close_funding_wait().is_empty());
    assert!(m.get_order_close() == "wait" && !m.get_order_close_wait().is_empty());
    assert!(m.get_order_close_terms().contains("0.0000003 BTC"));
    status["operation"]["close_after"] = json!(0);
    status["order_close"]["wait"] = json!(0);
    assert!(!refused(&status, "funding_close") && refused(&status, "order_close"));
    assert!(m.get_can_close_funding() && m.get_close_funding_wait().is_empty() && !m.get_close_funding_held());
    assert_eq!(m.get_order_close(), "check");
    status["order_close"]["check"] = json!("listed");
    assert!(refused(&status, "order_close"));
    assert_eq!(m.get_order_close(), "listed");
    status["order_close"]["check"] = json!("clear");
    status["order_close"]["complete"] = json!(false);
    assert!(!refused(&status, "order_close"));
    assert_eq!(m.get_order_close(), "cut");
    status["order_close"]["complete"] = json!(true);
    assert!(!refused(&status, "order_close"));
    assert_eq!(m.get_order_close(), "clear");
    status["operation"] = json!({"kind":"withdrawal","stage":"cancelled","closed":true});
    status["order_close"] = Value::Null;
    status["placed"] = json!({"state":"closed_unproved"});
    assert!(refused(&status, "funding_close") && refused(&status, "order_close"));
    assert_eq!(m.get_placed_state(), "closed");
    let closed = m.get_exchange_operation();
    status["operation"]["closed"] = json!(false);
    show_exchange(&app, &status);
    assert!(closed != m.get_exchange_operation(), "a closed withdrawal is not told as a cancelled one");
    Ok(())
}

/// A3.9: a deposit that waits for the exchange stays waiting while the
/// window's own request is in flight. Taken then, it would be dropped by the
/// busy check without a word.
#[test]
fn a_waiting_deposit_is_not_taken_while_the_window_is_busy() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    // the exchange is signed in and cannot take a deposit this moment
    let mut status = json!({"available":true,"enabled":true,"phase":"ready","signed_in":true,
        "actions":{"deposit":false},"free":{"GRIN":"4"}});
    show_exchange(&app, &status);
    assert!(m.get_signed_in() && !m.get_can_deposit());
    exchange_action(&app, "deposit_prepare", "2", "", "");
    assert_eq!(m.get_funding_pending(), "deposit");
    // another request of the window (the orders, say) is on its way
    m.set_exchange_requesting(true);
    status["actions"]["deposit"] = json!(true);
    show_exchange(&app, &status);
    assert!(m.get_exchange_ready() && m.get_can_deposit() && m.get_exchange_busy());
    assert_eq!(m.get_funding_pending(), "deposit", "the waiting deposit was dropped");
    assert!(STATE.with_borrow(|s| matches!(s.pending_funding, Some(PendingFunding::Deposit { .. }))));
    Ok(())
}

/// A withdrawal over Tor: shown before it is ordered, ordered with a fresh code
/// only, and told in the exchange's words.
#[test]
fn a_withdrawal_over_tor_is_read_before_it_is_ordered() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("live::marketplace::tests::a_withdrawal_over_tor_is_read_before_it_is_ordered");
    use i_slint_backend_testing::ElementHandle;
    let window = crate::keys_tests::window()?;
    let app = App::new()?;
    crate::glyphs::wire(&app.global());
    crate::set_language(&app, "en");
    app.set_live(true);
    app.set_page(1);
    app.show()?;
    let m = app.global::<Marketplace>();
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let seen = asked.clone();
    m.on_exchange_action(move |a, b, c, d| seen.borrow_mut().push(format!("{a}|{b}|{c}|{d}")));
    let address = format!("grin1{}", "q".repeat(58));
    let mut status = json!({"available":true,"enabled":true,"phase":"ready","route":"tor","signed_in":true,
        "actions":{"withdraw":true,"deposit":true},"funding":{"reason":""},"free":{"GRIN":"9000"},"by_tor":{"draft":null,"list":[]}});
    show_exchange(&app, &status);
    m.set_exchange_open(true);
    let shot = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
        let Some(dir) = std::env::var_os("GRINSIGHT_ACTIVITY_SHOT") else { return Ok(()) };
        for language in ["ru", "de"] {
            crate::set_language(&app, language);
            for (width, height, phone) in [(1280, 1300), (360, 1700)].map(|(w, h)| (w, h, w < 500)) {
                app.global::<crate::ui::Device>().set_phone(phone);
                window.set_size(slint::PhysicalSize::new(width, height));
                crate::snapshot::draw(&window, &std::path::Path::new(&dir).join(format!("tor-withdrawal-{name}-{language}-{width}.bmp")))?;
            }
        }
        app.global::<crate::ui::Device>().set_phone(false);
        crate::set_language(&app, "en");
        Ok(())
    };
    window.set_size(slint::PhysicalSize::new(1280, 1600));
    let find = |id: &str| { crate::keys_tests::draw(&window); ElementHandle::find_by_element_id(&app, id).next() };
    let press = |label: &str| -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::draw(&window);
        ElementHandle::find_by_accessible_label(&app, label).find(|it| it.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button))
            .ok_or_else(|| format!("no button {label}"))?.invoke_accessible_default_action();
        crate::keys_tests::draw(&window);
        Ok(())
    };
    press("Withdraw funds")?;
    press("Large sum or another address")?;
    shot("1-form")?;
    let check = find("TorWithdrawalBox::tor-check").ok_or("no check")?;
    assert_eq!(check.accessible_enabled(), Some(false), "no sum yet");
    let typed = |label: &str, text: &str| -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::draw(&window);
        ElementHandle::find_by_accessible_label(&app, label).filter(|it| it.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::TextInput))
            .last().ok_or_else(|| format!("no field {label}"))?.set_accessible_value(text);
        Ok(())
    };
    typed("Amount in GRIN", "5000")?;
    press("Check the terms")?;
    assert_eq!(asked.borrow().last().map(String::as_str), Some("tor_withdraw_prepare|5000|own|"));
    // the terms are not there yet, then they are; an address that is not whole is never shown
    status["by_tor"]["draft"] = json!({"draft_id":"ab".repeat(16),"amount":"5000","address":address,"own":true,"ready":false,"fee":null,"receive":null});
    show_exchange(&app, &status);
    assert!(!m.get_tor_draft().ready && find("TorWithdrawalBox::tor-confirm").is_none());
    status["by_tor"]["draft"] = json!({"draft_id":"ab".repeat(16),"amount":"5000","address":address,"own":true,"ready":true,"fee":"15.02","receive":"4984.98"});
    show_exchange(&app, &status);
    shot("2-review")?;
    assert_eq!(find("TorWithdrawalBox::tor-shown").and_then(|it| it.accessible_label()).as_deref(), Some(address.as_str()));
    assert_eq!(find("TorWithdrawalBox::tor-confirm").and_then(|it| it.accessible_enabled()), Some(false), "not without a code");
    assert_eq!(ElementHandle::find_by_accessible_label(&app, "Fresh 2FA code").filter(|it| it.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::TextInput)).count(), 1);
    typed("Fresh 2FA code", "123456")?;
    press("Confirm withdrawal")?;
    assert_eq!(asked.borrow().last().cloned(), Some(format!("tor_withdraw_confirm|{}||123456", "ab".repeat(16))));
    status["by_tor"] = json!({"draft":null,"list":[
        {"key":"k1","awaited":true,"id":12,"amount":"5000","receive":"4984.98","address":address,"own":true,"stand":"requested","at":1,"answered":false},
        {"key":"k2","closable":true,"other":true,"id":null,"amount":"3","receive":"2.971","address":address,"own":false,"stand":"unknown","at":1,"answered":false},
        {"key":"k3","over":true,"closable":true,"id":9,"amount":"4","receive":"3.968","address":"grin1short","own":false,"stand":"sent","at":1,"answered":false}]});
    show_exchange(&app, &status);
    assert!(m.get_tor_draft().id.is_empty());
    crate::keys_tests::draw(&window);
    assert_eq!(ElementHandle::find_by_element_id(&app, "TorWithdrawalLines::tor-stand").count(), 2);
    shot("3-list")?;
    // a stuck one is let go after a question only
    press("Stop following…")?;
    assert!(!asked.borrow().iter().any(|a| a.starts_with("tor_withdraw_close")));
    press("I have checked, stop following")?;
    assert_eq!(asked.borrow().last().map(String::as_str), Some("tor_withdraw_close|k2||"));
    // why the last one was not ordered stays until the next
    status["by_tor"]["said"] = json!("code");
    show_exchange(&app, &status);
    assert_eq!(m.get_tor_error(), "tor_code");
    // the account is gone from the screen, and so is this
    status["signed_in"] = json!(false);
    show_exchange(&app, &status);
    assert_eq!(slint::Model::row_count(&m.get_tor_withdrawals()), 0);
    app.hide()?;
    Ok(())
}

/// What the owner asks while the exchange is busy goes at the first free moment,
/// once, and not after the ground for it is gone.
#[test]
fn a_request_of_the_owner_waits_for_a_free_moment_and_goes_once() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    let mut status = json!({"available":true,"enabled":true,"phase":"ready","signed_in":true,"busy":true,
        "actions":{"trade":true,"order":false,"withdraw":false},"funding":{"reason":""}});
    let waiting = || STATE.with_borrow(|state| state.pending_ask.as_ref().map(|ask| ask.action.clone()));
    let order = || exchange_action(&app, "order_prepare", "GRIN-BTC:buy", "0.0000003", "5");
    m.set_market_name("GRIN-BTC".into());
    show_exchange(&app, &status);
    order();
    assert_eq!((waiting().as_deref(), m.get_ask_waiting().as_str()), (Some("order_prepare"), "order_prepare"));
    // the review is there: a second press is not kept for after it
    status["order"] = json!({"draft_id":"cd".repeat(16),"market":"GRIN-BTC","side":"buy","price":"0.0000003","qty":"5","total":"0.0000015","needs":{"asset":"BTC","amount":"0.0000015"}});
    show_exchange(&app, &status);
    assert!(m.get_has_draft() && waiting().is_none() && m.get_ask_waiting().is_empty());
    order();
    assert!(waiting().is_none());
    status["order"] = Value::Null;
    show_exchange(&app, &status);
    // another market meanwhile: that order is not the one on the screen
    order();
    m.set_market_name("GRIN-USDT".into());
    status["busy"] = json!(false);
    status["actions"] = json!({"trade":true,"order":true,"withdraw":true});
    show_exchange(&app, &status);
    assert!(waiting().is_none());
    // a code does not wait until it is worthless, and nothing waits after signing out
    status["busy"] = json!(true);
    status["actions"] = json!({"trade":true,"order":false,"withdraw":false});
    status["by_tor"] = json!({"draft":{"draft_id":"ab".repeat(16),"amount":"5","address":format!("grin1{}", "q".repeat(58)),"own":true,"ready":true,"fee":"1","receive":"4"},"list":[]});
    show_exchange(&app, &status);
    exchange_action(&app, "tor_withdraw_confirm", &"ab".repeat(16), "", "123456");
    assert_eq!(waiting().as_deref(), Some("tor_withdraw_confirm"));
    // another button of the page does not take its place
    exchange_action(&app, "tor_withdraw_close", "k", "", "");
    assert_eq!(waiting().as_deref(), Some("tor_withdraw_confirm"));
    STATE.with_borrow_mut(|state| if let Some(ask) = state.pending_ask.as_mut() {
        ask.at = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(PENDING_CODE_SECS + 1)).unwrap_or(ask.at);
    });
    show_exchange(&app, &status);
    assert_eq!((waiting(), m.get_tor_error().as_str()), (None, "tor_code_old"));
    // the terms on the screen are not asked for once more
    exchange_action(&app, "tor_withdraw_prepare", "5", "own", "");
    assert!(waiting().is_none());
    // closed deposits do not stand in the way; a closed exchange does, and says so
    let code = |status: &Value| {
        show_exchange(&app, status);
        exchange_action(&app, "tor_withdraw_confirm", &"ab".repeat(16), "", "123456");
        (waiting().is_some(), m.get_tor_error().to_string())
    };
    status["funding"] = json!({"reason":"deposit_closed"});
    assert_eq!(code(&status), (true, String::new()));
    STATE.with_borrow_mut(|state| state.pending_ask = None);
    status["funding"] = json!({"reason":"closed"});
    assert_eq!(code(&status), (false, "tor_not_sent".to_owned()));
    status["funding"] = json!({"reason":""});
    show_exchange(&app, &status);
    exchange_action(&app, "tor_withdraw_discard", "", "", "");
    assert!(waiting().is_some());
    // locking the wallet leaves no mark that would keep the buttons dead
    clear(&app);
    assert!(waiting().is_none() && m.get_ask_waiting().is_empty() && m.get_tor_error().is_empty());
    show_exchange(&app, &status);
    exchange_action(&app, "tor_withdraw_discard", "", "", "");
    assert!(waiting().is_some());
    status["signed_in"] = json!(false);
    show_exchange(&app, &status);
    assert!(waiting().is_none() && m.get_ask_waiting().is_empty());
    Ok(())
}

/// The wallet reads nine books in turn and is seldom idle through Tor. What the
/// owner asked for has the right of way: nothing is read before it.
#[test]
fn nothing_is_read_before_a_waiting_request() -> Result<(), Box<dyn std::error::Error>> {
    crate::keys_tests::window()?;
    let app = App::new()?;
    let m = app.global::<Marketplace>();
    show_exchange(&app, &json!({"available":true,"enabled":true,"phase":"ready","signed_in":true,
        "actions":{"deposit":false,"snapshot":true,"market":true,"orders":true}}));
    m.set_exchange_open(true);
    let now = unix_now();
    STATE.with_borrow_mut(|state| {
        state.markets = vec!["GRIN-BTC".into(), "ZMR-XMR".into()];
        state.exchange_snapshot_at = now;
    });
    let read = || exchange_refresh::next_read(&app, &m, now).map(|(method, _)| method);
    assert!(read().is_some(), "the orders, then the books");
    for waiting in ["deposit", "withdrawal"] {
        m.set_funding_pending(waiting.into());
        assert_eq!(read(), None);
    }
    // it may wait for the exchange to open: that is still looked at
    STATE.with_borrow_mut(|state| state.exchange_snapshot_at = now.saturating_sub(61));
    assert_eq!(read(), Some("host.exchange.snapshot"));
    STATE.with_borrow_mut(|state| state.exchange_snapshot_at = now);
    m.set_funding_pending("".into());
    m.set_ask_waiting("order_prepare".into());
    assert_eq!(read(), None);
    m.set_ask_waiting("".into());
    assert!(read().is_some());
    Ok(())
}

#[test]
fn drafts_are_bounded_and_use_the_canonical_category_and_amount() -> TestResult {
    let draft = Draft {
        title: " Test listing ",
        text: "Description",
        category: "trade",
        price: "12345.67",
        place: "Town",
        tags: "camera, optics",
        icon: "camera",
        notifications: false,
    };
    let params = draft_params(&draft, "en", true).checked()?;
    assert_eq!(field(&params, "title"), "Test listing");
    assert_eq!(field(&params, "category"), "swap");
    assert_eq!(field(&params, "icon"), "camera");
    assert!(params.get("photos").is_none());
    assert_eq!(field(&params, "price"), "12345.67");
    assert!(flag(&params, "direct_confirmed"));
    assert_eq!(params.get("notifications").and_then(Value::as_bool), Some(false));
    let draft = Draft {
        tags: "1,2,3,4,5",
        ..draft
    };
    assert!(draft_params(&draft, "en", true).is_none());
    Ok(())
}

#[test]
fn a_contact_for_the_address_book_is_a_listing_without_a_price() -> TestResult {
    let draft = Draft {
        title: "Anna",
        text: "Sells honey, answers in the evening",
        category: "people",
        price: "",
        place: "",
        tags: "",
        icon: "other",
        notifications: true,
    };
    let params = draft_params(&draft, "en", false).checked()?;
    assert_eq!(field(&params, "category"), "people");
    assert!(params.get("icon").is_none());
    assert!(params.get("price").is_some_and(Value::is_null));
    Ok(())
}

#[test]
fn old_listing_keeps_only_a_warning_flag_and_a_builtin_icon() -> TestResult {
    let mut row = json!({"id":"ab".repeat(32),"title":"Camera","category":"sell",
        "icon":"https://invalid.example/image","photos":[{"url":"https://invalid.example/old"}]});
    let old = listing(&row).checked()?;
    assert!(old.legacy_photos);
    assert_eq!(old.icon, "other");
    row["photos"] = json!([]);
    row["icon"] = json!("camera");
    let new = listing(&row).checked()?;
    assert!(!new.legacy_photos);
    assert_eq!(new.icon, "camera");
    Ok(())
}

#[test]
fn board_delivery_is_shown_only_when_confirmed_by_the_relay() -> TestResult {
    let id = "ab".repeat(32);
    for (incoming, state, label) in [
        (false, "accepted", "Relay accepted the message"),
        (false, "unknown", "Relay acknowledgement is missing"),
        (false, "", "Relay acknowledgement is missing"),
        (false, "refused", "Relay refused the reply"),
        (true, "accepted", ""),
    ] {
        let row = display_message(&json!({"id":id,"kind":"text","text":"test","incoming":incoming,"delivery":state}), true).checked()?;
        assert_eq!(row.delivery, label);
    }
    Ok(())
}

#[test]
fn board_glaux5_shows_i2p_and_optional_ip_before_acceptance_without_raw_json() -> TestResult {
    let address = format!("{}.b32.i2p", "a".repeat(52));
    let message = |contact: Value| {
        let card = format!("glaux5:{}", json!({"invite":{"contact":contact},"signature":"must-stay-hidden"}));
        display_message(&json!({"id":"ab".repeat(32),"kind":"glaux_offer","incoming":true,"name":"Ada","text":card}), true)
    };
    let strict = message(json!({"i2p":address})).checked()?;
    assert!(strict.incoming && !strict.reviewed);
    assert_eq!(strict.text.as_str(), format!("Ada\nI2P · {address}"));
    let mixed = message(json!({"i2p":address,"endpoint":"[::1]:9000"})).checked()?;
    assert!(mixed.incoming && !mixed.reviewed);
    assert_eq!(mixed.text.as_str(), format!("Ada\nI2P · {address}\nIP · [::1]:9000"));
    assert!(message(json!({"i2p":"invalid"})).is_none());
    assert!(message(json!({"i2p":address,"endpoint":"host:9000"})).is_none());
    Ok(())
}

#[test]
fn an_accepted_card_tells_the_other_name_its_contact_got() -> TestResult {
    let id = "ab".repeat(32);
    let row = || display_message(&json!({"id":id,"kind":"text","text":"Alice","incoming":true}), true);
    let names = BTreeMap::from([(id.clone(), "Alice · q3k9xz".to_owned())]);
    let told = with_saved_name(row().checked()?, &names).text;
    assert!(told.starts_with("Alice\n") && told.contains("Alice · q3k9xz"), "{told}");
    assert_eq!(with_saved_name(row().checked()?, &BTreeMap::new()).text, "Alice");
    Ok(())
}

#[test]
fn ordinary_text_never_becomes_a_private_accept_action() -> TestResult {
    let id = "ab".repeat(32);
    let link = "grinsight:contact?not-a-valid-card";
    let ordinary = display_message(
        &json!({"id": id, "kind":"text", "text":link, "incoming":true}),
        true,
    )
    .checked()?;
    assert_eq!(ordinary.kind, "text");
    assert!(display_message(
        &json!({"id": id, "kind":"contact_card", "text":link, "incoming":true}),
        true
    )
    .is_none());
    assert!(display_message(
        &json!({"id": id, "kind":"glaux_offer", "text":link, "incoming":true}),
        true
    )
    .is_none());
    Ok(())
}

#[test]
fn the_price_has_the_side_of_btc_only_beside_another() {
    let quote = |asset: &str, last: &str| ExchangeQuote { asset: asset.into(), last: last.into(), ..Default::default() };
    let sides = |quotes: &[ExchangeQuote]| super::exchange_view::price_sides(quotes);
    let words = |one: &str, two: &str| (one.to_owned(), two.to_owned());
    assert_eq!(sides(&[quote("BTC", "0.00000018"), quote("USDT", "0.0139")]), words("0.0139 USDT", "0.00000018 BTC"));
    assert_eq!(sides(&[quote("BTC", "0.00000018"), quote("USDT", "")]), words("0.00000018 BTC", ""));
    assert_eq!(sides(&[quote("BTC", ""), quote("USDT", "0.0139")]), words("0.0139 USDT", ""));
    assert_eq!(sides(&[]), words("", ""));
}

#[test]
fn recent_trade_requires_time_and_does_not_change_the_listing_amount() -> TestResult {
    let summary =
        json!({"name":"GRIN-USDT", "base":"GRIN", "quote":"USDT", "last_price":"100"});
    let now = 100_000;
    let missing = quote(&summary, None, now).checked()?;
    assert!(missing.rate.is_empty());
    assert!(missing.stale);
    let detail = json!({"market":"GRIN-USDT", "checked_at": now, "traded_at": 99_099, "status":"recent", "price":"0.0025"});
    let recent = quote(&summary, Some(&detail), now).checked()?;
    assert!(recent.stale);
    assert!(listing_quote("2.00", &recent)
        .checked()?
        .starts_with("≈ 0.005 USDT · OrkoSwap"));
    let absent = json!({"market":"GRIN-USDT", "checked_at": now, "status":"no_recent_trades"});
    let absent = quote(&summary, Some(&absent), now).checked()?;
    assert!(absent.rate.is_empty());
    assert!(listing_quote("2.00", &absent).is_none());
    Ok(())
}

#[test]
fn saved_listings_say_so_until_a_relay_answers() -> TestResult {
    crate::keys_tests::window().checked()?;
    let app = App::new().checked()?;
    let m = app.global::<Marketplace>();
    let status = |read: Value, others: bool| json!({
        "available": true, "enabled": true, "phase": "ready", "route": "tor",
        "feed_read": read, "feed_others": others, "feed_saved_at": unix_now().saturating_sub(720),
    });
    show_board_status(&app, Ok(status(Value::Null, false)));
    assert!(m.get_feed_kept().contains("12"));
    assert_eq!(m.get_feed_state(), "loading");
    show_board_status(&app, Ok(status(json!(false), false)));
    assert!(m.get_feed_kept().contains("12"));
    // the answer was about the other part of the board
    show_board_status(&app, Ok(status(Value::Null, true)));
    assert_eq!(m.get_feed_kept(), "");
    show_board_status(&app, Ok(status(json!(true), false)));
    assert_eq!(m.get_feed_kept(), "");
    Ok(())
}
