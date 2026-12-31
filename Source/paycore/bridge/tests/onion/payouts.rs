//! Payouts taken with nobody at the screen (ADR-068).
use super::*;
use fly_paycore_bridge::{ONION_MAX_EXPECTED, PAYOUT_MIN_THRESHOLD};
use std::collections::BTreeSet;

/// What one block of 1024 key numbers costs the disk (ADR-075). Nothing else
/// is written for a payout, however many are asked for.
const KEY_BLOCK_OPS: u64 = 4;

fn switch(w: &mut Wallet, least: Option<u64>) -> TestResult<Result<Value, Value>> {
    w.rpc("paycore.onion.payouts", match least {
        Some(least) => json!({"on": true, "min_amount": least.to_string()}),
        None => json!({"on": false}),
    })
}

/// A request whose sender is still connected.
fn connected(tor: &Rc<RefCell<Tor>>, at: &Wallet, slate: &Value) -> TestResult<u64> {
    arrive(tor, at, &receive_tx(slate))
}

/// The same request under another number: what it costs a stranger to ask.
fn renumbered(slate: &Value, n: u32) -> TestResult<Value> {
    let mut slate = slate.clone();
    *slate.get_mut("id").checked()? = json!(format!("0436430c-2b02-624c-2032-{n:012x}"));
    Ok(slate)
}

/// A request for `amount` that no wallet has to be able to pay.
fn empty(slate: &Value, n: u32, amount: u64) -> TestResult<Value> {
    let mut slate = renumbered(slate, n)?;
    *slate.get_mut("amt").checked()? = json!(amount.to_string());
    Ok(slate)
}

fn last_answer(tor: &Rc<RefCell<Tor>>) -> TestResult<Value> {
    Ok(serde_json::from_str(tor.borrow().answers.last().checked()?).checked()?)
}

fn last_refusal(tor: &Rc<RefCell<Tor>>) -> TestResult<String> {
    Ok(last_answer(tor)?.pointer("/error/message").and_then(Value::as_str).checked()?.to_owned())
}

fn asks(w: &mut Wallet) -> TestResult<Vec<Value>> {
    Ok(w.status()?.get("asks").and_then(Value::as_array).checked()?.clone())
}

fn total(w: &mut Wallet) -> TestResult<u64> {
    let got = w.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    let part = |name: &str| -> TestResult<u64> { Ok(got.get(name).and_then(Value::as_str).checked()?.parse().checked()?) };
    Ok(part("immature")?.checked_add(part("spendable")?).checked()?)
}

#[test]
fn a_payout_is_answered_at_once_and_its_money_is_found_by_the_scan() -> TestResult {
    let World { tor, mut a, mut b, mut chain } = world()?;
    assert_eq!(b.status()?.pointer("/payouts/on"), Some(&json!(false)), "off until the owner says so");
    let ops = b.sim.ops();
    let told = switch(&mut b, Some(GRIN))?.checked()?;
    assert_eq!(told.get("payouts"), Some(&json!({"on": true, "min_amount": GRIN.to_string(), "ready": true})));
    let p = prepare(&mut a, &b.address, GRIN)?;
    let op = p.get("op").checked()?;
    a.rpc("paycore.onion.send", json!({"op": op}))?.checked()?;
    assert_eq!(b.pump()?, vec!["payout_answered"]);
    assert!(asks(&mut b)?.is_empty());
    assert_eq!(b.sim.ops(), ops + KEY_BLOCK_OPS, "a payout writes only the numbers its key is from");
    assert_eq!(b.sim.file("automatic-keys").checked()?.len(), 8);
    assert_eq!(total(&mut b)?, 0, "nothing is shown before the chain has it");
    assert_eq!(a.pump()?, vec!["reply_held"]);
    let fin = a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
    chain.mine(&unhex(fin.get("tx").and_then(Value::as_str).checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!(total(&mut b)?, GRIN);
    assert_eq!(send_state(&mut a, op)?.get("state"), Some(&json!("confirmed")));
    // told apart from other money without a record by the kind of its key
    let told = |w: &mut Wallet| -> TestResult<Vec<(String, bool)>> {
        Ok(w.rpc("paycore.history", json!({}))?.checked()?.get("found").and_then(Value::as_array).checked()?.iter()
            .map(|o| (o["amount"].as_str().unwrap_or_default().to_owned(), o["automatic"] == true)).collect())
    };
    assert_eq!(told(&mut b)?, [(GRIN.to_string(), true)]);
    assert!(told(&mut a)?.iter().all(|(_, automatic)| !automatic), "old money is no payout");
    drop(tor);
    Ok(())
}

#[test]
fn a_hundred_requests_nobody_pays_leave_the_wallet_as_it_was() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    switch(&mut b, Some(GRIN))?.checked()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    let ops = b.sim.ops();
    let mut kinds = BTreeMap::<String, u32>::new();
    for n in 0..100 {
        connected(&tor, &b, &renumbered(&slate, n)?)?;
        for kind in b.pump()? {
            *kinds.entry(kind).or_default() += 1;
        }
    }
    assert!(kinds.contains_key("payout_answered") && kinds.keys().all(|kind| ["dropped", "payout_answered"].contains(&kind.as_str())), "{kinds:?}");
    assert_eq!(kinds.values().sum::<u32>(), 100);
    // which of them were over the budget depends on the speed of the machine
    let busy = tor.borrow().answers.iter().filter(|a| a.contains("the wallet is busy, try again later")).count();
    assert_eq!(u32::try_from(busy).ok(), Some(kinds.get("dropped").copied().unwrap_or_default()));
    assert!(asks(&mut b)?.is_empty(), "a flood became questions to the owner");
    assert_eq!(b.sim.ops(), ops + KEY_BLOCK_OPS, "one block of numbers serves them all");
    assert_eq!(b.sim.file("automatic-keys").checked()?.len(), 8);
    // a payment by hand is taken as ever
    switch(&mut b, None)?.checked()?;
    let p = prepare(&mut a, &b.address, GRIN / 2)?;
    a.rpc("paycore.onion.send", json!({"op": p.get("op").checked()?}))?.checked()?;
    b.approve_request()
}

#[test]
fn what_is_small_or_comes_without_a_known_chain_waits_for_the_owner() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    for least in [0, 1, PAYOUT_MIN_THRESHOLD - 1] {
        assert!(switch(&mut b, Some(least))?.is_err(), "{least}");
        assert_eq!(b.status()?.pointer("/payouts/on"), Some(&json!(false)));
    }
    assert!(b.rpc("paycore.onion.payouts", json!({"on": true}))?.is_err());
    switch(&mut b, Some(2 * GRIN))?.checked()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    let signed = b.signatures();
    connected(&tor, &b, &empty(&slate, 1, 2 * GRIN - 1)?)?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let tip = b.sel.replace(None);
    connected(&tor, &b, &empty(&slate, 2, 2 * GRIN)?)?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.status()?.pointer("/payouts/ready"), Some(&json!(false)));
    assert_eq!(b.signatures(), signed);
    b.sel.set(tip);
    connected(&tor, &b, &empty(&slate, 3, 2 * GRIN)?)?;
    assert_eq!(b.pump()?, vec!["payout_answered"]);
    // nobody waits for the answer any more: nothing is signed
    let signed = b.signatures();
    let gone = arrive(&tor, &b, &receive_tx(&empty(&slate, 4, 2 * GRIN)?))?;
    tor.borrow_mut().back.remove(&gone);
    assert_eq!(b.pump()?, vec!["dropped"]);
    assert_eq!(b.signatures(), signed);
    Ok(())
}

#[test]
fn a_repeated_request_gets_its_standing_reply_or_none() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    let slate = slate_of(&p)?;
    a.rpc("paycore.onion.send", json!({"op": p.get("op").checked()?}))?.checked()?;
    b.approve_request()?;
    let by_hand = last_answer(&tor)?.pointer("/result/Ok").checked()?.clone();
    switch(&mut b, Some(GRIN))?.checked()?;
    let signed = b.signatures();
    connected(&tor, &b, &slate)?;
    assert_eq!(b.pump()?, vec!["reply_repeated"]);
    assert_eq!(last_answer(&tor)?.pointer("/result/Ok"), Some(&by_hand));
    // the number of a known payment with another content
    let mut other = slate.clone();
    *other.get_mut("amt").checked()? = json!((3 * GRIN).to_string());
    connected(&tor, &b, &other)?;
    assert_eq!(b.pump()?, vec!["dropped"]);
    // the owner gave this payment up
    b.rpc("paycore.receive.abandon", json!({"slate_id": b.b.core().incomings().first().map(|i| hex(&i.0)).checked()?}))?.checked()?;
    connected(&tor, &b, &slate)?;
    assert_eq!(b.pump()?, vec!["dropped"]);
    assert_eq!(last_refusal(&tor)?, "this payment was already handled");
    assert_eq!(b.signatures(), signed, "a repeated request was signed anew");

    // answered by itself: the same number is answered again with another key
    let new = empty(&slate, 9, 2 * GRIN)?;
    connected(&tor, &b, &new)?;
    assert_eq!(b.pump()?, vec!["payout_answered"]);
    let first = last_answer(&tor)?;
    connected(&tor, &b, &new)?;
    assert_eq!(b.pump()?, vec!["payout_answered"]);
    assert_ne!(last_answer(&tor)?.pointer("/result/Ok/sigs"), first.pointer("/result/Ok/sigs"));
    // and it never becomes a question to the owner or to the till
    connected(&tor, &b, &empty(&slate, 9, GRIN / 2)?)?;
    b.sel.set(None);
    connected(&tor, &b, &new)?;
    b.b.set_onion_expected(Some(BTreeSet::from([2 * GRIN])));
    assert_eq!(b.pump()?, vec!["dropped", "dropped"]);
    assert!(asks(&mut b)?.is_empty());
    Ok(())
}

#[test]
fn payouts_and_the_contacts_have_separate_switches() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    let mut n = 0;
    for contacts in [false, true] {
        for payouts in [false, true] {
            b.rpc("paycore.receive.set_auto", json!({"on": contacts}))?.checked()?;
            switch(&mut b, payouts.then_some(GRIN))?.checked()?;
            assert_eq!(b.b.core().auto_receive_since().is_some(), contacts);
            n += 1;
            let id = connected(&tor, &b, &renumbered(&slate, n)?)?;
            assert_eq!(b.pump()?, vec![if payouts { "payout_answered" } else { "needs_approval" }], "{contacts} {payouts}");
            if !payouts {
                b.rpc("paycore.onion.decline", json!({"id": id}))?.checked()?;
            }
            // what the contacts are answered with asks for its own switch only
            let text = serde_json::to_string(&renumbered(&slate, n + 100)?).checked()?;
            assert_eq!(b.b.core().receive_stateless_with_output(text.as_bytes(), 0).is_ok(), contacts, "{contacts} {payouts}");
        }
    }
    Ok(())
}

/// The window of a phone was locked while the wallet was busy: the word that
/// ends payouts was not heard, and still nothing is taken.
#[test]
fn nothing_is_taken_while_the_host_holds_it() -> TestResult {
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
    let World { tor, mut a, mut b, .. } = world()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    let held = Arc::new(AtomicBool::new(false));
    b.b.set_payouts_hold(held.clone());
    switch(&mut b, Some(GRIN))?.checked()?;
    held.store(true, Ordering::SeqCst);
    connected(&tor, &b, &renumbered(&slate, 1)?)?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.status()?.pointer("/payouts/ready"), Some(&json!(false)));
    held.store(false, Ordering::SeqCst);
    connected(&tor, &b, &renumbered(&slate, 2)?)?;
    assert_eq!(b.pump()?, vec!["payout_answered"]);
    Ok(())
}

#[test]
fn the_sum_of_an_open_order_has_a_place_and_is_no_payout() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    b.b.set_onion_expected(Some((0..5).map(|n| 7 * GRIN + n).collect()));
    for n in 0..5 {
        connected(&tor, &b, &empty(&slate, n, GRIN)?)?;
    }
    assert_eq!(b.pump()?, vec!["needs_approval", "needs_approval", "needs_approval", "dropped", "dropped"]);
    // the buyer comes to a wallet a stranger has filled
    switch(&mut b, Some(GRIN))?.checked()?;
    connected(&tor, &b, &empty(&slate, 10, 7 * GRIN)?)?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let order = asks(&mut b)?.last().checked()?.clone();
    assert_eq!(order.get("amount"), Some(&json!((7 * GRIN).to_string())));
    // a second payment of one sum has no place of its own
    connected(&tor, &b, &empty(&slate, 11, 7 * GRIN)?)?;
    assert_eq!(b.pump()?, vec!["dropped"]);
    for n in 1..5 {
        connected(&tor, &b, &empty(&slate, 11 + n, 7 * GRIN + u64::from(n))?)?;
    }
    assert_eq!(b.pump()?, vec!["needs_approval", "needs_approval", "needs_approval", "dropped"]);
    assert_eq!(asks(&mut b)?.len(), ONION_MAX_ASKS + ONION_MAX_EXPECTED);
    b.rpc("paycore.onion.accept", approval(&order))?.checked()?;
    Ok(())
}

/// The sum of a withdrawal ordered from an exchange (ADR-090): a wallet that
/// strangers have filled still has a place for it, it is no payout of a pool,
/// and it may be answered only at a known chain and an unlocked window.
#[test]
fn the_sum_of_a_withdrawal_has_a_place_and_waits_for_the_host() -> TestResult {
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
    let World { tor, mut a, mut b, .. } = world()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    b.b.set_onion_withdrawals(BTreeSet::from([9 * GRIN]));
    for n in 0..4 {
        connected(&tor, &b, &empty(&slate, n, GRIN)?)?;
    }
    assert_eq!(b.pump()?, vec!["needs_approval", "needs_approval", "needs_approval", "dropped"]);
    switch(&mut b, Some(GRIN))?.checked()?;
    connected(&tor, &b, &empty(&slate, 10, 9 * GRIN)?)?;
    connected(&tor, &b, &empty(&slate, 11, 9 * GRIN + 1)?)?;
    assert_eq!(b.pump()?, vec!["needs_approval", "payout_answered"], "the exact sum alone");
    assert!(b.b.onion_waiting().any(|(.., sum)| sum == 9 * GRIN));
    assert!(b.b.withdrawal_may_accept());
    let tip = b.sel.replace(None);
    assert!(!b.b.withdrawal_may_accept(), "not without a known chain");
    b.sel.set(tip);
    let held = Arc::new(AtomicBool::new(true));
    b.b.set_payouts_hold(held.clone());
    assert!(!b.b.withdrawal_may_accept(), "not while the window is locked");
    held.store(false, Ordering::SeqCst);
    assert!(b.b.withdrawal_may_accept());
    // over: a later payment of the sum is one like any other
    b.b.set_onion_withdrawals(BTreeSet::new());
    connected(&tor, &b, &empty(&slate, 12, 9 * GRIN)?)?;
    assert_eq!(b.pump()?, vec!["payout_answered"]);
    Ok(())
}

/// Payouts and the till are never on together, and with the till on nothing is
/// answered here: every payment waits for the till or the owner.
#[test]
fn the_permission_of_the_till_ends_that_of_payouts() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    switch(&mut b, Some(GRIN))?.checked()?;
    let till = |b: &mut Wallet| b.rpc("paycore.onion.payouts", json!({"on": true, "till": true}));
    let told = till(&mut b)?.checked()?;
    assert_eq!(told.get("payouts"), Some(&json!({"on": false, "till": true, "ready": true})));
    assert!(b.b.till_may_accept());
    connected(&tor, &b, &slate)?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.b.onion_waiting().map(|(.., sum)| sum).collect::<Vec<_>>(), [GRIN]);
    let tip = b.sel.replace(None);
    assert!(!b.b.till_may_accept(), "not without a known chain");
    b.sel.set(tip);
    switch(&mut b, Some(GRIN))?.checked()?;
    assert!(!b.b.till_may_accept());
    // each is ended by its own name only, and both without one
    let end = |b: &mut Wallet, till: bool| b.rpc("paycore.onion.payouts", json!({"on": false, "till": till}));
    end(&mut b, true)?.checked()?;
    assert_eq!(b.status()?.pointer("/payouts/on"), Some(&json!(true)));
    till(&mut b)?.checked()?;
    end(&mut b, false)?.checked()?;
    assert!(b.b.till_may_accept());
    end(&mut b, true)?.checked()?;
    assert!(!b.b.till_may_accept());
    till(&mut b)?.checked()?;
    switch(&mut b, None)?.checked()?;
    assert!(!b.b.till_may_accept());
    // the buyer's wallet lost the reply and asks again
    till(&mut b)?.checked()?;
    let ask = asks(&mut b)?.first().checked()?.clone();
    b.rpc("paycore.onion.accept", approval(&ask))?.checked()?;
    let signed = b.signatures();
    connected(&tor, &b, &slate)?;
    assert_eq!(b.pump()?, vec!["reply_repeated"]);
    assert_eq!(b.signatures(), signed);
    b.b.set_onion_expected(None);
    assert!(till(&mut b)?.is_err());
    Ok(())
}

/// An accepted payment that was given up is still seen when it is paid.
#[test]
fn a_payment_given_up_is_found_when_it_comes_late() -> TestResult {
    let World { mut a, mut b, mut chain, .. } = world()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    let op = p.get("op").checked()?;
    a.rpc("paycore.onion.send", json!({"op": op}))?.checked()?;
    b.approve_request()?;
    let (id, ..) = *b.b.core().incomings().first().checked()?;
    chain.empty(10, &mut [&mut a, &mut b])?;
    b.rpc("paycore.receive.abandon", json!({"slate_id": hex(&id)}))?.checked()?;
    assert_eq!(b.b.core().incoming_kernel_height(&id), None);
    assert_eq!(a.pump()?, vec!["reply_held"]);
    let fin = a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
    chain.mine(&unhex(fin.get("tx").and_then(Value::as_str).checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!(b.b.core().incoming_kernel_height(&id), Some(chain.height));
    let settled = |b: &mut Wallet| -> TestResult<Value> {
        Ok(b.rpc("paycore.history", json!({}))?.checked()?.pointer("/incoming/0/found_settled").checked()?.clone())
    };
    assert_eq!(settled(&mut b)?, false);
    chain.empty(2, &mut [&mut a, &mut b])?;
    assert_eq!(settled(&mut b)?, true, "it lies as deep as any received payment");
    Ok(())
}

/// A payment the chain already has is never answered again, also when a new
/// anchor kept the wallet from binding it to its record.
#[test]
fn a_paid_request_is_not_answered_again() -> TestResult {
    for anchored in [false, true] {
        let World { tor, mut a, mut b, mut chain } = world()?;
        let p = prepare(&mut a, &b.address, GRIN)?;
        let op = p.get("op").checked()?;
        a.rpc("paycore.onion.send", json!({"op": op}))?.checked()?;
        b.approve_request()?;
        assert_eq!(a.pump()?, vec!["reply_held"]);
        let fin = a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
        chain.empty(2, &mut [&mut a, &mut b])?;
        if anchored {
            b.b.core_mut().chain_reanchor(chain.height, chain.tip().1).checked()?;
        }
        chain.mine(&unhex(fin.get("tx").and_then(Value::as_str).checked()?)?, &mut [&mut a, &mut b])?;
        switch(&mut b, Some(GRIN))?.checked()?;
        let signed = b.signatures();
        connected(&tor, &b, &slate_of(&p)?)?;
        assert_eq!(b.pump()?, vec!["dropped"], "{anchored}");
        assert_eq!(last_refusal(&tor)?, "this payment was already handled");
        assert_eq!(b.signatures(), signed);
    }
    Ok(())
}

#[test]
fn a_new_wallet_and_an_unreadable_till_take_no_payouts() -> TestResult {
    let World { tor, mut a, b, .. } = world()?;
    let slate = slate_of(&prepare(&mut a, &b.address, GRIN)?)?;
    // the chain layer is ready, this wallet has not read a block yet
    let mut new = Wallet::new(3, &tor)?;
    new.sel.set(Some((5, [5; 32])));
    let told = switch(&mut new, Some(GRIN))?.checked()?;
    assert_eq!(told.pointer("/payouts/ready"), Some(&json!(false)));
    connected(&tor, &new, &slate)?;
    assert_eq!(new.pump()?, vec!["needs_approval"]);
    let mut b = b;
    switch(&mut b, Some(GRIN))?.checked()?;
    b.b.set_onion_expected(None);
    connected(&tor, &b, &slate)?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let refused = switch(&mut b, Some(GRIN))?.checked_error()?;
    assert_eq!(refused.pointer("/data/reason"), Some(&json!("the orders of the till cannot be read")));
    Ok(())
}
