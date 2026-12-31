use super::*;
use grin_core::pow::Difficulty;

#[test]
fn dns_and_live_survey_exclude_the_same_stale_witnesses() {
    let tip = request().target.tip;
    assert!(behind_witness_tip(37, 998, &tip));
    assert!(!behind_witness_tip(37, 999, &tip));
    assert!(!behind_witness_tip(38, 998, &tip));
    assert!(!behind_witness_tip(0, 0, &tip));
}

pub(super) fn request() -> Request {
    Net::Test.enter();
    let mut tip = grin_core::genesis::genesis_test().header;
    tip.height = 41;
    tip.pow.total_difficulty = Difficulty::from_num(999);
    Request {
        target: Target {
            net: Net::Test,
            tip: tip.clone(),
        },
        base: None,
        fallback: None,
        locator: [5; 32],
        tail: vec![tip],
    }
}

#[test]
fn only_the_exact_verified_tail_and_work_match() {
    let req = request();
    let tip = &req.target.tip;
    let changed = BlockHeader {
        kernel_mmr_size: tip.kernel_mmr_size.saturating_add(1),
        ..tip.clone()
    };
    assert_eq!(hash_bytes(tip), hash_bytes(&changed));
    assert_eq!(
        req.compare(&[changed], 999, Some(41), false),
        Answer::Unavailable
    );
    assert_eq!(req.compare(&req.tail, 999, Some(41), false), Answer::Match);
    assert_eq!(
        req.compare(&req.tail, 999, Some(40), false),
        Answer::Unavailable
    );
    assert_eq!(
        req.compare(&req.tail, 999, Some(41), true),
        Answer::Unavailable
    );
    assert_eq!(req.compare(&req.tail, 998, None, false), Answer::Unavailable);
    assert_eq!(req.compare(&req.tail, 1000, None, false), Answer::Unavailable);
    assert_eq!(req.compare(&[], 999, None, false), Answer::Unavailable);
    assert_eq!(req.compare(&[], 998, Some(40), false), Answer::Behind);
    assert_eq!(
        req.compare(&[tip.clone(), tip.clone()], 999, None, false),
        Answer::Unavailable
    );
}

#[test]
fn addresses_are_public_bounded_and_rotated_by_network() -> Result<(), std::net::AddrParseError> {
    let pool = [
        "127.0.0.1:3414",
        "10.1.1.1:3414",
        "[::ffff:10.1.1.1]:3414",
        "[fd00::1]:3414",
        "8.8.1.1:3414",
        "8.8.2.2:9999",
        "[2606:4700:a::1]:3414",
        "[2606:4700:b::2]:3414",
        "9.1.1.1:3414",
        "9.2.1.1:3414",
        "9.3.1.1:3414",
        "9.4.1.1:3414",
        "9.5.1.1:3414",
        "9.6.1.1:3414",
        "9.7.1.1:3414",
        "9.8.1.1:3414",
        "9.9.1.1:3414",
        "9.10.1.1:3414",
        "9.11.1.1:3414",
    ]
    .iter()
    .map(|s| s.parse())
    .collect::<Result<Vec<_>, _>>()?;
    let a = destinations(&pool, 0, Net::Main, |_| false);
    let b = destinations(&pool, 1, Net::Test, |_| false);
    assert_eq!(a.len(), MAX_PEERS);
    assert_ne!(a, b);
    let first = destinations(&pool, 123, Net::Main, |buf| {
        buf.fill(0);
        true
    });
    assert_eq!(first, a);
    let second = destinations(&pool, 0, Net::Main, |buf| {
        buf.fill(1);
        true
    });
    assert_eq!(second, b);
    assert_ne!(first.first(), second.first());
    let changed = destinations(&pool, 0, Net::Main, |buf| {
        buf.fill(0);
        if let Some(byte) = buf.get_mut(1) {
            *byte = 1;
        }
        true
    });
    assert_ne!(first.first(), changed.first());
    assert_eq!(
        first.first().map(|p| group(p.ip())),
        changed.first().map(|p| group(p.ip()))
    );
    let groups: std::collections::HashSet<_> = a.iter().map(|p| group(p.ip())).collect();
    assert_eq!(groups.len(), a.len());
    assert!(a.iter().all(|p| crate::bulk_peers::permitted(*p, false)));
    assert!(destinations(&[], 1, Net::Main, |_| false).is_empty());
    Ok(())
}

#[test]
fn renewal_honours_the_original_deadline_and_vetoes_a_changed_tip() -> Result<(), &'static str> {
    let target = request().target;
    let now = Instant::now();
    let renewal = now.checked_add(REFRESH).ok_or("clock")?;
    let expires = now.checked_add(FRESH).ok_or("clock")?;
    let round = |started| Round {
        request: Arc::new(request()),
        pending: Vec::new(),
        started,
        until: expires,
        jobs: Vec::new(),
        attempted: MAX_PEERS,
        result: Observations::default(),
    };
    let mut survey = Survey::default();
    let mut initial = round(now);
    for _ in 0..PEER_GROUPS_MIN {
        initial.result.record(Answer::Match, true);
    }
    survey.replace(initial, now);
    assert!(!survey.due(Some(&target), now, false, false));
    assert!(survey.due(Some(&target), renewal, false, false));
    let mut next = round(renewal);
    next.result.waiting = 1;
    survey.replace(next, renewal);
    assert_eq!(survey.matched_until(renewal), Some(expires));
    assert_eq!(survey.matched_until(expires), None);
    let mut changed = target.clone();
    changed.tip.pow.nonce = changed.tip.pow.nonce.wrapping_add(1);
    assert!(survey.status(Some(&changed), None, renewal)["checked"].is_null());
    survey.round.as_mut().ok_or("round")?.result.record(Answer::Ahead, true);
    assert_eq!(survey.matched_until(renewal), None);
    survey.replace(round(renewal), renewal);
    assert_eq!(survey.matched_until(renewal), None);
    survey.resume(renewal);
    assert!(survey.previous_until.is_none());
    Ok(())
}

#[test]
fn comparison_is_ephemeral_and_never_selects_a_tip() -> Result<(), &'static str> {
    let target = request().target;
    let now = Instant::now();
    let mut survey = Survey::default();
    let selected = Said {
        height: 41,
        hash: hash_bytes(&target.tip),
        total_difficulty: 999,
    };
    let mut round = Round {
        request: Arc::new(request()),
        pending: Vec::new(),
        started: now,
        until: now,
        jobs: Vec::new(),
        attempted: MAX_PEERS,
        result: Observations::default(),
    };
    round.result.record(Answer::Match, false);
    for _ in 0..2 {
        round.result.record(Answer::Match, true);
    }
    assert_eq!(round.phase(now), "insufficient");
    round.result.record(Answer::Match, true);
    survey.round = Some(round);
    assert!(!survey.due(Some(&target), now, false, false));
    assert!(!survey.due(Some(&target), now, true, false));
    assert_eq!(survey.totals.peers_only, 1);
    assert_eq!(survey.totals.both, 0);
    let status = |s: &Survey, api, now| s.status(Some(&target), api, now);
    assert_eq!(status(&survey, None, now).get("agrees"), Some(&Value::Null));
    assert_eq!(
        status(&survey, Some(selected), now).get("agrees"),
        Some(&json!(true))
    );
    let other = Said {
        total_difficulty: 555,
        ..selected
    };
    assert_eq!(
        status(&survey, Some(other), now).get("agrees"),
        Some(&json!(false))
    );
    assert_eq!(
        status(&Survey::default(), Some(selected), now).get("agrees"),
        Some(&Value::Null)
    );
    let after = now.checked_add(FRESH).ok_or("clock")?;
    assert_eq!(survey.matched_deadline(&target.tip, selected, now), Some(after));
    assert_eq!(survey.matched_deadline(&target.tip, selected, after), None);
    assert_eq!(survey.matched_deadline(&target.tip, other, now), None);
    let mut altered = target.tip.clone();
    altered.pow.nonce = altered.pow.nonce.wrapping_add(1);
    assert_eq!(hash_bytes(&altered), hash_bytes(&target.tip));
    assert_eq!(survey.matched_deadline(&altered, selected, now), None);
    assert_eq!(
        status(&survey, Some(selected), after).get("agrees"),
        Some(&Value::Null)
    );
    let round = survey.round.as_mut().ok_or("no round")?;
    round.result.record(Answer::Ahead, true);
    assert_eq!(round.phase(now), "ahead");
    round.result.record(Answer::Conflict, true);
    assert_eq!(round.phase(now), "conflict");
    assert_eq!(status(&survey, Some(selected), now)["agrees"], false);
    assert!(status(&survey, None, now)["agrees"].is_null());
    let mut replacement = target.clone();
    replacement.tip.pow.nonce = replacement.tip.pow.nonce.wrapping_add(1);
    assert_eq!(hash_bytes(&target.tip), hash_bytes(&replacement.tip));
    assert_eq!(
        survey
            .status(Some(&replacement), Some(selected), now)
            .get("agrees"),
        Some(&Value::Null)
    );
    assert!(survey.due(Some(&replacement), now, false, false));
    assert_eq!(survey.totals.peers_only, 1);
    assert_eq!(survey.totals.neither, 0);
    assert!(survey.round.is_none());
    assert!(!survey.due(Some(&target), now, false, false));
    assert!(!survey.due(None, now, false, false));
    Ok(())
}

// The survey's workers are counted for the whole process. The two tests that
// take them run one at a time: one of them takes every worker on purpose.
#[cfg(feature = "test-net")]
static WORKERS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(feature = "test-net")]
#[test]
fn loopback_getheaders_checks_network_and_deadline() -> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    use crate::net::Route;
    use grin_core::{
        core::hash::Hash,
        ser::{self, ProtocolVersion},
    };
    use grin_p2p::{
        msg::{self, MsgHeader, Type},
        Capabilities,
    };
    use std::{
        io::{self, Write},
        net::{TcpListener, TcpStream},
        thread,
    };
    fn packet(socket: &mut TcpStream, kind: Type, body: impl ser::Writeable) -> io::Result<()> {
        let version = ProtocolVersion::local();
        let raw = ser::ser_vec(&body, version).map_err(io::Error::other)?;
        let header = MsgHeader::new(kind, u64::try_from(raw.len()).map_err(io::Error::other)?);
        let mut frame = ser::ser_vec(&header, version).map_err(io::Error::other)?;
        frame.extend(raw);
        socket.write_all(&frame)
    }
    fn wire_error(e: grin_p2p::Error) -> io::Error {
        io::Error::other(format!("{e:?}"))
    }
    let req = Arc::new(request());
    let outside = SocketAddr::from(([8, 8, 1, 1], 3414));
    let end = Instant::now()
        .checked_add(Duration::from_secs(10))
        .ok_or("clock")?;
    assert!(wire::Job::start(Route::Loopback, outside, req.clone(), end).is_none());
    for expected in [Answer::Match, Answer::Unavailable, Answer::Timeout] {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let wait = Duration::from_secs(4);
        let until = Instant::now().checked_add(wait).ok_or("clock")?;
        // the workers are shared by every survey of the program, the other tests included
        let mut worker = loop {
            match wire::Job::try_start(Route::Loopback, addr, req.clone(), until) {
                Ok(worker) => break worker,
                Err(true) => thread::sleep(Duration::from_millis(5)),
                Err(false) => return Err("no worker".into()),
            }
        };
        assert!(!worker.public);
        listener.set_nonblocking(true)?;
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(e.into()),
            }
        };
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(wait))?;
        socket.set_write_timeout(Some(wait))?;
        let version = ProtocolVersion::local();
        let hand: msg::Hand =
            msg::read_message(&mut socket, version, Type::Hand).map_err(wire_error)?;
        assert_eq!(hand.genesis, Hash::from_vec(&Net::Test.genesis_hash()));
        if expected == Answer::Timeout {
            // No handshake response. Expiring the job must close the live socket too.
            assert_eq!(worker.answer(true), Some(Answer::Timeout));
            drop(worker);
            use std::io::Read;
            match socket.read(&mut [0u8]) {
                Ok(0) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                other => return Err(format!("worker kept the socket open: {other:?}").into()),
            }
            continue;
        }
        let genesis = if expected == Answer::Unavailable {
            Hash::from_vec(&[1; 32])
        } else {
            hand.genesis
        };
        packet(
            &mut socket,
            Type::Shake,
            msg::Shake {
                version,
                capabilities: Capabilities::UNKNOWN,
                genesis,
                total_difficulty: hand.total_difficulty,
                user_agent: "loopback".into(),
            },
        )?;
        if expected == Answer::Match {
            let ping: msg::Ping =
                msg::read_message(&mut socket, version, Type::Ping).map_err(wire_error)?;
            packet(
                &mut socket,
                Type::Pong,
                msg::Pong {
                    total_difficulty: ping.total_difficulty,
                    height: ping.height,
                },
            )?;
            let loc: msg::Locator =
                msg::read_message(&mut socket, version, Type::GetHeaders).map_err(wire_error)?;
            assert_eq!(loc.hashes, [Hash::from_vec(&req.locator)]);
            packet(
                &mut socket,
                Type::Headers,
                msg::Headers {
                    headers: req.tail.clone(),
                },
            )?;
        }
        let answer = loop {
            if let Some(answer) = worker.answer(Instant::now() >= until) {
                break answer;
            }
            thread::sleep(Duration::from_millis(5))
        };
        assert_eq!(answer, expected);
    }
    Ok(())
}

// A4.10: a worker that has not yet given its permit back must not cost the
// round the addresses it has not dialled.
#[cfg(feature = "test-net")]
#[test]
fn addresses_wait_for_a_free_worker_instead_of_being_dropped() -> Result<(), Box<dyn std::error::Error>> {
    let _workers = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    use crate::net::Route;
    use std::net::TcpListener;
    use std::thread;
    let req = Arc::new(request());
    let began = Instant::now();
    // Silent listeners: TCP is accepted by the system, nothing answers.
    let mut keep = Vec::new();
    let mut held = Vec::new();
    for _ in 0..PARALLEL {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        keep.push(listener);
        // Another test of this process may hold some of the permits.
        held.extend(wire::Job::start(Route::Loopback, addr, req.clone(), began + Duration::from_secs(8)));
    }
    let mut addrs = Vec::new();
    for _ in 0..8 {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        addrs.push(listener.local_addr()?);
        keep.push(listener);
    }
    let mut round = Round {
        request: req, pending: addrs.clone(), started: began,
        until: began + Duration::from_secs(24), jobs: Vec::new(), attempted: 0,
        result: Observations::default(),
    };
    round.launch(began, &Route::Loopback, &addrs);
    assert_eq!(
        round.attempted + round.pending.len(), addrs.len(),
        "attempted={} pending={}", round.attempted, round.pending.len()
    );
    drop(held);
    while round.attempted == 0 && began.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(50));
        let now = Instant::now();
        round.poll(now);
        round.launch(now, &Route::Loopback, &addrs);
        assert_eq!(round.attempted + round.pending.len(), addrs.len());
    }
    assert!(round.attempted > 0);
    Ok(())
}

#[test]
fn first_link_grace_never_delays_reuse_or_restarts() {
    let now = Instant::now();
    let mut survey = Survey::default();
    assert!(survey.prefer_existing_links(now, 0));
    assert!(!survey.prefer_existing_links(now + NO_ATTEMPT_RETRY, 1));
    assert!(!survey.prefer_existing_links(now + FIRST_LINK_GRACE, 0));
    assert!(!survey.prefer_existing_links(now + MIN_GAP, 0));
}

#[test]
fn empty_survey_retries_soon_but_a_real_attempt_keeps_the_network_gap() {
    let now = Instant::now();
    let mut survey = Survey::default();
    let mut target = request().target;
    assert!(survey.due(Some(&target), now, false, false));
    // No eligible addresses and no on-wire request. Avoid a busy loop,
    // but let the next connected peer participate within one second.
    assert!(!survey.due(Some(&target), now, false, false));
    let connected = now + Duration::from_millis(500);
    assert!(survey.due(Some(&target), connected, false, false));
    survey.replace(Round {
        request: Arc::new(request()), pending: Vec::new(), jobs: Vec::new(),
        attempted: 1, started: connected, until: connected + MIN_GAP,
        result: Observations::default(),
    }, connected);
    target.tip.height += 1;
    assert!(!survey.due(Some(&target), connected + Duration::from_secs(1), false, false));
    assert!(survey.round.is_none());
    assert!(survey.due(Some(&target), connected + MIN_GAP, false, false));
}

#[test]
fn only_a_short_first_round_can_retry_with_enough_connected_networks() {
    let start = Instant::now();
    let target = request().target;
    let addr = |a, b| SocketAddr::from(([a, 1, b, 9], 3414));
    assert!(!enough_groups(&[addr(8, 1), addr(8, 2), addr(9, 1)]));
    assert!(enough_groups(&[addr(8, 1), addr(9, 1), addr(11, 1)]));
    let mut survey = Survey::default();
    for (attempted, answer, early) in [
        (1, Answer::Match, true),
        (2, Answer::Timeout, true),
        (1, Answer::Conflict, false),
        (2, Answer::Ahead, false),
        (PEER_GROUPS_MIN, Answer::Unavailable, false),
    ] {
        let mut result = Observations::default();
        result.record(answer, true);
        survey.replace(Round {
            request: Arc::new(request()), pending: Vec::new(), jobs: Vec::new(),
            attempted, started: start, until: start + RETRY, result,
        }, start);
        assert!(!survey.can_retry_connected(start + Duration::from_secs(9)));
        assert!(!survey.due(Some(&target), start, false, true));
        assert!(!survey.due(Some(&target), start + MIN_GAP, false, false));
        assert_eq!(survey.can_retry_connected(start + MIN_GAP), early);
        assert_eq!(survey.due(Some(&target), start + MIN_GAP, false, true), early);
        assert!(survey.matched_until(start + MIN_GAP).is_none());
        assert!(survey.due(Some(&target), start + RETRY, false, false));
    }
}

#[test]
fn completed_rounds_count_once_and_discard_expired_or_replaced_work() {
    let now = Instant::now();
    let target = request().target;
    let mut survey = Survey::default();
    for (matched, selected) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut result = Observations::default();
        for _ in 0..PEER_GROUPS_MIN {
            result.record(Answer::Match, true);
        }
        if !matched {
            result.record(Answer::Ahead, true);
        }
        survey.round = Some(Round {
            request: Arc::new(request()), pending: Vec::new(), jobs: Vec::new(),
            attempted: MAX_PEERS, started: now, until: now, result,
        });
        survey.counted = false;
        assert!(!survey.due(Some(&target), now, selected, false));
        assert!(!survey.due(Some(&target), now, !selected, false));
    }
    survey.counted = false;
    survey.due(Some(&target), now + FRESH, true, false);
    survey.due(None, now + FRESH, false, false);
    let status = survey.status(None, None, now + FRESH);
    for key in ["both", "peers_only", "policy_only", "neither"] {
        assert_eq!(status[key], 1, "{key}");
    }
    assert_eq!(status["phase"], "waiting");
    assert!(status["checked"].is_null());
}

#[test]
fn older_locator_checks_work_without_voting_or_changing_the_durable_tip() -> Result<(), &'static str> {
    use fly_chain_headers::testkit::TestChain;
    use fly_chain_state::testkit::Temp;

    let dir = Temp::new("survey-deep-fork");
    let mut local = TestChain::new();
    local.mine(46, 60);
    let height = local.tip().height;
    let ancestor = height.checked_sub(FALLBACK_HISTORY).ok_or("short fixture")?;
    let fork_at = height.checked_sub(8).ok_or("short fork")?;
    let mut fork = local.fork_at(fork_at);
    fork.mine_salted(9, 60, 12);
    let record = local.record(16);
    let net = Net::Automated;
    for restart in [false, true] {
        let (mut chain, _) = HeaderChain::open(&dir.0, net, &record).map_err(|_| "open")?;
        if !restart {
            chain.offer(local.after(16), u64::MAX / 2).map_err(|_| "offer")?;
        }
        let target = Target { net, tip: local.tip().clone() };
        let request = Request::from_chain(&chain, target).ok_or("request")?;
        assert_eq!(request.locators().count(), 2);
        assert_eq!(request.locators().nth(1), chain.hash_at(ancestor));
        let work = chain.tip().total_work;
        let compare = |headers: &[BlockHeader]| request.compare(headers, work, Some(height), false);
        let alternate = fork.after(ancestor);
        assert_eq!(compare(&request.tail), Answer::Match);
        assert_eq!(compare(local.after(ancestor)), Answer::Unavailable);
        assert_eq!(compare(fork.after(fork_at)), Answer::Unavailable);
        assert_eq!(compare(alternate.get(..23).ok_or("behind")?), Answer::Behind);
        assert_eq!(compare(alternate.get(..24).ok_or("conflict")?), Answer::Conflict);
        assert_eq!(compare(alternate), Answer::Ahead);
        assert_eq!(chain.tip().hash, hash_bytes(local.tip()));
    }
    Ok(())
}
