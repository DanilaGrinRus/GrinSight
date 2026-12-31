//! Explicit loopback measurements for a phone or desktop. No public peers or wallet data.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
mod kit;
use checked::{Checked, TestResult};
use fly_chain_headers::{testkit::TestChain, Net};
use fly_chain_state::testkit::Source;
use kit::{Node, Temp};
use std::{
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, RwLock,
    },
    thread,
    time::{Duration, Instant},
};

// Delay the second handshake without delaying that node's replies.
fn later(target: SocketAddr, delay_ms: u64) -> TestResult<SocketAddr> {
    let gate = TcpListener::bind("127.0.0.1:0").checked()?;
    forward(gate, target, delay_ms)
}

fn forward(gate: TcpListener, target: SocketAddr, delay_ms: u64) -> TestResult<SocketAddr> {
    let addr = gate.local_addr().checked()?;
    thread::spawn(move || {
        let Ok((mut wallet, _)) = gate.accept() else {
            return;
        };
        thread::sleep(Duration::from_millis(delay_ms));
        let Ok(mut node) = TcpStream::connect(target) else {
            return;
        };
        let (Ok(mut out), Ok(mut recv)) = (node.try_clone(), wallet.try_clone()) else {
            return;
        };
        thread::spawn(move || {
            let _ = std::io::copy(&mut recv, &mut out);
            let _ = out.shutdown(Shutdown::Both);
        });
        let _ = std::io::copy(&mut node, &mut wallet);
        let _ = wallet.shutdown(Shutdown::Both);
    });
    Ok(addr)
}

fn until(max_ms: u64, mut ready: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !ready() {
        if start.elapsed() >= Duration::from_millis(max_ms) {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
    true
}

#[test]
#[ignore = "explicit timing run on an isolated device"]
fn header_latency() -> TestResult {
    let mut chain = TestChain::new();
    chain.mine(40, 60);
    let net = Net::Automated;
    for delay in [0, 6000, 36000] {
        let dir = Temp::new("header-latency")?;
        std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), chain.record(14)).checked()?;
        let first = Node::start(&chain.headers)?;
        let second = Node::start(&chain.headers)?;
        let fast = later(second.addr, 700)?;
        // The handshake and pings are live. The fixture blocks its first batch.
        let mut gate = Some(first.served.bulk_reads.lock().checked()?);
        let stop = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let (view, _events, worker) = fly_chain::start_wallet(
            net,
            net.genesis_hash(),
            dir.0.clone(),
            vec![first.addr.to_string(), fast.to_string()],
            fly_chain::Sending::default(),
            None,
            stop.clone(),
        )
        .checked()?;
        let mut both = None;
        let reached = until(43000, || {
            let elapsed = start.elapsed().as_millis();
            if elapsed >= delay {
                gate.take();
            }
            let Ok(v) = view.lock() else { return false };
            if v.peers >= 2 && both.is_none() {
                both = Some(elapsed);
            }
            v.height == chain.tip().height && v.hash == fly_chain_headers::hash_bytes(chain.tip())
        });
        let total = start.elapsed().as_millis();
        let backup = second
            .served
            .bulk_reads
            .lock()
            .checked()?
            .first()
            .map(|t| t.saturating_duration_since(start).as_millis());
        println!("HEADERS delay_ms={delay} both_ms={both:?} second_asked_ms={backup:?} first_requests={} second_requests={} verified_ms={total} reached={reached}",first.requests(),second.requests());
        gate.take();
        if delay > 0 {
            assert!(backup.is_some() && total < 5500, "backup missed its window");
            assert!(until(2000, || first.requests() > 0));
            thread::sleep(Duration::from_millis(350));
            let current = view.lock().checked()?;
            assert_eq!(current.peers, 2, "late duplicate disconnected a peer");
            assert_eq!(current.hash, fly_chain_headers::hash_bytes(chain.tip()));
        }
        stop.store(true, Relaxed);
        worker.join().checked()?;
        assert!(reached);
    }
    Ok(())
}

#[test]
#[ignore = "explicit timing run on an isolated device"]
fn referrals() -> TestResult {
    let net = Net::Automated;
    let chain = Source::thin(40);
    chain.compact();
    let source = Arc::new(RwLock::new(chain));
    let headers = source.read().checked()?.headers();
    let start_chain = TestChain::from_headers(headers.clone());
    for n in [0, 15, 16] {
        let dir = Temp::new("referral-lab")?;
        std::fs::write(
            dir.0.join(fly_chain::TEST_START_FILE),
            start_chain.record(14),
        )
        .checked()?;
        let a = Node::start(&headers)?;
        let b = Node::start(&headers)?;
        let supplier = Node::with_state(&source)?;
        let delayed = later(b.addr, 1600)?;
        let mut reserved = Vec::new();
        for _ in 0..n {
            let listener = TcpListener::bind("127.0.0.1:0").checked()?;
            a.served
                .referrals
                .lock()
                .checked()?
                .push(grin_p2p::PeerAddr(listener.local_addr().checked()?));
            reserved.push(listener);
        }
        b.served
            .referrals
            .lock()
            .checked()?
            .push(grin_p2p::PeerAddr(supplier.addr));
        drop(reserved);
        let stop = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let (view, _events, worker) = fly_chain::start_wallet(
            net,
            net.genesis_hash(),
            dir.0.clone(),
            vec![a.addr.to_string(), delayed.to_string()],
            fly_chain::Sending::default(),
            None,
            stop.clone(),
        )
        .checked()?;
        let mut tip = None;
        let mut both = None;
        let mut asked = None;
        let ok = until(20000, || {
            let Ok(v) = view.lock() else { return false };
            let ms = start.elapsed().as_millis();
            if v.height == 40 && tip.is_none() {
                tip = Some(ms);
            }
            if v.peers >= 2 && both.is_none() {
                both = Some(ms);
            }
            if b.served.discovery_requests.load(Relaxed) > 0 && asked.is_none() {
                asked = Some(ms);
            }
            supplier.served.answered.load(Relaxed) > 0
        });
        println!("DISCOVERY dead={n} headers_ms={tip:?} two_peers_ms={both:?} first_asked={} second_asked_ms={asked:?} supplier_segments={} elapsed_ms={} ok={ok}",a.served.discovery_requests.load(Relaxed),supplier.served.answered.load(Relaxed),start.elapsed().as_millis());
        stop.store(true, Relaxed);
        worker.join().checked()?;
        assert!(
            ok,
            "working supplier not found after {n} unavailable addresses"
        );
    }
    Ok(())
}

#[test]
#[ignore = "explicit timing run on an isolated device"]
fn body_fallback() -> TestResult {
    let chain = Source::thin(40);
    chain.compact();
    let source = Arc::new(RwLock::new(chain));
    let headers = source.read().checked()?.headers();
    let dir = Temp::new("block-lab")?;
    std::fs::write(
        dir.0.join(fly_chain::TEST_START_FILE),
        TestChain::from_headers(headers).record(14),
    )
    .checked()?;
    let net = Net::Automated;
    for silent in [true, false] {
        let a = Node::with_state(&source)?;
        let b = Node::with_state(&source)?;
        a.served.mute_blocks.store(silent, Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let (view, _events, worker) = fly_chain::start_wallet(
            net,
            net.genesis_hash(),
            dir.0.clone(),
            vec![a.addr.to_string(), b.addr.to_string()],
            fly_chain::Sending::default(),
            None,
            stop.clone(),
        )
        .checked()?;
        let mut first = None;
        let done = until(40000, || {
            if first.is_none()
                && a.served.blocks_asked.load(Relaxed) + b.served.blocks_asked.load(Relaxed) > 0
            {
                first = Some(start.elapsed().as_millis());
            }
            view.lock()
                .is_ok_and(|v| v.blocks.as_ref().is_some_and(|block| block.height == 40))
        });
        println!("BODIES silent={silent} elapsed_ms={} first_request_ms={first:?} requests_a={} requests_b={} height40={done}",start.elapsed().as_millis(),a.served.blocks_asked.load(Relaxed),b.served.blocks_asked.load(Relaxed));
        stop.store(true, Relaxed);
        worker.join().checked()?;
        assert!(done);
    }
    Ok(())
}

#[test]
#[ignore = "explicit timing run on an isolated device"]
fn handshakes() -> TestResult {
    let mut chain = TestChain::new();
    chain.mine(40, 60);
    let net = Net::Automated;
    for n in [1, 3] {
        let dir = Temp::new("dial-lab")?;
        std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), chain.record(14)).checked()?;
        let good = Node::start(&chain.headers)?;
        let mut seeds = vec![];
        let mut blackholes = vec![];
        for _ in 0..n {
            let socket = TcpListener::bind("127.0.0.1:0").checked()?;
            socket.set_nonblocking(true).checked()?;
            seeds.push(socket.local_addr().checked()?.to_string());
            blackholes.push(socket);
        }
        seeds.push(good.addr.to_string());
        let stop = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let (view, _events, worker) = fly_chain::start_wallet(
            net,
            net.genesis_hash(),
            dir.0.clone(),
            seeds,
            fly_chain::Sending::default(),
            None,
            stop.clone(),
        )
        .checked()?;
        let mut open = std::collections::BTreeMap::new();
        let mut verified = None;
        let reached = until(8000, || {
            // A healthy local peer can finish before all the other
            // non-blocking listeners have had their first accept().
            for (index, socket) in blackholes.iter().enumerate() {
                if let Ok((s, _)) = socket.accept() {
                    open.entry(index).or_insert(s);
                }
            }
            if view.lock().is_ok_and(|v| {
                v.height == chain.tip().height
                    && v.hash == fly_chain_headers::hash_bytes(chain.tip())
            }) {
                verified.get_or_insert_with(|| start.elapsed());
            }
            verified.is_some() && open.len() == n
        });
        println!(
            "DIAL silent={n} open={} elapsed_ms={} reached={reached}",
            open.len(),
            verified.unwrap_or_else(|| start.elapsed()).as_millis()
        );
        stop.store(true, Relaxed);
        worker.join().checked()?;
        assert!(reached);
        assert_eq!(open.len(), n);
        assert!(start.elapsed() < Duration::from_secs(8));
    }
    Ok(())
}

#[cfg(target_os = "android")]
#[test]
#[ignore = "isolated Android QA directory with a network return signal"]
fn network_return() -> TestResult {
    let mut chain = TestChain::new();
    chain.mine(40, 60);
    let net = Net::Automated;
    let dir = Temp::new("return-lab")?;
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), chain.record(14)).checked()?;
    let good = Node::start(&chain.headers)?;
    let addr = TcpListener::bind("127.0.0.1:0")
        .checked()?
        .local_addr()
        .checked()?;
    let stop = Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let (view, _events, worker) = fly_chain::start_wallet(
        net,
        net.genesis_hash(),
        dir.0.clone(),
        vec![addr.to_string()],
        fly_chain::Sending::default(),
        None,
        stop.clone(),
    )
    .checked()?;
    // Both initial attempts (0 and 5 seconds) encounter a closed port.
    // Without a network hint the next one is due after 15 seconds.
    thread::sleep(Duration::from_millis(6600));
    forward(TcpListener::bind(addr).checked()?, good.addr, 0)?;
    let signal = Instant::now();
    if std::env::var_os("QA_ANDROID_SERVICE").is_some() {
        std::fs::write("start-qa-service", b"").checked()?;
    } else {
        assert!(std::env::current_dir()
            .checked()?
            .starts_with("/data/local/tmp/gs-peer-d7bab63"));
        std::fs::write("chain-network-ready", b"").checked()?;
    }
    let reached = until(6000, || {
        view.lock().is_ok_and(|v| {
            v.height == chain.tip().height && v.hash == fly_chain_headers::hash_bytes(chain.tip())
        })
    });
    println!(
        "RETURN after_signal_ms={} total_ms={} reached={reached}",
        signal.elapsed().as_millis(),
        start.elapsed().as_millis()
    );
    stop.store(true, Relaxed);
    worker.join().checked()?;
    assert!(reached);
    Ok(())
}

#[test]
fn connected_peer_panel_masks_endpoints_and_enforces_route() -> TestResult {
    use serde_json::{json, Value};
    let mut chain = TestChain::new();
    chain.mine(40, 60);
    let net = Net::Automated;
    let dir = Temp::new("peer-panel")?;
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), chain.record(14)).checked()?;
    let peer = Node::start(&chain.headers)?;
    let stop = Arc::new(AtomicBool::new(false));
    let (view, events, worker) = fly_chain::start_wallet(
        net, net.genesis_hash(), dir.0.clone(), vec![peer.addr.to_string()],
        fly_chain::Sending::default(), None, stop.clone(),
    ).checked()?;
    let check = || -> TestResult {
        assert!(until(12000, || view.lock().is_ok_and(|v| v.peers == 1)));
        let panel = |data| -> TestResult<Result<String, String>> {
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            let wait = Duration::from_secs(5);
            events.send(fly_chain::adapter::Event::PeerPanel {
                data, deadline: Instant::now() + wait, reply,
            }).map_err(|_| "queue closed").checked()?;
            rx.recv_timeout(wait).checked()
        };
        let mut req = json!({"min_kib":32, "max_ms":350, "replace":false});
        let raw = panel(req.clone())?.checked()?;
        assert!(!raw.contains("127.0.0.1"));
        let masked: Value = serde_json::from_str(&raw).checked()?;
        for invalid in [
            json!({"apply_limits":true,"min_kib":0,"max_ms":350,"replace":false}),
            json!({"apply_limits":true,"min_kib":32,"max_ms":350,"replace":true}),
            json!({"apply_limits":true,"min_kib":32,"max_ms":350,"replace":false,"reveal":true}),
        ] {
            assert!(panel(invalid)?.is_err());
        }
        let updated = panel(json!({"apply_limits":true,"min_kib":16,"max_ms":750,"replace":false}))?.checked()?;
        assert!(!updated.contains("127.0.0.1"));
        assert_eq!(masked["rows"][0]["address"], "#1");
        assert_eq!(masked["tor"], false);
        let summary = &masked["peer_discovery"];
        assert_eq!(summary["connected"], 1);
        assert_eq!(summary["tor"], false);
        assert!(summary["known"].as_u64().unwrap_or_default() >= 1);
        assert!(summary["last_failure"].is_null());
        assert_eq!(summary["clock_wrong"], false);
        assert_eq!(summary.as_object().map(|fields| fields.len()), Some(8));
        let survey = summary["survey"].as_object().checked()?;
        assert!(survey.contains_key("phase") && survey.contains_key("api_exact"));
        assert!(survey.values().all(|v| v.is_null() || v.is_number() || v.is_boolean()
            || v == &survey["phase"]));
        assert_eq!(masked["stem"], 0);
        assert_eq!(masked["fluff"], 0);
        req["reveal"] = json!(true);
        let shown: Value = serde_json::from_str(&panel(req.clone())?.checked()?).checked()?;
        assert_eq!(shown["rows"][0]["address"], peer.addr.to_string());
        assert_eq!(shown["peer_discovery"]["addresses"], json!([peer.addr.to_string()]));
        assert_eq!(shown["rows"][0]["data_only"], false);
        for reveal in [false, true] {
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            let request = json!({"action":"status","peer_addresses":reveal}).to_string();
            events.send(fly_chain::adapter::Event::CheckpointControl { request, reply })
                .map_err(|_| "queue closed").checked()?;
            let response = rx.recv_timeout(Duration::from_secs(5)).checked()?.checked()?;
            let status: Value = serde_json::from_str(&response).checked()?;
            let discovery = &status["peer_discovery"];
            assert_eq!(discovery["connected"], 1);
            if reveal {
                assert_eq!(discovery["addresses"], json!([peer.addr.to_string()]));
            } else {
                assert!(discovery.get("addresses").is_none());
                assert!(!response.contains("127.0.0.1"));
            }
        }
        req["onions"] = json!("invalid.onion");
        assert!(panel(req)?.is_err());
        Ok(())
    };
    let result = check();
    stop.store(true, Relaxed);
    worker.join().checked()?;
    result
}

fn wait_for_panel(
    events: &std::sync::mpsc::SyncSender<fly_chain::adapter::Event>,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> TestResult<serde_json::Value> {
    wait_for_panel_within(events, Duration::from_secs(20), ready)
}

// Let the local nodes serve the archive first, then make their replies
// consistently late. The wallet must initiate a review with no panel client.
#[test]
#[ignore = "requires a full minute of loopback measurements"]
fn automatic_review_without_opening_the_peer_panel() -> TestResult {
    use std::io::{Read, Write};
    let source = Source::thin(40);
    source.compact();
    let source = Arc::new(RwLock::new(source));
    let dir = Temp::new("automatic-peer-review")?;
    let chain = TestChain::from_headers(source.read().checked()?.headers());
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), chain.record(14)).checked()?;
    let stop = Arc::new(AtomicBool::new(false));
    let mut nodes = Vec::new();
    let mut peers = Vec::new();
    for _ in 0..10 {
        let node = Node::with_state(&source)?;
        let target = node.addr;
        nodes.push(node);
        let gate = TcpListener::bind("127.0.0.1:0").checked()?;
        gate.set_nonblocking(true).checked()?;
        peers.push(gate.local_addr().checked()?.to_string());
        let stopped = stop.clone();
        thread::spawn(move || {
            while !stopped.load(Relaxed) {
                let Ok((mut client, _)) = gate.accept() else {
                    thread::sleep(Duration::from_millis(20));
                    continue;
                };
                thread::spawn(move || -> std::io::Result<()> {
                    client.set_nonblocking(false)?;
                    let mut server = TcpStream::connect(target)?;
                    let mut rx = client.try_clone()?;
                    let mut tx = server.try_clone()?;
                    thread::spawn(move || {
                        let _ = std::io::copy(&mut rx, &mut tx);
                        let _ = tx.shutdown(Shutdown::Both);
                    });
                    let begin = Instant::now();
                    let mut bytes = [0u8; 16384];
                    loop {
                        let n = server.read(&mut bytes)?;
                        if n == 0 { break; }
                        if begin.elapsed() >= Duration::from_secs(12) {
                            thread::sleep(Duration::from_millis(550));
                        }
                        client.write_all(&bytes[..n])?;
                    }
                    let _ = client.shutdown(Shutdown::Both);
                    Ok(())
                });
            }
        });
    }
    let net = Net::Automated;
    let (view, events, worker) = fly_chain::start_wallet(
        net, net.genesis_hash(), dir.0.clone(), peers,
        fly_chain::Sending::default(), None, stop.clone(),
    ).checked()?;
    let connected = until(15000, || view.lock().is_ok_and(|v| v.peers >= 3));
    let result = if connected {
        thread::sleep(Duration::from_secs(72));
        wait_for_panel_within(&events, Duration::from_secs(12), |panel| {
            panel["done"].as_u64().unwrap_or_default() > 0
        })
    } else {
        Err("not enough loopback peers".into())
    };
    stop.store(true, Relaxed);
    worker.join().checked()?;
    let result = result?;
    assert!(result["peer_discovery"]["connected"].as_u64().unwrap_or_default() >= 3);
    println!("AUTO requested={} done={} connected={}", result["requested"], result["done"], result["peer_discovery"]["connected"]);
    Ok(())
}

fn wait_for_panel_within(
    events: &std::sync::mpsc::SyncSender<fly_chain::adapter::Event>,
    budget: Duration,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> TestResult<serde_json::Value> {
    let end = Instant::now() + budget;
    loop {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        let wait = Duration::from_secs(5);
        let data = serde_json::json!({"min_kib":32,"max_ms":350,"replace":false,"reveal":true});
        events.send(fly_chain::adapter::Event::PeerPanel {
            data, deadline: Instant::now() + wait, reply,
        }).map_err(|_| "queue closed").checked()?;
        let raw = rx.recv_timeout(wait).checked()?.checked()?;
        let panel = serde_json::from_str(&raw).checked()?;
        if ready(&panel) {
            return Ok(panel);
        }
        if Instant::now() >= end {
            return Err(format!("peer discovery timed out: {}", panel["peer_discovery"]).into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn xt_verified_peer_reconnects_without_dns_only_in_its_own_profile() -> TestResult {
    let net = Net::Automated;
    let mut chain = TestChain::new();
    chain.mine(40, 60);
    let original = Temp::new("xt-restart")?;
    let fresh = Temp::new("xt-no-cache")?;
    for dir in [&original, &fresh] {
        std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), chain.record(14)).checked()?;
    }
    let peer = Node::start(&chain.headers)?;
    // Loopback resolves this exact name once. A fresh profile must see the
    // failed lookup, then the original profile must reconnect despite it.
    let port = peer.addr.port();
    let seed = format!("xt-cache-{port}.invalid:{port}");
    for (dir, expect_connection) in [(&original, true), (&fresh, false), (&original, true)] {
        let stop = Arc::new(AtomicBool::new(false));
        let (view, events, worker) = fly_chain::start_wallet(
            net, net.genesis_hash(), dir.0.clone(), vec![seed.clone()],
            fly_chain::Sending::default(), None, stop.clone(),
        ).checked()?;
        let result = wait_for_panel(&events, |panel| {
            let summary = &panel["peer_discovery"];
            if expect_connection {
                summary["connected"] == 1 && view.lock().is_ok_and(|v| {
                    v.height == chain.tip().height && v.hash == fly_chain_headers::hash_bytes(chain.tip())
                })
            } else {
                summary["last_failure"] == "dns"
            }
        });
        stop.store(true, Relaxed);
        worker.join().checked()?;
        let panel = result?;
        if expect_connection {
            assert_eq!(panel["rows"][0]["address"], peer.addr.to_string());
            assert_eq!(panel["rows"][0]["data_only"], false);
        } else {
            assert_eq!(panel["peer_discovery"]["known"], 0);
            assert_eq!(panel["peer_discovery"]["connected"], 0);
        }
    }
    Ok(())
}

#[test]
fn xt_idle_wallet_learns_a_referral_without_granting_a_header_vote() -> TestResult {
    let net = Net::Automated;
    let chain = Source::thin(40);
    chain.compact();
    let source = Arc::new(RwLock::new(chain));
    let headers = source.read().checked()?.headers();
    let dir = Temp::new("xt-idle")?;
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), TestChain::from_headers(headers).record(14)).checked()?;
    let named = Node::with_state(&source)?;
    let referral = Node::bulk_with_claim(&source, u64::MAX)?;
    let stop = Arc::new(AtomicBool::new(false));
    let (view, events, worker) = fly_chain::start_wallet(
        net, net.genesis_hash(), dir.0.clone(), vec![named.addr.to_string()],
        fly_chain::Sending::default(), None, stop.clone(),
    ).checked()?;
    let check = || -> TestResult {
        // Never advertise during initial sync. Only a background request
        // after the last block can possibly learn this second address.
        if !until(30000, || view.lock().is_ok_and(|v| {
            v.caught_up && v.blocks.as_ref().is_some_and(|b| b.height == 40)
        })) {
            return Err("wallet did not reach the verified tip".into());
        }
        let initial = named.served.discovery_requests.load(Relaxed);
        named.served.referrals.lock().checked()?.push(grin_p2p::PeerAddr(referral.addr));
        // A discovery request during initial sync can still own the 30 s
        // address window. Allow one renewal, then the usual panel deadline.
        let window = if initial == 0 { 20 } else { 30 + 20 };
        let panel = wait_for_panel_within(&events, Duration::from_secs(window), |p| {
            p["peer_discovery"]["known"] == 2
        })?;
        assert!(named.served.discovery_requests.load(Relaxed) > initial);
        for row in panel["rows"].as_array().checked()? {
            if row["address"] == referral.addr.to_string() {
                assert_eq!(row["data_only"], true);
            }
        }
        assert!(view.lock().checked()?.caught_up);
        assert_eq!(referral.requests(), 0);
        assert_eq!(referral.served.discovery_requests.load(Relaxed), 0);
        Ok(())
    };
    let result = check();
    stop.store(true, Relaxed);
    worker.join().checked()?;
    result
}

#[test]
fn ordinary_peer_survey_without_api_is_advisory() -> TestResult {
    let net = Net::Automated;
    let chain = Source::thin(40);
    chain.compact();
    let source = Arc::new(RwLock::new(chain));
    let headers = source.read().checked()?.headers();
    let dir = Temp::new("survey-no-api")?;
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), TestChain::from_headers(headers).record(14)).checked()?;
    // Leave idle candidates even when all twelve block-download slots are retained.
    let peers = (0..14).map(|_| Node::with_state(&source)).collect::<TestResult<Vec<_>>>()?;
    let stop = Arc::new(AtomicBool::new(false));
    let (view, events, worker) = fly_chain::start_wallet(
        net, net.genesis_hash(), dir.0.clone(), peers.iter().map(|n| n.addr.to_string()).collect(),
        fly_chain::Sending::default(), None, stop.clone(),
    ).checked()?;
    let check = || -> TestResult {
        let panel = wait_for_panel(&events, |p| {
            let step = &p["peer_discovery"]["survey"];
            step["height"] == 40 && step["attempted"].as_u64().is_some_and(|n| n > 0)
                && step["running"] == false
        })?;
        let status = &panel["peer_discovery"]["survey"];
        assert_eq!(status["api_selected"], false);
        assert_eq!(status["peers"], 1, "{status}");
        assert_eq!(status["groups"], 0, "loopback nodes cannot vote");
        assert_eq!(status["phase"], "insufficient");
        assert_eq!(status["neither"], 1);
        assert_eq!(status["both"], 0);
        assert!(status["agrees"].is_null());
        assert_eq!(view.lock().checked()?.selection(), (false, None));
        Ok(())
    };
    let result = check();
    stop.store(true, Relaxed);
    worker.join().checked()?;
    result
}

#[test]
fn recovery_headers_after_thirty_days_without_dns_do_not_restore_a_vote() -> TestResult {
    use grin_core::core::hash::Hashed;
    use serde_json::{json, Value};
    let net = Net::Automated;
    let chain = Source::thin(40);
    chain.compact();
    let source = Arc::new(RwLock::new(chain));
    let headers = source.read().checked()?.headers();
    let dir = Temp::new("recovery-30d")?;
    let start = TestChain::from_headers(headers.clone()).record(14);
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), start).checked()?;
    let named = Node::with_state(&source)?;
    named.set(headers.get(..15).checked()?)?;
    let port = named.addr.port();
    let seed = format!("xt-cache-{port}.invalid:{port}");
    let cache = dir.0.join(format!("peers-v1-{}-direct.json", net.tag()));

    // The loopback resolver answers this synthetic name only once. The
    // second run must obtain new headers from a downgraded, data-only peer.
    let run = |target: u64| -> TestResult {
        let stop = Arc::new(AtomicBool::new(false));
        let (view, events, worker) = fly_chain::start_wallet(
            net, net.genesis_hash(), dir.0.clone(), vec![seed.clone()],
            fly_chain::Sending::default(), None, stop.clone(),
        ).checked()?;
        let panel = wait_for_panel(&events, |panel| {
            panel["peer_discovery"]["connected"] == 1
                && view.lock().is_ok_and(|v| v.height == target)
        });
        stop.store(true, Relaxed);
        worker.join().checked()?;
        let panel = panel?;
        assert_eq!(panel["rows"][0]["address"], named.addr.to_string());
        assert_eq!(panel["rows"][0]["data_only"], target == 40);
        if target == 40 {
            let v = view.lock().checked()?;
            assert_eq!(v.hash, fly_chain_headers::hash_bytes(headers.last().checked()?));
            assert!(!v.caught_up);
            assert_eq!(v.selection(), (false, None));
        }
        Ok(())
    };
    run(14)?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .checked()?.as_secs().saturating_sub(30 * 86400);
    let read = || -> TestResult<Value> {
        Ok(serde_json::from_slice(&std::fs::read(&cache).checked()?).checked()?)
    };
    let mut book = read()?;
    assert_eq!(book["rows"][0][0], named.addr.to_string());
    assert_eq!(book["rows"][0][2], false);
    book["rows"][0][1] = json!(stamp);
    book["hash"] = json!(serde_json::to_vec(&book["rows"]).checked()?.hash().to_vec());
    std::fs::write(&cache, serde_json::to_vec(&book).checked()?).checked()?;
    let before = named.requests();
    named.set(&headers)?;
    run(40)?;
    assert!(named.requests() > before);
    assert_eq!(read()?["rows"][0][1], stamp);
    Ok(())
}
