use super::*;

// This scenario runs only in a newly-created, disconnected Linux network
// namespace. Both wallet processes use their shipping GlauxMail dispatcher.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the isolated network provided by run_glaux_udp_netns.sh"]
fn automatic_glaux_contact_confirms_over_udp_when_tcp_is_blocked() -> TestResult {
    use std::net::{SocketAddr, UdpSocket};

    assert_ne!(std::fs::read_link("/proc/self/ns/net").checked()?, std::fs::read_link("/proc/1/ns/net").checked()?);
    let links = Command::new("ip").args(["-json", "link", "show"]).output().checked()?;
    let links: Value = serde_json::from_slice(&links.stdout).checked()?;
    let names: std::collections::BTreeSet<_> = links.as_array().checked()?.iter()
        .map(|link| link["ifname"].as_str()).collect();
    assert_eq!(names, [Some("lo"), Some("gsudp")].into_iter().collect());
    let stun = UdpSocket::bind("127.0.0.1:0").checked()?;
    let stun_at = stun.local_addr().checked()?;
    let outside = [198u8,51,100,1];
    // A local binding server reports the fixture-only mapped address, as an
    // external STUN server would. Payload, peer discovery and receipts stay native.
    std::thread::spawn(move || {
        let mut packet = [0u8; 256];
        while let Ok((n, from)) = stun.recv_from(&mut packet) {
            if n != 20 || packet[..2] != [0,1] || packet[4..8] != [0x21,0x12,0xa4,0x42] { continue; }
            let mut reply = vec![1,1,0,12];
            reply.extend_from_slice(&packet[4..20]);
            reply.extend_from_slice(&[0,1,0,8,0,1]);
            reply.extend_from_slice(&from.port().to_be_bytes());
            reply.extend_from_slice(&outside);
            let _ = stun.send_to(&reply, from);
        }
    });
    let t = Temp::new("automatic-glaux-udp")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let relay = std::env::var("GRINSIGHT_AUDIT_SIGNAL_RELAY").ok();
    let (mailbox, relay) = match relay {
        None => (STUB.to_owned(), t.relay()?),
        Some(url) => {
            let port = url.strip_prefix("ws://127.0.0.1:").checked()?.parse::<u16>().checked()?;
            assert_ne!(port, 0);
            (std::env::var("GRINSIGHT_AUDIT_MAILBOX").checked()?, url)
        }
    };
    std::fs::write(t.0.join("nostr-route.json"),
        br#"{"direct_chat":true,"relay":"","payments_without_tor":true}"#).checked()?;
    let start = |name: &str| -> TestResult<Proc> {
        let mut command = Command::new(HOST_TEST);
        command.arg("--profile").arg(t.0.join(name))
            .arg("--guard-dir").arg(t.0.join(format!("{name}-guard")))
            .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?).arg("--chain-no-tor")
            .arg("--transport").arg(&mailbox).arg("--relay").arg(&relay);
        Proc::spawn(command)
    };
    let mut a = start("a")?;
    let mut b = start("b")?;
    let phrase = create(&mut a, "synthetic payer", &[])?;
    create(&mut b, "synthetic payee", &[])?;
    a.ok("host.unlock", json!({"password":"synthetic payer"}))?;
    b.ok("host.unlock", json!({"password":"synthetic payee"}))?;
    wait_for("two chains", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts {outputs:vec![coin(&phrase, 8 * GRIN, 0)?], ..BlockFacts::default()})?;
    chain.empty(12)?;
    wait_for("checked funding", || Ok(a.spendable()? == (8 * GRIN).to_string()))?;
    let init = |host: &mut Proc| -> TestResult<(String,u16)> {
        host.ok("paycore.identity.create", json!({}))?;
        host.ok("host.glaux.stun", json!({"servers":stun_at.to_string()}))?;
        let configured = host.ok("host.glaux.configure", json!({"enabled":true,"listen":"","advertise":""}))?;
        assert_eq!(configured["auto"], true);
        let port = configured["listen"].as_str().checked()?.parse::<SocketAddr>().checked()?.port();
        wait_for("advertised endpoint and STUN mapping", || {
            let status = host.ok("host.glaux.status", json!({}))?;
            Ok(status["advertise"].as_str().is_some_and(|value| !value.is_empty()) &&
                status["outside_udp"].as_str().is_some_and(|value| value.starts_with("198.51.100.1:")))
        })?;
        let invite = host.ok("host.glaux.issue", json!({}))?["invite"].as_str().checked()?.to_string();
        assert!(invite.starts_with("glaux4:"));
        Ok((invite, port))
    };
    let (card_a, port_a) = init(&mut a)?;
    let (card_b, port_b) = init(&mut b)?;
    for port in [port_a,port_b] {
        for rule in [
            format!("add rule inet gsudp output tcp dport {port} counter reject with tcp reset"),
            format!("add rule inet gsudp output udp dport {port} counter accept"),
        ] {
            assert!(Command::new("nft").args(rule.split_whitespace()).status().checked()?.success());
        }
    }
    let add = |host: &mut Proc, invite: &str| -> TestResult<Value> {
        let preview = host.ok("host.glaux.preview", json!({"invite":invite}))?;
        let contact = host.ok("host.glaux.add", json!({"name":"Local fixture","invite":invite,"endpoint":preview["endpoint"]}))?;
        Ok(contact["key"].clone())
    };
    let bob = add(&mut a, &card_b)?;
    add(&mut b, &card_a)?;
    wait_for("both signalling mailboxes ready for UDP", || Ok(
        a.ok("host.glaux.status", json!({}))?["punch"]=="ready" && b.ok("host.glaux.status", json!({}))?["punch"]=="ready"
    ))?;
    b.ok("paycore.receive.set_auto", json!({"on":true}))?;
    chain.set("selected", None)?;
    let send = a.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":bob,"auto_finalize":true}))?;
    let op = json!({"op":send["op"]});
    wait_for("automatic UDP response is held", || Ok(a.ok("paycore.send.status", op.clone())?["reply_held"] == true))?;
    assert!(chain.posted()?.is_empty());
    assert_eq!(b.spendable()?, "0");
    chain.set("selected", Some(""))?;
    wait_for("automatic UDP payment reaches chain", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("both wallets confirm automatic UDP payment", || Ok(
        a.ok("paycore.send.status", op.clone())?["state"] == "confirmed" && b.spendable()? == GRIN.to_string()
    ))?;
    let output = Command::new("nft").args(["list","chain","inet","gsudp","output"]).output().checked()?;
    assert!(output.status.success());
    let counts = String::from_utf8(output.stdout).checked()?;
    for port in [port_a, port_b] {
        for protocol in ["tcp","udp"] {
            let needle = format!("{protocol} dport {port} counter packets ");
            let packets = counts.lines().find_map(|line| line.split_once(&needle))
                .and_then(|(_,tail)| tail.split_whitespace().next()).checked()?.parse::<u64>().checked()?;
            assert!(packets > 0);
            println!("GlauxMail {protocol} packets at listener {port}: {packets}");
        }
    }
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

// The sibling transport test owns the UDP sockets. The files in this private test
// directory connect the real wallet's RPC calls to those sockets. Only Slatepacks
// cross the two processes, and the transport test returns only data read from UDP.
#[test]
#[ignore = "requires the compiled host library tests for the real UDP transport"]
fn funded_glaux_transfer_confirms_after_both_slates_cross_udp() -> TestResult {
    let t = Temp::new("funded-glaux-udp")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let mut a = Proc::with_chain(HOST_TEST, &t.0, "a", None, &chain.peer()?)?;
    let mut b = Proc::with_chain(HOST_TEST, &t.0, "b", None, &chain.peer()?)?;
    let phrase = create(&mut a, "synthetic alice", &[])?;
    create(&mut b, "synthetic bob", &[])?;
    a.ok("host.unlock", json!({"password":"synthetic alice"}))?;
    b.ok("host.unlock", json!({"password":"synthetic bob"}))?;
    wait_for("wallets reach fixture anchor", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts {outputs: vec![coin(&phrase, 8 * GRIN, 0)?], ..BlockFacts::default()})?;
    chain.empty(12)?;
    wait_for("payer sees funds", || Ok(a.spendable()? == (8 * GRIN).to_string()))?;
    let to = b.ok("paycore.address", json!({}))?["address"].clone();
    let prepared = a.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"proof_to":to}))?;
    std::fs::write(t.0.join("s1"), prepared["slate"].as_str().checked()?).checked()?;
    let mut transport = Command::new(std::env::var_os("GRINSIGHT_AUDIT_HOST_LIBTEST").checked()?)
        .args(["--exact","glaux_transport::tests::exchange_funded_slatepacks_over_udp","--ignored","--nocapture"])
        .env("GRINSIGHT_AUDIT_GLAUX_FIXTURE", &t.0).spawn().checked()?;
    let read_stage = |file: &str| -> TestResult<String> {
        let path = t.0.join(file);
        wait_for("UDP delivery of encrypted Slatepack", || Ok(path.is_file()))?;
        std::fs::read_to_string(path).checked()
    };
    let s1 = read_stage("s1.arrived")?;
    let reply = b.ok("paycore.receive.draft", json!({"slate":s1}))?;
    std::fs::write(t.0.join("s2.tmp"), reply["slate"].as_str().checked()?).checked()?;
    std::fs::rename(t.0.join("s2.tmp"), t.0.join("s2")).checked()?;
    let s2 = read_stage("s2.arrived")?;
    assert!(transport.wait().checked()?.success());
    assert_eq!(b.spendable()?, "0", "UDP receipts do not credit the wallet");
    let op = json!({"op":prepared["op"]});
    let signed = a.ok("paycore.send.finalize", json!({"op":prepared["op"],"slate":s2}))?;
    assert_eq!(signed["payment_proof"]["amount"], GRIN.to_string());
    wait_for("signed transaction posted", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("recipient sees UDP payment in a block", || Ok(b.spendable()? == GRIN.to_string()))?;
    wait_for("sender confirms UDP payment in a block", || Ok(a.ok("paycore.send.status", op.clone())?["state"] == "confirmed"))?;
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}
