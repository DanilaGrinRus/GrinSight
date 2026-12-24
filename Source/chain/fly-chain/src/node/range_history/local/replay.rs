//! Exercise the actual request, admission, restart and wallet-cache paths.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use fly_chain_state::advance::Live;
use grin_core::core::OutputIdentifier;

mod branch;

pub(in crate::node::range_history) fn check(
    state: &State,
    p: &Candidate,
    r: &BlockHeader,
    wide: &[Segment<OutputIdentifier>],
    proofs: &[Proofs],
    early: &Proofs,
) {
    let root = tempfile::tempdir().unwrap();
    let hash = state.header.hash();
    let bitmap = Arc::new(state.bitmap.as_bitmap().unwrap());
    let snap = Arc::new((
        state.clone(),
        ArchiveTail {
            outputs: wide.to_vec(),
            proof: proofs.last().cloned(),
        },
    ));
    let make = || Run {
        snapshot: snap.clone(),
        bitmap: bitmap.clone(),
        r: r.clone(),
        generation: 1,
        digest: Sha256::digest(p.raw()).into(),
        schedule: Schedule::new(),
        cache: Cache::new(&root.path().join("local-m6-v1")),
        unread: ids(r.output_mmr_count(), state.header.output_mmr_count()).unwrap(),
        todo: VecDeque::new(),
        received: BTreeMap::new(),
        worker: None,
        result: None,
        error: None,
        started: Instant::now(),
        reused: 0,
        control: None,
        gap: None,
        suffix: None,
    };
    let mut old = Old::for_profile(root.path());
    let mut run = make();
    run.reuse(&mut old);
    assert_eq!((run.reused, run.todo.len()), (1, 1));
    let mut local = Local {
        run: Some(run),
        ..Local::default()
    };
    let a = SocketAddr::from(([127, 0, 0, 1], 10001));
    let b = SocketAddr::from(([127, 0, 0, 1], 10002));
    let now = Instant::now();
    let id = proofs[0].id();
    assert_eq!(local.plan(now, &[a]), [(a, hash, id)]);
    assert!(!local.arrived(b, hash, &proofs[0], &mut old));
    assert!(!local.arrived(a, r.hash(), &proofs[0], &mut old));
    let (k, hp, hs, lp, mut leaves, pr) = proofs[0].clone().parts();
    leaves[0].proof[0] ^= 1;
    let bad = Segment::from_parts(k, hp, hs, lp, leaves, pr);
    assert!(local.arrived(a, hash, &bad, &mut old));
    assert!(local.needs_segments());
    assert_eq!(
        local.plan(now + std::time::Duration::from_secs(1), &[a, b]),
        [(b, hash, id)]
    );
    assert!(local.arrived(b, hash, &proofs[0], &mut old));
    assert!(!local.needs_segments());
    local.cancel("m6_generation");
    assert!(!local.arrived(b, hash, &proofs[0], &mut old));
    let mut restored = make();
    restored.reuse(&mut old);
    assert_eq!((restored.reused, restored.todo.len()), (2, 0));
    let recovered = restored.received.into_values().collect::<Vec<_>>();
    let verified = extend::verify(p, r, state, wide, &recovered).unwrap();
    assert_eq!(verified["live_a"], 354998);
    branch::check(&snap, p, &recovered, &verified);
    restored.cache.save(hash, id, b"interrupted").unwrap();
    let mut damaged = make();
    damaged.reuse(&mut old);
    assert_eq!(damaged.todo, [id]);
    assert_eq!(
        control::verify_segment(state, &bitmap, early.clone()),
        Ok(50)
    );
    // The local result never replaces the proofs handed to old-coin recovery.
    let live = Live::new(state.clone()).unwrap();
    old.serve_at(&state.header, &live);
    old.offer_proof(
        hash,
        early.id(),
        &ser_vec(early, ProtocolVersion::local()).unwrap(),
    );
    let first = old.ask(0, None, Instant::now(), &live).unwrap();
    assert_eq!(first.outputs.len(), 50);
    assert_eq!(first.outputs.iter().filter(|f| f.coinbase).count(), 34);
    assert_eq!(first.outputs[0].pos, 0);
    assert!(native::verify(&first.outputs));
    println!("R={} donor switched, late reply ignored, restart reverified, incomplete cache retried, early wallet handoff 50/34/0",r.height);
}
#[test]
fn intervals() {
    assert_eq!(ids(2048, 2048).unwrap().len(), 0);
    assert_eq!(ids(2048, 4096).unwrap(), [Id { height: 11, idx: 1 }]);
    assert_eq!(ids(2047, 4097).unwrap().len(), 3);
    assert_eq!(ids(0, MAX_TAIL).unwrap().len(), 176);
    assert_eq!(ids(1, MAX_TAIL + 1).unwrap().len(), 177);
    assert_eq!(ids(0, MAX_TAIL + 1), Err("m6_tail_unavailable"));
    assert!(ids(2, 1).is_err());
}
