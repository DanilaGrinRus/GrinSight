use super::*;

#[test]
fn suspend_revokes_only_the_temporary_reader_and_rejects_stale_approvals() -> TestResult {
    let tmp = Temp::new("suspend-reader")?;
    let chain = Chain::new(&tmp.0)?;
    let mut args = host_command(HOST_TEST, &tmp.0, "p");
    args.arg("--managed-test-route")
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
    let reserved = h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get("reserved").cloned().checked()?;
    for _ in 0..2 {
        h.ok("host.window.suspend", json!({}))?;
        assert_eq!(h.status()?.get("profile"), Some(&json!("locked")));
        assert_eq!(h.kind("host.unlock", json!({"password":"not the password"}))?, "wrong_password");
        for method in ["paycore.info", "paycore.send.intent", "paycore.send.prepare",
            "paycore.send.broadcast", "paycore.delivery.pump", "paycore.send.pump", "paycore.delivery.reply",
            "paycore.send.cancel", "paycore.send.status", "host.exchange.fund", "host.identity.export",
            "other_coins.send", "host.profile.mnemonic", "paycore.chain.checkpoint_control"] {
            assert_eq!(h.kind(method, json!({"op":op}))?, "locked", "{method}");
        }
    }
    assert_eq!(h.ok("host.unlock", unlock.clone())?.get("resumed"), Some(&json!(true)));
    assert_eq!(h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get("reserved"), Some(&reserved));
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
    assert_eq!((*st.get_or_null("transport")), json!({"available": false, "configured": false, "route_settings": null, "direct_chat": false, "socks_chat": false, "payments_without_tor": false, "relay_count": 0, "chat_relay_count": 0, "phase": "none", "error": null, "problem": null, "notice": null, "problem_channel": null, "starts": 0, "failures": 0}));
    assert_eq!(h.kind("paycore.wallet.chain_status", json!({}))?, "locked");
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
    assert_eq!(h.kind("paycore.wallet.chain_status", json!({}))?, "locked", "created is not unlocked");

    assert_eq!(h.kind("host.unlock", json!({"password": "pw onf"}))?, "wrong_password");
    assert_eq!(h.kind("host.unlock", json!({}))?, "invalid_params");
    assert_eq!(h.kind("paycore.wallet.chain_status", json!({}))?, "locked");
    let opened = h.ok("host.unlock", json!({"password": "pw one"}))?;
    // "caught_up": the blocks a profile starts with are not steps the guard
    // is moved for; it follows at the next opening
    assert_eq!(opened, json!({"guard": "caught_up", "guard_key": "existing", "recovered": false, "word_count": 24, "words_due": false}));
    assert_eq!((*h.status()?.get_or_null("profile")), "unlocked");
    assert_eq!(h.kind("host.unlock", json!({"password": "pw one"}))?, "already_unlocked");
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("spendable")), "0");
    assert_eq!(h.kind("paycore.delivery.pump", json!({}))?, "no_mailbox", "no transport was given");

    // the phrase is shown again only for the password
    assert_eq!((*h.ok("host.profile.mnemonic", json!({"password": "pw one"}))?.get_or_null("mnemonic")), phrase.as_str());
    assert_eq!(h.kind("host.profile.mnemonic", json!({"password": "pw two"}))?, "wrong_password");
    assert_eq!(h.kind("host.profile.mnemonic", json!({}))?, "invalid_params");

    h.ok("host.lock", json!({}))?;
    assert_eq!((*h.status()?.get_or_null("profile")), "locked");
    assert_eq!(h.kind("paycore.wallet.chain_status", json!({}))?, "locked");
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
    assert_eq!((*again.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("spendable")), "0");
    again.ok("host.lock", json!({}))?;
    second.ok("host.profile.change_password", json!({"password": "pw two", "new_password": "pw three"}))?;
    assert_eq!(again.kind("host.profile.change_password", json!({"password": "pw two", "new_password": "pw four"}))?, "wrong_password");
    assert_eq!((*again.ok("host.unlock", json!({"password": "pw three"}))?.get_or_null("guard")), "match");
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
    // The owner chooses about unattended receive, so the wallet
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
    assert_eq!(opened, json!({"guard": "rolled_back", "guard_key": "existing", "recovered": true, "word_count": 24, "words_due": false}));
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
    assert_eq!(opened, json!({"guard": "missing", "guard_key": "reset", "recovered": true, "word_count": 24, "words_due": false}));
    h.ok("host.lock", json!({}))?;
    assert_eq!(
        h.ok("host.unlock", json!({"password": "pw", "reset_guard": true}))?,
        json!({"guard": "match", "guard_key": "existing", "recovered": false, "word_count": 24, "words_due": false}),
        "a good key is not reset"
    );
    h.ok("host.lock", json!({}))?;

    // a good key beside a value that is cut short, or altered at its full
    // length: noticed, left alone, and replaced only on request
    for cut in [true, false] {
        let key_before = std::fs::read(&key).checked()?;
        // values of earlier keys stay in the directory; the newest is in use
        let mut values = Vec::new();
        for entry in std::fs::read_dir(&guard).checked()? {
            let path = entry.checked()?.path();
            if path.extension().is_some_and(|e| e == "dat") {
                values.push((std::fs::metadata(&path).checked()?.modified().checked()?, path));
            }
        }
        values.sort();
        let value = values.pop().checked()?.1;
        let mut damaged = std::fs::read(&value).checked()?;
        if cut {
            damaged.truncate(damaged.len() / 2);
        } else {
            *damaged.last_mut().checked()? ^= 1;
        }
        std::fs::write(&value, &damaged).checked()?;
        let e = h.call("host.unlock", json!({"password": "pw"}))?.checked_error()?;
        assert_eq!((&(*e.get_or_null("message")), &(*(*e.get_or_null("data")).get_or_null("reason"))), (&json!("guard"), &json!("damaged")), "cut: {cut}");
        assert_eq!(std::fs::read(&key).checked()?, key_before, "the key is left as it was");
        assert_eq!(std::fs::read(&value).checked()?, damaged, "and so is the value");
        let opened = h.ok("host.unlock", json!({"password": "pw", "reset_guard": true}))?;
        assert_eq!(opened, json!({"guard": "missing", "guard_key": "reset", "recovered": true, "word_count": 24, "words_due": false}), "cut: {cut}");
        h.ok("host.lock", json!({}))?;
        assert_eq!((*h.ok("host.unlock", json!({"password": "pw"}))?.get_or_null("guard")), "match");
        h.ok("host.lock", json!({}))?;
    }

    // the guard is gone altogether: the profile came from elsewhere
    std::fs::rename(&guard, t.0.join("guard-moved")).checked()?;
    let opened = h.ok("host.unlock", json!({"password": "pw"}))?;
    assert_eq!(opened, json!({"guard": "missing", "guard_key": "created", "recovered": true, "word_count": 24, "words_due": false}));
    assert_eq!((*h.ok("paycore.wallet.chain_status", json!({}))?["balance"].clone().get_or_null("spendable")), (5 * GRIN).to_string());
    h.ok("host.lock", json!({}))?;

    // the journal is gone: no empty wallet appears in its place
    std::fs::rename(&journal, t.0.join("journal-moved")).checked()?;
    assert_eq!(h.kind("host.unlock", json!({"password": "pw"}))?, "no_journal");
    assert!(!journal.exists());
    assert_eq!((*h.status()?.get_or_null("profile")), "locked");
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
    let mut command = host_command(HOST_TEST, base, "p");
    command.arg("--device-key-stdin");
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
    assert_eq!(h.kind("host.device_key", json!({}))?, "method_not_found");
    // and a word the host does not know is refused before any method is looked up
    assert_eq!(h.kind("host.device_key", json!({"key": other}))?, "invalid_params");
    assert_eq!(h.end()?.0, 0);
    let key_file = only_dir(&t.0.join("p-guard"), "")?.join("guard.key");
    let kept = std::fs::read(&key_file).checked()?;

    // this device again
    let mut h = with_device_key(&t.0, &device_key_line(&this))?;
    assert_eq!(h.ok("host.unlock", json!({"password": "pw"}))?, json!({"guard": "match", "guard_key": "existing", "recovered": false, "word_count": 24, "words_due": false}));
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
        json!({"guard": "missing", "guard_key": "reset", "recovered": true, "word_count": 24, "words_due": false})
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
    let mut command = host_command(HOST_TEST, &t.0, "p");
    command.arg("--device-key-stdin");
    let (code, said) = Proc::spawn(command)?.end()?;
    assert_eq!((code, said.trim()), (2, "fly-paycore-host: the first line must be the device key"), "no line at all");
    Ok(())
}

/// A wallet is deleted with its password and the owner's word that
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
