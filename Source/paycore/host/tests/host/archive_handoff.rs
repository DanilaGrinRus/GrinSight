//! One public pre-HF1 fixture, a real host and journal, and a local chain stub.
//! No initial wallet funding and no recreated proof from the current builder.
use super::*;
use grin_core::core::transaction::{CommitWrapper, Weighting};
use zeroize::Zeroizing;

const PASSWORD: &str = "local archive fixture";
const VALUE: u64 = 7 * GRIN;

fn restore(host: &mut Proc) -> TestResult {
    // Use the same deterministic synthetic entropy as the v1 wallet fixture.
    // Keep the words out of source, process arguments and failure diagnostics.
    let entropy = Zeroizing::new([1u8; 32]);
    let words = Zeroizing::new(grin_keychain::mnemonic::from_entropy(&entropy[..]).checked()?);
    host.call(
        "host.profile.restore",
        json!({"password": PASSWORD, "network": "automated", "mnemonic": words.as_str()}),
    )?
    .map_err(|_| TestFailure::new("host rejected the synthetic v1 profile"))?;
    Ok(())
}

fn unlock_at_tip(host: &mut Proc) -> TestResult {
    host.ok("host.unlock", json!({"password": PASSWORD}))?;
    wait_for("the selected chain after unlock", || {
        let status = host.ok("paycore.wallet.chain_status", json!({}))?;
        Ok(status.get_or_null("state") == "at_tip")
    })
}

#[test]
fn restored_v1_output_signs_after_host_restart() -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new("restore-v1")?;
    let mut chain = Chain::new(&t.0)?;
    let peer = chain.peer()?;
    let data: &[u8; 708] = include_bytes!("../../../wallet/tests/v1/legacy.bin");
    let (commitment, proof) = data.split_at(33);
    let commit: [u8; 33] = commitment.try_into().checked()?;
    let id = hex::encode(commit);
    let old = OutputFact {
        commit,
        proof: proof.to_vec(),
        pos: 0,
        coinbase: false,
    };
    chain.old(0, 1, vec![old])?;
    chain.empty(11)?;

    let start = || Proc::with_chain(HOST_TEST, &t.0, "restored", None, &peer);
    let mut host = start()?;
    restore(&mut host)?;
    unlock_at_tip(&mut host)?;
    let searched = json!({"state":"done", "next":null, "pieces":1, "found":1, "gone":0});
    wait_for("the restored profile to find its pre-fork output", || {
        Ok(host.ok("paycore.search.status", json!({}))? == searched)
    })?;
    assert_eq!(host.spendable()?, VALUE.to_string());
    assert_eq!(host.end()?.0, 0);

    // Disable the archive before opening the journal again. No rescan can
    // supply the old commitment, derivation path or switch for signing.
    chain.set("old-pieces", None)?;
    let mut host = start()?;
    unlock_at_tip(&mut host)?;
    assert_eq!(host.ok("paycore.search.status", json!({}))?, searched);
    let available = host.ok("paycore.balance", json!({}))?;
    assert_eq!(available.get_or_null("current"), true);
    let current = host.ok("paycore.wallet.chain_status", json!({}))?;
    assert!(current.get_or_null("verified_cursor").is_array());
    assert_eq!(current.get_or_null("tip_height"), available.get_or_null("as_of_height"));
    chain.set("provisional", Some(""))?;
    assert_eq!(host.kind("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?, "refused");
    assert_eq!(host.ok("paycore.balance", json!({}))?.get_or_null("reserved"), "0");
    assert!(chain.posted()?.is_empty());
    chain.set("provisional", None)?;
    chain.set("selected", None)?;
    let stale = host.ok("paycore.wallet.chain_status", json!({}))?;
    assert!(stale.get_or_null("verified_cursor").is_null());
    assert_eq!(stale.get_or_null("balance").get_or_null("current"), false);
    assert_eq!(host.spendable()?, VALUE.to_string());
    chain.set("selected", Some(""))?;
    assert_eq!(available.get_or_null("incomplete"), false);
    assert_eq!(
        available.get_or_null("spendable"),
        VALUE.to_string().as_str()
    );
    let list = host.ok("paycore.outputs.list", json!({}))?;
    let outputs = list.get_or_null("outputs").as_array().checked()?;
    assert_eq!(outputs.len(), 1);
    let old = outputs.first().checked()?;
    assert_eq!(old.get_or_null("commit"), id.as_str());
    assert_eq!(old.get_or_null("by_search"), true);
    assert_eq!(old.get_or_null("key_index"), 317);
    assert_eq!(old.get_or_null("state"), "spendable");

    let quote = host.ok(
        "paycore.outputs.collect",
        json!({"inputs":[id], "plan":true}),
    )?;
    let fee = grin_core::libtx::tx_fee(1, 1, 1);
    let net = VALUE.checked_sub(fee).checked()?.to_string();
    assert_eq!(quote.get_or_null("commitments"), &json!([id]));
    assert_eq!(quote.get_or_null("fee"), fee.to_string().as_str());
    assert_eq!(quote.get_or_null("amount"), net.as_str());
    assert!(chain.posted()?.is_empty());
    let signed = host.ok(
        "paycore.outputs.collect",
        json!({"inputs":[id], "quote":quote}),
    )?;
    assert_eq!(signed.get_or_null("inputs"), 1);
    assert_eq!(signed.get_or_null("fee"), quote.get_or_null("fee"));
    assert_eq!(signed.get_or_null("amount"), quote.get_or_null("amount"));
    let op = json!({"op":signed.get("op").checked()?});
    wait_for("the signed transaction to reach the local chain", || {
        let status = host.ok("paycore.send.status", op.clone())?;
        Ok(status.get_or_null("broadcasts").get_or_null("accepted") == 1)
    })?;
    let reserved = host.ok("paycore.balance", json!({}))?;
    assert_eq!(reserved.get_or_null("reserved"), VALUE.to_string().as_str());
    assert_eq!(reserved.get_or_null("spendable"), "0");

    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    let bytes = posted.first().checked()?;
    assert!(signed.get_or_null("tx") == hex::encode(bytes).as_str());
    let tx: Transaction = ser::deserialize_default(&mut bytes.as_slice()).checked()?;
    tx.validate(Weighting::AsTransaction).checked()?;
    let inputs: Vec<CommitWrapper> = tx.inputs().into();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs.first().checked()?.commitment().0, commit);
    assert_eq!(tx.outputs().len(), 1);
    assert_eq!(tx.kernels().len(), 1);
    assert_eq!(tx.fee(), fee);

    chain.mine(12, block_of(bytes)?)?;
    wait_for("the signed self-payment to be confirmed", || {
        Ok(host
            .ok("paycore.send.status", op.clone())?
            .get_or_null("state")
            == "confirmed")
    })?;
    assert_eq!(host.spendable()?, net);
    assert_eq!(
        host.ok("paycore.balance", json!({}))?
            .get_or_null("reserved"),
        "0"
    );
    assert_eq!(host.end()?.0, 0);
    Ok(())
}
