//! A wallet made by the previous release and opened by this one. Money of a
//! stand-in chain; the profile, the journal and the messages are real.
use super::*;

const PASSWORD: &str = "password of the upgrade";

fn previous(t: &Temp, program: &str, name: &str, relay: &str, peer: &str) -> TestResult<Proc> {
    let helper = Path::new(program).with_file_name(Path::new(CHAIN).file_name().checked()?);
    Proc::with_chain_helper(program, &helper, &t.0, name, Some(relay), peer)
}

fn open(mut host: Proc, height: u64) -> TestResult<Proc> {
    host.ok("host.unlock", json!({"password": PASSWORD}))?;
    wait_for("the tip", || Ok(host.tip()? == height))?;
    wait_for("the search", || Ok(host.ok("paycore.search.status", json!({}))?["state"] == "done"))?;
    Ok(host)
}

/// What the owner sees of money, history, contacts and messages.
fn seen(host: &mut Proc, friend: &Value) -> TestResult<Value> {
    Ok(json!({
        "balance": host.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone(),
        "history": host.ok("paycore.history", json!({}))?,
        "contacts": host.ok("paycore.contacts.list", json!({}))?,
        "messages": host.ok("paycore.messages.list", json!({"key": friend}))?,
    }))
}

/// Everything the previous version told is told now; more may be said.
fn kept(old: &Value, new: &Value, at: &str) {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => for (key, value) in old {
            kept(value, new.get(key).unwrap_or(&Value::Null), &format!("{at}/{key}"));
        },
        (Value::Array(old), Value::Array(new)) => {
            assert_eq!(old.len(), new.len(), "{at}");
            for (i, (old, new)) in old.iter().zip(new).enumerate() { kept(old, new, &format!("{at}/{i}")); }
        }
        _ => assert_eq!(old, new, "{at}"),
    }
}

fn pay(from: &mut Proc, to: &Value, chain: &mut Chain, fill: u8) -> TestResult<Value> {
    let prepared = from.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": to}))?;
    let op = prepared["op"].clone();
    wait_for("the reply", || Ok(from.events.lock().checked()?.iter().any(|event| {
        let event = &event["params"]["event"];
        event["kind"] == "reply_held" && event["op"] == op
    })))?;
    let before = chain.posted()?.len();
    from.ok("paycore.send.finalize_held", json!({"op": op}))?;
    wait_for("the broadcast", || Ok(chain.posted()?.len() > before))?;
    chain.mine(fill, block_of(chain.posted()?.last().checked()?)?)?;
    wait_for("the block", || Ok(from.ok("paycore.send.status", json!({"op": op}))?["state"] == "confirmed"))?;
    Ok(op)
}

#[test]
#[ignore = "needs the test host of the previous release and host-chain-stub beside it"]
fn upgrade_keeps_money_history_contacts_and_messages_through_crashes() -> TestResult {
    let old = std::env::var("FLY_PREVIOUS_TEST_HOST").checked()?;
    assert_ne!(Path::new(&old).canonicalize().checked()?, Path::new(HOST_TEST).canonicalize().checked()?);
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new("upgrade-profile")?;
    let (relay, mut chain) = (t.relay()?, Chain::new(&t.0)?);
    let peer = chain.peer()?;
    chain.old(0, 1, Vec::new())?;

    let mut a = previous(&t, &old, "a", &relay, &peer)?;
    let mut b = previous(&t, &old, "b", &relay, &peer)?;
    let words = create(&mut a, PASSWORD, &[])?;
    create(&mut b, PASSWORD, &[])?;
    (a, b) = (open(a, 100)?, open(b, 100)?);
    chain.mine(11, BlockFacts { outputs: vec![coin(&words, 5 * GRIN, 0)?, coin(&words, 3 * GRIN, 1)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("the money", || Ok(a.spendable()? == (8 * GRIN).to_string() && b.tip()? == 102))?;
    let key_a = a.ok("paycore.identity.create", json!({}))?["public"].clone();
    let key_b = b.ok("paycore.identity.create", json!({}))?["public"].clone();
    a.ok("paycore.contacts.set", json!({"key": key_b, "name": "friend b"}))?;
    b.ok("paycore.contacts.set", json!({"key": key_a, "name": "friend a"}))?;
    wait_for("both transports", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    b.ok("paycore.receive.set_auto", json!({"on": true}))?;
    let first = pay(&mut a, &key_b, &mut chain, 13)?;
    a.ok("paycore.messages.send", json!({"key": key_b, "text": "sent by the previous version"}))?;
    wait_for("the message", || {
        Ok(b.ok("paycore.messages.list", json!({"key": key_a}))?["messages"].as_array().is_some_and(|all| !all.is_empty()))
    })?;
    // a payment nobody answered: its coins stay put aside
    let open_op = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?["op"].clone();
    assert_eq!((a.end()?.0, b.end()?.0), (0, 0));

    // as the previous version shows it after a restart of its own
    let mut before = Vec::new();
    for (name, friend) in [("a", &key_b), ("b", &key_a)] {
        let mut host = open(previous(&t, &old, name, &relay, &peer)?, 103)?;
        before.push(seen(&mut host, friend)?);
        assert_eq!(host.end()?.0, 0);
    }
    assert_ne!(before[0]["balance"]["reserved"], "0");
    assert!(before[0]["history"].to_string().contains(first.as_str().checked()?));

    // killed at many moments of the first start of the new version
    for pause in [0, 30, 100, 200, 400, 800, 1500, 3000] {
        let mut host = Proc::with_chain(HOST_TEST, &t.0, "a", Some(&relay), &peer)?;
        host.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "host.unlock", "params": {"password": PASSWORD}}).to_string())?;
        std::thread::sleep(Duration::from_millis(pause));
        host.child.kill().checked()?;
        host.child.wait().checked()?;
    }

    let mut hosts = Vec::new();
    for ((name, friend), before) in [("a", &key_b), ("b", &key_a)].into_iter().zip(&before) {
        let mut host = open(Proc::with_chain(HOST_TEST, &t.0, name, Some(&relay), &peer)?, 103)?;
        kept(before, &seen(&mut host, friend)?, name);
        hosts.push(host);
    }
    let mut b = hosts.pop().checked()?;
    let mut a = hosts.pop().checked()?;

    // and the wallets go on: the put aside coins are free again, money moves
    // but only at the owner's word, as before: the other side may have replied
    assert_eq!(a.kind("paycore.send.cancel", json!({"op": open_op}))?, "refused");
    a.ok("paycore.send.cancel", json!({"op": open_op, "release_locked": true}))?;
    assert_eq!(a.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone()["reserved"], "0");
    wait_for("both transports", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    pay(&mut a, &key_b, &mut chain, 14)?;
    wait_for("the money of b", || Ok(b.spendable()? == (2 * GRIN).to_string()))?;
    assert_eq!((a.end()?.0, b.end()?.0), (0, 0));
    Ok(())
}

/// The first unlock gives a profile its book of contacts. Whoever goes back to
/// the previous release finds a profile that opens, with no card of theirs in it.
#[test]
#[ignore = "needs the test host of the previous release and host-chain-stub beside it"]
fn a_profile_with_a_prepared_book_opens_in_the_previous_release_and_here_again() -> TestResult {
    let old = std::env::var("FLY_PREVIOUS_TEST_HOST").checked()?;
    let t = Temp::new("prepared-book")?;
    let unlock = |program: &str| -> TestResult<Proc> {
        let mut host = Proc::start(program, &t.0, "a", None)?;
        host.ok("host.unlock", json!({"password": PASSWORD}))?;
        Ok(host)
    };
    let mut new = Proc::start(HOST_TEST, &t.0, "a", None)?;
    new.ok("host.profile.create", json!({"password": PASSWORD, "network": "test"}))?;
    new.ok("host.unlock", json!({"password": PASSWORD}))?;
    let address = new.ok("paycore.address", json!({}))?;
    assert_eq!(new.ok("host.contact_v2.list", json!({}))?["contacts"], json!([]));
    assert_eq!(new.end()?.0, 0);
    for _ in 0..2 {
        let mut before = unlock(&old)?;
        assert_eq!(before.ok("paycore.address", json!({}))?, address);
        assert_eq!(before.ok("host.contact_v2.list", json!({"password": PASSWORD}))?["contacts"], json!([]));
        let shown = before.ok("host.contact_v2.show", json!({"audience": "personal"}))?;
        assert_eq!((&shown["state"], &shown["upgrade_required"]), (&json!("missing"), &json!(false)));
        // the card that holds the place is offered to be issued anew, never as a link
        let shown = before.ok("host.contact_v2.show", json!({"audience": "public"}))?;
        assert!(shown["state"] != "ready" && shown.get("link").is_none(), "{shown}");
        assert_eq!(before.end()?.0, 0);
        let mut again = unlock(HOST_TEST)?;
        assert_eq!(again.ok("paycore.address", json!({}))?, address);
        assert_eq!(again.ok("host.contact_v2.list", json!({}))?["contacts"], json!([]));
        assert_eq!(again.end()?.0, 0);
    }
    Ok(())
}
