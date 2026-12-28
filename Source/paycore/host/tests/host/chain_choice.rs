use super::*;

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
fn previous_chain_cleanup_is_scoped_to_the_unlocked_instance() -> TestResult {
    let t = Temp::new("previous-chain")?;
    let mut host = Proc::with_chain(HOST_TEST, &t.0, "wallet", None, "empty")?;
    let password = json!({"password":"offline test password"});
    host.ok("host.profile.create", json!({"password":"offline test password","network":"test"}))?;
    assert_eq!(host.kind("host.previous_chain", json!({}))?, "locked");
    assert_eq!(host.kind("host.delete_previous_chain", json!({"confirmed":true}))?, "locked");
    host.ok("host.unlock", password)?;
    let profile = t.0.join("wallet");
    let chain = std::fs::read_dir(&profile).checked()?
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().starts_with("chain-")).checked()?.path();
    let id = chain.file_name().checked()?.to_str().checked()?.strip_prefix("chain-").checked()?;
    let export_name = format!("test-15-{}", "c".repeat(64));
    // A chain archived by a release reset of an earlier build: the payload in
    // a slot, its published pair and retired points already moved out of it.
    let slot = "22222222222222222222222222222222";
    let own = profile.join(format!("previous-chain-{id}"));
    let archived = own.join(slot);
    let pair = profile.join(format!("checkpoint-exports-{id}")).join(slot).join(&export_name);
    std::fs::create_dir_all(&pair).checked()?;
    std::fs::write(pair.join("checkpoint.json"), b"point").checked()?;
    std::fs::write(pair.join("history.proof"), b"proof").checked()?;
    let retired = "retired-points-v1/20261128T120000Z-sample";
    std::fs::create_dir_all(archived.join(retired)).checked()?;
    std::fs::write(archived.join(retired).join("own-point.json"), b"retired point").checked()?;
    std::fs::create_dir_all(archived.join("chain")).checked()?;
    std::fs::write(archived.join("chain/fixture"), b"old chain").checked()?;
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
    assert_eq!(before, json!({"copies":4,"bytes":52,"can_export":true}));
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
    assert_eq!(host.kind("host.make_own_point", json!({}))?, "locked");
    assert_eq!(host.kind("host.export_checkpoint", json!({}))?, "locked");
    assert_eq!(host.kind("host.import_zerorisk", json!({}))?, "locked");
    host.ok("host.unlock", json!({"password":"test password"}))?;
    let file = t.0.join("chosen file");
    let proof = t.0.join("another file");
    std::fs::write(&file, b"unused").checked()?;
    std::fs::write(&proof, b"unused").checked()?;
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
    // a point offered by the caller is not a parameter of the host: refused by its name
    assert_eq!(host.kind("host.make_own_point", json!({"point":{"height":17}}))?, "invalid_params");
    assert_eq!(host.kind("host.make_own_point", json!({}))?, "no_point");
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
    let mut command = host_command(HOST_TEST, &t.0, "receiver");
    let profile = t.0.join("receiver");
    command.arg("--chain").arg(&engine).arg("--chain-peer").arg("127.0.0.1:1");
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

/// A file the owner exports must not land among the wallet's own: one named like a journal
/// there would keep the wallet from opening. There is no chain here, so a destination that
/// passes this check gets another refusal, a later one.
#[test]
fn a_checkpoint_is_not_exported_into_the_folders_of_the_wallet() -> TestResult {
    let t = Temp::new("export-into-wallet")?;
    let mut host = Proc::start(HOST_TEST, &t.0, "wallet", None)?;
    create(&mut host, "test password", &[])?;
    host.ok("host.unlock", json!({"password":"test password"}))?;
    let outside = t.0.join("exports");
    std::fs::create_dir_all(&outside).checked()?;
    let name = "journal-ffffffffffffffff.fly";
    assert_eq!(host.kind("host.export_checkpoint", json!({"file_path":outside.join(name)}))?, "checkpoint_export_unavailable");
    let mut kept = Vec::new();
    for root in [t.0.join("wallet"), t.0.join("wallet-guard")] {
        for entry in std::fs::read_dir(&root).checked()? {
            let path = entry.checked()?.path();
            if path.is_dir() { kept.push(path); }
        }
        kept.push(root);
    }
    assert!(kept.iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("wallet-"))
        && p.parent() != Some(t.0.as_path())), "the journal's own folder is among them");
    for folder in kept {
        let file = folder.join(name);
        assert_eq!(host.kind("host.export_checkpoint", json!({"file_path":file}))?, "checkpoint_export_refused",
            "{}", folder.display());
        assert!(!file.exists());
    }
    Ok(())
}

/// The window talks to the chain directly only about actions without files. The others go
/// through `host.*`, which checks the path; asked directly, they stop at the host.
#[test]
fn a_checkpoint_action_with_a_file_is_not_passed_to_the_open_wallet() -> TestResult {
    let t = Temp::new("direct-checkpoint-action")?;
    let mut host = Proc::start(HOST_TEST, &t.0, "wallet", None)?;
    create(&mut host, "test password", &[])?;
    host.ok("host.unlock", json!({"password":"test password"}))?;
    let method = "paycore.chain.checkpoint_control";
    // an action without a file reaches the wallet, which has no chain to ask
    assert_eq!(host.kind(method, json!({"request":{"action":"peers"}}))?, "no_chain");
    let file = t.0.join("point.gshp");
    for action in ["export", "import_zerorisk", "preview_waypoint", "install_waypoint"] {
        assert_eq!(host.kind(method, json!({"request":{"action":action,"file_path":file}}))?, "invalid_params", "{action}");
    }
    assert!(!file.exists());
    assert_eq!(host.status()?.get_or_null("profile"), "unlocked");
    Ok(())
}

// The same checkpoint paths through the RPC of a real host process. `invalid_params` is the
// refusal of the path itself, before it is opened; any other answer means the path passed the
// host's own check. The only UNC host an unfixed build would open is this machine's loopback.
#[cfg(windows)]
#[test]
fn checkpoint_requests_refuse_shares_and_parent_dirs() -> TestResult {
    let tmp = Temp::new("checkpoint-paths")?;
    let mut host = Proc::start(HOST, &tmp.0, "p", None)?;
    let password = "isolated checkpoint path fixture";
    host.ok("host.profile.create", json!({"network":"test","password":password}))?;
    host.ok("host.unlock", json!({"password":password}))?;
    let out = tmp.0.join("out");
    std::fs::create_dir_all(out.join("sub")).checked()?;
    std::fs::write(out.join("point.gsz"), b"abc").checked()?;
    std::fs::write(out.join("point.gsk51"), b"defg").checked()?;
    let local = out.display().to_string();
    let file = |root: &str, leaf: &str| format!("{root}\\{leaf}");
    let answers = |host: &mut Proc, root: &str| -> TestResult<Vec<(&'static str, String)>> {
        let mut all = Vec::new();
        for (name, method, params) in [
            ("export", "host.export_checkpoint", json!({"file_path":file(root, "path-check.gshp")})),
            ("export of a pair", "host.export_checkpoint", json!({"file_path":file(root, "path-check.gsz"),
                "kernel_path":file(root, "path-check.gsk51"),"expected_height":100,"expected_kind":"gspair51"})),
            ("export of a kept point", "host.export_preserved_checkpoint", json!({"file_path":file(root, "path-check.gshp")})),
            ("import", "host.import_zerorisk", json!({"file_path":file(root, "point.gsz"),
                "kernel_path":file(root, "point.gsk51"),"expected_kind":"gspair51"})),
        ] {
            all.push((name, host.kind(method, params)?));
        }
        Ok(all)
    };
    // a plain local folder passes the path check of every input: the refusals come later
    for (name, kind) in answers(&mut host, &local)? {
        assert_ne!(kind, "invalid_params", "{name} of a local file");
    }
    for root in [
        "out".to_string(),
        format!("{local}\\sub\\.."),
        r"\\127.0.0.1\C$\Windows\Temp".to_string(),
        r"//127.0.0.1/C$/Windows/Temp".to_string(),
        r"\\?\UNC\127.0.0.1\C$\Windows\Temp".to_string(),
        r"\\.\C:\Windows\Temp".to_string(),
        r"\\server\share".to_string(),
    ] {
        for (name, kind) in answers(&mut host, &root)? {
            assert_eq!(kind, "invalid_params", "{name} in {root}");
        }
    }
    Ok(())
}
