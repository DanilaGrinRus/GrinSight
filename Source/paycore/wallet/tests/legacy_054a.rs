//! Additional independent synthetic legacy regression set supplied for GS-01.
//! Offline only. Test inputs are deterministic synthetic fixtures, never fund these keys.
use fly_paycore_keys::{path::KeyPath, scan::OutputRewinder};
use fly_paycore_store::{
    sim::{Sim, SimDir, SimGuard},
    Identity, RootKey,
};
use fly_paycore_wallet::{Advance, Core, OldPiece, SendStatus};
use grin_core::{
    consensus::{COINBASE_MATURITY as WAIT, HARD_FORK_INTERVAL as FORK},
    core::{
        transaction::{CommitWrapper, Weighting},
        Transaction,
    },
    global::{self, ChainTypes},
    libtx::proof::{self, LegacyProofBuilder, ProofBuilder},
    ser,
};
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use grin_util::secp::pedersen::{Commitment, RangeProof};
type Wallet = Core<SimDir, SimGuard, ExtKeychain>;
type Item = (Commitment, RangeProof, u64, bool);
const G: u64 = 1_000_000_000;
const A: u64 = 4_146_480;
fn main_rules() {
    global::set_local_chain_type(ChainTypes::Mainnet);
    global::set_local_nrd_enabled(false);
    assert_eq!(FORK, 262080);
    assert_eq!(WAIT, 1440);
}

#[test]
fn archive_coinbase_maturity_and_rollback() {
    main_rules();
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    let old = output(1, 1001, 60 * G, 1, true, true);
    w.old_search_start().unwrap();
    w.chain_reanchor(A, [4; 32]).unwrap();
    let piece = OldPiece {
        piece: 0,
        last: true,
        pieces: 1,
        before: A,
        at: (A, [4; 32]),
        outputs: vec![old],
        bare: None,
    };
    assert_eq!(w.old_apply(&piece).unwrap(), 1);
    assert_eq!((w.balance().spendable, w.balance().immature), (0, 60 * G));
    // These are empty wallet events, not mining, work proofs or live blocks.
    let advance = |i: u64| {
        let mut hash = [9; 32];
        hash[..8].copy_from_slice(&i.to_be_bytes());
        Advance {
            height: A + i,
            hash,
            ..Advance::default()
        }
    };
    for i in 1..WAIT {
        w.chain_advance(&advance(i)).unwrap();
    }
    assert_eq!(w.balance().immature, 60 * G);
    assert!(w.send_prepare(G, 0).is_err());
    w.chain_advance(&advance(WAIT)).unwrap();
    assert_eq!((w.balance().spendable, w.balance().immature), (60 * G, 0));
    w.chain_rollback(A + WAIT - 1).unwrap();
    assert_eq!((w.balance().spendable, w.balance().immature), (0, 60 * G));
    drop(w);
    let mut w = wallet(&sim, true, 1);
    w.chain_advance(&advance(WAIT)).unwrap();
    assert_eq!(w.balance().spendable, 60 * G);
    println!("Legacy coinbase locked at archive+1439, available at +1440, locked on rollback, available after restart and replay.");
}
fn keys(i: u8) -> ExtKeychain {
    ExtKeychain::from_seed(&[i; 32], false).unwrap()
}
fn wallet(sim: &Sim, reopen: bool, i: u8) -> Wallet {
    let identity = Identity {
        network: 1,
        genesis: [7; 32],
        instance: [i; 16],
    };
    let root = RootKey::new([99; 32]);
    if reopen {
        Core::open(sim.dir(), sim.guard(), &root, identity, keys(i), WAIT)
            .unwrap()
            .0
    } else {
        Core::create(sim.dir(), sim.guard(), &root, identity, keys(i), 0, WAIT).unwrap()
    }
}
fn output(i: u8, idx: u32, value: u64, pos: u64, legacy: bool, cb: bool) -> Item {
    let k = keys(i);
    let key = KeyPath::Legacy {
        account: 0,
        index: idx,
    }
    .to_identifier();
    let switch = SwitchCommitmentType::Regular;
    let c = k.commit(value, &key, switch).unwrap();
    let p = if legacy {
        proof::create(
            &k,
            &LegacyProofBuilder::new(&k),
            value,
            &key,
            switch,
            c,
            None,
        )
    } else {
        proof::create(&k, &ProofBuilder::new(&k), value, &key, switch, c, None)
    }
    .unwrap();
    proof::verify(k.secp(), c, p, None).unwrap();
    (c, p, pos, cb)
}
fn piece(at: (u64, [u8; 32]), idx: u64, items: Vec<Item>) -> OldPiece {
    OldPiece {
        piece: idx,
        pieces: 2,
        last: idx == 1,
        before: A,
        at,
        outputs: items,
        bare: None,
    }
}
#[test]
fn legacy_unknown_height_and_both_sides_of_fork() {
    main_rules();
    let (c, p, _, _) = output(1, 317, 7 * G, 1, true, false);
    let k = keys(1);
    for birth in [None, Some((1, 1)), Some((1, FORK - 1)), Some((1, FORK))] {
        let f = OutputRewinder::new(&k, birth)
            .rewind(c, p)
            .unwrap()
            .unwrap();
        assert_eq!(f.amount, 7 * G);
        assert_eq!(
            f.key_id,
            KeyPath::Legacy {
                account: 0,
                index: 317
            }
            .to_identifier()
        );
    }
    assert!(OutputRewinder::new(&keys(2), None)
        .rewind(c, p)
        .unwrap()
        .is_none());
    assert!(OutputRewinder::new(&k, Some((1, A)))
        .rewind(c, p)
        .unwrap()
        .is_none());
    let foreign = output(2, 317, 7 * G, 2, true, false);
    assert!(proof::verify(k.secp(), c, foreign.1, None).is_err());
    assert!(OutputRewinder::new(&k, None)
        .rewind(c, foreign.1)
        .unwrap()
        .is_none());
    println!("Both legacy and unknown-height paths checked. Substituting the late archive height would miss this coin.");
}
#[test]
fn restored_pre_fork_coin_is_spendable_after_restart() {
    main_rules();
    let old = output(1, 317, 7 * G, 1, true, false);
    let foreign = output(2, 317, 7 * G, 3, true, false);
    let new = output(1, 456, 2 * G, 4900, false, false);
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    w.old_search_start().unwrap();
    let at = (A, [4; 32]);
    w.chain_reanchor(at.0, at.1).unwrap();
    let first = piece(at, 0, vec![old, foreign]);
    let second = piece(at, 1, vec![new]);
    let mut bare = piece(at, 0, vec![]);
    bare.bare = Some(vec![(old.0 .0, 1)]);
    assert!(w.old_apply(&bare).is_err());
    assert!(w.old_apply(&second).is_err());
    let mut wrong = first.clone();
    wrong.at.1[0] ^= 1;
    assert!(w.old_apply(&wrong).is_err());
    assert_eq!(w.old_apply(&first).unwrap(), 1);
    assert!(w.old_apply(&first).is_err());
    assert!(w.old_search_running());
    assert!(!w.standard_keys_settle().unwrap());
    drop(w);
    let mut w = wallet(&sim, true, 1);
    assert_eq!(w.old_search().unwrap().next, Some(1));
    assert_eq!(w.old_apply(&second).unwrap(), 1);
    assert!(!w.old_search_running());
    assert!(w.standard_keys_settle().unwrap());
    assert_eq!(w.balance().spendable, 9 * G);
    assert!(w.unspent().contains(&(old.0 .0, 7 * G)));
    drop(w);
    let mut w = wallet(&sim, true, 1);
    let (prep, amount, fee, n) = w.collect_prepare(Some(vec![old.0 .0]), false, 100).unwrap();
    assert_eq!((amount + fee, n), (7 * G, 1));
    let reply = w.receive_draft(&prep.s1, None).unwrap();
    w.send_hold_reply(&prep.op, &reply).unwrap();
    let txdata = w
        .send_finalize_held_if_current(&prep.op, w.tip(), || true)
        .unwrap();
    let tx: Transaction = ser::deserialize(
        &mut &txdata.tx[..],
        ser::ProtocolVersion::local(),
        ser::DeserializationMode::default(),
    )
    .unwrap();
    tx.validate(Weighting::AsTransaction).unwrap();
    let inp: Vec<CommitWrapper> = tx.inputs().into();
    assert_eq!(inp.len(), 1);
    assert_eq!(inp[0].commitment(), old.0);
    assert_eq!(w.balance().reserved, 7 * G);
    drop(w);
    let mut w = wallet(&sim, true, 1);
    w.old_search_start().unwrap();
    w.old_apply(&first).unwrap();
    w.old_apply(&second).unwrap();
    assert_eq!(
        (w.balance().reserved, w.balance().spendable),
        (7 * G, 2 * G)
    );
    let next = Advance {
        height: A + 1,
        hash: [5; 32],
        inputs: vec![old.0],
        kernels: tx.kernels().iter().map(|k| k.excess).collect(),
        outputs: tx
            .outputs()
            .iter()
            .enumerate()
            .map(|(i, o)| (o.commitment(), o.proof(), 6000 + i as u64, false))
            .collect(),
        ..Advance::default()
    };
    w.chain_advance(&next).unwrap();
    assert_eq!(w.send_status(&prep.op), Some(SendStatus::Confirmed));
    assert_eq!(w.balance().spendable, 9 * G - fee);
    assert!(!w.unspent().iter().any(|(c, _)| *c == old.0 .0));
    w.chain_rollback(A).unwrap();
    assert!(w.unspent().contains(&(old.0 .0, 7 * G)));
    assert_eq!(w.balance().reserved, 7 * G);
    w.chain_advance(&next).unwrap();
    assert_eq!(w.balance().spendable, 9 * G - fee);
    println!("Restored 7 legacy + 2 modern GRIN. Spent exactly the legacy input, tx validated, fee {fee} nanogrin. Reservations, rollback and replay OK.");
}

#[test]
fn non_default_account_large_gap_before_fork() {
    main_rules();
    let other = keys(1);
    let path = KeyPath::Legacy {
        account: 7,
        index: 1_000_003,
    }
    .to_identifier();
    let ty = SwitchCommitmentType::Regular;
    let c = other.commit(5 * G, &path, ty).unwrap();
    let rp = proof::create(
        &other,
        &LegacyProofBuilder::new(&other),
        5 * G,
        &path,
        ty,
        c,
        None,
    )
    .unwrap();
    proof::verify(other.secp(), c, rp, None).unwrap();
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    w.old_search_start().unwrap();
    w.chain_reanchor(A, [1; 32]).unwrap();
    let p = OldPiece {
        piece: 0,
        last: true,
        pieces: 1,
        before: A,
        at: (A, [1; 32]),
        outputs: vec![(c, rp, 1, false)],
        bare: None,
    };
    assert_eq!(w.old_apply(&p).unwrap(), 1);
    assert!(w.standard_keys_settle().unwrap());
    drop(w);
    let mut w = wallet(&sim, true, 1);
    assert_eq!(w.balance().spendable, 5 * G);
    let (prep, amount, fee, n) = w.collect_prepare(Some(vec![c.0]), false, 100).unwrap();
    assert_eq!((amount + fee, n), (5 * G, 1));
    let reply = w.receive_draft(&prep.s1, None).unwrap();
    w.send_hold_reply(&prep.op, &reply).unwrap();
    let txdata = w
        .send_finalize_held_if_current(&prep.op, w.tip(), || true)
        .unwrap();
    let tx: Transaction = ser::deserialize(
        &mut &txdata.tx[..],
        ser::ProtocolVersion::local(),
        ser::DeserializationMode::default(),
    )
    .unwrap();
    tx.validate(Weighting::AsTransaction).unwrap();
    let inputs: Vec<CommitWrapper> = tx.inputs().into();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].commitment(), c);
    println!(
        "Recovered and signed m/7/0/1000003 with no prior account or intermediate keys in journal."
    );
}

#[test]
fn gs11_archive_moves_preserve_pre_fork_coins_across_interrupted_restores() {
    main_rules();
    let legacy = output(1, 317, 7 * G, 1, true, false);
    let modern = output(1, 456, 2 * G, 4900, false, false);
    let foreign = output(2, 317, 7 * G, 3, true, false);
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    // Only the wallet boundary is simulated. Both proof formats are real.
    for (i, height) in [4_119_840, 4_129_920, 4_140_000, 4_147_920]
        .into_iter()
        .enumerate()
    {
        let at = (height, [i as u8 + 1; 32]);
        w.old_search_start().unwrap();
        w.chain_reanchor(at.0, at.1).unwrap();
        let mut head = piece(at, 0, vec![legacy, foreign]);
        let mut tail = piece(at, 1, vec![modern]);
        head.before = height;
        tail.before = height;
        w.old_apply(&head).unwrap();
        drop(w);
        w = wallet(&sim, true, 1);
        assert!(w.old_search_running());
        assert_eq!(w.old_search().unwrap().next, Some(1));
        assert!(w.old_apply(&head).is_err());
        w.old_apply(&tail).unwrap();
        assert!(!w.old_search_running());
        drop(w);
        w = wallet(&sim, true, 1);
        assert_eq!(w.balance().spendable, 9 * G);
        assert_eq!(w.unspent().len(), 2);
        assert!(w.unspent().contains(&(legacy.0 .0, 7 * G)));
        assert!(w.unspent().contains(&(modern.0 .0, 2 * G)));
    }
}
