//! The program against nodes: on the other end of each connection is the
//! Grin node's own network code, with a chain mined in the test behind it.
//! Run with `cargo test --features test-net`.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

mod kit;

use fly_chain::TEST_START_FILE;
use fly_chain_headers::testkit::TestChain;
use fly_chain_headers::{hash_bytes, Net};
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level, Posted, Tip, Unknown};
use grin_core::pow::Difficulty;
use kit::{follow, hex, wait_for, Node, Temp, FLY};
use std::net::{SocketAddr, TcpListener};
use std::process::Command;
use std::time::Duration;

/// From the starting point to the node's tip, in as many answers as it
/// takes; again after a restart without asking for what is stored; on to
/// new headers; over to a heavier branch.
#[test]
fn the_headers_of_a_node_are_followed() -> TestResult {
    let mut main = TestChain::new();
    main.mine(700, 60);
    let node = Node::start(&main.headers)?;
    let t = Temp::new("follow")?;
    std::fs::write(t.0.join(TEST_START_FILE), main.record(20)).checked()?;

    let run = follow(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("start: height=20 (development starting point: nobody vouches for it)"), "{}", run.out);
    assert_eq!(run.field("opened:", "kept")?, "0");
    assert_eq!(run.field("synced:", "height")?, main.tip().height.to_string());
    assert_eq!(run.field("synced:", "hash")?, hex(&hash_bytes(main.tip())));
    assert_eq!(run.field("synced:", "work")?, main.tip().total_difficulty().to_num().to_string());
    assert_eq!(node.requests(), 2, "689 headers: one full answer and the rest");

    // A complete duplicate record is rejected by the height rule on reopening.
    use std::io::Write;
    let duplicate = fly_chain_headers::write_header(main.tip()).checked()?;
    let mut file = std::fs::OpenOptions::new().append(true)
        .open(t.0.join(fly_chain_headers::chain::FILE_NAME)).checked()?;
    file.write_all(&u16::try_from(duplicate.len()).checked()?.to_le_bytes()).checked()?;
    file.write_all(&duplicate).checked()?;
    drop(file);

    // a restart verifies what is stored and asks for nothing it has
    let run = follow(&t, &[node.addr], 60)?;
    assert_eq!((run.code, run.field("opened:", "kept")?), (0, "689".to_string()), "{}", run.out);
    assert_eq!(run.field("synced:", "hash")?, hex(&hash_bytes(main.tip())));
    assert_eq!(node.requests(), 2, "nothing was asked: the node claims no more work than is verified");
    assert_eq!(run.field("header_recovery:", "last_accepted_height")?, main.tip().height.to_string());
    assert_eq!(run.field("header_recovery:", "expected_height")?, (main.tip().height + 1).to_string());
    assert_eq!(run.field("header_recovery:", "header_height")?, main.tip().height.to_string());
    assert_eq!(run.field("header_recovery:", "reason")?, "Rule(Height)");
    assert_eq!(run.field("header_recovery:", "cut_bytes")?, (2 + duplicate.len()).to_string());
    let report_path = t.0.join("last-header-recovery.json");
    let report_bytes = std::fs::read(&report_path).checked()?;
    let report: serde_json::Value = serde_json::from_slice(&report_bytes).checked()?;
    assert_eq!(report, serde_json::json!({
        "last_accepted_height": main.tip().height,
        "expected_height": main.tip().height + 1,
        "header_height": main.tip().height,
        "reason": "Rule(Height)",
        "cut_bytes": 2 + duplicate.len()
    }));

    // the chain grows
    main.mine(30, 60);
    node.set(&main.headers)?;
    let run = follow(&t, &[node.addr], 60)?;
    assert_eq!((run.code, run.field("opened:", "kept")?), (0, "689".to_string()), "{}", run.out);
    assert_eq!(run.field("synced:", "height")?, main.tip().height.to_string());
    assert_eq!(node.requests(), 3);
    assert!(!run.out.contains("header_recovery:"), "a repaired tail is not reported again");
    assert_eq!(std::fs::read(&report_path).checked()?, report_bytes);

    // the node moves to a heavier branch that leaves the old one 12 blocks back
    let mut branch = main.fork_at(main.tip().height - 12);
    branch.mine_salted(20, 60, 50);
    node.set(&branch.headers)?;
    let run = follow(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("synced:", "hash")?, hex(&hash_bytes(branch.tip())));
    let run = follow(&t, &[node.addr], 60)?;
    assert_eq!(run.field("opened:", "kept")?, (branch.tip().height - 20).to_string(), "the file holds the new branch");

    // Exercise the same startup through the wallet pipe, whose stderr is normally closed.
    let config = Config {
        network: 3, genesis: Net::Automated.genesis_hash(), data_dir: t.0.to_str().checked()?.into(),
        peers: vec![node.addr.to_string()], start_timeout_secs: 30, direct_post: false,
        tor_off: false, tor_bridges: String::new(), sync_over_tor: false, own_point_digest: None,
    };
    let status_after_reopen = || -> TestResult<serde_json::Value> {
        let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
        wait_for("stored headers to reopen", || Ok(chain.problem().checked()?.starts_with("headers verified")))?;
        let status = chain.checkpoint_control(r#"{"action":"status"}"#).checked()?;
        Ok(serde_json::from_str(&status).checked()?)
    };
    let headers = t.0.join(fly_chain_headers::chain::FILE_NAME);
    std::fs::OpenOptions::new().append(true).open(&headers).checked()?.write_all(&[1]).checked()?;
    let status = status_after_reopen()?;
    let latest = std::fs::read(&report_path).checked()?;
    let saved: serde_json::Value = serde_json::from_slice(&latest).checked()?;
    assert_eq!(saved["reason"], "Incomplete");
    assert_eq!(saved["cut_bytes"], 1);
    assert_eq!(status.get("header_recovery"), Some(&saved));
    assert!(status_after_reopen()?.get("header_recovery").is_none());
    assert_eq!(std::fs::read(&report_path).checked()?, latest);

    // If the diagnostic destination is unusable, the wallet still opens the repaired prefix.
    std::fs::remove_file(&report_path).checked()?;
    std::fs::create_dir(&report_path).checked()?;
    std::fs::OpenOptions::new().append(true).open(headers).checked()?.write_all(&[1]).checked()?;
    assert_eq!(status_after_reopen()?.get("header_recovery"), Some(&saved));

    // wrong starts: an explanation and nothing else
    for args in [&["headers"][..], &["headers", "--network", "moon", "--data", "x"], &["headers", "--network", "test"], &["serve"]] {
        let out = Command::new(FLY).args(args).output().checked()?;
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("fly-chain: "), "{args:?}");
        assert!(out.stdout.is_empty());
    }
    Ok(())
}

/// A node that sends a header no valid chain can contain is left, whatever
/// it claims; the headers before that one were valid and are kept; an
/// honest node beside it is followed to the end.
#[test]
fn a_node_that_lies_is_left() -> TestResult {
    let mut main = TestChain::new();
    main.mine(60, 60); // to height 69
    // the liar's chain: honest to 40, then a header that claims more work
    // than the rule gives it, then headers built on that one
    let mut lie = main.fork_at(40);
    let mut bad = lie.next_after(40, 60, 1);
    bad.pow.total_difficulty = bad.pow.total_difficulty + Difficulty::from_num(5);
    TestChain::remine(&mut bad, Difficulty::from_num(25));
    lie.headers.push(bad);
    lie.mine_salted(40, 60, 2);
    let liar = Node::start_as(&lie.headers, Net::Automated.genesis_hash(), Some(1_000_000_000))?;

    let t = Temp::new("liar")?;
    std::fs::write(t.0.join(TEST_START_FILE), main.record(20)).checked()?;
    let run = follow(&t, &[liar.addr], 8)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert_eq!(run.field("timeout:", "height")?, "40", "{}", run.out);
    assert!(run.out.contains("a node sent a header that claims work the rules do not give it; it was left"), "{}", run.out);
    assert_eq!(liar.requests(), 1, "it was not asked again in this run");

    let honest = Node::start(&main.headers)?;
    let run = follow(&t, &[liar.addr, honest.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("opened:", "kept")?, "20");
    assert_eq!(run.field("synced:", "hash")?, hex(&hash_bytes(main.tip())));

    // a node that only boasts, on a lighter branch: its headers are valid,
    // they wait, the chain stays, and the node is not asked without end
    let mut lighter = main.fork_at(60);
    lighter.mine_salted(5, 60, 77);
    let boaster = Node::start_as(&lighter.headers, Net::Automated.genesis_hash(), Some(1_000_000_000))?;
    let run = follow(&t, &[boaster.addr], 9)?;
    assert_eq!((run.code, run.field("timeout:", "height")?), (1, "69".to_string()), "claims are not headers: {}", run.out);
    assert_eq!(run.field("timeout:", "hash")?, hex(&hash_bytes(main.tip())));
    assert_eq!(boaster.requests(), 1, "a claim is no reason to ask without end");
    Ok(())
}

/// No node, a node of another chain, a starting point that is not one: said
/// in words, nothing is made up.
#[test]
fn without_a_usable_node_nothing_is_claimed() -> TestResult {
    let mut main = TestChain::new();
    main.mine(20, 60);
    let t = Temp::new("alone")?;
    // no starting point
    let run = follow(&t, &[], 3)?;
    assert_eq!(run.code, 2);
    assert!(run.out.contains("fly-chain: the test network needs a starting point in the data directory"), "{}", run.out);
    // a starting point that does not pass its check
    let mut record = main.record_value(20);
    let first_peak = record.get_mut("peaks").checked()?.get_mut(0).checked()?;
    let first_byte = first_peak.get_mut(0).checked()?;
    *first_byte = serde_json_number(first_byte)?;
    std::fs::write(t.0.join(TEST_START_FILE), record.to_string()).checked()?;
    let run = follow(&t, &[], 3)?;
    assert_eq!(run.code, 3, "{}", run.out);
    assert!(run.out.contains("failed: the starting point of this program does not pass its own check"), "{}", run.out);

    std::fs::write(t.0.join(TEST_START_FILE), main.record(20)).checked()?;
    // nobody listens there
    let dead: SocketAddr = "127.0.0.1:1".parse().checked()?;
    let run = follow(&t, &[dead], 7)?;
    assert_eq!((run.code, run.field("timeout:", "height")?), (1, "20".to_string()), "{}", run.out);
    assert!(run.out.contains("no node is connected (1 known; last attempt: connection refused)"), "{}", run.out);
    // a node of another chain: it sees the other genesis in the greeting
    // and hangs up, and that is all this side learns
    let stranger = Node::start_as(&main.headers, [9; 32], None)?;
    let run = follow(&t, &[stranger.addr], 4)?;
    assert_eq!((run.code, run.field("timeout:", "height")?), (1, "20".to_string()), "{}", run.out);
    assert!(run.out.contains("last attempt: the connection was closed"), "{}", run.out);
    assert_eq!(stranger.requests(), 0);
    // something that is no node at all
    let mute = TcpListener::bind("127.0.0.1:0").checked()?;
    let run = follow(&t, &[mute.local_addr().checked()?], 12)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("no node is connected"), "{}", run.out);
    // a name that does not resolve, and no name at all on this network
    let mut command = Command::new(FLY);
    command.args(["headers", "--network", "automated", "--seconds", "10", "--peer", "no-such-host.invalid:1", "--data"]).arg(&t.0);
    let out = String::from_utf8_lossy(&command.output().checked()?.stdout).into_owned();
    assert!(out.contains("no node address is known"), "{out}");
    Ok(())
}
fn serde_json_number(v: &serde_json::Value) -> TestResult<serde_json::Value> {
    Ok(serde_json::json!(v.as_u64().checked()?.checked_add(1).checked()?.rem_euclid(256)))
}

/// Started by the wallet's side of the pipe: the program follows the
/// headers and tells the wallet only what it knows about blocks - nothing.
#[test]
fn the_wallet_is_told_only_what_is_known() -> TestResult {
    let mut main = TestChain::new();
    main.mine(40, 60);
    let node = Node::start(&main.headers)?;
    let t = Temp::new("pipe")?;
    std::fs::write(t.0.join(TEST_START_FILE), main.record(20)).checked()?;
    let data_dir = t.0.to_str().checked()?.to_string();
    let config = |network: u8, genesis: [u8; 32]| Config {
        network,
        genesis,
        data_dir: data_dir.clone(),
        peers: vec![node.addr.to_string()],
        start_timeout_secs: 30,
        direct_post: false,
        tor_off: false,
        tor_bridges: String::new(), sync_over_tor: false, own_point_digest: None,
    };
    let wait = Duration::from_secs(10);
    let genesis = Net::Automated.genesis_hash();
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config(3, genesis), wait).checked()?;
    let status = chain.status().checked()?;
    assert_eq!((status.level, status.tip, status.selected, status.confirmed_time), (Level::Unknown, None, None, None));
    assert_eq!((status.k_conf, status.rangeproofs_authenticated), (10, false));
    let at = Tip { height: main.tip().height, hash: hash_bytes(main.tip()) };
    assert_eq!(chain.next(Some(at)), Err(Unknown), "not 'nothing new': the wallet is not at a verified tip");
    assert_eq!(chain.next(None), Err(Unknown));
    assert_eq!(chain.post(&[1, 2, 3]), Posted::Rejected, "three bytes are not a transaction: refused here, and nothing was sent anywhere");
    let reached = |chain: &mut PipeChain, height: u64| {
        let text = chain.problem().checked()?;
        assert!(text.contains("no block has been applied yet") && text.contains("nobody vouches for it") || text.contains("verifying"), "{text}");
        Ok(text.starts_with(&format!("headers verified to {height} ")))
    };
    wait_for("the headers", || reached(&mut chain, main.tip().height))?;
    // a new header is announced: followed without being restarted
    main.mine(3, 60);
    node.set(&main.headers)?;
    node.announce()?;
    wait_for("the announced header", || reached(&mut chain, main.tip().height))?;
    assert!(chain.alive());
    // the wallet's side goes away: so does the program, and the file is free
    drop(chain);
    wait_for("the header file to be free", || Ok({
        fly_chain_headers::chain::HeaderChain::open(&t.0, Net::Automated, &main.record(20)).is_ok()
    }))?;

    // another genesis than the program has for that network, an unknown
    // network, a real network asked for with the wrong genesis: no start
    for (network, hash, why) in [
        (3, [7; 32], "the chain process did not start: the wallet names another genesis than this program has for that network"),
        (9, genesis, "the chain process did not start: a network this program does not know"),
        (1, genesis, "the chain process did not start: the wallet names another genesis than this program has for that network"),
    ] {
        let failed = PipeChain::spawn(std::path::Path::new(FLY), &config(network, hash), wait).err();
        assert_eq!(failed.as_deref(), Some(why));
    }
    Ok(())
}


/// A bounded diagnostic run also ends while the genesis worker is awaiting
/// its first peer. Ordinary Automated fixtures without an explicit peer
/// or starting file keep their original immediate configuration error.
#[test]
fn the_diagnostic_deadline_includes_bootstrapping_from_genesis() -> TestResult {
    let t = Temp::new("genesis-deadline")?;
    fly_paycore_chain_port::bootstrap::schedule(&t.0, Net::Automated.tag()).checked()?;
    let unavailable = SocketAddr::from(([127, 0, 0, 1], 1));
    let run = follow(&t, &[unavailable], 2)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert_eq!(run.field("timeout:", "height")?, "0");
    assert!(run.out.contains("tip freshness unknown"), "{}", run.out);
    Ok(())
}

// The same local Grin fixture supplies a verified chain and a shorter, valid
// side branch. Never let the side branch replace, or outvote, the verified tip.
#[derive(Clone, Copy)]
enum ClaimScenario { Steady, Revised, Reconnected, EmptyTail, Announced }

fn unsupported_tip(scenario: ClaimScenario) -> TestResult {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::time::Instant;

    let mut main = TestChain::new();
    main.mine(60, 60);
    let local = Temp::new("claim")?;
    std::fs::write(local.0.join(TEST_START_FILE), main.record(20)).checked()?;
    let honest = Node::start(&main.headers)?;
    let prepared = follow(&local, &[honest.addr], 60)?;
    assert_eq!(prepared.code, 0, "{}", prepared.out);

    let mut side = main.fork_at(60);
    side.mine_salted(5, 60, 77);
    let advertised = Difficulty::from_num(1_000_000_000);
    let other = Node::start_as(&side.headers, Net::Automated.genesis_hash(), Some(advertised.to_num()))?;
    let front = other.in_front(Vec::new())?;
    let stop = Arc::new(AtomicBool::new(false));
    let (view, _events, worker) = fly_chain::start(
        Net::Automated, Net::Automated.genesis_hash(), local.0.clone(),
        vec![honest.addr.to_string(), front.addr.to_string()], Default::default(), stop.clone(),
    ).checked()?;
    let mut check = || -> TestResult {
        wait_for("first header request", || Ok(other.requests() > 0 && view.lock().checked()?.peers == 2))?;
        let started = Instant::now();
        if matches!(scenario, ClaimScenario::Revised) {
            let peers = other.peers.lock().checked()?;
            peers.last().checked()?.send_ping(main.tip().total_difficulty(), main.tip().height).checked()?;
        }
        // Let the first short answer close. Even a downward correction must
        // not make the wallet briefly ready while the higher tip is unresolved.
        while started.elapsed() < Duration::from_secs(3) {
            assert!(!view.lock().checked()?.caught_up);
            std::thread::sleep(Duration::from_millis(50));
        }
        if !matches!(scenario, ClaimScenario::EmptyTail) {
            // The next locator includes the side tip. Give the fixture one
            // more valid (but still lighter) header so it sends a real reply.
            side.mine_salted(1, 60, 77);
            other.set(&side.headers)?;
        }
        match scenario {
            ClaimScenario::Revised => {
                let peers = other.peers.lock().checked()?;
                peers.last().checked()?.send_ping(advertised, side.tip().height).checked()?;
            }
            ClaimScenario::Reconnected => {
                other.peers.lock().checked()?.last().checked()?.stop("fixture reconnect");
                wait_for("same address to reconnect", || Ok(other.peers.lock().checked()?.len() >= 2))?;
            }
            ClaimScenario::Announced => {
                main.mine(1, 60);
                other.peers.lock().checked()?.last().checked()?.send_header(main.tip()).checked()?;
                wait_for("a validated single announcement", || Ok(view.lock().checked()?.height == main.tip().height))?;
                assert!(!view.lock().checked()?.caught_up);
            }
            ClaimScenario::Steady | ClaimScenario::EmptyTail => {}
        }
        // A zero-length Grin reply can close the reader without delivering a
        // frame. The second request and detecting a lost socket have separate
        // deadlines; neither is allowed to trigger an endless fresh handshake.
        wait_for("second header request", || Ok(other.requests() >= 2))?;
        let connections = if matches!(scenario, ClaimScenario::Reconnected) { 2 } else { 1 };
        wait_for("unsupported source to yield to verified tip", || {
            assert!(!worker.is_finished(), "chain exited during test");
            let v = view.lock().checked()?;
            Ok(v.caught_up && v.peers == 1 && front.closed.load(Ordering::Relaxed) == connections)
        })?;
        assert_eq!(front.accepted.load(Ordering::Relaxed), connections);
        assert_eq!(other.requests(), 2);
        assert_eq!(view.lock().checked()?.hash, hash_bytes(main.tip()));
        assert!(honest.peers.lock().checked()?.iter().any(|peer| peer.is_connected()));
        Ok(())
    };
    let result = check();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    result
}

#[test]
fn unsupported_tip_is_retired_after_two_short_replies() -> TestResult {
    unsupported_tip(ClaimScenario::Steady)
}

#[test]
fn changing_the_reported_work_does_not_renew_the_header_budget() -> TestResult {
    unsupported_tip(ClaimScenario::Revised)
}

#[test]
fn a_second_connection_to_the_same_source_keeps_the_first_miss() -> TestResult {
    unsupported_tip(ClaimScenario::Reconnected)
}

#[test]
fn an_empty_tail_after_a_first_miss_does_not_restart_the_budget() -> TestResult {
    unsupported_tip(ClaimScenario::EmptyTail)
}

#[test]
fn an_unsolicited_block_does_not_erase_an_unanswered_claim() -> TestResult {
    unsupported_tip(ClaimScenario::Announced)
}

// SECURITY PROBE (audit 16.12.2026): part 7, a hostile node beside an honest
// one. The wallet holds the honest chain already. The hostile node claims
// 1_000_000_000 work in the handshake and then (a) alternates small and
// large work in pings, (b) drops the connection whenever one is up and lets
// the wallet come back, (c) holds the connection and says nothing, (d)
// answers every header request with an empty list. Measures when the view
// says caught_up after the hostile node is connected, whether that is taken
// back later, and whether the honest node stays connected. Asserts nothing
// about good or bad; it ends by a time cap.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hostile { Alternating, Flapping, Mute, Empty }

fn sec_probe_hostile(kind: Hostile) -> TestResult {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::time::Instant;
    const CAP: Duration = Duration::from_secs(420);
    const STEADY: Duration = Duration::from_secs(150);

    let mut main = TestChain::new();
    main.mine(60, 60);
    let local = Temp::new("hostile")?;
    std::fs::write(local.0.join(TEST_START_FILE), main.record(20)).checked()?;
    let honest = Node::start(&main.headers)?;
    let prepared = follow(&local, &[honest.addr], 60)?;
    assert_eq!(prepared.code, 0, "{}", prepared.out);

    let advertised = Difficulty::from_num(1_000_000_000);
    let served = if kind == Hostile::Empty {
        // a part of the honest chain: every locator of the wallet is known
        // to it at its own tip, so each answer is empty
        main.fork_at(50)
    } else {
        let mut side = main.fork_at(60);
        side.mine_salted(5, 60, 77);
        side
    };
    let other = Node::start_as(&served.headers, Net::Automated.genesis_hash(), Some(advertised.to_num()))?;
    let front = other.in_front(Vec::new())?;
    if kind == Hostile::Mute {
        front.mute.store(true, Ordering::Relaxed);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (view, _events, worker) = fly_chain::start(
        Net::Automated, Net::Automated.genesis_hash(), local.0.clone(),
        vec![honest.addr.to_string(), front.addr.to_string()], Default::default(), stop.clone(),
    ).checked()?;
    let check = || -> TestResult {
        wait_for("hostile node connected", || Ok(front.accepted.load(Ordering::Relaxed) > 0 && view.lock().checked()?.peers == 2))?;
        let began = Instant::now();
        let ms = |at: Instant| at.duration_since(began).as_millis();
        let mut first_up = None;
        let mut up_since: Option<Instant> = None;
        let mut taken_back = 0u32;
        let mut hostile_gone = false;
        let mut gone_times = 0u32;
        let mut honest_lost = 0u32;
        let mut pings = 0u32;
        let mut drops = 0u32;
        let mut dropped = 0usize;
        let mut large = false;
        let mut last_act = began;
        let mut was_up = false;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let now = Instant::now();
            assert!(!worker.is_finished(), "chain exited during probe");
            let (up, peers, hash) = { let v = view.lock().checked()?; (v.caught_up, v.peers, v.hash) };
            if up && first_up.is_none() {
                first_up = Some(now);
                println!("PROBE {kind:?}: caught_up first true {} ms after the hostile node connected (peers={peers}, tip is the honest tip: {})", ms(now), hash == hash_bytes(main.tip()));
            }
            if was_up && !up {
                taken_back += 1;
                println!("PROBE {kind:?}: caught_up taken back at {} ms (peers={peers})", ms(now));
            }
            if !was_up && up && first_up.is_some_and(|first| first != now) {
                println!("PROBE {kind:?}: caught_up true again at {} ms (peers={peers})", ms(now));
            }
            was_up = up;
            up_since = if up { up_since.or(Some(now)) } else { None };
            let closed = front.closed.load(Ordering::Relaxed);
            let accepted = front.accepted.load(Ordering::Relaxed);
            let gone = closed >= accepted;
            if gone && !hostile_gone {
                gone_times += 1;
                if gone_times <= 8 {
                    println!("PROBE {kind:?}: no connection to the hostile node is left at {} ms (accepted={accepted} closed={closed} caught_up={up})", ms(now));
                }
            }
            hostile_gone = gone;
            if !honest.peers.lock().checked()?.iter().any(|peer| peer.is_connected()) { honest_lost += 1; }
            if now.duration_since(last_act) >= Duration::from_millis(700) {
                last_act = now;
                let peers = other.peers.lock().checked()?;
                if let Some(peer) = peers.last().filter(|peer| peer.is_connected()) {
                    match kind {
                        Hostile::Alternating => {
                            large = !large;
                            let work = if large { advertised } else { Difficulty::from_num(1) };
                            if peer.send_ping(work, served.tip().height).is_ok() { pings += 1; }
                        }
                        Hostile::Flapping if peers.len() > dropped => {
                            dropped = peers.len();
                            peer.stop("fixture drops the connection");
                            drops += 1;
                            println!("PROBE {kind:?}: the hostile node drops connection number {dropped} at {} ms", ms(now));
                        }
                        Hostile::Flapping => {}
                        Hostile::Mute | Hostile::Empty => {}
                    }
                }
            }
            // steady for STEADY, or the cap
            if up_since.is_some_and(|since| now.duration_since(since) >= STEADY) || now.duration_since(began) >= CAP {
                let v = view.lock().checked()?;
                println!("PROBE {kind:?}: end at {} ms: caught_up={} peers={} height={} tip is the honest tip={} first caught_up at {:?} ms taken back {taken_back} times",
                    ms(now), v.caught_up, v.peers, v.height, v.hash == hash_bytes(main.tip()), first_up.map(ms));
                println!("PROBE {kind:?}: hostile connections accepted={accepted} closed by the wallet={closed} header requests it got={} pings sent={pings} drops made={drops}",
                    other.requests());
                println!("PROBE {kind:?}: honest node connected at the end={} samples without it={honest_lost} header requests it got={}",
                    honest.peers.lock().checked()?.iter().any(|peer| peer.is_connected()), honest.requests());
                break;
            }
        }
        Ok(())
    };
    let result = check();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    result
}

#[test]
fn sec_probe_hostile_node_alternates_small_and_large_work() -> TestResult {
    sec_probe_hostile(Hostile::Alternating)
}

#[test]
fn sec_probe_hostile_node_drops_and_returns() -> TestResult {
    sec_probe_hostile(Hostile::Flapping)
}

#[test]
fn sec_probe_hostile_node_holds_the_connection_in_silence() -> TestResult {
    sec_probe_hostile(Hostile::Mute)
}

#[test]
fn sec_probe_hostile_node_answers_headers_with_nothing() -> TestResult {
    sec_probe_hostile(Hostile::Empty)
}

// SECURITY PROBE (audit 16.12.2026): report-01 A1, the nearest link that a
// process run can show. The check from genesis is scheduled; two nodes are
// named: one holds the first 100 headers of the chain, the other all 140.
// Prints, for both orders of naming, where the starting point ended up
// (it is derived from the height at which the genesis check declared itself
// finished), the final height and how many header requests each node got.
#[test]
fn sec_probe_genesis_check_and_a_node_that_is_short() -> TestResult {
    // a chain that starts at the network's genesis, as the check needs
    let all = fly_chain_state::testkit::Source::thin(140).headers();
    let part = all.get(..=100).checked()?.to_vec();
    for (label, short_first) in [("short node named first", true), ("long node named first", false), ("long node alone", false)] {
        let short = Node::start(&part)?;
        let long = Node::start(&all)?;
        let t = Temp::new("genesis-short")?;
        fly_paycore_chain_port::bootstrap::schedule(&t.0, Net::Automated.tag()).checked()?;
        let peers = if label == "long node alone" { vec![long.addr] } else if short_first { vec![short.addr, long.addr] } else { vec![long.addr, short.addr] };
        let began = std::time::Instant::now();
        let run = follow(&t, &peers, 90)?;
        println!("PROBE [{label}] exit code={} after {} ms; header requests: short node={} long node={}", run.code, began.elapsed().as_millis(), short.requests(), long.requests());
        for line in run.out.lines().filter(|line| !line.trim().is_empty()) {
            println!("PROBE [{label}] out: {line}");
        }
    }
    println!("PROBE chain: long node tip height={} short node tip height={}", all.last().checked()?.height, part.last().checked()?.height);
    Ok(())
}

#[test]
fn a_peer_ahead_can_deliver_multiple_batches_before_catch_up() -> TestResult {
    let mut chain = TestChain::new();
    chain.mine(1_050, 60);
    let source = Node::start(&chain.headers)?;
    let local = Temp::new("advanced")?;
    std::fs::write(local.0.join(TEST_START_FILE), chain.record(20)).checked()?;
    let run = follow(&local, &[source.addr], 90)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("synced:", "hash")?, hex(&hash_bytes(chain.tip())));
    assert_eq!(source.requests(), 3);
    assert_eq!(source.peers.lock().checked()?.len(), 1);
    Ok(())
}
