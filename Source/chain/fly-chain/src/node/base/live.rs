//! A real synchronization with public Mainnet nodes, in an empty directory of
//! its own. No wallet and no keys. The point is the one without a proof
//! ([`Boundary::unproved`]): this shows that a wallet finds the block of a
//! point on a chain it has checked, and then brings the coins of today in
//! balance with it. It does not show that an honest receipt is taken.
use crate::feed::Feed;
use fly_chain_headers::Net;
use serde_json::Value;
use std::{
    path::Path,
    sync::{atomic::{AtomicBool, Ordering}, Arc},
    time::{Duration, Instant},
};

/// Read by `Point::open` of a test build only.
pub(super) const SWITCH: &str = "GRINSIGHT_UNPROVED_POINT";

fn until_ready(root: &Path, limit: Duration) -> Result<(Value, Duration, bool), String> {
    use fly_paycore_chain_port::ChainFeed;
    let stop = Arc::new(AtomicBool::new(false));
    let sending = crate::Sending { tor_off: true, ..Default::default() };
    let (view, events, thread) = crate::start(
        Net::Main, Net::Main.genesis_hash(), root.to_owned(), Vec::new(), sending, stop.clone())?;
    let mut feed = Feed::new(view.clone(), events);
    let (began, mut told, mut waited) = (Instant::now(), Instant::now(), false);
    let outcome = loop {
        std::thread::sleep(Duration::from_secs(2));
        let now = view.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(why) = now.failed {
            break Err(why);
        }
        let status: Value = feed.checkpoint_control(r#"{"action":"status"}"#).ok()
            .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let point = &status["gpu_point"];
        let in_force = point["state"] == "current";
        waited |= point["state"] == "catching_up";
        if !in_force && feed.status().is_some_and(|status| status.selected.is_some()) {
            break Err("a tip was given to the wallet without a point in force".into());
        }
        if told.elapsed() > Duration::from_secs(20) {
            told = Instant::now();
            println!("{:>5} s headers={} peers={} point={} kernels={}/{} sum={} archive={} problem={}",
                began.elapsed().as_secs(), now.height, now.peers, point["state"], point["m5"]["phase"],
                point["m5"]["reason"], point["m5"]["sum_status"], point["m5"]["archive_height"],
                now.problem.as_deref().unwrap_or("-"));
        }
        if in_force && point["m5"]["sum_status"] == "verified" && !now.gpu_basis_pending {
            break Ok((status, began.elapsed(), waited));
        }
        if began.elapsed() > limit {
            break Err(format!("not ready in {limit:?}: {point}"));
        }
    };
    stop.store(true, Ordering::Relaxed);
    drop(feed);
    thread.join().map_err(|_| "the node panicked")?;
    outcome
}

#[test]
#[ignore = "talks to public Mainnet nodes and downloads the state of the chain"]
fn an_empty_wallet_finds_the_point_on_its_own_chain_and_balances_with_it() -> Result<(), String> {
    std::env::set_var(SWITCH, "1");
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let minutes = |n: u64| Duration::from_secs(n * 60);
    let (first, took, waited) = until_ready(dir.path(), minutes(35))?;
    let point = &first["gpu_point"];
    println!("ready in {took:?}: {point}");
    assert!(waited, "the point had to wait for the headers");
    assert_eq!(point["proof_height"], base_point::testkit::CUT_HEIGHT);
    assert!(point["selected_start_height"].as_u64() < point["proof_height"].as_u64());
    assert!(point["m5"]["sum_height"].as_u64() > point["proof_height"].as_u64());
    assert_eq!(point["m5"]["sum_hash"], point["m5"]["selected_hash"]);

    let (again, took, _) = until_ready(dir.path(), minutes(15))?;
    println!("ready after a restart in {took:?}");
    assert!(again["gpu_point"]["m5"]["sum_height"].as_u64() >= point["m5"]["sum_height"].as_u64());
    Ok(())
}
