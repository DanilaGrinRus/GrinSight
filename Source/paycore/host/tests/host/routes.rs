use super::*;

#[test]
fn offline_addresses_are_available_from_the_process_after_unlock() -> TestResult {
    let tmp = Temp::new("other-coins-offline")?;
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    let password = "offline-other-coins-profile";
    let phrase = std::iter::repeat_n("abandon", 23)
        .chain(["art"])
        .collect::<Vec<_>>()
        .join(" ");
    host.ok("host.profile.restore", json!({"network":"test", "mnemonic":phrase, "password":password}))?;
    assert_eq!(host.kind("other_coins.addresses", json!({}))?, "locked");
    host.ok("host.unlock", json!({"password":password}))?;
    let before = host.status()?;
    let addresses = host.ok("other_coins.addresses", json!({}))?;
    assert_eq!(addresses, json!({
        "tron":"TEfhiqsW1SdN44DeHrAWVmbyr8ZbvChrtS",
        "solana":"3Cy3YNTFywCmxoxt8n7UH6hg6dLo5uACowX3CFceaSnx",
    }));
    let after = host.status()?;
    for status in [&before, &after] {
        assert_eq!(status.pointer("/chain/starts"), Some(&json!(0)));
        assert_eq!(status.pointer("/transport/starts"), Some(&json!(0)));
    }
    host.ok("host.lock", json!({}))?;
    assert_eq!(host.kind("other_coins.addresses", json!({}))?, "locked");
    host.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(host.ok("other_coins.addresses", json!({}))?, addresses);
    let (code, stderr) = host.end()?;
    assert_eq!(code, 0);
    assert!(stderr.is_empty());
    Ok(())
}

#[test]
fn product_routes_require_one_explicit_consent_and_refuse_a_stale_probe() -> TestResult {
    let tmp = Temp::new("unified-route")?;
    let prefs = tmp.0.join("nostr-route.json");
    std::fs::write(&prefs, r#"{"relay":"wss://one.example","direct_chat":true}"#).checked()?;
    let relay = tmp.relay()?;
    let mut args = Command::new(HOST);
    args.arg("--profile").arg(tmp.0.join("p"))
        .arg("--guard-dir").arg(tmp.0.join("p-guard"))
        .arg("--chain").arg(CHAIN).arg("--chain-no-tor").arg("--chain-direct-post")
        .arg("--transport").arg(STUB).arg("--relay").arg(&relay).arg("--nostr-direct-chat");
    let mut host = Proc::spawn(args)?;
    let mut other = Proc::start(HOST, &tmp.0, "p", Some(&relay))?;
    let status = host.status()?;
    assert_eq!(status.get_or_null("connection").get_or_null("way"), "pending");
    assert_eq!(status.get_or_null("tor_off"), true);
    assert_eq!(status.get_or_null("direct_post"), false);
    assert_eq!(status.get_or_null("transport").get_or_null("direct_chat"), false);
    assert!(host.call("host.tor", json!({"off": true}))?.is_err());
    assert!(host.call("host.connection", json!({"action": "direct", "consent": false}))?.is_err());
    assert_eq!(host.kind("host.connection", json!({"action":"direct", "consent":true}))?, "locked");
    let password = "isolated initial connection settings";
    host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;

    let tested = host.ok("host.connection", json!({
        "action": "tor", "way": "tor", "bridges": "", "network": "test",
        "checked": true, "expected_way": "pending", "expected_revision": 0,
    }))?;
    assert!(tested.get_or_null("checked").as_u64().is_some_and(|value| value > 0));
    let before_change = tested.get_or_null("revision").clone();
    assert_eq!(other.status()?.get_or_null("connection").get_or_null("way"), "tor");

    std::fs::write(&prefs, r#"{"relay":"wss://two.example","direct_chat":true}"#).checked()?;
    host.ok("host.nostr", json!({"enabled": true}))?;
    assert!(host.status()?.get_or_null("connection").get_or_null("checked").is_null());
    assert!(host.call("host.connection", json!({
        "action": "tor", "way": "tor", "bridges": "", "network": "test", "checked": true,
        "expected_way": "tor", "expected_revision": before_change,
    }))?.is_err());
    let direct = host.ok("host.connection", json!({"action":"direct", "consent":true}))?;
    assert_eq!(direct.get_or_null("way"), "direct");
    assert!(direct.get_or_null("direct_consent").as_u64().is_some_and(|value| value > 0));
    let status = host.status()?;
    assert_eq!(status.get_or_null("tor_off"), true);
    assert_eq!(status.get_or_null("direct_post"), true);
    assert_eq!(status.get_or_null("transport").get_or_null("direct_chat"), true);
    assert_eq!(status.get_or_null("transport").get_or_null("payments_without_tor"), true);
    assert_eq!(other.status()?.get_or_null("connection").get_or_null("way"), "direct");

    let tor = host.ok("host.connection", json!({
        "action":"tor", "way":"tor", "bridges":"", "expected_way":"direct",
    }))?;
    assert!(tor.get_or_null("direct_consent").is_null());
    assert_eq!(other.status()?.get_or_null("connection").get_or_null("way"), "tor");
    Ok(())
}

#[test]
fn setup_reopens_offline_and_keeps_the_chain_choice_across_activation() -> TestResult {
    let tmp = Temp::new("repeat-setup")?;
    let password = "network setup test fixture";
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    for initial in ["direct", "tor"] {
        if initial == "direct" {
            host.ok("host.connection", json!({"action":"direct","consent":true}))?;
        }
        host.ok("host.lock", json!({}))?;
        assert_eq!(host.kind("host.unlock", json!({"password":"wrong","setup_pending":true}))?, "wrong_password");
        assert_eq!(host.status()?.get_or_null("connection").get_or_null("way"), initial);
        host.ok("host.unlock", json!({"password":password,"setup_pending":true}))?;
        let before = host.status()?;
        assert_eq!(before.get_or_null("connection").get_or_null("way"), "pending");
        assert_eq!(before.get_or_null("connection").get_or_null("asked"), false);
        let rev = before.get_or_null("connection").get_or_null("revision");
        assert!(host.call("host.connection",json!({"action":"checking","temporary_sync":true,"consent":true,"sync_over_tor":true}))?.is_err());
        assert!(host.call("host.connection",json!({"action":"checking","nostr_direct":true,"expected_revision":rev}))?.is_err());
        let once = host.ok("host.connection",json!({"action":"checking","temporary_sync":true,"temporary_only":true,"consent":true,"sync_over_tor":true}))?;
        assert_eq!(once.get_or_null("sync_over_tor"), true);
        assert_eq!(once.get_or_null("temporary_sync"), true);
        let rev = once.get_or_null("revision");
        let choice = initial == "direct";
        let setup = host.ok("host.connection", json!({"action":"checking","sync_over_tor":choice,"expected_revision":rev,"confirmed":true,"nostr_direct":choice}))?;
        assert_eq!(setup.get_or_null("temporary_sync"), false);
        assert_eq!(setup.get_or_null("sync_over_tor"), choice);
        let applied = host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":"","checked":true}))?;
        assert_eq!(applied.get_or_null("sync_over_tor"), choice);
        drop(host);
        host = Proc::start(HOST, &tmp.0, "p", None)?;
        host.ok("host.unlock", json!({"password":password}))?;
        let reopened = host.status()?;
        let route = reopened.get_or_null("connection");
        assert_eq!(route.get_or_null("sync_over_tor"), choice);
        assert_eq!(route.get_or_null("nostr_direct"), choice);
        assert!(host.call("host.connection", json!({"action":"nostr_route","expected_revision":rev,"confirmed":true,"nostr_direct":true}))?.is_err());
        let back = host.ok("host.connection", json!({"action":"nostr_route","expected_revision":route.get_or_null("revision"),"nostr_direct":false}))?;
        assert_eq!(back.get_or_null("nostr_direct"), false);
        assert_eq!(back.get_or_null("sync_over_tor"), choice);
        assert_eq!(reopened.get_or_null("connection").get_or_null("way"), "tor");
    }
    Ok(())
}

#[test]
fn route_profiles_restore_after_restart_and_preserve_independent_exceptions() -> TestResult {
    let tmp = Temp::new("route-profiles")?;
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    let password = "local-route-fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let before = host.status()?;
    let rev = before.get_or_null("connection").get_or_null("revision");
    let selected = host.ok("host.connection", json!({"action":"checking","route_profile":2,
        "sync_over_tor":false,"nostr_direct":true,"confirmed":true,"expected_revision":rev}))?;
    assert_eq!(selected.get_or_null("route_profile"), 2);
    let mut state = host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":"","checked":true}))?;
    assert_eq!(state.get_or_null("route_profile"), 2);
    assert!(host.call("host.connection", json!({"action":"route_profile","route_profile":1,"confirmed":true,"expected_revision":rev}))?.is_err());
    for (profile, sync, direct) in [(0, false, true), (1, true, false), (2, false, true), (0, true, true)] {
        let revision = state.get_or_null("revision");
        let choice = json!({"action":"route_profile","route_profile":profile,"confirmed":true,"expected_revision":revision});
        state = host.ok("host.connection", choice)?;
        assert_eq!(state.get_or_null("sync_over_tor"), sync);
        assert_eq!(state.get_or_null("nostr_direct"), direct);
        assert_eq!(state.get_or_null("route_profile"), profile);
        if profile == 0 && !sync {
            state = host.ok("host.connection", json!({"action":"sync_over_tor","enabled":true,
                "confirmed":true,"expected_revision":state.get_or_null("revision")}))?;
        }
        drop(host);
        host = Proc::start(HOST, &tmp.0, "p", None)?;
        host.ok("host.unlock", json!({"password":password}))?;
        let reopened = host.ok("host.connection", json!({"action":"status"}))?;
        for key in ["way","route_profile","sync_over_tor","nostr_direct"] {
            assert_eq!(reopened.get_or_null(key), state.get_or_null(key));
        }
        state = reopened;
    }
    Ok(())
}

#[test]
fn service_form_is_revision_checked_and_persists_only_confirmed_choices() -> TestResult {
    let tmp = Temp::new("service-form")?;
    let open = || Proc::start(HOST, &tmp.0, "p", None);
    let mut host = open()?;
    let password = "local-route-form-fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let tor = host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":"","checked":true}))?;
    assert_eq!(host.ok("host.board.status", json!({}))?.get_or_null("enabled"), false);
    let mut form = json!({"action":"services","expected_revision":tor.get_or_null("revision"),
        "board_route":"tor","exchange_route":"off","sync_over_tor":true,"nostr_direct":false});
    assert!(host.call("host.connection", form.clone())?.is_err());
    form["confirmed"] = json!(true);
    let saved = host.ok("host.connection", form.clone())?;
    assert!(host.call("host.connection", form)?.is_err());
    assert_eq!(saved.get_or_null("board_route"), "tor");
    assert_eq!(saved.get_or_null("exchange_route"), "off");
    assert_eq!(saved.get_or_null("sync_over_tor"), true);
    assert_eq!(host.end()?.0, 0);
    let mut host = open()?;
    host.ok("host.unlock", json!({"password":password}))?;
    let state = host.ok("host.connection", json!({"action":"status"}))?;
    assert_eq!(state.get_or_null("board_route"), "tor");
    assert_eq!(state.get_or_null("exchange_route"), "off");
    assert_eq!(host.ok("host.board.status", json!({}))?.get_or_null("enabled"), true);
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

#[test]
fn individual_route_actions_are_scoped_revision_checked_and_persistent() -> TestResult {
    let tmp = Temp::new("individual-routes")?;
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    let password = "local-individual-route-fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let tor = host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":"","checked":true}))?;
    let private = host.ok("host.connection", json!({"action":"route_profile","route_profile":1,
        "confirmed":true,"expected_revision":tor.get_or_null("revision")}))?;
    let rev = private.get_or_null("revision");
    let mut choice = json!({"action":"board_route","enabled":true,"expected_revision":rev});
    assert!(host.call("host.connection", choice.clone())?.is_err());
    choice["confirmed"] = json!(true);
    let board = host.ok("host.connection", choice.clone())?;
    assert!(host.call("host.connection", choice)?.is_err());
    assert_eq!(board.get_or_null("route_profile"), 0);
    assert_eq!(board.get_or_null("board_wants_direct"), true);
    assert_eq!(board.get_or_null("exchange_forced_tor"), true);
    assert_eq!(board.get_or_null("glaux_paused"), false);
    assert_eq!(board.get_or_null("sync_over_tor"), true);
    assert_eq!(board.get_or_null("nostr_direct"), false);
    let at = board.get_or_null("revision");
    for unconfirmed in [
        json!({"action":"sync_over_tor","enabled":false,"expected_revision":at}),
        json!({"action":"sync_over_tor","enabled":false,"confirmed":true}),
        json!({"action":"sync_over_tor","enabled":true,"confirmed":false,"expected_revision":at}),
        json!({"action":"sync_over_tor","confirmed":true,"expected_revision":at}),
        json!({"action":"tor","way":"tor","bridges":"","sync_over_tor":false,"expected_revision":at}),
        json!({"action":"tor","way":"tor","bridges":"","sync_over_tor":false,"confirmed":true}),
    ] {
        assert_eq!(host.kind("host.connection", unconfirmed)?, "invalid_params");
    }
    assert_eq!(host.kind("host.connection", json!({"action":"sync_over_tor","enabled":false,
        "confirmed":true,"expected_revision":rev}))?, "connection_changed");
    let unchanged = host.ok("host.connection", json!({}))?;
    assert_eq!(unchanged.get_or_null("revision"), at);
    assert_eq!(unchanged.get_or_null("sync_over_tor"), true);
    let address = host.ok("host.connection", json!({"action":"route_profile","route_profile":2,
        "confirmed":true,"expected_revision":board.get_or_null("revision")}))?;
    let sync = host.ok("host.connection", json!({"action":"sync_over_tor","enabled":true,
        "confirmed":true,"expected_revision":address.get_or_null("revision")}))?;
    assert_eq!(sync.get_or_null("nostr_direct"), true);
    assert_eq!(sync.get_or_null("exchange_wants_direct"), true);
    host.ok("host.connection", json!({"action":"exchange_route","enabled":false,
        "confirmed":true,"expected_revision":sync.get_or_null("revision")}))?;
    drop(host);
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    host.ok("host.unlock", json!({"password":password}))?;
    let state = host.ok("host.connection", json!({"action":"status"}))?;
    assert_eq!(state.get_or_null("exchange_forced_tor"), true);
    assert_eq!(state.get_or_null("board_wants_direct"), true);
    assert_eq!(state.get_or_null("nostr_direct"), true);
    assert_eq!(state.get_or_null("sync_over_tor"), true);
    Ok(())
}

#[test]
#[ignore = "uses the real clock to cross the 120-second temporary sync deadline"]
fn direct_reader_advances_past_the_original_deadline_during_tor_setup() -> TestResult {
    let tmp = Temp::new("long-temporary-direct-sync")?;
    let mut chain = Chain::new(&tmp.0)?;
    let mut args = Command::new(HOST);
    args.arg("--profile").arg(tmp.0.join("p")).arg("--guard-dir").arg(tmp.0.join("p-guard"))
        .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?);
    let mut host = Proc::spawn(args)?;
    let password = "isolated long synchronization fixture";
    host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let grant = host.ok("host.connection", json!({
        "action":"checking", "temporary_sync":true, "consent":true, "sync_over_tor":false
    }))?;
    wait_for("initial direct read", || Ok(host.tip()? == Chain::ANCHOR))?;
    let processes = chain.processes()?;
    assert_eq!(processes.len(), 1);
    let start = std::time::Instant::now();
    for (fill, seconds) in [(2, 30), (3, 60), (4, 90), (5, 125)] {
        std::thread::sleep(std::time::Duration::from_secs(seconds).saturating_sub(start.elapsed()));
        let renewed = host.ok("host.connection", json!({
            "action":"renew_temporary_sync","expected_revision":grant.get_or_null("revision")
        }))?;
        assert_eq!(renewed.get_or_null("way"), "pending");
        let next = chain.mine(fill, BlockFacts::default())?;
        wait_for("new block during pending setup", || Ok(host.tip()? == next))?;
        assert_eq!(chain.processes()?, processes);
        assert_eq!(host.status()?.pointer("/transport/starts"), Some(&json!(0)));
        eprintln!("elapsed={}s height={next} chain_unchanged=true", start.elapsed().as_secs());
    }
    host.ok("host.lock", json!({}))?;
    wait_for("lock stops the reader", || Ok(chain.processes()?.is_empty()))?;
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

#[test]
fn temporary_direct_sync_starts_only_chain_and_is_revoked_on_stop_and_lock() -> TestResult {
    let tmp = Temp::new("temporary-direct-sync")?;
    let chain = Chain::new(&tmp.0)?;
    let relay = tmp.relay()?;
    let mut args = Command::new(HOST);
    args.arg("--profile").arg(tmp.0.join("p")).arg("--guard-dir").arg(tmp.0.join("p-guard"))
        .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?)
        .arg("--transport").arg(STUB).arg("--relay").arg(relay).arg("--onion").arg(ONION);
    let mut host = Proc::spawn(args)?;
    let password = "isolated temporary synchronization fixture";
    let route_path = tmp.0.join("p").join("connection-route.json");
    host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    let original = std::fs::read(&route_path).checked()?;
    let grant = json!({"action":"checking","temporary_sync":true,"consent":true});
    assert_eq!(host.kind("host.unlock", json!({"password":"wrong for this fixture"}))?, "wrong_password");
    assert_eq!(host.kind("host.connection", grant.clone())?, "locked");
    assert_eq!(std::fs::read(&route_path).checked()?, original);
    host.ok("host.unlock", json!({"password":password}))?;
    host.ok("paycore.identity.create", json!({}))?;
    let saved_glaux = only_dir(&tmp.0.join("p"), "glaux-")?.join("listener.json");
    host.ok("host.lock", json!({}))?;
    // Give the old wallet an enabled GlauxMail listener. Its saved address
    // has no effect until the wallet itself is allowed to use Direct.
    let loopback = std::net::TcpListener::bind("127.0.0.1:0").checked()?;
    let address = loopback.local_addr().checked()?;
    drop(loopback);
    std::fs::write(saved_glaux, json!({"enabled":true,"listen":address,"advertise":address}).to_string()).checked()?;
    host.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(host.status()?.get_or_null("connection").get_or_null("asked"), false);
    assert_eq!(host.ok("host.glaux.status", json!({}))?.get_or_null("enabled"), false);
    drop(std::net::TcpListener::bind(address).checked()?);
    assert_eq!(host.kind("host.connection", json!({"action":"checking","temporary_sync":true}))?, "invalid_params");
    assert_eq!(std::fs::read(&route_path).checked()?, original);
    assert!(chain.processes()?.is_empty());

    let checking = host.ok("host.connection", json!({"action":"checking"}))?;
    assert_eq!(checking.get_or_null("asked"), true);
    assert_eq!(checking.get_or_null("way"), "pending");
    assert_eq!(checking.get_or_null("temporary_sync"), false);
    let renew = |state: &Value| json!({"action":"renew_temporary_sync","expected_revision":state.get_or_null("revision")});
    assert_eq!(host.kind("host.connection", renew(&checking))?, "connection_changed");
    assert_eq!(host.status()?.get_or_null("chain").get_or_null("starts"), 0);
    assert_eq!(host.status()?.get_or_null("transport").get_or_null("starts"), 0);
    assert!(chain.processes()?.is_empty());

    let temporary = host.ok("host.connection", grant.clone())?;
    assert_eq!(temporary.get_or_null("way"), "pending");
    assert_eq!(temporary.get_or_null("temporary_sync"), true);
    assert!(temporary.get_or_null("direct_consent").is_null());
    wait_for("chain only on temporary direct sync", || Ok(host.tip()? == Chain::ANCHOR))?;
    let processes = chain.processes()?;
    assert_eq!(processes.len(), 1);
    let pending_on_disk = std::fs::read(&route_path).checked()?;
    assert_eq!(host.kind("host.connection", json!({"action":"renew_temporary_sync"}))?, "invalid_params");
    assert_eq!(host.kind("host.connection", renew(&checking))?, "connection_changed");
    for _ in 0..2 {
        let renewed = host.ok("host.connection", renew(&temporary))?;
        assert_eq!(renewed.get_or_null("revision"), temporary.get_or_null("revision"));
        assert_eq!(renewed.get_or_null("way"), "pending");
        assert_eq!(renewed.get_or_null("temporary_sync"), true);
        assert_eq!(host.tip()?, Chain::ANCHOR);
        assert_eq!(chain.processes()?, processes);
        assert_eq!(std::fs::read(&route_path).checked()?, pending_on_disk);
    }
    let chain_data = only_dir(&tmp.0.join("p"), "chain-")?;
    let told = std::fs::read_to_string(chain_data.join("told")).checked()?;
    assert!(told.ends_with("\ndirect_post=0\n") && !told.contains("tor_off")
        && !told.contains("sync_over_tor"), "{told}");
    let status = host.status()?;
    assert_eq!(status.get_or_null("direct_post"), false);
    assert_eq!(status.get_or_null("transport").get_or_null("starts"), 0);
    assert_eq!(host.ok("host.glaux.status", json!({}))?.get_or_null("enabled"), false);
    drop(std::net::TcpListener::bind(address).checked()?);
    let onion = host.ok("paycore.onion.status", json!({}))?;
    assert_eq!(onion.get_or_null("problem"), "Tor is switched off");
    assert_eq!(host.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("signing_wait"), "connection");
    assert!(serde_json::from_slice::<Value>(&std::fs::read(&route_path).checked()?).checked()?.get("temporary_sync").is_none());

    let revoked = host.ok("host.connection", json!({"action":"stop_temporary_sync"}))?;
    assert_eq!(revoked.get_or_null("temporary_sync"), false);
    assert_eq!(revoked.get_or_null("asked"), true);
    assert_eq!(host.kind("host.connection", renew(&revoked))?, "connection_changed");
    assert_eq!(host.kind("host.connection", renew(&temporary))?, "connection_changed");
    assert_eq!(host.chain_phase()?, "down");
    wait_for("temporarily started chain stopped", || Ok(chain.processes()?.is_empty()))?;
    host.ok("host.connection", grant.clone())?;
    wait_for("temporary direct chain restarts on a new approval", || Ok(host.chain_phase()? == "ready"))?;
    let active = chain.processes()?;
    assert_eq!(active.len(), 1);
    let selected = host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    assert_eq!(selected.get_or_null("temporary_sync"), false);
    assert_eq!(host.kind("host.connection", renew(&selected))?, "connection_changed");
    assert_eq!(host.chain_phase()?, "ready");
    assert_eq!(host.tip()?, Chain::ANCHOR);
    assert_eq!(chain.processes()?, active, "direct feed survives promotion to mixed mode");
    // 0.4.9A: on a Tor route the chain syncs directly unless the owner asks
    assert!(!std::fs::read_to_string(chain_data.join("told")).checked()?.contains("sync_over_tor"));
    let synced = host.ok("host.connection", json!({"action":"sync_over_tor","enabled":true,
        "confirmed":true,"expected_revision":selected.get_or_null("revision")}))?;
    assert_eq!(synced.get_or_null("sync_over_tor"), true);
    assert_eq!(synced.get_or_null("way"), "tor");
    wait_for("chain restarts to sync through Tor", || {
        Ok(std::fs::read_to_string(chain_data.join("told")).is_ok_and(|config|
            config.ends_with("\nsync_over_tor=1\ndirect_post=0\n")))
    })?;
    assert_ne!(chain.processes()?, active, "Tor-only sync requires a fresh process");
    let again = host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    assert_eq!(again.get_or_null("sync_over_tor"), true, "a new route keeps the owner's choice");
    let direct_sync = host.ok("host.connection", json!({"action":"sync_over_tor","enabled":false,
        "confirmed":true,"expected_revision":again.get_or_null("revision")}))?;
    assert_eq!(direct_sync.get_or_null("sync_over_tor"), false);
    wait_for("chain restarts to sync directly", || {
        Ok(std::fs::read_to_string(chain_data.join("told")).is_ok_and(|config|
            config.ends_with("\ndirect_post=0\n") && !config.contains("sync_over_tor")))
    })?;
    assert_eq!(host.status()?.get_or_null("profile"), "unlocked");
    host.ok("host.connection", json!({"action":"offline"}))?;
    let temporary = host.ok("host.connection", grant)?;
    wait_for("temporary direct chain restarts on a new approval", || Ok(host.chain_phase()? == "ready"))?;
    host.ok("host.lock", json!({}))?;
    assert_eq!(host.kind("host.connection", renew(&temporary))?, "locked");
    host.ok("host.unlock", json!({"password":password}))?;
    let status = host.status()?;
    assert_eq!(status.get_or_null("connection").get_or_null("asked"), true);
    assert_eq!(status.get_or_null("connection").get_or_null("temporary_sync"), false);
    assert_eq!(status.get_or_null("chain").get_or_null("starts"), 0);
    assert!(host.call("host.connection", json!({"action":"tor", "way":"tor", "bridges":"",
        "expected_revision":temporary.get_or_null("revision")}))?.is_err());
    host.ok("host.connection", json!({"action":"direct","consent":true}))?;
    assert_eq!(host.ok("host.glaux.status", json!({}))?.get_or_null("enabled"), true);
    Ok(())
}

#[test]
fn direct_decline_and_offline_answers_survive_a_profile_reopen() -> TestResult {
    let tmp = Temp::new("durable-route-answers")?;
    let start = || Proc::with_chain(HOST, &tmp.0, "p", None, "fixture.invalid");
    let mut host = start()?;
    let password = "isolated durable connection fixture";
    host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let asked = host.ok("host.connection", json!({"action":"direct", "consent":true, "decline_automatic":true}))?;
    assert_eq!(asked.get_or_null("way"), "direct");
    assert_eq!(asked.get_or_null("asked"), true);
    assert_eq!(asked.get_or_null("declined_automatic"), true);
    assert!(asked.get_or_null("direct_consent").as_u64().is_some_and(|time| time > 0));
    host.end()?;
    let mut host = start()?;
    assert_eq!(host.status()?.get_or_null("connection").get_or_null("declined_automatic"), true);
    host.ok("host.unlock", json!({"password":password}))?;
    let fallback = host.ok("host.connection", json!({"action":"direct", "consent":true}))?;
    assert_eq!(fallback.get_or_null("declined_automatic"), false);
    let offline = host.ok("host.connection", json!({"action":"offline"}))?;
    assert_eq!(offline.get_or_null("way"), "pending");
    assert_eq!(offline.get_or_null("asked"), true);
    assert!(offline.get_or_null("direct_consent").is_null());
    host.end()?;
    let mut host = start()?;
    host.ok("host.unlock", json!({"password":password}))?;
    let reopened = host.status()?;
    assert_eq!(reopened.get_or_null("connection").get_or_null("asked"), true);
    assert_eq!(reopened.get_or_null("connection").get_or_null("way"), "pending");
    assert_eq!(reopened.get_or_null("chain").get_or_null("starts"), 0);
    Ok(())
}

#[test]
fn new_wallets_and_named_siblings_do_not_inherit_another_wallets_answer() -> TestResult {
    let tmp = Temp::new("named-profile-routes")?;
    let adjacent = tmp.0.join("connection-route.json");
    let old = r#"{"version":1,"way":"direct","bridges":"","checked":null,"direct_consent":42,"revision":3}"#;
    std::fs::write(&adjacent, old).checked()?;
    let password = "isolated named profile fixture";
    let open = |name| Proc::start(HOST, &tmp.0, name, None);
    let mut left = open("left")?;
    assert_eq!(left.status()?.get_or_null("connection").get_or_null("asked"), false);
    left.ok("host.profile.create", json!({"network":"test","password":password}))?;
    left.ok("host.unlock", json!({"password":password}))?;
    left.ok("host.connection", json!({"action":"direct","consent":true,"decline_automatic":true}))?;

    let mut right = open("right")?;
    right.ok("host.profile.create", json!({"network":"test","password":password}))?;
    right.ok("host.unlock", json!({"password":password}))?;
    let fresh = right.status()?.get_or_null("connection").clone();
    assert_eq!(fresh.get_or_null("way"), "pending");
    assert_eq!(fresh.get_or_null("asked"), false);
    assert_eq!(left.status()?.get_or_null("connection").get_or_null("declined_automatic"), true);
    assert_eq!(std::fs::read_to_string(&adjacent).checked()?, old);

    let mut packaged = open("profile")?;
    packaged.ok("host.profile.create", json!({"network":"test","password":password}))?;
    packaged.ok("host.unlock", json!({"password":password}))?;
    let fresh = packaged.status()?.get_or_null("connection").clone();
    assert_eq!(fresh.get_or_null("way"), "pending");
    assert_eq!(fresh.get_or_null("asked"), false);
    assert!(fresh.get_or_null("direct_consent").is_null());
    assert_eq!(left.status()?.get_or_null("connection").get_or_null("way"), "direct");
    Ok(())
}

#[test]
fn verified_relays_are_bound_to_candidates_and_retained_with_the_route() -> TestResult {
    let tmp = Temp::new("verified-relays")?;
    let prefs = tmp.0.join("nostr-route.json");
    std::fs::write(&prefs, r#"{"relay":"wss://a.example,wss://b.example","chat_relay":"wss://b.example,wss://c.example","direct_chat":false}"#).checked()?;
    let start = || Proc::start(HOST, &tmp.0, "p", Some("wss://relay.floonet.dev"));
    let mut host = start()?;
    let password = "isolated verified relay fixture";
    host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let connection = host.status()?.get_or_null("connection").clone();
    assert_eq!(connection.get_or_null("probe_relays"), &json!(["wss://a.example", "wss://b.example", "wss://c.example"]));
    let apply = |relays| json!({"action":"tor", "way":"tor", "bridges":"", "checked":true,
        "network":"test", "verified_relays": relays});
    assert_eq!(host.kind("host.connection", apply(json!(["wss://unknown.example"])))?, "invalid_params");
    let found = host.ok("host.connection", apply(json!(["wss://a.example", "wss://c.example"])))?;
    assert_eq!(found.get_or_null("verified_relays"), &json!(["wss://a.example", "wss://c.example"]));
    assert_eq!(found.get_or_null("active_relay"), "wss://a.example");
    assert_eq!(found.get_or_null("active_chat_relay"), "wss://c.example");
    host.end()?;
    let mut host = start()?;
    let reopened = host.status()?.get_or_null("connection").clone();
    assert_eq!(reopened.get_or_null("verified_relays"), found.get_or_null("verified_relays"));
    host.ok("host.unlock", json!({"password":password}))?;
    let fallback = host.ok("host.connection", apply(json!([])))?;
    let defaults = "wss://relay.floonet.dev\nwss://relay.damus.io\nwss://nos.lol";
    assert_eq!(fallback.get_or_null("verified_relays"), &json!([]));
    assert_eq!(fallback.get_or_null("active_relay"), defaults);
    assert_eq!(fallback.get_or_null("active_chat_relay"), defaults);
    std::fs::write(&prefs, r#"{"relay":"wss://edited.example","chat_relay":"wss://edited.example","direct_chat":false}"#).checked()?;
    host.ok("host.nostr", json!({"enabled":true}))?;
    let edited = host.status()?.get_or_null("connection").clone();
    assert!(edited.get_or_null("verified_relays").is_null());
    assert!(edited.get_or_null("checked").is_null());
    assert_eq!(edited.get_or_null("active_relay"), "wss://edited.example");
    std::fs::write(prefs, "invalid relay settings").checked()?;
    assert!(host.call("host.nostr", json!({"enabled":true}))?.is_err());
    let invalid = host.status()?.get_or_null("connection").clone();
    assert_eq!(invalid.get_or_null("probe_relays"), &json!([]));
    assert_eq!(invalid.get_or_null("nostr_enabled"), false);
    Ok(())
}

#[test]
fn pending_testnet_profile_does_not_start_helpers_and_route_changes_keep_it_unlocked() -> TestResult {
    let tmp = Temp::new("pending-route")?;
    let relay = tmp.relay()?;
    let mut host = Proc::with_chain(HOST, &tmp.0, "p", Some(&relay), "fixture.invalid")?;
    let password = "temporary isolated route fixture";
    host.ok("host.profile.create", json!({"network": "test", "password": password}))?;
    host.ok("host.unlock", json!({"password": password}))?;
    let identity = host.ok("paycore.identity.create", json!({}))?;
    let status = host.status()?;
    assert_eq!(status.get_or_null("profile"), "unlocked");
    assert_eq!(status.get_or_null("connection").get_or_null("way"), "pending");
    assert_eq!(status.get_or_null("chain").get_or_null("starts"), 0);
    assert_eq!(status.get_or_null("transport").get_or_null("starts"), 0);
    let obfs4 = "Bridge obfs4 192.0.2.1:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF";
    host.ok("host.connection", json!({
        "action": "tor", "way": "obfs4", "bridges": obfs4,
    }))?;
    wait_for("isolated helpers for the approved route", || {
        let status = host.status()?;
        Ok(status.get_or_null("chain").get_or_null("phase") == "ready"
            && status.get_or_null("transport").get_or_null("phase") == "ready")
    })?;
    let original = transports(&tmp.0)?;
    assert_eq!(original.len(), 1);
    let mut observer = Proc::start(HOST, &tmp.0, "p", Some(&relay))?;
    assert!(observer.status()?.get_or_null("connection").get_or_null("checked").is_null());
    let check = json!({
        "action": "tor", "way": "obfs4", "bridges": obfs4, "checked": true, "network": "test",
    });
    for _ in 0..2 {
        let receipt = host.ok("host.connection", check.clone())?;
        assert!(receipt.get_or_null("checked").is_number());
        let observed = observer.status()?;
        assert_eq!(observed.get_or_null("connection").get_or_null("revision"), receipt.get_or_null("revision"));
        assert_eq!(observed.get_or_null("transport").get_or_null("starts"), 0);
        assert_eq!(host.phase()?, "ready", "recording a check must keep the live connection");
        assert_eq!(transports(&tmp.0)?, original, "the same Nostr session survives the check");
        assert_eq!(host.status()?.get_or_null("chain").get_or_null("starts"), 1);
    }
    host.ok("host.connection", json!({"action": "direct", "consent": true}))?;
    host.ok("host.connection", json!({"action": "tor", "way": "tor", "bridges": ""}))?;
    wait_for("chain helper replaced after withdrawal of direct permission", || {
        Ok(host.status()?.get_or_null("chain").get_or_null("starts").as_u64() == Some(3))
    })?;
    let status = host.status()?;
    assert_eq!(status.get_or_null("profile"), "unlocked");
    assert_eq!(status.get_or_null("tor_off"), false);
    assert_eq!(host.ok("paycore.identity.get", json!({}))?.get_or_null("public"), identity.get_or_null("public"));
    let mut revision = status.get_or_null("connection").get_or_null("revision").clone();
    for direct in [true, false] {
        let receipt = host.ok("host.connection", json!({"action":"nostr_route",
            "nostr_direct":direct, "confirmed":direct, "expected_revision":revision}))?;
        revision = receipt.get_or_null("revision").clone();
        wait_for("Nostr relaunched after changing only its route", || Ok(host.phase()? == "ready"))?;
        let current = host.status()?;
        assert_eq!(current.get_or_null("transport").get_or_null("direct_chat"), direct);
        assert_eq!(current.get_or_null("transport").get_or_null("payments_without_tor"), direct);
        assert_eq!(current.get_or_null("tor_off"), false);
        assert_eq!(current.get_or_null("direct_post"), false);
        assert_eq!(current.get_or_null("connection").get_or_null("way"), "tor");
    }
    Ok(())
}

#[test]
fn tor_mailbox_advances_beside_the_address_on_route_change_and_unlock() -> TestResult {
    let tmp = Temp::new("tor-beside-mailbox")?;
    let mut args = Command::new(HOST);
    args.arg("--profile").arg(tmp.0.join("p")).arg("--guard-dir").arg(tmp.0.join("p-guard"))
        .arg("--transport").arg(STUB).arg("--relay").arg(tmp.relay()?).arg("--onion").arg(ONION);
    let mut host = Proc::spawn(args)?;
    let password = "isolated startup fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    host.ok("paycore.identity.create", json!({}))?;
    let net = tmp.0.join("tor-net");
    assert!(!net.exists());
    assert_eq!(host.status()?.get_or_null("transport").get_or_null("starts"), 0);

    // Hold the address stub in Starting through both entry paths. Neither
    // may block the separate relay helper or force it onto a direct route.
    std::fs::create_dir_all(&net).checked()?;
    let down = net.join("down");
    std::fs::write(&down, b"").checked()?;
    let independent = |host: &mut Proc| -> TestResult {
        wait_for("Tor Nostr while the address is starting", || Ok(host.phase()? == "ready"))?;
        let status = host.status()?;
        let transport = status.get_or_null("transport");
        assert!(transport.get_or_null("starts").as_u64().is_some_and(|n| n > 0));
        assert_eq!(transport.get_or_null("direct_chat"), false);
        assert_eq!(transport.get_or_null("payments_without_tor"), false);
        Ok(())
    };
    host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    independent(&mut host)?;
    host.ok("host.lock", json!({}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    independent(&mut host)?;

    let status = host.status()?;
    let rev = status.get_or_null("connection").get_or_null("revision");
    host.ok("host.connection", json!({"action":"nostr_route","nostr_direct":true,
        "confirmed":true,"expected_revision":rev}))?;
    wait_for("direct Nostr while the address is starting", || Ok(host.phase()? == "ready"))?;
    assert_eq!(host.status()?.get_or_null("transport").get_or_null("direct_chat"), true);
    Ok(())
}

#[test]
fn webtunnel_requires_a_valid_https_bridge_and_survives_restart() -> TestResult {
    let tmp = Temp::new("webtunnel")?;
    let password = "synthetic bridge test profile";
    let mut host = Proc::start(HOST, &tmp.0, "profile", None)?;
    host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let bridge = "Bridge webtunnel [2001:db8::1]:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF";
    let select = |bridges: &str| json!({"action":"tor", "way":"webtunnel", "bridges":bridges});
    let lines = format!("{bridge} url=https://bridge.example/path ver=0.0.1\n");
    let saved = host.ok("host.connection", select(&lines))?;
    for invalid in [
        String::new(), bridge.to_string(), format!("{bridge} url=http://bridge.example/"),
        format!("{bridge} url=https:///path"), format!("{bridge} url=https://bridge.example:65536/path"),
        format!("{bridge} url=https://another.example/ url=https://bridge.example/"),
        format!("{lines}obfs4 192.0.2.1:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF"),
    ] {
        assert!(host.call("host.connection", select(&invalid))?.is_err());
    }
    drop(host);
    let profile = tmp.0.join("profile");
    let mut args = Command::new(HOST);
    args.arg("--profile").arg(&profile).arg("--guard-dir").arg(tmp.0.join("profile-guard"))
        .arg("--chain").arg(CHAIN).arg("--chain-peer").arg("fixture.invalid")
        .arg("--transport").arg(STUB).arg("--relay").arg(tmp.relay()?)
        .arg("--onion").arg(ONION);
    let mut again = Proc::spawn(args)?;
    let status = again.status()?;
    let connection = status.get_or_null("connection");
    assert_eq!(connection.get_or_null("way"), "webtunnel");
    assert_eq!(connection.get_or_null("revision"), saved.get_or_null("revision"));
    assert_eq!(connection.get_or_null("bridges"), lines.as_str());
    assert!(connection.get_or_null("direct_consent").is_null());
    again.ok("host.unlock", json!({"password":password}))?;
    again.ok("paycore.identity.create", json!({}))?;
    wait_for("the three helpers to receive the saved WebTunnel recipe", || {
        // No UI status requests: the worker alone must unblock delivery.
        let mut seen = Vec::new();
        seen_under(&profile, &mut seen);
        Ok(seen.len() == 3 && seen.iter().all(|path| std::fs::read_to_string(path).is_ok_and(|text| text == lines)))
    })?;
    Ok(())
}

#[test]
fn fresh_pending_profile_and_bad_route_files_are_not_migrated_on_restart() -> TestResult {
    let tmp = Temp::new("fresh-connection")?;
    let route = tmp.0.join("connection-route.json");
    let start = || Proc::with_chain(HOST, &tmp.0, "profile", None, "fixture.invalid");
    let mut fresh = start()?;
    assert_eq!(fresh.status()?.get_or_null("connection").get_or_null("way"), "pending");
    assert!(!route.exists());
    let password = "isolated pending migration fixture";
    fresh.ok("host.profile.create", json!({"network":"test", "password":password}))?;
    assert!(route.exists());
    drop(fresh);
    std::fs::write(tmp.0.join("ui.txt"), "tor=on\n").checked()?;
    let mut fresh = start()?;
    let status = fresh.status()?;
    assert_eq!(status.get_or_null("connection").get_or_null("way"), "pending");
    assert!(status.get_or_null("connection").get_or_null("migration").is_null());
    drop(fresh);
    let corrupted = b"invalid connection-route.json";
    std::fs::write(&route, corrupted).checked()?;
    let mut damaged = start()?;
    assert_eq!(damaged.status()?.get_or_null("connection").get_or_null("way"), "pending");
    assert_eq!(std::fs::read(&route).checked()?, corrupted);
    Ok(())
}
