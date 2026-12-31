use super::*;

const FUNDING: u64 = 5 * GRIN;
const FREE: u64 = 7 * GRIN;
const PASSWORD: &str = "isolated invoice recovery wallet";

fn reopen(mut host: Proc, t: &Temp, name: &str, peer: &str, height: u64) -> TestResult<Proc> {
    host.child.kill().checked()?;
    host.child.wait().checked()?;
    let mut host = Proc::with_chain(HOST_TEST, &t.0, name, None, peer)?;
    host.ok("host.unlock", json!({"password": PASSWORD}))?;
    wait_for("reopened wallet on the selected tip", || {
        let status = host.ok("paycore.wallet.chain_status", json!({}))?;
        Ok(status["state"] == "at_tip" && status["tip_height"] == height)
    })?;
    Ok(host)
}

fn funds(p: &mut Proc, available: u64, reserved: u64) -> TestResult {
    let balance = p.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone();
    assert_eq!(balance["spendable"], available.to_string());
    assert_eq!(balance["reserved"], reserved.to_string());
    Ok(())
}

fn history(p: &mut Proc, id: &Value, back: &Value, original: &str, replacement: &str) -> TestResult {
    let history = p.ok("paycore.history", json!({}))?;
    let rows = history["sends"].as_array().checked()?;
    assert_eq!(rows.len(), 2, "one invoice payment and one return");
    let a = rows.iter().find(|r| r["op"] == *id).checked()?;
    let b = rows.iter().find(|r| r["op"] == *back).checked()?;
    // A refund competes for the original inputs. Count them once after restart and reorg.
    let original_reserve = a["reserved"].as_str().checked()?.parse::<u64>().checked()?;
    let refund_reserve = b["reserved"].as_str().checked()?.parse::<u64>().checked()?;
    assert_eq!(original_reserve.checked_add(refund_reserve).checked()?.to_string(),
        p.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone()["reserved"]);
    for (row, expected) in [(a, original), (b, replacement)] {
        assert_eq!(row["state"], expected);
        let status = p.ok("paycore.send.status", json!({"op": row["op"]}))?;
        assert_eq!(status["state"], expected);
        assert_eq!(status["reserve"], expected == "finalized");
        assert_eq!(status["conflict"], expected == "dead");
    }
    if replacement == "confirmed" {
        assert!(a["replaced_by"].is_null(), "a confirmed return is no longer in flight");
    } else {
        assert_eq!(a["replaced_by"], *back);
    }
    assert_eq!(b["replaces"], *id);
    Ok(())
}

fn incoming(issuer: &mut Proc, sid: &Value) -> TestResult<Value> {
    let history = issuer.ok("paycore.history", json!({}))?;
    let rows = history["incoming"].as_array().checked()?;
    assert_eq!(rows.len(), 1, "retrying the same answer must leave a single invoice");
    let row = rows.first().checked()?;
    assert_eq!(row["slate_id"], *sid);
    Ok(row.clone())
}

fn tx_bytes(result: &Value) -> TestResult<Vec<u8>> {
    let bytes = hex::decode(result["tx"].as_str().checked()?).checked()?;
    let tx: Transaction = ser::deserialize_default(&mut bytes.as_slice()).checked()?;
    tx.validate(grin_core::core::transaction::Weighting::AsTransaction).checked()?;
    Ok(bytes)
}

fn saved_pair(payer: &mut Proc, paid: &Value, refund: &Value, tx: &[u8]) -> TestResult {
    let invoice = payer.ok("paycore.send.result", json!({"op": paid["op"]}))?;
    assert_eq!(invoice["tx"], "", "the payer stores I2, not the issuer's transaction");
    assert!(invoice["slate"] == paid["slate"], "stored I2 changed");
    let result = payer.ok("paycore.send.result", json!({"op": refund}))?;
    assert_eq!(tx_bytes(&result)?, tx);
    Ok(())
}

// One branch loses the issuer's signature context. In the other, the issuer
// has already signed I3 before dying and can still broadcast it. Give the
// competing transactions different winning branches of the same test chain.
fn recover(saved_i3: bool, previous_host: Option<&str>) -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new(if saved_i3 { "invoice-race" } else { "invoice-expired" })?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    // Create the fixture with the 0.5.5 host and its own chain IPC helper.
    // Reopening always uses the current host and IPC.
    let mut payer = if let Some(previous) = previous_host {
        assert_ne!(Path::new(previous).canonicalize().checked()?, Path::new(HOST_TEST).canonicalize().checked()?);
        let helper = Path::new(previous).with_file_name(Path::new(CHAIN).file_name().checked()?);
        if !helper.is_file() {
            return Err(TestFailure::new("build host-chain-stub beside the previous test host"));
        }
        Proc::with_chain_helper(previous, &helper, &t.0, "payer", None, &peer)?
    } else {
        Proc::with_chain(HOST_TEST, &t.0, "payer", None, &peer)?
    };
    let mut issuer = Proc::with_chain(HOST_TEST, &t.0, "issuer", None, &peer)?;
    let words = create(&mut payer, PASSWORD, &[])?;
    create(&mut issuer, PASSWORD, &[])?;
    payer.ok("host.unlock", json!({"password": PASSWORD}))?;
    issuer.ok("host.unlock", json!({"password": PASSWORD}))?;
    wait_for("anchors", || Ok(payer.tip()? == 100 && issuer.tip()? == 100))?;
    let input = coin(&words, FUNDING, 0)?;
    let commitment = input.commit;
    let independent = coin(&words, FREE, 1)?;
    let free_id = hex::encode(independent.commit);
    chain.mine(11, BlockFacts { outputs: vec![input, independent], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funding", || Ok(payer.spendable()? == (FUNDING + FREE).to_string() && issuer.tip()? == 102))?;

    // Constrain input selection, then release the unrelated output immediately after paying.
    payer.ok("paycore.outputs.keep", json!({"commit": free_id, "on": true}))?;
    let invoice = issuer.ok("paycore.invoice.issue", json!({"amount": GRIN.to_string()}))?;
    let review = payer.ok("paycore.invoice.review", json!({"slate": invoice["slate"]}))?;
    let invoice_fee: u64 = review["fee"].as_str().checked()?.parse().checked()?;
    let pay = json!({"slate": invoice["slate"], "max_amount": GRIN.to_string(), "max_fee": review["fee"]});
    let paid = payer.ok("paycore.invoice.pay", pay.clone())?;
    payer.ok("paycore.outputs.keep", json!({"commit": free_id, "on": false}))?;
    let op = &paid["op"];
    let sid = &invoice["slate_id"];
    let finish = json!({"slate_id": sid, "slate": paid["slate"]});
    let original = if saved_i3 {
        Some(tx_bytes(&issuer.ok("paycore.invoice.finalize", finish.clone())?)?)
    } else { None };
    issuer = reopen(issuer, &t, "issuer", &peer, 102)?;
    assert_eq!(incoming(&mut issuer, sid)?["session_expired"], !saved_i3);
    for _ in 0..2 {
        let again = payer.ok("paycore.invoice.pay", pay.clone())?;
        assert_eq!(&again["op"], op);
        let repeated = json!({"slate_id": sid, "slate": again["slate"]});
        if let Some(expected) = &original {
            assert_eq!(tx_bytes(&issuer.ok("paycore.invoice.finalize", repeated)?)?, *expected);
        } else {
            assert_eq!(issuer.kind("paycore.invoice.finalize", repeated)?, "refused");
        }
    }
    assert_eq!(payer.kind("paycore.send.cancel", json!({"op": op}))?, "refused");
    funds(&mut payer, FREE, FUNDING)?;
    funds(&mut issuer, 0, 0)?;
    if previous_host.is_none() {
        no_recall(&mut payer, op)?;
        payer = reopen(payer, &t, "payer", &peer, 102)?;
        no_recall(&mut payer, op)?;
        assert_eq!(payer.ok("paycore.invoice.pay", pay)?["op"], *op);
        let rows = payer.ok("paycore.history", json!({}))?;
        assert_eq!(rows["sends"].as_array().checked()?.len(), 1);
        assert_eq!(rows["sends"][0]["state"], "finalized");
        assert_eq!(rows["sends"][0]["reserved"], FUNDING.to_string());
        funds(&mut payer, FREE, FUNDING)?;
        if let Some(tx) = original {
            let height = chain.mine(13, block_of(&tx)?)?;
            wait_for("original invoice payment confirmed", || Ok(payer.tip()? == height && issuer.tip()? == height))?;
            funds(&mut payer, FREE + FUNDING - GRIN - invoice_fee, 0)?;
            funds(&mut issuer, GRIN, 0)?;
        }
        assert_eq!(payer.end()?.0, 0);
        assert_eq!(issuer.end()?.0, 0);
        return Ok(());
    }
    // The invoice-specific return was already supported in 0.5.5.
    // Neither version accepts a general recall of a signed payment.
    let plan = json!({"op": op, "plan": true});
    missing_recall_rpc(&mut payer, plan.clone())?;
    let quote = payer.ok("paycore.invoice.return", plan.clone())?;
    let fee: u64 = quote["fee"].as_str().checked()?.parse().checked()?;
    assert_eq!(&quote["replaces"], op);
    assert_eq!(quote["commitments"], json!([hex::encode(commitment)]));
    assert_eq!(quote["amount"], (FUNDING - fee).to_string());
    assert_eq!(quote["inputs"], 1);
    let mut stale = quote.clone();
    stale["fee"] = json!("0");
    assert_eq!(payer.kind("paycore.invoice.return", json!({"op": op, "quote": stale}))?, "refused");
    let execute = json!({"op": op, "quote": quote});
    missing_recall_rpc(&mut payer, execute.clone())?;
    let back = payer.ok("paycore.invoice.return", execute.clone())?;
    let refund = &back["op"];
    assert_ne!(refund, op);
    assert_eq!(back["fee"], quote["fee"]);
    assert_eq!(back["amount"], quote["amount"]);
    let refund_tx = tx_bytes(&back)?;
    let refund_facts = block_of(&refund_tx)?;
    assert_eq!(refund_facts.inputs, vec![commitment], "return must require the exact original input");
    assert_eq!(refund_facts.outputs.len(), 1);
    let returned_output = refund_facts.outputs.first().checked()?.commit;
    assert_eq!(refund_facts.kernels.len(), 1);
    let first_winner = match &original {
        Some(bytes) => {
            let original_facts = block_of(bytes)?;
            assert_eq!(original_facts.inputs, refund_facts.inputs);
            assert_ne!(original_facts.kernels, refund_facts.kernels);
            let both: [Transaction; 2] = [
                ser::deserialize_default(&mut bytes.as_slice()).checked()?,
                ser::deserialize_default(&mut refund_tx.as_slice()).checked()?,
            ];
            assert!(matches!(grin_core::core::transaction::aggregate(&both),
                Err(grin_core::core::transaction::Error::CutThrough)));
            println!("PASS Grin rejects aggregating these two independently valid transactions with their shared input");
            original_facts
        }
        None => block_of(&refund_tx)?,
    };
    // Losing the return RPC reply cannot create an additional return.
    payer = reopen(payer, &t, "payer", &peer, 102)?;
    missing_recall_rpc(&mut payer, plan.clone())?;
    missing_recall_rpc(&mut payer, execute.clone())?;
    assert_eq!(payer.kind("paycore.invoice.return", plan.clone())?, "refused");
    assert_eq!(payer.kind("paycore.invoice.return", execute)?, "refused");
    saved_pair(&mut payer, &paid, refund, &refund_tx)?;
    history(&mut payer, op, refund, "finalized", "finalized")?;
    funds(&mut payer, FREE, FUNDING)?;
    let first = chain.mine(13, first_winner)?;
    wait_for("first winning block", || Ok(payer.tip()? == first && issuer.tip()? == first))?;
    if saved_i3 {
        // A confirmed competitor with identical inputs settles the conflict
        // immediately. An unrelated spend would remain contested.
        history(&mut payer, op, refund, "confirmed", "dead")?;
        funds(&mut payer, FUNDING + FREE - GRIN - invoice_fee, 0)?;
        funds(&mut issuer, GRIN, 0)?;
        assert_eq!(incoming(&mut issuer, sid)?["amount"], GRIN.to_string());
        println!("PASS original I3 at {first}: payer={} issuer={GRIN} reserved=0", FUNDING + FREE - GRIN - invoice_fee);

        chain.set("dark", Some(""))?;
        for host in [&mut payer, &mut issuer] {
            wait_for("pause both readers before replacing the branch", || Ok(host.ok("paycore.chain.sync", json!({}))?["unknown"] == true))?;
        }
        chain.cut(first)?;
        chain.empty(23)?;
        chain.empty(24)?;
        chain.set("dark", None)?;
        wait_for("both wallets on replacement branch", || Ok(payer.tip()? == 104 && issuer.tip()? == 104))?;
        history(&mut payer, op, refund, "finalized", "finalized")?;
        payer = reopen(payer, &t, "payer", &peer, 104)?;
        saved_pair(&mut payer, &paid, refund, &refund_tx)?;
        history(&mut payer, op, refund, "finalized", "finalized")?;
        funds(&mut payer, FREE, FUNDING)?;
        funds(&mut issuer, 0, 0)?;
        println!("PASS original block rolled back at 104: payer={FREE} reserved={FUNDING}, issuer=0");
        chain.mine(25, refund_facts)?;
    }
    let height = chain.tip();
    wait_for("return wins", || Ok(payer.tip()? == height && issuer.tip()? == height))?;
    payer = reopen(payer, &t, "payer", &peer, height)?;
    issuer = reopen(issuer, &t, "issuer", &peer, height)?;
    // Deliver the original payer response once again after the winning return.
    if let Some(bytes) = original {
        assert_eq!(tx_bytes(&issuer.ok("paycore.invoice.finalize", finish)?)?, bytes);
    } else {
        assert_eq!(issuer.kind("paycore.invoice.finalize", finish)?, "refused");
    }
    assert_eq!(payer.kind("paycore.invoice.return", plan)?, "refused");
    saved_pair(&mut payer, &paid, refund, &refund_tx)?;
    history(&mut payer, op, refund, "dead", "confirmed")?;
    funds(&mut payer, FREE + FUNDING - fee, 0)?;
    funds(&mut issuer, 0, 0)?;
    incoming(&mut issuer, sid)?;
    println!("PASS return at {height} after restart and repeated I2: payer={} issuer=0 reserved=0 return_fee={fee} invoice_fee={invoice_fee}", FREE + FUNDING - fee);
    payer.ok("paycore.outputs.keep", json!({"commit": free_id, "on": true}))?;
    let spend = payer.ok("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?;
    let reply = issuer.ok("paycore.receive.draft", json!({"slate": spend["slate"]}))?;
    let done = payer.ok("paycore.send.finalize", json!({"op": spend["op"], "slate": reply["slate"]}))?;
    assert_eq!(block_of(&tx_bytes(&done)?)?.inputs, vec![returned_output]);
    println!("PASS payer spent the confirmed return output in a new independently valid payment");
    assert_eq!(payer.end()?.0, 0);
    assert_eq!(issuer.end()?.0, 0);
    Ok(())
}

fn missing_recall_rpc(host: &mut Proc, params: Value) -> TestResult {
    let response = host.call("paycore.send.take_back", params)?;
    let err = response.err().checked()?;
    assert_eq!(err["code"], -32601);
    assert_eq!(err["data"]["kind"], "method_not_found");
    Ok(())
}

fn no_recall(host: &mut Proc, op: &Value) -> TestResult {
    missing_recall_rpc(host, json!({"op":op, "plan":true}))?;
    missing_recall_rpc(host, json!({"op":op, "quote":{}}))?;
    assert_eq!(host.kind("paycore.send.cancel", json!({"op":op}))?, "refused");
    assert_eq!(host.kind("paycore.send.cancel", json!({"op":op, "release_locked":true}))?, "refused");
    Ok(())
}

#[test]
fn expired_issuer_cannot_release_or_duplicate_signed_i2() -> TestResult { recover(false, None) }

#[test]
fn saved_i3_confirms_once_after_restarts_without_recall() -> TestResult { recover(true, None) }

#[test]
fn lost_invoice_final_rpc_reply_replays_and_settles_once() -> TestResult {
    use sha2::{Digest, Sha256};

    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new("lost-invoice-final-reply")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut payer = Proc::with_chain(HOST_TEST, &t.0, "payer", None, &peer)?;
    let mut issuer = Proc::with_chain(HOST_TEST, &t.0, "issuer", None, &peer)?;
    let words = create(&mut payer, PASSWORD, &[])?;
    create(&mut issuer, PASSWORD, &[])?;
    let unlock = json!({"password":PASSWORD});
    payer.ok("host.unlock", unlock.clone())?;
    issuer.ok("host.unlock", unlock)?;
    wait_for("both anchors", || Ok(payer.tip()? == 100 && issuer.tip()? == 100))?;
    let output = coin(&words, FUNDING, 0)?;
    chain.mine(11, BlockFacts { outputs: vec![output], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("verified funding", || Ok(payer.spendable()? == FUNDING.to_string() && issuer.tip()? == 102))?;
    let i1 = issuer.ok("paycore.invoice.issue", json!({"amount":GRIN.to_string()}))?;
    let review = payer.ok("paycore.invoice.review", json!({"slate":i1["slate"]}))?;
    let fee = review["fee"].as_str().checked()?.parse::<u64>().checked()?;
    let pay = json!({"slate":i1["slate"],"max_amount":GRIN.to_string(),"max_fee":review["fee"]});
    let paid = payer.ok("paycore.invoice.pay", pay.clone())?;
    let i2 = json!({"slate_id":i1["slate_id"],"slate":paid["slate"]});
    let read_saved = |payer: &mut Proc| -> TestResult {
        let reopened = payer.ok("paycore.invoice.review", json!({"slate":i1["slate"]}))?;
        assert_eq!(reopened["paid_op"], paid["op"]);
        let result = payer.ok("paycore.send.result", json!({"op":reopened["paid_op"]}))?;
        assert!(result["slate"] == paid["slate"]);
        Ok(())
    };
    read_saved(&mut payer)?;
    funds(&mut payer, 0, FUNDING)?;

    // The successful stdout frame follows the durable InvoiceFinal. The
    // test observer retains only a digest. Neither the payer nor the block
    // builder gets the first response, and the issuer never closes cleanly.
    let id = issuer.next_id.checked_add(1).checked()?;
    issuer.send(&json!({"jsonrpc":"2.0","id":id,"method":"paycore.invoice.finalize","params":i2}).to_string())?;
    let expected_digest = {
        let lost = issuer.answers.recv_timeout(Duration::from_secs(30)).checked()??;
        assert_eq!(lost["id"], id);
        let tx = hex::decode(lost["result"]["tx"].as_str().checked()?).checked()?;
        Sha256::digest(&tx)
    };
    issuer = reopen(issuer, &t, "issuer", &peer, 102)?;
    let recovered = tx_bytes(&issuer.ok("paycore.invoice.finalize", i2.clone())?)?;
    assert_eq!(Sha256::digest(&recovered), expected_digest);
    assert_eq!(tx_bytes(&issuer.ok("paycore.invoice.finalize", i2)?)?, recovered);
    assert_eq!(payer.ok("paycore.invoice.pay", pay)?["op"], paid["op"]);
    funds(&mut payer, 0, FUNDING)?;
    funds(&mut issuer, 0, 0)?;
    let h = chain.mine(13, block_of(&recovered)?)?;
    wait_for("recovered transaction settled in both wallets", || Ok(payer.tip()? == h && issuer.tip()? == h))?;
    payer = reopen(payer, &t, "payer", &peer, h)?;
    issuer = reopen(issuer, &t, "issuer", &peer, h)?;
    read_saved(&mut payer)?;
    assert_eq!(incoming(&mut issuer, &i1["slate_id"])?["kernel_height"], h);
    let history = payer.ok("paycore.history", json!({}))?;
    let sends = history["sends"].as_array().checked()?;
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0]["op"], paid["op"]);
    assert_eq!(sends[0]["state"], "confirmed");
    funds(&mut payer, FUNDING - GRIN - fee, 0)?;
    funds(&mut issuer, GRIN, 0)?;
    println!("block={h} recovered_tx_sha256={} payer={} issuer={GRIN} reserved=0 sends=1 invoices=1",
        hex::encode(expected_digest), FUNDING - GRIN - fee);
    assert_eq!(issuer.end()?.0, 0);
    assert_eq!(payer.end()?.0, 0);
    Ok(())
}

#[test]
#[ignore = "requires the 0.5.5 test host and matching host-chain-stub"]
fn upgrade_tracks_already_signed_return_across_reorg() -> TestResult {
    let previous = std::env::var("FLY_PREVIOUS_TEST_HOST").checked()?;
    recover(true, Some(&previous))
}

#[test]
#[ignore = "requires the 0.5.5 test host and matching host-chain-stub"]
fn upgrade_confirms_existing_return_after_issuer_lost_its_session() -> TestResult {
    let previous = std::env::var("FLY_PREVIOUS_TEST_HOST").checked()?;
    recover(false, Some(&previous))
}

#[test]
fn ordinary_send_cancels_before_signing_only() -> TestResult {
    let t = Temp::new("ordinary-cancel")?;
    let mut payer = Proc::start(HOST_TEST, &t.0, "payer", None)?;
    let mut receiver = Proc::start(HOST_TEST, &t.0, "receiver", None)?;
    create(&mut payer, PASSWORD, &[FUNDING])?;
    create(&mut receiver, PASSWORD, &[])?;
    for host in [&mut payer, &mut receiver] {
        host.ok("host.unlock", json!({"password":PASSWORD}))?;
    }
    let request = json!({"amount":GRIN.to_string()});
    let draft = payer.ok("paycore.send.prepare", request.clone())?;
    let s2 = receiver.ok("paycore.receive.draft", json!({"slate":draft["slate"]}))?;
    payer.ok("paycore.send.cancel", json!({"op":draft["op"]}))?;
    funds(&mut payer, FUNDING, 0)?;
    assert!(payer.call("paycore.send.cancel", json!({"op":draft["op"]}))?.is_err());
    assert!(payer.call("paycore.send.finalize", json!({"op":draft["op"],"slate":s2["slate"]}))?.is_err());
    let second = payer.ok("paycore.send.prepare", request)?;
    let reply = receiver.ok("paycore.receive.draft", json!({"slate":second["slate"]}))?;
    let finish = json!({"op":second["op"],"slate":reply["slate"]});
    let signed = payer.ok("paycore.send.finalize", finish.clone())?;
    no_recall(&mut payer, &second["op"])?;
    assert_eq!(payer.end()?.0, 0);
    let mut payer = Proc::start(HOST_TEST, &t.0, "payer", None)?;
    payer.ok("host.unlock", json!({"password":PASSWORD}))?;
    assert_eq!(payer.ok("paycore.send.finalize", finish)?["tx"], signed["tx"]);
    no_recall(&mut payer, &second["op"])?;
    funds(&mut payer, 0, FUNDING)?;
    let history = payer.ok("paycore.history", json!({}))?;
    let rows = history["sends"].as_array().checked()?;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|r| r["op"] == draft["op"] && r["state"] == "cancelled"));
    assert!(rows.iter().any(|r| r["op"] == second["op"] && r["state"] == "finalized"));
    assert_eq!(payer.end()?.0, 0);
    assert_eq!(receiver.end()?.0, 0);
    Ok(())
}
