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
fn first_tip_race_requires_a_real_round_and_does_not_wait_for_api() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    let mut a = Accept::open(Setup::listed(fly_chain_headers::Net::Test, dir.path()), dir.path());
    let slow = Witness::CheckingSince(now - Duration::from_secs(2));
    a.witness = slow;
    assert!(a.observe_clock(&samples(now), "nts", now, f.clock_ms));
    assert!(a.tend(&f).is_none()); // default remains P2P first
    a.race_first_tip = true;
    for witness in [Witness::Waiting, Witness::CheckingSince(now - Duration::from_millis(1999)), Witness::Conflict] {
        a.witness = witness;
        assert!(a.tend(&f).is_none() && a.selected().is_none());
    }
    a.witness = slow;
    assert!(a.tend(&Facts { caught_up: false, ..f }).is_none());
    assert!(a.tend(&f).is_some());
    assert!(!a.race_first_tip && a.selected().is_none());
    assert!(a.tend(&f).is_none());
    a.witness = Witness::Matched(TIP);
    assert!(a.tend(&f).is_none());
    assert!(a.peer_selected && a.round.is_some());
    assert_eq!(a.selected(), Some(TIP));
    Ok(())
}

#[test]
fn startup_race_respects_no_api_time_and_a_fast_peer_quorum() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let h = history();
    let now = Instant::now();
    let f = facts(&h, now);
    for setup in [no_api(), Setup::listed(fly_chain_headers::Net::Test, dir.path())] {
        let mut a = Accept::open(setup, dir.path());
        a.race_first_tip = true;
        a.witness = Witness::CheckingSince(now - Duration::from_secs(3));
        assert!(a.tend(&f).is_none() && a.selected().is_none());
        assert!(a.observe_clock(&samples(now), "https", now, f.clock_ms));
        if !a.api_enabled() {
            assert!(a.tend(&f).is_none() && a.selected().is_none());
        }
        a.witness = Witness::Matched(TIP);
        assert!(a.tend(&f).is_none() && a.peer_selected && !a.race_first_tip);
        a.witness = Witness::CheckingSince(now - Duration::from_secs(3));
        assert!(a.tend(&f).is_none());
    }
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
