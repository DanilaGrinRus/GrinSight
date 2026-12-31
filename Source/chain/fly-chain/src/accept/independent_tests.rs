use super::*;
const UNIX: u64 = 1_800_000_000;
const TIP: Said = Said {
    height: 42,
    hash: [5; 32],
    total_difficulty: 100,
};
fn samples(now: Instant) -> [Stamp; 2] {
    [0, 4].map(|source| Stamp {
        source,
        date: UNIX,
        sent: now,
        got: now,
    })
}
fn no_api() -> Setup {
    Setup {
        sources: Vec::new(),
        asker: None,
        least_groups: usize::MAX,
        own: 0,
        own_refused: 0,
    }
}
fn history() -> History {
    History {
        blocks: VecDeque::from([Block {
            said: TIP,
            time: UNIX,
        }]),
    }
}
fn facts(history: &History, now: Instant) -> Facts<'_> {
    const PEERS: [IpAddr; 3] = [
        IpAddr::V4(std::net::Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V4(std::net::Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V4(std::net::Ipv4Addr::new(9, 9, 9, 9)),
    ];
    Facts {
        history,
        start: (42, UNIX),
        caught_up: true,
        peers: &PEERS,
        now,
        clock_ms: UNIX * 1000,
    }
}

#[test]
fn moving_anchor_trims_history_even_if_tip_did_not_move() {
    let block = |height| Block { said: Said { height, ..TIP }, time: UNIX };
    let mut h = History::default();
    h.refresh(40, 42, |_| None, |n| Some(block(n)));
    assert_eq!(h.recent().len(), 2);
    h.refresh(42, 42, |_| Some(TIP.hash), |_| None);
    assert!(h.recent().is_empty() && !h.holds(&block(41).said));
    assert_eq!(h.tip(), Some(block(42)));
    h.refresh(u64::MAX, u64::MAX, |_| None, |n| Some(block(n)));
    assert_eq!(h.tip(), Some(block(u64::MAX)));
    h.refresh(u64::MAX, u64::MAX, |_| Some(TIP.hash), |_| None);
    assert_eq!(h.tip(), Some(block(u64::MAX)));
}

#[test]
fn exact_fresh_witness_and_time_are_both_required() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = Accept::open(no_api(), dir.path());
    let h = history();
    let now = Instant::now();
    let mut f = facts(&h, now);
    a.witness = Witness::Matched(TIP);
    assert!(a.tend(&f).is_none());
    assert!(a.selected().is_none());
    assert!(a.observe_clock(&samples(now), "nts", now, f.clock_ms));
    assert!(a.tend(&f).is_none());
    assert_eq!(a.selected(), Some(TIP));
    let id = a.generation();
    assert!(id > 0 && a.peer_selected && !a.selected_exactly());
    assert!(a.tend(&f).is_none());
    assert_eq!(id, a.generation());
    for w in [
        Witness::Preparing,
        Witness::Waiting,
        Witness::Conflict,
        Witness::Insufficient,
        Witness::Matched(Said {
            hash: [7; 32],
            ..TIP
        }),
        Witness::Matched(Said {
            total_difficulty: 99,
            ..TIP
        }),
    ] {
        a.witness = w;
        a.tend(&f);
        assert!(a.selected().is_none());
    }
    a.witness = Witness::Matched(TIP);
    f.caught_up = false;
    a.tend(&f);
    assert!(a.selected().is_none());
    f.caught_up = true;
    f.peers = &[];
    a.tend(&f);
    assert!(a.selected().is_none());
    let mut f = facts(&h, now);
    f.clock_ms = f.clock_ms.saturating_add(400_000);
    a.tend(&f);
    assert!(a.selected().is_none() && a.clock_evidence().is_none());
    Ok(())
}

#[test]
fn a_wrong_clock_does_not_stop_the_wallet_when_three_operators_name_the_time() -> std::io::Result<()> {
    let now = Instant::now();
    let h = history();
    let right = facts(&h, now);
    let two = samples(now);
    let three: Vec<Stamp> = two.iter().copied().chain(two.first().map(|s| Stamp { source: 5, ..*s })).collect();
    for clock_ms in [right.clock_ms + 3 * 3_600_000, right.clock_ms - 3 * 3_600_000] {
        let dir = tempfile::tempdir()?;
        let mut a = Accept::open(no_api(), dir.path());
        a.witness = Witness::Matched(TIP);
        let f = Facts { clock_ms, ..facts(&h, now) };
        assert!(!a.observe_clock(&two, "nts", now, clock_ms));
        a.tend(&f);
        assert_eq!((a.selected(), a.time_trouble), (None, Some(Unconfirmed::Clock)));
        assert!(a.observe_clock(&three, "nts+https", now, clock_ms));
        a.tend(&f);
        assert_eq!(a.selected(), Some(TIP));
        assert!(a.confirmed_time(now, clock_ms).is_some_and(|time| time.abs_diff(UNIX) <= 2));
        assert!(a.clock_evidence().is_some_and(|time| time.corrected(clock_ms).abs_diff(right.clock_ms) <= 2000));
        // a later round of two that name the same time takes nothing away,
        // one of two that name another does
        let other = two.map(|s| Stamp { date: s.date + 600, ..s });
        assert!(!a.observe_clock(&two, "nts", now, clock_ms));
        a.tend(&f);
        assert_eq!(a.selected(), Some(TIP));
        assert!(!a.observe_clock(&other, "nts", now, clock_ms));
        a.tend(&f);
        assert!(a.selected().is_none() && a.clock_evidence().is_none());
        assert!(a.observe_clock(&three, "nts+https", now, clock_ms));
        // the owner sets the clock: what was confirmed is asked for anew
        a.tend(&facts(&h, now));
        assert!(a.selected().is_none() && a.clock_evidence().is_none());
        assert!(a.observe_clock(&two, "nts", now, right.clock_ms));
        a.tend(&facts(&h, now));
        assert_eq!(a.selected(), Some(TIP));
    }
    Ok(())
}

/// Three operators name a time a year ahead of a clock that is right. What
/// they said holds while they say it; it does not close the wallet for a year.
#[test]
fn one_false_time_of_three_operators_is_not_kept_for_good() -> std::io::Result<()> {
    let now = Instant::now();
    let h = history();
    let f = facts(&h, now);
    let dir = tempfile::tempdir()?;
    let mut a = Accept::open(no_api(), dir.path());
    a.witness = Witness::Matched(TIP);
    let honest = samples(now);
    let ahead: Vec<Stamp> = [0, 4, 5].map(|source| Stamp { source, date: UNIX + 365 * 86_400, sent: now, got: now }).to_vec();
    assert!(a.observe_clock(&ahead, "nts+https", now, f.clock_ms));
    a.tend(&f);
    assert!(a.observe_clock(&honest, "nts", now, f.clock_ms));
    a.tend(&f);
    assert_eq!(a.selected(), Some(TIP));
    drop(a);
    let mut a = Accept::open(no_api(), dir.path());
    a.witness = Witness::Matched(TIP);
    assert!(a.observe_clock(&honest, "nts", now, f.clock_ms), "after a restart too");
    a.tend(&f);
    assert_eq!(a.selected(), Some(TIP));
    Ok(())
}

#[test]
fn time_floor_survives_restart_and_corrupt_memory_fails_closed() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let now = Instant::now();
    let h = history();
    let f = facts(&h, now);
    let mut a = Accept::open(no_api(), dir.path());
    assert!(a.observe_clock(&samples(now), "https", now, f.clock_ms));
    drop(a);
    let mut a = Accept::open(no_api(), dir.path());
    a.witness = Witness::Matched(TIP);
    a.tend(&f);
    assert!(a.selected().is_none());
    let early = samples(now).map(|s| Stamp {
        date: UNIX - 60,
        ..s
    });
    assert!(!a.observe_clock(&early, "nts", now, f.clock_ms));
    assert_eq!(a.time_trouble, Some(Unconfirmed::Before));
    assert!(a.observe_clock(&samples(now), "https", now, f.clock_ms));
    a.tend(&f);
    assert_eq!(a.selected(), Some(TIP));
    drop(a);
    std::fs::write(dir.path().join(MEMORY_FILE), b"broken")?;
    let mut a = Accept::open(no_api(), dir.path());
    a.witness = Witness::Matched(TIP);
    assert!(!a.observe_clock(&samples(now), "nts", now, f.clock_ms));
    a.tend(&f);
    assert!(matches!(a.why, Some(Why::Memory(_))));
    assert!(a.selected().is_none());
    Ok(())
}

#[test]
fn reserve_waits_for_failure_and_cannot_override_conflicting_time() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let now = Instant::now();
    let h = history();
    let f = facts(&h, now);
    let mut a = Accept::open(
        Setup::listed(fly_chain_headers::Net::Main, dir.path()),
        dir.path(),
    );
    a.witness = Witness::Matched(TIP);
    assert!(a.tend(&f).is_none());
    a.tried_clock = true;
    let mut bad = samples(now);
    if let Some(b) = bad.last_mut() {
        b.date = b.date.saturating_add(60);
    }
    assert!(!a.observe_clock(&bad, "https", now, f.clock_ms));
    assert!(a.tend(&f).is_none() && a.selected().is_none());
    assert!(a.observe_clock(&samples(now), "nts", now, f.clock_ms));
    assert!(a.tend(&f).is_none() && a.peer_selected);
    a.witness = Witness::Insufficient;
    assert!(a.tend(&f).is_some());
    assert!(a.selected().is_none());
    let mut b = Accept::open(
        Setup::listed(fly_chain_headers::Net::Main, dir.path()),
        dir.path(),
    );
    b.witness = Witness::Matched(TIP);
    b.tried_clock = true;
    // Missing time alone must not contact a Grin API for a healthy peer quorum.
    assert!(b.tend(&f).is_none() && b.selected().is_none());
    b.witness = Witness::Insufficient;
    assert!(b.tend(&f).is_some());
    Ok(())
}

#[test]
fn interrupted_independent_clock_write_retries_without_reopening() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = Accept::open(no_api(), dir.path());
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    a.witness = Witness::Matched(TIP);
    let obstacle = dir.path().join(format!("{MEMORY_FILE}.new"));
    std::fs::create_dir(&obstacle)?;
    assert!(!a.observe_clock(&samples(now), "nts", now, f.clock_ms));
    a.tend(&f);
    assert_eq!(a.why, Some(Why::Memory(Damaged::Write)));
    assert!(a.selected().is_none() && a.clock_evidence().is_none() && a.memory.is_ok());
    std::fs::remove_dir(&obstacle)?;
    a.tend(&f);
    assert_eq!(a.selected(), Some(TIP));
    assert_eq!(a.independent_source, Some("nts"));
    assert!(a.pending_time.is_none());
    assert!(Memory::open(&dir.path().join(MEMORY_FILE)).is_ok_and(|m| m.floor_ms() > 0));
    Ok(())
}

#[test]
fn clock_drift_invalidates_a_pending_write() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = Accept::open(no_api(), dir.path());
    let h = history();
    let now = Instant::now();
    let mut f = facts(&h, now);
    a.witness = Witness::Matched(TIP);
    let obstacle = dir.path().join(format!("{MEMORY_FILE}.new"));
    std::fs::create_dir(&obstacle)?;
    assert!(!a.observe_clock(&samples(now), "https", now, f.clock_ms));
    std::fs::remove_dir(&obstacle)?;
    f.clock_ms = f.clock_ms.saturating_add(400_000);
    a.tend(&f);
    assert!(a.pending_time.is_none() && a.clock_evidence().is_none() && a.selected().is_none());
    assert!(!dir.path().join(MEMORY_FILE).exists());
    Ok(())
}

#[test]
fn slow_peers_keep_priority_until_the_stall_deadline() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    let mut a = Accept::open(Setup::listed(fly_chain_headers::Net::Test, dir.path()), dir.path());
    assert!(a.observe_clock(&samples(now), "https", now, f.clock_ms));
    a.witness = Witness::Waiting;
    for sec in [0, 2, 59] {
        assert!(a.tend(&Facts { now: now + Duration::from_secs(sec), ..f }).is_none());
        assert!(a.selected().is_none());
    }
    let timeout = Facts { now: now + Duration::from_secs(60), ..f };
    assert!(a.tend(&timeout).is_some());
    assert!(a.tend(&timeout).is_none());
    assert!(a.selected().is_none());
    Ok(())
}

#[test]
fn waiting_without_a_control_peer_does_not_start_the_timeout() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    let mut a = Accept::open(Setup::listed(fly_chain_headers::Net::Test, dir.path()), dir.path());
    a.witness = Witness::Waiting;
    a.tried_clock = true;
    assert!(a.tend(&Facts { caught_up: false, ..f }).is_none());
    assert!(a.tend(&Facts { now: now + Duration::from_secs(90), ..f }).is_none());
    assert!(a.selected().is_none());
    Ok(())
}

#[test]
fn local_replay_does_not_use_the_peer_timeout() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    let mut a = Accept::open(Setup::listed(fly_chain_headers::Net::Test, dir.path()), dir.path());
    a.witness = Witness::Preparing;
    a.tried_clock = true;
    for sec in [0, 60, 300] {
        assert!(a.tend(&Facts { now: now + Duration::from_secs(sec), ..f }).is_none());
        assert!(a.waiting_since.is_none() && a.selected().is_none());
    }
    a.witness = Witness::Waiting;
    assert!(a.tend(&Facts { now: now + Duration::from_secs(301), ..f }).is_none());
    assert!(a.tend(&Facts { now: now + Duration::from_secs(361), ..f }).is_some());
    Ok(())
}

#[test]
fn peer_confirmation_can_precede_reserve_api_but_later_claims_still_block() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    let mut a = Accept::open(Setup::listed(fly_chain_headers::Net::Main, dir.path()), dir.path());
    a.witness = Witness::Insufficient;
    assert!(a.observe_clock(&samples(now), "https", now, f.clock_ms));
    assert!(a.tend(&f).is_some());
    let id = a.generation();
    assert!(a.selected().is_none());
    a.witness = Witness::Matched(TIP);
    assert!(a.tend(&f).is_none());
    assert_eq!(a.selected(), Some(TIP));
    assert!(a.peer_selected && a.round.is_some());
    let newer = Said { height: 43, hash: [6; 32], total_difficulty: 101 };
    a.took(&Surveyed {
        id, verdict: Verdict::Ahead, claims: vec![("example.org".into(), newer)],
        confirms: Vec::new(), stamps: Vec::new(), late: false, over: true,
    }, &f);
    assert!(a.selected().is_none());
    a.tend(&f);
    assert!(a.selected().is_none() && matches!(a.why, Some(Why::Claim(_))));
    Ok(())
}

/// The word that a claim is taken back cannot be written once: the claim still
/// blocks, and the next answer takes it back without a restart.
#[test]
fn a_withdrawal_that_was_not_written_is_repeated() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    let mut a = Accept::open(Setup::listed(fly_chain_headers::Net::Main, dir.path()), dir.path());
    a.witness = Witness::Insufficient;
    assert!(a.observe_clock(&samples(now), "https", now, f.clock_ms));
    assert!(a.tend(&f).is_some());
    let id = a.generation();
    let bounds = a.time.and_then(|time| time.at(now, f.clock_ms));
    let noted = a.memory.as_mut().is_ok_and(|memory| memory.change_claims(|claims| { claims.note("example.org", TIP, bounds); }).is_ok());
    assert!(noted && a.memory.as_ref().is_ok_and(|memory| memory.claims().blocks()));
    let said = || Surveyed {
        id, verdict: Verdict::Ahead, claims: Vec::new(),
        confirms: vec!["example.org".into()], stamps: Vec::new(), late: false, over: false,
    };
    let obstacle = dir.path().join(format!("{MEMORY_FILE}.new"));
    std::fs::create_dir(&obstacle)?;
    a.took(&said(), &f);
    assert!(a.selected().is_none() && a.memory.as_ref().is_ok_and(|memory| memory.claims().blocks()));
    std::fs::remove_dir(&obstacle)?;
    a.took(&said(), &f);
    assert!(a.memory.as_ref().is_ok_and(|memory| !memory.claims().blocks()));
    Ok(())
}

#[test]
fn a_stored_future_tip_waits_even_with_a_previous_quorum() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut a = Accept::open(no_api(), dir.path());
    let now = Instant::now();
    let mut h = history();
    h.blocks.front_mut().unwrap().time += 600;
    a.witness = Witness::Matched(TIP);
    a.confirmed = Some(TIP);
    assert!(a.observe_clock(&samples(now), "nts", now, UNIX * 1000));
    a.tend(&facts(&h, now));
    assert!(a.selected().is_none());
    assert!(matches!(a.why, Some(Why::FutureTip)));
    Ok(())
}
