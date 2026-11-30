//! Crash recovery of the real executable between two index advances.
//! The peer gates the next headers, keeping this boundary repeatable on fast
//! or slow machines. The test never writes or shortens the child's files.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

mod kit;

use fly_chain_headers::{chain::HeaderChain, checkpoint, hash_bytes, Net};
use fly_chain_state::testkit::Source;
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level};
use kit::{apply, hex, wait_for, Node, Temp, FLY};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, RwLock};

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok() == Some(None) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn snapshot_count(path: &std::path::Path) -> Option<u64> {
    let raw = std::fs::read(path).ok()?;
    let bytes = raw.get(41..49)?;
    Some(u64::from_be_bytes(bytes.try_into().ok()?))
}

#[test]
fn killed_after_compact_commit_retries_export_without_redownloading_genesis() -> TestResult {
    let source = Arc::new(RwLock::new(Source::thin(40)));
    let peer = Node::with_state(&source)?;
    let data = Temp::new("kill-pending-transfer")?;
    fly_paycore_chain_port::bootstrap::schedule(&data.0, Net::Automated.tag()).checked()?;
    // Hold the same generation mutex as a concurrent transfer decision.
    // The real worker waits here; the chain can still install and run.
    let gate = std::fs::File::create(data.0.join("genesis-transfer.lock")).checked()?;
    gate.lock().checked()?;
    let mut child = Running(Command::new(FLY).args(["blocks", "--network", "automated", "--data"])
        .arg(&data.0).arg("--peer").arg(peer.addr.to_string()).args(["--seconds", "90"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().checked()?);
    wait_for("committed point before export", || Ok(data.0.join("autonomous-compact-required-v1").is_file()))?;
    child.0.kill().checked()?;
    assert!(!child.0.wait().checked()?.success());
    drop(gate);
    let index = data.0.join("autonomous-prefix-v1/autonomous-index-v1.bin");
    assert!(index.is_file());
    assert!(!data.0.join("history-exports").exists());
    let point = std::fs::read(data.0.join("autonomous-compact-v1.bin")).checked()?;
    let tail = source.read().checked()?.headers().split_off(20);
    peer.set(&tail)?; // The retained prefix is no longer available from the network.
    let config = Config {
        network: Net::Automated.tag(),
        genesis: Net::Automated.genesis_hash(),
        data_dir: data.0.to_str().checked()?.to_owned(),
        peers: vec![peer.addr.to_string()],
        start_timeout_secs: 30,
        direct_post: false,
        tor_off: true,
        tor_bridges: String::new(), own_point_digest: None,
    };
    let mut recovered = PipeChain::spawn(std::path::Path::new(FLY), &config, std::time::Duration::from_secs(10)).checked()?;
    wait_for("restored compact point reaching the tip", || Ok(recovered.status().is_some_and(|status|
        status.level == Level::AtTip && status.tip.is_some_and(|tip| tip.height == 40))))?;
    assert_eq!(point, std::fs::read(data.0.join("autonomous-compact-v1.bin")).checked()?);
    assert!(!data.0.join("autonomous-headers-v1.bin").exists());
    wait_for("report that sampled headers are unavailable", || {
        let status = fly_chain::genesis_transfer_status(Net::Automated, &data.0).checked()?;
        Ok(status.get("reason").and_then(serde_json::Value::as_str) == Some("no_historical_headers"))
    })?;
    assert!(index.is_file(), "retry needs the published verified index");
    peer.set(&source.read().checked()?.headers())?;
    let retry = recovered.checkpoint_control(r#"{"action":"retry_genesis_transfer"}"#).checked()?;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&retry).checked()?, serde_json::json!({"scheduled":true}));
    wait_for("transfer published after retry", || {
        let status = fly_chain::genesis_transfer_status(Net::Automated, &data.0).checked()?;
        Ok(status.get("state").and_then(serde_json::Value::as_str) == Some("ready") && !index.exists())
    })?;
    let dest = Temp::new("kill-republished")?;
    let out = dest.0.join("recovered.gshp");
    assert_eq!(fly_chain::pack_profile_checkpoint(Net::Automated, &data.0, &out).checked()?.checked()?.height, 17);
    assert_eq!(fly_chain::check_exported_pair(Net::Automated, &out).checked()?.height, 17);
    Ok(())
}

#[test]
fn forced_process_exit_during_bootstrap_resumes_to_the_nodes_pmmr_root() -> TestResult {
    let source = Arc::new(RwLock::new(Source::thin(40)));
    let headers = source.read().checked()?.headers();
    let peer = Node::with_state(&source)?;
    peer.set(headers.get(..=4).checked()?)?;
    let data = Temp::new("genesis-process-kill")?;
    fly_paycore_chain_port::bootstrap::schedule(&data.0, Net::Automated.tag()).checked()?;
    let snapshot = data.0.join("autonomous-prefix-v1/autonomous-verifier-v1.bin");
    let mut child = Running(
        Command::new(FLY)
            .args(["blocks", "--network", "automated", "--data"])
            .arg(&data.0)
            .arg("--peer")
            .arg(peer.addr.to_string())
            .args(["--seconds", "120"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .checked()?,
    );
    wait_for("first acknowledged header prefix", || Ok({
        snapshot_count(&snapshot) == Some(5)
    }))?;
    peer.set(headers.get(..=6).checked()?)?;
    wait_for(
        "index advancement before the first usable checkpoint",
        || Ok(snapshot_count(&snapshot) == Some(7)),
    )?;
    assert!(child.0.try_wait().checked()?.is_none());
    child.0.kill().checked()?; // TerminateProcess on Windows; no graceful shutdown.
    assert!(!child.0.wait().checked()?.success());
    assert_eq!(snapshot_count(&snapshot), Some(7));
    drop(child);

    peer.set(&headers)?;
    let reopened = apply(&data, &[peer.addr], 90)?;
    assert_eq!(reopened.code, 0, "{}", reopened.out);
    assert_eq!(reopened.field("applied:", "height")?, "40");
    assert_eq!(
        reopened.field("applied:", "hash")?,
        hex(&hash_bytes(headers.get(40).checked()?))
    );
    assert!(!data.0.join("autonomous-headers-v1.bin").exists());

    // Open the new process's persisted chain again and compare its PMMR after
    // height 40 with Grin's actual prev_root when the independent node mines 41.
    let archive = source.read().checked()?.archive().height;
    let manifest = std::fs::read(data.0.join("autonomous-compact-v1.bin")).checked()?;
    let anchor = manifest.get(82..manifest.len()-32).checked()?;
    assert_eq!(checkpoint::check(anchor, Net::Automated).checked()?.height(),
        archive.saturating_sub(grin_core::global::coinbase_maturity()));
    let (persisted, _) =
        HeaderChain::open(&data.0.join("autonomous-live"), Net::Automated, anchor).checked()?;
    assert_eq!(persisted.tip().hash, hash_bytes(headers.get(40).checked()?));
    let tip = checkpoint::check(
        &persisted.record_at(40, 0).checked()?.checked()?,
        Net::Automated,
    )
    .checked()?;
    source.write().checked()?.grow(1);
    assert_eq!(
        tip.peaks.root(),
        (*source.read().checked()?.headers().get(41).checked()?).prev_root
    );
    Ok(())
}
