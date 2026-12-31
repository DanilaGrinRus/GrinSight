//! Exercise the real host and permission stores offline. Where needed the
//! chain and transport stand-ins exchange data in the test directory.
use super::*;

fn open(tmp: &Temp, create: bool) -> TestResult<Proc> {
    let program = tmp.0.join(Path::new(HOST_TEST).file_name().checked()?);
    // Board and exchange helpers are discovered next to the executable.
    if create {
        std::fs::copy(HOST_TEST, &program).checked()?;
    }
    let mut command = host_command(program, &tmp.0, "p");
    command.arg("--managed-test-route");
    let mut host = Proc::spawn(command)?;
    let password = "isolated route fixture";
    if create {
        host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    }
    host.ok("host.unlock", json!({"password":password}))?;
    Ok(host)
}

fn restart(tmp: &Temp, mut host: Proc) -> TestResult<Proc> {
    let before = host.ok("host.connection", json!({}))?;
    assert_eq!(host.end()?.0, 0);
    let mut host = open(tmp, false)?;
    let after = host.ok("host.connection", json!({}))?;
    for key in [
        "way", "route_profile", "sync_over_tor", "nostr_direct", "glaux_paused",
        "board_wants_direct", "exchange_wants_direct", "board_forced_tor", "exchange_forced_tor",
    ] {
        assert_eq!(before[key], after[key], "{key} changed during restart");
    }
    Ok(host)
}

fn edit(host: &mut Proc, mut params: Value) -> TestResult<Value> {
    params["confirmed"] = json!(true);
    params["expected_revision"] = host.ok("host.connection", json!({}))?["revision"].clone();
    host.ok("host.connection", params)
}

fn tor(host: &mut Proc) -> TestResult<Value> {
    host.ok("host.connection", json!({"action":"tor","way":"tor","bridges":"","checked":true}))
}

#[test]
fn ui_scope_is_unlocked_instance_only_and_removed_before_slot_reuse() -> TestResult {
    let tmp = Temp::new("ui-scope")?;
    let slot = "profile-2";
    let start = || Proc::start(HOST_TEST, &tmp.0, slot, None);
    let password = "display preferences fixture";
    let mut host = start()?;
    assert!(host.status()?["ui_scope"].is_null());
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    assert!(host.status()?["ui_scope"].is_null());
    host.ok("host.unlock", json!({"password":password}))?;
    let scope = host.status()?["ui_scope"].as_str().checked()?.to_owned();
    let id = scope.strip_prefix("ui-").checked()?;
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let mine = tmp.0.join(slot).join(&scope);
    let other = tmp.0.join(slot).join("ui-0123456789abcdef0123456789abcdef");
    for dir in [&mine, &other] {
        std::fs::create_dir_all(dir).checked()?;
        std::fs::write(dir.join("ui.txt"), b"local display fixture").checked()?;
    }
    assert!(host.ok("host.window.suspend", json!({}))?["ui_scope"].is_null());
    assert!(host.status()?["ui_scope"].is_null());
    host.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(host.status()?["ui_scope"], scope);
    host.ok("host.lock", json!({}))?;
    assert!(host.status()?["ui_scope"].is_null());
    assert_eq!(host.end()?.0, 0);

    let mut host = start()?;
    assert!(host.status()?["ui_scope"].is_null());
    host.ok("host.unlock", json!({"password":password}))?;
    assert_eq!(host.status()?["ui_scope"], scope);
    assert_eq!(host.kind("host.profile.delete", json!({"password":"wrong","words_kept":true}))?, "wrong_password");
    assert!(mine.join("ui.txt").is_file());
    host.ok("host.profile.delete", json!({"password":password,"words_kept":true}))?;
    assert!(host.status()?["ui_scope"].is_null());
    assert!(!mine.try_exists().checked()?);
    assert!(other.join("ui.txt").is_file());
    assert_eq!(host.end()?.0, 0);

    let mut host = start()?;
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    assert!(host.status()?["ui_scope"].is_null());
    host.ok("host.unlock", json!({"password":password}))?;
    let next = host.status()?["ui_scope"].as_str().checked()?.to_owned();
    assert_ne!(next, scope);
    assert!(next.starts_with("ui-"));
    assert!(other.join("ui.txt").is_file());
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

const MODULES: &[&str] = &[
    "board",
    #[cfg(feature = "exchange-orkoswap")]
    "exchange",
];

fn check_grants(host: &mut Proc, grants: u8) -> TestResult {
    for (index, module) in MODULES.iter().enumerate() {
        let status = host.ok(&format!("host.{module}.status"), json!({}))?;
        assert_eq!(status["direct_allowed"], grants & (1 << index) != 0, "{module}");
    }
    Ok(())
}

fn address_start(revision: &Value) -> Value {
    json!({
        "action":"tor", "way":"tor", "bridges":"", "checked":false,
        "route_profile":2, "sync_over_tor":false, "nostr_direct":true,
        "consent":true, "confirmed":true, "expected_way":"pending", "expected_revision":revision
    })
}

#[test]
fn address_start_saves_one_unchecked_route_without_module_grants() -> TestResult {
    let tmp = Temp::new("address-start")?;
    let mut host = open(&tmp, true)?;
    let initial = host.ok("host.connection", json!({}))?;
    assert_eq!(initial["way"], "pending");
    let applied = host.ok("host.connection", address_start(&initial["revision"]))?;
    assert_eq!(applied["revision"].as_u64(), initial["revision"].as_u64().checked()?.checked_add(1));
    assert_eq!(applied["way"], "tor");
    assert_eq!(applied["route_profile"], 2);
    assert_eq!(applied["sync_over_tor"], false);
    assert_eq!(applied["nostr_direct"], true);
    check_grants(&mut host, 0)?;
    host = restart(&tmp, host)?;
    let status = host.status()?;
    assert_eq!(status["direct_post"], false);
    assert_eq!(status["tor_off"], false);
    for route in [&applied, &status["connection"]] {
        assert_eq!(route["bridges"], "");
        assert_eq!(route["temporary_sync"], false);
        for key in ["checked", "direct_consent", "verified_relays", "board_route", "exchange_route"] {
            assert_eq!(route.get(key), Some(&Value::Null), "{key}");
        }
    }
    check_grants(&mut host, 0)?;
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

#[test]
fn address_start_keeps_chain_and_nostr_running_without_a_tor_receipt() -> TestResult {
    for restore in [false, true] {
        let tmp = Temp::new(if restore { "address-restore" } else { "address-create" })?;
        let relay = tmp.relay()?;
        let start = || Proc::with_chain(HOST, &tmp.0, "p", Some(&relay), "fixture.invalid");
        let mut host = start()?;
        let password = "isolated address startup fixture";
        if restore {
            let phrase = std::iter::repeat_n("abandon", 23).chain(["art"]).collect::<Vec<_>>().join(" ");
            host.ok("host.profile.restore", json!({"network":"test", "password":password, "mnemonic":phrase}))?;
        } else {
            host.ok("host.profile.create", json!({"network":"test", "password":password}))?;
        }
        host.ok("host.unlock", json!({"password":password}))?;
        host.ok("paycore.identity.create", json!({}))?;
        let initial = host.status()?;
        assert_eq!(initial["chain"]["starts"], 0);
        assert_eq!(initial["transport"]["starts"], 0);
        host.ok("host.connection", address_start(&initial["connection"]["revision"]))?;
        for reopened in [false, true] {
            if reopened {
                host.end()?;
                host = start()?;
                host.ok("host.unlock", json!({"password":password}))?;
            }
            // Android detaches and revokes any temporary grant on reattachment.
            host.ok("host.connection", json!({"action":"stop_temporary_sync"}))?;
            wait_for("direct chain and Nostr before any Tor check", || {
                let status = host.status()?;
                Ok(status["chain"]["phase"] == "ready" && status["transport"]["phase"] == "ready")
            })?;
            let status = host.status()?;
            assert_eq!(status["connection"]["route_profile"], 2);
            assert_eq!(status["connection"]["checked"], Value::Null);
            assert_eq!(status["connection"]["temporary_sync"], false);
            assert_eq!(status["direct_post"], false);
            assert_eq!(status["tor_off"], false);
            assert_eq!(status["chain"]["starts"], 1);
        }
        host.end()?;
    }
    Ok(())
}

#[test]
fn address_start_rejects_stale_incomplete_or_broader_consent() -> TestResult {
    let tmp = Temp::new("address-consent")?;
    let mut host = open(&tmp, true)?;
    let initial = host.ok("host.connection", json!({}))?;
    let request = address_start(&initial["revision"]);
    for (key, value) in [
        ("consent", json!(false)), ("confirmed", json!(false)),
        ("expected_way", Value::Null), ("expected_revision", Value::Null),
        ("sync_over_tor", Value::Null), ("nostr_direct", Value::Null),
        ("route_profile", json!(0)), ("way", json!("snowflake")),
        ("bridges", json!("unexpected")), ("checked", json!(true)), ("checked", Value::Null),
        ("verified_relays", json!([])), ("board_route", json!("direct")), ("exchange_route", json!("direct")),
        ("temporary_sync", json!(true)), ("temporary_only", json!(true)),
    ] {
        let mut wrong = request.clone();
        wrong[key] = value;
        assert_eq!(host.kind("host.connection", wrong)?, "invalid_params", "{key}");
    }
    assert_eq!(host.ok("host.connection", json!({}))?, initial);
    let offline = host.ok("host.connection", json!({"action":"offline"}))?;
    assert_eq!(offline["way"], "pending");
    assert_eq!(host.kind("host.connection", request)?, "connection_changed");
    assert_eq!(host.ok("host.connection", json!({}))?, offline);
    let active = tor(&mut host)?;
    let mut wrong = address_start(&active["revision"]);
    wrong["expected_way"] = json!("tor");
    assert_eq!(host.kind("host.connection", wrong)?, "invalid_params");
    assert_eq!(host.ok("host.connection", json!({}))?, active);
    check_grants(&mut host, 0)?;
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

fn configure_legacy_grants(host: &mut Proc, grants: u8) -> TestResult {
    for (i, module) in MODULES.iter().enumerate() {
        host.ok(&format!("host.{module}.configure"), json!({
            "enabled":true,"confirmed":true,"direct_only":grants & (1 << i) != 0
        }))?;
    }
    check_grants(host, grants)
}

#[test]
fn all_tor_survives_direct_and_does_not_restore_revoked_module_grants() -> TestResult {
    let tmp = Temp::new("tor-grants")?;
    let mut host = open(&tmp, true)?;
    tor(&mut host)?;
    edit(&mut host, json!({"action":"nostr_route","nostr_direct":true}))?;
    assert_eq!(host.end()?.0, 0);
    // Versions before the separate service choices saved a direct wish this way.
    let path = tmp.0.join("p").join("connection-route.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&path).checked()?).checked()?;
    old["services"] = json!({"board":"address","exchange":"address","glaux_paused":false});
    std::fs::write(&path, serde_json::to_vec(&old).checked()?).checked()?;
    let mut host = open(&tmp, false)?;
    assert_eq!(host.ok("host.connection", json!({}))?["board_wants_direct"], true);
    let all = (1u8 << MODULES.len()) - 1;
    for grants in 0..=all {
        configure_legacy_grants(&mut host, grants)?;
        edit(&mut host, json!({"action":"route_profile","route_profile":1}))?;
        host = restart(&tmp, host)?;
        check_grants(&mut host, 0)?;
        host.ok("host.connection", json!({"action":"direct","consent":true}))?;
        host = restart(&tmp, host)?;
        // Restarting under AllTor discards dormant legacy permissions.
        // Choosing Direct for the wallet must not recreate them.
        check_grants(&mut host, 0)?;
        configure_legacy_grants(&mut host, grants)?;
        host = restart(&tmp, host)?;
        check_grants(&mut host, grants)?;
        if grants == all {
            for module in MODULES {
                host.ok(&format!("host.{module}.configure"), json!({
                    "enabled":true,"confirmed":true,"direct_allowed":false
                }))?;
            }
            host = restart(&tmp, host)?;
            check_grants(&mut host, 0)?;
        }
        let restored = tor(&mut host)?;
        assert_eq!(restored["route_profile"], 1);
        assert_eq!(restored["nostr_direct"], false);
        assert_eq!(restored["direct_consent"], Value::Null);
        assert_eq!(restored["glaux_paused"], false);
        for key in ["sync_over_tor", "board_forced_tor", "exchange_forced_tor"] {
            assert_eq!(restored[key], true, "{key}");
        }
        check_grants(&mut host, 0)?;
        host = restart(&tmp, host)?;
        check_grants(&mut host, 0)?;
        let custom = edit(&mut host, json!({"action":"route_profile","route_profile":0}))?;
        assert_eq!(custom["nostr_direct"], true);
        assert_eq!(custom["board_wants_direct"], true);
        host = restart(&tmp, host)?;
        // A saved route preference is not permission to connect directly.
        check_grants(&mut host, 0)?;
    }
    assert_eq!(host.end()?.0, 0);
    Ok(())
}

#[test]
fn custom_glaux_resume_keeps_other_routes_and_requires_separate_direct_permission() -> TestResult {
    let tmp = Temp::new("tor-glaux-pause")?;
    let mut host = open(&tmp, true)?;
    host.ok("paycore.identity.create", json!({}))?;
    tor(&mut host)?;
    edit(&mut host, json!({"action":"route_profile","route_profile":1}))?;
    assert_eq!(host.end()?.0, 0);
    // Older AllTor records carried their pause in the preset itself.
    let path = tmp.0.join("p").join("connection-route.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&path).checked()?).checked()?;
    old.as_object_mut().checked()?.remove("glaux_hold");
    std::fs::write(&path, serde_json::to_vec(&old).checked()?).checked()?;
    let mut host = open(&tmp, false)?;
    edit(&mut host, json!({"action":"sync_over_tor","enabled":false}))?;
    edit(&mut host, json!({"action":"route_profile","route_profile":2}))?;
    let custom = edit(&mut host, json!({"action":"route_profile","route_profile":0}))?;
    assert_eq!(custom["glaux_paused"], true);
    host = restart(&tmp, host)?;
    let direct = host.ok("host.connection", json!({"action":"direct","consent":true}))?;
    assert_eq!(direct["glaux_paused"], true);
    let address = std::net::TcpListener::bind("127.0.0.1:0").checked()?.local_addr().checked()?;
    let mut settings = json!({"enabled":true,"route":"direct","listen":address.to_string()});
    assert_eq!(host.kind("host.glaux.configure", settings.clone())?, "glaux_refused");
    let back = tor(&mut host)?;
    assert_eq!(back["glaux_paused"], true);
    host = restart(&tmp, host)?;
    assert_eq!(host.kind("host.connection", json!({
        "action":"glaux_resume","confirmed":true,"expected_revision":custom["revision"]
    }))?, "connection_changed");
    let resumed = edit(&mut host, json!({"action":"glaux_resume"}))?;
    assert_eq!(resumed["glaux_paused"], false);
    for key in ["route_profile", "sync_over_tor", "nostr_direct", "board_forced_tor", "exchange_forced_tor"] {
        assert_eq!(resumed[key], custom[key], "{key}");
    }
    host = restart(&tmp, host)?;
    host.ok("host.connection", json!({"action":"direct","consent":true}))?;
    host.ok("host.glaux.configure", settings.clone())?;
    tor(&mut host)?;
    let status = host.ok("host.glaux.status", json!({}))?;
    assert_eq!(status["configured_enabled"], true);
    assert_eq!(status["enabled"], false);
    assert_eq!(status["beside_tor"], false);
    assert_eq!(host.kind("host.glaux.configure", settings.clone())?, "glaux_refused");
    settings["beside_tor"] = json!(true);
    assert_eq!(host.ok("host.glaux.configure", settings)?["enabled"], true);
    assert_eq!(host.end()?.0, 0);
    Ok(())
}
