use super::*;

/// Bridge lines for a second route. Nobody is reached at them.
const OTHER_BRIDGE: &str = "obfs4 192.0.2.1:443 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA cert=abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefgh iat-mode=0";

/// The whole road: two hosts, two transport processes, one payment. The
/// transport is started by the host when the profile has an identity,
/// follows the profile's lock, and no secret of the wallet is left in any
/// file in readable form.
#[test]
fn a_payment_crosses_between_two_hosts() -> TestResult {
    let t = Temp::new("pay")?;
    let relay = t.relay()?;
    let mut a = Proc::start(HOST_TEST, &t.0, "a", Some(&relay))?;
    let mut b = Proc::start(HOST_TEST, &t.0, "b", Some(&relay))?;
    let phrase_a = create(&mut a, "password of a", &[5 * GRIN, 3 * GRIN])?;
    create(&mut b, "password of b", &[])?;
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    assert_eq!((*a.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("spendable")), (8 * GRIN).to_string());
    let st = a.status()?;
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("configured")), true);
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("phase")), "none", "no identity, no transport");
    assert!(transports(&t.0)?.is_empty());

    let ida = a.ok("paycore.identity.create", json!({}))?;
    let idb = b.ok("paycore.identity.create", json!({}))?;
    wait_for("both transports", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    assert_eq!(transports(&t.0)?.len(), 2);
    a.ok("paycore.contacts.set", json!({"key": (*idb.get_or_null("public")), "name": "b"}))?;
    b.ok("paycore.contacts.set", json!({"key": (*ida.get_or_null("public")), "name": "a"}))?;
    wait_for("both transports again", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    wait_for("the old transports to end", || Ok(transports(&t.0)?.len() == 2))?;

    b.ok("paycore.receive.set_auto", json!({"on": true}))?;
    let p = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": (*idb.get_or_null("public"))}))?;
    wait_for("the reply to be held", || {
        Ok(a.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*e.get_or_null("params").get_or_null("event").get_or_null("kind")) == "reply_held" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op"))))
    })?;
    assert!(a.events.lock().checked()?.iter().all(|e| e["method"] == "paycore.event"));
    // The reply leaves before the receiver's own window is told of it.
    wait_for("the receiver to tell of its reply", || {
        Ok(b.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*(*(*e.get_or_null("params")).get_or_null("event")).get_or_null("kind")) == "payment_answered"))
    })?;
    // nothing is signed until the user confirms
    let st = a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("reply_held"))), (&json!("prepared"), &json!(true)));
    let fin = a.ok("paycore.send.finalize_held", json!({"op": (*p.get_or_null("op"))}))?;
    assert!((*fin.get_or_null("tx")).as_str().checked()?.len() > 100);

    // no secret of the wallet in any file, as text or as hex
    // The message key leaves only for the password, never by the wallet's own request
    assert!(a.call("host.profile.verify_password", json!({"password": "password of b"}))?.is_err());
    assert_eq!(a.ok("host.profile.verify_password", json!({"password": "password of a"}))?, json!({}));
    assert!(a.call("paycore.identity.export", json!({}))?.is_err());
    assert!(a.call("host.identity.export", json!({"password": "password of b"}))?.is_err());
    let nsec = a.ok("host.identity.export", json!({"password": "password of a"}))?.get_or_null("nsec").as_str().checked()?.to_string();
    let mut all = Vec::new();
    files(&t.0, &mut all)?;
    assert!(all.len() > 6);
    let words: Vec<&str> = phrase_a.split(' ').collect();
    let secrets = ["password of a".to_string(), "password of b".to_string(), nsec.clone(), words.get(..3).checked()?.join(" ")];
    // The same secrets written as hex digits, and the 32 bytes of the message key that the
    // `nsec1...` text stands for. Hex is looked for in either case of the letters.
    let (_, key_digits, _) = bech32::decode(&nsec).checked()?;
    let key = <Vec<u8> as bech32::FromBase32>::from_base32(&key_digits).checked()?;
    assert_eq!(key.len(), 32);
    let mut as_hex: Vec<(String, String)> = secrets.iter().map(|secret| (format!("hex of {secret:?}"), hex::encode(secret))).collect();
    as_hex.push(("hex of the message key".to_string(), hex::encode(&key)));
    // the search itself is checked on a made-up file: it finds upper, lower and mixed case
    for planted in [hex::encode(&key), hex::encode_upper(&key), hex::encode_upper(&key).replacen('A', "a", 1)] {
        assert!(holds_hex(format!("key={planted};").as_bytes(), &hex::encode(&key)));
    }
    assert!(!holds_hex(b"key=;", &hex::encode(&key)));
    for (path, content) in &all {
        let text = String::from_utf8_lossy(content);
        for secret in &secrets {
            assert!(!text.contains(secret.as_str()), "{secret:?} in {path:?}");
        }
        for (name, digits) in &as_hex {
            assert!(!holds_hex(content, digits), "{name} in {path:?}");
        }
    }

    // locking ends the transport of that profile and no other
    let before = transports(&t.0)?;
    a.ok("host.lock", json!({}))?;
    assert_eq!(a.phase()?, "none");
    wait_for("the transport of a to end", || Ok(transports(&t.0)?.len() == 1))?;
    assert!(before.contains(transports(&t.0)?.first().checked()?));
    assert_eq!(b.phase()?, "ready");
    // unlocking starts it again; the identity is in the journal
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the transport of a to return", || Ok(a.phase()? == "ready"))?;
    assert_eq!((*a.ok("paycore.identity.get", json!({}))?.get_or_null("public")), (*ida.get_or_null("public")));
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "finalized");
    // the interface goes away: the transports go with their hosts
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    wait_for("every transport to end", || Ok(transports(&t.0)?.is_empty()))?;
    Ok(())
}

/// Whether `content` holds the lower-case hex `digits`, in any case of the letters.
fn holds_hex(content: &[u8], digits: &str) -> bool {
    let lowered = content.to_ascii_lowercase();
    lowered.windows(digits.len()).any(|window| window == digits.as_bytes())
}

/// K151-K158 across processes: two hosts, each with its own Tor process
/// and its own Tor directory. A payment to an address is asked about in
/// the recipient's window, answered, and waits for the sender's signature.
/// Locking a wallet ends its Tor process and no other.
/// The Tor bridges the user chose reach the process that uses Tor, as they
/// were written. No file is no bridges. A file that is there and cannot be
/// used is never taken for "no bridges": the process is told so, and Tor
/// does not come up rather than be reached directly.
#[test]
fn the_users_tor_bridges_reach_the_process_that_uses_tor() -> TestResult {
    let t = Temp::new("tor-bridges")?;
    let lines = "# chosen in the window\nobfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=abc iat-mode=0\n\n198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543\n";
    let file = t.0.join("tor-bridges.txt");
    std::fs::write(&file, lines).checked()?;
    let mut a = Proc::with_onion_and_bridges(HOST_TEST, &t.0, "a", &file)?;
    create(&mut a, "password of a", &[])?;
    assert_eq!((*a.status()?.get_or_null("tor_bridges")), json!({"lines": 2, "usable": true}));
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the Tor process of a", || Ok((*a.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    let seen = only_dir(&t.0.join("a"), "onion-")?.join("tor-bridges.seen");
    assert_eq!(std::fs::read_to_string(&seen).checked()?, lines);

    // without the argument, and with a file that is not there: none
    let mut b = Proc::with_onion(HOST_TEST, &t.0, "b")?;
    let mut c = Proc::with_onion_and_bridges(HOST_TEST, &t.0, "c", &t.0.join("no-such-file.txt"))?;
    for (host, password) in [(&mut b, "password of b"), (&mut c, "password of c")] {
        create(host, password, &[])?;
        assert_eq!((*host.status()?.get_or_null("tor_bridges")), json!({"lines": 0, "usable": true}));
        host.ok("host.unlock", json!({"password": password}))?;
        wait_for("a Tor process without bridges", || Ok((*host.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    }
    assert!(!only_dir(&t.0.join("b"), "onion-")?.join("tor-bridges.seen").exists());
    assert!(!only_dir(&t.0.join("c"), "onion-")?.join("tor-bridges.seen").exists());

    // a folder where the file should be: the choice cannot be read
    let odd = t.0.join("a-folder");
    std::fs::create_dir_all(&odd).checked()?;
    let mut d = Proc::with_onion_and_bridges(HOST_TEST, &t.0, "d", &odd)?;
    create(&mut d, "password of d", &[])?;
    assert_eq!((*d.status()?.get_or_null("tor_bridges")), json!({"lines": 1, "usable": false}));
    d.ok("host.unlock", json!({"password": "password of d"}))?;
    wait_for("the Tor process of d to say why", || {
        let s = d.ok("paycore.onion.status", json!({}))?;
        Ok((*s.get_or_null("phase")) != "listening" && s.get_or_null("problem").as_str().is_some_and(|p| p.contains("bridges")))
    })?;
    assert_eq!(std::fs::read_to_string(only_dir(&t.0.join("d"), "onion-")?.join("tor-bridges.seen")).checked()?, "unusable");
    assert_ne!((*d.ok("paycore.onion.status", json!({}))?.get_or_null("phase")), "listening");

    // one choice for everything that uses Tor: the chain process, the message
    // transport and the address process are each handed the same lines
    let mut command = host_command(HOST_TEST, &t.0, "e");
    command
        .arg("--chain")
        .arg(CHAIN)
        .arg("--transport")
        .arg(STUB)
        .arg("--relay")
        .arg("wss://relay.example")
        .arg("--onion")
        .arg(ONION)
        .arg("--tor-bridges")
        .arg(&file);
    let mut e = Proc::spawn(command)?;
    create(&mut e, "password of e", &[])?;
    e.ok("host.unlock", json!({"password": "password of e"}))?;
    e.ok("paycore.identity.create", json!({}))?;
    let mut found = Vec::new();
    wait_for("the three processes of e to be handed the bridges", || {
        // As on a sleeping phone, do not poll paycore.onion.status.
        found.clear();
        seen_under(&t.0.join("e"), &mut found);
        Ok(found.len() >= 3)
    })?;
    assert_eq!(found.len(), 3, "{found:?}");
    for path in &found {
        assert_eq!(std::fs::read_to_string(path).checked()?, lines, "{path:?}");
    }

    // K201: the owner changes the bridges of the chosen connection while the
    // wallet is open: each of the three is started anew on the new lines, no
    // restart of the wallet and no password again
    let mut command = host_command(HOST_TEST, &t.0, "f");
    command.arg("--managed-test-route")
        .arg("--chain").arg(CHAIN)
        .arg("--transport").arg(STUB).arg("--relay").arg("wss://relay.example")
        .arg("--onion").arg(ONION);
    let mut f = Proc::spawn(command)?;
    create(&mut f, "password of f", &[])?;
    f.ok("host.unlock", json!({"password": "password of f"}))?;
    f.ok("paycore.identity.create", json!({}))?;
    for bridge in [OTHER_BRIDGE.to_owned(), OTHER_BRIDGE.replace("192.0.2.1", "192.0.2.2")] {
        f.ok("host.connection", json!({"action": "tor", "way": "obfs4", "bridges": bridge}))?;
        wait_for("the three processes of f to be started on the chosen lines", || {
            found.clear();
            seen_under(&t.0.join("f"), &mut found);
            Ok(found.len() == 3 && found.iter().all(|p| std::fs::read_to_string(p).is_ok_and(|text| text.trim() == bridge)))
        })?;
    }
    // the wallet stayed open
    f.ok("paycore.info", json!({}))?;
    Ok(())
}

#[test]
fn a_payment_to_an_address_crosses_between_two_hosts() -> TestResult {
    let t = Temp::new("onion")?;
    let mut a = Proc::with_onion(HOST_TEST, &t.0, "a")?;
    let mut command = host_command(HOST_TEST, &t.0, "b");
    command.arg("--managed-test-route").arg("--onion").arg(ONION);
    let mut b = Proc::spawn(command)?;
    let phrase_a = create(&mut a, "password of a", &[5 * GRIN, 3 * GRIN])?;
    create(&mut b, "password of b", &[])?;
    assert_eq!((*(*a.status()?.get_or_null("onion")).get_or_null("configured")), true);
    // a locked wallet has no Tor: its address key is not there to give
    assert_eq!(a.kind("paycore.onion.status", json!({}))?, "locked");
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    b.ok("host.connection", json!({"action": "tor", "way": "tor", "bridges": ""}))?;
    wait_for("both Tor processes", || {
        Ok((*a.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening" && (*b.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening")
    })?;
    // each wallet keeps Tor's files in a directory of its own
    let (dir_a, dir_b) = (only_dir(&t.0.join("a"), "onion-")?, only_dir(&t.0.join("b"), "onion-")?);
    assert_ne!(dir_a, dir_b);

    let to = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    a.ok("paycore.contacts.set", json!({"key":SOMEBODY,"name":"recipient","address":to}))?;
    let p = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    assert_eq!((*a.ok("paycore.onion.send", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "posted");
    // the recipient does not know the sender: the user is asked
    wait_for("the payment to wait for b", || Ok(!b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty()))?;
    let ask = b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    assert_eq!((*ask.get_or_null("amount")), GRIN.to_string());
    assert!(b.events.lock().checked()?.iter().any(|e| (*(*e.get_or_null("params")).get_or_null("source")) == "onion" && (*(*(*e.get_or_null("params")).get_or_null("event")).get_or_null("kind")) == "needs_approval"));
    let reply = b.ok("paycore.onion.accept", json!({"id": (*ask.get_or_null("id")), "slate_id": (*ask.get_or_null("slate_id"))}))?;
    assert!((*reply.get_or_null("slate")).as_str().checked()?.len() > 100);
    assert_eq!((*reply.get_or_null("reply_queued")), true);
    wait_for("the reply to be held", || {
        Ok(a.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*e.get_or_null("params").get_or_null("source")) == "onion" && (*e.get_or_null("params").get_or_null("event").get_or_null("kind")) == "reply_held" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op"))))
    })?;
    // nothing is signed until the user confirms
    let book = a.ok("paycore.contacts.list", json!({}))?;
    let reached = book.pointer("/contacts/0/reach/tor").checked()?;
    assert_eq!(reached.get_or_null("ok"), 1);
    assert_eq!(reached.get_or_null("failed"), 0);
    assert!(reached.get_or_null("last_ms").is_u64());
    let st = a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("reply_held"))), (&json!("prepared"), &json!(true)));
    let fin = a.ok("paycore.send.finalize_held", json!({"op": (*p.get_or_null("op"))}))?;
    assert!((*fin.get_or_null("tx")).as_str().checked()?.len() > 100);
    assert!(!(*fin.get_or_null("payment_proof")).is_null());

    // a payment nobody takes: the sender is told, the payment stays as it was
    let q = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    a.ok("paycore.onion.send", json!({"op": (*q.get_or_null("op"))}))?;
    wait_for("the second payment to wait for b", || Ok(!b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty()))?;
    let ask = b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    b.ok("paycore.onion.decline", json!({"id": (*ask.get_or_null("id"))}))?;
    wait_for("the refusal to reach a", || {
        Ok(a.ok("paycore.onion.status", json!({}))?.get_or_null("sends").as_array().checked()?.iter().any(|s| (*s.get_or_null("op")) == (*q.get_or_null("op")) && (*s.get_or_null("state")) == "failed"))
    })?;
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*q.get_or_null("op"))}))?.get_or_null("state")), "prepared");

    // A Tor restart ends the waiting connection and its manual approval.
    a.ok("paycore.send.cancel", json!({"op": (*q.get_or_null("op"))}))?;
    assert_eq!(a.ok("paycore.contacts.list", json!({}))?.pointer("/contacts/0/reach/tor"), Some(reached));
    let old = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    a.ok("paycore.onion.send", json!({"op": (*old.get_or_null("op"))}))?;
    wait_for("a request before the Tor restart", || Ok(!b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty()))?;
    let old_ask = b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    b.ok("host.connection", json!({"action": "tor", "way": "obfs4", "bridges": OTHER_BRIDGE}))?;
    wait_for("b's new Tor session", || Ok((*b.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    a.ok("paycore.send.cancel", json!({"op": (*old.get_or_null("op"))}))?;
    let current = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    let current_id = a.ok("paycore.send.review", json!({"op": (*current.get_or_null("op"))}))?.get_or_null("slate_id").clone();
    a.ok("paycore.onion.send", json!({"op": (*current.get_or_null("op"))}))?;
    let mut current_ask = Value::Null;
    wait_for("a request in the new Tor session", || {
        let status = b.ok("paycore.onion.status", json!({}))?;
        let Some(ask) = status.get_or_null("asks").as_array().checked()?.iter().find(|ask| (*ask.get_or_null("slate_id")) == current_id) else {
            return Ok(false);
        };
        current_ask = ask.clone();
        Ok(true)
    })?;
    assert_ne!((*current_ask.get_or_null("id")), (*old_ask.get_or_null("id")));
    let decision = json!({"id": (*old_ask.get_or_null("id")), "slate_id": (*old_ask.get_or_null("slate_id"))});
    assert_eq!(b.kind("paycore.onion.accept", decision)?, "refused");
    let decision = json!({"id": (*current_ask.get_or_null("id")), "slate_id": (*current_ask.get_or_null("slate_id"))});
    assert_eq!((*b.ok("paycore.onion.accept", decision)?.get_or_null("reply_queued")), true);

    // no secret of the wallet in any file - Tor's directories included
    let mut all = Vec::new();
    files(&t.0, &mut all)?;
    let words: Vec<&str> = phrase_a.split(' ').collect();
    for (path, content) in &all {
        let text = String::from_utf8_lossy(content);
        for secret in ["password of a", "password of b", &words.get(..3).checked()?.join(" ")] {
            assert!(!text.contains(secret), "{secret:?} in {path:?}");
        }
    }

    // locking ends the Tor process of that wallet and no other
    a.ok("host.lock", json!({}))?;
    assert_eq!(a.kind("paycore.onion.status", json!({}))?, "locked");
    assert_eq!((*b.ok("paycore.onion.status", json!({}))?.get_or_null("phase")), "listening");
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the Tor process of a to return", || Ok((*a.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "finalized");
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

/// The wallet never waits for the transport: a transport that is slow to
/// start, refuses, or dies is reported, tried again after a pause, and
/// meanwhile nothing is said that is not known.
#[test]
fn the_wallet_does_not_depend_on_the_transport_being_up() -> TestResult {
    // a transport that never becomes ready
    let t = Temp::new("slow")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some("silent"))?;
    create(&mut h, "pw", &[5 * GRIN])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    let began = Instant::now();
    let me = h.ok("paycore.identity.create", json!({}))?;
    assert!(began.elapsed() < Duration::from_secs(5), "the identity does not wait for the transport");
    assert_eq!(h.phase()?, "starting");
    // nothing can be sealed, so nothing is reserved either
    assert_eq!(h.kind("paycore.contacts.set", json!({"key": (*me.get_or_null("public")), "name": "me"}))?, "refused");
    h.ok("paycore.contacts.set", json!({"key": SOMEBODY, "name": "somebody"}))?;
    let refused = h.call("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": SOMEBODY}))?;
    assert_eq!(refused.checked_error()?, json!({"code": -32019, "message": "transport_starting", "data": {"kind": "transport_starting", "reason": ""}}));
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("spendable")), (5 * GRIN).to_string());
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("reserved")), "0");
    assert_eq!((*h.ok("paycore.history", json!({}))?.get_or_null("sends")), json!([]));
    // by hand it still works
    assert!(h.call("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.is_ok());
    let began = Instant::now();
    h.ok("host.lock", json!({}))?;
    assert!(began.elapsed() < Duration::from_secs(5), "locking does not wait for the transport");
    assert_eq!(h.phase()?, "none");
    assert_eq!(h.end()?.0, 0);

    // a transport that refuses to start: reported, and tried again
    let t = Temp::new("refuse")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some("refuse"))?;
    create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    wait_for("the refusal", || Ok(h.phase()? == "down"))?;
    let st = h.status()?;
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("error")), "the transport did not start: the relay address is not usable");
    let starts = st.get_or_null("transport").get_or_null("starts").as_u64().checked()?;
    wait_for("another attempt", || Ok(h.status()?.get_or_null("transport").get_or_null("starts").as_u64().checked()? > starts))?;
    assert_eq!((*h.ok("paycore.delivery.pump", json!({}))?.get_or_null("published")), json!([]));

    // a transport program that does not exist
    let mut command = host_command(HOST_TEST, &t.0, "q");
    command
        .arg("--transport")
        .arg(t.0.join("no-such-program"))
        .arg("--relay")
        .arg("wss://relay.example");
    let mut q = Proc::spawn(command)?;
    create(&mut q, "pw", &[])?;
    q.ok("host.unlock", json!({"password": "pw"}))?;
    q.ok("paycore.identity.create", json!({}))?;
    assert_eq!(q.phase()?, "down");
    assert_eq!((*(*q.status()?.get_or_null("transport")).get_or_null("error")), "the transport process could not be started");

    // a transport that dies is started again, with the same identity
    let t = Temp::new("dies")?;
    let relay = t.relay()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    wait_for("the transport", || Ok(h.phase()? == "ready"))?;
    let first = transports(&t.0)?;
    assert_eq!((first.len(), (*(*h.status()?.get_or_null("transport")).get_or_null("starts")).as_u64()), (1, Some(1)));
    kill(*first.first().checked()?)?;
    // the killed one could not remove its marker
    std::fs::remove_file(t.0.join("relay").join(format!("{}.alive", *first.first().checked()?))).checked()?;
    wait_for("the host to notice", || Ok(h.status()?.get_or_null("transport").get_or_null("starts").as_u64() == Some(2)))?;
    wait_for("the transport to return", || Ok(h.phase()? == "ready"))?;
    let second = transports(&t.0)?;
    assert_eq!(second.len(), 1);
    assert_ne!(second, first);
    Ok(())
}

/// When the relay refuses, the interface is told why, in plain text, and
/// the relay is not asked again and again: the pause between attempts
/// grows. The user can ask for an attempt at once.
#[test]
fn a_refusing_relay_is_reported_and_not_hammered() -> TestResult {
    let t = Temp::new("refusal")?;
    let relay = t.relay()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    create(&mut h, "pw", &[5 * GRIN])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    wait_for("the transport", || Ok(h.phase()? == "ready"))?;
    let processes = transports(&t.0)?;
    h.ok("paycore.contacts.set", json!({"key": SOMEBODY, "name": "somebody"}))?;
    assert_eq!(h.phase()?, "ready");
    assert_eq!((*h.status()?.get_or_null("transport").get_or_null("starts")), 1);
    assert_eq!(transports(&t.0)?, processes);
    assert_eq!((*(*h.status()?.get_or_null("transport")).get_or_null("problem")), Value::Null);
    // what a relay says is anybody's text
    let trouble = t.0.join("relay").join("trouble");
    std::fs::write(&trouble, "the relay did not accept the message: blocked:\u{7} not\non the list \u{444}").checked()?;
    let p = h.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": SOMEBODY}))?;
    let attempts = |h: &Proc| -> TestResult<usize> {
        Ok(h.events
            .lock()
            .checked()?
            .iter()
            .filter(|e| (*e.get_or_null("params").get_or_null("source")) == "published" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op")))
            .count())
    };
    wait_for("the refusal to be reported", || Ok(h.status()?.get_or_null("transport").get_or_null("problem").is_string()))?;
    assert_eq!(
        (*(*h.status()?.get_or_null("transport")).get_or_null("problem")),
        "the relay did not accept the message: blocked:? not?on the list ?"
    );
    assert_eq!((*(*h.status()?.get_or_null("transport")).get_or_null("phase")), "ready", "a refusing relay is not a dead transport");
    // the worker makes a round five times a second; the envelope is offered
    // at once, after two seconds, after four more
    std::thread::sleep(Duration::from_millis(3500));
    let seen = attempts(&h)?;
    assert!((1..=2).contains(&seen), "{seen} attempts in the first seconds");
    assert_eq!((*h.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("delivery")), "waiting_relay");
    // the relay comes round; the user does not have to wait out the pause
    std::fs::remove_file(&trouble).checked()?;
    let r = h.ok("paycore.delivery.pump", json!({"now": true}))?;
    assert_eq!((*(*(*r.get_or_null("published")).get_or_null(0)).get_or_null("delivery")), "relay_accepted");
    wait_for("the report to clear", || Ok(h.status()?.get_or_null("transport").get_or_null("problem").is_null()))?;
    assert_eq!((*h.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("delivery")), "relay_accepted");
    Ok(())
}
