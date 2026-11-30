//! A wallet IPC client connected to two loopback Grin peers. No checkpoint,
//! external API, proof provider, private wallet, or relay is configured.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, CheckedError, TestResult};

mod kit;

use fly_chain_headers::{checkpoint, genesis::GenesisVerifier, proof, Net};
use fly_chain_state::testkit::Source;
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level};
use kit::{wait_for, Node, Temp, FLY};
use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const TRANSFER_POLL: Duration = Duration::from_millis(20);

/// Watch both milestones independently of follow-up IPC calls and old output
/// recovery. The observed interval is quantized by the filesystem poll.
fn observe_transfer(root: &std::path::Path) -> TestResult<(Duration, serde_json::Value)> {
    let seal = root.join("autonomous-compact-required-v1");
    let started = Instant::now();
    let mut committed = None;
    Net::Automated.enter();
    while started.elapsed() < Duration::from_secs(40) {
        if seal.is_file() {
            let committed = *committed.get_or_insert_with(Instant::now);
            let receipt = fly_chain::genesis_transfer_status(Net::Automated, root).checked()?;
            if receipt.get("state").and_then(serde_json::Value::as_str) == Some("ready") {
                return Ok((committed.elapsed(), receipt));
            }
        }
        std::thread::sleep(TRANSFER_POLL);
    }
    Err("compact point and final transfer receipt did not arrive".into())
}

#[test]
fn genesis_to_restoration_inputs_keeps_tip_freshness_separate() -> TestResult {
    let source = Source::thin_with_old(40);
    source.compact();
    let old = source.unspent_at(20);
    let final_outputs = source.unspent_at(40);
    let expected: BTreeSet<_> = old.into_keys().filter(|c| final_outputs.contains_key(c)).collect();
    assert_eq!(expected.len(), 5);
    let source = Arc::new(RwLock::new(source));
    let first = Node::with_state(&source)?;
    let second = Node::with_state(&source)?;
    let data = Temp::new("autonomous-restore")?;
    fly_paycore_chain_port::bootstrap::schedule(&data.0, Net::Automated.tag()).checked()?;
    let config = Config {
        network: Net::Automated.tag(),
        genesis: Net::Automated.genesis_hash(),
        data_dir: data.0.to_str().checked()?.to_owned(),
        peers: vec![first.addr.to_string(), second.addr.to_string()],
        start_timeout_secs: 30, direct_post: false, tor_off: true, tor_bridges: String::new(), own_point_digest: None,
    };
    // A migrated user's legacy checkpoint is untrusted input; the new path
    // must neither depend on its format nor modify the legacy file.
    let legacy = data.0.join(fly_chain::OWN_POINT_FILE);
    std::fs::write(&legacy, b"legacy point discarded by autonomous selection").checked()?;
    let watched = data.0.clone();
    let transfer_observer = std::thread::spawn(move || observe_transfer(&watched));
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("headers and blocks at the tip", || Ok({
        chain.status().is_some_and(|s| s.level == Level::AtTip)
    }))?;
    let status = chain.status().checked()?;
    let tip = status.tip.checked()?;
    assert_eq!(tip.height, 40);
    assert!(status.selected.is_none(), "two peers on loopback do not establish tip freshness");
    let mut found = BTreeSet::new();
    let mut piece = Some(0);
    while let Some(index) = piece {
        let mut answer = None;
        wait_for("verified rangeproof segment", || Ok({
            answer = chain.old_outputs(index).ok();
            answer.is_some()
        }))?;
        let answer = answer.checked()?;
        assert_eq!((answer.at, answer.before), (tip, 20));
        assert!(!answer.bare);
        for output in answer.outputs {
            assert!(!output.proof.is_empty());
            assert!(found.insert(output.commit.to_vec()));
        }
        piece = answer.next;
    }
    assert_eq!(found, expected);
    assert!(!legacy.exists());
    let slot = std::fs::read_dir(data.0.join("retired-points-v1")).checked()?.next().checked()?.checked()?;
    assert_eq!(
        std::fs::read(slot.path().join(fly_chain::OWN_POINT_FILE)).checked()?,
        b"legacy point discarded by autonomous selection",
    );
    wait_for("published transfer and retired index", || {
        let transfer = fly_chain::genesis_transfer_status(Net::Automated, &data.0).checked()?;
        Ok(transfer.get("state").and_then(serde_json::Value::as_str) == Some("ready")
            && !data.0.join("autonomous-prefix-v1/autonomous-index-v1.bin").exists())
    })?;
    let (transfer_elapsed, transfer) = transfer_observer.join().checked()??;
    let sample_rows = transfer.get("sample_rows").and_then(serde_json::Value::as_u64).checked()?;
    let sample_bytes = transfer.get("sample_bytes").and_then(serde_json::Value::as_u64).checked()?;
    assert!(sample_rows > 0 && sample_bytes > 0);
    let exports = data.0.join("history-exports");
    let files: Vec<_> = std::fs::read_dir(&exports).checked()?.map(|entry| entry.map(|entry| entry.path()).checked()).collect::<TestResult<Vec<_>>>()?;
    assert_eq!(files.len(), 1);
    let recipient = Temp::new("gs-proof-recipient")?;
    for name in ["checkpoint.json", "history.proof"] {
        std::fs::copy((*files.get(0).checked()?).join(name), recipient.0.join(name)).checked()?;
    }
    let checked = fly_chain::check_exported_pair(Net::Automated, &recipient.0).checked()?;
    assert_eq!((checked.height, checked.points), (17, proof::POINTS));
    let headers = source.read().checked()?.headers();
    assert_eq!(checked.hash, fly_chain_headers::hash_bytes(headers.get(17).checked()?));
    // Rebuild the same two files through the earlier complete-history path.
    let point = std::fs::read(recipient.0.join("checkpoint.json")).checked()?;
    let history = std::fs::read(recipient.0.join("history.proof")).checked()?;
    let record = checkpoint::check(&point, Net::Automated).checked()?;
    let mut original = GenesisVerifier::new(Net::Automated).checked()?;
    for header in headers.iter().skip(1).take_while(|header| header.height <= checked.height) {
        original.push(header, 2_000_000_000).checked()?;
    }
    assert_eq!(point, original.record(record.release_time).checked()?);
    let header_at = |height| headers.get(usize::try_from(height).ok()?).cloned();
    let old_proof = proof::build(&header_at, checked.height, Net::Automated, proof::POINTS).checked()?;
    assert_eq!(history, proof::write(&old_proof, Net::Automated).checked()?);
    println!("TRANSFER {}", serde_json::json!({
        "compact_to_ready_ms":transfer_elapsed.as_millis(), "poll_ms":TRANSFER_POLL.as_millis(),
        "sample_rows":sample_rows, "sample_bytes":sample_bytes, "point_bytes":point.len(),
        "proof_bytes":history.len(), "height":checked.height, "samples":checked.points,
        "pair_id":checked.identifier(), "identical_to_previous_builder":true
    }));
    assert!(first.served.requests.load(std::sync::atomic::Ordering::Relaxed)
        .saturating_add(second.served.requests.load(std::sync::atomic::Ordering::Relaxed)) >= 2,
        "genesis bootstrap and transfer must both use GetHeaders");
    for peer in [&first, &second] {
        let requests = peer.served.bulk_reads.lock().checked()?;
        // At most one direct genesis request is enough on this fixture.
        // The transfer and normal sync share the scheduler after handoff.
        let ordinary = requests.get(1..).unwrap_or_default();
        for window in ordinary.windows(5) {
            let start = window.first().checked()?;
            let end = window.last().checked()?;
            assert!(end.saturating_duration_since(*start) >= Duration::from_secs(1), "{window:?}");
        }
    }
    assert!(!data.0.join("autonomous-headers-v1.bin").exists(), "published export retained full replay");
    drop(chain);
    let fresh = Temp::new("gs-unmodified-recipient")?;
    let portable_file = recipient.0.join("from-first-wallet.gshp");
    assert_eq!(fly_chain::pack_profile_checkpoint(Net::Automated, &data.0, &portable_file).checked()?, Some(checked));
    assert_eq!(fly_chain::check_exported_pair(Net::Automated, &portable_file).checked()?, checked);
    let refused = fly_chain::apply_checkpoint(Net::Automated, &fresh.0, &portable_file, None,
        "sampled", &checked.identifier()).checked_error()?;
    assert_eq!(refused.to_string(), "a starting point from a file is not accepted");
    assert_eq!(std::fs::read_dir(&fresh.0).checked()?.count(), 0);
    std::fs::OpenOptions::new().write(true).open(recipient.0.join("history.proof")).checked()?.set_len(40).checked()?;
    assert!(fly_chain::check_exported_pair(Net::Automated, &recipient.0).is_err());
    Ok(())
}
