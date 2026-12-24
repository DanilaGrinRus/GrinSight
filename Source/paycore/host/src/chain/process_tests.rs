//! Offline tests of the host's real pipe. Set FLY_TEST_CHAIN_EXEC to the
//! absolute path of fly-chain built with --features test-net.
use super::*;
use crate::checked::{Checked, TestResult};
use fly_chain_headers::origin::{Confirmed, Kind, Origin};
use fly_chain_headers::{checkpoint, testkit::TestChain, Net};
use serde_json::{json, Value};

fn start(folder: &Path, route: &TorSwitch) -> TestResult<Link> {
    let program = PathBuf::from(std::env::var_os("FLY_TEST_CHAIN_EXEC").checked()?);
    assert!(program.is_absolute() && program.is_file(), "{program:?}");
    // Automated has no seed nodes, clock services or built-in API sources.
    // The synthetic origin makes the unattended-receive check sensitive to
    // the route. Its names are metadata only, never configured as peers.
    let net = Net::Automated;
    let record = TestChain::new().mine(5, 60).record(14);
    let point = checkpoint::check(&record, net).checked()?;
    let origin = Origin::of(Kind::Release, &point, 1, "offline host test", vec![
        Confirmed { group: "first".into(), host: "a.invalid".into(), asn: 64512 },
        Confirmed { group: "second".into(), host: "b.invalid".into(), asn: 64513 },
    ]);
    std::fs::write(folder.join("start.json"), record).checked()?;
    std::fs::write(folder.join("start.origin"), origin.write().checked()?).checked()?;
    let launcher = ChainLauncher {
        program,
        peers: Vec::new(),
        data_dir: folder.to_str().checked()?.into(),
        own_point: None,
        network: net.tag(),
        genesis: net.genesis_hash(),
        retry: Duration::ZERO,
        direct_post: false,
        tor_off: route.clone(),
    };
    Ok(Link::start(launcher, SharedChainReport::default()))
}

fn report(link: &Link) -> TestResult<ChainReport> {
    Ok(link.0.borrow().report.lock().checked()?.clone())
}

fn ready(link: &mut Link) -> TestResult {
    let began = Instant::now();
    while link.status().is_none_or(|status| status.provisional) {
        let state = report(link)?;
        assert_ne!(state.phase, Phase::Down, "{state:?}");
        assert!(began.elapsed() < Duration::from_secs(20), "{state:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(&link.0.borrow().stage, Stage::Ready(pipe, _) if pipe.process_id().is_some()));
    Ok(())
}

fn answer(link: &mut Link, request: &str) -> TestResult<Value> {
    serde_json::from_str(&link.checkpoint_control(request).checked()?).checked()
}

fn refused(link: &mut Link, request: &str) {
    assert_eq!(link.checkpoint_control(request), Err(NO_CHAIN_NOW.into()), "{request}");
}

#[test]
#[ignore = "requires FLY_TEST_CHAIN_EXEC built with test-net"]
fn tx_observation_only_queries_the_current_ready_process() -> TestResult {
    let root = tempfile::tempdir().checked()?;
    let switch = tor_switch(false);
    let mut link = start(root.path(), &switch)?;
    let request = json!({"action":"tx_observation","kernel":"09".repeat(33)}).to_string();
    refused(&mut link, &request);
    assert_eq!(report(&link)?.phase, Phase::Starting);
    ready(&mut link)?;
    let observation = answer(&mut link, &request)?;
    assert_eq!(observation.get("phase"), Some(&json!("unavailable")));
    assert_eq!(observation.get("count"), Some(&json!(0)));

    // The optional read must leave a pending switch for normal polling.
    switch.store(true, std::sync::atomic::Ordering::SeqCst);
    refused(&mut link, &request);
    assert!(!link.0.borrow().told_off);
    assert!(link.status().is_some());
    assert!(link.0.borrow().told_off);
    assert_eq!(answer(&mut link, &request)?, observation);

    // Suspension permits immediate retry. Only a normal poll may do so.
    link.suspend_network();
    refused(&mut link, &request);
    assert_eq!((report(&link)?.phase, report(&link)?.starts), (Phase::Down, 1));
    ready(&mut link)?;
    assert_eq!(report(&link)?.starts, 2);
    bridges_changed(&switch);
    refused(&mut link, &request);
    assert_eq!((report(&link)?.phase, report(&link)?.starts), (Phase::Ready, 2));
    Ok(())
}

#[test]
#[ignore = "requires FLY_TEST_CHAIN_EXEC built with test-net"]
fn temporary_sync_filters_reports_without_extending_the_lease() -> TestResult {
    let root = tempfile::tempdir().checked()?;
    let route = TorSet::managed(Route::pending_answered(0));
    let mut link = start(root.path(), &route)?;
    let reports = [
        r#"{"action":"status","wallet_ready_at":null}"#,
        r#"{"action":"status","wallet_ready_at":[3,[]],"peer_addresses":true}"#,
        r#"{"action":"peers","replace":false,"reveal":true,"min_kib":32,"max_ms":350}"#,
    ];
    for request in reports {
        refused(&mut link, request);
    }
    assert_eq!(report(&link)?.starts, 0);
    assert!(route.set_temporary_sync(true));
    ready(&mut link)?;
    let deadline = *route.temporary_sync.lock().checked()?;
    let [status, addresses, peers] = reports;
    let summary = answer(&mut link, status)?;
    assert_eq!(summary.pointer("/peer_discovery/known"), Some(&json!(0)));
    assert_eq!(summary.pointer("/peer_discovery/resolving"), Some(&json!(0)));
    assert!(summary.pointer("/peer_discovery/addresses").is_none());
    assert_eq!(answer(&mut link, addresses)?.pointer("/peer_discovery/addresses"), Some(&json!([])));
    assert_eq!(answer(&mut link, peers)?.get("rows"), Some(&json!([])));
    for request in [
        r#"{"action":"tx_observation","kernel":"09"}"#,
        r#"{"action":"peers","replace":true,"min_kib":32,"max_ms":350}"#,
        r#"{"action":"peers","replace":false,"apply_limits":true,"min_kib":32,"max_ms":350}"#,
        r#"{"action":"peers","replace":false,"onions":""}"#,
        r#"{"action":"peers","replace":false,"onions":null}"#,
        r#"{"action":"peers","replace":"false"}"#,
        r#"{"action":"peers"}"#,
        r#"{"action":"status","replace":true}"#,
        r#"{"action":"export"}"#,
        r#"{"action":"retry_genesis_transfer"}"#,
        r#"{"action":"apply"}"#,
        r#"{"action":"old_search_committed","extra":true}"#,
        "invalid",
    ] {
        refused(&mut link, request);
    }
    assert_eq!(*route.temporary_sync.lock().checked()?, deadline);
    *route.temporary_sync.lock().checked()? = Some(Instant::now());
    for request in reports {
        refused(&mut link, request);
    }
    assert!(link.status().is_none());
    assert_eq!((report(&link)?.phase, report(&link)?.starts), (Phase::Down, 1));
    Ok(())
}

#[test]
#[ignore = "requires FLY_TEST_CHAIN_EXEC built with test-net"]
fn temporary_sync_blocks_both_posts_until_the_route_is_saved() -> TestResult {
    let root = tempfile::tempdir().checked()?;
    let route = TorSet::managed(Route::pending(0));
    let mut link = start(root.path(), &route)?;
    assert!(link.status().is_none());
    assert!(route.set_temporary_sync(true));
    ready(&mut link)?;
    // An invalid transaction is rejected locally by fly-chain. Unknown is
    // the host's answer when even handing those bytes to the pipe is barred.
    let tx = b"invalid tx";
    assert_eq!(link.post(tx), Posted::Unknown);
    assert_eq!(link.post_direct(tx), Posted::Unknown);
    assert!(!link.unattended_receive_allowed());
    assert!(!link.payout_receive_allowed());
    assert!(matches!(link.payment_basis().signing_block, Some(SigningWait::Connection)));

    let saved = Route::tor(Way::Tor, String::new(), 1, None).checked()?;
    assert!(route.keeps_chain(&saved));
    route.install_route(saved, Kept { chain: true, ..Kept::default() });
    assert!(!route.temporary_sync());
    assert_eq!(link.post(tx), Posted::Rejected);
    assert_eq!(link.post_direct(tx), Posted::Rejected);
    assert!(link.unattended_receive_allowed());
    // a stranger's payment asks for a chain that is known, not only for a route
    assert_eq!(link.payout_receive_allowed(), link.status().is_some_and(|s|
        !s.provisional && matches!(s.level, Level::AtTip | Level::Behind)));
    assert_eq!(report(&link)?.starts, 1);
    Ok(())
}
