//! The money is locked, the letters go on (ADR-098).
use super::*;
use std::sync::{Arc, Mutex};

type Slot = Arc<Mutex<Option<Box<ExtKeychain>>>>;

fn slot(w: &mut Wallet) -> TestResult<Slot> {
    let slot = Slot::default();
    w.b()?.set_money_keys(slot.clone());
    Ok(slot)
}
fn lay(slot: &Slot, seed: u8) -> TestResult {
    *slot.lock().ok().checked()? = Some(Box::new(kc(seed)?));
    Ok(())
}
fn reason(error: &Value) -> Option<&str> { error.pointer("/data/reason").and_then(Value::as_str) }
fn kind(error: &Value) -> Option<&str> { error.pointer("/data/kind").and_then(Value::as_str) }

/// A payment that comes while the money is locked waits with its transport,
/// letters behind it arrive, and it is answered once after the password.
#[test]
fn a_payment_waits_for_the_password_and_letters_do_not() -> TestResult {
    let World { mut a, mut b, relay, mut chain } = world(true)?;
    let keys = slot(&mut b)?;
    b.rpc("paycore.money.lock", json!({}))?.checked()?;
    for _ in 0..3 {
        prepare(&mut a, 2, GRIN / 2)?;
    }
    a.rpc("paycore.messages.send", json!({"key": hex(&contact(2)?), "text": "hello"}))?.checked()?;
    for _ in 0..3 { a.rpc("paycore.delivery.pump", json!({"now": true}))?.checked()?; }
    let (signed, published) = (b.signatures()?, relay.borrow().publishes);
    let mut heard = Vec::new();
    for _ in 0..3 { heard.extend(b.kinds()?); }
    assert_eq!(heard.iter().filter(|k| *k == "message").count(), 1, "{heard:?}");
    assert!(heard.iter().all(|k| ["message", "waits_for_password", "deferred"].contains(&k.as_str())), "{heard:?}");
    assert_eq!(heard.iter().filter(|k| *k == "waits_for_password").count(), 3, "each is told of once: {heard:?}");
    assert_eq!((b.signatures()?, relay.borrow().publishes), (signed, published));

    // the chain went on meanwhile; the wallet reads nothing of it
    let info = b.rpc("paycore.info", json!({}))?.checked()?;
    assert_eq!(info.get("money_locked"), Some(&json!(true)));
    assert_eq!(b.rpc("paycore.chain.sync", json!({}))?.checked()?.get("more"), Some(&json!(false)));

    lay(&keys, 2)?;
    b.rpc("paycore.money.unlock", json!({}))?.checked()?;
    assert!(keys.lock().ok().checked()?.is_none());
    let mut answered = Vec::new();
    for _ in 0..4 { answered.extend(b.kinds()?); }
    assert_eq!(answered.iter().filter(|k| *k == "payment_answered").count(), 3, "{answered:?}");
    assert_eq!(relay.borrow().publishes, published + 3);
    chain.empty(1, &mut [&mut a, &mut b])?;
    Ok(())
}

/// With a payment under way the owner is asked; giving it up returns the
/// reserve, and the reply that comes later signs nothing.
#[test]
fn giving_up_a_payment_under_way_returns_its_reserve() -> TestResult {
    let World { mut a, mut b, .. } = world(true)?;
    let keys = slot(&mut a)?;
    let payment = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let refused = a.rpc("paycore.money.lock", json!({}))?.err().checked()?;
    assert_eq!(reason(&refused), Some(fly_paycore_wallet::PAYMENT_UNDER_WAY));
    let state = a.rpc("paycore.money.status", json!({}))?.checked()?;
    assert_eq!((state.get("locked"), state.pointer("/sends_under_way/0")), (Some(&json!(false)), payment.get("op")));
    assert!(a.b()?.core().balance().reserved > 0);

    a.rpc("paycore.money.lock", json!({"give_up": true}))?.checked()?;
    assert_eq!(a.b()?.core().balance().reserved, 0);
    assert_eq!(status(&mut a, &payment["op"])?["state"], "cancelled");
    b.kinds()?;
    let signed = a.signatures()?;
    a.kinds()?;
    lay(&keys, 1)?;
    a.rpc("paycore.money.unlock", json!({}))?.checked()?;
    a.kinds()?;
    assert_eq!(a.signatures()?, signed);
    assert_eq!(status(&mut a, &payment["op"])?["state"], "cancelled");
    Ok(())
}

/// Every refusal names the lock, and no request unlocks by itself.
#[test]
fn only_the_key_that_was_laid_down_unlocks() -> TestResult {
    let World { mut a, .. } = world(false)?;
    let keys = slot(&mut a)?;
    a.rpc("paycore.money.lock", json!({}))?.checked()?;
    for (method, params) in [
        ("paycore.send.prepare", json!({"amount": GRIN.to_string()})),
        ("paycore.invoice.issue", json!({"amount": GRIN.to_string()})),
        ("paycore.receive.draft", json!({"slate": "x"})),
        ("paycore.money.unlock", json!({})),
        ("paycore.onion.payouts", json!({"on": true, "min_amount": (2 * GRIN).to_string()})),
    ] {
        let error = a.rpc(method, params)?.err().checked()?;
        assert_eq!(kind(&error), Some("money_locked"), "{method}: {error}");
    }
    a.rpc("paycore.address", json!({}))?.checked()?;
    a.rpc("paycore.history", json!({}))?.checked()?;
    lay(&keys, 2)?;
    let error = a.rpc("paycore.money.unlock", json!({}))?.err().checked()?;
    assert_eq!(kind(&error), Some("conflict"));
    assert!(keys.lock().ok().checked()?.is_none(), "a wrong key is not left lying");
    assert!(a.b()?.core().money_locked());
    Ok(())
}

/// A reply that was approved before the money was locked still goes out: it is
/// signed and sealed, and the sender waits for it.
#[test]
fn an_approved_reply_goes_on_while_the_money_is_locked() -> TestResult {
    for auto in [true, false] {
        let World { mut a, mut b, relay, .. } = world(auto)?;
        slot(&mut b)?;
        prepare(&mut a, 2, GRIN)?;
        a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        if !auto {
            let asked = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
            let ask = asked.pointer("/events/0").checked()?.clone();
            let draft = b.rpc("paycore.receive.draft", json!({"slate": ask["slate"]}))?.checked()?;
            relay.borrow_mut().mode = Mode::Down;
            let sent = b.rpc("paycore.delivery.reply", json!({"id": ask["id"], "slate": draft["slate"]}))?.checked()?;
            assert_eq!(sent["sent"], false);
        } else {
            relay.borrow_mut().mode = Mode::Down;
            assert_eq!(b.kinds()?, ["reply_pending"]);
        }
        let signed = b.signatures()?;
        b.rpc("paycore.money.lock", json!({}))?.checked()?;
        relay.borrow_mut().mode = Mode::Up;
        let at = b.hands.clock().now();
        b.hands.show(at + Duration::from_secs(600));
        let mut heard = Vec::new();
        for _ in 0..3 { heard.extend(b.kinds()?); }
        assert!(heard.iter().any(|k| k == "payment_answered"), "auto {auto}: {heard:?}");
        assert_eq!(b.signatures()?, signed);
        assert!(a.kinds()?.iter().any(|k| k == "reply_held" || k == "reply_signed"));
    }
    Ok(())
}

/// A receipt does not run out while the blocks are not read: it may have been
/// paid in one of them.
#[test]
fn a_receipt_does_not_run_out_while_blocks_are_missed() -> TestResult {
    let World { mut a, mut b, .. } = world(false)?;
    let keys = slot(&mut b)?;
    let sent = a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
    b.rpc("paycore.receive.draft", json!({"slate": sent["slate"]}))?.checked()?;
    b.rpc("paycore.money.lock", json!({}))?.checked()?;
    b.clock.set(Some(1_000 + 8 * 24 * 3600));
    assert_eq!(b.rpc("paycore.receive.expire", json!({}))?.checked()?["closed"], 0);
    lay(&keys, 2)?;
    b.rpc("paycore.money.unlock", json!({}))?.checked()?;
    assert_eq!(b.rpc("paycore.receive.expire", json!({}))?.checked()?["closed"], 0, "the blocks are not read yet");
    Ok(())
}
