use super::*;

#[test]
fn board_and_exchange_are_on_in_a_new_wallet_and_stay_off_once_turned_off() -> TestResult {
    let tmp = Temp::new("board-default")?;
    let open = || Proc::start(HOST_TEST, &tmp.0, "owner", None);
    let password = "local board default test";
    let mut host = open()?;
    create(&mut host, password, &[])?;
    host.ok("host.unlock", json!({"password":password}))?;
    for service in ["host.board", "host.exchange"] {
        let status = host.ok(&format!("{service}.status"), json!({}))?;
        assert_eq!(status.get_or_null("enabled"), true, "{service}");
        // On is not a permission to show this device's address.
        assert_eq!(status.get_or_null("direct_allowed"), false, "{service}");
        assert_eq!(status.get_or_null("direct_only"), false, "{service}");
        host.ok(&format!("{service}.configure"), json!({"enabled":false}))?;
    }
    assert_eq!(host.end()?.0, 0);
    let mut host = open()?;
    host.ok("host.unlock", json!({"password":password}))?;
    for service in ["host.board", "host.exchange"] {
        let status = host.ok(&format!("{service}.status"), json!({}))?;
        assert_eq!(status.get_or_null("enabled"), false, "{service}");
        assert_eq!(status.get_or_null("phase"), "off", "{service}");
    }
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

#[test]
fn invalid_messenger_settings_disable_only_the_messenger() -> TestResult {
    let t = Temp::new("invalid-messenger")?;
    std::fs::write(t.0.join("nostr-route.json"), b"{").checked()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&t.relay()?))?;
    create(&mut h, "local password", &[])?;
    h.ok("host.unlock", json!({"password":"local password"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("paycore.balance", json!({}))?;
    let st = h.status()?;
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("phase")), "down");
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("direct_chat")), false);
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("starts")), 0);
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("error")), "the saved messenger settings cannot be read");
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

#[test]
fn nostr_reconfigures_only_its_mailbox_and_uses_the_saved_policy() -> TestResult {
    let t = Temp::new("live-nostr-route")?;
    let mut command = Command::new(HOST_TEST);
    command
        .arg("--profile").arg(t.0.join("p"))
        .arg("--guard-dir").arg(t.0.join("p-guard"))
        .arg("--transport").arg(STUB)
        .arg("--relay").arg(t.relay()?)
        .arg("--nostr-off");
    let mut h = Proc::spawn(command)?;
    create(&mut h, "pw", &[5 * GRIN, 5 * GRIN])?;
    h.ok("host.unlock", json!({"password":"pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("paycore.contacts.set", json!({"key":SOMEBODY,"name":"contact"}))?;
    let address = h.ok("paycore.address", json!({}))?;
    assert_eq!(h.phase()?, "none");
    assert!(transports(&t.0)?.is_empty());

    let tor = json!({"direct_chat":false,"relay":"","chat_relay":"","socks_proxy":"","payments_without_tor":false});
    let activate = json!({"enabled":true,"route_settings":tor});
    let enabled = h.ok("host.nostr", activate.clone())?;
    assert_eq!(enabled.pointer("/configured"), Some(&json!(true)));
    assert_eq!(enabled.pointer("/direct_chat"), Some(&json!(false)));
    wait_for("the relay after live enable", || Ok(h.phase()? == "ready"))?;
    let first = transports(&t.0)?;
    assert_eq!(first.len(), 1);
    h.ok("host.nostr", activate.clone())?;
    assert_eq!(transports(&t.0)?, first, "applying the same route leaves the helper running");
    let trouble = t.0.join("relay").join("trouble");
    std::fs::write(&trouble, "unavailable").checked()?;
    let prepared = h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":SOMEBODY}))?;
    let operation = prepared.get_or_null("op").clone();
    let config = t.0.join("nostr-route.json");
    let direct = json!({"direct_chat":true,"relay":"","chat_relay":"","socks_proxy":"","payments_without_tor":false});
    std::fs::write(&config, direct.to_string()).checked()?;
    assert_eq!(h.kind("host.nostr", activate.clone())?, "invalid_params");
    assert_eq!(h.phase()?, "none");
    assert!(transports(&t.0)?.is_empty());
    let changed = h.ok("host.nostr", json!({"enabled":true,"route_settings":direct}))?;
    assert_eq!(changed.pointer("/direct_chat"), Some(&json!(true)));
    assert_eq!(changed.pointer("/payments_without_tor"), Some(&json!(false)));
    wait_for("the relay after live route change", || Ok(h.phase()? == "ready"))?;
    std::fs::remove_file(&trouble).checked()?;
    h.ok("paycore.delivery.pump", json!({"now":true}))?;
    let params = json!({"op":operation});
    assert_ne!(h.ok("paycore.send.status", params.clone())?.pointer("/delivery"), Some(&json!("relay_accepted")));

    std::fs::write(&config, "{").checked()?;
    assert_eq!(h.kind("host.nostr", activate.clone())?, "invalid_params");
    assert!(transports(&t.0)?.is_empty());
    let disabled = h.ok("host.nostr", json!({"enabled":false}))?;
    assert_eq!(disabled.pointer("/configured"), Some(&json!(false)));
    assert_eq!(disabled.pointer("/phase"), Some(&json!("none")));
    assert_eq!(h.status()?.pointer("/profile"), Some(&json!("unlocked")));
    assert_eq!(h.ok("paycore.address", json!({}))?, address);

    std::fs::remove_file(config).checked()?;
    h.ok("host.nostr", activate)?;
    wait_for("the relay after restoring the Tor route", || Ok(h.phase()? == "ready"))?;
    h.ok("paycore.delivery.pump", json!({"now":true}))?;
    assert_eq!(h.ok("paycore.send.status", params)?.pointer("/delivery"), Some(&json!("relay_accepted")));
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

#[test]
fn switching_to_direct_chat_keeps_existing_and_new_payments_off_that_route() -> TestResult {
    let t = Temp::new("chat-route")?;
    let relay = t.relay()?;
    let trouble = t.0.join("relay").join("trouble");
    std::fs::write(&trouble, "unavailable").checked()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    create(&mut h, "pw", &[5 * GRIN, 5 * GRIN])?;
    h.ok("host.unlock", json!({"password":"pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("paycore.contacts.set", json!({"key":SOMEBODY,"name":"contact"}))?;
    wait_for("ready", || Ok(h.phase()? == "ready"))?;
    let pending = h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":SOMEBODY}))?;
    assert_eq!(h.end()?.0, 0);
    std::fs::remove_file(&trouble).checked()?;
    std::fs::write(t.0.join("nostr-route.json"), br#"{"direct_chat":true,"relay":""}"#).checked()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    h.ok("host.unlock", json!({"password":"pw"}))?;
    wait_for("ready for direct chat", || Ok(h.phase()? == "ready"))?;
    assert_eq!((*(*h.status()?.get_or_null("transport")).get_or_null("direct_chat")), true);
    h.ok("paycore.delivery.pump", json!({"now":true}))?;
    assert_ne!((*h.ok("paycore.send.status", json!({"op":(*pending.get_or_null("op"))}))?.get_or_null("delivery")), "relay_accepted");
    assert!(h.call("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":SOMEBODY}))?.is_err());
    for entry in std::fs::read_dir(t.0.join("relay")).checked()? {
        assert!(!entry.checked()?.path().extension().is_some_and(|x| x == "msg"));
    }
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

#[test]
fn two_open_wallets_compare_the_six_words_without_marking_trust() -> TestResult {
    let t = Temp::new("contact-phrase")?;
    let relay = t.relay()?;
    let mut a = Proc::start(HOST_TEST, &t.0, "a", Some(&relay))?;
    let mut b = Proc::start(HOST_TEST, &t.0, "b", Some(&relay))?;
    create(&mut a, "pw one", &[])?;
    create(&mut b, "pw two", &[])?;
    a.ok("host.unlock", json!({"password":"pw one"}))?;
    b.ok("host.unlock", json!({"password":"pw two"}))?;
    let address_a = a.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let address_b = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let key_a = a.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    let key_b = b.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    a.ok("paycore.contacts.set", json!({"key":key_b,"name":"b","address":address_b}))?;
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"a","address":address_a}))?;
    wait_for("both local relay connections", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;

    let badge = |host: &mut Proc| -> TestResult<Value> {
        let list = host.ok("paycore.contacts.list", json!({}))?;
        assert_eq!(list.pointer("/contacts/0/checked"), Some(&json!(false)));
        Ok(list.pointer("/contacts/0/phrase").checked()?.clone())
    };
    let compare_a = json!({"key":key_b});
    let compare_b = json!({"key":key_a});
    assert_eq!(badge(&mut a)?, "idle");
    assert_eq!(a.ok("paycore.contacts.compare", compare_a.clone())?.pointer("/check"), Some(&json!("waiting")));
    wait_for("all six words and acknowledgement", || {
        let first = badge(&mut a)?;
        let second = badge(&mut b)?;
        Ok(first == "matches" && second == "matches")
    })?;

    for (host, key) in [(&mut a, &key_b), (&mut b, &key_a)] {
        let messages = host.ok("paycore.messages.list", json!({"key":key}))?;
        assert!(messages.get_or_null("messages").as_array().checked()?.is_empty());
    }
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"a","address":address_b}))?;
    assert_ne!(badge(&mut b)?, "matches");
    assert_eq!(b.ok("paycore.contacts.compare", compare_b)?.pointer("/check"), Some(&json!("waiting")));
    wait_for("one changed address is shown as mismatch by both wallets", || {
        let first = badge(&mut a)?;
        let second = badge(&mut b)?;
        Ok(first == "mismatch" && second == "mismatch")
    })?;
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}
