use super::*;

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
