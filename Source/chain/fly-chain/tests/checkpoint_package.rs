//! Boundaries and backwards compatibility of the portable checkpoint format.
#![cfg(feature = "history-proof")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

use fly_chain::{check_exported_pair, pack_checkpoint, pack_profile_checkpoint};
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
    fs::write(&point, b"existing point").checked()?;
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
fn cli_verifies_a_later_point_with_the_proof_of_an_earlier_one() -> TestResult {
    use fly_chain_headers::{chain::HeaderChain, testkit::TestChain};
    use fly_chain_state::testkit::Source;
    use std::process::Command;
    let net = Net::Automated;
    let sender = tempdir().checked()?;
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
    pack_checkpoint(net, &point, &history, &bundle).checked()?;
    let tool = env!("CARGO_BIN_EXE_fly-chain");
    let output = Command::new(tool).args(["verify-checkpoint", "automated"]).arg(&bundle).output().checked()?;
    assert!(output.status.success());
    let printed = String::from_utf8(output.stdout).checked()?;
    assert!(printed.contains("height=30") && printed.contains("kind=extended"), "{printed}");
    Ok(())
}
