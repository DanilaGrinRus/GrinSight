use super::*;

const PASSWORD: &str = "isolated request payment";
const FUNDS: u64 = 5 * GRIN;

fn slatepack_address(wallet: &mut Proc) -> TestResult<String> {
    use bech32::{ToBase32, Variant};
    // paycore.address exposes key bytes in hex; the wallet displays those
    // bytes as a network-specific Slatepack address on its contact card.
    let details = wallet.ok("paycore.address", json!({}))?;
    let key = hex::decode(details["address"].as_str().checked()?).checked()?;
    let address = details["slatepack"].as_str().checked()?;
    assert_eq!(
        address,
        bech32::encode("tgrin", key.to_base32(), Variant::Bech32).checked()?
    );
    Ok(address.to_owned())
}

fn reopen(mut old: Proc, base: &Path, name: &str, peer: &str, height: u64) -> TestResult<Proc> {
    old.child.kill().checked()?;
    old.child.wait().checked()?;
    drop(old);
    let mut opened = Proc::with_chain(HOST_TEST, base, name, None, peer)?;
    opened.ok("host.unlock", json!({"password":PASSWORD}))?;
    wait_for("wallet reopened at selected tip", || Ok(opened.tip()? == height))?;
    Ok(opened)
}

#[test]
fn request_survives_issuer_restart_before_first_receive() -> TestResult {
    pay_with_restart(false)
}

#[test]
fn request_survives_lost_s2_reply_and_issuer_restart() -> TestResult {
    pay_with_restart(true)
}

fn pay_with_restart(lost_reply: bool) -> TestResult {
    use sha2::{Digest, Sha256};

    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new("request-payment")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut payer = Proc::with_chain(HOST_TEST, &t.0, "payer", None, &peer)?;
    let mut issuer = Proc::with_chain(HOST_TEST, &t.0, "issuer", None, &peer)?;
    let words = create(&mut payer, PASSWORD, &[])?;
    create(&mut issuer, PASSWORD, &[])?;
    for wallet in [&mut payer, &mut issuer] {
        wallet.ok("host.unlock", json!({"password":PASSWORD}))?;
    }
    wait_for("two anchors", || Ok(payer.tip()? == 100 && issuer.tip()? == 100))?;
    chain.mine(
        11,
        BlockFacts {
            outputs: vec![coin(&words, FUNDS, 0)?],
            ..BlockFacts::default()
        },
    )?;
    chain.empty(12)?;
    wait_for("funded payer", || {
        Ok(payer.spendable()? == FUNDS.to_string() && issuer.tip()? == 102)
    })?;
    let address = slatepack_address(&mut payer)?;
    let destination = slatepack_address(&mut issuer)?;
    // Leave the first of two equal requests unpaid. Only the second one
    // may lead back to this operation after either process restarts.
    let terms = json!({"payer":address,"amount":GRIN.to_string()});
    let unpaid = issuer.ok("paycore.request.issue", terms.clone())?;
    let issued = issuer.ok("paycore.request.issue", terms)?;
    assert_ne!(unpaid["request_id"], issued["request_id"]);
    assert!(issued["request_id"].as_str().is_some_and(|s| !s.is_empty()));
    let request = &issued["request"];
    assert!(request.as_str().checked()?.starts_with("GRINSIGHT-REQUEST-1:"));
    let review = payer.ok("paycore.request.review", json!({"request":request}))?;
    assert_eq!(review["request_id"], issued["request_id"]);
    assert_eq!(review["amount"], GRIN.to_string());
    assert_eq!(review["address"], destination);
    let fee = review["fee"].as_str().checked()?.parse::<u64>().checked()?;
    let pay = json!({"request":request,"max_amount":GRIN.to_string(),"max_fee":review["fee"]});
    let first = payer.ok("paycore.request.pay", pay.clone())?;
    let outgoing = payer.ok("paycore.send.review", json!({"op":first["op"]}))?;
    assert_eq!(outgoing["request_id"], issued["request_id"]);
    assert_eq!(outgoing["slate"], first["slate"]);
    assert!(first["slate"]
        .as_str()
        .checked()?
        .starts_with("GRINSIGHT-REQUEST-S1-1:"));
    let retry = payer.ok("paycore.request.pay", pay.clone())?;
    assert_eq!(retry["op"], first["op"]);
    assert_eq!(retry["slate"], first["slate"]);
    let mut resend = pay.clone();
    resend["existing_op"] = first["op"].clone();
    assert_eq!(payer.ok("paycore.request.pay", resend.clone())?["slate"], first["slate"]);
    let receive = json!({"slate":first["slate"]});
    let lost_s2 = if lost_reply {
        let first_reply = issuer.ok("paycore.request.receive", receive.clone())?;
        // Only the test observer keeps a digest. The payer has not seen S2.
        Some(Sha256::digest(first_reply["slate"].as_str().checked()?.as_bytes()))
    } else {
        None
    };
    issuer = reopen(issuer, &t.0, "issuer", &peer, 102)?;
    chain.set("selected", None)?;
    let reply = issuer.ok("paycore.request.receive", receive.clone())?;
    let s2 = reply["slate"].as_str().checked()?;
    if let Some(expected) = lost_s2 {
        assert_eq!(Sha256::digest(s2.as_bytes()), expected);
    }
    assert_eq!(issuer.ok("paycore.request.receive", receive)?["slate"], s2);
    assert_eq!(issuer.spendable()?, "0");
    chain.set("selected", Some(""))?;
    let finalize = json!({"op":first["op"],"slate":s2});
    let signed = payer.ok("paycore.send.finalize", finalize.clone())?;
    assert_eq!(payer.ok("paycore.send.finalize", finalize)?["tx"], signed["tx"]);
    let tx = hex::decode(signed["tx"].as_str().checked()?).checked()?;
    let decoded: Transaction = ser::deserialize_default(&mut tx.as_slice()).checked()?;
    decoded
        .validate(grin_core::core::transaction::Weighting::AsTransaction)
        .checked()?;
    let block = chain.mine(13, block_of(&tx)?)?;
    wait_for("both wallets on payment block", || {
        Ok(payer.tip()? == block && issuer.tip()? == block)
    })?;
    payer = reopen(payer, &t.0, "payer", &peer, block)?;
    issuer = reopen(issuer, &t.0, "issuer", &peer, block)?;
    let other = payer.ok("paycore.request.review", json!({"request":unpaid["request"]}))?;
    assert_eq!(other["request_id"], unpaid["request_id"]);
    assert_eq!(other.get("paid_op"), Some(&Value::Null));
    let paid_again = payer.ok("paycore.request.review", json!({"request":request}))?;
    assert_eq!(paid_again["request_id"], issued["request_id"]);
    assert_eq!(paid_again["paid_op"], first["op"]);
    let again = payer.ok("paycore.request.pay", pay)?;
    assert_eq!(again["op"], first["op"]);
    assert!(payer.call("paycore.request.pay", resend)?.is_err());
    let balance = payer.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone();
    assert_eq!(balance["reserved"], "0");
    assert_eq!(balance["spendable"], (FUNDS - GRIN - fee).to_string());
    assert_eq!(issuer.spendable()?, GRIN.to_string());
    let paid = payer.ok("paycore.history", json!({}))?;
    let sends = paid["sends"].as_array().checked()?;
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0]["op"], first["op"]);
    assert_eq!(sends[0]["request_id"], issued["request_id"]);
    assert_eq!(sends[0]["state"], "confirmed");
    assert_eq!(sends[0]["reserved"], "0");
    let received = issuer.ok("paycore.history", json!({}))?;
    let incoming = received["incoming"].as_array().checked()?;
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0]["request_id"], issued["request_id"]);
    assert_eq!(incoming[0]["amount"], GRIN.to_string());
    println!("S2_previously_saved={lost_reply} block={block} tx_sha256={} payer={} reserved=0 issuer={GRIN} sends=1 incoming=1",
        hex::encode(Sha256::digest(tx)), FUNDS - GRIN - fee);
    assert_eq!(payer.end()?.0, 0);
    assert_eq!(issuer.end()?.0, 0);
    Ok(())
}

#[test]
fn request_refuses_another_wallet_changes_and_unapproved_terms() -> TestResult {
    let t = Temp::new("request-refused")?;
    let mut owner = Proc::start(HOST_TEST, &t.0, "issuer", None)?;
    let mut payer = Proc::start(HOST_TEST, &t.0, "payer", None)?;
    let mut other = Proc::start(HOST_TEST, &t.0, "other", None)?;
    create(&mut owner, PASSWORD, &[])?;
    for wallet in [&mut payer, &mut other] {
        create(wallet, PASSWORD, &[FUNDS])?;
    }
    for wallet in [&mut owner, &mut payer, &mut other] {
        wallet.ok("host.unlock", json!({"password":PASSWORD}))?;
    }
    let to = slatepack_address(&mut payer)?;
    let issue = owner.ok("paycore.request.issue", json!({"amount":GRIN.to_string(),"payer":to}))?;
    let request = &issue["request"];
    let review = payer.ok("paycore.request.review", json!({"request":request}))?;
    let pay = json!({"request":request,"max_amount":review["amount"],"max_fee":review["fee"]});
    assert!(other
        .call("paycore.request.review", json!({"request":request}))?
        .is_err());
    assert!(other.call("paycore.request.pay", pay.clone())?.is_err());
    let mut stale = pay.clone();
    stale["existing_op"] = json!("0123456789abcdef0123456789abcdef");
    assert!(payer.call("paycore.request.pay", stale)?.is_err());
    for (field, limit) in [("max_fee", "0"), ("max_amount", "999999999")] {
        let mut mismatch = pay.clone();
        mismatch[field] = json!(limit);
        assert!(payer.call("paycore.request.pay", mismatch)?.is_err());
    }
    // The v1 contract encodes network, genesis, salt and then the amount.
    // Keep both addresses, caps and text encoding valid; change only the
    // signed amount, downward, so the amount ceiling itself would allow it.
    let (prefix, payload) = request.as_str().checked()?.split_once(':').checked()?;
    let mut body = hex::decode(payload).checked()?;
    let amount = body.get_mut(49..57).checked()?;
    assert_eq!(&*amount, &GRIN.to_be_bytes());
    amount.copy_from_slice(&(GRIN - 1).to_be_bytes());
    let damaged = format!("{prefix}:{}", hex::encode(body));
    let mut substituted = pay.clone();
    substituted["request"] = json!(damaged);
    assert!(payer
        .call("paycore.request.review", json!({"request":damaged}))?
        .is_err());
    assert!(payer.call("paycore.request.pay", substituted)?.is_err());
    for wallet in [&mut payer, &mut other] {
        assert_eq!(wallet.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone()["reserved"], "0");
        assert!(wallet.ok("paycore.history", json!({}))?["sends"]
            .as_array()
            .checked()?
            .is_empty());
    }
    let s1 = payer.ok("paycore.request.pay", pay.clone())?;
    let envelope = s1["slate"].as_str().checked()?;
    assert!(other
        .call("paycore.request.receive", json!({"slate":envelope}))?
        .is_err());
    assert!(owner
        .call("paycore.request.receive", json!({"slate":change_payload(envelope)?}))?
        .is_err());
    assert!(other.ok("paycore.history", json!({}))?["incoming"]
        .as_array()
        .checked()?
        .is_empty());
    let s2 = owner.ok("paycore.request.receive", json!({"slate":envelope}))?;
    assert!(s2["slate"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(
        owner.ok("paycore.history", json!({}))?["incoming"]
            .as_array()
            .checked()?
            .len(),
        1
    );
    payer.ok("paycore.send.cancel", json!({"op":s1["op"]}))?;
    assert_eq!(payer.ok("paycore.request.pay", pay)?["op"], s1["op"]);
    assert!(payer
        .call("paycore.send.finalize", json!({"op":s1["op"],"slate":s2["slate"]}))?
        .is_err());
    let balance = payer.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone();
    assert_eq!(balance["reserved"], "0");
    assert_eq!(balance["spendable"], FUNDS.to_string());
    assert_eq!(
        payer.ok("paycore.history", json!({}))?["sends"]
            .as_array()
            .checked()?
            .len(),
        1
    );
    for wallet in [payer, owner, other] {
        assert_eq!(wallet.end()?.0, 0);
    }
    Ok(())
}

fn change_payload(value: &str) -> TestResult<String> {
    let (prefix, payload) = value.split_once(':').checked()?;
    let mut changed = payload.as_bytes().to_vec();
    let middle = changed.len() / 2;
    let byte = changed.get_mut(middle).checked()?;
    *byte = if *byte == b'0' { b'1' } else { b'0' };
    Ok(format!("{prefix}:{}", String::from_utf8(changed).checked()?))
}

#[test]
fn one_request_accepts_only_its_first_authorized_s1_after_restart() -> TestResult {
    let t = Temp::new("request-two-attempts")?;
    let open = |name| Proc::start(HOST_TEST, &t.0, name, None);
    let mut issuer = open("issuer")?;
    let mut payer = open("payer")?;
    create(&mut issuer, PASSWORD, &[])?;
    create(&mut payer, PASSWORD, &[FUNDS])?;
    let unlock = json!({"password":PASSWORD});
    issuer.ok("host.unlock", unlock.clone())?;
    payer.ok("host.unlock", unlock.clone())?;
    let address = slatepack_address(&mut payer)?;
    let issued = issuer.ok(
        "paycore.request.issue",
        json!({"amount":GRIN.to_string(),"payer":address}),
    )?;
    let review = payer.ok("paycore.request.review", json!({"request":issued["request"]}))?;
    let pay = json!({"request":issued["request"],"max_amount":review["amount"],"max_fee":review["fee"]});

    // Two independent copies of this synthetic, stopped payer allow two
    // distinct, genuinely authorized S1s to arrive for a single request.
    assert_eq!(payer.end()?.0, 0);
    copy_dir(&t.0.join("payer"), &t.0.join("payer-copy"))?;
    copy_dir(&t.0.join("payer-guard"), &t.0.join("payer-copy-guard"))?;
    let mut payer = open("payer")?;
    let mut copy = open("payer-copy")?;
    payer.ok("host.unlock", unlock.clone())?;
    copy.ok("host.unlock", unlock.clone())?;
    let first = payer.ok("paycore.request.pay", pay.clone())?;
    let second = copy.ok("paycore.request.pay", pay)?;
    assert_ne!(first["slate"], second["slate"]);
    let request = json!({"slate":first["slate"]});
    let accepted = issuer.ok("paycore.request.receive", request.clone())?;
    issuer.child.kill().checked()?;
    issuer.child.wait().checked()?;
    drop(issuer);
    let mut issuer = open("issuer")?;
    issuer.ok("host.unlock", unlock)?;
    assert!(issuer
        .call("paycore.request.receive", json!({"slate":second["slate"]}))?
        .is_err());
    assert_eq!(
        issuer.ok("paycore.request.receive", request)?["slate"],
        accepted["slate"]
    );
    let history = issuer.ok("paycore.history", json!({}))?;
    assert_eq!(history["incoming"].as_array().checked()?.len(), 1);
    assert_eq!(history["incoming"][0]["request_id"], issued["request_id"]);
    assert_eq!(issuer.spendable()?, "0");
    for wallet in [payer, copy, issuer] {
        assert_eq!(wallet.end()?.0, 0);
    }
    Ok(())
}

#[test]
fn stopped_payer_cannot_sign_late_s2_and_can_release_its_request_reserve() -> TestResult {
    let t = Temp::new("request-payer-restart")?;
    let open = |name| Proc::start(HOST_TEST, &t.0, name, None);
    let mut issuer = open("issuer")?;
    let mut payer = open("payer")?;
    create(&mut issuer, PASSWORD, &[])?;
    create(&mut payer, PASSWORD, &[FUNDS])?;
    let unlock = json!({"password":PASSWORD});
    issuer.ok("host.unlock", unlock.clone())?;
    payer.ok("host.unlock", unlock.clone())?;
    let address = slatepack_address(&mut payer)?;
    let issued = issuer.ok(
        "paycore.request.issue",
        json!({"payer":address,"amount":GRIN.to_string()}),
    )?;
    let request = json!({"request":issued["request"]});
    let review = payer.ok("paycore.request.review", request.clone())?;
    let pay = json!({"request":issued["request"],"max_amount":review["amount"],"max_fee":review["fee"]});
    let prepared = payer.ok("paycore.request.pay", pay.clone())?;
    payer.child.kill().checked()?;
    payer.child.wait().checked()?;
    drop(payer);
    let s2 = issuer.ok("paycore.request.receive", json!({"slate":prepared["slate"]}))?;
    let mut payer = open("payer")?;
    payer.ok("host.unlock", unlock)?;
    let review = payer.ok("paycore.request.review", request.clone())?;
    assert_eq!(review["paid_op"], prepared["op"]);
    assert_eq!(review["state"], "session_expired");
    let finalize = json!({"op":prepared["op"],"slate":s2["slate"]});
    assert!(payer.call("paycore.send.finalize", finalize.clone())?.is_err());
    assert_eq!(payer.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone()["reserved"], FUNDS.to_string());
    let history = payer.ok("paycore.history", json!({}))?;
    let held = history["sends"].as_array().checked()?.first().checked()?;
    assert_eq!(held["op"], prepared["op"]);
    assert_eq!(held["reserved"], FUNDS.to_string());
    payer.ok(
        "paycore.send.cancel",
        json!({"op":prepared["op"],"release_locked":true}),
    )?;
    assert!(payer.call("paycore.send.finalize", finalize)?.is_err());
    assert_eq!(payer.ok("paycore.request.pay", pay)?["op"], prepared["op"]);
    assert_eq!(payer.spendable()?, FUNDS.to_string());
    assert_eq!(payer.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone()["reserved"], "0");
    let history = payer.ok("paycore.history", json!({}))?;
    let sends = history["sends"].as_array().checked()?;
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0]["op"], prepared["op"]);
    assert_eq!(sends[0]["reserved"], "0");
    assert_eq!(issuer.spendable()?, "0");
    assert_eq!(issuer.end()?.0, 0);
    assert_eq!(payer.end()?.0, 0);
    Ok(())
}
