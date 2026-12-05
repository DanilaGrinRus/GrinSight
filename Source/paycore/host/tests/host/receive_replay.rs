use super::*;

#[test]
fn a_saved_manual_reply_survives_receiver_restart_without_a_second_credit() -> TestResult {
    reopen_after_s2(false)
}

#[test]
fn repeated_stateless_receive_after_restart_credits_only_the_chosen_output() -> TestResult {
    reopen_after_s2(true)
}

fn reopen_after_s2(automatic: bool) -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new(if automatic { "auto-s2-replay" } else { "saved-s2-replay" })?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut a = Proc::with_chain(HOST_TEST, &t.0, "sender", None, &peer)?;
    let mut b = Proc::with_chain(HOST_TEST, &t.0, "recipient", None, &peer)?;
    let seed = create(&mut a, "sender fixture", &[])?;
    create(&mut b, "receiver fixture", &[])?;
    a.ok("host.unlock", json!({"password":"sender fixture"}))?;
    let unlock = json!({"password":"receiver fixture"});
    b.ok("host.unlock", unlock.clone())?;
    wait_for("both anchors", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts {outputs:vec![coin(&seed, 5 * GRIN, 0)?], ..BlockFacts::default()})?;
    chain.empty(12)?;
    wait_for("funded sender and synced recipient", || {
        Ok(a.spendable()? == (5 * GRIN).to_string() && b.tip()? == 102)
    })?;
    let address = b.ok("paycore.address", json!({}))?["address"].clone();
    let sent = a.ok("paycore.send.prepare", json!({"amount":GRIN, "proof_to":address}))?;
    let request = json!({"slate":sent["slate"]});
    let id = a.ok("paycore.slate.read", request.clone())?["slate_id"].clone();
    if !automatic {
        // The payer has the S1, but the recipient has not seen it yet.
        b.child.kill().checked()?;
        b.child.wait().checked()?;
        drop(b);
        b = Proc::with_chain(HOST_TEST, &t.0, "recipient", None, &peer)?;
        b.ok("host.unlock", unlock.clone())?;
        wait_for("recipient reopened before first S1", || Ok(b.tip()? == 102))?;
        assert_eq!(b.spendable()?, "0");
    }
    let method = if automatic {
        b.ok("paycore.receive.set_auto", json!({"on":true}))?;
        "paycore.receive.auto"
    } else {
        "paycore.receive.draft"
    };
    // No selected tip. Receiving only must still work without enabling a spend.
    chain.set("selected", None)?;
    let first = b.ok(method, request.clone())?;
    b.child.kill().checked()?;
    b.child.wait().checked()?;
    drop(b);
    let mut b = Proc::with_chain(HOST_TEST, &t.0, "recipient", None, &peer)?;
    b.ok("host.unlock", unlock)?;
    wait_for("receiver recovered at the same height", || Ok(b.tip()? == 102))?;
    let retry = b.ok(method, request)?;
    if !automatic {
        let saved = b.ok("paycore.receive.reply", json!({"slate_id":id}))?;
        assert_eq!(first["slate"], saved["slate"]);
        assert_eq!(first["slate"], retry["slate"]);
    }
    assert_eq!(b.spendable()?, "0");
    chain.set("selected", Some(""))?;
    let final_params = json!({"op":sent["op"], "slate":retry["slate"]});
    let signed = a.ok("paycore.send.finalize", final_params.clone())?;
    assert_eq!(a.ok("paycore.send.finalize", final_params)?["tx"], signed["tx"]);
    if automatic {
        assert_eq!(a.kind("paycore.send.finalize", json!({"op":sent["op"], "slate":first["slate"]}))?, "conflict");
    }
    let tx = hex::decode(signed["tx"].as_str().checked()?).checked()?;
    let height = chain.mine(13, block_of(&tx)?)?;
    wait_for("one credit and no remaining sender reserve", || Ok(
        b.tip()? == height && b.spendable()? == GRIN.to_string()
        && a.ok("paycore.balance", json!({}))?["reserved"] == "0"
        && a.ok("paycore.send.status", json!({"op":sent["op"]}))?["state"] == "confirmed"
    ))?;
    let incoming = b.ok("paycore.history", json!({}))?;
    let known = incoming["incoming"].as_array().checked()?.iter().filter(|row| row["slate_id"] == id).count();
    assert_eq!(known, usize::from(!automatic));
    assert_eq!(a.ok("paycore.history", json!({}))?["sends"].as_array().checked()?.len(), 1);
    assert_eq!(b.end()?.0, 0);
    assert_eq!(a.end()?.0, 0);
    Ok(())
}
