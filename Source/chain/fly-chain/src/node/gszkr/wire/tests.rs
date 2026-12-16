//! Loopback only. No external peer list, profile or proof generation.
use super::*;
use crate::node::zerorisk::{OLD_M3, OLD_M5, RELEASE_KERNELS, RELEASE_RECEIPT};
use gpu_point::store::Store;
use std::{fs, io::Write, net::SocketAddr};

const NOW: u64 = 2_000_000_000;

fn listen() -> io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", 0))
}

fn local(source: &str, within: Duration) -> io::Result<TcpStream> {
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

fn sharing<T>(
    pair: &VerifiedPair,
    run: impl FnOnce(String, &Traffic) -> io::Result<T>,
) -> io::Result<T> {
    let listener = listen()?;
    let address = listener.local_addr()?.to_string();
    let stop = AtomicBool::new(false);
    let sent = Traffic::default();
    thread::scope(|scope| {
        let worker = scope.spawn(|| serve(listener, pair, &stop, &sent));
        let guard = Shutdown(&stop);
        let result = run(address, &sent);
        drop(guard);
        worker
            .join()
            .map_err(|_| io::Error::other("GSZKR listener failed"))??;
        result
    })
}

fn receive(source: String, server: &Traffic) -> io::Result<VerifiedPair> {
    let dir = tempfile::tempdir()?;
    let traffic = Traffic::default();
    let start = Instant::now();
    let (origin, candidate) = fetch(
        std::slice::from_ref(&source),
        local,
        |offer| offer.height == 4_144_219,
        &AtomicBool::new(false),
        &traffic,
    )?;
    let transfer = start.elapsed();
    assert_eq!(origin, source);
    assert_eq!(traffic.received(), server.sent());
    assert_eq!(traffic.sent(), server.received());
    assert_eq!(traffic.sent(), 85); // catalog and two requests for the same id
    assert_eq!(traffic.received(), 474_977); // 224 catalog + 2 × 43 framing + 474,667 data
    let proof = Instant::now();
    let pair = VerifiedPair::verify_candidate(&candidate.m3, &candidate.m5, NOW)?;
    assert_eq!(Offer::new(&pair)?, candidate.offer);
    let verified = proof.elapsed();
    // Empty test stores have no embedded fallback. Reopen the bytes actually
    // received. Production generation publication and fork choice are separate.
    let reopen = Instant::now();
    let companion = dir.path().join("received.gskpoint");
    fs::write(&companion, &candidate.m5)?;
    Store::open(dir.path())?.stage_pair(&candidate.m3, None, NOW, |_| true)?;
    let store = Store::open(dir.path())?.resume_pair(None, &candidate.m3, NOW, |_| true)?;
    assert_eq!(store.base_point().tip(), pair.header());
    let m3 = fs::read(dir.path().join("point-a.gspoint"))?;
    let m5 = fs::read(companion)?;
    let reopened = VerifiedPair::verify_candidate(&m3, &m5, NOW)?;
    assert_eq!(Offer::new(&reopened)?, candidate.offer);
    assert_eq!(
        reopened.export_bytes(),
        (candidate.m3.as_slice(), candidate.m5.as_slice())
    );
    eprintln!("GSZKR loopback H=4144219 received={} sent={} transfer={transfer:?} verify={verified:?} reopen={:?}", traffic.received(), traffic.sent(), reopen.elapsed());
    Ok(reopened)
}

#[test]
fn a_to_b_then_b_to_c_after_a_stops_with_real_files() -> io::Result<()> {
    // Deliberately use the historical test pair, not the default shipped pair.
    let a = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    let b = sharing(&a, receive)?; // joins A and drops its listener before B binds
    drop(a);
    let c = sharing(&b, receive)?;
    assert_eq!(c.header().height, 4_144_219);
    assert_eq!(c.export_bytes(), (OLD_M3, OLD_M5));
    Ok(())
}

#[test]
fn failover_resumes_only_the_same_catalog_entry() -> io::Result<()> {
    let old = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    let current = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    sharing(&old, |first, _| {
        sharing(&current, |second, _| {
            for changed in [false, true] {
                let addresses = ["offline".to_string(), "first".into(), "backup".into()];
                let mut requests = Vec::new();
                let traffic = Traffic::default();
                let (source, bytes) = fetch(
                    &addresses,
                    |name, within| {
                        requests.push(name.to_owned());
                        let addr = match name {
                            "first" if requests.len() < 4 => &first,
                            "backup" if changed => &second,
                            "backup" => &first,
                            _ => return Err(io::ErrorKind::ConnectionRefused.into()),
                        };
                        local(addr, within)
                    },
                    |_| true,
                    &AtomicBool::new(false),
                    &traffic,
                )?;
                assert_eq!(source, "backup");
                let expected = if changed { &current } else { &old };
                assert_eq!(Offer::new(expected)?, bytes.offer);
                assert_eq!(
                    expected.export_bytes(),
                    (bytes.m3.as_slice(), bytes.m5.as_slice())
                );
                // offline, catalog + M3 + failed M5, catalog + [M3] + M5
                assert_eq!(requests.len(), if changed { 7 } else { 6 });
                let mut altered = bytes.offer;
                altered.work = u64::MAX;
                altered.id = Offer::identifier(&altered.metadata());
                // Transport checks alone cannot reserve the two file digests.
                assert!(!traffic.recent(&altered));
            }
            Ok(())
        })
    })
}

#[test]
fn worker_retries_after_failed_authentication_without_poisoning_digests() -> io::Result<()> {
    use crate::node::gszkr::client::{Job, Source};

    let old = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    let current = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    let genuine = Offer::new(&old)?;
    sharing(&old, |backup, _| {
        for (mixed, retry) in [(false, false), (true, true), (false, true)] {
            let listener = listen()?;
            listener.set_nonblocking(true)?;
            let first = listener.local_addr()?.to_string();
            let mut sources = vec![first.clone()];
            if retry {
                sources.push(backup.clone());
            }
            let traffic = Traffic::default();
            let job = Job::start(Source::Remote {
                sources,
                route: crate::net::Route::Native,
                minimum: (0, 0),
                range_base: None,
                have_range: false,
                traffic: traffic.clone(),
            })?;
            // Both transfers pass the framing and digest checks. One has
            // different boundaries, the other has the backup's exact bytes.
            let mut claim = genuine;
            if mixed {
                claim.m5 = Offer::new(&current)?.m5;
            } else {
                claim.work = u64::MAX;
            }
            claim.id = Offer::identifier(&claim.metadata());
            let mut catalog = header(CATALOG | REPLY);
            catalog.push(1);
            catalog.extend(entry(claim));
            let stop = AtomicBool::new(false);
            let server = Traffic::default();
            let until = deadline(CONNECT)?;
            for step in 0..3 {
                let socket = loop {
                    check(&stop, until)?;
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                        Err(e) => return Err(e),
                    }
                };
                let mut channel = Channel::new(socket, &stop, &server, until)?;
                let bytes = if mixed && step == 2 { &current } else { &old };
                respond(&mut channel, &claim, bytes, None, &catalog)?;
            }
            let result = job.finish().ok_or_else(|| io::Error::other("cancelled"))?;
            if retry {
                let (pair, _, _) = result.map_err(io::Error::other)?;
                assert_eq!(pair.export_bytes(), old.export_bytes());
                assert!(traffic.recent(&genuine));
                assert_eq!(traffic.recent(&claim), !mixed);
                let mut ranked = [&first, &backup];
                traffic.prioritize(&mut ranked);
                assert_eq!(ranked, [&backup, &first]);
            } else {
                assert_eq!(result.err(), Some("metadata"));
                assert!(!traffic.recent(&genuine));
            }
        }
        Ok(())
    })
}

fn synthetic() -> io::Result<Offer> {
    let mut offer = Offer {
        id: [0; 32],
        height: 257,
        hash: [0xab; 32],
        work: 9,
        m3: Part::new(&[3])?,
        m5: Part::new(&[5])?,
    };
    offer.id = Offer::identifier(&offer.metadata());
    Ok(offer)
}

fn entry(offer: Offer) -> Vec<u8> {
    let mut bytes = offer.id.to_vec();
    bytes.extend(offer.metadata());
    bytes
}

#[test]
fn fixed_vector_binds_programs_network_claims_and_file_limits() -> io::Result<()> {
    let offer = synthetic()?;
    let encoded = entry(offer);
    assert_eq!(encoded.len(), 216);
    let hex: String = offer.id.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "51fee79c89e7a572e6b094dfc528fd770baa3801f3346b2883c71ae242c59656"
    );
    assert_eq!(Offer::decode(&mut encoded.as_slice())?, offer);
    for index in 0..encoded.len() {
        let mut changed = encoded.clone();
        let byte = changed
            .get_mut(index)
            .ok_or_else(|| invalid("test offset"))?;
        *byte ^= 1;
        assert!(Offer::decode(&mut changed.as_slice()).is_err());
    }
    for index in [0, 32] {
        let mut data = offer.metadata();
        *data
            .get_mut(index)
            .ok_or_else(|| invalid("program offset"))? ^= 1;
        let mut encoded = Offer::identifier(&data).to_vec();
        encoded.extend(data);
        assert!(Offer::decode(&mut encoded.as_slice()).is_err());
    }
    for size in [0, 3 * 1024 * 1024, u32::MAX] {
        for m3 in [true, false] {
            let mut altered = offer;
            let part = if m3 { &mut altered.m3 } else { &mut altered.m5 };
            part.size = size;
            altered.id = Offer::identifier(&altered.metadata());
            assert!(Offer::decode(&mut entry(altered).as_slice()).is_err());
        }
    }
    for frame in [
        b"GSZK\x02\x01\x01",
        b"GSZK\x01\x02\x01",
        b"GRIN\x01\x01\x01",
    ] {
        assert!(read_header(&mut frame.as_slice()).is_err());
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
    test(Channel::new(client, &stop, &traffic, deadline(REQUEST)?)?)
}

#[test]
fn lengths_eof_and_digest_are_mandatory() -> io::Result<()> {
    assert!(response(&[17], catalog).is_err());
    assert!(response(&[0, 1], catalog).is_err());
    let offer = synthetic()?;
    let mut list = vec![MAX_OFFERS];
    for _ in 0..MAX_OFFERS {
        list.extend(entry(offer));
    }
    assert_eq!(response(&list, catalog)?, vec![offer]);
    for data in [&[] as &[u8], &[1], &[3, 4], &[3]] {
        let mut bytes = offer.id.to_vec();
        bytes.extend(offer.m3.size.to_be_bytes());
        bytes.extend(data);
        let result = response(&bytes, |stream| download(stream, offer.id, offer.m3));
        assert_eq!(result.is_ok(), data == [3]);
    }
    Ok(())
}

// A4.13: a pair that was verified and then given up by the owner's own
// switch, before it was applied, is not "recent" for the next request.
// A pair that was applied or refused stays remembered.
#[test]
fn a_verified_pair_the_owner_gave_up_can_be_asked_for_again() -> io::Result<()> {
    use crate::node::gszkr::Session;
    let pair = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    let offer = Offer::new(&pair)?;
    for (disk, forgotten) in [(false, true), (true, false)] {
        let mut session = Session::default();
        assert!(session.traffic.remember(&offer));
        session.pending = Some((pair.clone(), disk));
        session.halt();
        assert_eq!(!session.traffic.recent(&offer), forgotten, "disk={disk}");
    }
    let mut session = Session::default();
    assert!(session.traffic.remember(&offer));
    session.halt();
    assert!(session.traffic.recent(&offer), "nothing was pending: nothing is forgotten");
    Ok(())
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
