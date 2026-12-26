//! Exercise the rollback half of a reorg with authenticated Mainnet prefixes.
//! No fabricated headers, changes to PoW, or edits to the live test database.
use super::*;
use std::{env, fs, path::PathBuf};
use tempfile::tempdir;

const NOW: u64 = 2_000_000_000;

fn advance(chain: &mut HeaderChain, mut data: &[u8], height: u64) {
    let mut batch = Vec::new();
    while chain.tip().height < height {
        let n = usize::from(u16::from_be_bytes(data[..2].try_into().unwrap()));
        let (raw, rest) = data[2..].split_at(n);
        data = rest;
        let h = fly_chain_headers::read_header(raw).unwrap();
        if h.height <= chain.tip().height {
            continue;
        }
        let last = h.height == height;
        batch.push(h);
        if last || batch.len() == 128 {
            let expected = batch.last().unwrap().height;
            chain.offer(&batch, NOW).unwrap();
            assert_eq!(chain.tip().height, expected);
            batch.clear();
        }
    }
    assert_eq!(chain.tip().height, height);
}

pub(super) fn check(snap: &Snapshot, p: &Candidate, proofs: &[Proofs], verified: &Value) {
    let kit = PathBuf::from(env::var_os("GSZKR_047_KIT").unwrap());
    let point = fs::read(kit.join("points/4149868/GrinSight-Mainnet-4149868.gsz")).unwrap();
    let dir = tempdir().unwrap();
    let mut store = gpu_point::store::Store::open(dir.path()).unwrap();
    store.install_at(&point, NOW).unwrap();
    let anchor = store.into_anchor(NOW).unwrap();
    let record = anchor.verified_start_record().unwrap();

    // The kit ends at A. A stream from gszkr_compare adds a rollback above A.
    let m4 = env::var_os("GSZKR_047_M4").map(PathBuf::from);
    let raw = fs::read(
        m4.clone()
            .unwrap_or_else(|| kit.join("m6-study/to-archive.bin")),
    )
    .unwrap();
    let a = snap.0.header.height;
    let r = p.tip.height;
    let top = a + if m4.is_some() { 2 } else { 0 };
    let full = tempdir().unwrap();
    let shorter = tempdir().unwrap();
    let open = |d: &Path| HeaderChain::open(d, Net::Main, &record).unwrap().0;
    let mut chain = open(full.path());
    let mut prefix = open(shorter.path());
    advance(&mut chain, &raw, top);
    let home = tempdir().unwrap();
    let mut ranges = Ranges::open(home.path());
    ranges.staged = Some(p.clone());
    let mut old = Old::for_profile(home.path());
    let mut follow = Follow::open(home.path(), snap.0.clone(), &chain).unwrap();
    let start = |f: &Follow| {
        let mut run = Run::start(home.path(), snap.clone(), p, &chain, f).unwrap();
        run.unread.clear();
        run.result = Some(verified.clone());
        run
    };
    let stage = |ranges: &Ranges, selected: &HeaderChain, f: &Follow| {
        ranges.local_report(selected, Some(f))["stage"].clone()
    };

    for h in [r - 1, a - 1] {
        advance(&mut prefix, &raw, h);
        ranges.local.run = Some(start(&follow));
        assert_eq!(stage(&ranges, &chain, &follow), "verified");
        assert_eq!(stage(&ranges, &prefix, &follow), "inactive");
        ranges.local_tick(&prefix, &follow, None, &mut old);
        assert!(ranges.local.run.is_none());
        assert!(Run::start(home.path(), snap.clone(), p, &prefix, &follow).is_err());
    }
    advance(&mut prefix, &raw, top.saturating_sub(1).max(a));
    ranges.local.run = Some(start(&follow));
    assert_eq!(stage(&ranges, &prefix, &follow), "verified");
    ranges.local_tick(&prefix, &follow, None, &mut old);
    assert_eq!(stage(&ranges, &prefix, &follow), "verified");
    assert!(ranges.bound.is_none());

    // Even for the same A, a reopened block store has a new generation.
    let old_generation = follow.generation();
    drop(follow);
    follow = Follow::open(home.path(), snap.0.clone(), &chain).unwrap();
    assert_ne!(follow.generation(), old_generation);
    assert_eq!(stage(&ranges, &chain, &follow), "inactive");
    ranges.local_tick(&chain, &follow, None, &mut old);
    assert!(ranges.local.run.is_none());
    for policy in [Policy::Native, Policy::Required, Policy::Damaged] {
        ranges.policy = policy;
        ranges.local.run = Some(start(&follow));
        assert_eq!(stage(&ranges, &chain, &follow), "inactive");
        ranges.local_tick(&chain, &follow, None, &mut old);
        assert!(ranges.local.run.is_none());
    }
    // Repeat the actual worker and cache checks after returning to Optional.
    ranges.policy = Policy::Optional;
    let mut retry = Run::start(home.path(), snap.clone(), p, &chain, &follow).unwrap();
    for proof in proofs {
        let raw = ser_vec(proof, ProtocolVersion::local()).unwrap();
        retry
            .cache
            .save(snap.0.header.hash(), proof.id(), &raw)
            .unwrap();
    }
    retry.reuse(&mut old);
    assert!(retry.todo.is_empty());
    ranges.local.run = Some(retry);
    ranges.local_tick(&chain, &follow, None, &mut old);
    let worker = ranges.local.run.as_ref().unwrap().worker.as_ref().unwrap();
    let deadline = Instant::now() + std::time::Duration::from_secs(180);
    while !worker.is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    ranges.local_tick(&chain, &follow, None, &mut old);
    assert_eq!(
        ranges.local_report(&chain, Some(&follow))["output_set"],
        verified["output_set"]
    );
    assert_eq!(stage(&ranges, &chain, &follow), "verified");
    assert!(ranges.bound.is_none());
    println!("M6 rollback prefixes R-1 and A-1 invalidated, valid through {}, generation and policy rechecked", prefix.tip().height);
}
