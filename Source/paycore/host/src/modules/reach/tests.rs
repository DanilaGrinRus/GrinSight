use super::*;
use serde_json::json;

type Checked = Result<(), Box<dyn std::error::Error>>;

fn contacts(book: &mut Reach, at: u64) -> Result<Value, serde_json::Error> {
    let raw = json!({"result":{"contacts":[
        {"key":hex::encode([1;32]), "transport":"nostr", "address":hex::encode([8;32])},
        {"key":hex::encode([2;32]), "transport":"glaux", "address":hex::encode([8;32])},
        {"key":hex::encode([3;32]), "transport":"nostr", "address":hex::encode([9;32])},
    ]}}).to_string();
    serde_json::from_str(&book.decorate(&raw, at).unwrap_or(raw))
}

#[test]
fn a_chat_relay_ack_is_not_a_payment_response() -> Checked {
    let mut stats = Reach::default();
    stats.begin("m", Route::NostrRelay, [1;32], 100);
    for at in [101, 102] {
        stats.event("published", &json!({"message":"m","state":"relay_accepted"}), at);
    }
    let view = contacts(&mut stats, 104)?;
    let reach = view.pointer("/result/contacts/0/reach").ok_or("missing relay data")?;
    assert_eq!(reach.pointer("/nostr_relay/ok"), Some(&json!(1)));
    assert!(reach.get("nostr").is_none() && reach.get("nostr_chat").is_none());
    Ok(())
}

#[test]
fn payment_replies_must_match_the_contact_and_channel() -> Checked {
    let mut stats = Reach::default();
    stats.begin("p", Route::Nostr, [1;32], 100);
    stats.event("published", &json!({"op":"p","delivery":"relay_accepted"}), 101);
    stats.event("events", &json!({"kind":"reply_held","op":"p","from":hex::encode([3;32])}), 101);
    stats.event("onion", &json!({"op":"p","kind":"reply_held"}), 102);
    stats.event("events", &json!({"op":"p","kind":"reply_signed"}), 103);
    assert!(contacts(&mut stats, 104)?.pointer("/result/contacts/0/reach").is_none());
    let answer = json!({"op":"p","kind":"reply_held","from":hex::encode([1;32])});
    stats.event("events", &answer, 105);
    stats.event("events", &answer, 106);
    let view = contacts(&mut stats, 107)?;
    let count = view.pointer("/result/contacts/0/reach/nostr").ok_or("missing Nostr count")?;
    assert_eq!(count.get("ok"), Some(&json!(1)));
    assert_eq!(count.get("last_ok"), Some(&json!(105)));
    assert!(count.get("last_ms").is_some_and(Value::is_u64));
    assert!(view.pointer("/result/contacts/1/reach").is_none());
    assert!(view.pointer("/result/contacts/2/reach").is_none());
    stats.begin("after-clock-correction", Route::Nostr, [1;32], 103);
    assert!(contacts(&mut stats, 103)?.pointer("/result/contacts/0/reach").is_none());
    assert_eq!(contacts(&mut stats, 108)?.pointer("/result/contacts/0/reach/nostr"), Some(count));
    assert!(contacts(&mut stats, WINDOW.saturating_add(106))?.pointer("/result/contacts/0/reach").is_none());
    Ok(())
}

#[test]
fn tor_retry_replaces_failure_once_for_the_exact_address() -> Checked {
    let mut stats = Reach::default();
    stats.begin("t", Route::Tor, [8;32], 100);
    stats.event("onion", &json!({"op":"t","kind":"tor_failed","transport_failure":false}), 101);
    assert!(contacts(&mut stats, 102)?.pointer("/result/contacts/0/reach").is_none());
    stats.begin("t", Route::Tor, [8;32], 102);
    let failure = json!({"op":"t","kind":"tor_failed","transport_failure":true});
    stats.event("onion", &failure, 104);
    stats.event("onion", &failure, 105);
    let view = contacts(&mut stats, 105)?;
    assert_eq!(view.pointer("/result/contacts/0/reach/tor/failed"), Some(&json!(1)));
    assert_eq!(view.pointer("/result/contacts/1/reach/tor/last_failed"), Some(&json!(104)));
    assert!(view.pointer("/result/contacts/2/reach").is_none());
    stats.begin("t", Route::Tor, [8;32], 110);
    stats.event("onion", &json!({"op":"t","kind":"reply_signed"}), 113);
    stats.event("onion", &failure, 114);
    let view = contacts(&mut stats, 120)?;
    assert_eq!(view.pointer("/result/contacts/0/reach/tor/ok"), Some(&json!(1)));
    assert_eq!(view.pointer("/result/contacts/0/reach/tor/failed"), Some(&json!(0)));
    Ok(())
}

#[test]
fn expiry_requires_an_attempt_and_late_reply_corrects_the_result() -> Checked {
    let mut stats = Reach::default();
    stats.begin("blocked", Route::Glaux, [2;32], 100);
    for state in ["queue_busy", "queue_full", "waiting_relay", "expired"] {
        stats.event("published", &json!({"op":"blocked","delivery":state}), 101);
    }
    assert!(contacts(&mut stats, 102)?.pointer("/result/contacts/1/reach").is_none());
    stats.begin("payment", Route::Glaux, [2;32], 102);
    stats.event("published", &json!({"op":"payment","delivery":"waiting_relay","network_attempt":true}), 103);
    for state in ["expired","expired"] {
        stats.event("published", &json!({"op":"payment","delivery":state}), 103);
    }
    assert_eq!(contacts(&mut stats, 104)?.pointer("/result/contacts/1/reach/glaux/failed"), Some(&json!(1)));
    stats.event("events", &json!({"op":"payment","kind":"reply_held","from":hex::encode([2;32])}), 106);
    let view = contacts(&mut stats, 107)?;
    let row = view.pointer("/result/contacts/1/reach/glaux").ok_or("missing payment")?;
    assert_eq!(row, &json!({"ok":1,"failed":0,"last_ok":106}));
    Ok(())
}

#[test]
fn encrypted_observations_survive_restart_but_time_away_is_not_latency() -> Checked {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("reach-v1");
    {
        let mut stats = Reach::open(dir.clone(), &[1;32]);
        stats.begin("message", Route::GlauxChat, [2;32], 100);
        stats.event("published", &json!({"message":"message","state":"relay_accepted"}), 101);
        stats.poll();
        stats.begin("payment", Route::Glaux, [2;32], 102);
    }
    let bytes = std::fs::read(dir.join("state.bin"))?;
    assert!(!bytes.windows(64).any(|w| w == hex::encode([2;32]).as_bytes()));
    let mut stats = Reach::open(dir, &[1;32]);
    let event = json!({"op":"payment","from":hex::encode([2;32]),"kind":"reply_held"});
    stats.event("events", &event, 110);
    let view = contacts(&mut stats, 111)?;
    let record = view.pointer("/result/contacts/1/reach").ok_or("missing record")?;
    assert_eq!(record.pointer("/glaux_chat/ok"), Some(&json!(1)));
    assert!(record.pointer("/glaux_chat/last_ms").is_some());
    assert_eq!(record.pointer("/glaux/ok"), Some(&json!(1)));
    assert!(record.pointer("/glaux/last_ms").is_none());
    Ok(())
}

#[test]
fn corrupt_file_is_preserved_and_a_failed_save_cannot_hide_the_live_count() -> Checked {
    let root = tempfile::tempdir()?;
    let state = root.path().join("state.bin");
    let mut stats = Reach::open(root.path().into(), &[1;32]);
    stats.begin("t", Route::Tor, [8;32], 100);
    stats.event("onion", &json!({"op":"t","kind":"reply_held"}), 102);
    std::fs::create_dir(&state)?;
    stats.poll();
    stats.join();
    assert!(stats.dirty);
    assert_eq!(contacts(&mut stats, 105)?.pointer("/result/contacts/0/reach/tor/ok"), Some(&json!(1)));
    drop(stats);
    let dir = root.path().join("corrupted");
    std::fs::create_dir(&dir)?;
    std::fs::write(dir.join("state.bin"), b"broken")?;
    let mut bad = Reach::open(dir.clone(), &[2;32]);
    bad.begin("op", Route::Glaux, [2;32], 110);
    assert!(bad.file.is_none());
    drop(bad);
    assert_eq!(std::fs::read(dir.join("state.bin"))?, b"broken");
    Ok(())
}

#[test]
fn sample_count_and_wire_size_are_bounded() -> Checked {
    let mut stats = Reach::default();
    for n in 0..=KEEP {
        let id = format!("{n:064x}");
        stats.begin(&id, Route::GlauxChat, [2;32], 101);
        stats.event("published", &json!({"message":id,"state":"relay_accepted"}), 101);
    }
    assert_eq!(stats.samples.len(), KEEP);
    assert!(serde_json::to_vec(&stats.samples)?.len().saturating_add(44) <= MAX_FILE);
    Ok(())
}
