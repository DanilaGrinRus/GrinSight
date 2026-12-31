use super::*;

// The local reads ahead of the first dashboard. Values and IDs are synthetic.
// Exclude fixture generation, RPC serialization, password checks and networking.
#[test]
#[ignore = "manual timing of the wallet read path on a large profile"]
fn large_profile_dashboard_reads() {
    use std::{hint::black_box, time::Instant};
    let mut state = State::new(0);
    for n in 0..1024u64 {
        let mut input = out(1, 100);
        let mut change = out(2, 20);
        for coin in [&mut input, &mut change] {
            coin.commit[..8].copy_from_slice(&n.to_be_bytes());
        }
        let mut payment = send(0, false, vec![input.commit.clone()], 79, 1);
        payment.op = u128::from(n).to_be_bytes();
        payment.slate_id = payment.op;
        match n % 4 {
            0 | 1 => {
                payment.kernel_height = Some(2);
                input.spent = Some(2);
                payment.change = Some((change.key_id.clone(), change.value, change.commit.clone()));
            }
            2 => {
                payment.cancelled = true;
                input.spent = Some(3);
            }
            _ => {
                state.kept.insert(hex(&change.commit));
            }
        }
        state.outputs.insert(hex(&input.commit), input);
        state.outputs.insert(hex(&change.commit), change);
        state.sends.insert(hex(&payment.op), payment);
    }
    for round in 0..6 {
        let start = Instant::now();
        let balance = black_box(state.balance(1440));
        let unspent = black_box(state.unspent_outputs(1440));
        let found = black_box(state.unrecorded());
        let spent = black_box(state.spent_elsewhere());
        let elapsed = start.elapsed().as_micros();
        assert_eq!(balance, Balance { spendable: 768 * 20, reserved: 256 * 100, immature: 0, kept: 256 * 20 });
        assert_eq!(unspent.len(), 1280);
        assert_eq!(found.len(), 1536);
        assert_eq!(spent, [(3, 256 * 100, 256)]);
        println!("dashboard_reads round={round} us={elapsed} outputs=2048 sends=1024");
    }
}

#[test]
fn dashboard_reads_match_individual_reservations_across_replacements() -> Result<(), CoreError> {
    let mut state = State::new(0);
    for n in 1..=10u8 {
        let mut coin = out(n, n.into());
        coin.spent = (n <= 6).then_some(if n < 5 { 2 } else { 3 });
        coin.coinbase = n == 8;
        state.outputs.insert(hex(&coin.commit), coin);
    }
    for n in 1..=7u8 {
        let mut s = send(n, false, vec![vec![n; 33]], 1, 0);
        s.kernel_height = (n == 1).then_some(2);
        s.fin = (2..=5).contains(&n).then(|| FinalRec {
            tx: vec![], excess: vec![], s3: vec![], proof: None,
        });
        s.conflict_height = (n == 3).then_some(2);
        s.cancelled = n == 4;
        s.dead = n == 5;
        if n == 1 { s.change = Some((vec![], 9, vec![9; 33])); }
        state.sends.insert(hex(&s.op), s);
    }
    let draft = DraftRec {
        request_id: None, slate_id: [10; 16], s1_fp: vec![], s1: vec![], s2: vec![],
        key_id: vec![], commit: vec![10; 33], value: 10, excess: vec![], r_height: 1,
        binding_interrupted: false,
        seen_at: None, created: None, branch: 0, index: 0, abandoned: false,
        key_reused: false, kernel_height: None, bound: false, bound_spent: None,
        invoice: None, legacy_context: (), session_expired: false, armed: None, fin: None,
    };
    state.drafts.insert(hex(&draft.slate_id), draft);
    assert_eq!(state.spent_elsewhere(), [(3, 11, 2), (2, 7, 2)]);
    assert_eq!(state.unrecorded().iter().map(|o| o.value).collect::<Vec<_>>(), (1..=8u64).collect::<Vec<_>>());

    let mut replacement = send(11, false, vec![vec![7; 33]], 1, 0);
    replacement.replaces = Some([7; 16]);
    state.sends.insert(hex(&replacement.op), replacement);
    state.kept.insert(hex(&[7; 33]));
    // Both payments hold the same output. Only the last cancellation
    // releases the reserve, leaving the user's original mark in place.
    for cancelled in [None, Some(7), Some(11)] {
        if let Some(n) = cancelled {
            state.sends.get_mut(&hex(&[n; 16])).ok_or(CoreError::Corrupt)?.cancelled = true;
        }
        let replacements = state.active_replacements();
        for s in state.sends.values() {
            assert_eq!(replacements.get(&s.op).copied(), state.replaced_by(&s.op));
        }
        let held = state.reserved_by(&[7; 33]).is_some();
        assert_eq!(held, cancelled != Some(11));
        assert_eq!(state.balance(1440), Balance {
            spendable: 19, immature: 8, reserved: if held { 7 } else { 0 }, kept: if held { 0 } else { 7 },
        });
        let unspent = state.unspent_outputs(1440);
        assert_eq!(unspent.len(), 4);
        for (o, reserved, immature, kept) in unspent {
            assert_eq!(reserved, state.reserved_by(&o.commit).is_some());
            assert_eq!(immature, !state.mature(o, 1440));
            assert_eq!(kept, state.is_kept(&o.commit));
        }
    }
    Ok(())
}

#[test]
fn old_contact_event_and_snapshot_keep_their_encoding() {
    let key = vec![3u8; 32];
    let fields = serde_json::json!({"key": key, "name": "Bob", "address": null});
    let old = serde_json::json!({"ContactSet": fields});
    let event = Event::decode(&serde_json::to_vec(&old).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&event).unwrap(), old);
    let mut state = State::new(0);
    state.apply(&event).unwrap();
    let record = &state.contacts[&hex(&key)];
    assert!(record.glaux_invite.is_none());
    let old_record: ContactRec = serde_json::from_value(fields).unwrap();
    assert_eq!(old_record, *record);
    assert!(serde_json::to_value(record).unwrap().get("glaux_invite").is_none());
    assert!(serde_json::to_value(&state).unwrap().get("contact_links").is_none());
    assert!(State::decode(&state.encode().unwrap()).unwrap() == state);
}

#[test]
fn contact_link_snapshot_rejects_missing_reversed_and_duplicate_routes() -> Result<(), CoreError> {
    let mut state = State::new(0);
    let nostr = [5u8; 32];
    let glaux = ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes();
    let glaux2 = ed25519_dalek::SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes();
    for key in [nostr, glaux, glaux2] {
        state.apply(&Event::ContactSet {
            key: key.to_vec(), name: "Bob".to_owned(), address: None,
            glaux_invite: (key != nostr).then(|| "signed invite".to_owned()), chat_only: false,
        })?;
    }
    let pair = ContactPair { nostr, glaux };
    state.contact_links.insert(pair);
    assert!(State::decode(&state.encode()?)? == state);
    for bad in [
        ContactPair { nostr: glaux, glaux: nostr },
        ContactPair { nostr, glaux: [1; 32] },
        ContactPair { nostr, glaux: glaux2 },
    ] {
        let mut broken = state.clone();
        broken.contact_links.insert(bad);
        assert!(matches!(State::decode(&broken.encode()?), Err(CoreError::Corrupt)));
    }
    Ok(())
}

/// The block the wallet knew its outputs up to travels in the event
/// that opens the gap and comes back from the journal with it.
#[test]
fn the_known_block_is_written_with_the_gap() {
    let ev = Event::Reanchor {
        height: 7,
        hash: vec![1],
        since: Some((5, vec![9; 32])),
        extends: Some(true),
        settled: false,
        deep: false, recall: false,
    };
    let back = Event::decode(&ev.encode().unwrap()).unwrap();
    assert!(matches!(back, Event::Reanchor { height: 7, since: Some((5, hash)), .. } if hash == vec![9; 32]));
    // applied to a wallet that has a position, the event starts the
    // search with that block; to one that has none, no search
    let mut st = State::new(0);
    st.apply(&ev).unwrap();
    assert_eq!(st.old, None);
    st.apply(&ev).unwrap();
    assert_eq!(st.old.as_ref().unwrap().since, Some((5, vec![9; 32])));
    assert_eq!(st.old.as_ref().unwrap().next, Some(0));
}

/// A journal of an earlier version forgets every output at a new anchor, as it
/// did when its later events were written: replayed otherwise, they would be
/// refused and the wallet would not open.
#[test]
fn only_a_new_anchor_event_remembers_what_was_spent() -> Result<(), CoreError> {
    let anchor = |since| Event::Reanchor { height: 20, hash: vec![20; 32], since, extends: Some(false), settled: false, deep: false, recall: false };
    let mut start = State::new(0);
    start.apply(&Event::Init { account: 0, branch: 7, archive_conflict_undo: true, archive_instances: true })?;
    start.advance(1, &[1; 32], &[], &[], &[], &[])?;
    let mut spent = out(1, 60);
    spent.spent = Some(1);
    start.outputs.insert(hex(&spent.commit), spent);
    start.outputs.insert(hex(&[2; 33]), out(2, 50));
    let found = |pos| vec![FoundOut { commit: vec![1; 33], key_id: vec![1; 17], value: 60, coinbase: false, pos }];
    let piece = |piece, last, found| Event::Old { piece, last, pieces: 3, before: 20, at_height: 21, at_hash: vec![21; 32], found };

    let mut old = start.clone();
    old.apply(&anchor(None))?;
    assert!(old.outputs.is_empty());
    let mut reset = start.clone();
    reset.apply(&Event::ResetLegacyChainEvidence)?;
    assert!(reset.outputs.is_empty());

    // the journal of 0.6.6: a piece, one block back and forth, the next piece
    old.advance(21, &[21; 32], &[], &[], &[], &[])?;
    old.apply(&piece(0, false, found(9)))?;
    old.apply(&piece(1, false, vec![]))?;
    old.rollback(20)?;
    old.advance(21, &[21; 32], &[], &[], &[], &[])?;
    assert_eq!(old.old.as_ref().and_then(|s| s.next), Some(0), "read above the block it is back at");
    old.apply(&piece(0, false, found(9)))?;
    assert!(!old.coin_returned());

    let mut new = start;
    new.apply(&anchor(Some((1, vec![1; 32]))))?;
    assert_eq!(new.outputs.keys().collect::<Vec<_>>(), [&hex(&[1; 33])]);
    new.advance(21, &[21; 32], &[], &[], &[], &[])?;
    let known = new.clone();
    // at its old place it is the same coin, at another one it came back
    new.apply(&piece(0, false, found(1)))?;
    assert!(!new.coin_returned());
    new = known.clone();
    new.apply(&piece(0, false, found(9)))?;
    assert!(new.coin_returned());
    // and one block back it is only remembered again
    new.rollback(20)?;
    assert_eq!(new.outputs, known.outputs);
    assert!(!new.coin_returned());
    Ok(())
}

/// An anchor written before old payments were kept through it: what follows it in
/// that journal gave the draft up, and must be read the same way. With the
/// mark what lies `R_UNDO` below stays; after a branch that was left, `R_SETTLED`.
#[test]
fn an_anchor_without_the_mark_forgets_old_payments_too() -> Result<(), CoreError> {
    let far = R_UNDO.saturating_add(10);
    let mut start = State::new(0);
    start.apply(&Event::Init { account: 0, branch: 7, archive_conflict_undo: true, archive_instances: true })?;
    start.tip = Some((far, vec![1; 32]));
    let draft = DraftRec {
        request_id: None, slate_id: [10; 16], s1_fp: vec![], s1: vec![], s2: vec![],
        key_id: vec![], commit: vec![10; 33], value: 10, excess: vec![], r_height: 1,
        binding_interrupted: false,
        seen_at: None, created: None, branch: 0, index: 0, abandoned: false,
        key_reused: false, kernel_height: Some(2), bound: true, bound_spent: None,
        invoice: None, legacy_context: (), session_expired: false, armed: None, fin: None,
    };
    start.drafts.insert(hex(&draft.slate_id), draft);
    for (settled, deep) in [(false, false), (true, false), (true, true)] {
        let mut st = start.clone();
        let event = Event::Reanchor { height: far.saturating_add(5), hash: vec![2; 32], since: Some((far, vec![1; 32])), extends: Some(false), settled, deep, recall: false };
        let written = event.encode()?;
        assert_eq!(written.windows(7).any(|part| part == b"settled"), settled, "the mark is written only when set");
        assert_eq!(written.windows(4).any(|part| part == b"deep"), deep);
        st.apply(&Event::decode(&written)?)?;
        assert_eq!(st.apply(&Event::DraftAbandon { slate_id: [10; 16] }).is_ok(), !settled || deep);
    }
    Ok(())
}

#[test]
fn undo_restores_the_previous_wallet_output_instance() -> Result<(), CoreError> {
    let mut st = State::new(0);
    let mut found = FoundOut { commit: vec![1; 33], key_id: vec![2; 17],
        value: 10, coinbase: false, pos: 1 };
    st.advance(1, &[1; 32], std::slice::from_ref(&found), &[], &[], &[])?;
    let initial = st.outputs.clone();
    st.advance(2, &[2; 32], &[], std::slice::from_ref(&found.commit), &[], &[])?;
    let spent = st.outputs.clone();
    found.pos = 5;
    st.advance(3, &[3; 32], std::slice::from_ref(&found), &[], &[], &[])?;
    st.rollback(2)?;
    assert_eq!(st.outputs, spent);
    st.rollback(1)?;
    assert_eq!(st.outputs, initial);
    Ok(())
}
fn out(n: u8, value: u64) -> OutputRec {
    OutputRec {
        commit: vec![n; 33],
        key_id: vec![n; 17],
        value,
        coinbase: false,
        height: 1,
        pos: u64::from(n),
        bound: false,
        spent: None,
        old: false,
        returned: false,
        recalled: None,
    }
}

fn send(op: u8, late: bool, inputs: Vec<Vec<u8>>, amount: u64, fee: u64) -> SendRec {
    SendRec {
        request: None,
        intent_digest: None,
        receipt_seen: false,
        op: [op; 16],
        slate_id: [op; 16],
        s1: Vec::new(),
        legacy_context: (),
        session_expired: false,
        ended_unsigned: false,
        inputs,
        change: None,
        amount,
        fee,
        r_height: 1,
        binding_interrupted: false,
        seen_at: None,
        replaces: None,
        invoice_return: false,
        branch: 0,
        index: 0,
        locked: false,
        cancelled: false,
        armed: None,
        fin: None,
        kernel_height: None,
        conflict_height: None,
        conflict_from_archive: false,
        dead: false,
        broadcasts: (0, 0, 0),
        invoice: false,
        late,
        delivery: None,
        armed_sel: None,
        held: None,
        by_search: false,
        released: false,
        direct: false,
        stopped: false,
        again: None,
    }
}

/// K20: the arming frame of a late-locked send is checked on replay as
/// strictly as when it is written. A frame that does not balance against
/// S1, repeats an input, takes a reserved or spent input, or arms an
/// ordinary send, is refused and changes nothing.
#[test]
fn late_arming_frame_is_validated() {
    let mut st = State::new(0);
    st.apply(&Event::Init {
        account: 0,
        branch: 7,
        archive_conflict_undo: true,
        archive_instances: true,
    })
    .unwrap();
    for (n, v) in [(1u8, 60u64), (2, 50), (3, 40), (4, 30)] {
        st.outputs.insert(hex(&[n; 33]), out(n, v));
    }
    st.outputs.get_mut(&hex(&[4u8; 33])).unwrap().spent = Some(2);
    // an ordinary send holds output 3
    let mut ordinary = send(9, false, vec![vec![3; 33]], 30, 10);
    (ordinary.branch, ordinary.index) = st.branch.peek().unwrap();
    st.apply(&Event::Prepared(Box::new(ordinary))).unwrap();
    // a late send for 90 + fee 10
    st.apply(&Event::Prepared(Box::new(send(8, true, vec![], 90, 10))))
        .unwrap();
    // a late record that already carries a reserve is not a late record
    assert!(st
        .clone()
        .apply(&Event::Prepared(Box::new(send(
            7,
            true,
            vec![vec![1; 33]],
            5,
            1
        ))))
        .is_err());
    let (branch, index) = st.branch.peek().unwrap();
    let arm = |inputs: Vec<u8>, change: Option<u64>, op: u8| Event::ArmedLate {
        op: [op; 16],
        s2: vec![0],
        inputs: inputs.into_iter().map(|n| vec![n; 33]).collect(),
        change: change.map(|v| (vec![5; 17], v, vec![5; 33])),
        branch,
        index,
        sel: None,
    };
    let before = st.clone();
    for (what, ev) in [
        ("does not balance", arm(vec![1, 2], None, 8)),
        ("change too large", arm(vec![1, 2], Some(11), 8)),
        ("too little", arm(vec![1], None, 8)),
        ("repeated input", arm(vec![2, 2], None, 8)),
        ("reserved input", arm(vec![1, 3], None, 8)),
        ("spent input", arm(vec![1, 2, 4], Some(40), 8)),
        ("unknown input", arm(vec![1, 6], None, 8)),
        ("no inputs", arm(vec![], None, 8)),
        ("ordinary send", arm(vec![1, 2], Some(10), 9)),
    ] {
        assert!(st.apply(&ev).is_err(), "{what}");
        assert!(st == before, "{what}: state changed");
    }
    // 60 + 50 = 90 + 10 + 10
    st.apply(&arm(vec![1, 2], Some(10), 8)).unwrap();
    let s = st.sends.get(&hex(&[8u8; 16])).unwrap();
    assert_eq!((s.inputs.len(), s.branch, s.index), (2, branch, index));
    assert_ne!(
        st.branch.peek(),
        Some((branch, index)),
        "the path is issued"
    );
    // armed once only, and never by the ordinary arming event
    assert!(st.clone().apply(&arm(vec![1, 2], Some(10), 8)).is_err());
    let mut fresh = before.clone();
    assert!(fresh
        .apply(&Event::Armed {
            op: [8; 16],
            s2: vec![0],
            sel: None,
        })
        .is_err());
    // the reserve now blocks an ordinary send
    let mut blocked = send(6, false, vec![vec![1; 33]], 5, 1);
    (blocked.branch, blocked.index) = st.branch.peek().unwrap();
    assert!(st.apply(&Event::Prepared(Box::new(blocked))).is_err());
}
