//! All public-looking addresses are labels for the injected test dialer.
//! The only TCP streams are loopback pairs.
use super::*;
use std::sync::{atomic::AtomicUsize, mpsc, Arc};

fn addresses() -> Vec<String> {
    (1..=8).map(|i| format!("8.8.{i}.8:19451")).collect()
}

// An independent connection for every tiny response. Verify both the file
// type and the requested generation, even for an intentionally bad source.
fn respond(step: Step) -> io::Result<TcpStream> {
    let (_, request, reply) = step;
    let listener = listen()?;
    let stream = TcpStream::connect(listener.local_addr()?)?;
    let (mut server, _) = listener.accept()?;
    server.set_read_timeout(Some(REQUEST))?;
    thread::spawn(move || {
        let mut received = vec![0; request.len()];
        if server.read_exact(&mut received).is_ok() && received == request {
            let _ = server.write_all(&reply);
        }
    });
    Ok(stream)
}

#[test]
fn controlled_waves_use_eighth_while_three_still_wait() -> io::Result<()> {
    // The controller advances the first four timers together. The other
    // three never expire: success must cancel them without waiting for EOF.
    let offer = synthetic(Version::V2)?;
    let sources = addresses();
    let mut parts = steps("good", offer)?.into_iter();
    let catalog = parts.next().unwrap();
    let (began, events) = mpsc::channel();
    let (done, cancelled) = mpsc::channel();
    let eighth = sources[7].clone();
    let round = Round::direct(deadline(CONNECT)?, move |name, _, stop| {
        let (start, go) = mpsc::channel();
        began
            .send((name.to_owned(), start))
            .map_err(io::Error::other)?;
        if name == eighth {
            go.recv_timeout(REQUEST).map_err(io::Error::other)?;
            return respond(catalog.clone());
        }
        loop {
            if stop.load(Ordering::Acquire) {
                let _ = done.send(name.to_owned());
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            match go.recv_timeout(POLL) {
                Ok(()) => return Err(io::ErrorKind::TimedOut.into()),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(_) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
    });
    thread::scope(|scope| -> io::Result<()> {
        let attempt = scope.spawn(|| {
            fetch_until(
                round,
                &sources,
                |name, _| {
                    assert_eq!(name, sources[7]);
                    respond(parts.next().unwrap())
                },
                |_| true,
                &AtomicBool::new(false),
                &Traffic::default(),
                |_, c, _| Some(c.offer),
            )
        });
        let wave = || {
            let mut rows: Vec<_> = (0..4)
                .map(|_| events.recv_timeout(REQUEST).unwrap())
                .collect();
            rows.sort_by(|a, b| a.0.cmp(&b.0));
            rows
        };
        let first = wave();
        assert!(first.iter().map(|row| &row.0).eq(&sources[..4]));
        assert!(events.try_recv().is_err());
        for (_, release) in first {
            release.send(()).unwrap();
        }
        let second = wave();
        assert!(second.iter().map(|row| &row.0).eq(&sources[4..]));
        second[3].1.send(()).unwrap();
        assert_eq!(attempt.join().unwrap()?, offer);
        for _ in 0..3 {
            assert!(sources[4..7].contains(&cancelled.recv_timeout(REQUEST).unwrap()));
        }
        Ok(())
    })?;
    assert!(parts.next().is_none());
    Ok(())
}

#[test]
fn invalid_fast_bundle_cannot_choose_a_winner_or_supply_parts() -> io::Result<()> {
    let offer = synthetic(Version::V2)?;
    let mut bad = steps("bad", offer)?.into_iter();
    let mut good = steps("good", offer)?.into_iter();
    let bad_catalog = bad.next().unwrap();
    let good_catalog = good.next().unwrap();
    let sources = addresses();
    let rejected = Arc::new(AtomicBool::new(false));
    let gate = rejected.clone();
    let other = sources[1].clone();
    let round = Round::direct(deadline(CONNECT)?, move |name, _, stop| {
        if name == other {
            let until = deadline(REQUEST)?;
            while !gate.load(Ordering::Acquire) {
                check(stop, until)?;
                thread::sleep(POLL);
            }
            respond(good_catalog.clone())
        } else {
            respond(bad_catalog.clone())
        }
    });
    let mut checked = Vec::new();
    let winner = fetch_until(
        round,
        &sources[..2],
        |name, _| {
            if name == sources[0] {
                let mut frame = bad.next().unwrap();
                if frame.1[6] == M51 {
                    frame.2 = file(offer, M51, b"bad")?;
                }
                respond(frame)
            } else {
                respond(good.next().unwrap())
            }
        },
        |_| true,
        &AtomicBool::new(false),
        &Traffic::default(),
        |name, c, _| {
            checked.push(name.to_owned());
            if c.m51 == b"bad" {
                rejected.store(true, Ordering::Release);
                None
            } else {
                Some(name.to_owned())
            }
        },
    )?;
    assert_eq!(checked, sources[..2]);
    assert_eq!(winner, sources[1]);
    assert!(bad.next().is_none() && good.next().is_none());
    Ok(())
}

#[test]
fn cancellation_closes_live_catalog_sockets_even_during_verification() -> io::Result<()> {
    let sources = addresses();
    let offer = synthetic(Version::V2)?;
    let mut parts = steps("good", offer)?.into_iter();
    let catalog = parts.next().unwrap();
    let good = sources[0].clone();
    let (send, recv) = mpsc::channel();
    let round = Round::direct(deadline(CONNECT)?, move |name, _, _| {
        if name == good {
            return respond(catalog.clone());
        }
        let listener = listen()?;
        let socket = TcpStream::connect(listener.local_addr()?)?;
        send.send(listener.accept()?.0).map_err(io::Error::other)?;
        Ok(socket)
    });
    let cancel_probes = round.cancel_probes.clone();
    let stop = AtomicBool::new(false);
    let traffic = Traffic::default();
    let result = fetch_until(
        round,
        &sources,
        |name, _| {
            assert_eq!(name, sources[0]);
            respond(parts.next().unwrap())
        },
        |_| true,
        &stop,
        &traffic,
        |_, _, _| {
            let mut pending = Vec::new();
            for _ in 0..3 {
                let mut socket = recv.recv_timeout(REQUEST).unwrap();
                socket.set_read_timeout(Some(REQUEST)).unwrap();
                assert_eq!(
                    fixed::<7>(&mut socket).unwrap().to_vec(),
                    Version::V2.header(CATALOG)
                );
                pending.push(socket);
            }
            stop.store(true, Ordering::Release);
            cancel_probes.store(true, Ordering::Release);
            for mut socket in pending {
                assert_eq!(socket.read(&mut [0]).unwrap(), 0);
            }
            Some(())
        },
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    assert!(parts.next().is_none());
    Ok(())
}

#[test]
fn cancelled_round_cannot_feed_a_restart() -> io::Result<()> {
    let sources = addresses();
    let traffic = Traffic::default();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (send, recv) = mpsc::channel();
    let round = Round::direct(deadline(CONNECT)?, move |_, _, stop| {
        send.send(()).map_err(io::Error::other)?;
        let until = deadline(REQUEST)?;
        while !stop.load(Ordering::Acquire) {
            check(stop, until)?;
            thread::sleep(POLL);
        }
        Err(io::ErrorKind::ConnectionAborted.into())
    });
    thread::scope(|scope| {
        let attempt = scope.spawn(|| {
            fetch_until(
                round,
                &sources,
                |_, _| unreachable!(),
                |_| true,
                &cancelled,
                &traffic,
                |_, _, _| Some(()),
            )
        });
        for _ in 0..4 {
            recv.recv_timeout(REQUEST).unwrap();
        }
        cancelled.store(true, Ordering::Release);
        assert_eq!(
            attempt.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
    });
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let retry = Round::direct(deadline(REQUEST)?, move |_, _, _| {
        calls.fetch_add(1, Ordering::AcqRel);
        Err(io::ErrorKind::ConnectionRefused.into())
    });
    let failed = fetch_until(
        retry,
        &sources,
        |_, _| unreachable!(),
        |_| true,
        &AtomicBool::new(false),
        &traffic,
        |_, _, _| Some(()),
    );
    assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::ConnectionRefused);
    assert_eq!(count.load(Ordering::Acquire), 8);
    Ok(())
}

#[test]
#[ignore = "7 x 3s staged timeouts and two complete loopback proof transfers"]
fn gszkr_047_seven_slow_then_eighth_real_bundle() -> io::Result<()> {
    let pair = release()?;
    for parallel in [false, true] {
        sharing(&pair, RAW, |endpoint, _| {
            let sources = addresses();
            let active = Arc::new(AtomicUsize::new(0));
            let peak = Arc::new(AtomicUsize::new(0));
            let max = peak.clone();
            let good = sources[7].clone();
            let start = Instant::now();
            let end = start + ROUND;
            let dial = move |source: &str, within: Duration, stop: &AtomicBool| {
                let n = active.fetch_add(1, Ordering::AcqRel) + 1;
                max.fetch_max(n, Ordering::AcqRel);
                let result = if source == good {
                    local(&endpoint, within)
                } else {
                    let until = Instant::now() + Duration::from_secs(3);
                    while !stop.load(Ordering::Acquire) && Instant::now() < until {
                        thread::sleep(POLL);
                    }
                    Err(io::ErrorKind::TimedOut.into())
                };
                active.fetch_sub(1, Ordering::AcqRel);
                result
            };
            let round = if parallel {
                Round::direct(end, dial.clone())
            } else {
                Round::serial(end)
            };
            let stop = AtomicBool::new(false);
            let mut catalog = Duration::ZERO;
            let mut verify = Duration::ZERO;
            let traffic = Traffic::default();
            fetch_until(
                round,
                &sources,
                |s, t| dial(s, t, &stop),
                |_| {
                    catalog = start.elapsed();
                    true
                },
                &stop,
                &traffic,
                |source, candidate, _| {
                    assert_eq!(source, sources[7]);
                    let begin = Instant::now();
                    let result = client::authenticate(candidate, NOW).unwrap();
                    verify = begin.elapsed();
                    assert_eq!(result.0.export_bytes(), pair.export_bytes());
                    assert_eq!(result.1.raw(), RAW);
                    Some(())
                },
            )?;
            let elapsed = start.elapsed();
            let peak = peak.load(Ordering::Acquire);
            println!("GSZKR parallel={parallel} catalog={catalog:?} complete={elapsed:?} verify={verify:?} peak={peak} received={} sent={}", traffic.received(),traffic.sent());
            assert_eq!(peak, if parallel { 4 } else { 1 });
            assert!(elapsed < ROUND);
            if parallel {
                assert!(catalog >= Duration::from_secs(3) && catalog < Duration::from_secs(6));
            } else {
                assert!(catalog >= Duration::from_secs(21));
            }
            Ok(())
        })?;
    }
    Ok(())
}
