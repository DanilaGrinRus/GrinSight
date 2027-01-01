use super::*;

#[test]
fn historical_kernel_confirmation_never_shows_an_archive_bound_as_a_block() {
    let exact = SendRow {
        state: "confirmed".into(),
        kernel_from_history: true,
        kernel_height: Some(100),
        ..SendRow::default()
    };
    assert_eq!(outgoing_caption(&exact, Some(111), 10).0, "Kernel proved in history · confirmations: 12");
    assert_eq!(exact.exact_kernel_height(), Some(100));
    let bound = SendRow { kernel_height_bound: true, ..exact };
    assert_eq!(outgoing_caption(&bound, Some(111), 10).0, "Kernel proved in history · at least 11 confirmations");
    let archived_change = SendRow { kernel_from_history: false, ..bound.clone() };
    assert_eq!(outgoing_caption(&archived_change, Some(111), 10).0, "found by the search for old money · in the chain by block 100");
    assert_eq!(archived_change.exact_kernel_height(), None);
    assert_eq!(bound.exact_kernel_height(), None);
}

#[test]
fn outgoing_caption_follows_the_wallet_threshold_in_history_and_chat() {
    let row = SendRow {
        state: "confirmed".into(), kernel_height: Some(100), to: Some("peer".into()),
        ..SendRow::default()
    };
    for (tip, target, expected) in [
        (100, 1, "Sent"),
        (101, 3, "Confirming: 2 of 3"),
        (102, 3, "Sent"),
        (109, 12, "Confirming: 10 of 12"),
    ] {
        assert_eq!(outgoing_caption(&row, Some(tip), target).0, expected);
        let chat = plaques(std::slice::from_ref(&row), Some(tip), target, 2_000);
        assert!(chat.get("peer").and_then(|rows| rows.first())
            .is_some_and(|p| p.state == expected && p.confirmed && !p.warn));
    }
}

/// K190: the block a payment is in counts as its first confirmation;
/// an incoming payment says how many it has of how many make it
/// "received", and nothing is counted without both blocks.
#[test]
fn confirmations_are_counted_and_said() {
    assert_eq!(confirmations(Some(100), Some(100)), Some(1));
    assert_eq!(confirmations(Some(100), Some(109)), Some(10));
    assert_eq!(confirmations(Some(101), Some(100)), None, "a block above the tip");
    assert_eq!(confirmations(None, Some(100)), None);
    assert_eq!(confirmations(Some(100), None), None);
    let row = |status: &str, kernel: Option<u64>| IncomingRow { value: 5, status: status.into(), slate_id: "a".into(), kernel_height: kernel, ..IncomingRow::default() };
    assert_eq!(incoming_words(&row("preliminary", Some(100)), Some(102), 10, false), ("Confirming: 3 of 10".into(), 2));
    assert_eq!(incoming_words(&row("confirmed", Some(100)), Some(111), 10, false), ("Received".into(), 1));
    assert_eq!(incoming_words(&row("confirmed", None), Some(111), 10, false), ("Received".into(), 1));
    assert_eq!(incoming_words(&row("preliminary", None), Some(111), 10, false), ("On its way".into(), 2));
    assert_eq!(incoming_words(&row("not_confirmed", Some(100)), Some(111), 10, false), ("Waiting for the sender".into(), 2));
    // O44: catching up is not "unconfirmed" for a payment that is in a block
    assert_eq!(incoming_words(&row("preliminary", Some(100)), Some(102), 10, true), ("Confirming · the wallet is catching up with the chain".into(), 0));
    assert_eq!(incoming_words(&row("not_confirmed", None), Some(102), 10, true), ("Waiting for the sender".into(), 2));
    assert_eq!(incoming_words(&row("confirmed", Some(100)), Some(111), 10, true).1, 0, "an old confirmed snapshot cannot certify the current branch");
    // O50: hidden is what has ended at or below that block - never
    // what is under way, and nothing while nothing was hidden
    assert_eq!((hidden(7, 0), hidden(0, 0), hidden(7, 7), hidden(8, 7), hidden(u64::MAX, 7), hidden(0, 7)), (false, false, true, false, false, true));
    // O49: money with no payment record has its words, and every
    // operation its place in time
    let found = |height: u64, by_search: bool, coinbase: bool| FoundRow { value: 5, height, by_search, coinbase, ..FoundRow::default() };
    assert_eq!(found_words(&found(100, false, false), Some(111), 10, false), ("Received".into(), 1));
    assert_eq!(found_words(&found(100, false, false), Some(102), 10, false), ("Confirming: 3 of 10".into(), 2));
    assert_eq!(found_words(&found(100, false, true), Some(111), 10, false), ("Received · a block reward".into(), 1));
    assert_eq!(found_words(&found(100, false, false), Some(102), 10, true), ("Confirming · the wallet is catching up with the chain".into(), 0));
    assert_eq!(found_words(&found(100, true, false), Some(111), 10, false), ("found by the search for old money · in the chain by block 100".into(), 1));
    assert_eq!(found_words(&found(100, false, false), None, 10, false), ("Confirming".into(), 2));
    assert_eq!(found_words(&found(100, false, false), Some(100), 0, false).1, 1, "one confirmation is the least");
    assert_eq!((op_time(Some(7), Some(5), true), op_time(None, Some(5), true), op_time(None, Some(5), false), op_time(None, None, false)), (7, u64::MAX, 5, 0));
    // O47: the time of this opening
    assert_eq!((span_words(0), span_words(45), span_words(192), span_words(3725)), ("0 s".into(), "45 s".into(), "3 min 12 s".into(), "1 h 02 min".into()));
    assert_eq!(opening_time(false, 65, None), ("since opening: 1 min 05 s".into(), None));
    assert_eq!(opening_time(true, 192, None), ("synced in 3 min 12 s".into(), Some(192)));
    // once reached it stays, whatever happens later
    assert_eq!(opening_time(true, 900, Some(192)), ("synced in 3 min 12 s".into(), Some(192)));
    assert_eq!(opening_time(false, 900, Some(192)), ("synced in 3 min 12 s".into(), Some(192)));
    // K192: the agreement to the direct way is said only when given
    assert_eq!(resend_params("ab", false), json!({ "op": "ab" }));
    assert_eq!(resend_params("ab", true), json!({ "op": "ab", "direct": true }));
    let expired = IncomingRow { abandoned: true, ..row("not_confirmed", None) };
    assert_eq!(incoming_words(&expired, Some(111), 10, false), ("abandoned".into(), 0));
    // its block came while the wallet was away: the search found the money
    let found = |settled| IncomingRow { found_by: Some(100), found_settled: settled, ..expired.clone() };
    assert_eq!(incoming_words(&found(true), Some(111), 10, false), ("found by the search for old money · in the chain by block 100".into(), 1));
    assert_eq!(incoming_words(&found(false), Some(102), 10, false).1, 2);
    assert_eq!(incoming_words(&found(true), Some(111), 10, true), ("Confirming · the wallet is catching up with the chain".into(), 0));
    let mined_late = IncomingRow { abandoned: true, ..row("confirmed", Some(100)) };
    assert_eq!(incoming_words(&mined_late, Some(111), 10, false), ("Received".into(), 1));
}

/// A payment is called the same in the feed, in its card and in the
/// conversation, at every step.
#[test]
fn one_payment_has_one_status_everywhere() {
    let base = SendRow { op: "op".into(), to: Some("peer".into()), amount: 5, state: "prepared".into(), auto_finalizing_seconds: Some(1), ..SendRow::default() };
    let sync = || crate::sync::Facts { answered: true, ..crate::sync::Facts::default() };
    for (row, words) in [
        (SendRow { delivery: Some("queued".into()), ..base.clone() }, "Being sent"),
        (SendRow { delivery: Some("relay_accepted".into()), ..base.clone() }, "Waiting for a reply"),
        (SendRow { delivery: Some("expired".into()), ..base.clone() }, "No reply came"),
        (SendRow { state: "finalized".into(), signed: true, ..base.clone() }, "On its way"),
    ] {
        let view = View { sends: vec![row.clone()], sync: sync(), history_tip: Some(100), k_conf: 10, ..View::default() };
        assert_eq!(outgoing_caption(&row, Some(100), 10).0, words);
        let card = contact_payment::cards(&mut Flow::default(), &view, 100);
        assert_eq!(card.first().map(|c| c.status.split(" · ").next().unwrap_or_default().to_owned()).as_deref(), Some(words));
        let talk = plaques(&[row], Some(100), 10, 100);
        assert_eq!(talk.get("peer").and_then(|p| p.first()).map(|p| p.state.as_str()), Some(words));
    }
}
