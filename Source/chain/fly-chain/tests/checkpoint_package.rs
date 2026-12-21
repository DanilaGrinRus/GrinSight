//! Boundaries and backwards compatibility of the portable checkpoint format.
#![cfg(feature = "history-proof")]
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, CheckedError, TestResult};

use fly_chain::{apply_checkpoint, check_exported_pair, pack_checkpoint, pack_profile_checkpoint, preview_checkpoint};
use fly_chain_headers::{checkpoint::MAX_RECORD_LEN, proof, Net};
use std::fs;
use std::io::Write;
use tempfile::tempdir;

#[test]
fn checkpoint_keeps_coinbase_maturity_context_for_current_archive() {
    Net::Main.enter();
    let tip = 4_130_000;
    let archive = fly_chain::node::archive_height(tip);
    let point = fly_chain::node::checkpoint_height(tip);
    assert_eq!(archive.checked_sub(point), Some(grin_core::global::coinbase_maturity()));
    assert_eq!(fly_chain::node::checkpoint_height(0), 0);
}

#[test]
fn single_file_replaces_renaming_and_preserves_the_original_payloads() -> TestResult {
    let files = tempdir().checked()?;
    let target = tempdir().checked()?;
    let point = files.path().join("checkpoint.json");
    let history = files.path().join("history.proof");
    let bundle = files.path().join("Mainnet export.gshp");
    fs::write(&point, fly_chain_headers::baked_point(Net::Main).checked()?.record).checked()?;
    fs::write(&history, proof::baked_history(Net::Main).checked()?).checked()?;
    assert_eq!(pack_profile_checkpoint(Net::Main, target.path(), &bundle).checked()?, None);
    let verified = pack_checkpoint(Net::Main, &point, &history, &bundle).checked()?;
    assert_eq!(check_exported_pair(Net::Main, &bundle).checked()?, verified);
    assert_eq!(check_exported_pair(Net::Main, &point).checked()?, verified);
    assert!(check_exported_pair(Net::Test, &bundle).is_err());
    let original = fs::read(&bundle).checked()?;
    assert!(pack_checkpoint(Net::Main, &point, &history, &bundle).is_err());
    assert_eq!(fs::read(&bundle).checked()?, original);
    for (input, other) in [(point.as_path(), Some(history.as_path())), (bundle.as_path(), None)] {
        let preview = preview_checkpoint(Net::Main, target.path(), input, other).checked_error()?;
        assert_eq!(preview.to_string(), "a starting point from a file is not accepted");
        let apply = apply_checkpoint(Net::Main, target.path(), input, other, "sampled", &verified.identifier())
            .checked_error()?;
        assert_eq!(apply.to_string(), preview.to_string());
    }
    assert_eq!(fs::read_dir(target.path()).checked()?.count(), 0);
    fs::remove_file(&history).checked()?;
    assert!(check_exported_pair(Net::Main, &point).is_err());
    fs::remove_file(&point).checked()?;
    assert_eq!(check_exported_pair(Net::Main, &bundle).checked()?, verified);
    let second_copy = files.path().join("from-recipient.gshp");
    // A detached tool exports only a locally published genesis result.
    assert_eq!(pack_profile_checkpoint(Net::Main, target.path(), &second_copy).checked()?, None);
    assert!(!second_copy.exists());
    assert!(pack_profile_checkpoint(Net::Main, target.path(), &target.path().join("inside.gshp")).is_err());
    let damaged = files.path().join("damaged.gshp");
    let mut wrong = original;
    *wrong.last_mut().checked()? ^= 1;
    fs::write(&damaged, wrong).checked()?;
    assert!(check_exported_pair(Net::Main, &damaged).is_err());
    assert_eq!(check_exported_pair(Net::Main, &bundle).checked()?, verified);
    Ok(())
}

#[test]
fn malformed_packages_fail_independent_verification() -> TestResult {
    let files = tempdir().checked()?;
    let bad = files.path().join("bad.gshp");
    for (magic, point_len, proof_len, total_payload) in [
        (b"GSHPACK2", 1, 1, 2),
        (b"GSHPACK1", 0, 1, 1),
        (b"GSHPACK1", 1, 0, 1),
        (b"GSHPACK1", u32::MAX, u32::MAX, 0),
        (b"GSHPACK1", u32::try_from(MAX_RECORD_LEN).checked()?.checked_add(1).checked()?, 1, 0),
        (b"GSHPACK1", 1, u32::try_from(proof::MAX_PROOF).checked()?.checked_add(1).checked()?, 0),
        (b"GSHPACK1", 1, 1, 1),
        (b"GSHPACK1", 1, 1, 3),
    ] {
        let mut file = fs::File::create(&bad).checked()?;
        file.write_all(magic).checked()?;
        file.write_all(&point_len.to_be_bytes()).checked()?;
        file.write_all(&proof_len.to_be_bytes()).checked()?;
        file.write_all(&vec![0; total_payload]).checked()?;
        drop(file);
        assert!(check_exported_pair(Net::Main, &bad).is_err());
    }
    Ok(())
}

#[test]
fn legacy_cli_point_commands_refuse_before_reading_or_writing_files() -> TestResult {
    let recipient = tempdir().checked()?;
    let point = recipient.path().join("checkpoint.json");
    let proof = recipient.path().join("history.proof");
    fs::write(&point, b"existing point").checked()?;
    for (action, extra) in [("import-checkpoint", Some(proof.as_path())), ("import-checkpoint-file", None)] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_fly-chain"));
        command.args([action, "test"]).arg(recipient.path()).arg(&point);
        command.args(extra);
        let result = command.output().checked()?;
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("a starting point from a file is not accepted"));
    }
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_fly-chain"))
        .args(["point", "--network", "test", "--kind", "own", "--seconds", "1", "--peer", "127.0.0.1:1", "--data"])
        .arg(recipient.path())
        .arg("--out")
        .arg(recipient.path())
        .output()
        .checked()?;
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("--kind must be release"));
    assert_eq!(fs::read(&point).checked()?, b"existing point");
    assert_eq!(fs::read_dir(recipient.path()).checked()?.count(), 1);
    Ok(())
}

#[cfg(feature = "test-net")]
#[test]
fn cli_identifies_and_installs_a_waypoint_from_another_device() -> TestResult {
    use fly_chain_headers::{chain::HeaderChain, testkit::TestChain};
    use fly_chain_state::testkit::Source;
    use std::process::Command;
    let net = Net::Automated;
    let sender = tempdir().checked()?;
    let recipient = tempdir().checked()?;
    let all = TestChain::from_headers(Source::thin(50).headers());
    let start = all.record(20);
    let (mut chain, _) = HeaderChain::open(sender.path(), net, &start).checked()?;
    chain.offer(all.after(20), u64::MAX).checked()?;
    let raw =
        proof::build(&|h| all.headers.get(usize::try_from(h).ok()?).cloned(), 20, net, proof::POINTS).checked()?;
    let history = sender.path().join("history.proof");
    let point = sender.path().join("own.json");
    fs::write(&history, proof::write(&raw, net).checked()?).checked()?;
    fs::write(&point, chain.record_at(30, 1).checked()?.checked()?).checked()?;
    let bundle = sender.path().join("send-to-second-device.gshp");
    let expected = pack_checkpoint(net, &point, &history, &bundle).checked()?;
    let tool = env!("CARGO_BIN_EXE_fly-chain");
    let output = Command::new(tool).args(["verify-checkpoint", "automated"]).arg(&bundle).output().checked()?;
    assert!(output.status.success());
    let printed = String::from_utf8(output.stdout).checked()?;
    assert!(printed.contains("height=30") && printed.contains("kind=extended"), "{printed}");
    let start_path = recipient.path().join(fly_chain::TEST_START_FILE);
    fs::write(&start_path, &start).checked()?;
    let preview = || {
        Command::new(tool)
            .args(["preview-checkpoint-file", "automated"])
            .arg(recipient.path())
            .arg(&bundle)
            .output()
    };
    let receipt = preview().checked()?;
    assert!(receipt.status.success());
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&receipt.stdout).checked()?, expected.as_json());
    let apply = Command::new(tool)
        .args(["apply-checkpoint-file", "automated"])
        .arg(recipient.path())
        .args(["extended", &expected.identifier()])
        .arg(&bundle)
        .output()
        .checked()?;
    assert!(apply.status.success());
    assert_eq!(fs::read(&start_path).checked()?, start);
    assert_eq!(
        fs::read(recipient.path().join("waypoint-v1/checkpoint.json")).checked()?,
        fs::read(&point).checked()?
    );
    assert!(!recipient.path().join("imported-gshp1-v1").exists());
    let remove =
        Command::new(tool).args(["remove-waypoint", "automated"]).arg(recipient.path()).output().checked()?;
    assert!(remove.status.success());
    assert!(!recipient.path().join("waypoint-v1").exists());
    fs::write(start_path, all.record(18)).checked()?;
    assert_eq!(preview().checked()?.status.code(), Some(4));
    Ok(())
}
