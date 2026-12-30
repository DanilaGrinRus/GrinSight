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
