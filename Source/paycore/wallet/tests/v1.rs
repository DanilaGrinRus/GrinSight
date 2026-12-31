//! Offline only. Test inputs are deterministic synthetic fixtures, never fund these keys.
use fly_paycore_keys::{path::KeyPath, scan::OutputRewinder};
use fly_paycore_store::{
    sim::{Sim, SimDir, SimGuard},
    Identity, RootKey,
};
use fly_paycore_wallet::{Advance, Core, OldPiece, SendStatus};
use grin_core::{
    consensus::{COINBASE_MATURITY as WAIT, HARD_FORK_INTERVAL as FORK, WEEK_HEIGHT},
    core::{
        transaction::{CommitWrapper, Weighting},
        Transaction,
    },
    global::{self, ChainTypes},
    libtx::proof::{self, ProofBuilder},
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
    let old = original(include_bytes!("v1/reward.bin"), 0, 1001, 60 * G, 1, true);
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
    assert_eq!(w.unspent().len(), 1);
    w.chain_rollback(A + WAIT - 1).unwrap();
    assert!(w.send_prepare(G, 0).is_err());
    assert_eq!((w.balance().spendable, w.balance().immature), (0, 60 * G));
    drop(w);
    let mut w = wallet(&sim, true, 1);
    w.chain_advance(&advance(WAIT)).unwrap();
    assert_eq!(w.balance().spendable, 60 * G);
    w.send_prepare(G, 0).unwrap();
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
fn original(bytes: &[u8; 708], account: u32, index: u32, amount: u64, pos: u64, cb: bool) -> Item {
    let mut p = OldPiece::default();
    let c: [u8; 33] = bytes[0..33].try_into().unwrap();
    assert!(p.push_output(&c, &bytes[33..], pos, cb));
    let o = p.outputs.pop().unwrap();
    let k = keys(1);
    proof::verify(k.secp(), o.0, o.1, None).unwrap();
    let f = OutputRewinder::new(&k, None)
        .rewind(o.0, o.1)
        .unwrap()
        .unwrap();
    assert_eq!(f.amount, amount);
    assert_eq!(f.key_id, KeyPath::Legacy { account, index }.to_identifier());
    let mut corrupt = o.1;
    corrupt.proof[500] ^= 1;
    assert!(proof::verify(k.secp(), o.0, corrupt, None).is_err());
    o
}
fn modern(i: u8, idx: u32, value: u64, pos: u64) -> Item {
    let k = keys(i);
    let path = KeyPath::Legacy {
        account: 0,
        index: idx,
    }
    .to_identifier();
    let kind = SwitchCommitmentType::Regular;
    let c = k.commit(value, &path, kind).unwrap();
    let p = proof::create(&k, &ProofBuilder::new(&k), value, &path, kind, c, None).unwrap();
    proof::verify(k.secp(), c, p, None).unwrap();
    (c, p, pos, false)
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
    let (c, p, _, _) = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 1, false);
    let k = keys(1);
    for birth in [
        None,
        Some((1, 1)),
        Some((1, FORK - 1)),
        Some((1, FORK)),
        Some((1, FORK + 2 * WEEK_HEIGHT - 1)),
    ] {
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
    assert!(OutputRewinder::new(&k, Some((1, FORK + 2 * WEEK_HEIGHT)))
        .rewind(c, p)
        .unwrap()
        .is_none());
    assert!(OutputRewinder::new(&k, Some((1, A)))
        .rewind(c, p)
        .unwrap()
        .is_none());
    let foreign = modern(2, 317, 7 * G, 2);
    assert!(proof::verify(k.secp(), c, foreign.1, None).is_err());
    assert!(OutputRewinder::new(&k, None)
        .rewind(c, foreign.1)
        .unwrap()
        .is_none());
}
#[test]
fn restored_pre_fork_coin_is_spendable_after_restart() {
    main_rules();
    let old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 1, false);
    let foreign = modern(2, 317, 7 * G, 3);
    let new = modern(1, 456, 2 * G, 4900);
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
    assert!(w.collect_prepare(Some(vec![old.0 .0]), false, 100).is_err());
    assert_eq!((w.signatures_made(), w.balance().reserved), (0, 0));
    w.checkpoint().unwrap();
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
}

#[test]
fn non_default_account_large_gap_before_fork() {
    main_rules();
    let (c, rp, _, _) = original(
        include_bytes!("v1/other.bin"),
        7,
        1_000_003,
        5 * G,
        1,
        false,
    );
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
}

fn one_piece(items: Vec<Item>) -> OldPiece {
    OldPiece {
        last: true,
        pieces: 1,
        ..piece((A, [4; 32]), 0, items)
    }
}

/// A wallet-side replay only. The proof files and bulletproofs are real,
/// while the archive position and headers are synthetic wallet events.
/// Arrange for the conservative archive coinbase lock to expire at H+1.
#[test]
fn gszkr_046_rescan_preserves_pre_hf1_history_reserve_and_reward_across_restart() {
    main_rules();
    const H: u64 = 4_149_868;
    const ARCHIVE: u64 = H + 1 - WAIT;
    let old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 1, false);
    let foreign = modern(2, 317, 7 * G, 3);
    let reward = original(include_bytes!("v1/reward.bin"), 0, 1001, 60 * G, 8, true);
    let regular = modern(1, 456, 2 * G, 4900);
    let rows = [old, foreign, reward, regular];
    let hash = |h: u64| {
        let mut bytes = [0x46; 32];
        bytes[..8].copy_from_slice(&h.to_be_bytes());
        bytes
    };
    let advance = |height| Advance {
        height,
        hash: hash(height),
        ..Advance::default()
    };
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    let address = w.receive_addresses().unwrap();
    w.chain_reanchor(ARCHIVE, hash(ARCHIVE)).unwrap();
    w.old_search_start().unwrap();
    let complete = OldPiece {
        before: ARCHIVE,
        at: (ARCHIVE, hash(ARCHIVE)),
        ..one_piece(rows.to_vec())
    };
    assert_eq!(w.old_apply(&complete).unwrap(), 3);
    assert!(w.standard_keys_settle().unwrap());
    assert_eq!(w.balance().spendable, 9 * G);
    assert_eq!(w.balance().immature, 60 * G);
    assert_eq!(w.unspent().len(), 3);
    for (item, value) in [(old, 7 * G), (regular, 2 * G), (reward, 60 * G)] {
        assert!(w.unspent().contains(&(item.0 .0, value)));
        assert!(!w.archive_position_changed(&item.0 .0, item.2));
    }
    assert!(!w
        .unspent()
        .iter()
        .any(|(commit, _)| *commit == foreign.0 .0));
    let receipts = w.unrecorded_outputs();
    assert_eq!(receipts.len(), 3);
    assert_eq!(receipts.iter().filter(|o| o.coinbase).count(), 1);

    // Keep a real, locally finalized transaction in flight. No broadcast.
    let (prepared, amount, fee, count) =
        w.collect_prepare(Some(vec![old.0 .0]), false, 100).unwrap();
    assert_eq!((count, amount + fee), (1, 7 * G));
    let response = w.receive_draft(&prepared.s1, None).unwrap();
    w.send_hold_reply(&prepared.op, &response).unwrap();
    let finalized = w
        .send_finalize_held_if_current(&prepared.op, w.tip(), || true)
        .unwrap();
    for h in ARCHIVE + 1..=H {
        w.chain_advance(&advance(h)).unwrap();
    }
    let balance = w.balance();
    assert_eq!(
        (balance.reserved, balance.spendable, balance.immature),
        (7 * G, 2 * G, 60 * G)
    );
    let outputs = w.outputs();
    let history = w.sends();
    assert_eq!(
        history,
        vec![(prepared.op, SendStatus::Finalized, amount, fee)]
    );
    assert!(w
        .collect_prepare(Some(vec![reward.0 .0]), false, 100)
        .is_err());

    // Compare the complete scan with two pieces at H, interrupted between
    // pieces. Re-reading a known reward must not change its maturity height.
    let part = |index, items| OldPiece {
        before: H,
        ..piece((H, hash(H)), index, items)
    };
    w.old_search_start().unwrap();
    assert_eq!(w.old_apply(&part(0, rows[..2].to_vec())).unwrap(), 1);
    w.checkpoint().unwrap();
    drop(w);
    let mut w = wallet(&sim, true, 1);
    assert_eq!(w.old_search().unwrap().next, Some(1));
    assert_eq!(w.balance().reserved, 7 * G);
    assert!(w
        .collect_prepare(Some(vec![regular.0 .0]), false, 100)
        .is_err());
    assert_eq!(w.old_apply(&part(1, rows[2..].to_vec())).unwrap(), 2);
    assert!(!w.old_search_running());
    assert_eq!(w.old_search().unwrap().gone, 0);
    let check = |w: &Wallet| {
        assert_eq!(w.receive_addresses().unwrap(), address);
        assert_eq!(w.outputs(), outputs);
        assert_eq!(w.balance(), balance);
        assert_eq!(w.sends(), history);
        assert_eq!(w.unrecorded_outputs(), receipts);
        assert_eq!(w.send_result(&prepared.op).unwrap().tx, finalized.tx);
        assert!(w.spent_elsewhere().is_empty());
        for item in [old, regular, reward] {
            assert!(!w.archive_position_changed(&item.0 .0, item.2));
        }
    };
    check(&w);
    drop(w);
    let mut w = wallet(&sim, true, 1);
    check(&w);
    assert!(w.collect_prepare(Some(vec![old.0 .0]), false, 100).is_err());
    assert!(w
        .collect_prepare(Some(vec![reward.0 .0]), false, 100)
        .is_err());
    w.chain_advance(&advance(H + 1)).unwrap();
    assert_eq!(
        (
            w.balance().spendable,
            w.balance().reserved,
            w.balance().immature
        ),
        (62 * G, 7 * G, 0)
    );
    w.chain_rollback(H).unwrap();
    check(&w);
    w.chain_advance(&advance(H + 1)).unwrap();
    drop(w);
    let mut w = wallet(&sim, true, 1);
    assert_eq!(w.receive_addresses().unwrap(), address);
    assert_eq!(w.sends(), history);
    assert_eq!(w.unrecorded_outputs(), receipts);
    assert_eq!(w.balance().spendable, 62 * G);
    assert_eq!(w.unspent().len(), 3);
    let (_, value, charge, count) = w
        .collect_prepare(Some(vec![reward.0 .0]), false, 100)
        .unwrap();
    assert_eq!((count, value + charge), (1, 60 * G));
    assert_eq!(
        (w.balance().reserved, w.balance().spendable),
        (67 * G, 2 * G)
    );
}

#[test]
fn legacy_reward_with_fees_matures_once_even_after_a_repeat_scan() {
    main_rules();
    let k = keys(1);
    let path = KeyPath::Legacy {
        account: 0,
        index: 839,
    }
    .to_identifier();
    let fees = 7_500_123;
    let amount = grin_core::consensus::reward(fees);
    let builder = proof::LegacyProofBuilder::new(&k);
    let (output, kernel) =
        grin_core::libtx::reward::output(&k, &builder, &path, fees, false).unwrap();
    kernel.verify().unwrap();
    assert!(output.is_coinbase());
    let coin = (output.commitment(), output.proof(), 0, true);
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    w.chain_reanchor(A, [4; 32]).unwrap();
    for _ in 0..2 {
        w.old_search_start().unwrap();
        assert_eq!(w.old_apply(&one_piece(vec![coin])).unwrap(), 1);
        assert_eq!(w.balance().immature, amount);
        assert_eq!(w.unspent().len(), 1);
    }
    for i in 1..=WAIT {
        let mut hash = [6; 32];
        hash[..8].copy_from_slice(&i.to_be_bytes());
        w.chain_advance(&Advance {
            height: A + i,
            hash,
            ..Advance::default()
        })
        .unwrap();
    }
    assert_eq!(
        (w.balance().spendable, w.balance().immature),
        (60 * G + fees, 0)
    );
    w.chain_rollback(A + WAIT - 1).unwrap();
    assert_eq!((w.balance().spendable, w.balance().immature), (0, amount));
}

fn refuse_then_resume(rejected: Item) {
    let sim = Sim::new();
    let mut w = wallet(&sim, false, 1);
    let old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 0, false);
    let good = one_piece(vec![old]);
    w.chain_reanchor(A, [4; 32]).unwrap();
    w.old_search_start().unwrap();
    w.old_apply(&good).unwrap();
    assert!(w.standard_keys_settle().unwrap());
    let prep = w
        .collect_prepare(Some(vec![old.0 .0]), false, 100)
        .unwrap()
        .0;
    let reply = w.receive_draft(&prep.s1, None).unwrap();
    w.send_hold_reply(&prep.op, &reply).unwrap();
    w.send_finalize_held_if_current(&prep.op, w.tip(), || true)
        .unwrap();
    w.old_search_start().unwrap();
    let tail = w.journal_tail();
    assert!(w.old_apply(&one_piece(vec![rejected])).is_err());
    assert_eq!(w.journal_tail(), tail);
    drop(w);
    let mut w = wallet(&sim, true, 1);
    let progress = w.old_search().unwrap();
    assert_eq!((progress.next, progress.gone), (Some(0), 0));
    assert_eq!(w.balance().reserved, 7 * G);
    assert_eq!(w.old_apply(&good).unwrap(), 1);
    assert_eq!(w.balance().reserved, 7 * G);
    assert_eq!(w.old_search().unwrap().gone, 0);
}

#[test]
fn unknown_rewound_switch_cannot_complete_a_scan_or_release_a_reservation() {
    main_rules();
    let k = keys(1);
    let path = KeyPath::Legacy {
        account: 0,
        index: 9,
    }
    .to_identifier();
    let kind = SwitchCommitmentType::None;
    let commit = k.commit(G, &path, kind).unwrap();
    let rp = proof::create(&k, &ProofBuilder::new(&k), G, &path, kind, commit, None).unwrap();
    proof::verify(k.secp(), commit, rp, None).unwrap();
    refuse_then_resume((commit, rp, 1, false));
}

#[test]
fn an_opened_message_with_invalid_depth_cannot_be_clamped_to_a_real_path() {
    use grin_core::libtx::proof::ProofBuild;
    use grin_util::secp::pedersen::ProofMessage;
    main_rules();
    let k = keys(1);
    let path = ExtKeychain::derive_key_id(4, 0, 0, 7, 12);
    let kind = SwitchCommitmentType::Regular;
    let commit = k.commit(G, &path, kind).unwrap();
    let builder = ProofBuilder::new(&k);
    let secp = k.secp();
    let mut message = builder
        .proof_message(secp, &path, kind)
        .unwrap()
        .as_bytes()
        .to_vec();
    message[3] = 5;
    let rp = secp
        .bullet_proof(
            G,
            k.derive_key(G, &path, kind).unwrap(),
            builder.rewind_nonce(secp, &commit).unwrap(),
            builder.private_nonce(secp, &commit).unwrap(),
            None,
            Some(ProofMessage::from_bytes(&message)),
        )
        .unwrap();
    proof::verify(secp, commit, rp, None).unwrap();
    refuse_then_resume((commit, rp, 1, false));
}

#[test]
fn a_modified_inner_proof_cannot_be_accepted_by_rewind_alone() {
    main_rules();
    let mut old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 0, false);
    old.1.proof[500] ^= 1;
    refuse_then_resume(old);
}

#[test]
fn a_substituted_proof_for_a_known_coin_does_not_mark_it_spent() {
    main_rules();
    let mut old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 0, false);
    old.1 = modern(2, 317, 7 * G, 0).1;
    refuse_then_resume(old);
}

#[test]
fn a_truncated_proof_does_not_turn_into_a_complete_search() {
    main_rules();
    let mut old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 0, false);
    old.1.plen -= 1;
    refuse_then_resume(old);
}

#[test]
fn a_duplicate_commitment_or_position_does_not_advance_the_cursor() {
    main_rules();
    let old = original(include_bytes!("v1/legacy.bin"), 0, 317, 7 * G, 0, false);
    let mut moved = old;
    moved.2 = 1;
    for duplicate in [old, moved, modern(2, 97, 9 * G, 0)] {
        let sim = Sim::new();
        let mut w = wallet(&sim, false, 1);
        w.chain_reanchor(A, [4; 32]).unwrap();
        w.old_search_start().unwrap();
        assert!(w.old_apply(&one_piece(vec![old, duplicate])).is_err());
        assert_eq!(w.old_search().unwrap().next, Some(0));
        assert_eq!(w.old_apply(&one_piece(vec![old])).unwrap(), 1);
        assert_eq!(w.balance().spendable, 7 * G);
    }
}
