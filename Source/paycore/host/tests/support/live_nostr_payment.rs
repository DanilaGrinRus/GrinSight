//! Opt-in: encrypted contact payment between two fresh keys through a real Nostr relay over Arti.
//! The transaction and chain never leave the local synthetic chain process.
use super::*;

pub(super) fn network_wait(what: &str, timeout: u64, mut check: impl FnMut() -> TestResult<bool>) -> TestResult {
    let started = Instant::now();
    while !check()? {
        if started.elapsed() >= Duration::from_secs(timeout) {
            return Err(TestFailure::new(format_args!("waiting for {what} after {timeout}s")));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("PASS {what} ({:.1}s)", started.elapsed().as_secs_f64());
    Ok(())
}

#[test]
#[ignore = "requires explicit permission for Arti and two encrypted events to an external relay"]
fn two_one_time_contacts_pay_through_an_arti_relay() -> TestResult {
    assert_eq!(std::env::var("GRINSIGHT_LIVE_TOR_PAYMENT").as_deref(), Ok("1"));
    let mailbox = std::env::var("GRINSIGHT_AUDIT_MAILBOX").checked()?;
    let t = Temp::new("tor-contact")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, Vec::new())?;
    let host = |name: &str| {
        let mut command = Command::new(HOST_TEST);
        command.arg("--profile").arg(t.0.join(name))
            .arg("--guard-dir").arg(t.0.join(format!("{name}-guard")))
            .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?)
            .arg("--transport").arg(&mailbox).arg("--relay").arg("wss://relay.floonet.dev");
        Proc::spawn(command)
    };
    let mut a = host("a")?;
    let mut b = host("b")?;
    let phrase = create(&mut a, "temporary password a", &[])?;
    create(&mut b, "temporary password b", &[])?;
    a.ok("host.unlock", json!({"password":"temporary password a"}))?;
    b.ok("host.unlock", json!({"password":"temporary password b"}))?;
    wait_for("isolated chains", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase, 8 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("local synthetic funding", || Ok(a.spendable()? == (8 * GRIN).to_string()))?;
    let key_a = a.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    let key_b = b.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    let addr_a = a.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let addr_b = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    a.ok("paycore.contacts.set", json!({"key":key_b,"name":"reader","address":addr_b}))?;
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"sender","address":addr_a}))?;
    b.ok("paycore.receive.set_auto", json!({"on":true}))?;
    network_wait("both native mailboxes ready", 210, || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    for wallet in [&mut a, &mut b] {
        let status = wallet.status()?;
        for property in ["/tor_off","/transport/direct_chat","/transport/socks_chat","/transport/payments_without_tor"] {
            assert_eq!(status.pointer(property), Some(&json!(false)), "{property}");
        }
    }
    println!("PASS Tor on, direct and SOCKS5 off, payment outside Tor disabled in both wallets");
    chain.set("selected", None)?;
    assert!(a.ok("paycore.chain.status", json!({}))?.get_or_null("selected_height").is_null());
    let started = a.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":key_b,
        "proof_to":addr_b,"auto_finalize":true}))?;
    let op = json!({"op":started.get_or_null("op")});
    let mut last = None;
    network_wait("sender received encrypted S2 from recipient", 180, || {
        let status = a.ok("paycore.send.status", op.clone())?;
        let fields = (status.get_or_null("state").clone(), status.get_or_null("delivery").clone(),
                      status.get_or_null("reply_held").clone());
        if last.as_ref() != Some(&fields) {
            println!("send.state={} delivery={} reply_held={}", fields.0, fields.1, fields.2);
            last = Some(fields);
        }
        Ok(status.get_or_null("reply_held") == true)
    })?;
    assert_eq!(a.ok("paycore.send.status", op.clone())?.get_or_null("delivery"), "relay_accepted");
    assert!(chain.posted()?.is_empty());
    assert_eq!(b.spendable()?, "0");
    chain.set("selected", Some(""))?;
    wait_for("S3 submitted to local chain", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("one confirmed outgoing", || Ok(a.ok("paycore.send.status", op.clone())?.get_or_null("state") == "confirmed"))?;
    wait_for("one local synthetic credit", || Ok(b.spendable()? == GRIN.to_string()))?;
    println!("PASS one locally mined transaction and one recipient credit; no public Grin node");
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}
