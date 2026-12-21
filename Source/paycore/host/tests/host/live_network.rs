use super::*;

fn has_chain_directory(profile: &Path) -> TestResult<bool> {
    for entry in std::fs::read_dir(profile).checked()?.flatten() {
        if entry.file_name().to_str().checked()?.starts_with("chain-") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The host with the real transport program: Tor is brought up, a payment
/// is sealed and its publication to a relay that does not exist is tried.
/// Not part of the ordinary run: it uses the network. The transport
/// program is named by the environment variable FLY_MAILBOX_EXE.
#[test]
#[ignore = "bootstraps Tor over the network; needs FLY_MAILBOX_EXE"]
fn live_the_host_runs_the_real_transport() -> TestResult {
    let program = std::env::var("FLY_MAILBOX_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_MAILBOX_EXE names the transport program")))?;
    let t = Temp::new("live")?;
    let mut command = Command::new(HOST_TEST);
    command
        .arg("--profile")
        .arg(t.0.join("p"))
        .arg("--guard-dir")
        .arg(t.0.join("p-guard"))
        .arg("--transport")
        .arg(&program)
        .arg("--relay")
        .arg("wss://no-such-relay.invalid");
    let mut h = Proc::spawn(command)?;
    create(&mut h, "pw", &[5 * GRIN])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    let ready = |h: &mut Proc, what: &str| -> TestResult {
        let began = Instant::now();
        loop {
            let st = h.status()?;
            match st.get_or_null("transport").get_or_null("phase").as_str().checked()? {
                "ready" => break,
                "down" => return Err(TestFailure::new(format_args!("{what}: transport down: {}", st.get_or_null("transport").get_or_null("error")))),
                _ => {}
            }
            assert!(began.elapsed() < Duration::from_secs(240), "{what}: not ready in four minutes");
            std::thread::sleep(Duration::from_millis(250));
        }
        println!("{what}: transport ready in {:.1} s", began.elapsed().as_secs_f32());
        Ok(())
    };
    let began = Instant::now();
    h.ok("paycore.identity.create", json!({}))?;
    println!("identity created in {:.1} s", began.elapsed().as_secs_f32());
    ready(&mut h, "first start")?;
    let starts = h.status()?.get_or_null("transport").get_or_null("starts").clone();
    h.ok("paycore.contacts.set", json!({"key": SOMEBODY, "name": "somebody"}))?;
    assert_eq!(h.phase()?, "ready");
    assert_eq!((*h.status()?.get_or_null("transport").get_or_null("starts")), starts);

    // sealed by the real transport, without any relay
    let began = Instant::now();
    let p = h.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": SOMEBODY}))?;
    println!("payment sealed in {:.1} s", began.elapsed().as_secs_f32());
    assert_eq!((*h.ok("paycore.balance", json!({}))?.get_or_null("reserved")), (5 * GRIN).to_string());
    // the worker tries to publish it by itself
    let began = Instant::now();
    let mut outcome = Value::Null;
    while outcome.is_null() {
        assert!(began.elapsed() < Duration::from_secs(180), "no publication attempt was reported");
        std::thread::sleep(Duration::from_millis(250));
        outcome = h
            .events
            .lock()
            .checked()?
            .iter()
            .find(|e| (*e.get_or_null("params").get_or_null("source")) == "published" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op")))
            .map(|e| e.get_or_null("params").get_or_null("event").get_or_null("delivery").clone())
            .unwrap_or(Value::Null);
    }
    println!(
        "publication to a relay that does not exist: {outcome} after {:.1} s",
        began.elapsed().as_secs_f32()
    );
    assert_ne!(outcome, "relay_accepted");
    assert_eq!((*h.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "prepared");

    let began = Instant::now();
    h.ok("host.lock", json!({}))?;
    println!("locked in {:.1} s", began.elapsed().as_secs_f32());
    assert_eq!(h.phase()?, "none");
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

/// A payment between two hosts over a real relay, through Tor: sealed,
/// published, answered by the other wallet, the answer held, and signed on
/// confirmation. The wallets are throw-away ones on the test chain; what
/// reaches the relay is two sealed messages. Not part of the ordinary run:
/// FLY_MAILBOX_EXE names the transport program, FLY_RELAY the relay.
#[test]
#[ignore = "publishes to a real relay through Tor; needs FLY_MAILBOX_EXE and FLY_RELAY"]
fn live_a_payment_crosses_a_real_relay() -> TestResult {
    let program = std::env::var("FLY_MAILBOX_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_MAILBOX_EXE names the transport program")))?;
    let relay = std::env::var("FLY_RELAY").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_RELAY names the relay")))?;
    println!("relay: {relay}");
    let t = Temp::new("relay")?;
    let start = |name: &str| {
        let mut command = Command::new(HOST_TEST);
        command
            .arg("--profile")
            .arg(t.0.join(name))
            .arg("--guard-dir")
            .arg(t.0.join(format!("{name}-guard")))
            .arg("--transport")
            .arg(&program)
            .arg("--relay")
            .arg(&relay);
        Proc::spawn(command)
    };
    let (mut a, mut b) = (start("a")?, start("b")?);
    create(&mut a, "pw a", &[5 * GRIN])?;
    create(&mut b, "pw b", &[])?;
    a.ok("host.unlock", json!({"password": "pw a"}))?;
    b.ok("host.unlock", json!({"password": "pw b"}))?;
    let ready = |a: &mut Proc, b: &mut Proc, what: &str| -> TestResult {
        let began = Instant::now();
        loop {
            let (sa, sb) = (a.status()?, b.status()?);
            let phases = [&sa, &sb].into_iter().map(|s| s.get_or_null("transport").get_or_null("phase").as_str().checked()).collect::<TestResult<Vec<_>>>()?;
            for s in [&sa, &sb] {
                assert_ne!((*(*s.get_or_null("transport")).get_or_null("phase")), "down", "{what}: {}", (*(*s.get_or_null("transport")).get_or_null("error")));
            }
            if phases.iter().all(|p| *p == "ready") {
                break;
            }
            assert!(began.elapsed() < Duration::from_secs(300), "{what}: not ready in five minutes");
            std::thread::sleep(Duration::from_millis(250));
        }
        println!("{what}: both transports ready in {:.1} s", began.elapsed().as_secs_f32());
        Ok(())
    };
    let ida = a.ok("paycore.identity.create", json!({}))?;
    let idb = b.ok("paycore.identity.create", json!({}))?;
    ready(&mut a, &mut b, "first start")?;
    a.ok("paycore.contacts.set", json!({"key": (*idb.get_or_null("public")), "name": "b"}))?;
    b.ok("paycore.contacts.set", json!({"key": (*ida.get_or_null("public")), "name": "a"}))?;
    ready(&mut a, &mut b, "second start")?;
    b.ok("paycore.receive.set_auto", json!({"on": true}))?;

    let began = Instant::now();
    let p = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": (*idb.get_or_null("public"))}))?;
    println!("payment sealed in {:.1} s", began.elapsed().as_secs_f32());
    // what each side reports while the payment travels, each report once
    let mut told = (0, 0);
    let report = |who: &str, p: &Proc, seen: &mut usize| -> TestResult {
        let events = p.events.lock().checked()?;
        for e in events.iter().skip(*seen) {
            let (source, event) = (&(*e.get_or_null("params").get_or_null("source")), &(*e.get_or_null("params").get_or_null("event")));
            println!(
                "{:6.1} s  {who}: {} {} {}",
                began.elapsed().as_secs_f32(),
                source.as_str().unwrap_or("?"),
                (*event.get_or_null("kind")).as_str().unwrap_or(""),
                (*event.get_or_null("delivery")).as_str().unwrap_or("")
            );
        }
        *seen = events.len();
        Ok(())
    };
    let held = |a: &Proc| -> TestResult<bool> {
        Ok(a.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*e.get_or_null("params").get_or_null("event").get_or_null("kind")) == "reply_held" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op"))))
    };
    // and what each transport says is in its way, whenever that changes
    let mut said = (Value::Null, Value::Null);
    let tell = |who: &str, p: &mut Proc, last: &mut Value| -> TestResult {
        let now = p.status()?.get_or_null("transport").get_or_null("problem").clone();
        if now != *last {
            println!("{:6.1} s  {who}: the transport says: {now}", began.elapsed().as_secs_f32());
            *last = now;
        }
        Ok(())
    };
    while !held(&a)? {
        report("a", &a, &mut told.0)?;
        report("b", &b, &mut told.1)?;
        tell("a", &mut a, &mut said.0)?;
        tell("b", &mut b, &mut said.1)?;
        assert!(began.elapsed() < Duration::from_secs(600), "no answer came back in ten minutes");
        std::thread::sleep(Duration::from_millis(500));
    }
    report("a", &a, &mut told.0)?;
    report("b", &b, &mut told.1)?;
    println!("the answer came back in {:.1} s", began.elapsed().as_secs_f32());
    let st = a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("reply_held"))), (&json!("prepared"), &json!(true)));
    let fin = a.ok("paycore.send.finalize_held", json!({"op": (*p.get_or_null("op"))}))?;
    assert!((*fin.get_or_null("tx")).as_str().checked()?.len() > 100);
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "finalized");
    println!("payment over a real relay: finalized");

    let began = Instant::now();
    a.ok("host.lock", json!({}))?;
    b.ok("host.lock", json!({}))?;
    println!("both locked in {:.1} s", began.elapsed().as_secs_f32());
    assert_eq!((a.end()?.0, b.end()?.0), (0, 0));
    Ok(())
}

fn live_opt_in(name: &str) -> TestResult<bool> {
    match std::env::var_os(name) {
        None => Ok(false),
        Some(value) if value == "1" => Ok(true),
        Some(_) => Err(TestFailure::new(format_args!("set {name}=1 or leave it unset"))),
    }
}

// Keep the observer and its chain child inside the disposable lab. In
// particular, no phrase, logging override or payment-test options are inherited.
fn observer(t: &Temp, program: &str, peers: &[String]) -> TestResult<Proc> {
    let mut command = Command::new(HOST);
    command.current_dir(&t.0).env_clear()
        .arg("--profile").arg(t.0.join("p"))
        .arg("--guard-dir").arg(t.0.join("p-guard"))
        .arg("--chain").arg(std::path::absolute(program).checked()?);
    for name in ["PATH", "SystemRoot", "windir", "SystemDrive", "ComSpec", "PATHEXT"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for name in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "TMPDIR"] {
        command.env(name, &t.0);
    }
    for peer in peers {
        command.arg("--chain-peer").arg(peer);
    }
    Proc::spawn(command)
}

fn observer_password() -> TestResult<zeroize::Zeroizing<String>> {
    let mut bytes = zeroize::Zeroizing::new([0u8; 24]);
    getrandom::getrandom(bytes.as_mut()).checked()?;
    Ok(zeroize::Zeroizing::new(hex::encode(bytes.as_slice())))
}

fn empty_balance(balance: &Value) -> TestResult {
    for field in ["spendable", "immature", "reserved", "kept"] {
        if balance.get_or_null(field) != "0" {
            return Err(TestFailure::new(format_args!("expected an empty {field} balance")));
        }
    }
    Ok(())
}

fn observe_direct(h: &mut Proc) -> TestResult {
    let route = h.ok("host.connection", json!({"action":"direct", "consent":true}))?;
    assert_eq!(route.get_or_null("way"), "direct");
    assert!(route.get_or_null("direct_consent").as_u64().is_some_and(|at| at > 0));
    Ok(())
}

// Route selection and the first status event travel on different queues.
// Only the pre-launch report can survive the selection acknowledgement.
fn waiting_for_first_route(report: &Value, elapsed: Duration) -> bool {
    elapsed < Duration::from_secs(5)
        && report.get_or_null("phase") == "down"
        && report.get_or_null("starts") == 0
        && report.get_or_null("error") == "a network connection has not been selected"
}

#[test]
fn only_the_initial_unselected_route_is_transient() {
    let mut report = json!({
        "phase":"down", "starts":0, "error":"a network connection has not been selected"
    });
    assert!(waiting_for_first_route(&report, Duration::ZERO));
    assert!(!waiting_for_first_route(&report, Duration::from_secs(5)));
    report["starts"] = json!(1);
    assert!(!waiting_for_first_route(&report, Duration::ZERO));
    report["starts"] = json!(0);
    report["error"] = json!("could not start chain");
    assert!(!waiting_for_first_route(&report, Duration::ZERO));
}

// Use the wallet's decision, including the selected tip, trusted clock and
// completed output search. A ready chain process alone does not establish it.
fn wait_for_empty_tip(h: &mut Proc, began: Instant, limit: Duration) -> TestResult {
    let mut saw_tip = false;
    let mut shown = Instant::now();
    loop {
        if began.elapsed() >= limit {
            return Err(TestFailure::new("wallet did not reach a verified tip in time"));
        }
        let status = h.status()?;
        let report = status.get_or_null("chain");
        let phase = report.get_or_null("phase").as_str().checked()?;
        if waiting_for_first_route(report, began.elapsed()) {
            println!("waiting for first route acknowledgement");
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        if phase == "down" {
            return Err(TestFailure::new("chain process is down"));
        }
        let chain = h.ok("paycore.chain.status", json!({}))?;
        let wallet = h.ok("paycore.wallet.chain_status", json!({}))?;
        let selected = chain.get("selected_height").and_then(Value::as_u64);
        let height = wallet.get("tip_height").and_then(Value::as_u64);
        let balance = wallet.get_or_null("balance");
        let at_tip = phase == "ready" && chain.get_or_null("state") == "at_tip"
            && selected.is_some_and(|tip| tip > 0)
            && chain.get_or_null("rangeproofs_authenticated") == true
            && chain.get_or_null("confirmed_time").is_u64();
        if at_tip && !saw_tip {
            saw_tip = true;
            println!("chain selected a verified tip in {:.1}s", began.elapsed().as_secs_f32());
        }
        if at_tip && height == selected
            && wallet.get_or_null("state") == "at_tip"
            && wallet.get_or_null("selected_height").as_u64() == selected
            && wallet.pointer("/verified_cursor/0").and_then(Value::as_u64) == selected
            && wallet.get_or_null("confirmed_time").is_u64()
            && wallet.get("signing_wait") == Some(&Value::Null)
            && balance.get_or_null("current") == true
            && balance.get_or_null("incomplete") == false
        {
            assert_eq!(chain.get_or_null("k_conf"), 10);
            assert!(balance.get_or_null("as_of_height").as_u64() == height);
            empty_balance(balance)?;
            assert!(began.elapsed() < limit, "late verified status");
            println!("wallet verified in {:.1}s", began.elapsed().as_secs_f32());
            return Ok(());
        }
        if shown.elapsed() >= Duration::from_secs(10) {
            println!("waiting for verified wallet, {:.1}s", began.elapsed().as_secs_f32());
            shown = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Testnet by default, with Tor unless FLY_CHAIN_DIRECT=1 grants direct access.
/// FLY_CHAIN_NETWORK=main requires that explicit opt-in and a fresh lab.
/// The host with the real chain program: the chain
/// process verifies headers, collects the state and applies the blocks,
/// and the wallet follows it block by block to the tip. Not part of the
/// ordinary run: it uses the network. The chain program is named by the
/// environment variable FLY_CHAIN_EXE. If FLY_CHAIN_SEED_DIR names a
/// directory with the files of an earlier run of that program, they are
/// put into the chain process's own directory first: the program trusts
/// none of them and checks each again, and it saves the downloading.
#[test]
#[ignore = "connects to Grin nodes; needs FLY_CHAIN_EXE, Mainnet requires FLY_CHAIN_DIRECT=1"]
fn live_the_host_follows_the_real_chain() -> TestResult {
    let program = std::env::var("FLY_CHAIN_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_CHAIN_EXE names the chain program")))?;
    let seed = std::env::var_os("FLY_CHAIN_SEED_DIR").map(PathBuf::from);
    let direct = live_opt_in("FLY_CHAIN_DIRECT")?;
    let network = std::env::var("FLY_CHAIN_NETWORK").unwrap_or_else(|_| "test".to_owned());
    match network.as_str() {
        "test" => {}
        "main" if direct && seed.is_none() => {}
        _ => return Err(TestFailure::new("use test or explicitly opt in to direct Mainnet without a seed directory")),
    }
    let t = Temp::new("livechain")?;
    let start = |t: &Temp| observer(t, &program, &[]);
    let password = observer_password()?;
    let mut h = start(&t)?;
    h.ok("host.profile.create", json!({"password":password.as_str(), "network":network}))?;
    let mut began = Instant::now();
    h.ok("host.unlock", json!({"password":password.as_str()}))?;
    if direct {
        observe_direct(&mut h)?;
    } else {
        let route = h.ok("host.connection", json!({"action":"tor","way":"tor","bridges":"","sync_over_tor":true}))?;
        assert_eq!(route.get_or_null("sync_over_tor"), true);
    }
    if let Some(seed) = seed.filter(|dir| dir.join("headers.dat").exists()) {
        // the chain process's directory exists once the profile was opened;
        // stop everything, put the files there, start again
        wait_for("the chain directory", || has_chain_directory(&t.0.join("p")))?;
        let (code, _) = h.end()?;
        assert_eq!(code, 0, "the host ended in order");
        // the chain process ends when the host does, and lets go of its files
        std::thread::sleep(Duration::from_secs(3));
        let dir = only_dir(&t.0.join("p"), "chain-")?;
        let mut copied = 0u64;
        for name in ["headers.dat", "state.dat", "blocks.dat"] {
            if seed.join(name).exists() {
                copied += std::fs::copy(seed.join(name), dir.join(name)).checked()?;
            }
        }
        println!("files of an earlier run put in place: {copied} bytes");
        h = start(&t)?;
        began = Instant::now();
        h.ok("host.unlock", json!({"password":password.as_str()}))?;
    }
    wait_for_empty_tip(&mut h, began, Duration::from_secs(60 * 60))?;
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

/// Restore on a real network and run the search for old outputs to its end.
/// FLY_RESTORE_EMPTY=1 with FLY_CHAIN_DIRECT=1 generates a disposable phrase
/// locally. It cannot be combined with a supplied phrase or a seeded chain.
/// Otherwise the phrase is read from the environment
/// variable FLY_RESTORE_PHRASE and is given to the host and to nothing
/// else: it is not printed, not in any message of this test, and the
/// profile made around it - sealed with a random password - is deleted
/// when the test ends. FLY_RESTORE_NETWORK is `test` (the default) or
/// `main`; FLY_CHAIN_EXE and FLY_CHAIN_SEED_DIR as in the test above.
/// FLY_CHAIN_PEERS, if set, names the nodes to use, separated by commas:
/// only they are asked then, not the seed names of the network.
#[test]
#[ignore = "needs FLY_CHAIN_EXE and either FLY_RESTORE_PHRASE or explicit empty direct restore"]
fn live_a_restored_wallet_finds_its_outputs() -> TestResult {
    let program = std::env::var("FLY_CHAIN_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_CHAIN_EXE names the chain program")))?;
    let seed_dir = std::env::var_os("FLY_CHAIN_SEED_DIR").map(PathBuf::from);
    let network = std::env::var("FLY_RESTORE_NETWORK").unwrap_or_else(|_| "test".to_string());
    assert!(network == "test" || network == "main", "FLY_RESTORE_NETWORK is test or main");
    let empty = live_opt_in("FLY_RESTORE_EMPTY")?;
    let phrase = if empty {
        if !live_opt_in("FLY_CHAIN_DIRECT")? || seed_dir.is_some() || std::env::var_os("FLY_RESTORE_PHRASE").is_some() {
            return Err(TestFailure::new("empty restore requires direct opt-in, no supplied phrase and no chain seed"));
        }
        let mut entropy = zeroize::Zeroizing::new([0u8; 32]);
        getrandom::getrandom(entropy.as_mut()).checked()?;
        zeroize::Zeroizing::new(grin_keychain::mnemonic::from_entropy(entropy.as_slice())
            .map_err(|_| TestFailure::new("could not generate a disposable phrase"))?)
    } else {
        zeroize::Zeroizing::new(std::env::var("FLY_RESTORE_PHRASE")
            .map_err(|_| TestFailure::new("FLY_RESTORE_PHRASE must be set for this live test"))?)
    };
    let password = observer_password()?;

    let peers: Vec<String> = std::env::var("FLY_CHAIN_PEERS")
        .map(|list| list.split(',').map(|peer| peer.trim().to_string()).filter(|peer| !peer.is_empty()).collect())
        .unwrap_or_default();
    let t = Temp::new("liverestore")?;
    let start = |t: &Temp| observer(t, &program, &peers);
    let mut h = start(&t)?;
    // no part of the request or of the answer is printed
    let restore_started = Instant::now();
    let restored = h.call("host.profile.restore", json!({"password": password.as_str(), "network": network, "mnemonic": phrase.as_str()}))?;
    drop(phrase);
    if restored.is_err() {
        return Err(TestFailure::new("recovery refused"));
    }
    let mut began = Instant::now();
    h.ok("host.unlock", json!({"password": password.as_str()}))?;
    observe_direct(&mut h)?;
    assert_eq!((*h.ok("paycore.search.status", json!({}))?.get_or_null("state")), "reading", "a restored profile searches");
    if let Some(seed) = seed_dir.filter(|dir| dir.join("headers.dat").exists()) {
        wait_for("the chain directory", || has_chain_directory(&t.0.join("p")))?;
        let (code, _) = h.end()?;
        assert_eq!(code, 0, "the host ended in order");
        std::thread::sleep(Duration::from_secs(3));
        let dir = only_dir(&t.0.join("p"), "chain-")?;
        let mut copied = 0u64;
        for name in ["headers.dat", "state.dat", "blocks.dat"] {
            if seed.join(name).exists() {
                copied += std::fs::copy(seed.join(name), dir.join(name)).checked()?;
            }
        }
        println!("files of an earlier run put in place: {copied} bytes");
        h = start(&t)?;
        began = Instant::now();
        h.ok("host.unlock", json!({"password": password.as_str()}))?;
    }

    let limit = if empty && network == "main" {
        Duration::from_secs(15 * 60).saturating_sub(began.duration_since(restore_started))
    } else {
        Duration::from_secs(3 * 3600)
    };
    let (mut shown, mut last) = (Instant::now(), String::new());
    // Where the time went, as the wallet process counts it: once when the
    // first piece has been read (everything before it is headers, state
    // and blocks) and once at the end. Counts and milliseconds only.
    let mut reading = false;
    let done = loop {
        assert!(began.elapsed() < limit, "the search did not finish before the deadline");
        let st = h.status()?;
        assert_ne!(st.get_or_null("chain").get_or_null("phase"), "down", "the chain process is down");
        let search = h.ok("paycore.search.status", json!({}))?;
        if (*search.get_or_null("state")) == "done" {
            break search;
        }
        if !reading && search.get_or_null("next").as_u64().is_some_and(|next| next > 0) {
            reading = true;
            println!("TIMING at {:.1} s, the first pieces read: {}", began.elapsed().as_secs_f32(), h.ok("paycore.chain.timing", json!({}))?);
        }
        let now = format!(
            "search: piece {} of {}",
            (*search.get_or_null("next")),
            (*search.get_or_null("pieces")),
        );
        if now != last && shown.elapsed() > Duration::from_secs(10) {
            println!("{:7.1}s {now}", began.elapsed().as_secs_f32());
            shown = Instant::now();
        }
        last = now;
        std::thread::sleep(Duration::from_millis(500));
    };
    println!("TIMING at {:.1} s, the search over: {}", began.elapsed().as_secs_f32(), h.ok("paycore.chain.timing", json!({}))?);
    assert!(done.get_or_null("gone") == 0, "a new journal had nothing to lose");
    let found = done.get_or_null("found").as_u64().checked()?;
    if empty {
        assert!(found == 0, "unexpected recovery match");
        assert!(done.get_or_null("pieces").as_u64().is_some_and(|pieces| pieces > 0));
        assert!(done.get("next") == Some(&Value::Null));
        wait_for_empty_tip(&mut h, began, limit)?;
        println!("restore to verified in {:.1}s", restore_started.elapsed().as_secs_f32());
    }
    let balance = h.ok("paycore.balance", json!({}))?;
    for field in ["spendable", "immature", "reserved"] {
        balance.get_or_null(field).as_str().checked()?.parse::<u64>().checked()?;
    }
    // what was found stays: locked and opened again, the same
    h.ok("host.lock", json!({}))?;
    h.ok("host.unlock", json!({"password": password.as_str()}))?;
    assert!(h.ok("paycore.search.status", json!({}))? == done, "search changed after unlock");
    let reopened = h.ok("paycore.balance", json!({}))?;
    if empty {
        // Selection may be pending again, the saved amounts must not change.
        empty_balance(&balance)?;
        empty_balance(&reopened)?;
    } else {
        assert!(reopened == balance, "balance changed after unlock");
    }
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

/// A payment between two wallets on a real network, from the phrase of a
/// funded wallet to a wallet made here, until it is in a block. Not part
/// of the ordinary run.
///
/// One computer, and a node takes one connection from an address: the two
/// hosts never run a chain process at the same time. The payer is
/// restored and finds its funds; it prepares the payment and is stopped.
/// The payee is made, put on the chain with a copy of the payer's chain
/// files, answers the payment and is stopped. The payer is started again
/// and signs; from there on nothing is asked of it: its handler hands the
/// transaction to the chain program, which sends it to one node as a stem
/// transaction, and the test waits until the wallet sees its kernel in a
/// block. Then the payee is started and must see the money.
///
/// FLY_RESTORE_PHRASE, FLY_RESTORE_NETWORK, FLY_CHAIN_EXE and
/// FLY_CHAIN_PEERS as in the test above; FLY_PAY_AMOUNT is the amount in
/// nanogrin (a tenth of a grin if not set). FLY_CHAIN_SEED_DIR, if it
/// holds chain files of an earlier run, saves collecting the state anew;
/// FLY_CHAIN_KEEP_DIR is where this run leaves its own for the next. The phrase is given to the
/// host and to nothing else. Amounts are on lines that begin with
/// `BALANCE` or `PAYMENT`.
#[test]
#[ignore = "connects to Grin nodes and SENDS A PAYMENT; needs FLY_CHAIN_EXE and FLY_RESTORE_PHRASE"]
fn live_a_payment_reaches_a_block() -> TestResult {
    let program = std::env::var("FLY_CHAIN_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_CHAIN_EXE names the chain program")))?;
    let network = std::env::var("FLY_RESTORE_NETWORK").unwrap_or_else(|_| "test".to_string());
    assert!(network == "test" || network == "main", "FLY_RESTORE_NETWORK is test or main");
    let Ok(phrase) = std::env::var("FLY_RESTORE_PHRASE") else {
        return Err(TestFailure::new("FLY_RESTORE_PHRASE must be set for this live test"));
    };
    let phrase = zeroize::Zeroizing::new(phrase);
    let amount: u64 = std::env::var("FLY_PAY_AMOUNT").ok().and_then(|a| a.parse().ok()).unwrap_or(GRIN / 10);
    let peers: Vec<String> = std::env::var("FLY_CHAIN_PEERS")
        .map(|list| list.split(',').map(|peer| peer.trim().to_string()).filter(|peer| !peer.is_empty()).collect())
        .unwrap_or_default();
    let password = |tag: u8| -> TestResult<String> {
        let mut random = [tag; 24];
        getrandom::getrandom(&mut random).checked()?;
        Ok(random.iter().map(|b| format!("{b:02x}")).collect())
    };
    let (pass_a, pass_b) = (password(1)?, password(2)?);
    let (ta, tb) = (Temp::new("livepayer")?, Temp::new("livepayee")?);
    let start = |t: &Temp| {
        let mut command = Command::new(HOST);
        command.arg("--profile").arg(t.0.join("p")).arg("--guard-dir").arg(t.0.join("p-guard")).arg("--chain").arg(&program);
        for peer in peers.iter() {
            command.arg("--chain-peer").arg(peer);
        }
        // the phrase is not for the processes started here
        command.env_remove("FLY_RESTORE_PHRASE");
        Proc::spawn(command)
    };
    let began = Instant::now();
    let say = |what: &str| println!("{:7.1}s {what}", began.elapsed().as_secs_f32());
    // wait, telling now and then where things stand
    let until = |h: &mut Proc, what: &str, minutes: u64, ready: &mut dyn FnMut(&mut Proc) -> TestResult<bool>| -> TestResult {
        let (from, mut shown) = (Instant::now(), Instant::now());
        let max = minutes.checked_mul(60).checked()?;
        while !ready(h)? {
            assert!(from.elapsed() < Duration::from_secs(max), "{what}: not in {minutes} minutes");
            if shown.elapsed() > Duration::from_secs(30) {
                let st = h.status()?;
                println!("{:7.1}s waiting for {what}; wallet at {}; chain: {}", began.elapsed().as_secs_f32(), h.tip()?, (*(*st.get_or_null("chain")).get_or_null("problem")).as_str().unwrap_or(""));
                shown = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    };
    // The wallet has every block the chain program has when a round of
    // following ends with "nothing new". (`paycore.chain.status` says
    // "at_tip" only for a tip chosen by the acceptance rules, and the
    // chain program chooses none yet.)
    let at_tip = |h: &mut Proc| -> TestResult<bool> {
        Ok(h.call("paycore.chain.sync", json!({}))?
            .is_ok_and(|r| (*r.get_or_null("more")) == false && (*r.get_or_null("unknown")) == false && !r.get_or_null("tip_height").is_null()))
    };
    // the chain files of an earlier run, to begin from; and where to leave this run's
    let seed_dir = std::env::var("FLY_CHAIN_SEED_DIR").ok().map(std::path::PathBuf::from).filter(|dir| dir.join("headers.dat").exists());
    let keep_dir = std::env::var("FLY_CHAIN_KEEP_DIR").ok().map(std::path::PathBuf::from);
    let chain_files = ["headers.dat", "state.dat", "blocks.dat"];
    let spendable = |h: &mut Proc| -> TestResult<u64> { h.spendable()?.parse().checked() };

    // the payer: restored, and its funds found
    let mut a = start(&ta)?;
    let restored = a.call("host.profile.restore", json!({"password": pass_a, "network": network, "mnemonic": phrase.as_str()}))?;
    drop(phrase);
    if let Err(e) = restored {
        return Err(TestFailure::new(format_args!("recovery refused: {}", e.get_or_null("message").as_str().unwrap_or("?"))));
    }
    a.ok("host.unlock", json!({"password": pass_a}))?;
    if let Some(seed) = &seed_dir {
        wait_for("the payer's chain directory", || has_chain_directory(&ta.0.join("p")))?;
        assert_eq!(a.end()?.0, 0, "the host ended in order");
        std::thread::sleep(Duration::from_secs(3));
        let dir = only_dir(&ta.0.join("p"), "chain-")?;
        let mut copied = 0u64;
        for name in chain_files {
            if seed.join(name).exists() {
                copied += std::fs::copy(seed.join(name), dir.join(name)).checked()?;
            }
        }
        println!("files of an earlier run put in place: {copied} bytes");
        a = start(&ta)?;
        a.ok("host.unlock", json!({"password": pass_a}))?;
    }
    say("the payer is restored; it reads the chain and looks for its outputs");
    until(&mut a, "the payer's search", 180, &mut |h| Ok(h.ok("paycore.search.status", json!({}))?.get_or_null("state") == "done"))?;
    let had = spendable(&mut a)?;
    println!("BALANCE payer before: spendable={had} (nanogrin)");
    assert!(had > amount, "the payer has less than the payment");
    assert_eq!(a.end()?.0, 0, "the payer's host ended in order");
    std::thread::sleep(Duration::from_secs(3));
    if let Some(keep) = &keep_dir {
        // for the next run: it need not collect the state again
        let from = only_dir(&ta.0.join("p"), "chain-")?;
        if std::fs::create_dir_all(keep).is_ok() {
            for name in chain_files {
                let _ = std::fs::copy(from.join(name), keep.join(name));
            }
            println!("chain files kept for the next run: {}", keep.display());
        }
    }

    // the payee: made here, put on the chain with the payer's chain files
    let mut b = start(&tb)?;
    b.ok("host.profile.create", json!({"password": pass_b, "network": network}))?;
    b.ok("host.unlock", json!({"password": pass_b}))?;
    wait_for("the payee's chain directory", || has_chain_directory(&tb.0.join("p")))?;
    assert_eq!(b.end()?.0, 0);
    std::thread::sleep(Duration::from_secs(3));
    let (from, to) = (only_dir(&ta.0.join("p"), "chain-")?, only_dir(&tb.0.join("p"), "chain-")?);
    for name in chain_files {
        if from.join(name).exists() {
            std::fs::copy(from.join(name), to.join(name)).checked()?;
        }
    }
    let mut b = start(&tb)?;
    b.ok("host.unlock", json!({"password": pass_b}))?;
    until(&mut b, "the payee to be at the tip", 60, &mut |h| at_tip(h))?;
    // Keep the payer unlocked from the first Slatepack through finalization.
    let mut a = start(&ta)?;
    a.ok("host.unlock", json!({"password": pass_a}))?;
    until(&mut a, "the payer to be at the tip again", 60, &mut |h| at_tip(h))?;
    let prepared = a.ok("paycore.send.prepare", json!({"amount": amount.to_string()}))?;
    say("the payment is prepared");
    let answered = b.ok("paycore.receive.draft", json!({"slate": (*prepared.get_or_null("slate"))}))?;
    say("the payee has answered");
    assert_eq!(b.end()?.0, 0, "the payee's host ended in order");
    std::thread::sleep(Duration::from_secs(3));

    // the payer signs; the rest is its handler's and the chain program's
    a.ok("paycore.send.finalize", json!({"op": (*prepared.get_or_null("op")), "slate": (*answered.get_or_null("slate"))}))?;
    let signed = Instant::now();
    say("the payment is signed; from here on nobody asks the wallet to send it");
    let mut told = String::new();
    until(&mut a, "the payment to be in a block", 60, &mut |h| {
        let st = h.ok("paycore.send.status", json!({"op": prepared.get_or_null("op")}))?;
        let now = format!("state={} broadcasts={}", (*st.get_or_null("state")).as_str().unwrap_or("?"), (*st.get_or_null("broadcasts")));
        if now != told {
            println!("{:7.1}s PAYMENT {now} ({:.0} s after it was signed)", began.elapsed().as_secs_f32(), signed.elapsed().as_secs_f32());
            told = now;
        }
        Ok(st.get_or_null("state") == "confirmed")
    })?;
    println!("PAYMENT amount={amount} in a block {:.0} s after it was signed; wallet at {}", signed.elapsed().as_secs_f32(), a.tip()?);
    let left = spendable(&mut a)?;
    let balance = a.ok("paycore.balance", json!({}))?;
    println!("BALANCE payer after: spendable={left} immature={} reserved={} (nanogrin)", (*balance.get_or_null("immature")), (*balance.get_or_null("reserved")));
    assert!(left < had, "the payer paid");
    assert_eq!(a.end()?.0, 0);
    std::thread::sleep(Duration::from_secs(3));

    // the payee sees the money in the block
    let mut b = start(&tb)?;
    b.ok("host.unlock", json!({"password": pass_b}))?;
    until(&mut b, "the payee's money", 60, &mut |h| Ok(spendable(h)? == amount))?;
    println!("BALANCE payee: spendable={} (nanogrin)", spendable(&mut b)?);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}
