//! Two wallet processes with a synthetic chain. Only the SAM router is a
//! stand-in. It joins pairs of sockets without decoding any GlauxMail data.
use super::*;
use std::net::TcpListener;
use std::thread;
#[path = "sam_fixture.rs"]
mod sam_fixture;
use sam_fixture::{router, Router, NAMES};

fn ready(host: &mut Proc, state: &Arc<Mutex<Router>>) -> TestResult<String> {
    let mut address = String::new();
    wait_for("local SAM listener", || {
        let s = host.ok("host.glaux.status", json!({}))?;
        assert_eq!(s["route"], "i2p");
        assert_eq!(s["listen"], "");
        assert_eq!(s["advertise"], "");
        assert_eq!(s["outside_udp"], "");
        if s["i2p_state"] != "ready" {
            return Ok(false);
        }
        address = s["i2p"].as_str().checked()?.to_owned();
        let n = NAMES.iter().position(|name| *name == address).checked()?;
        Ok(state.lock().checked()?.pending.contains_key(&n))
    })?;
    assert_eq!(host.ok("host.glaux.discovery_active", json!({}))?, false);
    Ok(address)
}

fn add(host: &mut Proc, name: &str, card: &str, address: &str) -> TestResult<Value> {
    let body: Value = serde_json::from_str(card.strip_prefix("glaux5:").checked()?).checked()?;
    assert!(body["invite"]["contact"]["endpoint"].is_null());
    assert!(!card.contains("127.0.0.1"));
    let view = host.ok("host.glaux.preview", json!({"invite":card}))?;
    assert_eq!(view["endpoint"], address);
    let other = NAMES.iter().find(|&&a| a != address).checked()?;
    let tampered = card.replace(address, other);
    assert!(host
        .call("host.glaux.preview", json!({"invite":tampered}))?
        .is_err());
    assert!(host
        .call(
            "host.glaux.add",
            json!({"name":name,"invite":card,"endpoint":other})
        )?
        .is_err());
    host.ok(
        "host.glaux.add",
        json!({"name":name,"invite":card,"endpoint":address}),
    )
}

fn chat(from: &mut Proc, to: &mut Proc, dest: &Value, sender: &Value, text: &str) -> TestResult {
    from.ok("paycore.messages.send", json!({"key":dest,"text":text}))?;
    wait_for("GlauxMail chat over SAM", || {
        let items = to.ok("paycore.messages.list", json!({"key":sender}))?;
        Ok(items["messages"]
            .as_array()
            .checked()?
            .iter()
            .any(|m| m["text"] == text))
    })
}

#[test]
fn glaux_i2p_chat_restart_and_payment_over_local_sam() -> TestResult {
    let t = Temp::new("glaux-i2p")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let (port, router) = router()?;
    let host = |name: &str, sam_port: u16| {
        let mut command = Command::new(HOST_TEST);
        command
            .arg("--profile")
            .arg(t.0.join(name))
            .arg("--guard-dir")
            .arg(t.0.join(format!("{name}-guard")))
            .arg("--chain")
            .arg(CHAIN)
            .arg("--chain-peer")
            .arg(&peer)
            .arg("--chain-no-tor")
            .env("GRINSIGHT_TEST_SAM_PORT", sam_port.to_string());
        Proc::spawn(command)
    };
    let mut alice = host("a", port)?;
    let mut bob = host("b", port)?;
    let phrase = create(&mut alice, "synthetic alice", &[])?;
    create(&mut bob, "synthetic bob", &[])?;
    alice.ok("host.unlock", json!({"password":"synthetic alice"}))?;
    bob.ok("host.unlock", json!({"password":"synthetic bob"}))?;
    wait_for("fixture anchor", || {
        Ok(alice.tip()? == Chain::ANCHOR && bob.tip()? == Chain::ANCHOR)
    })?;
    chain.mine(
        11,
        BlockFacts {
            outputs: vec![coin(&phrase, 8 * GRIN, 0)?],
            ..BlockFacts::default()
        },
    )?;
    chain.empty(12)?;
    wait_for("synthetic funds", || {
        Ok(alice.spendable()? == (8 * GRIN).to_string())
    })?;

    let configure = json!({"enabled":true,"route":"i2p","listen":"","advertise":""});
    alice.ok("host.glaux.configure", configure.clone())?;
    bob.ok("host.glaux.configure", configure)?;
    let a = ready(&mut alice, &router)?;
    let b = ready(&mut bob, &router)?;
    assert_ne!(a, b);
    let a_card = alice.ok("host.glaux.issue", json!({"days":7}))?;
    let b_card = bob.ok("host.glaux.issue", json!({"days":7}))?;
    let to_a = add(&mut bob, "Alice", a_card["invite"].as_str().checked()?, &a)?;
    let to_b = add(&mut alice, "Bob", b_card["invite"].as_str().checked()?, &b)?;
    assert_eq!(to_a["check_code"], to_b["check_code"]);
    chat(&mut alice, &mut bob, &to_b["key"], &to_a["key"], "first")?;

    assert_eq!(bob.end()?.0, 0);
    wait_for("SAM session released on exit", || {
        Ok(router.lock().checked()?.sessions.len() == 1)
    })?;
    let mut bob = host("b", port)?;
    bob.ok("host.unlock", json!({"password":"synthetic bob"}))?;
    assert_eq!(ready(&mut bob, &router)?, b);
    assert_eq!(router.lock().checked()?.generated, 2);
    wait_for("restarted recipient on chain", || Ok(bob.tip()? == 102))?;
    chat(
        &mut bob,
        &mut alice,
        &to_a["key"],
        &to_b["key"],
        "after restart",
    )?;

    bob.ok("paycore.receive.set_auto", json!({"on":true}))?;
    let send = alice.ok(
        "paycore.send.prepare",
        json!({
            "amount":GRIN.to_string(),"deliver_to":to_b["key"],"auto_finalize":true
        }),
    )?;
    wait_for("signed payment after SAM round trip", || {
        Ok(!chain.posted()?.is_empty())
    })?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    assert_eq!(bob.spendable()?, "0");
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("verified incoming payment", || {
        Ok(bob.spendable()? == GRIN.to_string())
    })?;
    wait_for("confirmed outgoing payment", || {
        Ok(alice.ok("paycore.send.status", json!({"op":send["op"]}))?["state"] == "confirmed")
    })?;
    assert!(router.lock().checked()?.connected >= 4);

    // Switching modes preserves the destination, but changes the signed
    // invitation. The editor must confirm both endpoints of a dual card.
    let ip = TcpListener::bind("127.0.0.1:0")
        .checked()?
        .local_addr()
        .checked()?
        .to_string();
    assert!(bob
        .call(
            "host.glaux.configure",
            json!({"enabled":true,"route":"i2p","listen":ip})
        )?
        .is_err());
    assert!(bob
        .call(
            "host.glaux.configure",
            json!({"enabled":true,"route":"invalid","listen":ip})
        )?
        .is_err());
    bob.ok(
        "host.glaux.configure",
        json!({"enabled":true,"route":"auto","listen":ip}),
    )?;
    wait_for("mixed route", || {
        let s = bob.ok("host.glaux.status", json!({}))?;
        assert_eq!(s["invite"], "");
        Ok(s["i2p"] == b && s["advertise"] == ip)
    })?;
    assert!(bob
        .call("host.glaux.issue", json!({"days":1,"expected_route":"i2p"}))?
        .is_err());
    let mixed = bob.ok(
        "host.glaux.issue",
        json!({"days":1,"expected_route":"auto"}),
    )?;
    let mut params =
        json!({"invite":mixed["invite"],"expected_key":to_b["key"],"name":"Bob","endpoint":b});
    let view = alice.ok("host.glaux.preview", params.clone())?;
    assert_eq!(view["previous_endpoint"], b);
    assert_eq!(view["direct_endpoint"], ip);
    assert!(alice.call("host.glaux.add", params.clone())?.is_err());
    params["direct_endpoint"] = ip.into();
    alice.ok("host.glaux.add", params)?;
    bob.ok(
        "host.glaux.configure",
        json!({"enabled":true,"route":"i2p","listen":""}),
    )?;
    assert_eq!(ready(&mut bob, &router)?, b);
    assert_eq!(bob.ok("host.glaux.status", json!({}))?["invite"], "");
    assert_eq!(alice.end()?.0, 0);
    assert_eq!(bob.end()?.0, 0);

    // A broken local router must not activate IP discovery or TCP listeners.
    let broken = TcpListener::bind("127.0.0.1:0").checked()?;
    let mut bob = host("b", broken.local_addr().checked()?.port())?;
    let refusal = thread::spawn(move || drop(broken.accept()));
    bob.ok("host.unlock", json!({"password":"synthetic bob"}))?;
    wait_for("failed local SAM connection", || {
        let s = bob.ok("host.glaux.status", json!({}))?;
        assert_eq!(s["route"], "i2p");
        assert_eq!(s["listen"], "");
        assert_eq!(s["advertise"], "");
        Ok(matches!(
            s["i2p_state"].as_str(),
            Some("unavailable" | "error")
        ))
    })?;
    assert_eq!(bob.ok("host.glaux.discovery_active", json!({}))?, false);
    assert!(bob.call("host.glaux.issue", json!({"days":1}))?.is_err());
    assert_eq!(bob.end()?.0, 0);
    refusal.join().checked()?;
    Ok(())
}

#[test]
fn glaux_i2p_module_changes_pause_disable_and_restart() -> TestResult {
    let t = Temp::new("glaux-policy")?;
    let (port, router) = router()?;
    let start = || {
        let mut cmd = Command::new(HOST_TEST);
        cmd.arg("--profile")
            .arg(t.0.join("wallet"))
            .arg("--guard-dir")
            .arg(t.0.join("guard"))
            .arg("--managed-test-route")
            .env("GRINSIGHT_TEST_SAM_PORT", port.to_string());
        Proc::spawn(cmd)
    };
    let mut host = start()?;
    let password = "synthetic policy fixture";
    create(&mut host, password, &[])?;
    host.ok("host.unlock", json!({"password":password}))?;
    let tor = host.ok(
        "host.connection",
        json!({
            "action":"tor", "way":"tor", "bridges":""
        }),
    )?;
    host.ok(
        "host.glaux.configure",
        json!({
            "enabled":true, "route":"i2p", "listen":"", "advertise":""
        }),
    )?;
    let addr = ready(&mut host, &router)?;
    let session = router
        .lock()
        .checked()?
        .sessions
        .keys()
        .next()
        .cloned()
        .checked()?;
    let board = host.ok("host.connection", json!({
        "action":"board_route","enabled":true,"confirmed":true,"expected_revision":tor["revision"]
    }))?;
    assert_eq!(host.ok("host.glaux.status", json!({}))?["i2p"], addr);
    assert!(router.lock().checked()?.sessions.contains_key(&session));
    let private = host.ok("host.connection", json!({
        "action":"route_profile","route_profile":1,"confirmed":true,"expected_revision":board["revision"]
    }))?;
    let paused = host.ok("host.glaux.status", json!({}))?;
    assert_eq!(paused["enabled"], false);
    assert_eq!(paused["configured_enabled"], true);
    assert_eq!(paused["invite"], "");
    assert!(host
        .call("host.glaux.issue", json!({"days":1,"expected_route":"i2p"}))?
        .is_err());
    wait_for("paused session closed", || {
        Ok(router.lock().checked()?.sessions.is_empty())
    })?;
    let custom = host.ok("host.connection", json!({
        "action":"board_route","enabled":true,"confirmed":true,"expected_revision":private["revision"]
    }))?;
    assert_eq!(custom["glaux_paused"], true);
    assert!(host
        .call(
            "host.connection",
            json!({
                "action":"glaux_resume","expected_revision":custom["revision"]
            })
        )?
        .is_err());
    assert_eq!(host.ok("host.glaux.status", json!({}))?["enabled"], false);
    host.ok(
        "host.glaux.configure",
        json!({
            "enabled":false, "route":"i2p", "listen":"", "advertise":""
        }),
    )?;
    assert_eq!(host.end()?.0, 0);
    let mut host = start()?;
    host.ok("host.unlock", json!({"password":password}))?;
    let after = host.ok(
        "host.connection",
        json!({
            "action":"glaux_resume","confirmed":true,"expected_revision":custom["revision"]
        }),
    )?;
    assert_eq!(after["glaux_paused"], false);
    let off = host.ok("host.glaux.status", json!({}))?;
    assert_eq!(off["configured_enabled"], false);
    assert_eq!(off["enabled"], false);
    assert!(router.lock().checked()?.sessions.is_empty());
    host.ok(
        "host.glaux.configure",
        json!({
            "enabled":true, "route":"i2p", "listen":"", "advertise":""
        }),
    )?;
    assert_eq!(ready(&mut host, &router)?, addr);
    assert_eq!(router.lock().checked()?.generated, 1);
    Ok(())
}
