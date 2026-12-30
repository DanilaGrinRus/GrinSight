//! What the window asks for must reach the wallet. Release 0.6.2 had the
//! orders of the till and the deals of the board behind a gate that did not
//! know their names; their own tests called the service directly and passed.
use super::*;

const PASS: &str = "password of the shop";

fn methods_of_the_window(dir: &Path, found: &mut std::collections::BTreeSet<String>) -> TestResult {
    for entry in std::fs::read_dir(dir).checked()? {
        let path = entry.checked()?.path();
        if path.is_dir() {
            methods_of_the_window(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "rs") && !path.file_name().is_some_and(|n| n.to_string_lossy().contains("test")) {
            let text = std::fs::read_to_string(&path).checked()?;
            // every second piece between quotes is a string
            found.extend(text.split('"').filter(|s| s.starts_with("host.") && !s.ends_with(".i2p") && !s.ends_with('.')
                && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_')).map(str::to_owned));
        }
    }
    Ok(())
}

fn unknown(answer: &Result<Value, Value>) -> bool {
    answer.as_ref().err().is_some_and(|e| e.get_or_null("code") == -32601)
}

/// Every `host.` method written in the window's sources is known to the host.
/// The wallet is locked, so nothing is done; an unknown name is still told apart.
#[test]
fn every_host_method_of_the_window_is_known() -> TestResult {
    let t = Temp::new("window-methods")?;
    let mut host = Proc::start(HOST_TEST, &t.0, "shop", None)?;
    create(&mut host, PASS, &[])?;
    let mut methods = std::collections::BTreeSet::new();
    methods_of_the_window(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/app/src"), &mut methods)?;
    assert!(methods.len() > 100, "only {} methods were found", methods.len());
    assert!(unknown(&host.call("host.no_such_method", json!({}))?));
    let mut lost = Vec::new();
    for method in &methods {
        if unknown(&host.call(method, json!({}))?) { lost.push(method.clone()); }
    }
    assert_eq!(lost, Vec::<String>::new(), "the window asks for methods the host does not know");
    Ok(())
}

/// The method names written in the Swift sources of the macOS window. A quote
/// inside a Swift text can be escaped, so names are looked for, not split.
fn methods_of_the_swift_window(dir: &Path, found: &mut std::collections::BTreeSet<String>) -> TestResult {
    for entry in std::fs::read_dir(dir).checked()? {
        let path = entry.checked()?.path();
        if path.is_dir() {
            if !path.ends_with("Tests") { methods_of_the_swift_window(&path, found)?; }
        } else if path.extension().is_some_and(|e| e == "swift") {
            let text = std::fs::read_to_string(&path).checked()?;
            for prefix in ["\"host.", "\"paycore.", "\"other_coins."] {
                found.extend(text.split(prefix).skip(1).filter_map(|rest| rest.split('"').next())
                    .filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_'))
                    .map(|name| format!("{}{name}", prefix.trim_start_matches('"'))));
            }
        }
    }
    Ok(())
}

/// Every method written in the SwiftUI window is known to the real host. There
/// is no compiler for Swift on Windows, so this is the first check its calls
/// get. The wallet is open: a closed one answers "locked" to every `paycore.`
/// name, known or not.
#[test]
fn every_method_of_the_swiftui_window_is_known() -> TestResult {
    let t = Temp::new("swift-methods")?;
    let mut methods = std::collections::BTreeSet::new();
    methods_of_the_swift_window(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apple"), &mut methods)?;
    // what the wallet says by itself, not what it is asked
    methods.remove("paycore.event");
    methods.remove("host.events_dropped");
    // the first line of an iPhone's host, before any question (`device_key_line`)
    methods.remove("host.device_key");
    assert!(methods.len() > 60, "only {} methods were found", methods.len());
    let mut host = Proc::start(HOST_TEST, &t.0, "shop", None)?;
    create(&mut host, PASS, &[])?;
    host.ok("host.unlock", json!({"password": PASS}))?;
    for wrong in ["host.no_such_method", "paycore.no_such_method"] {
        assert!(unknown(&host.call(wrong, json!({}))?), "{wrong}");
    }
    let mut lost = Vec::new();
    for method in &methods {
        // asked with nothing in it: a known method refuses that or does no harm here
        // the exchange has these only for somebody who is signed in, and says "not found" otherwise
        let signed_in_only = method.strip_prefix("host.exchange.")
            .is_some_and(|name| include_str!("../../src/exchange.rs").contains(&format!("\"{name}\" if self.signed_in =>")));
        if !signed_in_only && unknown(&host.call(method, json!({}))?) { lost.push(method.clone()); }
        if *host.ok("host.status", json!({}))?.get_or_null("profile") != "unlocked" {
            host.ok("host.unlock", json!({"password": PASS}))?;
        }
    }
    assert_eq!(lost, Vec::<String>::new(), "the SwiftUI window asks for methods the host does not know");
    Ok(())
}

/// An order is made, paid through Tor for its exact sum, accepted into the
/// order and still there after the wallet was closed and opened again.
#[test]
fn an_order_of_the_till_is_paid_through_the_real_host() -> TestResult {
    let t = Temp::new("till-host")?;
    let mut buyer = Proc::with_onion(HOST_TEST, &t.0, "buyer")?;
    let mut shop = Proc::with_onion(HOST_TEST, &t.0, "shop")?;
    create(&mut buyer, "password of the buyer", &[5 * GRIN, 3 * GRIN])?;
    create(&mut shop, PASS, &[])?;
    buyer.ok("host.unlock", json!({"password": "password of the buyer"}))?;
    shop.ok("host.unlock", json!({"password": PASS}))?;
    wait_for("both Tor processes", || {
        Ok(*buyer.ok("paycore.onion.status", json!({}))?.get_or_null("phase") == "listening"
            && *shop.ok("paycore.onion.status", json!({}))?.get_or_null("phase") == "listening")
    })?;
    assert_eq!(*shop.ok("host.till.list", json!({}))?.get_or_null("orders"), json!([]));
    let made = shop.ok("host.till.open", json!({"amount": GRIN.to_string(), "comment": "coffee"}))?;
    let gone = shop.ok("host.till.open", json!({"amount": GRIN.to_string(), "comment": "tea"}))?;
    assert_ne!(made.get_or_null("amount"), gone.get_or_null("amount"), "two open orders have one sum");
    assert_eq!(*shop.ok("host.till.cancel", json!({"order": gone.get_or_null("id")}))?.get_or_null("cancelled"), true);

    let to = shop.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let sent = buyer.ok("paycore.send.prepare", json!({"amount": made.get_or_null("amount"), "proof_to": to}))?;
    buyer.ok("paycore.onion.send", json!({"op": sent.get_or_null("op")}))?;
    wait_for("the payment to wait at the till", || {
        Ok(!shop.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty())
    })?;
    let ask = shop.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    let taken = shop.ok("host.till.accept", json!({"order": made.get_or_null("id"), "ask": ask.get_or_null("id")}))?;
    assert_eq!(*taken.get_or_null("reply_queued"), true);
    assert_eq!(taken.get_or_null("order").get_or_null("slate_id"), ask.get_or_null("slate_id"));

    shop.ok("host.lock", json!({}))?;
    assert_eq!(shop.kind("host.till.list", json!({}))?, "locked");
    shop.ok("host.unlock", json!({"password": PASS}))?;
    let orders = shop.ok("host.till.list", json!({}))?.get_or_null("orders").as_array().checked()?.clone();
    assert_eq!(orders.len(), 2);
    assert!(orders.iter().any(|o| o.get_or_null("id") == made.get_or_null("id")
        && o.get_or_null("slate_id") == ask.get_or_null("slate_id")));
    Ok(())
}

/// The draft of a listing, the saved searches and the mark "sold" are kept by the host.
#[test]
fn the_notes_of_the_board_are_kept_by_the_real_host() -> TestResult {
    let t = Temp::new("deals-host")?;
    let mut host = Proc::start(HOST_TEST, &t.0, "shop", None)?;
    create(&mut host, PASS, &[])?;
    host.ok("host.unlock", json!({"password": PASS}))?;
    let draft = json!({"title": "Bike", "text": "Blue", "category": "", "price": "", "negotiable": false,
        "place": "Riga", "tags": "", "icon": ""});
    host.ok("host.deals.draft", json!({"draft": draft}))?;
    host.ok("host.lock", json!({}))?;
    host.ok("host.unlock", json!({"password": PASS}))?;
    let kept = host.ok("host.deals.list", json!({}))?;
    assert_eq!(kept.get_or_null("draft").get_or_null("title"), "Bike");
    assert_eq!(*kept.get_or_null("deals"), json!([]));
    // the names reach the service, which refuses what makes no sense
    for method in ["make", "link", "unlink", "close", "mark", "searches"] {
        let answer = host.call(&format!("host.deals.{method}"), json!({}))?;
        assert!(answer.is_err() && !unknown(&answer), "{method}: {answer:?}");
    }
    Ok(())
}

/// Payouts are switched on with the password only, taken with nobody at the
/// screen, and off again after the wallet was closed (ADR-068).
#[test]
fn payouts_are_taken_until_the_wallet_is_closed() -> TestResult {
    let t = Temp::new("payouts-host")?;
    let mut pool = Proc::with_onion(HOST_TEST, &t.0, "pool")?;
    let mut miner = Proc::with_onion(HOST_TEST, &t.0, "miner")?;
    create(&mut pool, "password of the pool", &[5 * GRIN, 3 * GRIN])?;
    create(&mut miner, PASS, &[])?;
    let on = |password: &str, least: &str| json!({"on": true, "min_amount": least, "password": password});
    assert_eq!(miner.kind("host.miner.payouts", on(PASS, "1000000000"))?, "locked");
    pool.ok("host.unlock", json!({"password": "password of the pool"}))?;
    miner.ok("host.unlock", json!({"password": PASS}))?;
    wait_for("both Tor processes", || {
        Ok(*pool.ok("paycore.onion.status", json!({}))?.get_or_null("phase") == "listening"
            && *miner.ok("paycore.onion.status", json!({}))?.get_or_null("phase") == "listening")
    })?;
    let is_on = |miner: &mut Proc| -> TestResult<Value> {
        Ok(miner.ok("paycore.onion.status", json!({}))?.get_or_null("payouts").get_or_null("on").clone())
    };
    // past the password there is no way
    assert_eq!(miner.kind("paycore.onion.payouts", json!({"on": true, "min_amount": "1000000000"}))?, "method_not_found");
    assert!(miner.call("host.miner.payouts", on("another password", "1000000000"))?.is_err());
    assert!(miner.call("host.miner.payouts", json!({"on": true, "min_amount": "1000000000"}))?.is_err());
    assert!(miner.call("host.miner.payouts", on(PASS, "999999999"))?.is_err());
    assert_eq!(is_on(&mut miner)?, false);
    miner.ok("host.miner.payouts", on(PASS, "1000000000"))?;
    assert_eq!(is_on(&mut miner)?, true);

    let to = miner.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let sent = pool.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    pool.ok("paycore.onion.send", json!({"op": sent.get_or_null("op")}))?;
    wait_for("the reply to the payout", || {
        let state = pool.ok("paycore.send.status", json!({"op": sent.get_or_null("op")}))?;
        Ok(*state.get_or_null("reply_held") == true || *state.get_or_null("state") != "prepared")
    })?;
    assert_eq!(*miner.ok("paycore.onion.status", json!({}))?.get_or_null("asks"), json!([]));

    miner.ok("host.lock", json!({}))?;
    miner.ok("host.unlock", json!({"password": PASS}))?;
    assert_eq!(is_on(&mut miner)?, false, "a closed wallet opens with payouts off");
    miner.ok("host.miner.payouts", on(PASS, "2000000000"))?;
    miner.ok("host.miner.payouts", json!({"on": false}))?;
    assert_eq!(is_on(&mut miner)?, false);
    // the window of a phone was left: the wallet goes on, payouts do not
    miner.ok("host.miner.payouts", on(PASS, "1000000000"))?;
    miner.ok("host.window.suspend", json!({}))?;
    assert_eq!(*miner.ok("host.unlock", json!({"password": PASS}))?.get_or_null("resumed"), true);
    assert_eq!(is_on(&mut miner)?, false);
    // the window of a computer was not used and locked: payouts go on, before
    // the password and after it (ADR-083)
    miner.ok("host.miner.payouts", on(PASS, "1000000000"))?;
    miner.ok("host.window.suspend", json!({"keep_payouts": true}))?;
    for method in ["paycore.balance", "paycore.send.intent", "host.miner.payouts", "paycore.onion.status"] {
        assert_eq!(miner.kind(method, json!({}))?, "locked", "{method}");
    }
    assert_eq!(miner.kind("host.unlock", json!({"password": "another password"}))?, "wrong_password");
    let sent = pool.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    pool.ok("paycore.onion.send", json!({"op": sent.get_or_null("op")}))?;
    wait_for("the reply to a payout behind the locked window", || {
        let state = pool.ok("paycore.send.status", json!({"op": sent.get_or_null("op")}))?;
        Ok(*state.get_or_null("reply_held") == true || *state.get_or_null("state") != "prepared")
    })?;
    assert_eq!(*miner.ok("host.unlock", json!({"password": PASS}))?.get_or_null("resumed"), true);
    assert_eq!(is_on(&mut miner)?, true);
    // left for good after that, it holds them as before
    miner.ok("host.window.suspend", json!({"keep_payouts": true}))?;
    miner.ok("host.window.suspend", json!({}))?;
    assert_eq!(*miner.ok("host.unlock", json!({"password": PASS}))?.get_or_null("resumed"), true);
    assert_eq!(is_on(&mut miner)?, false);
    Ok(())
}

/// With the password the till takes the payment of an open order by itself,
/// with no request of the window in between, and no other sum (ADR-068).
#[test]
fn the_till_accepts_an_open_order_by_itself_until_the_wallet_is_closed() -> TestResult {
    let t = Temp::new("till-auto-host")?;
    let mut buyer = Proc::with_onion(HOST_TEST, &t.0, "buyer")?;
    let mut shop = Proc::with_onion(HOST_TEST, &t.0, "shop")?;
    create(&mut buyer, "password of the buyer", &[5 * GRIN, 3 * GRIN])?;
    create(&mut shop, PASS, &[])?;
    buyer.ok("host.unlock", json!({"password": "password of the buyer"}))?;
    shop.ok("host.unlock", json!({"password": PASS}))?;
    wait_for("both Tor processes", || {
        Ok(*buyer.ok("paycore.onion.status", json!({}))?.get_or_null("phase") == "listening"
            && *shop.ok("paycore.onion.status", json!({}))?.get_or_null("phase") == "listening")
    })?;
    assert!(shop.call("host.till.auto", json!({"on": true}))?.is_err());
    assert!(shop.call("host.till.auto", json!({"on": true, "password": "another password"}))?.is_err());
    let on = |shop: &mut Proc| -> TestResult<bool> {
        Ok(*shop.ok("paycore.onion.status", json!({}))?.get_or_null("payouts").get_or_null("till") == true)
    };
    assert!(!on(&mut shop)?);
    let made = shop.ok("host.till.open", json!({"amount": GRIN.to_string(), "comment": "coffee"}))?;
    shop.ok("host.till.auto", json!({"on": true, "password": PASS}))?;
    assert!(on(&mut shop)?);
    let to = shop.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let mut pay = |amount: &Value| -> TestResult<Value> {
        let sent = buyer.ok("paycore.send.prepare", json!({"amount": amount, "proof_to": to}))?;
        buyer.ok("paycore.onion.send", json!({"op": sent.get_or_null("op")}))?;
        Ok(sent.get_or_null("op").clone())
    };
    pay(&json!("1500000000"))?;
    pay(made.get_or_null("amount"))?;
    wait_for("the order to be paid by itself", || {
        let list = shop.ok("host.till.list", json!({}))?;
        Ok(!list.get_or_null("orders").get_or_null(0).get_or_null("slate_id").is_null())
    })?;
    let asks = shop.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.clone();
    assert!(asks.iter().all(|ask| *ask.get_or_null("amount") == "1500000000"), "{asks:?}");
    let order = shop.ok("host.till.list", json!({}))?.get_or_null("orders").get_or_null(0).clone();
    assert_eq!(*order.get_or_null("unsure"), true);
    let again = shop.ok("host.till.release", json!({"order": order.get_or_null("id")}))?;
    assert!(again.get_or_null("slate_id").is_null());
    shop.ok("host.lock", json!({}))?;
    shop.ok("host.unlock", json!({"password": PASS}))?;
    assert!(!on(&mut shop)?, "a closed wallet opens with this off");
    Ok(())
}
