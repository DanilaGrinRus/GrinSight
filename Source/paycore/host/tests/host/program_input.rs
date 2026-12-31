use super::*;

#[test]
fn product_creation_accepts_a_short_password_only_after_explicit_approval() -> TestResult {
    let t = Temp::new("product-short-password")?;
    let mut host = Proc::start(HOST, &t.0, "p", None)?;
    assert_eq!(host.kind("host.profile.create", json!({"password": "x", "network": "test"}))?, "new_password_too_short");
    assert_eq!((*host.status()?.get_or_null("profile")), "none");
    host.ok("host.profile.create", json!({"password": "x", "network": "test", "allow_short_password": true}))?;
    host.ok("host.unlock", json!({"password": "x"}))?;
    assert_eq!((*host.status()?.get_or_null("short_password")), true);
    assert_eq!(host.end()?, (0, String::new()));
    Ok(())
}

#[test]
fn product_restore_accepts_a_short_password_only_after_explicit_approval() -> TestResult {
    let t = Temp::new("product-restore-short-password")?;
    let mut host = Proc::start(HOST, &t.0, "p", None)?;
    let phrase = grin_keychain::mnemonic::from_entropy(&[0u8; 32]).checked()?;
    let default = json!({"password": "x", "network": "test", "mnemonic": &phrase});
    assert_eq!(host.kind("host.profile.restore", default)?, "new_password_too_short");
    assert_eq!((*host.status()?.get_or_null("profile")), "none");

    host.ok("host.profile.restore", json!({
        "password": "x", "network": "test", "mnemonic": &phrase, "allow_short_password": true,
    }))?;
    host.ok("host.unlock", json!({"password": "x"}))?;
    assert_eq!((*host.status()?.get_or_null("short_password")), true);
    assert_eq!(host.kind("host.profile.change_password", json!({
        "password": "x", "new_password": "y", "allow_short_password": true,
    }))?, "new_password_too_short");
    assert_eq!(host.end()?, (0, String::new()));
    Ok(())
}

/// The month of the words is a month of the network's life, and the wallet
/// says afterwards from where it searches.
#[test]
fn a_restore_may_name_the_month_of_the_words() -> TestResult {
    let t = Temp::new("product-restore-born")?;
    let mut host = Proc::start(HOST, &t.0, "p", None)?;
    let phrase = grin_keychain::mnemonic::from_entropy(&[0u8; 32]).checked()?;
    let with = |born: Value| json!({"password": "a long password", "network": "main", "mnemonic": &phrase, "born": born});
    for wrong in [json!(202500), json!(202513), json!(201812), json!(2025), json!(209901), json!(0), json!("202503")] {
        assert_eq!(host.kind("host.profile.restore", with(wrong.clone()))?, "invalid_params", "{wrong}");
        assert_eq!((*host.status()?.get_or_null("profile")), "none");
    }
    host.ok("host.profile.restore", with(json!(202503)))?;
    host.ok("host.unlock", json!({"password": "a long password"}))?;
    let search = host.ok("paycore.search.status", json!({}))?;
    assert_eq!((search.get_or_null("state"), search.get_or_null("from_month")), (&json!("reading"), &json!(202502)));
    assert_eq!(search.get_or_null("empty"), &json!(true));
    // everything after all
    let search = host.ok("paycore.search.start", json!({}))?;
    assert_eq!(search.get_or_null("from_month"), &Value::Null);
    assert_eq!(host.end()?, (0, String::new()));
    Ok(())
}

/// Lines that are not requests get an error and do no harm; the product
/// program has no test chain and no test network; a wrong start is refused.
#[test]
fn the_product_program_and_bad_input() -> TestResult {
    let t = Temp::new("product")?;
    let mut h = Proc::start(HOST, &t.0, "p", None)?;
    for (line, kind) in [
        ("this is not json", "parse_error"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.status\"", "parse_error"),
        ("[]", "invalid_request"),
        ("{}", "invalid_request"),
        ("{\"id\":1,\"method\":\"host.status\"}", "invalid_request"),
        ("{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"host.status\"}", "invalid_request"),
        ("{\"jsonrpc\":\"2.0\",\"id\":[1],\"method\":\"host.status\"}", "invalid_request"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":7}", "invalid_request"),
        // two methods in one request: neither is run
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.status\",\"method\":\"host.lock\"}", "invalid_request"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.nothing\"}", "method_not_found"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.unlock\",\"params\":[1]}", "invalid_params"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.unlock\",\"params\":{\"password\":5}}", "invalid_params"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"paycore.info\"}", "locked"),
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"anything.else\"}", "locked"),
    ] {
        let v = h.raw(line)?;
        assert_eq!((*(*v.get_or_null("error")).get_or_null("message")), kind, "{line}");
        assert!(v.get("result").is_none());
    }
    // a line longer than any request: refused, and the next one is read
    let long = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"host.status\",\"x\":\"{}\"}}", "a".repeat(300_000));
    let v = h.raw(&long)?;
    assert_eq!((&(*(*v.get_or_null("error")).get_or_null("message")), &(*(*(*v.get_or_null("error")).get_or_null("data")).get_or_null("reason"))), (&json!("invalid_request"), &json!("too large")));
    // empty lines are nothing
    h.stdin.as_mut().checked()?.write_all(b"\n   \n\r\n").checked()?;
    assert_eq!((*h.status()?.get_or_null("profile")), "none");
    assert_eq!((*h.status()?.get_or_null("api_version")), 1);

    // no test network and no test funds in the product
    assert_eq!(h.kind("host.profile.create", json!({"password": "product-test-password", "network": "automated"}))?, "invalid_params");
    let made = h.ok("host.profile.create", json!({"password": "product-test-password", "network": "test", "test": {"funds": ["5"]}}))?;
    assert_eq!((*made.get_or_null("mnemonic")).as_str().checked()?.split(' ').count(), 24);
    assert_eq!((*h.status()?.get_or_null("network")), "test");
    assert_eq!((*h.ok("host.unlock", json!({"password": "product-test-password"}))?.get_or_null("recovered")), false);
    assert_eq!((*h.ok("paycore.info", json!({}))?.get_or_null("tip_height")), Value::Null, "nothing was put on the chain");
    let b = h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone();
    assert_eq!((&(*b.get_or_null("spendable")), &(*b.get_or_null("immature"))), (&json!("0"), &json!("0")));
    assert_eq!(h.kind("paycore.chain.sync", json!({}))?, "no_chain", "the product has no chain of its own");
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("state")), "unknown");
    assert_eq!(h.end()?, (0, String::new()));
    // given a chain program, the product follows that and nothing else
    let chain = Chain::new(&t.0)?;
    let mut h = Proc::with_chain(HOST, &t.0, "p", None, &chain.peer()?)?;
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    assert_eq!(h.status()?.get_or_null("chain").get_or_null("starts"), 0);
    h.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    wait_for("the product to follow the chain", || Ok(h.tip()? == Chain::ANCHOR))?;
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("state")), "at_tip");
    let told = std::fs::read_to_string(only_dir(&t.0.join("p"), "chain-")?.join("told")).checked()?;
    assert!(told.starts_with("network=2\ngenesis=") && told.ends_with(&format!("\npeers={}\n", chain.peer()?)), "{told}");
    assert_eq!(h.end()?, (0, String::new()));
    // Legacy launch arguments cannot authorize the direct route.
    let mut command = host_command(HOST, &t.0, "p");
    command
        .arg("--chain")
        .arg(CHAIN)
        .arg("--chain-peer")
        .arg(chain.peer()?)
        .arg("--chain-direct-post");
    let mut h = Proc::spawn(command)?;
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    wait_for("the saved Tor route", || Ok(h.tip()? == Chain::ANCHOR))?;
    assert_eq!(h.status()?.get_or_null("direct_post"), false);
    assert_eq!(h.end()?, (0, String::new()));
    // K189: Tor switched off is passed on too, and only when it is
    assert!(!told.contains("tor_off"), "{told}");
    let no_tor = || -> TestResult<Command> {
        let mut command = host_command(HOST, &t.0, "p");
        command.arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?).arg("--chain-no-tor");
        Ok(command)
    };
    let mut h = Proc::spawn(no_tor()?)?;
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    assert_eq!(h.status()?.get_or_null("tor_off"), false);
    h.ok("host.connection", json!({"action":"direct","consent":true}))?;
    wait_for("the chain process told that Tor is off", || {
        Ok(std::fs::read_to_string(only_dir(&t.0.join("p"), "chain-")?.join("told")).is_ok_and(|told| told.ends_with("\ntor_off=1\n")))
    })?;
    assert_eq!(h.end()?, (0, String::new()));
    // K193: programs that need Tor may be named with it; they are not
    // started while Tor is off, and the switch is turned without a restart
    let mut command = no_tor()?;
    command.arg("--onion").arg(ONION);
    let mut h = Proc::spawn(command)?;
    assert_eq!((*h.status()?.get_or_null("tor_off")), true);
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    wait_for("the chain", || Ok(h.tip()? == Chain::ANCHOR))?;
    let onion = |h: &mut Proc| h.ok("paycore.onion.status", json!({}));
    assert_eq!((*onion(&mut h)?.get_or_null("problem")), "Tor is switched off");
    assert!(!chain.dir.join("tor").exists(), "the chain process was told at its start, not again");
    h.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    assert_eq!((*h.status()?.get_or_null("tor_off")), false);
    wait_for("the Tor process of the address", || Ok((*onion(&mut h)?.get_or_null("phase")) == "listening"))?;
    wait_for("the chain process restarted on Tor", || {
        Ok(std::fs::read_to_string(only_dir(&t.0.join("p"), "chain-")?.join("told"))
            .is_ok_and(|told| told.starts_with("network=") && !told.contains("\ntor_off")))
    })?;
    for bad in [json!({}), json!({"off": "yes"}), json!({"off": 1}), json!({"off": true})] {
        assert!(h.call("host.tor", bad.clone())?.is_err(), "{bad}");
    }
    assert_eq!((*h.status()?.get_or_null("tor_off")), false, "a refused turn leaves Tor active");
    assert_eq!(h.end()?, (0, String::new()));
    // without a chain program there is nothing to send without Tor
    let mut bare = Proc::start(HOST, &t.0, "p", None)?;
    assert!(bare.call("host.tor", json!({"off": true}))?.is_err());
    assert_eq!((*bare.status()?.get_or_null("tor_off")), false);
    assert_eq!(bare.end()?.0, 0);
    let alone = host_command(HOST, &t.0, "p").arg("--chain-no-tor").output().checked()?;
    assert!(String::from_utf8_lossy(&alone.stderr).contains("--chain-no-tor needs --chain"));
    // the profile file asks for real work to try a password
    let file: Value = serde_json::from_slice(&std::fs::read(t.0.join("p").join("profile.json")).checked()?).checked()?;
    assert_eq!((&(*file.get_or_null("kdf")), &(*file.get_or_null("log_n")), &(*file.get_or_null("network"))), (&json!("scrypt"), &json!(17), &json!("test")));
    // a profile made by a test program is not opened by the product
    let mut weak = Proc::start(HOST_TEST, &t.0, "weak", None)?;
    create(&mut weak, "pw", &[])?;
    assert_eq!(weak.end()?.0, 0);
    let mut h = Proc::start(HOST, &t.0, "weak", None)?;
    let e = h.call("host.unlock", json!({"password": "pw"}))?.checked_error()?;
    assert_eq!(
        (&(*e.get_or_null("message")), &(*(*e.get_or_null("data")).get_or_null("reason"))),
        (&json!("profile_damaged"), &json!("key derivation parameters")),
        "refused for the cheap key derivation, before the password is tried"
    );

    // wrong starts: an explanation on standard error, nothing else
    let bad: [&[&str]; 10] = [
        &[],
        &["--profile"],
        &["--profile", "x", "--profile", "y"],
        &["--profile", "x", "--password", "y"],
        &["--profile", "x", "--transport", "y"],
        &["--profile", "x", "--relay", "wss://relay.example"],
        &["--profile", "x", "--chain-peer", "node.example:3414"],
        &["--profile", "x", "--chain", "y", "--chain", "z"],
        &["--profile", "x", "--chain", "y", "--chain-peer"],
        &["--profile", "x", "--nostr-direct-chat"],
    ];
    for args in bad {
        let mut command = Command::new(HOST);
        command.current_dir(&t.0).args(args).arg("--guard-dir").arg(t.0.join("g"));
        if args.is_empty() {
            command = Command::new(HOST);
        }
        let (code, said) = Proc::spawn(command)?.end()?;
        assert_eq!(code, 2, "{args:?}");
        assert!(said.starts_with("fly-paycore-host: "), "{args:?}: {said}");
    }
    // the guard must not travel with the profile
    let mut command = Command::new(HOST);
    command.arg("--profile").arg(t.0.join("r")).arg("--guard-dir").arg(t.0.join("r").join("guard"));
    let (code, said) = Proc::spawn(command)?.end()?;
    assert_eq!((code, said.trim()), (2, "fly-paycore-host: the guard directory must lie outside the profile directory"));
    Ok(())
}

// A parameter name the host does not know is refused and named: a misspelt name is never taken as
// an absent parameter. Each request goes to a real host process.
#[test]
fn unknown_parameter_names_are_refused_and_named() -> TestResult {
    let password = "isolated misspelt parameter fixture";
    let refusal = |answer: Result<Value, Value>, name: &str| -> TestResult {
        let error = answer.err().ok_or_else(|| format!("{name} was taken"))?;
        assert_eq!(error.get_or_null("message"), "invalid_params", "{name}");
        assert_eq!(error.get_or_null("data").get_or_null("reason"), &json!(format!("unknown parameter: {name}")));
        Ok(())
    };
    // 1. the creation flow asks for the three-word check before the first unlock
    {
        let tmp = Temp::new("params-backup")?;
        let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
        refusal(host.call("host.profile.create", json!({"network":"test","password":password,"require_backup_confirmaton":true}))?,
            "require_backup_confirmaton")?;
        assert_eq!(host.status()?.get_or_null("profile"), "none", "a refused creation leaves no profile");
        host.ok("host.profile.create", json!({"network":"test","password":password,"require_backup_confirmation":true}))?;
        assert_eq!(host.ok("host.unlock", json!({"password":password}))?["words_due"], true);
    }
    let tmp = Temp::new("params-connection")?;
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let before = host.status()?.get_or_null("connection").clone();
    let rev = before.get_or_null("revision").clone();
    // 2. the setup choice "chain sync through Tor" sent with the Tor route
    for name in ["sync_over_Tor", "syncOverTor"] {
        let mut params = json!({"action":"tor","way":"tor","bridges":"","expected_revision":rev,"confirmed":true});
        params[name] = json!(true);
        refusal(host.call("host.connection", params)?, name)?;
    }
    // 3. the direct Nostr exception taken back
    refusal(host.call("host.connection", json!({"action":"checking","expected_revision":rev,"confirmed":true,"nostr_dirrect":false}))?,
        "nostr_dirrect")?;
    // 4. the stale-answer guard and the decline of automatic connection
    refusal(host.call("host.connection", json!({"action":"direct","consent":true,"expected_revison":777}))?, "expected_revison")?;
    refusal(host.call("host.connection", json!({"action":"direct","consent":true,"decline_automatc":true}))?, "decline_automatc")?;
    refusal(host.call("host.connection", json!({"action":"direct","concent":true}))?, "concent")?;
    // no method takes a name it does not know, and a name of another case is another name
    refusal(host.call("host.status", json!({"no_such_parameter":1}))?, "no_such_parameter")?;
    refusal(host.call("host.unlock", json!({"password":password,"Password":password}))?, "Password")?;
    refusal(host.call("host.lock", json!({"another":{"deep":[1,2,3]}}))?, "another")?;
    // the name is shown as a short plain word, never as the text that was sent
    let odd = host.call("host.status", json!({"a\"b\n<c>\u{202e}": 1}))?.err().ok_or("an odd name was taken")?;
    assert_eq!(odd.get_or_null("data").get_or_null("reason"), "unknown parameter: a?b??c??");
    let long = host.call("host.status", json!({("x".repeat(500)): 1}))?.err().ok_or("a long name was taken")?;
    assert_eq!(long.get_or_null("data").get_or_null("reason"), &json!(format!("unknown parameter: {}", "x".repeat(64))));
    // none of the refused requests changed the route, and the right names still work
    assert_eq!(host.status()?.get_or_null("connection"), &before);
    assert_eq!(host.kind("host.connection", json!({"action":"direct","consent":true,"expected_revision":777}))?, "connection_changed");
    host.ok("host.status", json!({}))?;
    host.ok("host.lock", Value::Null)?;
    Ok(())
}
