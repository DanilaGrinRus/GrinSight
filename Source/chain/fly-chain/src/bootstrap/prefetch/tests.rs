use super::*;
use crate::bootstrap::{
    checked::{Checked, TestResult},
    index, snapshot, Replay,
};
use grin_core::{
    core::hash::Hash,
    ser::{self, ProtocolVersion, Writeable},
};
use grin_p2p::{
    msg::{
        self, GetPeerAddrs, Hand, Headers, Locator, MsgHeader, MsgHeaderWrapper, PeerAddrs, Ping,
        Pong, Shake, Type,
    },
    Capabilities,
};
use std::net::TcpListener;

fn point(h: &BlockHeader) -> Cursor {
    Cursor {
        height: h.height,
        hash: hash_bytes(h),
        work: h.total_difficulty().to_num(),
    }
}

fn frame(stream: &mut TcpStream, ty: Type, body: impl Writeable) -> TestResult {
    let version = ProtocolVersion::local();
    let raw = ser::ser_vec(&body, version).checked()?;
    let size = u64::try_from(raw.len()).checked()?;
    let header = ser::ser_vec(&MsgHeader::new(ty, size), version).checked()?;
    stream.write_all(&header).checked()?;
    stream.write_all(&raw).checked()?;
    Ok(())
}

pub(in crate::bootstrap) struct Node {
    pub(in crate::bootstrap) addr: SocketAddr,
    pub(in crate::bootstrap) requested: Arc<Mutex<Vec<u64>>>,
    /// Requests for headers, also from a point this node does not know.
    asked: Arc<AtomicU64>,
    connections: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Node {
    /// Each request travels over a real socket using the vendored Grin codec.
    /// Limiting reply sizes gives several 250 ms request rounds on a tiny chain.
    fn new(headers: &[BlockHeader], drop_second: bool) -> TestResult<Self> {
        Self::with_gate(headers, drop_second, None)
    }

    fn with_gate(
        headers: &[BlockHeader],
        drop_second: bool,
        gate: Option<Arc<AtomicBool>>,
    ) -> TestResult<Self> {
        Self::replying(headers, drop_second, gate, 4)
    }

    /// A node that gives as many headers in a reply as a Grin node does.
    pub(in crate::bootstrap) fn whole_batches(headers: &[BlockHeader]) -> TestResult<Self> {
        Self::replying(headers, false, None, crate::bootstrap::MAX_BATCH)
    }

    fn replying(
        headers: &[BlockHeader],
        drop_second: bool,
        gate: Option<Arc<AtomicBool>>,
        batch: usize,
    ) -> TestResult<Self> {
        let listen = TcpListener::bind("127.0.0.1:0").checked()?;
        let addr = listen.local_addr().checked()?;
        let requested = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&requested);
        let asked = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&asked);
        let connections = Arc::new(AtomicU64::new(0));
        let accepted = Arc::clone(&connections);
        let ending = Arc::clone(&stop);
        let headers = headers.to_vec();
        let thread = thread::spawn(move || {
            Net::Automated.enter();
            for conn in listen.incoming() {
                if ending.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut conn) = conn else {
                    break;
                };
                accepted.fetch_add(1, Ordering::Relaxed);
                let _done = serve(&mut conn, &headers, (&seen, &counted), drop_second, gate.as_deref(), batch);
            }
        });
        Ok(Self {
            addr,
            requested,
            asked,
            connections,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _wake = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    conn: &mut TcpStream,
    headers: &[BlockHeader],
    (requested, asked): (&Mutex<Vec<u64>>, &AtomicU64),
    drop_second: bool,
    gate: Option<&AtomicBool>,
    batch: usize,
) -> TestResult {
    conn.set_nodelay(true).checked()?;
    conn.set_read_timeout(Some(Duration::from_secs(3)))
        .checked()?;
    let version = ProtocolVersion::local();
    let hand: Hand = msg::read_message(conn, version, Type::Hand).checked()?;
    let last = headers.last().checked()?;
    frame(
        conn,
        Type::Shake,
        Shake {
            version,
            capabilities: Capabilities::UNKNOWN,
            genesis: hand.genesis,
            total_difficulty: last.total_difficulty(),
            user_agent: "Prefetch loopback fixture".into(),
        },
    )?;
    let mut sent_one = false;
    while let Ok(MsgHeaderWrapper::Known(msg)) = msg::read_header(conn, version) {
        match msg.msg_type {
            Type::Ping => {
                let _: Ping = msg::read_body(&msg, conn, version).checked()?;
                frame(
                    conn,
                    Type::Pong,
                    Pong {
                        total_difficulty: last.total_difficulty(),
                        height: last.height,
                    },
                )?;
            }
            Type::GetPeerAddrs => {
                let _: GetPeerAddrs = msg::read_body(&msg, conn, version).checked()?;
                frame(conn, Type::PeerAddrs, PeerAddrs::default())?;
            }
            Type::GetHeaders => {
                asked.fetch_add(1, Ordering::Relaxed);
                let locator: Locator = msg::read_body(&msg, conn, version).checked()?;
                let from = locator.hashes.first().and_then(|hash| {
                    headers
                        .iter()
                        .find(|h| &Hash::from_vec(&hash_bytes(h)) == hash)
                });
                let offered = if let Some(from) = from {
                    lock(requested).push(from.height);
                    if let Some(gate) = gate.filter(|_| from.height == 0) {
                        let began = Instant::now();
                        while !gate.load(Ordering::Relaxed) {
                            if began.elapsed() >= Duration::from_secs(5) {
                                return Err("head range gate timed out".into());
                            }
                            thread::sleep(POLL);
                        }
                    }
                    headers
                        .iter()
                        .filter(|h| h.height > from.height)
                        .take(batch)
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                if drop_second && sent_one {
                    break;
                }
                frame(conn, Type::Headers, Headers { headers: offered })?;
                sent_one = true;
            }
            _ => return Err("unexpected fixture request".into()),
        }
    }
    Ok(())
}

fn open(
    dir: &Path,
    nodes: &[Node],
    cursor: Cursor,
    hints: Vec<Hint>,
    count: usize,
    limit: u64,
) -> TestResult<Prefetch> {
    let names = nodes
        .iter()
        .map(|node| node.addr.to_string())
        .collect::<Vec<_>>();
    let shared = Shared {
        dir: dir.to_owned(),
        net: Net::Automated,
        cursor,
        peers: Arc::new(Mutex::new(Pool::new(Net::Automated, &names, crate::net::Route::Native, Default::default()))),
        route: crate::net::Route::Native,
        sockets: Mutex::default(),
        stop: AtomicBool::new(false),
        traffic: Arc::default(),
        spool_bytes: Arc::default(),
    };
    Prefetch::new(shared, spans(cursor.into(), hints), count, limit).checked()
}

fn local_index(dir: &Path, headers: &[BlockHeader]) -> TestResult<(Vec<u8>, Vec<u8>)> {
    let net = Net::Automated;
    let mut replay = Replay::new(net).checked()?;
    let mut store = index::Index::create(
        dir,
        net,
        snapshot::entry(replay.verifier.tip()),
        &snapshot::encode(&replay).checked()?,
    )
    .checked()?;
    let mut rows = Vec::new();
    for h in headers {
        replay.push(h, super::super::now(), 0).checked()?;
        rows.push(snapshot::entry(h));
    }
    store
        .append_and_checkpoint(&rows, &snapshot::encode(&replay).checked()?)
        .checked()?;
    drop(store);
    Ok((
        std::fs::read(dir.join(index::INDEX)).checked()?,
        std::fs::read(dir.join(index::SNAPSHOT)).checked()?,
    ))
}

#[test]
fn three_loopback_peers_commit_the_same_bytes_as_sequential() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(40).headers();
    let first = point(headers.first().checked()?);
    let last = point(headers.last().checked()?);
    let nodes = [
        Node::new(&headers, false)?,
        Node::new(&headers, false)?,
        Node::new(&headers, false)?,
    ];
    let dir = tempfile::tempdir().checked()?;
    let hints = [12usize, 23, 32, 40]
        .into_iter()
        .map(|h| headers.get(h).map(Hint::from).checked())
        .collect::<TestResult<Vec<_>>>()?;
    let stop = AtomicBool::new(false);
    let mut parallel = open(dir.path(), &nodes, first, hints, 3, MAX_AHEAD)?;
    let began = Instant::now();
    let mut cursor = first;
    let mut hinted = Vec::new();
    while cursor.height < last.height {
        let batch = parallel.next_batch(cursor, &stop).checked()?;
        cursor = point(batch.last().checked()?);
        hinted.extend(batch);
    }
    let parallel_time = began.elapsed();
    let parallel_bytes = parallel.shared.traffic.received();
    parallel.pause();
    assert_eq!(
        nodes
            .iter()
            .filter(|node| !lock(&node.requested).is_empty())
            .count(),
        3
    );

    let began = Instant::now();
    let mut peer = Session::connect(
        nodes.first().checked()?.addr,
        Net::Automated.genesis_hash(),
        first.work,
        first.height,
    )
    .checked()?;
    let single_traffic = Arc::new(Traffic::default());
    peer.set_traffic(Arc::clone(&single_traffic));
    peer.request_height().checked()?;
    let mut cursor = first;
    let mut serial = Vec::new();
    while cursor.height < last.height {
        let next = peer
            .request_headers(&[cursor.hash])
            .checked()?
            .checked()?
            .headers;
        cursor = point(next.last().checked()?);
        serial.extend(next);
    }
    let serial_time = began.elapsed();
    drop(peer);
    let parallel_dir = tempfile::tempdir().checked()?;
    let serial_dir = tempfile::tempdir().checked()?;
    assert_eq!(
        local_index(parallel_dir.path(), &hinted)?,
        local_index(serial_dir.path(), &serial)?
    );
    assert_eq!(hinted, serial);
    eprintln!(
        "loopback headers={} serial_ms={} ahead_ms={} serial_rx={} ahead_rx={}",
        serial.len(),
        serial_time.as_millis(),
        parallel_time.as_millis(),
        single_traffic.received(),
        parallel_bytes
    );
    Ok(())
}

#[test]
fn stalled_head_does_not_stop_dispatching_later_ranges() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(32).headers();
    let start = point(headers.first().checked()?);
    let gate = Arc::new(AtomicBool::new(false));
    let nodes = [
        Node::with_gate(&headers, false, Some(Arc::clone(&gate)))?,
        Node::with_gate(&headers, false, Some(Arc::clone(&gate)))?,
    ];
    let hints = headers.iter().skip(4).step_by(4).map(Hint::from).collect();
    let root = tempfile::tempdir().checked()?;
    let mut stage = open(root.path(), &nodes, start, hints, 2, MAX_AHEAD)?;
    let stop = AtomicBool::new(false);
    let first = thread::scope(|scope| -> TestResult<Vec<BlockHeader>> {
        let observer = scope.spawn(|| {
            let began = Instant::now();
            let advanced = loop {
                // A request rooted at 16 is beyond the former four-slot window.
                if nodes.iter().any(|node| lock(&node.requested).contains(&16)) {
                    break true;
                }
                if began.elapsed() >= Duration::from_secs(4) {
                    break false;
                }
                thread::sleep(POLL);
            };
            gate.store(true, Ordering::Relaxed);
            advanced
        });
        let batch = stage.next_batch(start, &stop);
        assert!(
            observer.join().checked()?,
            "worker stopped at the old four-slot window while the first range was waiting"
        );
        batch.checked()
    })?;

    assert_eq!(first.as_slice(), headers.get(1..=4).checked()?);
    let mut cursor = point(first.last().checked()?);
    let mut received = first;
    while cursor.height < headers.last().checked()?.height {
        let batch = stage.next_batch(cursor, &stop).checked()?;
        cursor = point(batch.last().checked()?);
        received.extend(batch);
    }
    assert_eq!(received.as_slice(), headers.get(1..).checked()?);
    Ok(())
}

#[test]
fn a_short_quota_pause_keeps_the_established_connection() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(8).headers();
    let start = point(headers.first().checked()?);
    let middle = Hint::from(headers.get(4).checked()?);
    let end = Hint::from(headers.last().checked()?);
    let limit = (Span {
        from: start.into(),
        to: middle,
    })
    .reserve();
    let nodes = [Node::new(&headers, false)?];
    let root = tempfile::tempdir().checked()?;
    let mut stage = open(root.path(), &nodes, start, vec![middle, end], 1, limit)?;
    let stop = AtomicBool::new(false);

    let first = stage.next_batch(start, &stop).checked()?;
    assert_eq!(first.as_slice(), headers.get(1..=4).checked()?);
    assert_eq!(stage.quota.used.load(Ordering::Relaxed), limit);
    assert!(stage.slots.back().checked()?.job.is_none());
    thread::sleep(Duration::from_millis(1_250));
    let latter = stage.next_batch(point(first.last().checked()?), &stop).checked()?;
    assert_eq!(latter.as_slice(), headers.get(5..).checked()?);
    assert_eq!(
        nodes.first().checked()?.connections.load(Ordering::Relaxed),
        1
    );
    Ok(())
}

#[test]
fn wrong_endpoint_is_never_consumed_and_a_closed_later_range_survives_pause() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(36).headers();
    let start = point(headers.first().checked()?);
    let nodes = [
        Node::new(&headers, false)?,
        Node::new(&headers, false)?,
        Node::new(&headers, false)?,
    ];
    let root = tempfile::tempdir().checked()?;
    let bad = Hint {
        height: 12,
        hash: [0x42; 32],
    };
    let latter = point(headers.get(24).checked()?);
    let tail = Hint::from(headers.last().checked()?);
    let mut stage = open(
        root.path(),
        &nodes,
        start,
        vec![bad, latter.into(), tail],
        3,
        MAX_AHEAD,
    )?;
    let stop = AtomicBool::new(false);
    assert!(stage.next_batch(start, &stop).is_none());
    assert_eq!(stage.fallback_until(), Some(12));
    let began = Instant::now();
    loop {
        let job = stage.slots.back().checked()?.job.as_ref().checked()?;
        if matches!(*lock(&job.reply), Reply::Closed(_)) {
            break;
        }
        if began.elapsed() >= Duration::from_secs(5) {
            return Err("future range never closed".into());
        }
        thread::sleep(POLL);
    }
    stage.pause();
    let expected_spool = headers
        .get(25..=36)
        .checked()?
        .iter()
        .map(|header| {
            let frame_bytes = fly_chain_headers::write_header(header)
                .checked()?
                .len()
                .saturating_add(2);
            Ok(u64::try_from(frame_bytes).checked()?)
        })
        .collect::<TestResult<Vec<_>>>()?
        .into_iter()
        .sum::<u64>();
    assert_eq!(
        stage.shared.spool_bytes.load(Ordering::Relaxed),
        expected_spool
    );
    let traffic = stage.shared.traffic.received();
    let got = stage.next_batch(latter, &stop).checked()?;
    assert_eq!(got.as_slice(), headers.get(25..=36).checked()?);
    assert_eq!(
        traffic,
        stage.shared.traffic.received(),
        "a completed range was downloaded again"
    );
    let meter = Arc::clone(&stage.shared.spool_bytes);
    drop(stage);
    assert_eq!(meter.load(Ordering::Relaxed), 0);
    Ok(())
}

/// A peer that was set back before and gives one header a reply does not
/// keep the range: another peer goes on from where it stopped.
#[test]
fn a_peer_at_a_crawl_does_not_keep_a_range_from_a_better_one() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(16).headers();
    let start = point(headers.first().checked()?);
    let nodes = [Node::replying(&headers, false, None, 1)?, Node::whole_batches(&headers)?];
    let root = tempfile::tempdir().checked()?;
    let end = Hint::from(headers.last().checked()?);
    let mut stage = open(root.path(), &nodes, start, vec![end], 1, MAX_AHEAD)?;
    {
        // both were slow once; the crawling one is asked first
        let mut pool = lock(&stage.shared.peers);
        for node in &nodes {
            for _ in 0..3 {
                pool.observe(node.addr, 1, Duration::from_secs(19));
            }
        }
        assert_eq!(pool.candidates().first(), Some(&nodes.first().checked()?.addr));
    }
    let stop = AtomicBool::new(false);
    let got = stage.next_batch(start, &stop).checked()?;
    assert_eq!(got.as_slice(), headers.get(1..).checked()?);
    stage.pause();
    assert_eq!(lock(&nodes.first().checked()?.requested).as_slice(), &[0, 1, 2]);
    assert_eq!(lock(&nodes.get(1).checked()?.requested).as_slice(), &[3]);
    Ok(())
}

#[test]
fn a_pause_ends_a_handshake_that_only_drips() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(4).headers();
    let start = point(headers.first().checked()?);
    let (addr, node) = crate::greeting::fixture::dripping().checked()?;
    let root = tempfile::tempdir().checked()?;
    let end = Hint::from(headers.last().checked()?);
    let mut stage = open(root.path(), &[], start, vec![end], 1, MAX_AHEAD)?;
    *lock(&stage.shared.peers) = Pool::new(Net::Automated, &[addr.to_string()], crate::net::Route::Native, Default::default());
    stage.launch();
    stage.fill();
    let began = Instant::now();
    while !lock(&stage.shared.sockets).values().any(|live| live.socket.is_some()) {
        if began.elapsed() >= Duration::from_secs(1) {
            return Err("the socket was not registered before the handshake".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(lock(&stage.shared.sockets).values().all(|live| !live.greeted));
    let began = Instant::now();
    stage.pause();
    assert!(began.elapsed() < Duration::from_millis(700), "{:?}", began.elapsed());
    node.join().checked()?;
    Ok(())
}

#[test]
fn replacing_a_disconnected_peer_requests_from_the_partial_cursor() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(16).headers();
    let first = point(headers.first().checked()?);
    let nodes = [
        Node::new(&headers, true)?,
        Node::new(&headers, false)?,
        Node::new(&headers, false)?,
    ];
    let dir = tempfile::tempdir().checked()?;
    let end = Hint::from(headers.last().checked()?);
    let mut stage = open(dir.path(), &nodes, first, vec![end], 1, MAX_AHEAD)?;
    let stop = AtomicBool::new(false);
    let got = stage.next_batch(first, &stop).checked()?;
    assert_eq!(got.as_slice(), headers.get(1..).checked()?);
    stage.pause();
    assert_eq!(
        lock(&nodes.first().checked()?.requested).as_slice(),
        &[0, 4]
    );
    assert_eq!(lock(&nodes.get(1).checked()?.requested).first(), Some(&4));
    Ok(())
}

#[test]
fn a_peer_with_a_different_branch_cannot_supply_the_hinted_span() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(4).headers();
    let first = point(headers.first().checked()?);
    let end = Hint::from(headers.last().checked()?);
    let mut branch = headers.clone();
    let header = branch.last_mut().checked()?;
    *header.pow.proof.nonces.first_mut().checked()? ^= 1;
    assert_ne!(Hint::from(&*header), end);
    let nodes = [
        Node::new(&branch, false)?,
        Node::new(&headers, false)?,
        Node::new(&headers, false)?,
    ];
    let root = tempfile::tempdir().checked()?;
    let stop = AtomicBool::new(false);
    let mut stage = open(root.path(), &nodes, first, vec![end], 1, MAX_AHEAD)?;
    // The retry on another peer must return the hinted branch.
    let got = stage.next_batch(first, &stop).checked()?;
    assert_eq!(got.as_slice(), headers.get(1..).checked()?);
    stage.pause();
    assert_eq!(lock(&nodes.first().checked()?.requested).as_slice(), &[0]);
    let mut normal = Session::connect(
        nodes.get(1).checked()?.addr,
        Net::Automated.genesis_hash(),
        first.work,
        first.height,
    )
    .checked()?;
    let got = normal.request_headers(&[first.hash]).checked()?.checked()?;
    assert_eq!(got.headers.as_slice(), headers.get(1..).checked()?);
    Ok(())
}

/// The first of three nodes serves the same chain with the header at every
/// hinted end changed, as a node on another branch at those points would.
/// A range a worker asked of it is asked again of another node: none is left
/// to the sequential session, and nothing of the other branch is given.
/// Each range is one reply long, so that no node is set back for its speed.
#[test]
fn a_peer_with_a_different_branch_leaves_no_range_to_the_sequential_session() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(40).headers();
    let first = point(headers.first().checked()?);
    let last = point(headers.last().checked()?);
    let ends = (4usize..=40).step_by(4);
    let hints = ends
        .clone()
        .map(|h| headers.get(h).map(Hint::from).checked())
        .collect::<TestResult<Vec<_>>>()?;
    let mut branch = headers.clone();
    for end in ends {
        let header = branch.get_mut(end).checked()?;
        *header.pow.proof.nonces.first_mut().checked()? ^= 1;
    }
    // With two workers a third node is free at once; with three the range
    // waits until a worker lets go of a node it no longer uses.
    for workers in [2usize, 3] {
        // A fixture node that is slow to greet is passed over like any other
        // unreachable node; such a run shows nothing and is made again.
        let mut shown = false;
        for _ in 0..3 {
            let nodes = [
                Node::new(&branch, false)?,
                Node::new(&headers, false)?,
                Node::new(&headers, false)?,
            ];
            let root = tempfile::tempdir().checked()?;
            let stop = AtomicBool::new(false);
            let mut stage = open(root.path(), &nodes, first, hints.clone(), workers, MAX_AHEAD)?;
            let mut cursor = first;
            let mut given = Vec::new();
            let mut sequential = Vec::new();
            while cursor.height < last.height {
                if let Some(batch) = stage.next_batch(cursor, &stop) {
                    cursor = point(batch.last().checked()?);
                    given.extend(batch);
                    continue;
                }
                // as the caller does: the range goes to the ordinary session
                let until = stage.fallback_until();
                stage.pause();
                let until = until.checked()?;
                sequential.push((cursor.height, until));
                let from = usize::try_from(cursor.height).checked()?.saturating_add(1);
                let to = usize::try_from(until).checked()?;
                given.extend_from_slice(headers.get(from..=to).checked()?);
                cursor = point(headers.get(to).checked()?);
            }
            stage.pause();
            let asked = nodes.iter().map(|node| lock(&node.requested).clone()).collect::<Vec<_>>();
            // It knows only the first point: asked from any other it has nothing.
            if nodes.first().checked()?.asked.load(Ordering::Relaxed) == 0 {
                continue;
            }
            shown = true;
            assert!(
                sequential.is_empty(),
                "{workers} workers: the first node is on another branch (the nodes were asked from {asked:?}); left to the sequential session: {sequential:?}"
            );
            assert_eq!(given.as_slice(), headers.get(1..).checked()?);
            break;
        }
        assert!(shown, "{workers} workers: the node on another branch was never asked");
    }
    Ok(())
}

/// With no other node to ask, the range is not given at all.
#[test]
fn a_lone_peer_with_a_different_branch_supplies_nothing() -> TestResult {
    let headers = fly_chain_state::testkit::Source::thin(4).headers();
    let first = point(headers.first().checked()?);
    let end = Hint::from(headers.last().checked()?);
    let mut branch = headers.clone();
    *branch.last_mut().checked()?.pow.proof.nonces.first_mut().checked()? ^= 1;
    let nodes = [Node::new(&branch, false)?];
    let root = tempfile::tempdir().checked()?;
    let stop = AtomicBool::new(false);
    let mut stage = open(root.path(), &nodes, first, vec![end], 1, MAX_AHEAD)?;
    assert!(stage.next_batch(first, &stop).is_none());
    assert_eq!(stage.fallback_until(), Some(end.height));
    stage.pause();
    assert_eq!(lock(&nodes.first().checked()?.requested).as_slice(), &[0]);
    Ok(())
}

#[test]
fn outstanding_ranges_share_one_strict_byte_limit() -> TestResult {
    let quota = Arc::new(Quota {
        used: AtomicU64::new(0),
        limit: 100,
    });
    let first = quota.reserve(60).checked()?;
    assert!(quota.reserve(41).is_none());
    let second = quota.reserve(40).checked()?;
    assert_eq!(quota.used.load(Ordering::Relaxed), 100);
    assert!(quota.reserve(1).is_none());
    drop(first);
    let third = quota.reserve(60).checked()?;
    drop(second);
    drop(third);
    assert_eq!(quota.used.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn duplicate_hints_do_not_change_range_order_or_make_a_zero_span() {
    let a = Hint {
        height: 2,
        hash: [2; 32],
    };
    let b = Hint {
        height: 4,
        hash: [4; 32],
    };
    let c = Hint {
        height: 7,
        hash: [7; 32],
    };
    let other = Hint {
        height: 4,
        hash: [0; 32],
    };
    let got = spans(a, vec![c, b, a, other, c]);
    let only = got.front().map(|span| (span.from, span.to));
    assert_eq!(only, Some((a, c)));
    assert_eq!(got.len(), 1);
}
