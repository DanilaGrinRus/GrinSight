//! A new wallet opens at once and takes no money until its words are written
//! down (ADR-079). Every way in is tried on a real wallet process.
use super::*;

const PASSWORD: &str = "isolated words first";

/// `7 apple 19 river 2 stone`: what the window sends after three touches.
fn said(words: &str, places: [usize; 3]) -> TestResult<String> {
    let words: Vec<&str> = words.split_whitespace().collect();
    let mut out = Vec::new();
    for place in places {
        out.push(format!("{place} {}", words.get(place.checked_sub(1).checked()?).checked()?));
    }
    Ok(out.join(" "))
}

#[test]
fn nothing_is_taken_until_the_words_are_written_down() -> TestResult {
    let t = Temp::new("words-first")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut payer = Proc::with_chain(HOST_TEST, &t.0, "payer", None, &peer)?;
    let funds = create(&mut payer, PASSWORD, &[])?;
    payer.ok("host.unlock", json!({"password":PASSWORD}))?;
    assert_eq!(payer.status()?["words_due"], false, "a wallet that is not asked is not closed");

    let mut new = Proc::with_chain(HOST_TEST, &t.0, "new", None, &peer)?;
    let made = new.ok("host.profile.create", json!({"password":PASSWORD,"network":"automated","require_backup_confirmation":true}))?;
    let words = made["mnemonic"].as_str().checked()?.to_owned();
    assert_eq!(new.ok("host.unlock", json!({"password":PASSWORD}))?["words_due"], true, "it opens at once");
    wait_for("two tips", || Ok(payer.tip()? == 100 && new.tip()? == 100))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&funds, 5 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funds", || Ok(payer.spendable()? != "0" && new.tip()? == 102))?;

    let own = payer.ok("paycore.address", json!({}))?["slatepack"].clone();
    let sent = payer.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
    let ways = [
        ("paycore.address", json!({})),
        ("paycore.invoice.issue", json!({"amount":GRIN.to_string()})),
        ("paycore.request.issue", json!({"payer":own,"amount":GRIN.to_string()})),
        ("paycore.receive.draft", json!({"slate":sent["slate"]})),
        ("host.miner.payouts", json!({"on":true,"min_amount":GRIN.to_string(),"password":PASSWORD})),
        // addresses of other networks and invitations are of the same words
        ("other_coins.addresses", json!({})),
        ("host.glaux.issue", json!({"days":7})),
        ("host.till.auto", json!({"on":true,"password":PASSWORD})),
    ];
    let closed = |new: &mut Proc, when: &str| -> TestResult {
        assert_eq!((&new.status()?["words_due"], &new.ok("paycore.info", json!({}))?["words_due"]), (&json!(true), &json!(true)), "{when}");
        for (method, params) in &ways {
            assert_eq!(new.kind(method, params.clone())?, "words_first", "{when}: {method}");
        }
        Ok(())
    };
    closed(&mut new, "new")?;
    // what does not take money works
    new.ok("paycore.identity.create", json!({}))?;
    new.ok("host.miner.payouts", json!({"on":false}))?;

    // locked and opened again, closed and started again
    new.ok("host.window.suspend", json!({}))?;
    assert_eq!(new.ok("host.unlock", json!({"password":PASSWORD}))?["words_due"], true);
    closed(&mut new, "after the window was locked")?;
    new.child.kill().checked()?;
    new.child.wait().checked()?;
    drop(new);
    let mut new = Proc::with_chain(HOST_TEST, &t.0, "new", None, &peer)?;
    new.ok("host.unlock", json!({"password":PASSWORD}))?;
    wait_for("the tip again", || Ok(new.tip()? == 102))?;
    closed(&mut new, "after a restart")?;

    // the words are shown for the password only, and only the right ones open
    assert!(new.call("host.profile.resume_backup", json!({"password":"another password"}))?.is_err());
    assert_eq!(new.ok("host.profile.resume_backup", json!({"password":PASSWORD}))?["mnemonic"], words);
    let done = |said: String| json!({"password":PASSWORD,"words":said});
    let wrong = said(&words, [1, 2, 3])?.replacen("1 ", "4 ", 1);
    assert_eq!(new.kind("host.profile.complete_backup", done(wrong))?, "wrong_words");
    assert!(new.call("host.profile.complete_backup", json!({"password":PASSWORD}))?.is_err());
    assert!(new.call("host.profile.complete_backup", json!({"password":"another password","words":said(&words, [7, 19, 2])?}))?.is_err());
    closed(&mut new, "after wrong answers")?;

    new.ok("host.profile.complete_backup", done(said(&words, [7, 19, 2])?))?;
    assert_eq!(new.status()?["words_due"], false);
    assert!(!new.ok("other_coins.addresses", json!({}))?["tron"].is_null());
    // without a restart: the very payment that was refused
    new.ok("paycore.address", json!({}))?;
    assert!(!new.ok("paycore.receive.draft", json!({"slate":sent["slate"]}))?["slate"].is_null());
    new.ok("paycore.invoice.issue", json!({"amount":GRIN.to_string()}))?;
    assert_eq!(new.end()?.0, 0);
    let mut new = Proc::with_chain(HOST_TEST, &t.0, "new", None, &peer)?;
    assert_eq!(new.ok("host.unlock", json!({"password":PASSWORD}))?["words_due"], false);
    new.ok("paycore.address", json!({}))?;
    Ok(())
}
