//! Real local TCP, separate stores, independent ordinary header/PIBD replay.
//! No clock quorum or spend permission is manufactured by this fixture.
use super::*;
use crate::node::zerorisk::{OLD_M3, OLD_M5, RELEASE_KERNELS, RELEASE_RECEIPT};
use fly_chain_headers::chain::HeaderChain;
use sha2::{Digest, Sha256};
use std::{
    io,
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};
const RAW: &[u8] = include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint");

fn receive_range(
    pair: &VerifiedPair,
    raw: &[u8],
) -> io::Result<crate::node::range_history::Candidate> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = AtomicBool::new(false);
    let sent = wire::Traffic::default();
    let traffic = wire::Traffic::default();
    thread::scope(|scope| {
        let server =
            scope.spawn(|| wire::serve_with_range(listener, pair, Some(raw), &stop, &sent));
        let job = client::Job::start(client::Source::Remote {
            route: crate::net::Route::Native,
            sources: vec![addr.to_string()],
            minimum: boundary(pair),
            range_base: Some(Box::new(pair.clone())),
            have_range: false,
            traffic: traffic.clone(),
        });
        let result = job.map(|job| job.finish());
        stop.store(true, Ordering::Release);
        server.join().unwrap()?;
        let (_, range, reason) = result?.unwrap().map_err(io::Error::other)?;
        assert_eq!(sent.sent(), traffic.received());
        assert!(traffic.received() < raw.len() as u64 + 1024);
        range.ok_or_else(|| io::Error::other(reason.unwrap_or("missing M6")))
    })
}

#[test]
fn range_only_and_forged_payload() -> io::Result<()> {
    let pair = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    receive_range(&pair, RAW)?;
    let mut bad = RAW.to_vec();
    bad[0] ^= 1;
    assert_eq!(
        receive_range(&pair, &bad).err().unwrap().to_string(),
        "m6_rejected"
    );
    Ok(())
}

#[test]
fn optional_range_on_new_pair_and_legacy_peer() -> io::Result<()> {
    let pair = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let prior = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    for (range, expected) in [
        (None, Some("m6_missing")),
        (Some(&RAW[..32]), Some("m6_rejected")),
        (Some(RAW), None),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let stop = AtomicBool::new(false);
        let sent = wire::Traffic::default();
        thread::scope(|scope| -> io::Result<()> {
            let server =
                scope.spawn(|| wire::serve_with_range(listener, &pair, range, &stop, &sent));
            let job = client::Job::start(client::Source::Remote {
                route: crate::net::Route::Native,
                sources: vec![addr.to_string()],
                minimum: boundary(&prior),
                range_base: Some(Box::new(prior.clone())),
                have_range: false,
                traffic: wire::Traffic::default(),
            });
            let result = job.map(|job| job.finish());
            stop.store(true, Ordering::Release);
            server.join().unwrap()?;
            let (got, received, reason) = result?.unwrap().map_err(io::Error::other)?;
            assert_eq!(got.export_bytes(), pair.export_bytes());
            assert_eq!(received.is_some(), expected.is_none());
            assert_eq!(reason, expected);
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn range_failure_priority_across_sources() -> io::Result<()> {
    use wire::RangeFailure::{Missing, Network, Rejected, Timeout};
    let pair = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let stop = AtomicBool::new(false);
    let traffic = wire::Traffic::default();
    let request = |sources: &[&str]| {
        let sources: Vec<_> = sources.iter().map(|s| s.to_string()).collect();
        wire::range(
            &sources,
            &pair,
            |name, _| match name {
                "timeout" => Err(io::ErrorKind::TimedOut.into()),
                "offline" => Err(io::ErrorKind::ConnectionRefused.into()),
                _ => TcpStream::connect(name),
            },
            &stop,
            &traffic,
            Instant::now() + wire::ROUND,
        )
    };
    let bad = TcpListener::bind("127.0.0.1:0")?;
    let old = TcpListener::bind("127.0.0.1:0")?;
    let good = TcpListener::bind("127.0.0.1:0")?;
    let a = bad.local_addr()?.to_string();
    let b = old.local_addr()?.to_string();
    let c = good.local_addr()?.to_string();
    thread::scope(|scope| {
        let workers =
            [(bad, Some(&RAW[..32])), (old, None), (good, Some(RAW))].map(|(listener, range)| {
                let pair = &pair;
                let stop = &stop;
                scope.spawn(move || {
                    wire::serve_with_range(listener, pair, range, stop, &wire::Traffic::default())
                })
            });
        let observed = [
            request(&[&a, &b, "timeout"]).err(),
            request(&["timeout", &b, &a]).err(),
            request(&["timeout", &b]).err(),
            request(&["offline", &b]).err(),
            request(&[&b]).err(),
            request(&[&a, &b, &c]).err(),
        ];
        stop.store(true, Ordering::Release);
        for worker in workers {
            worker.join().unwrap()?;
        }
        assert_eq!(
            observed,
            [
                Some(Rejected),
                Some(Rejected),
                Some(Timeout),
                Some(Network),
                Some(Missing),
                None
            ]
        );
        Ok(())
    })
}

pub(in crate::node) fn check_range(
    chain: &HeaderChain,
    follow: &crate::follow::Follow,
) -> io::Result<()> {
    use crate::node::range_history::Ranges;
    let pair = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("range-policy-v1.txt"), "required")?;
    let mut receiver = Ranges::open(root.path());
    assert!(!receiver.ready(chain, Some(follow)));
    let mut session = Session::default();
    session.pending = Some((pair.clone(), false));
    session.range = Some(receive_range(&pair, RAW)?);
    session.progress(Decision::Wait, root.path(), false, |_, _| unreachable!());
    assert!(session.range.is_some() && session.pending.is_some());
    session.progress(Decision::Old, root.path(), false, |point, target| {
        receiver.receive(point, target.header(), chain, follow)
    });
    assert_eq!(session.phase, Some("m6_applied"));
    assert!(session.pending.is_none() && session.range.is_none());
    assert!(receiver.ready(chain, Some(follow)));
    drop(receiver);
    let mut restarted = Ranges::open(root.path());
    assert!(restarted
        .public_bytes(pair.header(), chain, follow)
        .is_none());
    restarted.tick(chain, follow, &mut crate::old::Old::new(), Instant::now());
    let bytes = restarted
        .public_bytes(pair.header(), chain, follow)
        .unwrap();
    assert_eq!(bytes, RAW);
    receive_range(&pair, bytes)?;
    println!(
        "M6 TCP A -> B -> restart -> C, H={}, bytes={}",
        pair.header().height,
        bytes.len()
    );
    Ok(())
}

const NOW: u64 = 2_000_000_000;

pub(in crate::node) fn transfer(a: &VerifiedPair) -> io::Result<VerifiedPair> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = AtomicBool::new(false);
    let traffic = wire::Traffic::default();
    let serving = wire::Traffic::default();
    let started = Instant::now();
    let candidate = thread::scope(|scope| {
        let worker = scope.spawn(|| wire::serve(listener, a, &stop, &serving));
        let result = wire::fetch(
            &["source".to_owned()],
            |_, limit| TcpStream::connect_timeout(&addr, limit),
            |_| true,
            &stop,
            &traffic,
        );
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| io::Error::other("server stopped"))??;
        result
    })?
    .1;
    let received = started.elapsed();
    assert_eq!(traffic.received(), serving.sent());
    assert_eq!(traffic.sent(), serving.received());
    let proof = Instant::now();
    let pair = client::authenticate(candidate, NOW).map_err(io::Error::other)?;
    let (m3, m5) = pair.export_bytes();
    println!(
        "GSZKR H={} receive_ms={} proof_ms={} rx={} tx={} M3={:x} M5={:x}",
        pair.header().height,
        received.as_millis(),
        proof.elapsed().as_millis(),
        traffic.received(),
        traffic.sent(),
        Sha256::digest(m3),
        Sha256::digest(m5)
    );
    Ok(pair)
}

pub(in crate::node) fn linked_chain(
    root: &Path,
    chain: &HeaderChain,
    previous: &VerifiedPair,
    received: &VerifiedPair,
) -> io::Result<VerifiedPair> {
    let h = received.header();
    let branch = chain.header_at(h.height)?.map(|header| header == *h);
    let tip = chain.tip();
    // The tests supply a known branch, not a fresh external tip quorum.
    for (quorum, expect) in [(false, Decision::Wait), (true, Decision::Linked)] {
        assert_eq!(
            decide(
                boundary(previous),
                boundary(received),
                (tip.height, tip.total_work),
                branch,
                quorum
            ),
            expect
        );
    }
    let mut session = Session::default();
    session.pending = Some((received.clone(), false));
    session.phase = Some("linked");
    let until = Instant::now() + Duration::from_secs(30);
    while session.pending.is_some() || session.mirroring.is_some() {
        if Instant::now() > until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        session.collect_storage();
        session.apply(root);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(session.phase, Some("applied"));
    assert_eq!(
        session.active.as_ref().unwrap().export_bytes(),
        received.export_bytes()
    );
    drop(session);
    let linked = vault::restore(root, NOW)?;
    assert_eq!(linked.export_bytes(), received.export_bytes());
    Ok(linked)
}

#[test]
fn activation_requires_strict_work_a_verified_continuation_and_fresh_selection() {
    use Decision::*;
    for (proposed, matched, confirmed, expected) in [
        ((11, 21), None, true, Wait),
        ((11, 21), Some(true), false, Wait),
        ((11, 21), Some(false), true, Conflict),
        ((10, 20), Some(false), true, Conflict),
        ((10, 20), Some(true), true, Old),
        ((9, 19), Some(true), true, Old),
        ((11, 20), Some(true), true, Conflict),
        ((12, 22), Some(true), true, Wait),
        ((11, 21), Some(true), true, Linked),
    ] {
        assert_eq!(
            decide((10, 20), proposed, (12, 22), matched, confirmed),
            expected
        )
    }
}

#[test]
fn receiver_can_cancel_without_opening_a_listener() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut session = Session::new(root.path(), Net::Main);
    assert!(session.mode.is_none() && session.listen.is_none() && session.job.is_none());
    let old = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    let current = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let traffic = wire::Traffic::default();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| -> io::Result<()> {
        let server = scope.spawn(|| wire::serve(listener, &current, &stop, &traffic));
        let job = client::Job::start(client::Source::Remote {
            route: crate::net::Route::Native,
            sources: vec![addr.to_string()],
            range_base: None,
            have_range: false,
            minimum: boundary(&old),
            traffic: session.traffic.clone(),
        });
        if let Ok(job) = job {
            session.job = Some(job);
            session.mode = Some("receive");
            session.halt();
        }
        stop.store(true, Ordering::Release);
        server.join().unwrap()?;
        assert!(session.job.take().unwrap().finish().is_none());
        assert!(session.server.is_none() && session.pending.is_none() && session.active.is_none());
        Ok(())
    })
}

#[test]
fn received_range_survives_pair_change_and_history_miss_releases_slot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let pair = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let mut s = Session::default();
    s.pending = Some((pair.clone(), true));
    s.range = Some(receive_range(&pair, RAW)?);
    let mut bound = false;
    s.progress(Decision::Linked, root.path(), false, |_, target| {
        assert_eq!(target.header(), pair.header());
        bound = true;
        Ok(())
    });
    assert!(bound && s.active.is_none() && s.pending.is_some());
    s.progress(Decision::Linked, root.path(), true, |_, _| unreachable!());
    assert!(s.active.is_some() && s.pending.is_none());
    assert_eq!(s.phase, Some("applied"));

    assert!(outside_history(999, 1000, 2000));
    assert!(!outside_history(1000, 1000, 8200));
    assert!(outside_history(1000, 1000, 8201));
    s.pending = Some((pair.clone(), false));
    s.range = Some(receive_range(&pair, RAW)?);
    s.progress(Decision::Unavailable, root.path(), true, |_, _| unreachable!());
    assert_eq!(s.phase, Some("history_unavailable"));
    assert!(s.pending.is_none() && s.range.is_none());
    s.pending = Some((pair, false));
    s.range_reason = Some("m6_missing");
    s.progress(Decision::Linked, root.path(), false, |_, _| unreachable!());
    assert_eq!(s.phase, Some("m6_rejected"));
    assert!(s.pending.is_none());
    Ok(())
}
