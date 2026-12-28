//! Loopback only. No external peer list, profile or proof generation.
use super::*;
#[path = "race_tests.rs"]
mod race_tests;
use crate::node::gszkr::{client, vault, Session};
use crate::node::zerorisk::{RELEASE_HISTORY, RELEASE_KERNELS, RELEASE_RECEIPT};
use std::{
    io::Write,
    net::{SocketAddr, TcpListener},
    thread,
};

pub(super) const NOW: u64 = 2_000_000_000;
const RAW: &[u8] = include_bytes!("../../GrinSight-Mainnet-4149868.gsrpoint");

fn listen() -> io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", 0))
}

pub(super) fn local(source: &str, within: Duration) -> io::Result<TcpStream> {
    let addr = source.parse::<SocketAddr>().map_err(io::Error::other)?;
    assert!(addr.ip().is_loopback());
    TcpStream::connect_timeout(&addr, within)
}

struct Shutdown<'a>(&'a AtomicBool);

impl Drop for Shutdown<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) fn sharing<T>(
    pair: &VerifiedPair,
    raw: &[u8],
    run: impl FnOnce(String, &Traffic) -> io::Result<T>,
) -> io::Result<T> {
    let listener = listen()?;
    let address = listener.local_addr()?.to_string();
    let stop = AtomicBool::new(false);
    let sent = Traffic::default();
    thread::scope(|scope| {
        let worker = scope.spawn(|| serve_scoped(listener, pair, raw, &stop, &sent, None));
        let guard = Shutdown(&stop);
        let result = run(address, &sent);
        drop(guard);
        worker
            .join()
            .map_err(|_| io::Error::other("GSZKR listener failed"))??;
        result
    })
}

fn closed(socket: &mut TcpStream) -> bool {
    match socket.read(&mut [0; 1]) {
        Ok(n) => n == 0,
        Err(e) => matches!(
            e.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
        ),
    }
}

#[test]
fn a_third_connection_of_one_address_is_answered_after_the_first_two() -> io::Result<()> {
    let pair = release()?;
    let (held, _) = sharing(&pair, RAW, |source, _| {
        let held = (local(&source, CONNECT)?, local(&source, CONNECT)?);
        let mut peer = Peer {
            source: &source,
            dial: local,
            stop: &AtomicBool::new(false),
            traffic: &Traffic::default(),
            end: deadline(ROUND)?,
        };
        peer.catalog(Version::V2)?;
        Ok((held, Instant::now()))
    })?;
    drop(held);
    Ok(())
}

// A client that connects and says nothing holds its own place and nobody
// else's. Of one address two are answered, four wait for them, and the next is
// closed. A stop waits for none.
#[test]
fn a_silent_client_does_not_hold_up_the_others_or_the_stop() -> io::Result<()> {
    let pair = release()?;
    let (silent, stopped) = sharing(&pair, RAW, |source, _| {
        let mut silent = local(&source, CONNECT)?;
        let mut peer = Peer {
            source: &source,
            dial: local,
            stop: &AtomicBool::new(false),
            traffic: &Traffic::default(),
            end: deadline(ROUND)?,
        };
        peer.catalog(Version::V2)?;
        silent.set_nonblocking(true)?;
        assert!(
            !closed(&mut silent),
            "the catalog waited for the silent client"
        );

        let _second = local(&source, CONNECT)?;
        let waiting = (0..4).map(|_| local(&source, CONNECT)).collect::<io::Result<Vec<_>>>()?;
        let mut seventh = local(&source, CONNECT)?;
        seventh.set_read_timeout(Some(REQUEST / 2))?;
        assert!(closed(&mut seventh), "one address filled the queue");
        for mut one in waiting {
            one.set_nonblocking(true)?;
            assert!(!closed(&mut one), "a connection was closed instead of waiting");
        }
        assert!(!closed(&mut silent));
        Ok((silent, Instant::now()))
    })?;
    assert!(stopped.elapsed() < REQUEST / 2);
    drop(silent);
    Ok(())
}

fn release() -> io::Result<VerifiedPair> {
    fly_chain_headers::Net::Main.enter();
    VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)
}

fn receive(source: String, server: &Traffic) -> io::Result<(VerifiedPair, Vec<u8>)> {
    let traffic = Traffic::default();
    let (origin, candidate) = fetch(
        std::slice::from_ref(&source),
        local,
        |offer| offer.height == gpu_point::CUT_HEIGHT,
        &AtomicBool::new(false),
        &traffic,
    )?;
    assert_eq!(origin, source);
    assert_eq!(traffic.received(), server.sent());
    assert_eq!(traffic.sent(), server.received());
    assert_eq!(traffic.sent(), 7 + 4 * 39);
    assert_eq!(
        traffic.received(),
        224 + 2 * (43 + 79) + candidate.payload_len() as u64
    );
    let (pair, range) = client::authenticate(candidate, NOW).map_err(io::Error::other)?;
    let dir = tempfile::tempdir()?;
    let prepared = vault::prepare_bundle(dir.path(), pair.clone(), &range)?;
    prepared.commit()?;
    prepared.mirror()?;
    let (reopened, m6) = vault::restore(dir.path(), NOW)?;
    assert_eq!(reopened.export_bytes(), pair.export_bytes());
    assert_eq!(
        reopened.export_history(),
        Some((RELEASE_RECEIPT, RELEASE_HISTORY))
    );
    assert_eq!(reopened.export_history(), pair.export_history());
    let m6 = m6.ok_or_else(|| invalid("no M6"))?;
    assert_eq!(m6.raw(), range.raw());
    Ok((reopened, m6.raw().to_vec()))
}

#[test]
fn a_to_b_then_b_to_c_after_a_stops_with_real_files() -> io::Result<()> {
    let a = release()?;
    let (b, m6) = sharing(&a, RAW, receive)?;
    drop(a); // A has also relinquished its socket. B only holds its reopened set.
    let (c, raw) = sharing(&b, &m6, receive)?;
    assert_eq!(c.export_bytes(), (RELEASE_RECEIPT, RELEASE_KERNELS));
    assert_eq!(raw, RAW);
    Ok(())
}

#[test]
fn hello_describes_the_same_snapshot_without_cross_version_requests() -> io::Result<()> {
    let pair = release()?;
    let v1 = Offer::new(&pair)?;
    let v2 = Offer::from_pair(&pair, Version::V2)?;
    sharing(&pair, RAW, |source, _| {
        let mut peer = Peer {
            source: &source,
            dial: local,
            stop: &AtomicBool::new(false),
            traffic: &Traffic::default(),
            end: deadline(ROUND)?,
        };
        let mut hello = || -> io::Result<[u8; 16]> {
            let mut stream = peer.request(Version::V2, HELLO, None)?;
            let id = fixed::<16>(&mut stream)?;
            assert_eq!(u64::from_be_bytes(fixed(&mut stream)?), v1.height);
            assert_eq!(fixed::<224>(&mut stream)?.as_slice(), v2.catalog());
            stream.eof()?;
            Ok(id)
        };
        assert_eq!(hello()?, hello()?);
        assert!(peer.request(Version::V1, HELLO, None).is_err());
        for (offer, other) in [(v1, v2), (v2, v1)] {
            assert!(peer.request(offer.version, M51, Some(other.id)).is_err());
            assert_eq!(peer.catalog(offer.version)?, offer);
        }
        Ok(())
    })
}

fn synthetic(version: Version) -> io::Result<Offer> {
    let mut offer = Offer {
        version,
        id: [0; 32],
        height: gpu_point::CUT_HEIGHT,
        hash: gpu_point::CUT_HASH,
        work: gpu_point::CUT_WORK,
        m3: Part::new(&[3])?,
        m5: Part::new(&[5])?,
    };
    offer.id = Offer::identifier(version, &offer.metadata());
    Ok(offer)
}

fn renewed(mut offer: Offer) -> Offer {
    offer.id = Offer::identifier(offer.version, &offer.metadata());
    offer
}

fn decode(mut bytes: &[u8]) -> io::Result<Offer> {
    let (version, kind) = read_header(&mut bytes)?;
    if kind != (CATALOG | REPLY) {
        return Err(invalid("test catalog type"));
    }
    Offer::decode(version, &mut bytes)
}

#[test]
fn fixed_vector_binds_programs_network_claims_and_file_limits() -> io::Result<()> {
    let pair = release()?;
    for (version, expected) in [
        (
            Version::V1,
            "5c8d71a93f0b4fd9193d4e54446a7593ab8e596e4ed63c53594f8d342398fc39",
        ),
        (
            Version::V2,
            "cabfef1476818137566d907f2cf8d7c087678143c58dfe4f64e95a13b72141b9",
        ),
    ] {
        let offer = Offer::from_pair(&pair, version)?;
        let encoded = offer.catalog();
        assert_eq!(encoded.len(), 224);
        let hex: String = offer.id.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, expected);
        assert_eq!(decode(&encoded)?, offer);
        for index in 0..encoded.len() {
            let mut changed = encoded.clone();
            changed[index] ^= 1;
            assert!(decode(&changed).is_err(), "offset {index}");
        }
        for index in [40, 72] {
            let mut poisoned = encoded.clone();
            poisoned[index] ^= 1;
            let id = Offer::identifier(version, &poisoned[40..]);
            poisoned[8..40].copy_from_slice(&id);
            assert!(decode(&poisoned).is_err());
        }
        for size in [0, 3 * 1024 * 1024, u32::MAX] {
            for m3 in [true, false] {
                let mut altered = offer;
                let part = if m3 { &mut altered.m3 } else { &mut altered.m5 };
                part.size = size;
                assert!(decode(&renewed(altered).catalog()).is_err());
            }
        }
        for altered in [
            Offer {
                height: offer.height - 1,
                ..offer
            },
            Offer {
                hash: [0; 32],
                ..offer
            },
            Offer {
                work: offer.work + 1,
                ..offer
            },
            Offer {
                height: offer.height + 1,
                ..offer
            },
        ] {
            assert!(decode(&renewed(altered).catalog()).is_err());
        }
    }
    Ok(())
}

fn response<T>(data: &[u8], test: impl FnOnce(Channel<'_>) -> io::Result<T>) -> io::Result<T> {
    let listener = listen()?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (mut server, _) = listener.accept()?;
    server.write_all(data)?;
    drop(server);
    let stop = AtomicBool::new(false);
    let traffic = Traffic::default();
    let result = test(Channel::new(client, &stop, &traffic, deadline(REQUEST)?)?);
    result
}

fn file(offer: Offer, kind: u8, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut bytes = offer.version.header(kind | REPLY);
    if matches!(kind, M6 | M51) {
        let part = Part::new(data)?;
        bytes.extend(part.size.to_be_bytes());
        bytes.extend(part.digest);
    }
    bytes.extend(offer.id);
    bytes.extend((data.len() as u32).to_be_bytes());
    bytes.extend(data);
    Ok(bytes)
}

#[test]
fn lengths_eof_and_digest_are_mandatory() -> io::Result<()> {
    for version in [Version::V1, Version::V2] {
        let offer = synthetic(version)?;
        for (kind, data) in [
            (M3, &[3][..]),
            (M5, &[5]),
            (M51, &[M51]),
            (M6, &b"GRINRPT1"[..]),
        ] {
            let frame = file(offer, kind, data)?;
            let rest = &frame[7..];
            let check = |bytes: &[u8]| response(bytes, |stream| download(stream, offer, kind));
            assert_eq!(check(rest)?.1, data);
            for i in 0..rest.len() {
                let mut changed = rest.to_vec();
                changed[i] ^= 1;
                assert!(check(&changed).is_err(), "kind={kind} byte={i}");
            }
            assert!(check(&rest[..rest.len() - 1]).is_err());
            assert!(check(&[rest, &[0]].concat()).is_err());
            if matches!(kind, M6 | M51) {
                for bad in [0, FILE_LIMIT as u32 + 1, u32::MAX] {
                    let mut oversized = rest.to_vec();
                    oversized[..4].copy_from_slice(&bad.to_be_bytes());
                    oversized[68..72].copy_from_slice(&bad.to_be_bytes());
                    assert_eq!(
                        check(&oversized).unwrap_err().kind(),
                        io::ErrorKind::InvalidData
                    );
                }
            }
        }
        let transition = file(offer, M6, b"GRINRPT2")?;
        assert_eq!(
            response(&transition[7..], |stream| download(stream, offer, M6)).is_ok(),
            version == Version::V2
        );
    }
    Ok(())
}

type Step = (&'static str, Vec<u8>, Vec<u8>);

fn steps(source: &'static str, offer: Offer) -> io::Result<Vec<Step>> {
    let mut result = vec![(source, offer.version.header(CATALOG), offer.catalog())];
    for (kind, data) in [
        (M3, &[3][..]),
        (M5, &[5]),
        (M6, &b"GRINRPT1"[..]),
        (M51, &[M51]),
    ] {
        let mut req = offer.version.header(kind);
        req.extend(offer.id);
        result.push((source, req, file(offer, kind, data)?));
    }
    Ok(result)
}

// Tiny independent TCP responses make the precise per-source request sequence observable.
fn scripted(sources: &[&str], script: Vec<Step>) -> io::Result<Candidate> {
    let names: Vec<String> = sources.iter().map(|s| s.to_string()).collect();
    let mut steps = script.into_iter();
    let result = thread::scope(|scope| {
        fetch(
            &names,
            |source, within| {
                let (who, request, reply) = steps.next().expect("extra request");
                assert_eq!(who, source);
                let listener = listen()?;
                let client = TcpStream::connect_timeout(&listener.local_addr()?, within)?;
                let (mut server, _) = listener.accept()?;
                server.set_read_timeout(Some(REQUEST))?;
                scope.spawn(move || {
                    let mut bytes = vec![0; request.len()];
                    server.read_exact(&mut bytes).unwrap();
                    assert_eq!(bytes, request);
                    server.write_all(&reply).unwrap();
                });
                Ok(client)
            },
            |_| true,
            &AtomicBool::new(false),
            &Traffic::default(),
        )
    });
    assert!(steps.next().is_none(), "expected request was skipped");
    result.map(|(_, received)| received)
}

#[test]
fn version_fallback_requires_silent_refusal_and_stays_on_one_version() -> io::Result<()> {
    let v2 = synthetic(Version::V2)?;
    let v1 = synthetic(Version::V1)?;
    let mut legacy = vec![("a", Version::V2.header(CATALOG), vec![])];
    legacy.extend(steps("a", v1)?);
    assert_eq!(scripted(&["a"], legacy)?.offer, v1);
    for mut wrong in [v1.catalog(), vec![b'G'], v2.catalog()] {
        if wrong == v2.catalog() {
            wrong.push(1);
        }
        assert!(scripted(&["a"], vec![("a", Version::V2.header(CATALOG), wrong)]).is_err());
    }
    let mut wrong_version = steps("a", v2)?;
    wrong_version[4].2[4] = 1;
    assert!(scripted(&["a"], wrong_version).is_err());
    Ok(())
}

#[test]
fn incomplete_or_replaced_offer_restarts_all_four_parts() -> io::Result<()> {
    let first = synthetic(Version::V2)?;
    let next = renewed(Offer {
        height: first.height + 1,
        work: first.work + 1,
        hash: [42; 32],
        ..first
    });
    for missing in [3, 4] {
        let mut broken = steps("a", first)?;
        broken.truncate(missing + 1);
        broken[missing].2.clear();
        let mut changed = broken.clone();
        changed.extend(steps("a", next)?);
        assert_eq!(scripted(&["a"], changed)?.offer, next);
        broken.push(("a", first.version.header(CATALOG), first.catalog()));
        assert!(scripted(&["a"], broken.clone()).is_err());
        broken.extend(steps("b", first)?);
        assert_eq!(scripted(&["a", "b"], broken)?.offer, first);
    }
    let mut mixed = steps("a", first)?;
    mixed[4].2 = file(next, M51, &[M51])?;
    assert!(scripted(&["a"], mixed).is_err());
    Ok(())
}

#[test]
fn recent_tracks_all_four_digests_and_cancellation_releases_them() -> io::Result<()> {
    let pair = release()?;
    let offer = Offer::new(&pair)?;
    let files = Fingerprint([
        offer.m3,
        offer.m5,
        Part::new(RELEASE_HISTORY)?,
        Part::new(RAW)?,
    ]);
    for (disk, forgotten) in [(false, true), (true, false)] {
        let mut session = Session::default();
        session.traffic.remember(&files);
        for i in [2, 3] {
            let mut different = files;
            different.0[i].digest[0] ^= 1;
            assert!(!session.traffic.recent(&different));
        }
        session.pending = Some((pair.clone(), disk));
        session.halt();
        assert_eq!(!session.traffic.recent(&files), forgotten, "disk={disk}");
    }
    Ok(())
}

#[test]
fn expired_deadline_never_dials_an_endpoint() {
    let result = fetch_until(
        Round::serial(Instant::now()),
        &["a".to_owned()],
        |_, _| panic!("dialed after deadline"),
        |_| true,
        &AtomicBool::new(false),
        &Traffic::default(),
        |_, _, _| Some(()),
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

#[test]
fn no_implicit_dial_or_unbounded_queue() -> io::Result<()> {
    let traffic = Traffic::default();
    let first = traffic.acquire_download()?;
    let second = traffic.acquire_download()?;
    assert!(traffic.acquire_download().is_err());
    let publisher = traffic.acquire_upload()?;
    assert!(traffic.acquire_upload().is_err());
    drop((first, second, publisher));
    let sources: Vec<String> = (0..20).map(|n| n.to_string()).collect();
    for stopped in [true, false] {
        let mut calls = Vec::new();
        let failed = fetch(
            &sources,
            |addr, within| {
                assert!(within <= CONNECT);
                calls.push(addr.to_owned());
                Err(io::ErrorKind::ConnectionRefused.into())
            },
            |_| true,
            &AtomicBool::new(stopped),
            &traffic,
        );
        assert!(failed.is_err());
        assert_eq!(calls.len(), if stopped { 0 } else { MAX_SOURCES });
    }
    assert_eq!((traffic.sent(), traffic.received()), (0, 0));
    Ok(())
}

#[test]
fn gszkr_failures_only_reorder_the_supplied_session_sources() {
    use crate::schedule::quality::Outcome;
    let traffic = Traffic::default();
    let a = String::from("a");
    let b = String::from("b");
    traffic.record(&a, Outcome::Invalid);
    let mut candidates = [&a, &b];
    traffic.prioritize(&mut candidates);
    assert_eq!(candidates, [&b, &a]);
    let mut fresh = [&a, &b];
    Traffic::default().prioritize(&mut fresh);
    assert_eq!(fresh, [&a, &b]);
}
