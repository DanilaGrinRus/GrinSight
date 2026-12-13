//! Manual Android catch-up benchmark. The only network of the node is AutomatedTesting.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
use fly_chain_state::testkit::Source;
use grin_core::ser::{self, ProtocolVersion};
use std::{fs::File, io::BufWriter, time::Instant};

const BASE: u64 = 40;
const COUNT: u64 = 11000;

#[test]
#[ignore = "generate a reproducible input for the two Android builds"]
fn make_range() -> TestResult {
    let path = std::env::var_os("GS_TEST_RANGE").checked()?;
    let mut out = BufWriter::new(File::create_new(path).checked()?);
    let start = Instant::now();
    let mut source = Source::thin(BASE);
    for n in 1..=COUNT / 100 {
        source.grow(100);
        if n == 1 || n % 10 == 0 {
            println!(
                "generated={} elapsed_s={}",
                n * 100,
                start.elapsed().as_secs()
            );
        }
    }
    for block in source.blocks.iter().skip(1) {
        ser::serialize(&mut out, ProtocolVersion::local(), block).checked()?;
    }
    std::io::Write::flush(&mut out).checked()?;
    Ok(())
}

mod kit;
use fly_chain_headers::{testkit::TestChain, Net};
use grin_core::core::{hash::Hashed, Block};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    net::SocketAddr,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, RwLock,
    },
    thread,
    time::Duration,
};

struct Pair(Child);
impl Drop for Pair {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let result = self.0.wait();
        if !std::thread::panicking() {
            assert!(result.is_ok_and(|s| s.success()), "Tor helper failed");
        }
    }
}

// Only the laboratory uses paired onion streams. AutomatedTesting itself
// always dials loopback. A failed Tor hop must fail the run, never go direct.
fn through_tor(nodes: &[kit::Node]) -> TestResult<(Pair, Vec<String>)> {
    let targets = nodes
        .iter()
        .map(|n| n.addr.port().to_string())
        .collect::<Vec<_>>()
        .join(",");
    let mut pair = Pair(
        Command::new("./paired-tor")
            .args([
                "--ignored",
                "--exact",
                "peer_test::paired_streams",
                "--nocapture",
            ])
            .env("GS_LOCAL_PEERS", targets)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .checked()?,
    );
    for line in BufReader::new(pair.0.stdout.as_mut().checked()?).lines() {
        if let Some(s) = line.checked()?.strip_prefix("PAIRED ") {
            let ports: Vec<_> = s
                .split(',')
                .map(|p| p.parse::<u16>())
                .collect::<Result<_, _>>()
                .checked()?;
            assert_eq!(ports.len(), nodes.len());
            return Ok((
                pair,
                ports
                    .iter()
                    .map(|p| SocketAddr::from(([127, 0, 0, 1], *p)).to_string())
                    .collect(),
            ));
        }
    }
    Err("Tor stream setup failed".into())
}

#[test]
#[ignore = "run manually on an isolated Android emulator"]
fn catch_up() -> TestResult {
    let range: u64 = std::env::var("GS_COUNT").checked()?.parse().checked()?;
    assert!((1..=COUNT).contains(&range));
    let delay: usize = std::env::var("GS_DELAY_MS").checked()?.parse().checked()?;
    let tor = match std::env::var("GS_ROUTE").checked()?.as_str() {
        "tor" => true,
        "direct" => false,
        _ => return Err("bad route".into()),
    };
    let mut source = Source::thin(0);
    let mut input =
        BufReader::new(File::open(std::env::var_os("GS_TEST_RANGE").checked()?).checked()?);
    let mut headers = source.headers();
    let mut replay = HashMap::new();
    for height in 1..=BASE + range {
        let b: Block = ser::deserialize(
            &mut input,
            ProtocolVersion::local(),
            ser::DeserializationMode::default(),
        )
        .checked()?;
        assert_eq!(b.header.height, height);
        headers.push(b.header.clone());
        if height <= BASE {
            source
                .chain
                .process_block(b.clone(), grin_chain::Options::MINE)
                .checked()?;
            source.blocks.push(b);
        } else {
            replay.insert(b.hash(), b);
        }
    }
    let hash = fly_chain_headers::hash_bytes(headers.last().checked()?);
    let source = Arc::new(RwLock::new(source));
    let replay = Arc::new(replay);
    let dir = kit::Temp::new("catch")?;
    let init = TestChain::from_headers(source.read().checked()?.headers()).record(14);
    std::fs::write(dir.0.join(fly_chain::TEST_START_FILE), init).checked()?;
    let mut nodes = Vec::new();
    for i in 0..12 {
        let node = kit::Node::with_state(&source)?;
        assert!(node
            .served
            .replay
            .set((replay.clone(), if i < 2 { delay } else { 0 }))
            .is_ok());
        nodes.push(node);
    }
    let t0 = Instant::now();
    let (_tor, peers) = if tor {
        let (pair, addrs) = through_tor(&nodes)?;
        (Some(pair), addrs)
    } else {
        (
            None,
            nodes.iter().map(|node| node.addr.to_string()).collect(),
        )
    };
    println!(
        "route_ready tor={tor} delay_ms={delay} setup_ms={}",
        t0.elapsed().as_millis()
    );
    let stop = Arc::new(AtomicBool::new(false));
    let net = Net::Automated;
    let (view, _events, worker) = fly_chain::start_wallet(
        net,
        net.genesis_hash(),
        dir.0.clone(),
        peers,
        fly_chain::Sending {
            roll_after: Some(COUNT + 100),
            ..Default::default()
        },
        None,
        stop.clone(),
    )
    .checked()?;
    let prep = Instant::now();
    loop {
        let v = view.lock().checked()?;
        if v.blocks.as_ref().is_some_and(|b| b.height == BASE) {
            break;
        }
        assert!(
            prep.elapsed().as_secs() < 100 && v.failed.is_none(),
            "base headers={} peers={} problem={:?} failure={:?}",
            v.height,
            v.peers,
            v.problem,
            v.failed
        );
        drop(v);
        thread::sleep(Duration::from_millis(40));
    }
    let tip = headers.last().checked()?;
    for node in &nodes {
        node.set(&headers)?;
        node.served.blocks_asked.store(0, Relaxed);
    }
    let now = Instant::now();
    for node in &nodes {
        for p in node.peers.lock().checked()?.iter() {
            let _ = p.send_ping(tip.pow.total_difficulty, tip.height);
        }
    }
    let mut mark = 0;
    let mut peak = 0;
    let mut next_log = 0;
    let mut next_mark = Instant::now();
    loop {
        let v = view.lock().checked()?;
        let height = v.blocks.as_ref().map_or(0, |b| b.height);
        peak = peak.max(v.peers);
        if height > mark {
            mark = height;
            next_mark = Instant::now();
        }
        assert!(
            v.failed.is_none()
                && next_mark.elapsed().as_secs() < 120
                && now.elapsed().as_secs() < 2400,
            "stalled at {height}, headers={} peers={} problem={:?} failure={:?}",
            v.height,
            v.peers,
            v.problem,
            v.failed
        );
        if now.elapsed().as_secs() >= next_log {
            println!(
                "s={} height={height} headers={} peers={} problem={:?}",
                now.elapsed().as_secs(),
                v.height,
                v.peers,
                v.problem
            );
            next_log += 30;
        }
        if height == tip.height {
            let b = v.blocks.as_ref().checked()?;
            assert_eq!(b.hash, hash);
            assert_eq!(b.base, 20);
            assert_eq!(v.hash, hash);
            let requests: Vec<_> = nodes
                .iter()
                .map(|node| node.served.blocks_asked.load(Relaxed))
                .collect();
            println!("CAUGHT tor={tor} delay_ms={delay} range={range} ms={} hash={} peak={peak} total={} by_peer={requests:?}",
                now.elapsed().as_millis(),kit::hex(&hash),requests.iter().sum::<usize>());
            break;
        }
        drop(v);
        thread::sleep(Duration::from_millis(25));
    }
    thread::sleep(Duration::from_secs(2));
    let resting = view.lock().checked()?.peers;
    println!("resting_peers={resting}");
    #[cfg(target_os = "android")]
    if range == COUNT && !tor {
        assert_eq!(peak, fly_chain::node::BLOCK_PEERS);
        if peak == 12 {
            assert_eq!(resting, fly_chain::node::TARGET_PEERS);
        }
    }
    stop.store(true, Relaxed);
    worker.join().checked()?;
    Ok(())
}
