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
        let mut open = vec![];
        let reached = until(24000, || {
            for socket in &blackholes {
                if let Ok((s, _)) = socket.accept() {
                    open.push(s);
                }
            }
            view.lock().is_ok_and(|v| {
                v.height == chain.tip().height
                    && v.hash == fly_chain_headers::hash_bytes(chain.tip())
            })
        });
        println!(
            "DIAL silent={n} open={} elapsed_ms={} reached={reached}",
            open.len(),
            start.elapsed().as_millis()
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
