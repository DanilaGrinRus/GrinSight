use super::*;

#[test]
fn used_wallet_reserves_under_quorum_and_time_loss_reopen_and_reorg() -> TestResult {
    // The chain process supplies the *results* of tip and time checks. The
    // core, transaction signing, journal, host RPC and IPC are real.
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let t = Temp::new("used-wallet-quorum-time")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, vec![])?;
    let peer = chain.peer()?;
    let mut a = Proc::with_chain(HOST_TEST, &t.0, "payer", None, &peer)?;
    let mut b = Proc::with_chain(HOST_TEST, &t.0, "receiver", None, &peer)?;
    let phrase = create(&mut a, "local payer", &[])?;
    create(&mut b, "local receiver", &[])?;
    let password = json!({"password": "local payer"});
    a.ok("host.unlock", password.clone())?;
    b.ok("host.unlock", json!({"password":"local receiver"}))?;
    wait_for("both anchors", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    let funding = 5 * GRIN;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase, funding, 0)?, coin(&phrase, funding, 1)?],
                                 ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("two available outputs and complete archive search", || {
        Ok(a.spendable()? == (2 * funding).to_string() && a.tip()? == 102 &&
            (*a.ok("paycore.search.status", json!({}))?.get_or_null("state")) == "done")
    })?;
    let basis = |wallet: &mut Proc| wallet.ok("paycore.wallet.chain_status", json!({}));
    let reserved = |wallet: &mut Proc| -> TestResult<Value> {
        Ok(wallet.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("reserved").clone())
    };
    let before = basis(&mut a)?;
    assert_eq!((&(*before.get_or_null("state")), &(*before.get_or_null("tip_height")), &(*before.get_or_null("selected_height")),
                &(*before.get_or_null("confirmed_time")), &(*before.get_or_null("k_conf"))),
               (&json!("at_tip"), &json!(102), &json!(102), &json!(1000), &json!(3)));
    assert_eq!(reserved(&mut a)?, "0");
    let prepare = json!({"amount": GRIN.to_string()});
    let pending = a.ok("paycore.send.prepare", prepare.clone())?;
    let op = json!({"op":(*pending.get_or_null("op"))});
    assert_eq!(reserved(&mut a)?, funding.to_string());

    // Time alone disappears, even though the test chain still names the same hash.
    chain.set("time", None)?;
    let stale = basis(&mut a)?;
    assert_eq!((&(*stale.get_or_null("state")), &(*stale.get_or_null("confirmed_time")), &(*stale.get_or_null("selected_height")), &(*(*stale.get_or_null("balance")).get_or_null("reserved"))),
               (&json!("behind"), &Value::Null, &Value::Null, &json!(funding.to_string())));
    chain.set("time", Some("1000"))?;
    assert_eq!((*basis(&mut a)?.get_or_null("state")), "at_tip");
    chain.set("selected", None)?;
    let st = basis(&mut a)?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height")), &(*st.get_or_null("confirmed_time"))), (&json!("behind"), &Value::Null, &json!(1000)));
    chain.set("time", None)?;
    let st = basis(&mut a)?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height")), &(*st.get_or_null("confirmed_time"))), (&json!("behind"), &Value::Null, &Value::Null));
    assert_eq!(reserved(&mut a)?, funding.to_string());

    // A second manual selection is possible using the already verified
    // outputs. Cancelling this *unsigned* operation releases just its input.
    let other = a.ok("paycore.send.prepare", prepare)?;
    assert_eq!(reserved(&mut a)?, (2 * funding).to_string());
    a.ok("paycore.send.cancel", json!({"op":(*other.get_or_null("op"))}))?;
    assert_eq!(reserved(&mut a)?, funding.to_string());
    let answer = b.ok("paycore.receive.draft", json!({"slate":(*pending.get_or_null("slate"))}))?;
    chain.set("post-mode", Some("lost"))?;
    let signing = json!({"slate":(*answer.get_or_null("slate")), "op":(*pending.get_or_null("op"))});
    assert_eq!(a.kind("paycore.send.finalize", signing)?, "refused");
    let held = a.ok("paycore.send.status", op.clone())?;
    assert_eq!(held.get_or_null("state"), &json!("prepared"));
    assert_eq!(held.get_or_null("reply_held"), &json!(true));
    assert_eq!(reserved(&mut a)?, funding.to_string());
    chain.set("time", Some("1000"))?;
    chain.set("selected", Some(""))?;
    let result = a.ok("paycore.send.finalize_held", op.clone())?;
    assert!(!(*result.get_or_null("tx")).as_str().checked()?.is_empty());
    chain.set("selected", None)?;
    chain.set("time", None)?;
    assert_eq!((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")), "finalized");
    // No selected tip: reject before publication or direct-route consent.
    assert_eq!(a.kind("paycore.send.broadcast", op.clone())?, "refused");
    assert_eq!(reserved(&mut a)?, funding.to_string());
    assert!(chain.posted()?.is_empty());
    assert_eq!(a.end()?.0, 0);

    let mut a = Proc::with_chain(HOST_TEST, &t.0, "payer", None, &peer)?;
    a.ok("host.unlock", password)?;
    wait_for("reopened payer with no selected tip", || Ok(a.chain_phase()? == "ready"))?;
    assert_eq!((*basis(&mut a)?.get_or_null("state")), "behind");
    assert_eq!((*a.ok("paycore.send.result", op.clone())?.get_or_null("tx")), (*result.get_or_null("tx")));
    assert_eq!(reserved(&mut a)?, funding.to_string());
    chain.set("time", Some("1100"))?;
    assert_eq!((*basis(&mut a)?.get_or_null("state")), "behind", "time alone never selects a tip");
    chain.set("selected", Some(""))?;
    assert_eq!((*basis(&mut a)?.get_or_null("state")), "at_tip");
    chain.set("post-mode", None)?;
    assert_eq!((*a.ok("paycore.send.broadcast", op.clone())?.get_or_null("outcome")), "accepted");
    assert_eq!((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")), "finalized");
    let included = chain.mine(13, block_of(&*chain.posted()?.first().checked()?)?)?;
    wait_for("the transfer in the selected branch", || Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "confirmed"))?;
    assert_eq!(reserved(&mut a)?, "0");

    // The branch keeping the funding block but omitting this transaction
    // becomes visible before the next independent selection.
    chain.set("selected", None)?;
    chain.set("time", None)?;
    chain.cut(included)?;
    chain.empty(23)?;
    chain.empty(24)?;
    wait_for("alternate branch without the transaction", || {
        Ok(a.tip()? == 104 && (*a.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "finalized")
    })?;
    let on_fork = basis(&mut a)?;
    assert_eq!((*on_fork.get_or_null("state")), "behind");
    assert_eq!(a.kind("paycore.send.broadcast", op.clone())?, "refused");
    assert_eq!((*(*on_fork.get_or_null("balance")).get_or_null("reserved")), funding.to_string());
    assert_eq!((*(*on_fork.get_or_null("balance")).get_or_null("spendable")), funding.to_string());
    chain.set("time", Some("1200"))?;
    chain.set("selected", Some(""))?;
    assert_eq!((*basis(&mut a)?.get_or_null("state")), "at_tip");
    assert_eq!(reserved(&mut a)?, funding.to_string());
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

/// The whole road with a chain: two hosts, each with its own chain process
/// and its own transport process. The wallets learn their money from the
/// blocks, the transaction goes out through the chain process byte for
/// byte, a block confirms it for both, and a reorganisation takes the
/// confirmation back until the transaction is in a block again.
#[test]
fn a_payment_is_followed_on_the_chain() -> TestResult {
    let t = Temp::new("chain")?;
    let (relay, mut chain) = (t.relay()?, Chain::new(&t.0)?);
    let peer = chain.peer()?;
    let mut a = Proc::with_chain(HOST_TEST, &t.0, "a", Some(&relay), &peer)?;
    let mut b = Proc::with_chain(HOST_TEST, &t.0, "b", Some(&relay), &peer)?;
    let st = a.status()?;
    assert_eq!((*st.get_or_null("chain")), json!({"configured": true, "phase": "none", "error": null, "problem": null, "starts": 0, "failures": 0}));
    assert!(chain.processes()?.is_empty(), "no profile is open, no chain process runs");
    // The test host gives a new profile a position of its own before any
    // chain is there; put on the chain it has missed blocks and searches.
    // The chain has one piece of old outputs, an empty one: until that is
    // read the wallet does not know what it holds and prepares no payment.
    chain.old(0, 1, Vec::new())?;
    let phrase_a = create(&mut a, "password of a", &[])?;
    create(&mut b, "password of b", &[])?;
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    wait_for("both chain processes", || Ok(a.chain_phase()? == "ready" && b.chain_phase()? == "ready"))?;
    assert_eq!(chain.processes()?.len(), 2);
    // each chain process has a directory of its own inside the profile and
    // is told the chain of the profile and the peers of the command line
    let told = std::fs::read_to_string(only_dir(&t.0.join("a"), "chain-")?.join("told")).checked()?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let genesis: String = grin_core::genesis::genesis_dev().hash().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(told, format!("network=3\ngenesis={genesis}\npeers={peer}\n"));
    assert_ne!(only_dir(&t.0.join("a"), "chain-")?.file_name(), only_dir(&t.0.join("b"), "chain-")?.file_name());
    // a wallet with no position is given the chain's starting point
    wait_for("the starting point", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    assert_eq!(a.spendable()?, "0");

    // money arrives in blocks; the wallet finds its own outputs in them
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase_a, 5 * GRIN, 0)?, coin(&phrase_a, 3 * GRIN, 1)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("the money of a", || Ok(a.spendable()? == (8 * GRIN).to_string()))?;
    assert_eq!((a.tip()?, b.spendable()?), (json!(102), "0".to_string()));
    // the core judges against what the layer says now, not what it said
    let judged = |host: &mut Proc| -> TestResult<Value> {
        let st = host.ok("paycore.wallet.chain_status", json!({}))?;
        Ok(json!({"state": st["state"], "k_conf": st["k_conf"], "selected_height": st["selected_height"],
                  "confirmed_time": st["confirmed_time"], "tip_height": st["tip_height"]}))
    };
    let seen = json!({"state": "at_tip", "k_conf": 3, "selected_height": 102, "confirmed_time": 1000, "tip_height": 102});
    assert_eq!(judged(&mut a)?, seen);
    // a layer at the tip of its one source, with no tip selected by the
    // acceptance rules, does not make anything more than preliminary
    chain.set("selected", None)?;
    let st = a.ok("paycore.wallet.chain_status", json!({}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height"))), (&json!("behind"), &Value::Null));
    // nor does a tip that is selected but stands on something nobody
    // vouches for: it is named, and everything stays preliminary
    chain.set("selected", Some(""))?;
    chain.set("provisional", Some(""))?;
    let st = a.ok("paycore.wallet.chain_status", json!({}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height"))), (&json!("behind"), &json!(102)));
    chain.set("provisional", None)?;
    assert_eq!(judged(&mut a)?, seen);
    chain.set("selected", None)?;
    chain.set("behind", Some(""))?;
    chain.set("k_conf", Some("7"))?;
    chain.set("time", None)?;
    chain.set("rp-unauthenticated", Some(""))?;
    assert_eq!(
        judged(&mut a)?,
        json!({"state": "behind", "k_conf": 7, "selected_height": null, "confirmed_time": null, "tip_height": 102})
    );
    assert_eq!(a.kind("paycore.receive.set_auto", json!({"on": true}))?, "refused", "range proofs nobody authenticated");
    // a layer that asks for no confirmations at all is not taken at its word
    chain.set("k_conf", Some("0"))?;
    assert_eq!((*a.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("k_conf")), 10);
    chain.set("behind", None)?;
    chain.set("selected", Some(""))?;
    chain.set("k_conf", Some("3"))?;
    chain.set("time", Some("1000"))?;
    chain.set("rp-unauthenticated", None)?;
    assert_eq!(judged(&mut a)?, seen);
    wait_for("the news of the chain", || {
        Ok(a.events.lock().checked()?.iter().any(|e| (*e.get_or_null("params").get_or_null("source")) == "chain" && (*e.get_or_null("params").get_or_null("event").get_or_null("tip_height")) == 102))
    })?;

    // a pays b
    wait_for("the search of a", || Ok((*a.ok("paycore.search.status", json!({}))?.get_or_null("state")) == "done"))?;
    assert_eq!((*a.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("incomplete")), json!(false));
    let ida = a.ok("paycore.identity.create", json!({}))?;
    let idb = b.ok("paycore.identity.create", json!({}))?;
    a.ok("paycore.contacts.set", json!({"key": (*idb.get_or_null("public")), "name": "b"}))?;
    b.ok("paycore.contacts.set", json!({"key": (*ida.get_or_null("public")), "name": "a"}))?;
    wait_for("both transports", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    b.ok("paycore.receive.set_auto", json!({"on": true}))?;
    let p = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": (*idb.get_or_null("public"))}))?;
    wait_for("the reply to be held", || {
        Ok(a.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*e.get_or_null("params").get_or_null("event").get_or_null("kind")) == "reply_held" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op"))))
    })?;
    let reachable = a.ok("paycore.contacts.list", json!({}))?;
    let nostr = reachable.pointer("/contacts/0/reach/nostr").checked()?;
    assert_eq!(nostr.get_or_null("ok"), 1);
    assert_eq!(nostr.get_or_null("failed"), 0);
    assert!(nostr.get_or_null("last_ms").is_u64());
    assert!(b.ok("paycore.contacts.list", json!({}))?.pointer("/contacts/0/reach").is_none());
    // Once the payment is signed, the handler hands the transaction to
    // the chain layer by itself. A broadcast whose fate the layer cannot
    // name is recorded as unknown and a refused one as refused; the wallet
    // makes up neither.
    chain.set("post-mode", Some("lost"))?;
    let fin = a.ok("paycore.send.finalize_held", json!({"op": (*p.get_or_null("op"))}))?;
    wait_for("the handler to hand the transaction over", || {
        Ok(a.events.lock().checked()?.iter().any(|e| {
            (*e.get_or_null("params").get_or_null("source")) == "broadcast" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op")) && (*e.get_or_null("params").get_or_null("event").get_or_null("outcome")) == "unknown"
        }))
    })?;
    assert!(chain.posted()?.is_empty());
    // the interface may ask at once; the handler itself asks again only after a while
    chain.set("post-mode", Some("rejected"))?;
    assert_eq!((*a.ok("paycore.send.broadcast", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("outcome")), "rejected");
    assert!(chain.posted()?.is_empty());
    chain.set("post-mode", None)?;
    assert_eq!((*a.ok("paycore.send.broadcast", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("outcome")), "accepted");
    // the chain process was handed the signed transaction, byte for byte
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    let hex: String = posted.first().checked()?.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!((*fin.get_or_null("tx")), hex.as_str());
    let st = a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?;
    assert_eq!(
        (&(*st.get_or_null("state")), &(*st.get_or_null("broadcasts"))),
        (&json!("finalized"), &json!({"accepted": 1, "rejected": 1, "unknown": 1}))
    );
    assert_eq!(b.spendable()?, "0", "accepted for broadcast is not in a block");

    // a block includes it: both wallets see it there
    let included = chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("the confirmation", || Ok((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")) == "confirmed"))?;
    wait_for("the money of b", || Ok(b.spendable()? == GRIN.to_string()))?;
    assert_eq!(a.tip()?, included);
    let change: u64 = a.spendable()?.parse().checked()?;
    assert!(change < 7 * GRIN && change > 6 * GRIN, "eight, less one paid and the fee: {change}");

    // the chain reorganises the block away. While the layer is rearranging
    // it says that it does not know, and nothing is concluded from that.
    chain.set("dark", Some(""))?;
    wait_for("the layer to go dark", || Ok((*a.ok("paycore.chain.sync", json!({}))?.get_or_null("unknown")) == true))?;
    // both chain processes have stopped reading blocks before any is removed
    wait_for("the layer of b to go dark", || Ok((*b.ok("paycore.chain.sync", json!({}))?.get_or_null("unknown")) == true))?;
    assert_eq!(
        ((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")).clone(), a.tip()?),
        (json!("confirmed"), json!(included)),
        "unknown is not a rollback"
    );
    chain.cut(included)?;
    chain.empty(23)?;
    chain.empty(24)?;
    chain.set("dark", None)?;
    wait_for("the rollback at a", || Ok((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")) == "finalized"))?;
    wait_for("the rollback at b", || Ok(b.spendable()? == "0"))?;
    wait_for("the new blocks", || Ok(a.tip()? == 104 && b.tip()? == 104))?;
    assert!(a
        .events
        .lock()
        .checked()?
        .iter()
        .any(|e| (*(*e.get_or_null("params")).get_or_null("source")) == "chain" && (*(*(*e.get_or_null("params")).get_or_null("event")).get_or_null("rolled_back")) == 1));
    // the same transaction gets into a later block
    chain.mine(25, block_of(posted.first().checked()?)?)?;
    wait_for("the second confirmation", || Ok((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")) == "confirmed"))?;
    wait_for("the money of b again", || Ok(b.spendable()? == GRIN.to_string()))?;

    // what stands in the layer's way is shown to the user
    assert_eq!((*(*a.status()?.get_or_null("chain")).get_or_null("problem")), Value::Null);
    chain.set("trouble", Some("only one peer answers"))?;
    wait_for("the problem", || Ok((*a.status()?.get_or_null("chain").get_or_null("problem")) == "only one peer answers"))?;
    chain.set("trouble", None)?;
    wait_for("the problem to pass", || Ok((*a.status()?.get_or_null("chain").get_or_null("problem")) == Value::Null))?;

    // nothing of the wallet is in any file in readable form, and that
    // includes what the chain processes were given and what they keep
    let mut all = Vec::new();
    files(&t.0, &mut all)?;
    let words: Vec<&str> = phrase_a.split(' ').collect();
    for (path, content) in &all {
        let text = String::from_utf8_lossy(content);
        for secret in ["password of a", "password of b", &words.get(..3).checked()?.join(" ")] {
            assert!(!text.contains(secret), "{secret:?} in {path:?}");
        }
    }
    assert!(only_dir(&t.0.join("a"), "chain-")?.is_dir(), "the chain process has a directory of its own");

    // locking ends the chain process of that profile and no other
    let before = chain.processes()?;
    a.ok("host.lock", json!({}))?;
    assert_eq!(a.chain_phase()?, "none");
    wait_for("the chain process of a to end", || Ok(chain.processes()?.len() == 1))?;
    assert!(before.contains(chain.processes()?.first().checked()?));
    assert_eq!(b.chain_phase()?, "ready");
    // while a was locked the chain moved on; it catches up after unlocking
    chain.empty(26)?;
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("a to catch up", || Ok(a.tip()? == 106))?;
    let reopened = a.ok("paycore.contacts.list", json!({}))?;
    assert_eq!(reopened.pointer("/contacts/0/reach/nostr"), Some(nostr));
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "confirmed");
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    wait_for("every chain process to end", || Ok(chain.processes()?.is_empty()))?;
    Ok(())
}

#[test]
fn a_nostr_payment_without_tor_waits_for_selected_chain_and_signs_once() -> TestResult {
    let t = Temp::new("nostr-without-tor")?;
    check_nostr_contact_payment(&t, STUB, &t.relay()?, None)
}

#[test]
fn glaux_chat_payment_and_reconnect_without_nostr_or_tor() -> TestResult {
    let t = Temp::new("glaux-direct")?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, Vec::new())?;
    #[cfg(windows)]
    let profiles = t.0.join("a".repeat(130)).join("b".repeat(130));
    #[cfg(not(windows))]
    let profiles = &t.0;
    let host = |name: &str| {
        let mut command = host_command(HOST_TEST, profiles.as_path(), name);
        command.arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?).arg("--chain-no-tor");
        Proc::spawn(command)
    };
    let mut alice = host("alice")?;
    let mut bob = host("bob")?;
    let password = json!({"password":"test profile"});
    let phrase = create(&mut alice, "test profile", &[])?;
    create(&mut bob, "test profile", &[])?;
    alice.ok("host.unlock", password.clone())?;
    bob.ok("host.unlock", password.clone())?;
    wait_for("both wallets on the archive", || Ok(alice.tip()? == Chain::ANCHOR && bob.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase, 8 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("funded test wallet scanned", || Ok(alice.spendable()? == (8 * GRIN).to_string()))?;
    assert_eq!((*(*alice.status()?.get_or_null("transport")).get_or_null("configured")), false);
    assert_eq!((*(*bob.status()?.get_or_null("transport")).get_or_null("configured")), false);
    let a_port = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
    let b_port = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
    let (a_bind, b_bind) = (a_port.local_addr().checked()?, b_port.local_addr().checked()?);
    drop(a_port);
    drop(b_port);
    let configure = |host: &mut Proc, bind: std::net::SocketAddr| {
        host.ok("host.glaux.configure", json!({"enabled":true,"listen":bind.to_string()}))
    };
    assert_eq!((*alice.ok("host.glaux.status", json!({}))?.get_or_null("enabled")), false);
    assert_eq!((*configure(&mut alice, a_bind)?.get_or_null("invite")), "");
    assert_eq!((*configure(&mut bob, b_bind)?.get_or_null("invite")), "");
    let a_invite = alice.ok("host.glaux.issue", json!({}))?.get_or_null("invite").clone();
    let b_invite = bob.ok("host.glaux.issue", json!({"days": 7}))?.get_or_null("invite").clone();
    assert!(a_invite.as_str().is_some_and(|invite| invite.starts_with("glaux3:")));
    let a_view = alice.ok("host.glaux.preview", json!({"invite":b_invite}))?;
    let b_view = bob.ok("host.glaux.preview", json!({"invite":a_invite}))?;
    assert_eq!((*b_view.get_or_null("without_expiry")), false);
    assert!((*a_view.get_or_null("check_code")).as_str().is_some_and(|code| code.len() == 29));
    assert_eq!((*a_view.get_or_null("check_code")), (*b_view.get_or_null("check_code")));
    assert!(alice.call("host.glaux.add", json!({"name":"Self","invite":a_invite}))?.is_err());
    assert_eq!((*a_view.get_or_null("endpoint")), b_bind.to_string());
    assert_eq!((*a_view.get_or_null("previous_endpoint")), Value::Null);
    assert!(alice.call("host.glaux.add", json!({
        "name":"Bob", "invite":b_invite, "endpoint":a_bind.to_string(),
    }))?.is_err());
    let a_to = alice.ok("host.glaux.add", json!({
        "name":"Bob", "invite":b_invite, "endpoint":(*a_view.get_or_null("endpoint")),
    }))?.get_or_null("key").clone();
    let b_to = bob.ok("host.glaux.add", json!({
        "name":"Alice", "invite":a_invite, "endpoint":(*b_view.get_or_null("endpoint")),
    }))?.get_or_null("key").clone();
    assert!(alice.call("host.glaux.add", json!({
        "name":"Bob", "invite":b_invite, "endpoint":(*a_view.get_or_null("endpoint")), "expected_key":b_to,
    }))?.is_err());
    let refresh = alice.ok("host.glaux.preview", json!({"invite":b_invite, "expected_key":a_to}))?;
    assert_eq!((*refresh.get_or_null("previous_endpoint")), (*a_view.get_or_null("endpoint")));
    assert_eq!((*(*(*alice.ok("paycore.contacts.list", json!({}))?.get_or_null("contacts")).get_or_null(0)).get_or_null("transport")), "glaux");
    assert_eq!((*(*(*bob.ok("paycore.contacts.list", json!({}))?.get_or_null("contacts")).get_or_null(0)).get_or_null("transport")), "glaux");
    alice.ok("paycore.messages.send", json!({"key":a_to,"text":"glaux hello"}))?;
    let saw = |host: &mut Proc, key: &Value, text: &str| -> TestResult<bool> {
        let list = host.ok("paycore.messages.list", json!({"key":key}))?;
        Ok(list.get_or_null("messages").as_array()
            .is_some_and(|messages| messages.iter().any(|m| m.get_or_null("text") == text)))
    };
    wait_for("chat reaches Bob", || Ok(saw(&mut bob, &b_to, "glaux hello")?))?;
    bob.ok("host.lock", json!({}))?;
    alice.ok("paycore.messages.send", json!({"key":a_to,"text":"glaux after reconnect"}))?;
    bob.ok("host.unlock", password)?;
    assert_eq!((*bob.ok("host.glaux.status", json!({}))?.get_or_null("invite")), b_invite);
    let issued = bob.ok("host.glaux.invitations", json!({}))?;
    assert_eq!((*(*issued.get_or_null("invitations")).get_or_null(0)).get_or_null("source"), "manual");
    wait_for("queued chat reaches Bob after reopening", || {
        alice.ok("paycore.delivery.pump", json!({"now":true}))?;
        Ok(saw(&mut bob, &b_to, "glaux after reconnect")?)
    })?;
    bob.ok("paycore.messages.send", json!({"key":b_to,"text":"glaux reply"}))?;
    wait_for("reply reaches Alice", || Ok(saw(&mut alice, &a_to, "glaux reply")?))?;
    wait_for("authenticated chat receipts for the two messages", || {
        let book = alice.ok("paycore.contacts.list", json!({}))?;
        Ok(book.pointer("/contacts/0/reach/glaux_chat/ok").and_then(Value::as_u64) == Some(2))
    })?;
    bob.ok("paycore.receive.set_auto", json!({"on":true}))?;
    chain.set("selected", None)?;
    let send = alice.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":a_to,"auto_finalize":true}))?;
    let op = json!({"op":(*send.get_or_null("op"))});
    wait_for("S2 arrives and waits for checked chain", || Ok((*alice.ok("paycore.send.status", op.clone())?.get_or_null("reply_held")) == true))?;
    let book = alice.ok("paycore.contacts.list", json!({}))?;
    assert_eq!(book.pointer("/contacts/0/reach/glaux/ok").checked()?, 1);
    assert_eq!(book.pointer("/contacts/0/reach/glaux_chat/ok").checked()?, 2);
    assert!(book.pointer("/contacts/0/reach/nostr").is_none());
    assert_eq!((*alice.ok("paycore.send.status", op.clone())?.get_or_null("state")), "prepared");
    assert!(chain.posted()?.is_empty());
    chain.set("selected", Some(""))?;
    wait_for("wallet hands its signed transaction to the chain", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    assert_eq!(bob.spendable()?, "0");
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("recipient verifies the output in a block", || Ok(bob.spendable()? == GRIN.to_string()))?;
    wait_for("sender verifies the transaction in a block", || Ok((*alice.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "confirmed"))?;
    assert_eq!(alice.end()?.0, 0);
    assert_eq!(bob.end()?.0, 0);
    Ok(())
}

/// A profile that followed the chain and was then away for longer than the
/// chain layer keeps blocks searches when it is back - from where it
/// stood: the chain layer is told which block that was, gives what was
/// there by then without range proofs, and the profile learns from it
/// what it still has; what came later it finds as a search does.
#[test]
fn a_profile_that_was_away_searches_from_where_it_stood() -> TestResult {
    let t = Temp::new("away")?;
    let mut chain = Chain::new(&t.0)?;
    let peer = chain.peer()?;
    let mut a = Proc::with_chain(HOST_TEST, &t.0, "a", None, &peer)?;
    let made = a.ok("host.profile.create", json!({"password": "password of a", "network": "automated"}))?;
    let phrase = made.get_or_null("mnemonic").as_str().checked()?.to_string();
    let foreign = "legal winner thank year wave sausage worth useful legal winner thank yellow";
    let other = OutputFact { pos: 1, ..coin(foreign, GRIN, 0)? };
    let kept = OutputFact { pos: 2, ..coin(&phrase, 5 * GRIN, 0)? };
    let spent = OutputFact { pos: 4, ..coin(&phrase, 3 * GRIN, 1)? };
    chain.mine(11, BlockFacts { outputs: vec![other.clone(), kept.clone(), spent], ..BlockFacts::default() })?;
    chain.empty(12)?;
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the tip", || Ok(a.tip()? == 102))?;
    assert_eq!(a.spendable()?, (8 * GRIN).to_string());
    assert_eq!(a.ok("paycore.search.status", json!({}))?, json!({"state": "none"}));
    a.ok("host.lock", json!({}))?;

    // While the profile is away its 3 is spent and a 7 comes in; the
    // chain layer starts again from block 200.
    let old = [other, kept, OutputFact { pos: 9, ..coin(&phrase, 7 * GRIN, 2)? }];
    chain.old(0, 3, old[..2].to_vec())?;
    chain.old(2, 3, old[2..].to_vec())?;
    chain.set("old-bare-below", Some("2"))?;
    chain.restart_at(200, 2, (102, 12))?;
    chain.empty(21)?;

    a.ok("host.unlock", json!({"password": "password of a"}))?;
    let done = json!({"state": "done", "next": null, "pieces": 3, "found": 1, "gone": 1, "since": 102});
    wait_for("the search", || Ok(a.ok("paycore.search.status", json!({}))? == done))?;
    assert_eq!((a.spendable()?, a.tip()?), ((12 * GRIN).to_string(), json!(201)));
    // every piece was asked for with the block the profile stood at
    let noted = std::fs::read_to_string(chain.dir.join("old-since")).checked()?;
    assert_eq!(noted.lines().collect::<Vec<_>>(), ["0 102", "1 102", "2 102"]);
    // and it stays after the profile is locked and opened again
    a.ok("host.lock", json!({}))?;
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    assert_eq!(a.ok("paycore.search.status", json!({}))?, done);
    assert_eq!(a.spendable()?, (12 * GRIN).to_string());
    assert_eq!(a.end()?.0, 0);
    Ok(())
}

/// A profile made from a phrase the user brought searches for what the
/// phrase was paid before the chain layer's first block; a profile with a
/// new phrase does not, until the user asks. What the search finds is
/// spendable and stays after the profile is locked and opened again.
#[test]
fn a_restored_profile_finds_its_old_outputs() -> TestResult {
    let t = Temp::new("old")?;
    let mut chain = Chain::new(&t.0)?;
    let peer = chain.peer()?;
    chain.empty(11)?;
    let mut a = Proc::with_chain(HOST_TEST, &t.0, "a", None, &peer)?;
    let made = a.ok("host.profile.create", json!({"password": "password of a", "network": "automated"}))?;
    let phrase = made.get_or_null("mnemonic").as_str().checked()?.to_string();
    let foreign = "legal winner thank year wave sausage worth useful legal winner thank yellow";
    let mut old = [coin(foreign, GRIN, 0)?, coin(&phrase, 5 * GRIN, 0)?, coin(&phrase, 7 * GRIN, 1)?];
    old[0].pos = 2;
    old[1].pos = 3;
    old[2].pos = 9;
    chain.old(0, 3, old[..2].to_vec())?;
    chain.old(2, 3, old[2..].to_vec())?;

    // the new profile: its phrase cannot have a history, nothing is searched
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the tip", || Ok(a.tip()? == 101))?;
    assert_eq!(a.ok("paycore.search.status", json!({}))?, json!({"state": "none"}));
    assert_eq!(a.spendable()?, "0");

    // the same phrase brought to another device
    let mut b = Proc::with_chain(HOST_TEST, &t.0, "b", None, &peer)?;
    b.ok("host.profile.restore", json!({"password": "password of b", "network": "automated", "mnemonic": phrase}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    let done = json!({"state": "done", "next": null, "pieces": 3, "found": 2, "gone": 0});
    wait_for("the search of b", || Ok(b.ok("paycore.search.status", json!({}))? == done))?;
    assert_eq!((b.spendable()?, b.tip()?), ((12 * GRIN).to_string(), json!(101)));
    b.ok("host.lock", json!({}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    assert_eq!(b.ok("paycore.search.status", json!({}))?, done);
    assert_eq!(b.spendable()?, (12 * GRIN).to_string());

    // on the first device the user asks for the search
    assert_eq!((*a.ok("paycore.search.start", json!({}))?.get_or_null("state")), "reading");
    wait_for("the search of a", || Ok(a.ok("paycore.search.status", json!({}))? == done))?;
    assert_eq!(a.spendable()?, (12 * GRIN).to_string());
    // one of the found outputs is spent in a block: both see it
    chain.mine(12, BlockFacts { inputs: vec![old[1].commit], ..BlockFacts::default() })?;
    wait_for("the spend", || Ok(a.spendable()? == (7 * GRIN).to_string() && b.spendable()? == (7 * GRIN).to_string()))?;

    // a chain layer that cannot give old outputs: the search waits, it
    // does not end with "nothing found"
    chain.set("old-pieces", None)?;
    assert_eq!((*a.ok("paycore.search.start", json!({}))?.get_or_null("state")), "reading");
    chain.empty(13)?;
    wait_for("the block", || Ok(a.tip()? == 103))?;
    assert_eq!(a.ok("paycore.search.status", json!({}))?, json!({"state": "reading", "next": 0, "pieces": 0, "found": 0, "gone": 0}));
    assert_eq!(a.spendable()?, (7 * GRIN).to_string());
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

#[test]
fn transport_ready_and_wallet_requests_progress_while_chain_next_is_pending() -> TestResult {
    let temp = Temp::new("transport-ready-during-chain")?;
    let mut chain = Chain::new(&temp.0)?;
    chain.set("next-gate", Some(""))?;
    chain.set("ready-after-chain-next", Some(""))?;
    chain.empty(10)?;
    chain.empty(11)?;
    let peer = chain.peer()?;
    let mut host = Proc::with_chain(HOST, &temp.0, "p", Some(&peer), &peer)?;
    let password = "synthetic chain readiness profile";
    host.ok("host.profile.create", json!({"network": "test", "password": password}))?;
    host.ok("host.unlock", json!({"password": password}))?;
    host.ok("paycore.identity.create", json!({}))?;
    host.ok("host.connection", json!({"action": "direct", "consent": true}))?;
    wait_for("first chain request", || Ok(chain.dir.join("next-waiting").exists()))?;

    let began = Instant::now();
    wait_for("transport READY while the chain request waits", || Ok(host.phase()? == "ready"))?;
    let sync = host.ok("paycore.chain.sync", json!({}))?;
    assert_eq!(sync, json!({"chain": [], "tip_height": null, "more": true, "unknown": false}));
    assert_eq!(host.spendable()?, "0");
    assert!(began.elapsed() < Duration::from_secs(3), "chain work delayed the wallet worker: {:?}", began.elapsed());

    chain.set("next-gate", None)?;
    wait_for("the wallet to apply the archived anchor and both blocks", || Ok(host.tip()? == chain.tip()))?;
    wait_for("the wallet to confirm it has caught up", || {
        Ok(host.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("state") == "at_tip")
    })?;

    chain.set("old-pieces", Some("1"))?;
    chain.set("old-gate", Some(""))?;
    host.ok("paycore.search.start", json!({}))?;
    wait_for("the first old-output request", || Ok(chain.dir.join("old-waiting").exists()))?;
    let began = Instant::now();
    let sync = host.ok("paycore.chain.sync", json!({}))?;
    assert_eq!(sync, json!({"chain": [], "tip_height": chain.tip(), "more": true, "unknown": false}));
    assert_eq!(host.spendable()?, "0");
    assert!(began.elapsed() < Duration::from_secs(3), "the old-output request delayed the wallet worker: {:?}", began.elapsed());
    chain.set("old-gate", None)?;
    wait_for("the wallet to apply the old-output piece", || {
        Ok(host.ok("paycore.search.status", json!({}))?.get_or_null("state") == "done")
    })?;
    assert_eq!(host.status()?.get_or_null("chain").get_or_null("starts"), 1);
    assert_eq!(host.status()?.get_or_null("transport").get_or_null("starts"), 1);
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

/// The wallet never waits for the chain process: one that is slow to
/// start, refuses, talks nonsense or dies is reported and tried again
/// after a pause, and meanwhile the wallet says "unknown", never "nothing
/// new".
#[test]
fn the_wallet_does_not_depend_on_the_chain_being_up() -> TestResult {
    // a chain process that never becomes ready
    let t = Temp::new("chain-slow")?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "p", None, "silent")?;
    create(&mut h, "pw", &[5 * GRIN])?;
    let began = Instant::now();
    h.ok("host.unlock", json!({"password": "pw"}))?;
    assert!(began.elapsed() < Duration::from_secs(5), "unlocking does not wait for the chain");
    assert_eq!(h.chain_phase()?, "starting");
    assert_eq!(h.ok("paycore.chain.sync", json!({}))?, json!({"chain": [], "tip_height": 2, "more": false, "unknown": true}));
    let st = h.ok("paycore.wallet.chain_status", json!({}))?;
    for (field, value) in [("state", json!("unknown")), ("k_conf", json!(10)), ("selected_height", Value::Null),
                           ("confirmed_time", Value::Null), ("tip_height", json!(2))] {
        assert_eq!(st[field], value, "{field}");
    }
    // what the wallet already knew is still there
    assert_eq!(h.spendable()?, (5 * GRIN).to_string());
    let began = Instant::now();
    h.ok("host.lock", json!({}))?;
    assert!(began.elapsed() < Duration::from_secs(5), "locking does not wait for the chain");
    assert_eq!(h.chain_phase()?, "none");
    assert_eq!(h.end()?.0, 0);

    // one that refuses to start: reported, and tried again
    let t = Temp::new("chain-refuse")?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "p", None, "refuse")?;
    create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    wait_for("the refusal", || Ok(h.chain_phase()? == "down"))?;
    let st = h.status()?;
    assert_eq!((*(*st.get_or_null("chain")).get_or_null("error")), "the chain process did not start: no peer can be reached");
    let starts = st.get_or_null("chain").get_or_null("starts").as_u64().checked()?;
    wait_for("another attempt", || Ok(h.status()?.get_or_null("chain").get_or_null("starts").as_u64().checked()? > starts))?;
    assert_eq!((*h.ok("paycore.chain.sync", json!({}))?.get_or_null("unknown")), true);
    assert_eq!(h.end()?.0, 0);

    // one that does not speak the protocol
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "g", None, "garbage")?;
    create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    wait_for("the nonsense to be noticed", || Ok(h.chain_phase()? == "down"))?;
    assert_eq!((*h.ok("paycore.chain.sync", json!({}))?.get_or_null("unknown")), true);
    assert_eq!(h.end()?.0, 0);

    // a chain program that does not exist
    let mut command = host_command(HOST_TEST, &t.0, "q");
    command
        .arg("--chain")
        .arg(t.0.join("no-such-program"));
    let mut q = Proc::spawn(command)?;
    create(&mut q, "pw", &[])?;
    q.ok("host.unlock", json!({"password": "pw"}))?;
    assert_eq!(q.chain_phase()?, "down");
    assert_eq!((*(*q.status()?.get_or_null("chain")).get_or_null("error")), "the chain process could not be started");
    assert_eq!(q.end()?.0, 0);

    // one that dies is started again and the wallet goes on from where it was
    let t = Temp::new("chain-dies")?;
    let mut chain = Chain::new(&t.0)?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "p", None, &chain.peer()?)?;
    let phrase = create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase, 2 * GRIN, 0)?], ..BlockFacts::default() })?;
    wait_for("the first block", || Ok(h.tip()? == 101))?;
    let first = chain.processes()?;
    assert_eq!((first.len(), (*(*h.status()?.get_or_null("chain")).get_or_null("starts")).as_u64()), (1, Some(1)));
    kill(*first.first().checked()?)?;
    // the killed one could not remove its marker
    std::fs::remove_file(chain.dir.join(format!("{}.chain-alive", *first.first().checked()?))).checked()?;
    chain.empty(12)?;
    wait_for("the chain process to return", || Ok(h.status()?.get_or_null("chain").get_or_null("starts").as_u64() == Some(2) && h.chain_phase()? == "ready"))?;
    wait_for("the next block", || Ok(h.tip()? == 102))?;
    assert_eq!(h.spendable()?, (2 * GRIN).to_string());
    assert_ne!(chain.processes()?, first);

    // a layer that is alive and knows nothing: the position is kept
    chain.set("dark", Some(""))?;
    wait_for("the layer to go dark", || Ok((*h.ok("paycore.chain.sync", json!({}))?.get_or_null("unknown")) == true))?;
    chain.empty(13)?;
    assert_eq!(h.ok("paycore.chain.sync", json!({}))?, json!({"chain": [], "tip_height": 102, "more": false, "unknown": true}));
    assert_eq!((h.chain_phase()?.as_str(), h.spendable()?), ("ready", (2 * GRIN).to_string()));
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("state")), "unknown");
    chain.set("dark", None)?;
    wait_for("the block that waited", || Ok(h.tip()? == 103))?;
    assert_eq!(h.end()?.0, 0);
    wait_for("the chain process to end", || Ok(chain.processes()?.is_empty()))?;
    Ok(())
}
