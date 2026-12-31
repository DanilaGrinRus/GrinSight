use super::*;

#[test]
fn lost_prepare_reply_survives_host_process_death_and_repeated_send() -> TestResult {
    let tmp = Temp::new("lost-prepare-ipc")?;
    let open = || Proc::start(HOST_TEST, &tmp.0, "payer", None);
    let mut host = open()?;
    let unlock = json!({"password":"local lost receipt fixture"});
    let one_input = (5 * GRIN).to_string();
    host.ok("host.profile.create", json!({
        "network":"test", "password":unlock.get("password"),
        "test":{"funds":[&one_input, &one_input]}
    }))?;
    host.ok("host.unlock", unlock.clone())?;
    let intent = host.ok("paycore.send.intent", json!({}))?;
    let op = intent.get("intent_id").and_then(Value::as_str).checked()?;
    let amount = GRIN.to_string();
    let quote = host.ok("paycore.send.quote", json!({"amount":amount}))?;
    let params = json!({"intent_id":op, "amount":amount,
        "expected_amount":quote.get("amount"), "expected_fee":quote.get("fee")});

    // The IPC boundary discards the entire first reply. The UI has only the
    // original intent. Kill the writer without host.lock or a graceful exit.
    let id = host.next_id.checked_add(1).checked()?;
    host.send(&json!({"jsonrpc":"2.0", "id":id, "method":"paycore.send.prepare", "params":params}).to_string())?;
    let lost = host.answers.recv_timeout(Duration::from_secs(30)).checked()??;
    assert_eq!(lost.get("id"), Some(&json!(id)));
    drop(lost);
    host.child.kill().checked()?;
    host.child.wait().checked()?;
    drop(host);

    let mut reopened = open()?;
    reopened.ok("host.unlock", unlock)?;
    assert_eq!(reopened.ok("paycore.send.intent", json!({}))?.get("pending"), Some(&json!(op)));
    let check_state = |wallet: &mut Proc| -> TestResult {
        let balance = wallet.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone();
        assert_eq!(balance.get("reserved").and_then(Value::as_str), Some(one_input.as_str()));
        // Another equally large output remains spendable: a duplicate would be possible.
        assert_eq!(balance.get("spendable").and_then(Value::as_str), Some(one_input.as_str()));
        let history = wallet.ok("paycore.history", json!({"paged":true}))?;
        let sends = history.get("sends").and_then(Value::as_array).checked()?;
        assert_eq!(sends.len(), 1);
        assert_eq!(sends.first().checked()?.get("op").and_then(Value::as_str), Some(op));
        Ok(())
    };
    check_state(&mut reopened)?;
    for _ in 0..2 {
        assert_eq!(reopened.ok("paycore.send.prepare", params.clone())?, json!({"op":op,"replayed":true}));
        check_state(&mut reopened)?;
    }
    reopened.ok("paycore.send.ack", json!({"op":op}))?;
    assert!(reopened.ok("paycore.send.intent", json!({}))?.get("pending").is_none());
    check_state(&mut reopened)?;
    assert_eq!(reopened.end()?.0, 0);
    Ok(())
}

#[test]
fn process_exit_expires_pending_signature_but_preserves_final_transaction() -> TestResult {
    check_pending_and_final_after_process_exit(HOST_TEST)?;
    Ok(())
}

#[test]
#[ignore = "needs the previous offline test host to create an old-format fixture"]
fn upgrade_expires_old_prepared_context_and_replays_only_the_saved_result() -> TestResult {
    let program = std::env::var("FLY_PREVIOUS_TEST_HOST").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "path to the previous offline test host")))?;
    check_pending_and_final_after_process_exit(&program)?;
    Ok(())
}

fn check_pending_and_final_after_process_exit(first_program: &str) -> TestResult {
    let t = Temp::new("nonce-session")?;
    let mut a = Proc::start(first_program, &t.0, "a", None)?;
    let mut b = Proc::start(HOST_TEST, &t.0, "b", None)?;
    create(&mut a, "payer", &[5 * GRIN, 3 * GRIN])?;
    create(&mut b, "receiver", &[])?;
    a.ok("host.unlock", json!({"password":"payer"}))?;
    b.ok("host.unlock", json!({"password":"receiver"}))?;
    let mut exchange = |payer: &mut Proc| -> TestResult<Value> {
        let first = payer.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
        let second = b.ok("paycore.receive.draft", json!({"slate":first.get_or_null("slate")}))?;
        Ok(json!({"op":first.get_or_null("op"), "slate":second.get_or_null("slate")}))
    };
    let completed = exchange(&mut a)?;
    let original = a.ok("paycore.send.finalize", completed.clone())?;
    let pending = exchange(&mut a)?;
    let reserved = a.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("reserved").clone();
    a.child.kill().checked()?;
    a.child.wait().checked()?;
    drop(a);

    let mut reopened = Proc::start(HOST_TEST, &t.0, "a", None)?;
    reopened.ok("host.unlock", json!({"password":"payer"}))?;
    let status = reopened.ok("paycore.send.status", json!({"op":(*pending.get_or_null("op"))}))?;
    assert_eq!((*status.get_or_null("session_expired")), true);
    assert!(reopened.call("paycore.send.finalize", pending)?.is_err());
    assert_eq!((*reopened.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("reserved")), reserved);
    assert_eq!((*reopened.ok("paycore.send.finalize", completed)?.get_or_null("tx")), (*original.get_or_null("tx")));
    assert_eq!(reopened.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}
