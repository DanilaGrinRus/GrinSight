use super::{create, wait_for, Checked, Proc, Temp, TestResult, HOST_TEST};
use fly_paycore_host::profile;
use fly_paycore_store::{Dir, FsDir};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

const LEGACY_DIR: &str = "GRINSIGHT_TEST_LEGACY_LOCK_DIR";
const LEGACY_READY: &str = "GRINSIGHT_TEST_LEGACY_LOCK_READY";
const EXISTING: &str = "00112233445566778899aabbccddeeff";
const PROFILE_PASSWORD: &str = "synthetic-profile-password";
const NEW_PASSWORD: &str = "synthetic-replacement-password";

#[test]
#[ignore = "a subprocess takes the legacy journal lock for the parent test"]
fn hold_legacy_journal_lock() -> TestResult {
    let directory = PathBuf::from(std::env::var_os(LEGACY_DIR).checked()?);
    let ready = PathBuf::from(std::env::var_os(LEGACY_READY).checked()?);
    let _lock = FsDir::new(&directory).checked()?.lock().checked()?;
    fs::write(ready, []).checked()?;
    std::io::stdin().read_line(&mut String::new()).checked()?;
    Ok(())
}

struct LegacyLock(Child);

impl LegacyLock {
    fn start(directory: &Path, ready: &Path) -> TestResult<Self> {
        let child = Command::new(std::env::current_exe().checked()?)
            .args([
                "--exact",
                "profile_recovery::hold_legacy_journal_lock",
                "--ignored",
            ])
            .env(LEGACY_DIR, directory)
            .env(LEGACY_READY, ready)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .checked()?;
        let lock = Self(child);
        wait_for("legacy journal lock", || Ok(ready.is_file()))?;
        Ok(lock)
    }
}

impl Drop for LegacyLock {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn instance_name(profile_dir: &Path) -> TestResult<String> {
    let secrets = profile::open(profile_dir, PROFILE_PASSWORD.as_bytes(), 10).checked()?;
    Ok(secrets
        .instance
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn snapshot(dir: &Path) -> TestResult<Vec<(PathBuf, Vec<u8>)>> {
    let mut files = Vec::new();
    for spot in fs::read_dir(dir).checked()? {
        let entry = spot.checked()?;
        if entry.file_type().checked()?.is_file() {
            // Windows will not read through another process's byte lock.
            // The two lock files are always empty. Keep their names and
            // check their metadata alongside the contents of the data files.
            let name = entry.file_name();
            let bytes = if matches!(name.to_str(), Some("lock" | "profile.publish.lock")) {
                assert_eq!(entry.metadata().checked()?.len(), 0);
                Vec::new()
            } else {
                fs::read(entry.path()).checked()?
            };
            files.push((entry.path(), bytes));
        } else {
            files.extend(snapshot(&entry.path())?);
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn timely_kind(host: &mut Proc, method: &str, params: Value) -> TestResult<String> {
    host.next_id = host.next_id.checked_add(1).checked()?;
    let request = json!({"jsonrpc": "2.0", "id": host.next_id, "method": method, "params": params});
    host.send(&request.to_string())?;
    let answer = host
        .answers
        .recv_timeout(Duration::from_secs(10))
        .checked()??;
    Ok(answer
        .pointer("/error/data/kind")
        .and_then(Value::as_str)
        .checked()?
        .to_owned())
}

#[test]
fn legacy_writer_blocks_password_deletion_and_guard_recovery_without_writes() -> TestResult {
    let temp = Temp::new("legacy-profile-lock")?;
    let mut host = Proc::start(HOST_TEST, &temp.0, "p", None)?;
    let phrase = create(&mut host, PROFILE_PASSWORD, &[])?;
    let mut words = phrase.split_whitespace();
    let typed = format!(
        "1 {} 2 {}",
        words.next().checked()?,
        words.next().checked()?
    );
    let profile_dir = temp.0.join("p");
    let guard_root = temp.0.join("p-guard");
    let instance = instance_name(&profile_dir)?;
    let journal = profile_dir.join(format!("wallet-{instance}"));
    let guard = guard_root.join(&instance);
    fs::write(guard.join("guard.key"), b"synthetic broken guard").checked()?;

    let change = json!({"password": PROFILE_PASSWORD, "new_password": NEW_PASSWORD});
    let delete = json!({"password": PROFILE_PASSWORD, "words": &typed});
    let reset = json!({"password": PROFILE_PASSWORD, "reset_guard": true});
    {
        let _hold = LegacyLock::start(&journal, &temp.0.join("legacy-ready"))?;
        let before = (snapshot(&profile_dir)?, snapshot(&guard_root)?);
        for (method, params) in [
            ("host.profile.change_password", change.clone()),
            ("host.profile.delete", delete),
            ("host.unlock", reset.clone()),
        ] {
            assert_eq!(timely_kind(&mut host, method, params)?, "busy_other_copy");
            assert!(
                (snapshot(&profile_dir)?, snapshot(&guard_root)?) == before,
                "a refusal changed the synthetic profile"
            );
        }
    }

    assert_eq!(
        host.ok("host.unlock", reset)?.get("guard_key"),
        Some(&json!("reset"))
    );
    let mut another = Proc::start(HOST_TEST, &temp.0, "p", None)?;
    assert_eq!(
        timely_kind(&mut another, "host.profile.change_password", change.clone())?,
        "profile_busy"
    );
    host.ok("host.profile.change_password", change)?;
    host.ok("host.lock", json!({}))?;
    another.ok(
        "host.profile.change_password",
        json!({"password": NEW_PASSWORD, "new_password": PROFILE_PASSWORD}),
    )?;
    another.ok(
        "host.profile.delete",
        json!({"password": PROFILE_PASSWORD, "words": &typed}),
    )?;
    assert!(!profile_dir.join(profile::FILE).exists());
    assert!(!guard.exists());
    let _ = host.end()?;
    let _ = another.end()?;
    Ok(())
}

struct PartialCreation(Proc);

impl Drop for PartialCreation {
    fn drop(&mut self) {
        let _ = self.0.child.kill();
        let _ = self.0.child.wait();
    }
}

fn start_partial(temp: &Temp, phase: &str) -> TestResult<PartialCreation> {
    start_stopped(temp, phase, "host.profile.create",
        json!({"password": PROFILE_PASSWORD, "network": "automated", "test": {"creation_stop": phase}}))
}

fn start_stopped(temp: &Temp, phase: &str, method: &str, params: Value) -> TestResult<PartialCreation> {
    let mut child = PartialCreation(Proc::start(HOST_TEST, &temp.0, "p", None)?);
    child.0.send(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string())?;
    wait_for("profile creation stage", || {
        Ok(child.0.events.lock().checked()?.iter().any(|event| {
            event.get("method").and_then(Value::as_str) == Some("host.test_creation_stage")
                && event.pointer("/params/stage").and_then(Value::as_str) == Some(phase)
        }))
    })?;
    Ok(child)
}

fn marker_count(path: &Path) -> TestResult<usize> {
    Ok(fs::read_dir(path)
        .checked()?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("creating-"))
        })
        .count())
}

fn saved_data(path: &Path) -> TestResult<()> {
    fs::create_dir_all(path).checked()?;
    fs::write(path.join("saved"), b"pre-existing").checked()
}

#[test]
fn a_kill_at_each_creation_stage_leaves_only_a_published_profile_or_no_attempt() -> TestResult {
    for phase in [
        "after_marker",
        "after_journal_dir",
        "after_guard_dir",
        "before_vault",
        "after_vault",
    ] {
        let temp = Temp::new(phase)?;
        let profile_dir = temp.0.join("p");
        let guard_root = temp.0.join("p-guard");
        let existing_wallet = profile_dir.join(format!("wallet-{EXISTING}"));
        let existing_guard = guard_root.join(EXISTING);
        for path in [&existing_wallet, &existing_guard] {
            saved_data(path)?;
        }
        let child = start_partial(&temp, phase)?;
        assert!(marker_count(&profile_dir)? > 0);
        drop(child);

        let mut reopened = Proc::start(HOST_TEST, &temp.0, "p", None)?;
        let expected = if phase == "after_vault" {
            "locked"
        } else {
            "none"
        };
        assert_eq!(reopened.status()?.get("profile"), Some(&json!(expected)));
        assert_eq!(marker_count(&profile_dir)?, 0);
        assert_eq!(marker_count(&guard_root)?, 0);
        for path in [&existing_wallet, &existing_guard] {
            assert_eq!(fs::read(path.join("saved")).checked()?, b"pre-existing");
        }
        if expected == "locked" {
            reopened.ok("host.unlock", json!({"password": PROFILE_PASSWORD}))?;
        } else {
            assert_eq!(
                fs::read_dir(&profile_dir)
                    .checked()?
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .count(),
                1
            );
            assert_eq!(fs::read_dir(&guard_root).checked()?.count(), 1);
        }
        let _ = reopened.end()?;
    }
    Ok(())
}

#[test]
fn startup_leaves_another_hosts_live_creation_alone() -> TestResult {
    let temp = Temp::new("held-creation")?;
    let creator = start_partial(&temp, "after_guard_dir")?;
    let profile_dir = temp.0.join("p");
    let guard_root = temp.0.join("p-guard");
    let before = (snapshot(&profile_dir)?, snapshot(&guard_root)?);
    let mut second = Proc::start(HOST_TEST, &temp.0, "p", None)?;
    assert_eq!(second.status()?.get("profile"), Some(&json!("none")));
    assert_eq!(
        timely_kind(
            &mut second,
            "host.profile.create",
            json!({"password": PROFILE_PASSWORD, "network": "automated"})
        )?,
        "profile_busy"
    );
    assert!((snapshot(&profile_dir)?, snapshot(&guard_root)?) == before);
    let _ = second.end()?;
    drop(creator);
    Ok(())
}

#[test]
fn corrupt_and_unowned_creation_markers_are_quarantined_without_deleting_directories() -> TestResult
{
    let temp = Temp::new("bad-creation-markers")?;
    let profile_dir = temp.0.join("p");
    let guard_root = temp.0.join("p-guard");
    let old_wallet = profile_dir.join(format!("wallet-{EXISTING}"));
    let old_guard = guard_root.join(EXISTING);
    let nearby = temp.0.join("nearby");
    for path in [&old_wallet, &old_guard, &nearby] {
        saved_data(path)?;
    }
    let record = |wallet: &Path, guard: &Path| {
        json!({"directories": [wallet, guard], "vault_sha256": vec![0u8; 32]})
            .to_string()
            .into_bytes()
    };
    for bytes in [
        b"broken".to_vec(),
        record(&old_wallet, &old_guard),
        record(&nearby, &old_guard),
        record(&profile_dir.join("..").join("nearby"), &old_guard),
    ] {
        let marker = profile_dir.join(format!("creating-{EXISTING}.json"));
        let bad = marker.with_extension("bad");
        fs::write(&marker, &bytes).checked()?;
        let mut host = Proc::start(HOST_TEST, &temp.0, "p", None)?;
        assert_eq!(host.status()?.get("profile"), Some(&json!("none")));
        assert!(!marker.exists());
        assert_eq!(fs::read(&bad).checked()?, bytes);
        let output = host.events.lock().checked()?;
        assert!(output.iter().any(|event| {
            event.get("method").and_then(Value::as_str) == Some("host.creation_recovery")
                && event.pointer("/params/result").and_then(Value::as_str) == Some("quarantined")
        }));
        drop(output);
        let _ = host.end()?;
        fs::remove_file(&bad).checked()?;
        for path in [&old_wallet, &old_guard, &nearby] {
            assert_eq!(fs::read(path.join("saved")).checked()?, b"pre-existing");
        }
    }
    Ok(())
}

#[test]
fn a_kill_while_a_copy_is_restored_leaves_no_profile_and_the_restore_can_be_repeated() -> TestResult {
    const FILE_PASSWORD: &str = "synthetic-transfer-password";
    let source = Temp::new("transfer-source")?;
    let file = source.0.join("move.gst");
    let mut host = Proc::start(HOST_TEST, &source.0, "p", None)?;
    let phrase = create(&mut host, PROFILE_PASSWORD, &[])?;
    host.ok("host.unlock", json!({"password": PROFILE_PASSWORD}))?;
    host.ok("paycore.identity.create", json!({}))?;
    host.ok("paycore.contacts.set", json!({
        "key": "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798", "name": "Bob"
    }))?;
    host.ok("host.profile.export_transfer", json!({
        "password": PROFILE_PASSWORD, "new_password": FILE_PASSWORD, "repeat_password": FILE_PASSWORD, "path": file
    }))?;
    let _ = host.end()?;
    let request = json!({
        "password": PROFILE_PASSWORD, "network": "automated", "mnemonic": phrase,
        "transfer_password": FILE_PASSWORD, "transfer_path": file
    });

    let temp = Temp::new("transfer-target")?;
    let mut stopped = request.clone();
    stopped.as_object_mut().checked()?.insert("test".into(), json!({"creation_stop": "after_transfer"}));
    let child = start_stopped(&temp, "after_transfer", "host.profile.restore_transfer", stopped)?;
    drop(child);

    let profile_dir = temp.0.join("p");
    let mut reopened = Proc::start(HOST_TEST, &temp.0, "p", None)?;
    assert_eq!(reopened.status()?.get("profile"), Some(&json!("none")));
    assert_eq!(marker_count(&profile_dir)?, 0);
    let left = fs::read_dir(&profile_dir).checked()?.filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).count();
    assert_eq!(left, 0);
    let taken = reopened.ok("host.profile.restore_transfer", request)?;
    assert_eq!(taken.get("contacts"), Some(&json!(1)));
    reopened.ok("host.unlock", json!({"password": PROFILE_PASSWORD}))?;
    let _ = reopened.end()?;
    Ok(())
}
