//! Real local TCP, separate stores, independent ordinary header/PIBD replay.
//! No clock quorum or spend permission is manufactured by this fixture.
use super::*;
use crate::node::zerorisk::{OLD_M3, OLD_M5, RELEASE_HISTORY, RELEASE_KERNELS, RELEASE_RECEIPT};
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
        let server = scope.spawn(|| wire::serve_scoped(listener, pair, raw, &stop, &sent, None));
        let job = client::Job::start(client::Source::Remote {
            route: crate::net::Route::Native,
            sources: vec![addr.to_string()],
            minimum: boundary(pair),
            range_base: Some(Box::new(pair.clone())),
            have_complete: false,
            traffic: traffic.clone(),
        });
        let result = job.map(|job| job.finish());
        stop.store(true, Ordering::Release);
        server.join().unwrap()?;
        let (received, range, reason) = result?.unwrap().map_err(io::Error::other)?;
        assert_eq!(sent.sent(), traffic.received());
        assert_eq!(traffic.sent(), 7 + 4 * 39);
        assert_eq!(received.export_history(), pair.export_history());
        range.ok_or_else(|| io::Error::other(reason.unwrap_or("missing M6")))
    })
}

#[test]
fn same_pair_id_does_not_suppress_missing_history_or_range() -> io::Result<()> {
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)?;
    let old_cache = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    assert!(old_cache.export_history().is_none());
    assert_eq!(wire::Offer::new(&pair)?, wire::Offer::new(&old_cache)?);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = AtomicBool::new(false);
    let sent = wire::Traffic::default();
    let traffic = wire::Traffic::default();
    thread::scope(|scope| -> io::Result<()> {
        let server = scope.spawn(|| wire::serve_scoped(listener, &pair, RAW, &stop, &sent, None));
        let mut results = Vec::new();
        for (base, complete) in [(&old_cache, true), (&pair, false), (&pair, true)] {
            let job = client::Job::start(client::Source::Remote {
                route: crate::net::Route::Native,
                sources: vec![addr.to_string()],
                minimum: boundary(base),
                range_base: Some(Box::new(base.clone())),
                have_complete: complete,
                traffic: traffic.clone(),
            });
            results.push(job.map(|job| job.finish()));
        }
        stop.store(true, Ordering::Release);
        server.join().unwrap()?;
        for (i, result) in results.into_iter().enumerate() {
            let result = result?.ok_or_else(|| io::Error::other("cancelled"))?;
            if i == 2 {
                assert_eq!(result.err(), Some("old"));
            } else {
                let (received, range, _) = result.map_err(io::Error::other)?;
                assert_eq!(received.export_history(), pair.export_history());
                assert_eq!(range.unwrap().raw(), RAW);
            }
        }
        assert_eq!(traffic.sent(), 2 * (7 + 4 * 39) + 7);
        Ok(())
    })
}

pub(in crate::node) fn check_range(
    chain: &HeaderChain,
    follow: &crate::follow::Follow,
) -> io::Result<()> {
    use crate::node::range_history::Ranges;
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)?;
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
    // This fixture is exclusively the public H set. The historical two-file
    // fixture has no right to publish before the full release is verified.
    assert_eq!(a.export_bytes(), (RELEASE_RECEIPT, RELEASE_KERNELS));
    let (complete, range) =
        verify_bundle(RELEASE_RECEIPT, RELEASE_KERNELS, RELEASE_HISTORY, RAW, NOW)
            .map_err(io::Error::other)?;
    let a = if a.export_history().is_some() {
        a
    } else {
        &complete
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = AtomicBool::new(false);
    let traffic = wire::Traffic::default();
    let serving = wire::Traffic::default();
    let started = Instant::now();
    let candidate = thread::scope(|scope| {
        let worker =
            scope.spawn(|| wire::serve_scoped(listener, a, range.raw(), &stop, &serving, None));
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
    let (pair, incoming_range) = client::authenticate(candidate, NOW).map_err(io::Error::other)?;
    assert_eq!(pair.export_history(), a.export_history());
    assert_eq!(incoming_range.raw(), range.raw());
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
    session.range = Some(
        crate::node::range_history::Candidate::remote(received.header(), RAW)
            .map_err(io::Error::other)?,
    );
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
    let (linked, range) = vault::restore(root, NOW)?;
    assert_eq!(linked.export_history(), received.export_history());
    assert_eq!(range.unwrap().raw(), RAW);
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
    let current = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let traffic = wire::Traffic::default();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| -> io::Result<()> {
        let server =
            scope.spawn(|| wire::serve_scoped(listener, &current, RAW, &stop, &traffic, None));
        let job = client::Job::start(client::Source::Remote {
            route: crate::net::Route::Native,
            sources: vec![addr.to_string()],
            range_base: None,
            have_complete: false,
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
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)?;
    let mut s = Session::default();
    s.pending = Some((pair.clone(), true));
    s.range = Some(
        crate::node::range_history::Candidate::remote(pair.header(), RAW)
            .map_err(io::Error::other)?,
    );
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
    s.range = Some(
        crate::node::range_history::Candidate::remote(pair.header(), RAW)
            .map_err(io::Error::other)?,
    );
    s.progress(
        Decision::Unavailable,
        root.path(),
        true,
        |_, _| unreachable!(),
    );
    assert_eq!(s.phase, Some("history_unavailable"));
    assert!(s.pending.is_none() && s.range.is_none());
    s.pending = Some((pair, false));
    s.range_reason = Some("m6_missing");
    s.progress(Decision::Linked, root.path(), false, |_, _| unreachable!());
    assert_eq!(s.phase, Some("m6_rejected"));
    assert!(s.pending.is_none());
    Ok(())
}

#[test]
fn local_bitmap_gap_retries_but_a_mismatch_never_commits() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (pair, range) = verify_bundle(RELEASE_RECEIPT, RELEASE_KERNELS, RELEASE_HISTORY, RAW, NOW)
        .map_err(io::Error::other)?;
    let mut session = Session::default();
    session.pending = Some((pair.clone(), false));
    session.range = Some(range);
    session.progress(Decision::Linked, root.path(), true, |_, _| {
        Err("m6_bitmap_unavailable")
    });
    assert_eq!(session.phase, Some("m6_waiting"));
    assert!(session.pending.is_some() && session.active.is_none());
    session.retry_remote = None;
    session.progress(Decision::Linked, root.path(), true, |_, _| Err("m6_bitmap"));
    assert_eq!(session.phase, Some("m6_rejected"));
    assert!(session.pending.is_none() && session.writing.is_none());
    assert!(session.active.is_none() && session.range.is_none());
    assert!(!root.path().join("gszkr-v1").exists());
    Ok(())
}
