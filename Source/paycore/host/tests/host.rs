//! The host as the interface meets it: a process, lines of JSON in and out.
//! Two hosts, each with its own stand-in transport process, exchange a
//! payment; nothing is shared between the four processes but the "relay"
//! directory of the stand-ins.
//! Run with `cargo test --features test-chain`.
#![cfg(feature = "test-chain")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, CheckedError, TestFailure, TestResult};

#[path = "host/profile_recovery.rs"]
mod profile_recovery;

#[path = "host/archive_handoff.rs"]
mod archive_handoff;

#[path = "host/receive_replay.rs"]
mod receive_replay;

#[path = "host/glaux_i2p.rs"]
mod glaux_i2p;

#[path = "host/tor_profiles.rs"]
mod tor_profiles;

#[path = "host/glaux_udp.rs"]
mod glaux_udp;

#[path = "host/invoice_recovery.rs"]
mod invoice_recovery;

#[path = "host/chat_requests.rs"]
mod chat_requests;

#[path = "host/request_payment.rs"]
mod request_payment;

trait FixtureJson {
    fn get_or_null(&self, index: impl serde_json::value::Index) -> &Value;
}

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
    assert_eq!(board.get_or_null("glaux_paused"), true);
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
fn tor_mailbox_waits_for_the_address_on_route_change_and_unlock() -> TestResult {
    let tmp = Temp::new("tor-before-mailbox")?;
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

    // Hold the address stub in Starting. Neither entry path may race it.
    std::fs::create_dir_all(&net).checked()?;
    let down = net.join("down");
    std::fs::write(&down, b"").checked()?;
    let waiting = |host: &mut Proc| -> TestResult {
        let status = host.status()?;
        let transport = status.get_or_null("transport");
        assert_eq!(transport.get_or_null("starts"), 0);
        assert_eq!(transport.get_or_null("problem"), "waiting for Tor to come up first");
        Ok(())
    };
    host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    waiting(&mut host)?;
    host.ok("host.lock", json!({}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    waiting(&mut host)?;
    std::fs::remove_file(&down).checked()?;
    wait_for("Tor readiness without a UI query", || Ok(host.phase()? == "ready"))?;

    std::fs::write(&down, b"").checked()?;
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

fn seen_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            seen_under(&path, out);
        } else if path.file_name().is_some_and(|n| n == "tor-bridges.seen") {
            out.push(path);
        }
    }
}

#[test]
fn old_connection_migrates_once_and_never_grants_direct_access() -> TestResult {
    let bundled: Value = serde_json::from_str(include_str!("../../../ui/app/tor/pt_config.json")).checked()?;
    let preset = |name: &str| -> TestResult<String> {
        let lines = bundled.get_or_null("bridges").get_or_null(name).as_array().checked()?.iter()
            .map(|line| line.as_str().checked()).collect::<TestResult<Vec<_>>>()?;
        Ok(format!("# GrinSight: {name}\n{}\n", lines.join("\n")))
    };
    let own = "# GrinSight: own\r\nBridge 192.0.2.1:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF\r\n";
    let tunnel_line = "webtunnel [2001:db8::1]:443 D9918820074DF4B2A4C0C09A8DFF822B843335AF url=https://bridge.example/path";
    let named_tunnel = format!("# GrinSight: webtunnel\n{tunnel_line}\n");
    let old_own = format!("# GrinSight: own\n{tunnel_line}\n");
    let snowflake = preset("snowflake")?;
    let obfs4 = preset("obfs4")?;
    let old_direct = r#"{"relay":"wss://first.example","direct_chat":true,"payments_without_tor":true}"#;
    let old_proxy = r#"{"relay":"wss://first.example","direct_chat":false,"socks_proxy":"127.0.0.1:9050"}"#;
    let password = "isolated synthetic migration fixture";
    for (name, tor, raw, wrong, expected, warning, relay) in [
        ("plain", "on", "", false, "tor", Value::Null, old_direct),
        ("saved-obfs4", "on", obfs4.as_str(), false, "obfs4", Value::Null, old_proxy),
        ("saved-snowflake", "on", snowflake.as_str(), false, "snowflake", Value::Null, old_direct),
        ("own", "on", own, false, "own", Value::Null, old_proxy),
        ("saved-webtunnel", "on", named_tunnel.as_str(), false, "webtunnel", Value::Null, old_proxy),
        ("own-webtunnel", "on", old_own.as_str(), false, "own", Value::Null, old_proxy),
        ("previous-direct", "off", snowflake.as_str(), false, "pending", json!("previous_direct"), old_proxy),
        ("bad-bridge", "on", "not a bridge line\n", true, "pending", json!("unreadable_bridges"), old_direct),
        ("unreadable-bridge", "on", "", true, "pending", json!("unreadable_bridges"), old_direct),
    ] {
        let t = Temp::new(name)?;
        let base = &t.0;
        let route_path = base.join("connection-route.json");
        let mut old = Proc::start(HOST, base, "profile", None)?;
        old.ok("host.profile.create", json!({"network":"test", "password":password}))?;
        drop(old);
        // A product-strength vault with the layout of 0.4.8B, which had no
        // unified route file. The test host's reduced KDF cannot open here.
        std::fs::remove_file(&route_path).checked()?;
        std::fs::write(base.join("ui.txt"), format!("lang=en\ndirect=on\ntor={tor}\n")).checked()?;
        std::fs::write(base.join("nostr-route.json"), relay).checked()?;
        let legacy = base.join("tor-bridges.txt");
        if name == "unreadable-bridge" {
            std::fs::create_dir(&legacy).checked()?;
        } else if !raw.is_empty() {
            std::fs::write(&legacy, raw).checked()?;
        }
        let start = || Proc::with_chain(HOST, base, "profile", Some("wss://default.example"), "fixture.invalid");
        let mut host = start()?;
        let status = host.status()?;
        let connection = status.get_or_null("connection");
        assert_eq!(connection.get_or_null("way"), expected, "{name}");
        assert_eq!(connection.get_or_null("asked"), expected != "pending", "{name}");
        assert_eq!(connection.get_or_null("migration"), &warning, "{name}");
        assert_eq!(connection.get_or_null("bridges"), if wrong || expected == "pending" { "" } else { raw }, "{name}");
        assert_eq!(connection.get_or_null("relay"), "wss://first.example", "{name}");
        assert!(connection.get_or_null("checked").is_null());
        assert!(connection.get_or_null("direct_consent").is_null());
        assert_eq!(status.get_or_null("direct_post"), false);
        assert_eq!(status.get_or_null("transport").get_or_null("direct_chat"), false);
        assert_eq!(status.get_or_null("transport").get_or_null("socks_chat"), false);
        let saved = std::fs::read(&route_path).checked()?;
        // Old settings change while both upgraded hosts still use the saved record.
        std::fs::write(base.join("ui.txt"), "tor=off\n").checked()?;
        let mut again = start()?;
        assert_eq!(again.status()?.get_or_null("connection"), connection);
        assert_eq!(std::fs::read(&route_path).checked()?, saved);
        host.ok("host.unlock", json!({"password":password}))?;
        if expected == "pending" {
            assert_eq!(host.status()?.get_or_null("chain").get_or_null("starts"), 0);
            assert!(host.call("host.connection", json!({"action":"direct","consent":false}))?.is_err());
            let selected = host.ok("host.connection", json!({"action":"direct","consent":true}))?;
            assert_eq!(selected.get_or_null("way"), "direct");
            assert!(selected.get_or_null("migration").is_null());
            assert!(selected.get_or_null("direct_consent").as_u64().is_some());
            assert_eq!(again.status()?.get_or_null("connection").get_or_null("way"), "direct");
        } else {
            wait_for("chain started over the imported route", || Ok(host.chain_phase()? == "ready"))?;
        }
    }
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

impl FixtureJson for Value {
    fn get_or_null(&self, index: impl serde_json::value::Index) -> &Value {
        self.get(index).unwrap_or(&Value::Null)
    }
}


use fly_paycore_bridge::chain_pipe::wire::encode_block;
use fly_paycore_bridge::chain_port::{BlockFacts, OutputFact};
use fly_paycore_keys::path::KeyPath;
use grin_core::core::hash::Hashed;
use grin_core::core::Transaction;
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_core::ser;
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_fly-paycore-host");
const HOST_TEST: &str = env!("CARGO_BIN_EXE_fly-paycore-host-test");
const STUB: &str = env!("CARGO_BIN_EXE_host-mailbox-stub");
const CHAIN: &str = env!("CARGO_BIN_EXE_host-chain-stub");
const ONION: &str = env!("CARGO_BIN_EXE_host-onion-stub");
const GRIN: u64 = 1_000_000_000;
/// A valid transport key that is nobody's in these tests.
const SOMEBODY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> TestResult<Temp> {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let p = std::env::temp_dir().join(format!("fly-host-{tag}-{}", u64::from_le_bytes(r)));
        std::fs::create_dir_all(p.join("relay")).checked()?;
        Ok(Temp(p))
    }
    fn relay(&self) -> TestResult<String> {
        Ok(format!("dir:{}", self.0.join("relay").to_str().checked()?))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    answers: Receiver<TestResult<Value>>,
    events: Arc<Mutex<Vec<Value>>>,
    next_id: u64,
}
impl Proc {
    /// Start a host on the profile `name` under `base`.
    fn start(program: &str, base: &Path, name: &str, relay: Option<&str>) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")));
        if let Some(relay) = relay {
            command.arg("--transport").arg(STUB).arg("--relay").arg(relay);
        }
        Proc::spawn(command)
    }
    /// Start a host with a stand-in Tor process for payments to its address.
    fn with_onion(program: &str, base: &Path, name: &str) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--onion")
            .arg(ONION);
        Proc::spawn(command)
    }
    /// As [`Proc::with_onion`], with the file of Tor bridges the user chose.
    fn with_onion_and_bridges(program: &str, base: &Path, name: &str, bridges: &Path) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--onion")
            .arg(ONION)
            .arg("--tor-bridges")
            .arg(bridges);
        Proc::spawn(command)
    }
    /// Start a host whose chain is a stand-in chain process told `peer`.
    fn with_chain(program: &str, base: &Path, name: &str, relay: Option<&str>, peer: &str) -> TestResult<Proc> {
        let mut command = Command::new(program);
        command
            .arg("--profile")
            .arg(base.join(name))
            .arg("--guard-dir")
            .arg(base.join(format!("{name}-guard")))
            .arg("--chain")
            .arg(CHAIN)
            .arg("--chain-peer")
            .arg(peer);
        if let Some(relay) = relay {
            command.arg("--transport").arg(STUB).arg("--relay").arg(relay);
        }
        Proc::spawn(command)
    }
    fn chain_phase(&mut self) -> TestResult<String> {
        Ok(self.status()?.get_or_null("chain").get_or_null("phase").as_str().checked()?.to_string())
    }
    fn tip(&mut self) -> TestResult<Value> {
        Ok(self.ok("paycore.info", json!({}))?.get_or_null("tip_height").clone())
    }
    fn spendable(&mut self) -> TestResult<String> {
        Ok(self.ok("paycore.balance", json!({}))?.get_or_null("spendable").as_str().checked()?.to_string())
    }
    fn spawn(mut command: Command) -> TestResult<Proc> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .checked()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().checked()?;
        let (tx, answers) = mpsc::channel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let v: Value = match line.checked().and_then(|line| serde_json::from_str(&line).checked()) {
                    Ok(value) => value,
                    Err(error) => { let _ = tx.send(Err(error)); return; }
                };
                if v.get("id").is_some() {
                    let _ = tx.send(Ok(v));
                } else {
                    match sink.lock().checked() {
                        Ok(mut events) => events.push(v),
                        Err(error) => { let _ = tx.send(Err(error)); return; }
                    }
                }
            }
        });
        Ok(Proc {
            child,
            stdin,
            answers,
            events,
            next_id: 0,
        })
    }
    fn send(&mut self, line: &str) -> TestResult<()> {
        let stdin = self.stdin.as_mut().checked()?;
        stdin.write_all(line.as_bytes()).checked()?;
        stdin.write_all(b"\n").checked()?;
        stdin.flush().checked()
    }

    /// Send one line as it is and wait for the answer.
    fn raw(&mut self, line: &str) -> TestResult<Value> {
        self.send(line)?;
        // a request may wait behind a round of delivery through a slow network
        self.answers.recv_timeout(Duration::from_secs(180))
            .map_err(|error| TestFailure::new(format_args!("waiting for an answer: {error}")))?
    }
    fn call(&mut self, method: &str, params: Value) -> TestResult<Result<Value, Value>> {
        self.next_id = self.next_id.checked_add(1).checked()?;
        let id = self.next_id;
        let v = self.raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string())?;
        assert_eq!((*v.get_or_null("id")), id, "answers come in the order of the requests");
        Ok(match v.get("result") {
            Some(x) => Ok(x.clone()),
            None => Err(v.get_or_null("error").clone()),
        })
    }
    fn ok(&mut self, method: &str, params: Value) -> TestResult<Value> {
        self.call(method, params)?
            .map_err(|error| TestFailure::new(format_args!("{method} failed: {error}")))
    }
    fn kind(&mut self, method: &str, params: Value) -> TestResult<String> {
        match self.call(method, params)? {
            Ok(_) => Err(TestFailure::new(format_args!("{method} unexpectedly succeeded"))),
            Err(e) => {
                assert_eq!((*e.get_or_null("message")), (*(*e.get_or_null("data")).get_or_null("kind")));
                Ok(e.get_or_null("message").as_str().checked()?.to_string())
            }
        }
    }
    fn status(&mut self) -> TestResult<Value> {
        self.ok("host.status", json!({}))
    }
    fn phase(&mut self) -> TestResult<String> {
        Ok(self.status()?.get_or_null("transport").get_or_null("phase").as_str().checked()?.to_string())
    }
    /// Close the host's input and return its exit code and what it wrote
    /// to standard error.
    fn end(mut self) -> TestResult<(i32, String)> {
        drop(self.stdin.take());
        let out = self.child.wait_with_output().checked()?;
        Ok((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned()))
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> TestResult<bool>) -> TestResult {
    let started = Instant::now();
    while !ready()? {
        if started.elapsed() >= Duration::from_secs(30) {
            return Err(TestFailure::new(format_args!("timed out waiting for {what}")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
/// The stand-in transports that are alive, by process id.
fn transports(base: &Path) -> TestResult<Vec<u32>> {
    Ok(std::fs::read_dir(base.join("relay"))
        .checked()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "alive"))
        .filter_map(|e| e.path().file_stem()?.to_str()?.parse().ok())
        .collect())
}
fn kill(pid: u32) -> TestResult {
    let done = if cfg!(windows) {
        Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output()
    } else {
        Command::new("kill").args(["-9", &pid.to_string()]).output()
    };
    let done = done.checked()?;
    assert!(
        done.status.success(),
        "could not stop test child {pid}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    Ok(())
}
/// Every file under `dir`, with its content.
fn files(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) -> TestResult {
    for e in std::fs::read_dir(dir).checked()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out)?;
        } else if let Ok(b) = std::fs::read(&p) {
            out.push((p, b));
        }
    }
    Ok(())
}
fn copy_dir(from: &Path, to: &Path) -> TestResult {
    std::fs::create_dir_all(to).checked()?;
    for e in std::fs::read_dir(from).checked()?.flatten() {
        let (p, t) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_dir(&p, &t)?;
        } else {
            std::fs::copy(&p, &t).checked()?;
        }
    }
    Ok(())
}
fn only_dir(base: &Path, prefix: &str) -> TestResult<PathBuf> {
    let mut found = Vec::new();
    for path in std::fs::read_dir(base).checked()?.flatten().map(|e| e.path()) {
        if path.is_dir() && path.file_name().checked()?.to_str().checked()?.starts_with(prefix) {
            found.push(path);
        }
    }
    assert_eq!(found.len(), 1, "{prefix} in {base:?}");
    found.into_iter().next().checked()
}
fn has_chain_directory(profile: &Path) -> TestResult<bool> {
    for entry in std::fs::read_dir(profile).checked()?.flatten() {
        if entry.file_name().to_str().checked()?.starts_with("chain-") {
            return Ok(true);
        }
    }
    Ok(false)
}
fn create(p: &mut Proc, password: &str, funds: &[u64]) -> TestResult<String> {
    let funds: Vec<String> = funds.iter().map(u64::to_string).collect();
    let made = p.ok(
        "host.profile.create",
        json!({"password": password, "network": "automated", "test": {"funds": funds}}),
    )?;
    Ok(made.get_or_null("mnemonic").as_str().checked()?.to_string())
}

#[test]
fn new_board_default_is_written_once_and_disabling_survives_restart() -> TestResult {
    let tmp = Temp::new("board-default")?;
    let open = || Proc::start(HOST_TEST, &tmp.0, "owner", None);
    let password = "local board default test";
    let mut host = open()?;
    create(&mut host, password, &[])?;
    host.ok("host.unlock", json!({"password":password}))?;
    let board = host.ok("host.board.status", json!({}))?;
    assert_eq!(board.get_or_null("enabled"), true);
    assert_eq!(board.get_or_null("direct_allowed"), false);
    assert_eq!(board.get_or_null("direct_only"), false);
    host.ok("host.board.configure", json!({"enabled":false}))?;
    assert_eq!(host.end()?.0, 0);
    let mut host = open()?;
    host.ok("host.unlock", json!({"password":password}))?;
    let board = host.ok("host.board.status", json!({}))?;
    assert_eq!(board.get_or_null("enabled"), false);
    assert_eq!(board.get_or_null("phase"), "off");
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

#[test]
fn lost_prepare_reply_survives_host_process_death_and_repeated_send() -> TestResult {
    let tmp = Temp::new("lost-prepare-ipc")?;
    let open = || Proc::start(HOST_TEST, &tmp.0, "payer", None);
    let mut host = open()?;
    let unlock = json!({"password":"local lost receipt fixture"});
    let one_input = (5 * GRIN).to_string();
    host.ok("host.profile.create", json!({
        "network":"test", "password":unlock.get("password"),
        "test":{"funds":[&one_input, &one_input]}
    }))?;
    host.ok("host.unlock", unlock.clone())?;
    let intent = host.ok("paycore.send.intent", json!({}))?;
    let op = intent.get("intent_id").and_then(Value::as_str).checked()?;
    let amount = GRIN.to_string();
    let quote = host.ok("paycore.send.quote", json!({"amount":amount}))?;
    let params = json!({"intent_id":op, "amount":amount,
        "expected_amount":quote.get("amount"), "expected_fee":quote.get("fee")});

    // The IPC boundary discards the entire first reply. The UI has only the
    // original intent. Kill the writer without host.lock or a graceful exit.
    let id = host.next_id.checked_add(1).checked()?;
    host.send(&json!({"jsonrpc":"2.0", "id":id, "method":"paycore.send.prepare", "params":params}).to_string())?;
    let lost = host.answers.recv_timeout(Duration::from_secs(30)).checked()??;
    assert_eq!(lost.get("id"), Some(&json!(id)));
    drop(lost);
    host.child.kill().checked()?;
    host.child.wait().checked()?;
    drop(host);

    let mut reopened = open()?;
    reopened.ok("host.unlock", unlock)?;
    assert_eq!(reopened.ok("paycore.send.intent", json!({}))?.get("pending"), Some(&json!(op)));
    let check_state = |wallet: &mut Proc| -> TestResult {
        let balance = wallet.ok("paycore.balance", json!({}))?;
        assert_eq!(balance.get("reserved").and_then(Value::as_str), Some(one_input.as_str()));
        // Another equally large output remains spendable: a duplicate would be possible.
        assert_eq!(balance.get("spendable").and_then(Value::as_str), Some(one_input.as_str()));
        let history = wallet.ok("paycore.history", json!({"paged":true}))?;
        let sends = history.get("sends").and_then(Value::as_array).checked()?;
        assert_eq!(sends.len(), 1);
        assert_eq!(sends.first().checked()?.get("op").and_then(Value::as_str), Some(op));
        Ok(())
    };
    check_state(&mut reopened)?;
    for _ in 0..2 {
        assert_eq!(reopened.ok("paycore.send.prepare", params.clone())?, json!({"op":op,"replayed":true}));
        check_state(&mut reopened)?;
    }
    reopened.ok("paycore.send.ack", json!({"op":op}))?;
    assert!(reopened.ok("paycore.send.intent", json!({}))?.get("pending").is_none());
    check_state(&mut reopened)?;
    assert_eq!(reopened.end()?.0, 0);
    Ok(())
}

#[test]
fn process_exit_expires_pending_signature_but_preserves_final_transaction() -> TestResult {
    check_pending_and_final_after_process_exit(HOST_TEST)?;
    Ok(())
}

#[test]
#[ignore = "needs the previous offline test host to create an old-format fixture"]
fn upgrade_expires_old_prepared_context_and_replays_only_the_saved_result() -> TestResult {
    let program = std::env::var("FLY_PREVIOUS_TEST_HOST").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "path to the previous offline test host")))?;
    check_pending_and_final_after_process_exit(&program)?;
    Ok(())
}

fn check_pending_and_final_after_process_exit(first_program: &str) -> TestResult {
    let t = Temp::new("nonce-session")?;
    let mut a = Proc::start(first_program, &t.0, "a", None)?;
    let mut b = Proc::start(HOST_TEST, &t.0, "b", None)?;
    create(&mut a, "payer", &[5 * GRIN, 3 * GRIN])?;
    create(&mut b, "receiver", &[])?;
    a.ok("host.unlock", json!({"password":"payer"}))?;
    b.ok("host.unlock", json!({"password":"receiver"}))?;
    let mut exchange = |payer: &mut Proc| -> TestResult<Value> {
        let first = payer.ok("paycore.send.prepare", json!({"amount":GRIN.to_string()}))?;
        let second = b.ok("paycore.receive.draft", json!({"slate":first.get_or_null("slate")}))?;
        Ok(json!({"op":first.get_or_null("op"), "slate":second.get_or_null("slate")}))
    };
    let completed = exchange(&mut a)?;
    let original = a.ok("paycore.send.finalize", completed.clone())?;
    let pending = exchange(&mut a)?;
    let reserved = a.ok("paycore.balance", json!({}))?.get_or_null("reserved").clone();
    a.child.kill().checked()?;
    a.child.wait().checked()?;
    drop(a);

    let mut reopened = Proc::start(HOST_TEST, &t.0, "a", None)?;
    reopened.ok("host.unlock", json!({"password":"payer"}))?;
    let status = reopened.ok("paycore.send.status", json!({"op":(*pending.get_or_null("op"))}))?;
    assert_eq!((*status.get_or_null("session_expired")), true);
    assert!(reopened.call("paycore.send.finalize", pending)?.is_err());
    assert_eq!((*reopened.ok("paycore.balance", json!({}))?.get_or_null("reserved")), reserved);
    assert_eq!((*reopened.ok("paycore.send.finalize", completed)?.get_or_null("tx")), (*original.get_or_null("tx")));
    assert_eq!(reopened.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

#[test]
fn genesis_choice_is_written_for_the_unlocked_profile_and_survives_lock() -> TestResult {
    use fly_paycore_bridge::chain_port::bootstrap;
    let t = Temp::new("genesis-choice")?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "wallet", None, "empty")?;
    create(&mut h, "test password", &[])?;
    assert_eq!(h.kind("paycore.chain.bootstrap_genesis", json!({}))?, "locked");
    h.ok("host.unlock", json!({"password": "test password"}))?;
    let profile = t.0.join("wallet");
    let folder = std::fs::read_dir(&profile).checked()?.flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("chain-")).checked()?.path();
    assert!(!bootstrap::selected(&folder, 3).checked()?);
    for _ in 0..2 {
        assert_eq!(h.ok("paycore.chain.bootstrap_genesis", json!({}))?, json!({"scheduled": true}));
    }
    h.ok("host.lock", json!({}))?;
    assert!(bootstrap::selected(&folder, 3).checked()?);
    assert!(bootstrap::selected(&folder, 1).is_err());
    assert!(!bootstrap::selected(&profile, 3).checked()?);
    // The RPC must refuse a damaged choice and preserve the original file.
    let marker = folder.join("genesis-automated-v1.intent");
    std::fs::write(&marker, b"damaged").checked()?;
    h.ok("host.unlock", json!({"password": "test password"}))?;
    assert_eq!(h.kind("paycore.chain.bootstrap_genesis", json!({}))?, "bootstrap_refused");
    assert_eq!(std::fs::read(marker).checked()?, b"damaged");
    Ok(())
}

#[test]
fn return_to_release_preserves_legacy_import_and_genesis_files_in_one_generation() -> TestResult {
    let t = Temp::new("release-choice")?;
    let mut h = Proc::with_chain(HOST_TEST, &t.0, "wallet", None, "empty")?;
    let action = "host.restore_release_checkpoint";
    let password = json!({"password": "test password"});
    h.ok("host.profile.create", json!({"password":"test password","network":"test"}))?;
    assert_eq!(h.kind(action, json!({}))?, "locked");
    h.ok("host.unlock", password.clone())?;
    let profile = t.0.join("wallet");
    let chain = std::fs::read_dir(&profile).checked()?.map(Result::unwrap)
        .find(|e| e.file_name().to_string_lossy().starts_with("chain-")).checked()?.path();
    let id = chain.file_name().checked()?.to_str().checked()?.strip_prefix("chain-").checked()?;
    let journal = profile.join(format!("wallet-{id}"));
    let backups = profile.join(format!("previous-chain-{id}"));
    h.ok("paycore.chain.bootstrap_genesis", json!({}))?;
    for (name, bytes) in [("own-point.json", "legacy"), ("autonomous-headers-v1.bin", "headers")] {
        std::fs::write(chain.join(name), bytes).checked()?;
    }
    std::fs::create_dir(chain.join("imported-gshp1-v1")).checked()?;
    std::fs::write(chain.join("imported-gshp1-v1/history.proof"), b"corrupt").checked()?;
    assert_eq!(h.ok(action, json!({}))?, json!({"release_selected":true,"locked":true}));
    assert_eq!((*h.status()?.get_or_null("profile")), "locked");
    assert!(journal.is_dir() && !chain.exists());
    let old = std::fs::read_dir(&backups).checked()?.next().checked()?.checked()?.path().join("chain");
    assert_eq!(std::fs::read(old.join("own-point.json")).checked()?, b"legacy");
    assert_eq!(std::fs::read(old.join("autonomous-headers-v1.bin")).checked()?, b"headers");
    assert_eq!(std::fs::read(old.join("imported-gshp1-v1/history.proof")).checked()?, b"corrupt");
    assert!(old.join("genesis-test-v1.intent").is_file());
    h.ok("host.unlock", password)?;
    assert!(chain.is_dir() && !chain.join("genesis-test-v1.intent").exists());
    assert!(!chain.join("own-point.json").exists());
    Ok(())
}

#[test]
fn previous_chain_cleanup_is_scoped_to_the_unlocked_instance() -> TestResult {
    let t = Temp::new("previous-chain")?;
    let mut host = Proc::with_chain(HOST_TEST, &t.0, "wallet", None, "empty")?;
    let password = json!({"password":"offline test password"});
    host.ok("host.profile.create", json!({"password":"offline test password","network":"test"}))?;
    assert_eq!(host.kind("host.previous_chain", json!({}))?, "locked");
    assert_eq!(host.kind("host.delete_previous_chain", json!({"confirmed":true}))?, "locked");
    host.ok("host.unlock", password.clone())?;
    let profile = t.0.join("wallet");
    let chain = std::fs::read_dir(&profile).checked()?
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().starts_with("chain-")).checked()?.path();
    let id = chain.file_name().checked()?.to_str().checked()?.strip_prefix("chain-").checked()?;
    let export_name = format!("test-15-{}", "c".repeat(64));
    let pair = chain.join("history-exports").join(&export_name);
    std::fs::create_dir_all(&pair).checked()?;
    std::fs::write(pair.join("checkpoint.json"), b"point").checked()?;
    std::fs::write(pair.join("history.proof"), b"proof").checked()?;
    let retired = "retired-points-v1/20261128T120000Z-sample";
    std::fs::create_dir_all(chain.join(retired)).checked()?;
    std::fs::write(chain.join(retired).join("own-point.json"), b"retired point").checked()?;
    std::fs::write(chain.join("fixture"), b"old chain").checked()?;
    host.ok("host.restore_release_checkpoint", json!({}))?;
    host.ok("host.unlock", password)?;
    let own = profile.join(format!("previous-chain-{id}"));
    let archived = std::fs::read_dir(&own).checked()?.next().checked()?.checked()?.path();
    let retirement = archived.join(retired).join("own-point.json");
    assert_eq!(std::fs::read(&retirement).checked()?, b"retired point");
    let current = chain.join("current-chain-marker");
    let old_prefix = chain.join("previous-genesis-AbCdE1/autonomous-prefix-v1");
    let old_alternate = chain.join("autonomous-alternative/previous-genesis-AbCdE2/autonomous-prefix-v1");
    let transfer = chain.join("previous-genesis-transfer-AbCdE3/autonomous-prefix-v1");
    let foreign = profile.join(format!("previous-chain-{}/11111111111111111111111111111111/chain", "0".repeat(32)));
    let sibling = own.join("mine-but-unknown");
    for dir in [&old_prefix, &old_alternate, &transfer, &foreign, &sibling] {
        std::fs::create_dir_all(dir).checked()?;
        std::fs::write(dir.join("fixture"), b"data").checked()?;
    }
    std::fs::write(&current, b"live").checked()?;
    // An old build could have reset just before the published pair was
    // relocated. Cleanup still moves that pair out before deleting the chain.
    let older = own.join("33333333333333333333333333333333/chain");
    let old_pair = older.join("history-exports").join(&export_name);
    std::fs::create_dir_all(&old_pair).checked()?;
    std::fs::write(old_pair.join("checkpoint.json"), b"older point").checked()?;
    std::fs::write(old_pair.join("history.proof"), b"older proof").checked()?;
    std::fs::create_dir_all(older.join(retired).join("imported-gshp1-v1")).checked()?;
    std::fs::write(older.join(retired).join("imported-gshp1-v1/history.proof"), b"retired proof").checked()?;
    let old_retirement = older.parent().checked()?.join(retired).join("imported-gshp1-v1/history.proof");
    let before = host.ok("host.previous_chain", json!({}))?;
    // The chain fixture may write its launch configuration before the host stops it.
    let stub_bytes = match std::fs::metadata(archived.join("chain/told")) {
        Ok(found) => found.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => Err(error).checked()?,
    };
    assert_eq!(before, json!({"copies":4,"bytes":52_u64.checked_add(stub_bytes).checked()?,"can_export":true}));
    assert_eq!(host.kind("host.delete_previous_chain", json!({}))?, "invalid_params");
    assert_eq!(host.ok("host.previous_chain", json!({}))?, before);
    assert_eq!(host.ok("host.delete_previous_chain", json!({"confirmed":true,"file_path":foreign}))?,
        json!({"copies":0,"bytes":0,"can_export":true}));
    assert!(!old_prefix.exists() && !old_alternate.exists() && !older.exists());
    assert_eq!(std::fs::read(&retirement).checked()?, b"retired point");
    assert_eq!(std::fs::read(old_retirement).checked()?, b"retired proof");
    for untouched in [&transfer, &foreign, &sibling] {
        assert_eq!(std::fs::read(untouched.join("fixture")).checked()?, b"data");
    }
    assert_eq!(std::fs::read(current).checked()?, b"live");
    let mut preserved = std::fs::read_dir(profile.join(format!("checkpoint-exports-{id}")))
        .checked()?.map(|slot| slot.and_then(|s| std::fs::read(s.path().join(&export_name).join("history.proof"))))
        .collect::<std::io::Result<Vec<_>>>().checked()?;
    preserved.sort_unstable();
    assert_eq!(preserved, vec![b"older proof".to_vec(), b"proof".to_vec()]);
    Ok(())
}

fn profile_file_bytes(root: &Path) -> std::io::Result<std::collections::BTreeMap<PathBuf, Vec<u8>>> {
    let mut out = std::collections::BTreeMap::new();
    for item in std::fs::read_dir(root)? {
        let item = item?;
        let kind = item.file_type()?;
        if kind.is_dir() {
            out.extend(profile_file_bytes(&item.path())?);
        } else if kind.is_file() {
            out.insert(item.path(), std::fs::read(item.path())?);
        }
    }
    Ok(out)
}

#[test]
fn checkpoint_comparison_needs_an_open_profile_and_unambiguous_selection() -> TestResult {
    let t = Temp::new("compare-checkpoint-files")?;
    let mut host = Proc::start(HOST_TEST, &t.0, "wallet", None)?;
    create(&mut host, "test password", &[])?;
    assert_eq!(host.kind("host.preview_checkpoint", json!({}))?, "locked");
    assert_eq!(host.kind("host.install_waypoint", json!({}))?, "locked");
    assert_eq!(host.kind("host.make_own_point", json!({}))?, "locked");
    assert_eq!(host.kind("host.export_checkpoint", json!({}))?, "locked");
    assert_eq!(host.kind("host.import_zerorisk", json!({}))?, "locked");
    host.ok("host.unlock", json!({"password":"test password"}))?;
    let file = t.0.join("chosen file");
    let proof = t.0.join("another file");
    std::fs::write(&file, b"unused").checked()?;
    std::fs::write(&proof, b"unused").checked()?;
    for params in [
        json!({}),
        json!({"checkpoint_path":file,"proof_path":"relative"}),
        json!({"checkpoint_path":file,"proof_path":t.0}),
        json!({"checkpoint_path":file,"proof_path":file}),
        json!({"file_path":"relative"}),
        json!({"file_path":t.0}),
        json!({"checkpoint_path":file,"file_path":file}),
        json!({"proof_path":file,"file_path":file}),
    ] {
        assert_eq!(host.kind("host.install_waypoint",params)?, "invalid_params");
    }
    assert_eq!(host.kind("host.export_checkpoint",json!({"file_path":"relative"}))?, "invalid_params");
    let m3 = t.0.join("header.gsz");
    let m51 = t.0.join("history.gsk51");
    std::fs::write(&m3, b"placeholder").checked()?;
    std::fs::write(&m51, b"placeholder").checked()?;
    let pair = json!({"file_path":m3,"kernel_path":m51,"expected_kind":"gspair51"});
    assert_eq!(host.kind("host.import_zerorisk",pair.clone())?, "checkpoint_import_refused");
    assert_eq!(host.kind("host.import_checkpoint",pair.clone())?, "checkpoint_start_import_disabled");
    assert_eq!(host.kind("host.export_checkpoint",pair)?, "invalid_params");
    assert_eq!(host.kind("host.import_zerorisk",json!({"file_path":m3}))?, "invalid_params");
    let profile = t.0.join("wallet");
    // Windows locks the open journal. Compare the full files between
    // otherwise identical closed sessions.
    host.ok("host.lock", json!({}))?;
    let before = profile_file_bytes(&profile).checked()?;
    host.ok("host.unlock", json!({"password":"test password"}))?;
    for params in [json!({"file_path":file}),json!({"checkpoint_path":file,"proof_path":proof})] {
        assert_eq!(host.kind("host.import_checkpoint",params)?, "checkpoint_start_import_disabled");
    }
    assert_eq!(host.kind("host.make_own_point", json!({"point":{"height":17}}))?, "no_point");
    assert_eq!((*host.status()?.get_or_null("profile")), "unlocked");
    host.ok("host.lock", json!({}))?;
    assert!(profile_file_bytes(&profile).checked()? == before, "the rejected requests changed the profile");
    Ok(())
}

#[test]
#[ignore = "requires fly-chain test-net binary and its isolated synthetic GSHP1 fixture"]
fn host_keeps_sampled_exports_without_installing_them_as_a_starting_point() -> TestResult {
    let engine = std::env::var_os("FLY_TEST_CHAIN_EXEC")
        .or_else(|| std::env::var_os("FLY_TEST_IMPORT_CHAIN")).checked()?;
    let fixture = PathBuf::from(std::env::var_os("FLY_TEST_CHECKPOINT_FIXTURE").checked()?);
    let t = Temp::new("sampled-checkpoint-export")?;
    let mut command = Command::new(HOST_TEST);
    let profile = t.0.join("receiver");
    command.arg("--profile").arg(&profile).arg("--guard-dir").arg(t.0.join("receiver-guard"))
        .arg("--chain").arg(&engine).arg("--chain-peer").arg("127.0.0.1:1");
    let mut wallet = Proc::spawn(command)?;
    wallet.ok("host.profile.create",json!({"password":"isolated test password","network":"automated"}))?;
    wallet.ok("host.unlock",json!({"password":"isolated test password"}))?;

    let point = fixture.join("start.json");
    let proof = fixture.join("start.history");
    let fixture_bundle = t.0.join("initial.gshp");
    let packed = Command::new(&engine)
        .args(["pack-checkpoint","automated"]).arg(&point).arg(&proof).arg(&fixture_bundle)
        .output().checked()?;
    assert!(packed.status.success());
    let info: Value = serde_json::from_slice(&packed.stdout).checked()?;
    assert_eq!(info.get("kind"), Some(&json!("sampled")));
    let height = info.get("height").and_then(Value::as_u64).checked()?;
    let hash = info.get("hash").and_then(Value::as_str).checked()?;

    let chain = std::fs::read_dir(&profile).checked()?.filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("chain-")).checked()?;
    let name = chain.file_name();
    let id = name.to_str().checked()?.strip_prefix("chain-").checked()?;
    let archived = profile.join(format!("previous-chain-{id}/11111111111111111111111111111111/chain"));
    let retained = archived.join("history-exports").join(format!("automated-{height}-{hash}"));
    std::fs::create_dir_all(&retained).checked()?;
    std::fs::copy(&point, retained.join("checkpoint.json")).checked()?;
    std::fs::copy(&proof, retained.join("history.proof")).checked()?;
    assert_eq!(wallet.ok("host.previous_chain",json!({}))?.get("can_export"), Some(&json!(true)));
    assert_eq!(wallet.ok("host.delete_previous_chain",json!({"confirmed":true}))?,
        json!({"copies":0,"bytes":0,"can_export":true}));
    assert!(!archived.exists());

    let bundle = t.0.join("arbitrary filename.gshp");
    assert_eq!(wallet.ok("host.export_preserved_checkpoint",json!({"file_path":bundle}))?.get("height"),
        Some(&json!(height)));
    assert_eq!(wallet.kind("host.export_preserved_checkpoint",json!({"file_path":bundle}))?,
        "checkpoint_export_refused");
    for params in [json!({"file_path":bundle}),json!({"checkpoint_path":point,"proof_path":proof})] {
        assert_eq!(wallet.kind("host.import_checkpoint",params)?, "checkpoint_start_import_disabled");
    }
    assert_eq!(wallet.status()?.get("profile"), Some(&json!("unlocked")));
    assert!(!chain.path().join("imported-gshp1-v1").exists());
    assert!(!chain.path().join("waypoint-v1").exists());
    assert_eq!(wallet.end()?.0, 0);
    Ok(())
}

#[test]
fn suspend_revokes_only_the_temporary_reader_and_rejects_stale_approvals() -> TestResult {
    let tmp = Temp::new("suspend-reader")?;
    let chain = Chain::new(&tmp.0)?;
    let mut args = Command::new(HOST_TEST);
    args.arg("--managed-test-route").arg("--profile").arg(tmp.0.join("p"))
        .arg("--guard-dir").arg(tmp.0.join("p-guard"))
        .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?)
        .arg("--transport").arg(STUB).arg("--relay").arg(tmp.relay()?);
    let mut host = Proc::spawn(args)?;
    let password = "local-suspend-reader-fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    host.ok("paycore.identity.create", json!({}))?;
    let pending = host.ok("host.connection", json!({}))?;
    assert_eq!(host.kind("host.connection", json!({"action":"sync_over_tor","enabled":false,
        "confirmed":true,"expected_revision":pending.get_or_null("revision")}))?, "invalid_params");
    let grant = host.ok("host.connection", json!({"action":"checking","temporary_sync":true,
        "consent":true,"temporary_only":true,"sync_over_tor":true}))?;
    wait_for("temporary reader attached", || Ok(host.chain_phase()? == "ready"))?;
    assert_eq!(chain.processes()?.len(), 1);
    let old = grant.get_or_null("revision");
    let suspended = host.ok("host.window.suspend", json!({}))?;
    let state = suspended.get_or_null("connection");
    assert_eq!(state.get_or_null("temporary_sync"), false);
    assert_ne!(state.get_or_null("revision"), old);
    assert_eq!(state.get_or_null("way"), "pending");
    assert_eq!(state.get_or_null("sync_over_tor"), true);
    wait_for("temporary reader detached on suspend", || Ok(chain.processes()?.is_empty()))?;
    assert_eq!(host.kind("host.connection", json!({"action":"renew_temporary_sync","expected_revision":old}))?, "locked");
    assert_eq!(host.kind("host.unlock", json!({"password":"incorrect password"}))?, "wrong_password");
    let twice = host.ok("host.window.suspend", json!({}))?;
    assert_eq!(twice.get_or_null("connection").get_or_null("revision"), state.get_or_null("revision"));
    assert_eq!(host.ok("host.unlock", json!({"password":password}))?.get_or_null("resumed"), true);
    assert_eq!(host.kind("host.connection", json!({"action":"renew_temporary_sync","expected_revision":old}))?, "connection_changed");
    assert_eq!(host.kind("host.connection", json!({"action":"checking","sync_over_tor":false,
        "expected_revision":state.get_or_null("revision")}))?, "invalid_params");
    assert_eq!(host.chain_phase()?, "down");
    assert!(chain.processes()?.is_empty());
    assert_eq!(host.status()?.get_or_null("transport").get_or_null("starts"), 0);
    assert_eq!(host.ok("paycore.wallet.chain_status", json!({}))?.get_or_null("signing_wait"), "connection");

    let permanent = host.ok("host.connection", json!({"action":"direct","consent":true}))?;
    assert_eq!(host.kind("host.connection", json!({"action":"sync_over_tor","enabled":true,
        "confirmed":true,"expected_revision":permanent.get_or_null("revision")}))?, "invalid_params");
    wait_for("permanent reader attached", || Ok(host.chain_phase()? == "ready"))?;
    let active = chain.processes()?;
    assert_eq!(active.len(), 1);
    let suspended = host.ok("host.window.suspend", json!({}))?;
    assert_eq!(suspended.get_or_null("connection").get_or_null("revision"), permanent.get_or_null("revision"));
    assert_eq!(host.ok("host.unlock", json!({"password":password}))?.get_or_null("resumed"), true);
    assert_eq!(host.chain_phase()?, "ready");
    assert_eq!(chain.processes()?, active);
    Ok(())
}

#[test]
fn suspended_android_window_requires_password_and_keeps_the_reserved_payment() -> TestResult {
    let tmp = Temp::new("android-suspended")?;
    let mut h = Proc::start(HOST_TEST, &tmp.0, "payer", None)?;
    let unlock = json!({"password":"local suspended window fixture"});
    h.ok("host.window.suspend", json!({}))?;
    assert_eq!(h.status()?.get("profile"), Some(&json!("none")));
    h.ok("host.profile.create", json!({
        "network":"test", "password":unlock.get("password"),
        "test":{"funds":[(5 * GRIN).to_string()]}
    }))?;
    h.ok("host.unlock", unlock.clone())?;
    let intent = h.ok("paycore.send.intent", json!({}))?;
    let op = intent.get("intent_id").and_then(Value::as_str).checked()?;
    let amount = GRIN.to_string();
    let quote = h.ok("paycore.send.quote", json!({"amount":amount}))?;
    h.ok("paycore.send.prepare", json!({"intent_id":op, "amount":amount,
        "expected_amount":quote.get("amount"), "expected_fee":quote.get("fee")}))?;
    let reserved = h.ok("paycore.balance", json!({}))?.get("reserved").cloned().checked()?;
    for _ in 0..2 {
        h.ok("host.window.suspend", json!({}))?;
        assert_eq!(h.status()?.get("profile"), Some(&json!("locked")));
        assert_eq!(h.kind("host.unlock", json!({"password":"not the password"}))?, "wrong_password");
        for method in ["paycore.balance", "paycore.send.intent", "paycore.send.prepare",
            "paycore.send.broadcast", "paycore.delivery.pump", "paycore.send.pump", "paycore.delivery.reply",
            "paycore.send.cancel", "paycore.send.status", "host.exchange.fund", "host.identity.export",
            "other_coins.send", "host.profile.mnemonic", "paycore.chain.checkpoint_control"] {
            assert_eq!(h.kind(method, json!({"op":op}))?, "locked", "{method}");
        }
    }
    assert_eq!(h.ok("host.unlock", unlock.clone())?.get("resumed"), Some(&json!(true)));
    assert_eq!(h.ok("paycore.balance", json!({}))?.get("reserved"), Some(&reserved));
    h.ok("paycore.send.status", json!({"op":op}))?;
    h.ok("host.window.suspend", json!({}))?;
    h.ok("host.lock", json!({}))?;
    assert!(h.ok("host.unlock", unlock)?.get("resumed").is_none());
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

/// A profile exists only after it was created, opens only with its
/// password, and while it is locked the core answers nothing.
#[test]
fn a_profile_opens_only_with_its_password() -> TestResult {
    let t = Temp::new("open")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", None)?;
    let st = h.status()?;
    assert_eq!((&(*st.get_or_null("profile")), &(*st.get_or_null("network"))), (&json!("none"), &Value::Null));
    assert_eq!((*st.get_or_null("transport")), json!({"available": false, "configured": false, "route_settings": null, "direct_chat": false, "socks_chat": false, "payments_without_tor": false, "relay_count": 0, "chat_relay_count": 0, "phase": "none", "error": null, "problem": null, "problem_channel": null, "starts": 0}));
    assert_eq!(h.kind("paycore.balance", json!({}))?, "locked");
    assert_eq!(h.kind("host.unlock", json!({"password": "pw one"}))?, "no_profile");
    assert_eq!(h.kind("host.profile.create", json!({"password": "", "network": "automated"}))?, "invalid_params");
    assert_eq!(h.kind("host.profile.create", json!({"password": "pw one", "network": "moon"}))?, "invalid_params");
    assert_eq!(h.kind("host.profile.create", json!({"network": "automated"}))?, "invalid_params");
    assert_eq!((*h.status()?.get_or_null("profile")), "none", "a refused creation leaves no profile");

    let phrase = create(&mut h, "pw one", &[])?;
    assert_eq!(phrase.split(' ').count(), 24);
    let st = h.status()?;
    assert_eq!((&(*st.get_or_null("profile")), &(*st.get_or_null("network"))), (&json!("locked"), &json!("automated")));
    assert_eq!(h.kind("host.profile.create", json!({"password": "x", "network": "automated"}))?, "profile_exists");
    assert_eq!(
        h.kind("host.profile.restore", json!({"password": "x", "network": "automated", "mnemonic": phrase}))?,
        "profile_exists"
    );
    assert_eq!(h.kind("paycore.balance", json!({}))?, "locked", "created is not unlocked");

    assert_eq!(h.kind("host.unlock", json!({"password": "pw onf"}))?, "wrong_password");
    assert_eq!(h.kind("host.unlock", json!({}))?, "invalid_params");
    assert_eq!(h.kind("paycore.balance", json!({}))?, "locked");
    let opened = h.ok("host.unlock", json!({"password": "pw one"}))?;
    // "caught_up": the blocks a profile starts with are not steps the guard
    // is moved for; it follows at the next opening
    assert_eq!(opened, json!({"guard": "caught_up", "guard_key": "existing", "recovered": false, "word_count": 24}));
    assert_eq!((*h.status()?.get_or_null("profile")), "unlocked");
    assert_eq!(h.kind("host.unlock", json!({"password": "pw one"}))?, "already_unlocked");
    assert_eq!((*h.ok("paycore.balance", json!({}))?.get_or_null("spendable")), "0");
    assert_eq!(h.kind("paycore.delivery.pump", json!({}))?, "no_mailbox", "no transport was given");

    // the phrase is shown again only for the password
    assert_eq!((*h.ok("host.profile.mnemonic", json!({"password": "pw one"}))?.get_or_null("mnemonic")), phrase.as_str());
    assert_eq!(h.kind("host.profile.mnemonic", json!({"password": "pw two"}))?, "wrong_password");
    assert_eq!(h.kind("host.profile.mnemonic", json!({}))?, "invalid_params");

    h.ok("host.lock", json!({}))?;
    assert_eq!((*h.status()?.get_or_null("profile")), "locked");
    assert_eq!(h.kind("paycore.balance", json!({}))?, "locked");
    h.ok("host.lock", json!({}))?;

    // a new password: the old one stops working, nothing else changes
    assert_eq!(
        h.kind("host.profile.change_password", json!({"password": "nope", "new_password": "pw two"}))?,
        "wrong_password"
    );
    assert_eq!(h.kind("host.profile.change_password", json!({"password": "pw one"}))?, "invalid_params");
    h.ok("host.profile.change_password", json!({"password": "pw one", "new_password": "pw two"}))?;
    assert_eq!(h.kind("host.unlock", json!({"password": "pw one"}))?, "wrong_password");
    assert_eq!((*h.ok("host.unlock", json!({"password": "pw two"}))?.get_or_null("recovered")), false);
    assert_eq!((*h.ok("host.profile.mnemonic", json!({"password": "pw two"}))?.get_or_null("mnemonic")), phrase.as_str());

    // the interface goes away: the host locks and ends by itself
    assert_eq!(h.end()?, (0, String::new()));
    // and the profile is free for the next host
    let mut again = Proc::start(HOST_TEST, &t.0, "p", None)?;
    assert_eq!((*again.ok("host.unlock", json!({"password": "pw two"}))?.get_or_null("guard")), "match");
    // while that one has it open, a second host cannot open it
    let mut second = Proc::start(HOST_TEST, &t.0, "p", None)?;
    assert_eq!(second.kind("host.unlock", json!({"password": "pw two"}))?, "profile_busy");
    assert_eq!(second.kind("host.unlock", json!({"password": "pw two", "reset_guard": true}))?, "profile_busy");
    assert_eq!(second.kind("host.profile.change_password", json!({"password": "pw two", "new_password": "pw three"}))?, "profile_busy");
    let mut words = phrase.split_whitespace();
    let typed = format!("1 {} 2 {}", words.next().checked()?, words.next().checked()?);
    assert_eq!(second.kind("host.profile.delete", json!({"password": "pw two", "words": typed}))?, "profile_busy");
    assert_eq!((*second.status()?.get_or_null("profile")), "locked");
    assert_eq!((*again.ok("paycore.balance", json!({}))?.get_or_null("spendable")), "0");
    again.ok("host.lock", json!({}))?;
    second.ok("host.profile.change_password", json!({"password": "pw two", "new_password": "pw three"}))?;
    assert_eq!(again.kind("host.profile.change_password", json!({"password": "pw two", "new_password": "pw four"}))?, "wrong_password");
    assert_eq!((*again.ok("host.unlock", json!({"password": "pw three"}))?.get_or_null("guard")), "match");
    Ok(())
}

#[test]
fn invalid_messenger_settings_disable_only_the_messenger() -> TestResult {
    let t = Temp::new("invalid-messenger")?;
    std::fs::write(t.0.join("nostr-route.json"), b"{").checked()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&t.relay()?))?;
    create(&mut h, "local password", &[])?;
    h.ok("host.unlock", json!({"password":"local password"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("paycore.balance", json!({}))?;
    let st = h.status()?;
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("phase")), "down");
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("direct_chat")), false);
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("starts")), 0);
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("error")), "the saved messenger settings cannot be read");
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

#[test]
fn nostr_reconfigures_only_its_mailbox_and_uses_the_saved_policy() -> TestResult {
    let t = Temp::new("live-nostr-route")?;
    let mut command = Command::new(HOST_TEST);
    command
        .arg("--profile").arg(t.0.join("p"))
        .arg("--guard-dir").arg(t.0.join("p-guard"))
        .arg("--transport").arg(STUB)
        .arg("--relay").arg(t.relay()?)
        .arg("--nostr-off");
    let mut h = Proc::spawn(command)?;
    create(&mut h, "pw", &[5 * GRIN, 5 * GRIN])?;
    h.ok("host.unlock", json!({"password":"pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("paycore.contacts.set", json!({"key":SOMEBODY,"name":"contact"}))?;
    let address = h.ok("paycore.address", json!({}))?;
    assert_eq!(h.phase()?, "none");
    assert!(transports(&t.0)?.is_empty());

    let tor = json!({"direct_chat":false,"relay":"","chat_relay":"","socks_proxy":"","payments_without_tor":false});
    let activate = json!({"enabled":true,"route_settings":tor});
    let enabled = h.ok("host.nostr", activate.clone())?;
    assert_eq!(enabled.pointer("/configured"), Some(&json!(true)));
    assert_eq!(enabled.pointer("/direct_chat"), Some(&json!(false)));
    wait_for("the relay after live enable", || Ok(h.phase()? == "ready"))?;
    let first = transports(&t.0)?;
    assert_eq!(first.len(), 1);
    h.ok("host.nostr", activate.clone())?;
    assert_eq!(transports(&t.0)?, first, "applying the same route leaves the helper running");
    let trouble = t.0.join("relay").join("trouble");
    std::fs::write(&trouble, "unavailable").checked()?;
    let prepared = h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":SOMEBODY}))?;
    let operation = prepared.get_or_null("op").clone();
    let config = t.0.join("nostr-route.json");
    let direct = json!({"direct_chat":true,"relay":"","chat_relay":"","socks_proxy":"","payments_without_tor":false});
    std::fs::write(&config, direct.to_string()).checked()?;
    assert_eq!(h.kind("host.nostr", activate.clone())?, "invalid_params");
    assert_eq!(h.phase()?, "none");
    assert!(transports(&t.0)?.is_empty());
    let changed = h.ok("host.nostr", json!({"enabled":true,"route_settings":direct}))?;
    assert_eq!(changed.pointer("/direct_chat"), Some(&json!(true)));
    assert_eq!(changed.pointer("/payments_without_tor"), Some(&json!(false)));
    wait_for("the relay after live route change", || Ok(h.phase()? == "ready"))?;
    std::fs::remove_file(&trouble).checked()?;
    h.ok("paycore.delivery.pump", json!({"now":true}))?;
    let params = json!({"op":operation});
    assert_ne!(h.ok("paycore.send.status", params.clone())?.pointer("/delivery"), Some(&json!("relay_accepted")));

    std::fs::write(&config, "{").checked()?;
    assert_eq!(h.kind("host.nostr", activate.clone())?, "invalid_params");
    assert!(transports(&t.0)?.is_empty());
    let disabled = h.ok("host.nostr", json!({"enabled":false}))?;
    assert_eq!(disabled.pointer("/configured"), Some(&json!(false)));
    assert_eq!(disabled.pointer("/phase"), Some(&json!("none")));
    assert_eq!(h.status()?.pointer("/profile"), Some(&json!("unlocked")));
    assert_eq!(h.ok("paycore.address", json!({}))?, address);

    std::fs::remove_file(config).checked()?;
    h.ok("host.nostr", activate)?;
    wait_for("the relay after restoring the Tor route", || Ok(h.phase()? == "ready"))?;
    h.ok("paycore.delivery.pump", json!({"now":true}))?;
    assert_eq!(h.ok("paycore.send.status", params)?.pointer("/delivery"), Some(&json!("relay_accepted")));
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

#[test]
fn switching_to_direct_chat_keeps_existing_and_new_payments_off_that_route() -> TestResult {
    let t = Temp::new("chat-route")?;
    let relay = t.relay()?;
    let trouble = t.0.join("relay").join("trouble");
    std::fs::write(&trouble, "unavailable").checked()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    create(&mut h, "pw", &[5 * GRIN, 5 * GRIN])?;
    h.ok("host.unlock", json!({"password":"pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("paycore.contacts.set", json!({"key":SOMEBODY,"name":"contact"}))?;
    wait_for("ready", || Ok(h.phase()? == "ready"))?;
    let pending = h.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":SOMEBODY}))?;
    assert_eq!(h.end()?.0, 0);
    std::fs::remove_file(&trouble).checked()?;
    std::fs::write(t.0.join("nostr-route.json"), br#"{"direct_chat":true,"relay":""}"#).checked()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    h.ok("host.unlock", json!({"password":"pw"}))?;
    wait_for("ready for direct chat", || Ok(h.phase()? == "ready"))?;
    assert_eq!((*(*h.status()?.get_or_null("transport")).get_or_null("direct_chat")), true);
    h.ok("paycore.delivery.pump", json!({"now":true}))?;
    assert_ne!((*h.ok("paycore.send.status", json!({"op":(*pending.get_or_null("op"))}))?.get_or_null("delivery")), "relay_accepted");
    assert!(h.call("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":SOMEBODY}))?.is_err());
    for entry in std::fs::read_dir(t.0.join("relay")).checked()? {
        assert!(!entry.checked()?.path().extension().is_some_and(|x| x == "msg"));
    }
    assert_eq!(h.end()?.0, 0);
    Ok(())
}

/// The recovery phrase is the wallet: restored elsewhere it gives the same
/// keys. Anything that is not a phrase is refused.
#[test]
fn the_phrase_restores_the_same_wallet() -> TestResult {
    let t = Temp::new("restore")?;
    let mut a = Proc::start(HOST_TEST, &t.0, "a", None)?;
    let phrase = create(&mut a, "pw", &[])?;
    a.ok("host.unlock", json!({"password": "pw"}))?;
    let address = a.ok("paycore.address", json!({}))?.get_or_null("address").clone();

    let mut b = Proc::start(HOST_TEST, &t.0, "b", None)?;
    for bad in ["", "abandon", &phrase[..phrase.len() - 1], &format!("{phrase} zoo"), &"a ".repeat(600)] {
        assert_eq!(
            b.kind("host.profile.restore", json!({"password": "other", "network": "automated", "mnemonic": bad}))?,
            "bad_mnemonic",
            "{bad:?}"
        );
    }
    assert_eq!(b.kind("host.profile.restore", json!({"password": "other", "network": "automated"}))?, "invalid_params");
    assert_eq!((*b.status()?.get_or_null("profile")), "none");
    // typed with capitals and uneven spaces
    let typed = format!("  {}  ", phrase.to_uppercase().replace(' ', "   "));
    assert_eq!(
        b.ok("host.profile.restore", json!({"password": "other", "network": "automated", "mnemonic": typed}))?,
        json!({})
    );
    b.ok("host.unlock", json!({"password": "other"}))?;
    assert_eq!((*b.ok("paycore.address", json!({}))?.get_or_null("address")), address);
    assert_eq!((*b.ok("host.profile.mnemonic", json!({"password": "other"}))?.get_or_null("mnemonic")), phrase.as_str());

    // a different phrase is a different wallet
    let mut c = Proc::start(HOST_TEST, &t.0, "c", None)?;
    let other = create(&mut c, "pw", &[])?;
    assert_ne!(other, phrase);
    c.ok("host.unlock", json!({"password": "pw"}))?;
    assert_ne!((*c.ok("paycore.address", json!({}))?.get_or_null("address")), address);
    Ok(())
}

/// The whole road: two hosts, two transport processes, one payment. The
/// transport is started by the host when the profile has an identity,
/// follows the profile's lock, and no secret of the wallet is left in any
/// file in readable form.
#[test]
fn a_payment_crosses_between_two_hosts() -> TestResult {
    let t = Temp::new("pay")?;
    let relay = t.relay()?;
    let mut a = Proc::start(HOST_TEST, &t.0, "a", Some(&relay))?;
    let mut b = Proc::start(HOST_TEST, &t.0, "b", Some(&relay))?;
    let phrase_a = create(&mut a, "password of a", &[5 * GRIN, 3 * GRIN])?;
    create(&mut b, "password of b", &[])?;
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    assert_eq!((*a.ok("paycore.balance", json!({}))?.get_or_null("spendable")), (8 * GRIN).to_string());
    let st = a.status()?;
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("configured")), true);
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("phase")), "none", "no identity, no transport");
    assert!(transports(&t.0)?.is_empty());

    let ida = a.ok("paycore.identity.create", json!({}))?;
    let idb = b.ok("paycore.identity.create", json!({}))?;
    wait_for("both transports", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    assert_eq!(transports(&t.0)?.len(), 2);
    a.ok("paycore.contacts.set", json!({"key": (*idb.get_or_null("public")), "name": "b"}))?;
    b.ok("paycore.contacts.set", json!({"key": (*ida.get_or_null("public")), "name": "a"}))?;
    wait_for("both transports again", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    wait_for("the old transports to end", || Ok(transports(&t.0)?.len() == 2))?;

    b.ok("paycore.receive.set_auto", json!({"on": true}))?;
    let p = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": (*idb.get_or_null("public"))}))?;
    wait_for("the reply to be held", || {
        Ok(a.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*e.get_or_null("params").get_or_null("event").get_or_null("kind")) == "reply_held" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op"))))
    })?;
    assert!(a.events.lock().checked()?.iter().all(|e| e["method"] == "paycore.event"));
    assert!(b
        .events
        .lock()
        .checked()?
        .iter()
        .any(|e| (*(*(*e.get_or_null("params")).get_or_null("event")).get_or_null("kind")) == "payment_answered"));
    // nothing is signed until the user confirms
    let st = a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("reply_held"))), (&json!("prepared"), &json!(true)));
    let fin = a.ok("paycore.send.finalize_held", json!({"op": (*p.get_or_null("op"))}))?;
    assert!((*fin.get_or_null("tx")).as_str().checked()?.len() > 100);

    // no secret of the wallet in any file, as text or as hex
    // 0.5.0: the message key leaves only for the password, never by the wallet's own request
    assert!(a.call("host.profile.verify_password", json!({"password": "password of b"}))?.is_err());
    assert_eq!(a.ok("host.profile.verify_password", json!({"password": "password of a"}))?, json!({}));
    assert!(a.call("paycore.identity.export", json!({}))?.is_err());
    assert!(a.call("host.identity.export", json!({"password": "password of b"}))?.is_err());
    let nsec = a.ok("host.identity.export", json!({"password": "password of a"}))?.get_or_null("nsec").as_str().checked()?.to_string();
    let mut all = Vec::new();
    files(&t.0, &mut all)?;
    assert!(all.len() > 6);
    let words: Vec<&str> = phrase_a.split(' ').collect();
    for (path, content) in &all {
        let text = String::from_utf8_lossy(content);
        for secret in ["password of a", "password of b", &nsec, &words.get(..3).checked()?.join(" ")] {
            assert!(!text.contains(secret), "{secret:?} in {path:?}");
        }
    }

    // locking ends the transport of that profile and no other
    let before = transports(&t.0)?;
    a.ok("host.lock", json!({}))?;
    assert_eq!(a.phase()?, "none");
    wait_for("the transport of a to end", || Ok(transports(&t.0)?.len() == 1))?;
    assert!(before.contains(transports(&t.0)?.first().checked()?));
    assert_eq!(b.phase()?, "ready");
    // unlocking starts it again; the identity is in the journal
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the transport of a to return", || Ok(a.phase()? == "ready"))?;
    assert_eq!((*a.ok("paycore.identity.get", json!({}))?.get_or_null("public")), (*ida.get_or_null("public")));
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "finalized");
    // the interface goes away: the transports go with their hosts
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    wait_for("every transport to end", || Ok(transports(&t.0)?.is_empty()))?;
    Ok(())
}
/// K151-K158 across processes: two hosts, each with its own Tor process
/// and its own Tor directory. A payment to an address is asked about in
/// the recipient's window, answered, and waits for the sender's signature.
/// Locking a wallet ends its Tor process and no other.
/// The Tor bridges the user chose reach the process that uses Tor, as they
/// were written. No file is no bridges. A file that is there and cannot be
/// used is never taken for "no bridges": the process is told so, and Tor
/// does not come up rather than be reached directly.
#[test]
fn the_users_tor_bridges_reach_the_process_that_uses_tor() -> TestResult {
    let t = Temp::new("tor-bridges")?;
    let lines = "# chosen in the window\nobfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=abc iat-mode=0\n\n198.51.100.25:443 7DD62766BF2052432051D7B7E08A22F7E34A4543\n";
    let file = t.0.join("tor-bridges.txt");
    std::fs::write(&file, lines).checked()?;
    let mut a = Proc::with_onion_and_bridges(HOST_TEST, &t.0, "a", &file)?;
    create(&mut a, "password of a", &[])?;
    assert_eq!((*a.status()?.get_or_null("tor_bridges")), json!({"lines": 2, "usable": true}));
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the Tor process of a", || Ok((*a.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    let seen = only_dir(&t.0.join("a"), "onion-")?.join("tor-bridges.seen");
    assert_eq!(std::fs::read_to_string(&seen).checked()?, lines);

    // without the argument, and with a file that is not there: none
    let mut b = Proc::with_onion(HOST_TEST, &t.0, "b")?;
    let mut c = Proc::with_onion_and_bridges(HOST_TEST, &t.0, "c", &t.0.join("no-such-file.txt"))?;
    for (host, password) in [(&mut b, "password of b"), (&mut c, "password of c")] {
        create(host, password, &[])?;
        assert_eq!((*host.status()?.get_or_null("tor_bridges")), json!({"lines": 0, "usable": true}));
        host.ok("host.unlock", json!({"password": password}))?;
        wait_for("a Tor process without bridges", || Ok((*host.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    }
    assert!(!only_dir(&t.0.join("b"), "onion-")?.join("tor-bridges.seen").exists());
    assert!(!only_dir(&t.0.join("c"), "onion-")?.join("tor-bridges.seen").exists());

    // a folder where the file should be: the choice cannot be read
    let odd = t.0.join("a-folder");
    std::fs::create_dir_all(&odd).checked()?;
    let mut d = Proc::with_onion_and_bridges(HOST_TEST, &t.0, "d", &odd)?;
    create(&mut d, "password of d", &[])?;
    assert_eq!((*d.status()?.get_or_null("tor_bridges")), json!({"lines": 1, "usable": false}));
    d.ok("host.unlock", json!({"password": "password of d"}))?;
    wait_for("the Tor process of d to say why", || {
        let s = d.ok("paycore.onion.status", json!({}))?;
        Ok((*s.get_or_null("phase")) != "listening" && s.get_or_null("problem").as_str().is_some_and(|p| p.contains("bridges")))
    })?;
    assert_eq!(std::fs::read_to_string(only_dir(&t.0.join("d"), "onion-")?.join("tor-bridges.seen")).checked()?, "unusable");
    assert_ne!((*d.ok("paycore.onion.status", json!({}))?.get_or_null("phase")), "listening");

    // one choice for everything that uses Tor: the chain process, the message
    // transport and the address process are each handed the same lines
    let mut command = Command::new(HOST_TEST);
    command
        .arg("--profile")
        .arg(t.0.join("e"))
        .arg("--guard-dir")
        .arg(t.0.join("e-guard"))
        .arg("--chain")
        .arg(CHAIN)
        .arg("--transport")
        .arg(STUB)
        .arg("--relay")
        .arg("wss://relay.example")
        .arg("--onion")
        .arg(ONION)
        .arg("--tor-bridges")
        .arg(&file);
    let mut e = Proc::spawn(command)?;
    create(&mut e, "password of e", &[])?;
    e.ok("host.unlock", json!({"password": "password of e"}))?;
    e.ok("paycore.identity.create", json!({}))?;
    let mut found = Vec::new();
    wait_for("the three processes of e to be handed the bridges", || {
        // As on a sleeping phone, do not poll paycore.onion.status.
        found.clear();
        seen_under(&t.0.join("e"), &mut found);
        Ok(found.len() >= 3)
    })?;
    assert_eq!(found.len(), 3, "{found:?}");
    for path in &found {
        assert_eq!(std::fs::read_to_string(path).checked()?, lines, "{path:?}");
    }

    // K201: the owner changes the bridges while the wallet is open. The host
    // is told "now" and starts each of the three anew on the new lines: no
    // restart of the wallet and no password again
    let new_lines = "obfs4 203.0.113.9:443 0123456789ABCDEF0123456789ABCDEF01234567 cert=xyz iat-mode=0\n";
    std::fs::write(&file, new_lines).checked()?;
    assert_eq!(e.ok("host.tor.bridges", json!({}))?, json!({"lines": 1, "usable": true}));
    wait_for("the three processes of e to be started anew on the new lines", || {
        found.clear();
        seen_under(&t.0.join("e"), &mut found);
        Ok(found.len() == 3 && found.iter().all(|p| std::fs::read_to_string(p).is_ok_and(|text| text == new_lines)))
    })?;
    // the wallet stayed open
    e.ok("paycore.balance", json!({}))?;
    // told of a choice that cannot be read, the host says so, as at its start
    assert_eq!(d.ok("host.tor.bridges", json!({}))?, json!({"lines": 1, "usable": false}));
    Ok(())
}

#[test]
fn a_payment_to_an_address_crosses_between_two_hosts() -> TestResult {
    let t = Temp::new("onion")?;
    let mut a = Proc::with_onion(HOST_TEST, &t.0, "a")?;
    let mut b = Proc::with_onion(HOST_TEST, &t.0, "b")?;
    let phrase_a = create(&mut a, "password of a", &[5 * GRIN, 3 * GRIN])?;
    create(&mut b, "password of b", &[])?;
    assert_eq!((*(*a.status()?.get_or_null("onion")).get_or_null("configured")), true);
    // a locked wallet has no Tor: its address key is not there to give
    assert_eq!(a.kind("paycore.onion.status", json!({}))?, "locked");
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    b.ok("host.unlock", json!({"password": "password of b"}))?;
    wait_for("both Tor processes", || {
        Ok((*a.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening" && (*b.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening")
    })?;
    // each wallet keeps Tor's files in a directory of its own
    let (dir_a, dir_b) = (only_dir(&t.0.join("a"), "onion-")?, only_dir(&t.0.join("b"), "onion-")?);
    assert_ne!(dir_a, dir_b);

    let to = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let p = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    assert_eq!((*a.ok("paycore.onion.send", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "posted");
    // the recipient does not know the sender: the user is asked
    wait_for("the payment to wait for b", || Ok(!b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty()))?;
    let ask = b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    assert_eq!((*ask.get_or_null("amount")), GRIN.to_string());
    assert_eq!((*ask.get_or_null("known_sender")), false);
    assert!(b.events.lock().checked()?.iter().any(|e| (*(*e.get_or_null("params")).get_or_null("source")) == "onion" && (*(*(*e.get_or_null("params")).get_or_null("event")).get_or_null("kind")) == "needs_approval"));
    let reply = b.ok("paycore.onion.accept", json!({"id": (*ask.get_or_null("id")), "slate_id": (*ask.get_or_null("slate_id"))}))?;
    assert!((*reply.get_or_null("slate")).as_str().checked()?.len() > 100);
    assert_eq!((*reply.get_or_null("reply_queued")), true);
    wait_for("the reply to be held", || {
        Ok(a.events
            .lock()
            .checked()?
            .iter()
            .any(|e| (*e.get_or_null("params").get_or_null("source")) == "onion" && (*e.get_or_null("params").get_or_null("event").get_or_null("kind")) == "reply_held" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op"))))
    })?;
    // nothing is signed until the user confirms
    let st = a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("reply_held"))), (&json!("prepared"), &json!(true)));
    let fin = a.ok("paycore.send.finalize_held", json!({"op": (*p.get_or_null("op"))}))?;
    assert!((*fin.get_or_null("tx")).as_str().checked()?.len() > 100);
    assert!(!(*fin.get_or_null("payment_proof")).is_null());

    // a payment nobody takes: the sender is told, the payment stays as it was
    let q = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    a.ok("paycore.onion.send", json!({"op": (*q.get_or_null("op"))}))?;
    wait_for("the second payment to wait for b", || Ok(!b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty()))?;
    let ask = b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    b.ok("paycore.onion.decline", json!({"id": (*ask.get_or_null("id"))}))?;
    wait_for("the refusal to reach a", || {
        Ok(a.ok("paycore.onion.status", json!({}))?.get_or_null("sends").as_array().checked()?.iter().any(|s| (*s.get_or_null("op")) == (*q.get_or_null("op")) && (*s.get_or_null("state")) == "failed"))
    })?;
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*q.get_or_null("op"))}))?.get_or_null("state")), "prepared");

    // A Tor restart ends the waiting connection and its manual approval.
    a.ok("paycore.send.cancel", json!({"op": (*q.get_or_null("op"))}))?;
    let old = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    a.ok("paycore.onion.send", json!({"op": (*old.get_or_null("op"))}))?;
    wait_for("a request before the Tor restart", || Ok(!b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").as_array().checked()?.is_empty()))?;
    let old_ask = b.ok("paycore.onion.status", json!({}))?.get_or_null("asks").get_or_null(0).clone();
    b.ok("host.tor.bridges", json!({}))?;
    wait_for("b's new Tor session", || Ok((*b.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    a.ok("paycore.send.cancel", json!({"op": (*old.get_or_null("op"))}))?;
    let current = a.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "proof_to": to}))?;
    let current_id = a.ok("paycore.send.review", json!({"op": (*current.get_or_null("op"))}))?.get_or_null("slate_id").clone();
    a.ok("paycore.onion.send", json!({"op": (*current.get_or_null("op"))}))?;
    let mut current_ask = Value::Null;
    wait_for("a request in the new Tor session", || {
        let status = b.ok("paycore.onion.status", json!({}))?;
        let Some(ask) = status.get_or_null("asks").as_array().checked()?.iter().find(|ask| (*ask.get_or_null("slate_id")) == current_id) else {
            return Ok(false);
        };
        current_ask = ask.clone();
        Ok(true)
    })?;
    assert_ne!((*current_ask.get_or_null("id")), (*old_ask.get_or_null("id")));
    let decision = json!({"id": (*old_ask.get_or_null("id")), "slate_id": (*old_ask.get_or_null("slate_id"))});
    assert_eq!(b.kind("paycore.onion.accept", decision)?, "refused");
    let decision = json!({"id": (*current_ask.get_or_null("id")), "slate_id": (*current_ask.get_or_null("slate_id"))});
    assert_eq!((*b.ok("paycore.onion.accept", decision)?.get_or_null("reply_queued")), true);

    // no secret of the wallet in any file - Tor's directories included
    let mut all = Vec::new();
    files(&t.0, &mut all)?;
    let words: Vec<&str> = phrase_a.split(' ').collect();
    for (path, content) in &all {
        let text = String::from_utf8_lossy(content);
        for secret in ["password of a", "password of b", &words.get(..3).checked()?.join(" ")] {
            assert!(!text.contains(secret), "{secret:?} in {path:?}");
        }
    }

    // locking ends the Tor process of that wallet and no other
    a.ok("host.lock", json!({}))?;
    assert_eq!(a.kind("paycore.onion.status", json!({}))?, "locked");
    assert_eq!((*b.ok("paycore.onion.status", json!({}))?.get_or_null("phase")), "listening");
    a.ok("host.unlock", json!({"password": "password of a"}))?;
    wait_for("the Tor process of a to return", || Ok((*a.ok("paycore.onion.status", json!({}))?.get_or_null("phase")) == "listening"))?;
    assert_eq!((*a.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("state")), "finalized");
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}
/// The wallet never waits for the transport: a transport that is slow to
/// start, refuses, or dies is reported, tried again after a pause, and
/// meanwhile nothing is said that is not known.
#[test]
fn the_wallet_does_not_depend_on_the_transport_being_up() -> TestResult {
    // a transport that never becomes ready
    let t = Temp::new("slow")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some("silent"))?;
    create(&mut h, "pw", &[5 * GRIN])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    let began = Instant::now();
    let me = h.ok("paycore.identity.create", json!({}))?;
    assert!(began.elapsed() < Duration::from_secs(5), "the identity does not wait for the transport");
    assert_eq!(h.phase()?, "starting");
    // nothing can be sealed, so nothing is reserved either
    assert_eq!(h.kind("paycore.contacts.set", json!({"key": (*me.get_or_null("public")), "name": "me"}))?, "refused");
    h.ok("paycore.contacts.set", json!({"key": SOMEBODY, "name": "somebody"}))?;
    let refused = h.call("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": SOMEBODY}))?;
    assert_eq!(refused.checked_error()?, json!({"code": -32019, "message": "transport_starting", "data": {"kind": "transport_starting", "reason": ""}}));
    assert_eq!((*h.ok("paycore.balance", json!({}))?.get_or_null("spendable")), (5 * GRIN).to_string());
    assert_eq!((*h.ok("paycore.balance", json!({}))?.get_or_null("reserved")), "0");
    assert_eq!((*h.ok("paycore.history", json!({}))?.get_or_null("sends")), json!([]));
    // by hand it still works
    assert!(h.call("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.is_ok());
    let began = Instant::now();
    h.ok("host.lock", json!({}))?;
    assert!(began.elapsed() < Duration::from_secs(5), "locking does not wait for the transport");
    assert_eq!(h.phase()?, "none");
    assert_eq!(h.end()?.0, 0);

    // a transport that refuses to start: reported, and tried again
    let t = Temp::new("refuse")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some("refuse"))?;
    create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    wait_for("the refusal", || Ok(h.phase()? == "down"))?;
    let st = h.status()?;
    assert_eq!((*(*st.get_or_null("transport")).get_or_null("error")), "the transport did not start: the relay address is not usable");
    let starts = st.get_or_null("transport").get_or_null("starts").as_u64().checked()?;
    wait_for("another attempt", || Ok(h.status()?.get_or_null("transport").get_or_null("starts").as_u64().checked()? > starts))?;
    assert_eq!((*h.ok("paycore.delivery.pump", json!({}))?.get_or_null("published")), json!([]));

    // a transport program that does not exist
    let mut command = Command::new(HOST_TEST);
    command
        .arg("--profile")
        .arg(t.0.join("q"))
        .arg("--guard-dir")
        .arg(t.0.join("q-guard"))
        .arg("--transport")
        .arg(t.0.join("no-such-program"))
        .arg("--relay")
        .arg("wss://relay.example");
    let mut q = Proc::spawn(command)?;
    create(&mut q, "pw", &[])?;
    q.ok("host.unlock", json!({"password": "pw"}))?;
    q.ok("paycore.identity.create", json!({}))?;
    assert_eq!(q.phase()?, "down");
    assert_eq!((*(*q.status()?.get_or_null("transport")).get_or_null("error")), "the transport process could not be started");

    // a transport that dies is started again, with the same identity
    let t = Temp::new("dies")?;
    let relay = t.relay()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    create(&mut h, "pw", &[])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    wait_for("the transport", || Ok(h.phase()? == "ready"))?;
    let first = transports(&t.0)?;
    assert_eq!((first.len(), (*(*h.status()?.get_or_null("transport")).get_or_null("starts")).as_u64()), (1, Some(1)));
    kill(*first.first().checked()?)?;
    // the killed one could not remove its marker
    std::fs::remove_file(t.0.join("relay").join(format!("{}.alive", *first.first().checked()?))).checked()?;
    wait_for("the host to notice", || Ok(h.status()?.get_or_null("transport").get_or_null("starts").as_u64() == Some(2)))?;
    wait_for("the transport to return", || Ok(h.phase()? == "ready"))?;
    let second = transports(&t.0)?;
    assert_eq!(second.len(), 1);
    assert_ne!(second, first);
    Ok(())
}

/// When the relay refuses, the interface is told why, in plain text, and
/// the relay is not asked again and again: the pause between attempts
/// grows. The user can ask for an attempt at once.
#[test]
fn a_refusing_relay_is_reported_and_not_hammered() -> TestResult {
    let t = Temp::new("refusal")?;
    let relay = t.relay()?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", Some(&relay))?;
    create(&mut h, "pw", &[5 * GRIN])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    wait_for("the transport", || Ok(h.phase()? == "ready"))?;
    let processes = transports(&t.0)?;
    h.ok("paycore.contacts.set", json!({"key": SOMEBODY, "name": "somebody"}))?;
    assert_eq!(h.phase()?, "ready");
    assert_eq!((*h.status()?.get_or_null("transport").get_or_null("starts")), 1);
    assert_eq!(transports(&t.0)?, processes);
    assert_eq!((*(*h.status()?.get_or_null("transport")).get_or_null("problem")), Value::Null);
    // what a relay says is anybody's text
    let trouble = t.0.join("relay").join("trouble");
    std::fs::write(&trouble, "the relay did not accept the message: blocked:\u{7} not\non the list \u{444}").checked()?;
    let p = h.ok("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": SOMEBODY}))?;
    let attempts = |h: &Proc| -> TestResult<usize> {
        Ok(h.events
            .lock()
            .checked()?
            .iter()
            .filter(|e| (*e.get_or_null("params").get_or_null("source")) == "published" && (*e.get_or_null("params").get_or_null("event").get_or_null("op")) == (*p.get_or_null("op")))
            .count())
    };
    wait_for("the refusal to be reported", || Ok(h.status()?.get_or_null("transport").get_or_null("problem").is_string()))?;
    assert_eq!(
        (*(*h.status()?.get_or_null("transport")).get_or_null("problem")),
        "the relay did not accept the message: blocked:? not?on the list ?"
    );
    assert_eq!((*(*h.status()?.get_or_null("transport")).get_or_null("phase")), "ready", "a refusing relay is not a dead transport");
    // the worker makes a round five times a second; the envelope is offered
    // at once, after two seconds, after four more
    std::thread::sleep(Duration::from_millis(3500));
    let seen = attempts(&h)?;
    assert!((1..=2).contains(&seen), "{seen} attempts in the first seconds");
    assert_eq!((*h.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("delivery")), "waiting_relay");
    // the relay comes round; the user does not have to wait out the pause
    std::fs::remove_file(&trouble).checked()?;
    let r = h.ok("paycore.delivery.pump", json!({"now": true}))?;
    assert_eq!((*(*(*r.get_or_null("published")).get_or_null(0)).get_or_null("delivery")), "relay_accepted");
    wait_for("the report to clear", || Ok(h.status()?.get_or_null("transport").get_or_null("problem").is_null()))?;
    assert_eq!((*h.ok("paycore.send.status", json!({"op": (*p.get_or_null("op"))}))?.get_or_null("delivery")), "relay_accepted");
    Ok(())
}

/// The tail guard: a key file that is damaged is not replaced without
/// being asked; a guard that is gone and a journal that was rolled back are
/// both noticed and reported; a journal that is gone is never replaced by
/// an empty one.
#[test]
fn a_moved_or_rolled_back_profile_is_noticed() -> TestResult {
    let t = Temp::new("guard")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", None)?;
    create(&mut h, "pw", &[5 * GRIN])?;
    let profile = t.0.join("p");
    let journal = only_dir(&profile, "wallet-")?;
    let guard = only_dir(&t.0.join("p-guard"), "")?;
    assert_eq!((*h.ok("host.unlock", json!({"password": "pw"}))?.get_or_null("guard")), "caught_up");
    // 0.5.1: the owner chooses about unattended receive, so the wallet
    // writes nothing of its own later. 0.5.2B-ref: the choice is written under
    // the tail guard, so there is nothing to catch up next time.
    h.ok("paycore.receive.set_auto", json!({"on": false}))?;
    h.ok("host.lock", json!({}))?;
    assert_eq!((*h.ok("host.unlock", json!({"password": "pw"}))?.get_or_null("guard")), "match");
    h.ok("host.lock", json!({}))?;
    assert_eq!((*h.ok("host.unlock", json!({"password": "pw"}))?.get_or_null("guard")), "match");
    h.ok("host.lock", json!({}))?;

    // the journal as it is now, then one more step, then the old copy back
    let old = t.0.join("old-journal");
    copy_dir(&journal, &old)?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("paycore.identity.create", json!({}))?;
    h.ok("host.lock", json!({}))?;
    // the guard follows at the next opening at the latest
    assert_eq!((*h.ok("host.unlock", json!({"password": "pw"}))?.get_or_null("recovered")), false);
    assert!((*h.ok("paycore.identity.get", json!({}))?.get_or_null("public")).is_string());
    h.ok("host.lock", json!({}))?;
    let newer = t.0.join("newer-journal");
    std::fs::rename(&journal, &newer).checked()?;
    copy_dir(&old, &journal)?;
    let opened = h.ok("host.unlock", json!({"password": "pw"}))?;
    assert_eq!(opened, json!({"guard": "rolled_back", "guard_key": "existing", "recovered": true, "word_count": 24}));
    assert_eq!((*h.ok("paycore.identity.get", json!({}))?.get_or_null("public")), Value::Null, "the old state, and said so");
    h.ok("host.lock", json!({}))?;
    assert_eq!((*h.ok("host.unlock", json!({"password": "pw"}))?.get_or_null("recovered")), false, "reported once");
    h.ok("host.lock", json!({}))?;

    // a damaged key file
    let key = guard.join("guard.key");
    let good = std::fs::read(&key).checked()?;
    std::fs::write(&key, b"not a key file").checked()?;
    let e = h.call("host.unlock", json!({"password": "pw"}))?.checked_error()?;
    assert_eq!((&(*e.get_or_null("message")), &(*(*e.get_or_null("data")).get_or_null("reason"))), (&json!("guard"), &json!("damaged")));
    assert_eq!((*h.status()?.get_or_null("profile")), "locked");
    assert_eq!(std::fs::read(&key).checked()?, b"not a key file", "left as it was");
    // a key wrapped for somebody else
    let mut foreign = good.clone();
    let last = foreign.len() - 1;
    *foreign.get_mut(last).checked()? ^= 1;
    std::fs::write(&key, &foreign).checked()?;
    let e = h.call("host.unlock", json!({"password": "pw"}))?.checked_error()?;
    assert_eq!((&(*e.get_or_null("message")), &(*(*e.get_or_null("data")).get_or_null("reason"))), (&json!("guard"), &json!("foreign")));
    // replaced only on request, and then the wallet says it cannot vouch
    let opened = h.ok("host.unlock", json!({"password": "pw", "reset_guard": true}))?;
    assert_eq!(opened, json!({"guard": "missing", "guard_key": "reset", "recovered": true, "word_count": 24}));
    h.ok("host.lock", json!({}))?;
    assert_eq!(
        h.ok("host.unlock", json!({"password": "pw", "reset_guard": true}))?,
        json!({"guard": "match", "guard_key": "existing", "recovered": false, "word_count": 24}),
        "a good key is not reset"
    );
    h.ok("host.lock", json!({}))?;

    // the guard is gone altogether: the profile came from elsewhere
    std::fs::rename(&guard, t.0.join("guard-moved")).checked()?;
    let opened = h.ok("host.unlock", json!({"password": "pw"}))?;
    assert_eq!(opened, json!({"guard": "missing", "guard_key": "created", "recovered": true, "word_count": 24}));
    assert_eq!((*h.ok("paycore.balance", json!({}))?.get_or_null("spendable")), (5 * GRIN).to_string());
    h.ok("host.lock", json!({}))?;

    // the journal is gone: no empty wallet appears in its place
    std::fs::rename(&journal, t.0.join("journal-moved")).checked()?;
    assert_eq!(h.kind("host.unlock", json!({"password": "pw"}))?, "no_journal");
    assert!(!journal.exists());
    assert_eq!((*h.status()?.get_or_null("profile")), "locked");
    Ok(())
}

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
        ("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"paycore.balance\"}", "locked"),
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
    let b = h.ok("paycore.balance", json!({}))?;
    assert_eq!((&(*b.get_or_null("spendable")), &(*b.get_or_null("immature"))), (&json!("0"), &json!("0")));
    assert_eq!(h.kind("paycore.chain.sync", json!({}))?, "no_chain", "the product has no chain of its own");
    assert_eq!((*h.ok("paycore.chain.status", json!({}))?.get_or_null("state")), "unknown");
    assert_eq!(h.end()?, (0, String::new()));
    // given a chain program, the product follows that and nothing else
    let chain = Chain::new(&t.0)?;
    let mut h = Proc::with_chain(HOST, &t.0, "p", None, &chain.peer()?)?;
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    assert_eq!(h.status()?.get_or_null("chain").get_or_null("starts"), 0);
    h.ok("host.connection", json!({"action":"tor","way":"tor","bridges":""}))?;
    wait_for("the product to follow the chain", || Ok(h.tip()? == Chain::ANCHOR))?;
    assert_eq!((*h.ok("paycore.chain.status", json!({}))?.get_or_null("state")), "at_tip");
    let told = std::fs::read_to_string(only_dir(&t.0.join("p"), "chain-")?.join("told")).checked()?;
    assert!(told.starts_with("network=2\ngenesis=") && told.ends_with("\ndirect_post=0\n"), "{told}");
    assert_eq!(h.end()?, (0, String::new()));
    // Legacy launch arguments cannot authorize the direct route.
    let mut command = Command::new(HOST);
    command
        .arg("--profile")
        .arg(t.0.join("p"))
        .arg("--guard-dir")
        .arg(t.0.join("p-guard"))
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
        let mut command = Command::new(HOST);
        command.arg("--profile").arg(t.0.join("p")).arg("--guard-dir").arg(t.0.join("p-guard")).arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?).arg("--chain-no-tor");
        Ok(command)
    };
    let mut h = Proc::spawn(no_tor()?)?;
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    assert_eq!(h.status()?.get_or_null("tor_off"), false);
    h.ok("host.connection", json!({"action":"direct","consent":true}))?;
    wait_for("the chain process told that Tor is off", || {
        Ok(std::fs::read_to_string(only_dir(&t.0.join("p"), "chain-")?.join("told")).is_ok_and(|told| told.ends_with("\ntor_off=1\ndirect_post=1\n")))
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
            .is_ok_and(|told| told.ends_with("\ndirect_post=0\n") && !told.contains("\ntor_off")))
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
    let alone = Command::new(HOST).arg("--profile").arg(t.0.join("p")).arg("--guard-dir").arg(t.0.join("p-guard")).arg("--chain-no-tor").output().checked()?;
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
        &["--profile", "x", "--chain-direct-post"],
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

/// The chain the stand-in chain processes serve: a directory of blocks
/// that the test writes, the way a miner would.
struct Chain {
    dir: PathBuf,
    /// Position the next output gets in the output set.
    next_pos: u64,
    /// Height of the block the chain layer starts from.
    anchor: u64,
}
impl Chain {
    const ANCHOR: u64 = 100;
    fn new(base: &Path) -> TestResult<Chain> {
        let dir = base.join("chain");
        std::fs::create_dir_all(dir.join("blocks")).checked()?;
        let mut anchor = Self::ANCHOR.to_le_bytes().to_vec();
        anchor.extend_from_slice(&[1; 32]);
        std::fs::write(dir.join("anchor"), anchor).checked()?;
        std::fs::write(dir.join("time"), "1000").checked()?;
        std::fs::write(dir.join("k_conf"), "3").checked()?;
        std::fs::write(dir.join("selected"), "").checked()?;
        Ok(Chain { dir, next_pos: 1, anchor: Self::ANCHOR })
    }
    /// The chain layer starts again from a later block: it has no block
    /// below it any more, and still vouches for the block `known` - height
    /// and hash - of the chain it had.
    fn restart_at(&mut self, height: u64, fill: u8, known: (u64, u8)) -> TestResult {
        let mut tip = known.0.to_le_bytes().to_vec();
        tip.extend_from_slice(&[known.1; 32]);
        std::fs::write(self.dir.join("old-known"), tip).checked()?;
        self.cut(self.anchor.checked_add(1).checked()?)?;
        let mut anchor = height.to_le_bytes().to_vec();
        anchor.extend_from_slice(&[fill; 32]);
        let part = self.dir.join("anchor.part");
        std::fs::write(&part, anchor).checked()?;
        std::fs::rename(&part, self.dir.join("anchor")).checked()?;
        self.anchor = height;
        Ok(())
    }
    fn peer(&self) -> TestResult<String> {
        Ok(format!("dir:{}", self.dir.to_str().checked()?))
    }
    fn file(&self, height: u64) -> PathBuf {
        self.dir.join("blocks").join(format!("{height:020}.blk"))
    }
    fn tip(&self) -> u64 {
        let mut height = self.anchor;
        while let Some(next) = height.checked_add(1) {
            if !self.file(next).exists() { break; }
            height = next;
        }
        height
    }
    /// Put a block on top; `fill` makes its hash.
    fn mine(&mut self, fill: u8, mut block: BlockFacts) -> TestResult<u64> {
        block.height = self.tip().checked_add(1).checked()?;
        block.hash = [fill; 32];
        for o in &mut block.outputs {
            o.pos = self.next_pos;
            self.next_pos = self.next_pos.checked_add(1).checked()?;
        }
        // whole or not at all: a chain process never reads half a block
        let part = self.dir.join("block.part");
        std::fs::write(&part, encode_block(&block).checked()?).checked()?;
        std::fs::rename(&part, self.file(block.height)).checked()?;
        Ok(block.height)
    }
    fn empty(&mut self, fill: u8) -> TestResult<u64> {
        self.mine(fill, BlockFacts::default())
    }
    /// Forget the blocks from `height` up, as a reorganisation does.
    fn cut(&self, height: u64) -> TestResult {
        for h in (height..=self.tip()).rev() {
            std::fs::remove_file(self.file(h)).checked()?;
        }
        Ok(())
    }
    fn set(&self, name: &str, text: Option<&str>) -> TestResult {
        match text {
            Some(text) => std::fs::write(self.dir.join(name), text).checked()?,
            None => std::fs::remove_file(self.dir.join(name)).checked()?,
        }
        Ok(())
    }
    /// The chain processes that are alive, by process id.
    fn processes(&self) -> TestResult<Vec<u32>> {
        Ok(std::fs::read_dir(&self.dir)
            .checked()?
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "chain-alive"))
            .filter_map(|e| e.path().file_stem()?.to_str()?.parse().ok())
            .collect())
    }
    /// Outputs from before the chain's first block, unspent: piece `piece`
    /// of `pieces`.
    fn old(&self, piece: u64, pieces: u64, outputs: Vec<OutputFact>) -> TestResult {
        std::fs::create_dir_all(self.dir.join("old")).checked()?;
        let block = BlockFacts { outputs, ..BlockFacts::default() };
        std::fs::write(self.dir.join("old").join(format!("{piece:020}.blk")), encode_block(&block).checked()?).checked()?;
        self.set("old-pieces", Some(&pieces.to_string()))?;
        Ok(())
    }
    /// The transactions handed over for broadcast, in order.
    fn posted(&self) -> TestResult<Vec<Vec<u8>>> {
        let mut found: Vec<PathBuf> = match std::fs::read_dir(self.dir.join("posted")) {
            Ok(d) => d.flatten().map(|e| e.path()).collect(),
            Err(_) => Vec::new(),
        };
        found.sort();
        found.iter().map(|p| std::fs::read(p).checked()).collect()
    }
}
/// An output of the wallet with this recovery phrase, as a block carries it.
fn coin(phrase: &str, amount: u64, index: u32) -> TestResult<OutputFact> {
    let seed = grin_keychain::mnemonic::to_entropy(phrase).checked()?;
    let k = ExtKeychain::from_seed(&seed, true).checked()?;
    let key = KeyPath::Legacy { account: 0, index }.to_identifier();
    let commit = k.commit(amount, &key, SwitchCommitmentType::Regular).checked()?;
    let rp = proof::create(&k, &ProofBuilder::new(&k), amount, &key, SwitchCommitmentType::Regular, commit, None).checked()?;
    Ok(OutputFact { commit: commit.0, proof: rp.proof.get(..rp.plen).checked()?.to_vec(), pos: 0, coinbase: false })
}
/// What a block that includes this transaction carries.
fn block_of(tx: &[u8]) -> TestResult<BlockFacts> {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let tx: Transaction = ser::deserialize_default(&mut &tx[..]).checked()?;
    let inputs: Vec<grin_core::core::CommitWrapper> = tx.inputs().into();
    Ok(BlockFacts {
        outputs: tx
            .outputs()
            .iter()
            .map(|o| OutputFact { commit: o.commitment().0, proof: o.proof_bytes().to_vec(), pos: 0, coinbase: false })
            .collect(),
        inputs: inputs.iter().map(|i| i.commitment().0).collect(),
        kernels: tx.kernels().iter().map(|k| k.excess().0).collect(),
        ..BlockFacts::default()
    })
}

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
        Ok(wallet.ok("paycore.balance", json!({}))?.get_or_null("reserved").clone())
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
    assert_eq!((*st.get_or_null("chain")), json!({"configured": true, "phase": "none", "error": null, "problem": null, "starts": 0}));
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
    assert_eq!(told, format!("network=3\ngenesis={genesis}\npeers={peer}\ndirect_post=0\n"));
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
    let seen = json!({"state": "at_tip", "k_conf": 3, "rangeproofs_authenticated": true, "selected_height": 102,
                      "confirmed_time": 1000, "tip_height": 102});
    assert_eq!(a.ok("paycore.chain.status", json!({}))?, seen);
    // a layer at the tip of its one source, with no tip selected by the
    // acceptance rules, does not make anything more than preliminary
    chain.set("selected", None)?;
    let st = a.ok("paycore.chain.status", json!({}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height"))), (&json!("behind"), &Value::Null));
    // nor does a tip that is selected but stands on something nobody
    // vouches for: it is named, and everything stays preliminary
    chain.set("selected", Some(""))?;
    chain.set("provisional", Some(""))?;
    let st = a.ok("paycore.chain.status", json!({}))?;
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height"))), (&json!("behind"), &json!(102)));
    chain.set("provisional", None)?;
    assert_eq!(a.ok("paycore.chain.status", json!({}))?, seen);
    chain.set("selected", None)?;
    chain.set("behind", Some(""))?;
    chain.set("k_conf", Some("7"))?;
    chain.set("time", None)?;
    chain.set("rp-unauthenticated", Some(""))?;
    assert_eq!(
        a.ok("paycore.chain.status", json!({}))?,
        json!({"state": "behind", "k_conf": 7, "rangeproofs_authenticated": false, "selected_height": null,
               "confirmed_time": null, "tip_height": 102})
    );
    // a layer that asks for no confirmations at all is not taken at its word
    chain.set("k_conf", Some("0"))?;
    assert_eq!((*a.ok("paycore.chain.status", json!({}))?.get_or_null("k_conf")), 10);
    chain.set("behind", None)?;
    chain.set("selected", Some(""))?;
    chain.set("k_conf", Some("3"))?;
    chain.set("time", Some("1000"))?;
    chain.set("rp-unauthenticated", None)?;
    assert_eq!(a.ok("paycore.chain.status", json!({}))?, seen);
    wait_for("the news of the chain", || {
        Ok(a.events.lock().checked()?.iter().any(|e| (*e.get_or_null("params").get_or_null("source")) == "chain" && (*e.get_or_null("params").get_or_null("event").get_or_null("tip_height")) == 102))
    })?;

    // a pays b
    wait_for("the search of a", || Ok((*a.ok("paycore.search.status", json!({}))?.get_or_null("state")) == "done"))?;
    assert_eq!((*a.ok("paycore.balance", json!({}))?.get_or_null("incomplete")), json!(false));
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
#[ignore = "run by the mailbox integration test with its local relay"]
fn funded_contact_uses_the_real_mailbox_and_confirms_both_wallets() -> TestResult {
    let t = Temp::new("funded-contact-local")?;
    let mailbox = std::env::var("GRINSIGHT_AUDIT_MAILBOX").checked()?;
    let relay = std::env::var("GRINSIGHT_AUDIT_RELAY").checked()?;
    let port = relay.strip_prefix("ws://127.0.0.1:").checked()?.parse::<u16>().checked()?;
    assert_ne!(port, 0);
    let proxy = std::env::var("GRINSIGHT_AUDIT_SOCKS_PORT").ok()
        .map(|port| port.parse::<u16>()).transpose().checked()?;
    check_nostr_contact_payment(&t, &mailbox, &relay, proxy)
}

fn check_nostr_contact_payment(t: &Temp, mailbox: &str, relay: &str, socks: Option<u16>) -> TestResult {
    let preferences = json!({"direct_chat":socks.is_none(),"relay":"","payments_without_tor":true,
        "socks_proxy":socks.map_or_else(String::new, |port| format!("127.0.0.1:{port}"))});
    std::fs::write(t.0.join("nostr-route.json"), preferences.to_string()).checked()?;
    let mut chain = Chain::new(&t.0)?;
    chain.old(0, 1, Vec::new())?;
    let peer = chain.peer()?;
    let host = |name: &str| {
        let mut command = Command::new(HOST_TEST);
        command.arg("--profile").arg(t.0.join(name))
            .arg("--guard-dir").arg(t.0.join(format!("{name}-guard")))
            .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(&peer).arg("--chain-no-tor")
            .arg("--transport").arg(mailbox).arg("--relay").arg(relay);
        Proc::spawn(command)
    };
    let mut a = host("a")?;
    let mut b = host("b")?;
    let phrase_a = create(&mut a, "password of a", &[])?;
    create(&mut b, "password of b", &[])?;
    a.ok("host.unlock", json!({"password":"password of a"}))?;
    b.ok("host.unlock", json!({"password":"password of b"}))?;
    wait_for("both chains", || Ok(a.tip()? == Chain::ANCHOR && b.tip()? == Chain::ANCHOR))?;
    chain.mine(11, BlockFacts { outputs: vec![coin(&phrase_a, 8 * GRIN, 0)?], ..BlockFacts::default() })?;
    chain.empty(12)?;
    wait_for("a has checked funds", || Ok(a.spendable()? == (8 * GRIN).to_string()))?;
    let address_a = a.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let address_b = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let key_a = a.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    let key_b = b.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    a.ok("paycore.contacts.set", json!({"key":key_b,"name":"b","address":address_b}))?;
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"a","address":address_a}))?;
    let manual = mailbox != STUB && std::env::var_os("GRINSIGHT_AUDIT_MANUAL").is_some();
    b.ok("paycore.receive.set_auto", json!({"on":!manual}))?;
    wait_for("both transport processes", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;
    assert_eq!((*(*a.status()?.get_or_null("transport")).get_or_null("payments_without_tor")), true);
    assert_eq!(a.status()?.pointer("/transport/socks_chat"), Some(&json!(socks.is_some())));
    assert!(a.call("paycore.send.prepare", json!({"amount":GRIN.to_string(),"auto_finalize":true}))?.is_err());

    chain.set("selected", None)?;
    assert!((*a.ok("paycore.chain.status", json!({}))?.get_or_null("selected_height")).is_null());
    let payment = a.ok("paycore.send.prepare", json!({
        "amount":GRIN.to_string(), "deliver_to":key_b, "proof_to":address_b, "auto_finalize":true
    }))?;
    let op = json!({"op":(*payment.get_or_null("op"))});
    if manual {
        let approval = |wallet: &Proc| -> TestResult<Value> {
            let mut result = None;
            wait_for("manual approval", || {
                result = wallet.events.lock().checked()?.iter()
                    .filter_map(|e| e.pointer("/params/event"))
                    .find(|e| e.get_or_null("kind") == "needs_approval")
                    .cloned();
                Ok(result.is_some())
            })?;
            result.checked()
        };
        let first = approval(&b)?;
        assert_eq!(first.get_or_null("amount"), &json!(GRIN.to_string()));
        assert!(chain.posted()?.is_empty());
        assert_eq!(b.end()?.0, 0);
        b = host("b")?;
        b.ok("host.unlock", json!({"password":"password of b"}))?;
        let again = approval(&b)?;
        assert_eq!(first.get_or_null("slate_id"), again.get_or_null("slate_id"));
        let s2 = b.ok("paycore.receive.draft", json!({"slate":again.get_or_null("slate")}))?;
        let reply = b.ok("paycore.delivery.reply", json!({
            "id":again.get_or_null("id"), "slate":s2.get_or_null("slate")
        }))?;
        assert!(reply.get_or_null("sent") == true || reply.get_or_null("stored") == true);
        println!("Manual approval after receiver restart, same payment");
    }
    wait_for("encrypted reply held until there is a selected chain", || {
        Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("reply_held")) == true)
    })?;
    let status = a.ok("paycore.send.status", op.clone())?;
    assert_eq!((*status.get_or_null("state")), "prepared");
    assert_eq!((*status.get_or_null("delivery")), "relay_accepted");
    assert!(chain.posted()?.is_empty());
    assert_eq!(b.spendable()?, "0");
    if mailbox == STUB {
        check_file_mail_encryption(t, &key_a, &key_b, &mut a, &mut b)?;
    }

    chain.set("selected", Some(""))?;
    wait_for("automatic finalization", || Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "finalized"))?;
    wait_for("signed bytes handed to the chain layer", || Ok(!chain.posted()?.is_empty()))?;
    let posted = chain.posted()?;
    assert_eq!(posted.len(), 1);
    let signed = a.ok("paycore.send.result", op.clone())?;
    assert_eq!((*signed.get_or_null("tx")), posted.first().checked()?.iter().map(|b| format!("{b:02x}")).collect::<String>());
    assert_eq!(b.spendable()?, "0", "a relay ACK does not confirm payment");
    chain.mine(13, block_of(posted.first().checked()?)?)?;
    wait_for("recipient verifies the output in a block", || Ok(b.spendable()? == GRIN.to_string()))?;
    wait_for("sender verifies the transaction in a block", || Ok((*a.ok("paycore.send.status", op.clone())?.get_or_null("state")) == "confirmed"))?;
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

fn check_file_mail_encryption(t: &Temp, key_a: &Value, key_b: &Value, a: &mut Proc, b: &mut Proc) -> TestResult {
    // The fixture carries each Slatepack through a file-based mailbox. Even
    // with that outer transport removed, only the intended wallet can read it.
    let mut transfers = 0;
    for entry in std::fs::read_dir(t.0.join("relay")).checked()?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "msg") {
            continue;
        }
        let wire = std::fs::read(path).checked()?;
        let target = wire.get(64..96).checked()?.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let slate = std::str::from_utf8(wire.get(96..).checked()?).checked()?;
        let (recipient, other) = if key_a.as_str() == Some(&target) { (&mut *a, &mut *b) } else {
            assert_eq!(key_b.as_str(), Some(target.as_str()));
            (&mut *b, &mut *a)
        };
        assert!(other.call("paycore.slate.read", json!({"slate":slate}))?.is_err());
        assert!(recipient.call("paycore.slate.read", json!({"slate":slate}))?.is_ok());
        transfers += 1;
    }
    assert_eq!(transfers, 2, "one request and one reply");
    Ok(())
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
        let mut command = Command::new(HOST_TEST);
        command.arg("--profile").arg(profiles.join(name))
            .arg("--guard-dir").arg(profiles.join(format!("{name}-guard")))
            .arg("--chain").arg(CHAIN).arg("--chain-peer").arg(chain.peer()?).arg("--chain-no-tor");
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
    bob.ok("paycore.receive.set_auto", json!({"on":true}))?;
    chain.set("selected", None)?;
    let send = alice.ok("paycore.send.prepare", json!({"amount":GRIN.to_string(),"deliver_to":a_to,"auto_finalize":true}))?;
    let op = json!({"op":(*send.get_or_null("op"))});
    wait_for("S2 arrives and waits for checked chain", || Ok((*alice.ok("paycore.send.status", op.clone())?.get_or_null("reply_held")) == true))?;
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
        Ok(host.ok("paycore.chain.status", json!({}))?.get_or_null("state") == "at_tip")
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
    assert_eq!(
        h.ok("paycore.chain.status", json!({}))?,
        json!({"state": "unknown", "k_conf": 10, "rangeproofs_authenticated": false, "selected_height": null,
               "confirmed_time": null, "tip_height": 2})
    );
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
    let mut command = Command::new(HOST_TEST);
    command
        .arg("--profile")
        .arg(t.0.join("q"))
        .arg("--guard-dir")
        .arg(t.0.join("q-guard"))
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
    assert_eq!((*h.ok("paycore.chain.status", json!({}))?.get_or_null("state")), "unknown");
    chain.set("dark", None)?;
    wait_for("the block that waited", || Ok(h.tip()? == 103))?;
    assert_eq!(h.end()?.0, 0);
    wait_for("the chain process to end", || Ok(chain.processes()?.is_empty()))?;
    Ok(())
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

/// The host with the real chain program on the test network: the chain
/// process verifies headers, collects the state and applies the blocks,
/// and the wallet follows it block by block to the tip. Not part of the
/// ordinary run: it uses the network. The chain program is named by the
/// environment variable FLY_CHAIN_EXE. If FLY_CHAIN_SEED_DIR names a
/// directory with the files of an earlier run of that program, they are
/// put into the chain process's own directory first: the program trusts
/// none of them and checks each again, and it saves the downloading.
#[test]
#[ignore = "connects to Grin nodes of the test network; needs FLY_CHAIN_EXE"]
fn live_the_host_follows_the_real_chain() -> TestResult {
    let program = std::env::var("FLY_CHAIN_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_CHAIN_EXE names the chain program")))?;
    let seed = std::env::var("FLY_CHAIN_SEED_DIR").ok().map(std::path::PathBuf::from);
    let t = Temp::new("livechain")?;
    let start = |t: &Temp| {
        let mut command = Command::new(HOST);
        command.arg("--profile").arg(t.0.join("p")).arg("--guard-dir").arg(t.0.join("p-guard")).arg("--chain").arg(&program);
        Proc::spawn(command)
    };
    let mut h = start(&t)?;
    h.ok("host.profile.create", json!({"password": "product-test-password", "network": "test"}))?;
    h.ok("host.unlock", json!({"password": "product-test-password"}))?;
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
        h.ok("host.unlock", json!({"password": "product-test-password"}))?;
    }
    let began = Instant::now();
    // where the chain process says its blocks end, once they end at the tip
    let at_tip = |h: &mut Proc| -> TestResult<Option<u64>> {
        let st = h.status()?;
        assert_ne!((*(*st.get_or_null("chain")).get_or_null("phase")), "down", "the chain process is down: {}", (*(*st.get_or_null("chain")).get_or_null("error")));
        let height = st.get_or_null("chain").get_or_null("problem").as_str()
            .and_then(|text| text.split("blocks applied to the tip, ").nth(1))
            .and_then(|rest| rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok());
        Ok(height)
    };
    let mut last = String::new();
    let mut shown = Instant::now();
    let tip = loop {
        assert!(began.elapsed() < Duration::from_secs(40 * 60), "the chain process did not reach the tip in forty minutes: {last}");
        if let Some(tip) = at_tip(&mut h)? {
            break tip;
        }
        let now = h.status()?.get_or_null("chain").get_or_null("problem").as_str().unwrap_or("").to_string();
        if now != last && shown.elapsed() > Duration::from_secs(5) {
            println!("{:7.1}s chain: {now}", began.elapsed().as_secs_f32());
            shown = Instant::now();
        }
        last = now;
        std::thread::sleep(Duration::from_millis(500));
    };
    println!("chain process at the tip, {tip}, in {:.1} s", began.elapsed().as_secs_f32());

    // the wallet follows by itself, block by block
    let follow = Instant::now();
    let mut seen = Value::Null;
    loop {
        assert!(follow.elapsed() < Duration::from_secs(20 * 60), "the wallet did not reach the tip in twenty minutes: it is at {seen}");
        let now = h.tip()?;
        if now.as_u64().is_some_and(|height| height >= tip) {
            seen = now;
            break;
        }
        if now != seen && shown.elapsed() > Duration::from_secs(5) {
            println!("{:7.1}s wallet at {now}", began.elapsed().as_secs_f32());
            shown = Instant::now();
        }
        seen = now;
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("wallet at {seen} in {:.1} s after the chain process", follow.elapsed().as_secs_f32());

    // What the wallet is told about the chain. The layer follows the
    // heaviest valid chain it is shown and selects no tip: nothing it hands
    // over is more than preliminary.
    let st = h.ok("paycore.chain.status", json!({}))?;
    println!("chain status: {st}");
    assert_eq!((&(*st.get_or_null("state")), &(*st.get_or_null("selected_height"))), (&json!("behind"), &Value::Null));
    assert_eq!((&(*st.get_or_null("k_conf")), &(*st.get_or_null("rangeproofs_authenticated")), &(*st.get_or_null("confirmed_time"))), (&json!(10), &json!(true), &Value::Null));
    assert!((*st.get_or_null("tip_height")).as_u64().is_some_and(|height| height >= tip));
    // a new wallet has nothing, and says so from verified blocks
    let balance = h.ok("paycore.balance", json!({}))?;
    println!("balance: {balance}");
    assert_eq!((*balance.get_or_null("spendable")), "0");
    Ok(())
}


/// A wallet restored from a phrase that has a history, with the real chain
/// program on a real network: the search for old outputs runs to its end.
/// Not part of the ordinary run. The phrase is read from the environment
/// variable FLY_RESTORE_PHRASE and is given to the host and to nothing
/// else: it is not printed, not in any message of this test, and the
/// profile made around it - sealed with a random password - is deleted
/// when the test ends. FLY_RESTORE_NETWORK is `test` (the default) or
/// `main`; FLY_CHAIN_EXE and FLY_CHAIN_SEED_DIR as in the test above.
/// FLY_CHAIN_PEERS, if set, names the nodes to use, separated by commas:
/// only they are asked then, not the seed names of the network.
/// Amounts are printed on lines that begin with `BALANCE`, so that
/// whoever runs the test can keep them out of a log.
#[test]
#[ignore = "connects to Grin nodes; needs FLY_CHAIN_EXE and FLY_RESTORE_PHRASE"]
fn live_a_restored_wallet_finds_its_outputs() -> TestResult {
    let program = std::env::var("FLY_CHAIN_EXE").checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "FLY_CHAIN_EXE names the chain program")))?;
    let seed_dir = std::env::var("FLY_CHAIN_SEED_DIR").ok().map(std::path::PathBuf::from);
    let network = std::env::var("FLY_RESTORE_NETWORK").unwrap_or_else(|_| "test".to_string());
    assert!(network == "test" || network == "main", "FLY_RESTORE_NETWORK is test or main");
    let Ok(phrase) = std::env::var("FLY_RESTORE_PHRASE") else {
        return Err(TestFailure::new("FLY_RESTORE_PHRASE must be set for this live test"));
    };
    let phrase = zeroize::Zeroizing::new(phrase);
    let mut random = [0u8; 24];
    getrandom::getrandom(&mut random).checked()?;
    let password: String = random.iter().map(|b| format!("{b:02x}")).collect();

    let peers: Vec<String> = std::env::var("FLY_CHAIN_PEERS")
        .map(|list| list.split(',').map(|peer| peer.trim().to_string()).filter(|peer| !peer.is_empty()).collect())
        .unwrap_or_default();
    if !peers.is_empty() {
        println!("nodes: {} (only these)", peers.join(", "));
    }
    let t = Temp::new("liverestore")?;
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
    let mut h = start(&t)?;
    // no part of the request or of the answer is printed
    let restored = h.call("host.profile.restore", json!({"password": password, "network": network, "mnemonic": phrase.as_str()}))?;
    drop(phrase);
    match restored {
        Ok(_) => println!("profile restored on the {network} network"),
        Err(e) => return Err(TestFailure::new(format_args!("recovery refused: {}", e.get_or_null("message").as_str().unwrap_or("?")))),
    }
    h.ok("host.unlock", json!({"password": password}))?;
    // 0.5.2B: the chain process starts only once a connection is chosen; this live test goes
    // direct, as its script says (public nodes see this computer's address)
    let direct = h.ok("host.connection", json!({"action": "direct", "consent": true}))?;
    assert_eq!(direct.get_or_null("way"), "direct");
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
        h.ok("host.unlock", json!({"password": password}))?;
    }

    let began = Instant::now();
    let (mut shown, mut last) = (Instant::now(), String::new());
    // Where the time went, as the wallet process counts it: once when the
    // first piece has been read (everything before it is headers, state
    // and blocks) and once at the end. Counts and milliseconds only.
    let mut reading = false;
    let done = loop {
        assert!(began.elapsed() < Duration::from_secs(3 * 3600), "the search did not end in three hours: {last}");
        let st = h.status()?;
        assert_ne!((*(*st.get_or_null("chain")).get_or_null("phase")), "down", "the chain process is down: {}", (*(*st.get_or_null("chain")).get_or_null("error")));
        let search = h.ok("paycore.search.status", json!({}))?;
        if (*search.get_or_null("state")) == "done" {
            break search;
        }
        if !reading && search.get_or_null("next").as_u64().is_some_and(|next| next > 0) {
            reading = true;
            println!("TIMING at {:.1} s, the first pieces read: {}", began.elapsed().as_secs_f32(), h.ok("paycore.chain.timing", json!({}))?);
        }
        let now = format!(
            "wallet at {}; search: piece {} of {}, found {}; chain: {}",
            h.tip()?,
            (*search.get_or_null("next")),
            (*search.get_or_null("pieces")),
            (*search.get_or_null("found")),
            (*(*st.get_or_null("chain")).get_or_null("problem")).as_str().unwrap_or("")
        );
        if now != last && shown.elapsed() > Duration::from_secs(10) {
            println!("{:7.1}s {now}", began.elapsed().as_secs_f32());
            shown = Instant::now();
        }
        last = now;
        std::thread::sleep(Duration::from_millis(500));
    };
    println!("search over in {:.1} s: pieces={} found={} gone={}", began.elapsed().as_secs_f32(), (*done.get_or_null("pieces")), (*done.get_or_null("found")), (*done.get_or_null("gone")));
    println!("TIMING at {:.1} s, the search over: {}", began.elapsed().as_secs_f32(), h.ok("paycore.chain.timing", json!({}))?);
    assert_eq!((*done.get_or_null("gone")), 0, "a new journal had nothing to lose");
    let balance = h.ok("paycore.balance", json!({}))?;
    let amount = |name: &str| -> TestResult<u64> { balance.get_or_null(name).as_str().checked()?.parse().checked() };
    println!("something was found: {}", (*done.get_or_null("found")).as_u64().checked()? > 0);
    println!("BALANCE spendable={} immature={} reserved={} (nanogrin)", amount("spendable")?, amount("immature")?, amount("reserved")?);
    // what was found stays: locked and opened again, the same
    h.ok("host.lock", json!({}))?;
    h.ok("host.unlock", json!({"password": password}))?;
    assert_eq!(h.ok("paycore.search.status", json!({}))?, done);
    assert_eq!(h.ok("paycore.balance", json!({}))?, balance);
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

/// Two spellings of a directory denote the same backup boundary.
#[cfg(any(windows, unix))]
#[test]
fn guard_placement_uses_directory_identity() -> TestResult {
    let temp = Temp::new("guard-location")?;
    let profile = temp.0.join("Profile");
    std::fs::create_dir(&profile).checked()?;
    #[cfg(unix)]
    let alias = {
        let link = temp.0.join("other-name");
        std::os::unix::fs::symlink(&profile, &link).checked()?;
        link
    };
    #[cfg(windows)]
    let alias = {
        let other_case = temp.0.join("PROFILE");
        if !other_case.is_dir() {
            return Ok(()); // a case-sensitive directory has no such alias
        }
        other_case
    };
    let run = |guard: &Path| {
        Command::new(HOST)
            .arg("--profile").arg(&profile)
            .arg("--guard-dir").arg(guard)
            .stdin(Stdio::null()).output()
    };
    assert_eq!(run(&temp.0.join("external-guard")).checked()?.status.code(), Some(0));
    let denied = run(&alias.join("guard")).checked()?;
    assert_eq!(denied.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&denied.stderr).contains("outside the profile directory"));
    Ok(())
}

#[test]
fn active_network_stays_with_the_open_session() -> TestResult {
    let t = Temp::new("active-network")?;
    let mut first = Proc::start(HOST_TEST, &t.0, "first", None)?;
    let mut other = Proc::start(HOST_TEST, &t.0, "other", None)?;
    for (proc, network) in [(&mut first, "test"), (&mut other, "main")] {
        proc.ok("host.profile.create", json!({"password": "synthetic-fixture-password", "network": network}))?;
    }
    first.ok("host.unlock", json!({"password": "synthetic-fixture-password"}))?;
    assert_eq!(first.status()?.get("network"), Some(&json!("test")));
    // An offline backup tool restores a different, valid profile file. The
    // already open wallet and its authenticated network do not change.
    std::fs::copy(t.0.join("other/profile.json"), t.0.join("first/profile.json")).checked()?;
    assert_eq!(first.status()?.get("network"), Some(&json!("test")));
    first.ok("host.lock", json!({}))?;
    assert_eq!(first.status()?.get("network"), Some(&json!("main")));
    first.end()?;
    other.end()?;
    Ok(())
}

#[test]
fn backup_actions_belong_to_the_open_wallet() -> TestResult {
    let t = Temp::new("backup-session")?;
    let mut opened = Proc::start(HOST_TEST, &t.0, "open", None)?;
    let mut second = Proc::start(HOST_TEST, &t.0, "second", None)?;
    for proc in [&mut opened, &mut second] {
        proc.ok("host.profile.create", json!({"password": "synthetic-fixture-password", "network": "test"}))?;
    }
    opened.ok("host.unlock", json!({"password": "synthetic-fixture-password"}))?;
    std::fs::copy(t.0.join("second/profile.json"), t.0.join("open/profile.json")).checked()?;
    let backup_refused = opened.call("host.profile.mnemonic", json!({"password": "synthetic-fixture-password"}))?.is_err();
    let rotation_refused = opened.call("host.profile.change_password",
        json!({"password": "synthetic-fixture-password", "new_password": "new-synthetic-fixture-password"}))?.is_err();
    opened.end()?;
    second.end()?;
    // Assert only booleans: even a failed test must never print a mnemonic.
    assert!(backup_refused && rotation_refused);
    Ok(())
}

/// A host whose first line of input is the device's key, as the Android
/// service starts it.
#[cfg(not(windows))]
fn with_device_key(base: &Path, first_line: &str) -> TestResult<Proc> {
    let mut command = Command::new(HOST_TEST);
    command.arg("--profile").arg(base.join("p")).arg("--guard-dir").arg(base.join("p-guard")).arg("--device-key-stdin");
    let mut h = Proc::spawn(command)?;
    let stdin = h.stdin.as_mut().checked()?;
    stdin.write_all(first_line.as_bytes()).checked()?;
    stdin.write_all(b"\n").checked()?;
    stdin.flush().checked()?;
    Ok(h)
}

#[cfg(not(windows))]
fn device_key_line(key: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","method":"host.device_key","params":{{"key":"{key}"}}}}"#)
}

/// Where the device keeps a key for the guard (Android: the Keystore, on
/// whose behalf the service gives the host one line before any request),
/// the guard opens only with that key and the password together. The same
/// profile and guard directory under another device's key - a copy on
/// another phone - is not this wallet's guard: it does not open, is left as
/// it was, and is replaced only on request, with the wallet saying it
/// cannot vouch for its state. Without a device key the guard is tied to
/// the password alone, and the status says which it is. The key is not a
/// request: later it is not taken, and a host told to expect it starts with
/// nothing else.
#[cfg(not(windows))]
#[test]
fn the_device_key_binds_the_guard() -> TestResult {
    let t = Temp::new("device")?;
    let this = "11".repeat(32);
    let other = "22".repeat(32);
    let mut h = with_device_key(&t.0, &device_key_line(&this))?;
    assert_eq!(h.status()?["guard_binding"], "device");
    create(&mut h, "pw", &[GRIN])?;
    h.ok("host.unlock", json!({"password": "pw"}))?;
    h.ok("host.lock", json!({}))?;
    // the key is no request
    assert_eq!(h.kind("host.device_key", json!({"key": other}))?, "method_not_found");
    assert_eq!(h.end()?.0, 0);
    let key_file = only_dir(&t.0.join("p-guard"), "")?.join("guard.key");
    let kept = std::fs::read(&key_file).checked()?;

    // this device again
    let mut h = with_device_key(&t.0, &device_key_line(&this))?;
    assert_eq!(h.ok("host.unlock", json!({"password": "pw"}))?, json!({"guard": "match", "guard_key": "existing", "recovered": false, "word_count": 24}));
    assert_eq!(h.end()?.0, 0);

    // another device, and a device with no key of its own
    for (line, binding) in [(device_key_line(&other), "device"), (device_key_line(""), "password")] {
        let mut h = with_device_key(&t.0, &line)?;
        assert_eq!(h.status()?["guard_binding"], binding);
        let e = h.call("host.unlock", json!({"password": "pw"}))?.checked_error()?;
        assert_eq!((&e["message"], &e["data"]["reason"]), (&json!("guard"), &json!("foreign")), "{binding}");
        assert_eq!(h.status()?["profile"], "locked");
        assert_eq!(h.end()?.0, 0);
        assert_eq!(std::fs::read(&key_file).checked()?, kept, "left as it was");
    }
    let mut h = Proc::start(HOST_TEST, &t.0, "p", None)?;
    assert_eq!(h.status()?["guard_binding"], "password");
    assert_eq!(h.kind("host.unlock", json!({"password": "pw"}))?, "guard");
    assert_eq!(h.end()?.0, 0);

    // on the other device the guard is replaced only on request
    let mut h = with_device_key(&t.0, &device_key_line(&other))?;
    assert_eq!(
        h.ok("host.unlock", json!({"password": "pw", "reset_guard": true}))?,
        json!({"guard": "missing", "guard_key": "reset", "recovered": true, "word_count": 24})
    );
    assert_eq!(h.end()?.0, 0);
    let mut h = with_device_key(&t.0, &device_key_line(&this))?;
    assert_eq!(h.kind("host.unlock", json!({"password": "pw"}))?, "guard", "and is the other device's from then on");
    assert_eq!(h.end()?.0, 0);

    // a host told to expect the key takes nothing else for it
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"host.status","params":{}}"#;
    let upper = device_key_line(&"AB".repeat(32));
    let short = device_key_line(&"11".repeat(31));
    let spaced = device_key_line(&this).replace("\"params\":", "\"params\": ");
    for wrong in [request, "", upper.as_str(), short.as_str(), spaced.as_str()] {
        let (code, said) = with_device_key(&t.0, wrong)?.end()?;
        assert_eq!((code, said.trim()), (2, "fly-paycore-host: the first line must be the device key"), "{wrong}");
    }
    let mut command = Command::new(HOST_TEST);
    command.arg("--profile").arg(t.0.join("p")).arg("--guard-dir").arg(t.0.join("p-guard")).arg("--device-key-stdin");
    let (code, said) = Proc::spawn(command)?.end()?;
    assert_eq!((code, said.trim()), (2, "fly-paycore-host: the first line must be the device key"), "no line at all");
    Ok(())
}

#[test]
fn two_open_wallets_compare_the_six_words_without_marking_trust() -> TestResult {
    let t = Temp::new("contact-phrase")?;
    let relay = t.relay()?;
    let mut a = Proc::start(HOST_TEST, &t.0, "a", Some(&relay))?;
    let mut b = Proc::start(HOST_TEST, &t.0, "b", Some(&relay))?;
    create(&mut a, "pw one", &[])?;
    create(&mut b, "pw two", &[])?;
    a.ok("host.unlock", json!({"password":"pw one"}))?;
    b.ok("host.unlock", json!({"password":"pw two"}))?;
    let address_a = a.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let address_b = b.ok("paycore.address", json!({}))?.get_or_null("address").clone();
    let key_a = a.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    let key_b = b.ok("paycore.identity.create", json!({}))?.get_or_null("public").clone();
    a.ok("paycore.contacts.set", json!({"key":key_b,"name":"b","address":address_b}))?;
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"a","address":address_a}))?;
    wait_for("both local relay connections", || Ok(a.phase()? == "ready" && b.phase()? == "ready"))?;

    let badge = |host: &mut Proc| -> TestResult<Value> {
        let list = host.ok("paycore.contacts.list", json!({}))?;
        assert_eq!(list.pointer("/contacts/0/checked"), Some(&json!(false)));
        Ok(list.pointer("/contacts/0/phrase").checked()?.clone())
    };
    let compare_a = json!({"key":key_b});
    let compare_b = json!({"key":key_a});
    assert_eq!(badge(&mut a)?, "idle");
    assert_eq!(a.ok("paycore.contacts.compare", compare_a.clone())?.pointer("/check"), Some(&json!("waiting")));
    wait_for("all six words and acknowledgement", || {
        let first = badge(&mut a)?;
        let second = badge(&mut b)?;
        Ok(first == "matches" && second == "matches")
    })?;

    for (host, key) in [(&mut a, &key_b), (&mut b, &key_a)] {
        let messages = host.ok("paycore.messages.list", json!({"key":key}))?;
        assert!(messages.get_or_null("messages").as_array().checked()?.is_empty());
    }
    b.ok("paycore.contacts.set", json!({"key":key_a,"name":"a","address":address_b}))?;
    assert_ne!(badge(&mut b)?, "matches");
    assert_eq!(b.ok("paycore.contacts.compare", compare_b)?.pointer("/check"), Some(&json!("waiting")));
    wait_for("one changed address is shown as mismatch by both wallets", || {
        let first = badge(&mut a)?;
        let second = badge(&mut b)?;
        Ok(first == "mismatch" && second == "mismatch")
    })?;
    assert_eq!(a.end()?.0, 0);
    assert_eq!(b.end()?.0, 0);
    Ok(())
}

#[path = "support/live_nostr_payment.rs"]
mod live_nostr_payment;

/// 0.5.3: a wallet is deleted with its password and the owner's word that
/// the 24 words are written down, as well as with two of the words. With
/// neither, nothing is deleted; a wrong password deletes nothing either.
#[test]
fn a_wallet_is_deleted_with_the_password_once_the_words_are_kept() -> TestResult {
    let t = Temp::new("delete-kept")?;
    let mut h = Proc::start(HOST_TEST, &t.0, "p", None)?;
    create(&mut h, "pw one", &[])?;
    h.ok("host.lock", json!({}))?;
    let dir = t.0.join("p");
    let profile = dir.join("profile.json");
    let journal = std::fs::read_dir(&dir).checked()?.filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("wallet-")).checked()?.path();
    let instance = journal.file_name().checked()?.to_str().checked()?.strip_prefix("wallet-").checked()?;
    let senders = dir.join(format!("senders-{instance}"));
    let other = dir.join(format!("senders-{}", "f".repeat(32)));
    let marker = dir.join("password-change-pending");
    let unrelated = dir.join("unrelated");
    std::fs::write(&marker, b"").checked()?;
    std::fs::write(&unrelated, b"unrelated").checked()?;
    for path in [&senders, &other] {
        std::fs::create_dir_all(path).checked()?;
        std::fs::write(path.join("state.bin"), b"fixture").checked()?;
    }
    assert_eq!(h.kind("host.profile.delete", json!({"password": "pw one"}))?, "invalid_params");
    assert_eq!(h.kind("host.profile.delete", json!({"password": "pw one", "words_kept": false}))?, "invalid_params");
    assert_eq!(h.kind("host.profile.delete", json!({"password": "nope", "words_kept": true}))?, "wrong_password");
    assert!(profile.exists(), "a refusal deleted nothing");
    assert!(senders.join("state.bin").is_file() && marker.is_file());
    h.ok("host.profile.delete", json!({"password": "pw one", "words_kept": true}))?;
    assert!(!profile.exists());
    assert!(!marker.exists());
    assert_eq!(std::fs::read(unrelated).checked()?, b"unrelated");
    assert!(!senders.exists(), "a deleted profile must not retain sender data");
    assert!(other.join("state.bin").is_file(), "other instances must be left alone");
    assert_eq!(h.end()?, (0, String::new()));
    Ok(())
}

// SECURITY PROBE (audit 16.12.2026): report-14 A7 - `HostParams` takes unknown names. The same
// request is sent to a real host process once with the right name and once with a misspelt one.
#[test]
fn sec_probe_host_params_misspelt_names_are_taken_as_absent() -> TestResult {
    let password = "isolated misspelt parameter fixture";
    let short = |value: &Result<Value, Value>| match value {
        Ok(_) => "ok".to_string(),
        Err(error) => format!("error:{}", error.get_or_null("message")),
    };
    // 1. the creation flow asks for the three-word check before the first unlock
    for name in ["require_backup_confirmation", "require_backup_confirmaton"] {
        let tmp = Temp::new("sec-probe-params-backup")?;
        let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
        let mut params = json!({"network":"test","password":password});
        params[name] = json!(true);
        let created = host.call("host.profile.create", params)?;
        let unlocked = host.call("host.unlock", json!({"password":password}))?;
        println!("PROBE host_params create {name}=true -> create={} first_unlock={}", short(&created), short(&unlocked));
    }
    // 2. the setup choice "chain sync through Tor" sent with the Tor route
    for name in ["sync_over_tor", "sync_over_Tor", "syncOverTor"] {
        let tmp = Temp::new("sec-probe-params-sync")?;
        let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
        host.ok("host.profile.create", json!({"network":"test","password":password}))?;
        host.ok("host.unlock", json!({"password":password}))?;
        let rev = host.status()?.get_or_null("connection").get_or_null("revision").clone();
        let mut params = json!({"action":"tor","way":"tor","bridges":"","expected_revision":rev,"confirmed":true});
        params[name] = json!(true);
        let applied = host.call("host.connection", params)?;
        let route = host.status()?.get_or_null("connection").clone();
        println!("PROBE host_params connection tor {name}=true -> call={} way={} sync_over_tor={}", short(&applied),
            route.get_or_null("way"), route.get_or_null("sync_over_tor"));
    }
    // 3. the setup wizard: the direct Nostr exception chosen, then taken back
    for name in ["nostr_direct", "nostr_dirrect"] {
        let tmp = Temp::new("sec-probe-params-nostr")?;
        let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
        host.ok("host.profile.create", json!({"network":"test","password":password}))?;
        host.ok("host.unlock", json!({"password":password}))?;
        let rev = host.status()?.get_or_null("connection").get_or_null("revision").clone();
        let first = host.ok("host.connection", json!({"action":"checking","expected_revision":rev,
            "confirmed":true,"nostr_direct":true}))?;
        let mut params = json!({"action":"checking","expected_revision":first.get_or_null("revision"),"confirmed":true});
        params[name] = json!(false);
        let applied = host.call("host.connection", params)?;
        let route = host.status()?.get_or_null("connection").clone();
        println!("PROBE host_params connection checking nostr_direct_was={} then {name}=false -> call={} nostr_direct={}",
            first.get_or_null("nostr_direct"), short(&applied), route.get_or_null("nostr_direct"));
    }
    // 4. the stale-answer guard and the decline of automatic connection
    {
        let tmp = Temp::new("sec-probe-params-revision")?;
        let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
        host.ok("host.profile.create", json!({"network":"test","password":password}))?;
        host.ok("host.unlock", json!({"password":password}))?;
        let stale = host.call("host.connection", json!({"action":"direct","consent":true,"expected_revision":777}))?;
        let typo = host.call("host.connection", json!({"action":"direct","consent":true,"expected_revison":777,"decline_automatc":true}))?;
        let route = host.status()?.get_or_null("connection").clone();
        println!("PROBE host_params connection direct expected_revision=777 -> {}", short(&stale));
        println!("PROBE host_params connection direct expected_revison=777 decline_automatc=true -> call={} way={} declined_automatic={}",
            short(&typo), route.get_or_null("way"), route.get_or_null("declined_automatic"));
        let nonsense = host.call("host.status", json!({"no_such_parameter":1,"another":{"deep":[1,2,3]}}))?;
        println!("PROBE host_params status with two unknown parameters -> {}", short(&nonsense));
        // consent itself misspelt: the safe direction
        let consent = host.call("host.connection", json!({"action":"direct","concent":true}))?;
        println!("PROBE host_params connection direct concent=true -> {}", short(&consent));
    }
    Ok(())
}

// SECURITY PROBE (audit 16.12.2026): report-13 A5 - the same paths through the RPC of a real host
// process. `invalid_params` is the refusal of the path itself; any other answer means the path
// passed the host's own check and the request went on. The UNC host is this machine's loopback.
#[cfg(windows)]
#[test]
fn sec_probe_checkpoint_rpc_paths_unc_and_parent_dir() -> TestResult {
    let tmp = Temp::new("sec-probe-checkpoint-paths")?;
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    let password = "isolated checkpoint path fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let out = tmp.0.join("out");
    std::fs::create_dir_all(out.join("sub")).checked()?;
    std::fs::write(out.join("point.gsz"), b"abc").checked()?;
    std::fs::write(out.join("point.gsk51"), b"defg").checked()?;
    let local = out.display().to_string();
    let roots = [
        ("relative", "out".to_string()),
        ("local_drive", local.clone()),
        ("local_with_parent_dir", format!("{local}\\sub\\..")),
        ("unc_loopback", r"\\127.0.0.1\C$\Windows\Temp".to_string()),
        ("verbatim_unc_loopback", r"\\?\UNC\127.0.0.1\C$\Windows\Temp".to_string()),
    ];
    let answer = |host: &mut Proc, method: &str, params: Value| -> TestResult<String> {
        Ok(match host.call(method, params)? {
            Ok(value) => format!("ok:{value}"),
            Err(error) => format!("{}", error.get_or_null("message")),
        })
    };
    for (name, root) in &roots {
        let file = |leaf: &str| format!("{root}\\{leaf}");
        let export = answer(&mut host, "host.export_checkpoint", json!({"file_path":file("sec-probe.gshp")}))?;
        let pair = answer(&mut host, "host.export_checkpoint", json!({"file_path":file("sec-probe.gsz"),
            "kernel_path":file("sec-probe.gsk51"),"expected_height":100,"expected_kind":"gspair51"}))?;
        let preserved = answer(&mut host, "host.export_preserved_checkpoint", json!({"file_path":file("sec-probe.gshp")}))?;
        let import = answer(&mut host, "host.import_zerorisk", json!({"file_path":file("point.gsz"),
            "kernel_path":file("point.gsk51"),"expected_kind":"gspair51"}))?;
        let preview = answer(&mut host, "host.preview_checkpoint", json!({"file_path":file("point.gsz")}))?;
        println!("PROBE checkpoint_rpc root={name} export_checkpoint={export} export_checkpoint(pair)={pair} export_preserved_checkpoint={preserved} import_zerorisk={import} preview_checkpoint={preview}");
    }
    // preview and install with an existing file on the loopback share
    for (name, path) in [("unc_loopback_existing_file", r"\\127.0.0.1\C$\Windows\win.ini"), ("local_existing_file", r"C:\Windows\win.ini"),
        ("local_missing_file", r"C:\Windows\sec-probe-missing.gshp")] {
        let preview = answer(&mut host, "host.preview_checkpoint", json!({"file_path":path}))?;
        let install = answer(&mut host, "host.install_waypoint", json!({"file_path":path,"expected_kind":"extended","pair_id":"0".repeat(64)}))?;
        println!("PROBE checkpoint_rpc {name} preview_checkpoint={preview} install_waypoint={install}");
    }
    let written = std::fs::read_dir(r"C:\Windows\Temp").map(|d| d.filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("sec-probe")).count()).unwrap_or(0);
    println!("PROBE checkpoint_rpc files_named_sec-probe_left_in_C:\\Windows\\Temp={written}");
    Ok(())
}
