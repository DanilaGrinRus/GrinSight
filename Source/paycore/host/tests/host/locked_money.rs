//! The key to the coins leaves the wallet process while letters go on
//! (ADR-098), on a real process with a stand-in chain.
use super::*;

const PASSWORD: &str = "isolated locked money";

#[test]
fn money_is_locked_and_comes_back_with_the_password_only() -> TestResult {
    let t = Temp::new("locked-money")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "p", None, &peer)?;
    let words = create(&mut h, PASSWORD, &[])?;
    assert_eq!(h.kind("host.money.lock", json!({}))?, "locked");
    h.ok("host.unlock", json!({"password":PASSWORD}))?;
    wait_for("the tip", || Ok(h.tip()? == 100))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&words, 5 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funds", || Ok(h.spendable()? == (5 * GRIN).to_string() && h.tip()? == 102))?;
    let address = h.ok("paycore.address", json!({}))?;

    // the worker's own requests are not taken from a window
    for method in ["paycore.money.lock", "paycore.money.unlock"] {
        assert_eq!(h.kind(method, json!({}))?, "method_not_found", "{method}");
    }
    let prepared = h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
    assert_eq!(h.kind("host.money.lock", json!({}))?, "refused");
    assert_eq!(h.ok("host.money.lock", json!({"give_up":true}))?["locked"], true);
    assert_eq!(h.ok("paycore.send.status", json!({"op":prepared["op"]}))?["state"], "cancelled");

    // a coin arrives meanwhile; the wallet stands where it stood and says so
    chain.mine(13, BlockFacts { outputs: vec![coin(&words, 2 * GRIN, 1)?], ..BlockFacts::default() })?;
    chain.empty(14)?;
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(h.tip()?, 102);
    assert_eq!(h.spendable()?, (5 * GRIN).to_string());
    assert_eq!(h.ok("paycore.info", json!({}))?["money_locked"], true);
    assert_eq!(h.status()?["money_locked"], true);
    assert_eq!(h.ok("paycore.address", json!({}))?, address);
    assert_eq!(h.kind("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?, "money_locked");
    h.ok("paycore.identity.create", json!({}))?;

    // leaving the window and coming back to it does not bring the key back
    h.ok("host.window.suspend", json!({}))?;
    h.ok("host.unlock", json!({"password":PASSWORD}))?;
    assert_eq!(h.ok("paycore.info", json!({}))?["money_locked"], true);

    assert_eq!(h.kind("host.money.unlock", json!({"password":"another password"}))?, "wrong_password");
    assert!(h.call("host.money.unlock", json!({}))?.is_err());
    assert_eq!(h.ok("paycore.info", json!({}))?["money_locked"], true);
    assert_eq!(h.ok("host.money.unlock", json!({"password":PASSWORD}))?["locked"], false);
    assert_eq!(h.status()?["money_locked"], false);
    wait_for("the missed blocks", || Ok(h.tip()? == 104))?;
    assert_eq!(h.spendable()?, (7 * GRIN).to_string());
    h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
fn in_memory(pid: u32, needles: &[(&str, Vec<u8>)]) -> TestResult<std::collections::BTreeMap<String, u64>> {
    let scan = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/memory_scan.py");
    let mut python = if cfg!(windows) { let mut py = Command::new("py"); py.arg("-3"); py } else { Command::new("python3") };
    let mut child = python.arg("-I").arg(scan).arg(pid.to_string())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().checked()?;
    let mut given = child.stdin.take().checked()?;
    for (name, bytes) in needles {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        writeln!(given, "{name} {hex}").checked()?;
    }
    drop(given);
    let out = child.wait_with_output().checked()?;
    assert!(out.status.success());
    String::from_utf8(out.stdout).checked()?.lines().map(|line| {
        let (name, count) = line.split_once(' ').checked()?;
        Ok((name.to_owned(), count.trim().parse().checked()?))
    }).collect()
}

/// The process itself is searched for the words' entropy, the master key, the
/// key of the address and the password. Needs Python, so it is run by name:
/// `cargo test ... the_locked_process -- --ignored`.
#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "reads the memory of the test process with Python"]
fn the_locked_process_holds_no_key() -> TestResult {
    use grin_core::core::hash::HashWriter;
    use grin_core::ser::Writer;
    let t = Temp::new("locked-memory")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "p", None, &chain.peer()?)?;
    let words = create(&mut h, PASSWORD, &[])?;
    // a process that never showed the words
    assert_eq!(h.end()?.0, 0);
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "p", None, &chain.peer()?)?;
    h.ok("host.unlock", json!({"password":PASSWORD}))?;
    wait_for("the tip", || Ok(h.tip()? == 100))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&words, 5 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funds", || Ok(h.tip()? == 102 && h.spendable()? != "0"))?;

    let entropy = grin_keychain::mnemonic::to_entropy(&words).checked()?;
    let key = ExtKeychain::from_seed(&entropy, true).checked()?;
    let path = ExtKeychain::derive_key_id(3, 0, 1, 0, 0);
    let named = key.derive_key(0, &path, SwitchCommitmentType::None).checked()?;
    let mut hash = HashWriter::default();
    hash.write_fixed_bytes(named.0).checked()?;
    let needles = [
        ("entropy", entropy),
        ("master", key.master.secret_key.0.to_vec()),
        ("address_path", named.0.to_vec()),
        ("address", hash.into_hash().to_vec()),
        ("password", PASSWORD.as_bytes().to_vec()),
    ];
    // it signs and gives its address first, so that whatever that leaves is there
    let sent = h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
    h.ok("paycore.invoice.issue", json!({"amount":GRIN.to_string()}))?;
    h.ok("paycore.slate.read", json!({"slate":sent["slate"]}))?;
    let open = in_memory(h.child.id(), &needles)?;
    println!("open: {open:?}");
    assert!(open.get("master").is_some_and(|n| *n > 0), "the search finds what is there");
    eprintln!("== locked");
    h.ok("host.money.lock", json!({"give_up":true}))?;
    let locked = in_memory(h.child.id(), &needles)?;
    println!("locked: {locked:?}");
    h.ok("host.money.unlock", json!({"password":PASSWORD}))?;
    eprintln!("== again");
    h.ok("host.money.lock", json!({}))?;
    let again = in_memory(h.child.id(), &needles)?;
    println!("locked again: {again:?}");
    for (when, seen) in [("locked", locked), ("locked again", again)] {
        assert!(seen.values().all(|n| *n == 0), "{when}: {seen:?}");
    }
    Ok(())
}

/// Two processes and a payment between them. The one who is paid has the money
/// locked: a letter arrives, the payment waits, also through a restart of the
/// process, and is answered once after the password. The one who pays locks as
/// soon as it has signed: the payment goes out all the same.
#[test]
fn a_contact_payment_waits_for_the_password_and_is_taken_once() -> TestResult {
    let t = Temp::new("locked-payment")?;
    let relay = t.relay()?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let host = |name: &str| Proc::with_chain(HOST_TEST, &t.0, name, Some(&relay), &peer);
    let unlock = json!({"password":PASSWORD});
    let (mut a, mut b) = (host("a")?, host("b")?);
    let phrase = create(&mut a, PASSWORD, &[])?;
    create(&mut b, PASSWORD, &[])?;
    for h in [&mut a, &mut b] { h.ok("host.unlock", unlock.clone())?; }
    wait_for("both chains", || Ok(a.tip()? == 100 && b.tip()? == 100))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase, 8 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funds", || Ok(a.spendable()? == (8 * GRIN).to_string() && b.tip()? == 102))?;
    let mut card = |h: &mut Proc| -> TestResult<(Value, Value)> {
        Ok((h.ok("paycore.identity.create", json!({}))?["public"].clone(), h.ok("paycore.address", json!({}))?["address"].clone()))
    };
    let (of_a, of_b) = (card(&mut a)?, card(&mut b)?);
    a.ok("paycore.contacts.set", json!({"key":of_b.0,"name":"b","address":of_b.1}))?;
    b.ok("paycore.contacts.set", json!({"key":of_a.0,"name":"a","address":of_a.1}))?;
    b.ok("paycore.receive.set_auto", json!({"on":true}))?;
    wait_for("the mail", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;

    b.ok("host.money.lock", json!({}))?;
    let sent = a.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":of_b.0,"proof_to":of_b.1,"auto_finalize":true}))?;
    let op = json!({"op":sent["op"]});
    a.ok("paycore.messages.send", json!({"key":of_b.0,"text":"hello"}))?;
    let heard = |h: &Proc, kind: &str| -> TestResult<usize> {
        Ok(h.events.lock().checked()?.iter().filter(|e| e.pointer("/params/event/kind").and_then(Value::as_str) == Some(kind)).count())
    };
    wait_for("the letter and the waiting payment", || Ok(heard(&b, "message")? == 1 && heard(&b, "waits_for_password")? == 1))?;
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!((heard(&b, "waits_for_password")?, heard(&b, "payment_answered")?), (1, 0));
    assert_eq!(a.ok("paycore.send.status", op.clone())?["state"], "prepared");

    // the process ends with the payment waiting, and the money is locked again at once
    assert_eq!(b.end()?.0, 0);
    let mut b = host("b")?;
    b.ok("host.unlock", unlock.clone())?;
    wait_for("the payment is answered", || Ok(heard(&b, "payment_answered")? == 1))?;
    b.ok("host.money.lock", json!({}))?;

    wait_for("signed", || Ok(a.ok("paycore.send.status", op.clone())?["state"] == "finalized"))?;
    a.ok("host.money.lock", json!({}))?;
    wait_for("handed over", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    chain.empty(14)?;
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(b.spendable()?, "0", "blocks are not read without the key");
    for h in [&mut a, &mut b] { h.ok("host.money.unlock", unlock.clone())?; }
    wait_for("the payment is there", || Ok(b.spendable()? == GRIN.to_string()))?;
    wait_for("and confirmed", || Ok(a.ok("paycore.send.status", op.clone())?["state"] == "confirmed"))?;
    assert_eq!(heard(&b, "payment_answered")?, 1);
    assert!(chain.posted()?.iter().all(|tx| Some(tx) == posted.first()), "one payment, the same bytes");
    for h in [a, b] { assert_eq!(h.end()?.0, 0); }
    Ok(())
}
