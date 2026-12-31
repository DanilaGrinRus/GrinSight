use super::*;
use crate::checked::{Checked, TestResult};

#[test]
fn paired_chat_blocks_survive_reopen_and_do_not_migrate_declined_invitations() -> TestResult {
    let mut old = Saved::default();
    old.blocked.insert([1; 32]);
    let mut saved: Saved = serde_json::from_value(serde_json::to_value(old).checked()?).checked()?;
    assert!(saved.blocked_chat.is_empty());
    saved.set_chat_block([2; 32], Some([3; 32]), true).ok().checked()?;
    let mut reopened: Saved = serde_json::from_value(serde_json::to_value(saved).checked()?).checked()?;
    assert_eq!(reopened.blocked_chat, BTreeSet::from([[2; 32], [3; 32]]));
    reopened.set_chat_block([3; 32], Some([2; 32]), false).ok().checked()?;
    assert!(reopened.blocked_chat.is_empty());
    assert!(reopened.blocked.contains(&[1; 32]));
    reopened.blocked_chat.extend((0..255).map(|i| [i; 32]));
    let mut peer = [0xff; 32];
    peer[0] = 0;
    assert!(reopened.set_chat_block([0xff; 32], Some(peer), true).is_err());
    assert_eq!(reopened.blocked_chat.len(), 255);
    Ok(())
}

#[test]
fn changing_mode_never_discards_unseen_requests() -> TestResult {
    let (a, b) = ([1; 32], [2; 32]);
    let mut s = Saved { owner: b, epoch: random_id().ok().checked()?, ..Saved::default() };
    let code = issue_one(&mut s)?;
    let p = request(&code, a, b)?;
    s.receive(Network::Test, (a, p.encode().ok().checked()?), 100).checked()?;
    let handle = s.items.first().checked()?.handle.clone();
    let epoch = s.epoch.clone();
    for seen in [Value::Null, json!([]), json!(["old"]), json!([handle, handle])] {
        assert!(s.set_mode(Mode::Off, &seen, 101).is_err());
        assert!(s.mode == Mode::Card && s.epoch == epoch && s.items[0].phase == Phase::Incoming);
    }
    s.set_mode(Mode::Off, &json!([handle]), 102).ok().checked()?;
    assert!(s.mode == Mode::Off && s.items[0].phase != Phase::Incoming);
    Ok(())
}

fn issue_one(s: &mut Saved) -> TestResult<String> {
    let issued = s.issue(&json!({"epoch":s.epoch})).ok().checked()?;
    Ok(field(&issued, "code").to_owned())
}

fn remaining(s: &Saved) -> Option<u64> {
    let card = s.separate.first()?;
    card.limit.remaining(card.used)
}

fn request(code: &str, from: Key, to: Key) -> TestResult<Packet> {
    let mut p = Packet {
        network: Network::Test.name().into(),
        id: random_id().ok().checked()?,
        at: 100,
        accept: false,
        name: "Алиса".into(),
        text: "Привет".into(),
        address: String::new(),
        tag: String::new(),
        work: 0,
    };
    p.prepare(Network::Test, code, from, to).ok().checked()?;
    Ok(p)
}

#[test]
fn card_limits_decisions_and_replays() -> TestResult {
    let (a, b) = ([1; 32], [2; 32]);
    let mut s = Saved {
        owner: b,
        epoch: random_id().ok().checked()?,
        ..Saved::default()
    };
    let net = Network::Test;
    let code = issue_one(&mut s)?;
    let p = request(&code, a, b)?;
    let frame = (a, p.encode().ok().checked()?);
    assert!(!frame.1.contains(&code));
    assert!(s.receive(Network::Main, frame.clone(), 100).is_none());
    assert!(s.receive(net, frame.clone(), 100 + TTL).is_none());
    assert!(s.receive(net, ([4; 32], frame.1.clone()), 100).is_none());
    assert!(s
        .receive(net, (a, request("", a, b)?.encode().ok().checked()?), 100)
        .is_none());
    let mut tamper = p.clone();
    tamper.text = "x".repeat(201);
    assert!(tamper.prepare(net, &code, a, b).is_err());
    tamper.text = "normal".into();
    tamper.name = "X\u{202e}Y".into();
    assert!(tamper.prepare(net, &code, a, b).is_err());
    // Choose a definitely invalid work nonce instead of relying on probability.
    let mut bad = p.clone();
    bad.work = (0..256)
        .find(|n| {
            bad.work = *n;
            bad.admits(&s, net, a, 100).is_none()
        })
        .checked()?;
    assert!(s
        .receive(net, (a, bad.encode().ok().checked()?), 100)
        .is_none());
    s.receive(net, frame.clone(), 100).checked()?;
    assert!(s.receive(net, frame.clone(), 100).is_none());
    let id = s.items.first().checked()?.handle.clone();
    s.decide(&id, "decline").ok().checked()?;
    assert!(s.receive(net, frame.clone(), 100).is_none());
    let another = request(&code, a, b)?;
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert!(s
        .receive(net, (a, another.encode().ok().checked()?), 100)
        .is_none());
    s.change_mode(Mode::Any, 100).ok().checked()?;
    // Anyone may ask now: a code that was revoked is no worse than none, and gives nothing.
    s.receive(net, (a, another.encode().ok().checked()?), 100)
        .checked()?;
    let revoked = s.items.last().checked()?.clone();
    assert!(revoked.proof.is_none() && revoked.packet.tag.is_empty());
    s.decide(&revoked.handle, "decline").ok().checked()?;
    let plain = request("", a, b)?;
    s.receive(net, (a, plain.encode().ok().checked()?), 100)
        .checked()?;
    let next = s.items.last().checked()?.handle.clone();
    s.decide(&next, "block").ok().checked()?;
    assert!(s
        .receive(net, (a, request("", a, b)?.encode().ok().checked()?), 100)
        .is_none());
    s.change_mode(Mode::Off, 100).ok().checked()?;
    assert!(s
        .receive(
            net,
            ([3; 32], request("", [3; 32], b)?.encode().ok().checked()?),
            100
        )
        .is_none());
    Ok(())
}

#[test]
fn only_the_recipient_can_complete_the_exact_request() -> TestResult {
    let (a, b) = ([1; 32], [2; 32]);
    let mut s = Saved {
        owner: a,
        ..Saved::default()
    };
    let packet = request("", a, b)?;
    let receipt = packet.receipt().encode().ok().checked()?;
    s.items.push(Item {
        peer: b,
        packet,
        handle: "local".into(),
        name: "Bob".into(),
        address: String::new(),
        phase: Phase::Sent,
        proof: None,
        friend: false,
    });
    let net = Network::Test;
    assert!(s.receive(net, ([3; 32], receipt.clone()), 100).is_none());
    assert!(s
        .receive(
            net,
            (b, request("", a, b)?.receipt().encode().ok().checked()?),
            100
        )
        .is_none());
    s.receive(net, (b, receipt.clone()), 100).checked()?;
    assert!(s.receive(net, (b, receipt), 100).is_none());
    assert!(s.items.first().checked()?.phase == Phase::Completing);
    Ok(())
}

#[test]
fn legacy_ten_per_code_across_replay_expiry_and_encrypted_reopen() -> TestResult {
    let (_home, places, secrets) =
        crate::module_file::fixture(crate::connection::Route::pending(1))?;
    let owner = [99; 32];
    let net = Network::Test;
    let code = random_id().ok().checked()?;
    let legacy = json!({"owner":owner,"code":code,"mode":"card","items":[],"since":0,"blocked":[]});
    let mut partial = legacy.clone();
    partial["card_used"] = json!(7);
    let mut migrated: Saved = serde_json::from_value(partial).checked()?;
    migrated.upgrade_cards().ok().checked()?;
    migrated.upgrade_cards().ok().checked()?;
    assert_eq!(migrated.separate.len(), 1);
    let restored: Saved =
        serde_json::from_value(serde_json::to_value(&migrated).checked()?).checked()?;
    assert_eq!(remaining(&restored), Some(3));
    assert_eq!(remaining(&migrated), Some(3));
    let mut s: Saved = serde_json::from_value(legacy).checked()?;
    s.upgrade_cards().ok().checked()?;
    assert_eq!(remaining(&s), Some(10));
    for n in 1..=10u8 {
        let from = [n; 32];
        let frame = (from, request(&code, from, owner)?.encode().ok().checked()?);
        s.receive(net, frame.clone(), 100).checked()?;
        assert!(s.receive(net, frame.clone(), 100).is_none());
        if n <= 5 {
            let id = s.items.last().checked()?.handle.clone();
            s.decide(&id, "decline").ok().checked()?;
            assert!(s.receive(net, frame, 100).is_none());
        }
        assert_eq!(remaining(&s), Some(10u64.saturating_sub(u64::from(n))));
    }
    let mut service = Service::new(&places, &secrets);
    service.save(s).ok().checked()?;
    drop(service);
    let reopened = Service::new(&places, &secrets);
    let mut s: Saved = reopened.file.as_ref().checked()?.load().checked()?;
    assert_eq!(remaining(&s), Some(0));
    let next = [45; 32];
    let overflow = (next, request(&code, next, owner)?.encode().ok().checked()?);
    assert!(s.receive(net, overflow.clone(), 100).is_none());
    let mut expired = s.clone();
    expired.items.clear();
    assert_eq!(remaining(&expired), Some(0));
    s.change_mode(Mode::Card, 100).ok().checked()?;
    let code = issue_one(&mut s)?;
    assert_eq!(remaining(&s), Some(1));
    assert_eq!(
        s.status(Network::Test)
            .ok()
            .checked()?
            .pointer("/incoming")
            .checked()?
            .as_array()
            .checked()?
            .len(),
        5
    );
    assert!(s.receive(net, overflow, 100).is_none());
    let valid = (next, request(&code, next, owner)?.encode().ok().checked()?);
    s.receive(net, valid, 100).checked()?;
    assert_eq!(remaining(&s), Some(0));
    Ok(())
}

#[test]
fn changing_the_cap_never_refills_a_card() -> TestResult {
    let owner = [90; 32];
    let net = Network::Test;
    let mut s = Saved {
        owner,
        epoch: random_id().ok().checked()?,
        ..Saved::default()
    };
    let code = issue_one(&mut s)?;
    let make = |n: u8| -> TestResult<Invitation> {
        let key = [n; 32];
        Ok((key, request(&code, key, owner)?.encode().ok().checked()?))
    };
    let limit = |n: Value| json!({"code":code,"limit":n});
    assert_eq!(remaining(&s), Some(1));
    s.receive(net, make(1)?, 100).checked()?;
    assert!(s.receive(net, make(2)?, 100).is_none());
    for invalid in [
        json!(null),
        json!(-1),
        json!(0),
        json!(1.5),
        json!("2"),
        json!(2147483648u64),
        json!(false),
    ] {
        assert!(s.set_limit(&limit(invalid)).is_err());
    }
    assert_eq!(remaining(&s), Some(0));
    s.set_limit(&limit(json!(3))).ok().checked()?;
    assert_eq!(remaining(&s), Some(2));
    s.receive(net, make(2)?, 100).checked()?;
    s.set_limit(&limit(json!(1))).ok().checked()?;
    assert_eq!(remaining(&s), Some(0));
    s.set_limit(&limit(json!("unlimited"))).ok().checked()?;
    for n in 3..=12 {
        s.receive(net, make(n)?, 100).checked()?;
    }
    assert_eq!(remaining(&s), None);
    assert_eq!(s.separate.first().checked()?.used, 12);
    assert!(s.receive(net, make(3)?, 100).is_none());
    let no_code = request("", [13; 32], owner)?.encode().ok().checked()?;
    assert!(s.receive(net, ([13; 32], no_code), 100).is_none());
    s.set_limit(&limit(json!(14))).ok().checked()?;
    assert_eq!(remaining(&s), Some(2));
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert!(s.set_limit(&limit(json!("unlimited"))).is_err());
    assert!(s.separate.is_empty());
    Ok(())
}

#[test]
fn separate_cards_survive_restart_and_spend_only_the_matched_limit() -> TestResult {
    let (_home, places, secrets) =
        crate::module_file::fixture(crate::connection::Route::pending(1))?;
    let net = Network::Test;
    let owner = [91; 32];
    let epoch = random_id().ok().checked()?;
    let mut s = Saved {
        owner,
        epoch: epoch.clone(),
        ..Saved::default()
    };
    let adjust = |code: &str, n: Value| json!({"code":code,"limit":n});
    let a = issue_one(&mut s)?;
    let b = issue_one(&mut s)?;
    assert!(a != b && a != epoch && b != epoch);
    assert!(s.set_limit(&adjust(&epoch, json!(9))).is_err());
    assert!(s
        .set_limit(&json!({"code":a,"scope":"shared","limit":9}))
        .is_err());
    assert!(!s.status(Network::Test).ok().checked()?.to_string().contains(&a));
    let make = |code: &str, n: u8| -> TestResult<Invitation> {
        let key = [n; 32];
        Ok((key, request(code, key, owner)?.encode().ok().checked()?))
    };
    let frame = make(&a, 1)?;
    s.receive(net, frame.clone(), 100).checked()?;
    assert!(s.receive(net, make(&a, 2)?, 100).is_none());
    assert_eq!(remaining(&s), Some(0));
    assert!(s.receive(net, make(&epoch, 2)?, 100).is_none());
    let mut file = Service::new(&places, &secrets);
    file.save(s).ok().checked()?;
    drop(file);
    let reopened = Service::new(&places, &secrets);
    let mut s: Saved = reopened.file.as_ref().checked()?.load().checked()?;
    assert_eq!(remaining(&s), Some(0));
    s.receive(net, make(&b, 3)?, 100).checked()?;
    assert!(s.receive(net, make(&a, 4)?, 100).is_none());
    s.set_limit(&adjust(&a, json!("unlimited")))
        .ok()
        .checked()?;
    assert!(s.receive(net, frame, 100).is_none());
    s.receive(net, make(&a, 4)?, 100).checked()?;
    s.set_limit(&adjust(&a, json!(3))).ok().checked()?;
    let status = s.status(Network::Test).ok().checked()?;
    assert_eq!(status["cards"][0]["remaining"], 1);
    assert_eq!(status["cards"][1]["remaining"], 0);
    for key in ["code", "limit", "remaining", "used"] {
        assert!(status.get(key).is_none());
    }
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert!(s.separate.is_empty() && s.receive(net, make(&a, 5)?, 100).is_none());
    assert!(s.set_limit(&adjust(&a, json!(1))).is_err());
    assert!(s.issue(&json!({"epoch":epoch})).is_err());
    assert_eq!(s.items.len(), 3);
    Ok(())
}

#[test]
fn upgrade_preserves_both_old_kinds_of_cards_across_encrypted_restart() -> TestResult {
    let (_home, places, secrets) =
        crate::module_file::fixture(crate::connection::Route::pending(1))?;
    let owner = [95; 32];
    let old = random_id().ok().checked()?;
    let other = random_id().ok().checked()?;
    let snapshot = json!({
        "owner":owner, "mode":"card", "code":old, "card_limit":{"Count":4}, "card_used":3,
        "separate":[{"handle":random_id().ok().checked()?,"code":other,"limit":"Unlimited","used":15}],
        "items":[], "since":0, "blocked":[]
    });
    let mut service = Service::new(&places, &secrets);
    let file = service.file.as_ref().checked()?;
    file.save(&snapshot).checked()?;
    let mut migrated: Saved = file.load().checked()?;
    migrated.upgrade_cards().ok().checked()?;
    service.save(migrated).ok().checked()?;
    drop(service);
    let reopened = Service::new(&places, &secrets);
    let mut s: Saved = reopened.file.as_ref().checked()?.load().checked()?;
    s.upgrade_cards().ok().checked()?;
    assert_eq!(s.separate.len(), 2);
    let fresh = issue_one(&mut s)?;
    let make = |code: &str, n: u8| -> TestResult<Invitation> {
        let key = [n; 32];
        Ok((key, request(code, key, owner)?.encode().ok().checked()?))
    };
    s.receive(Network::Test, make(&old, 1)?, 100).checked()?;
    assert!(s.receive(Network::Test, make(&old, 2)?, 100).is_none());
    s.receive(Network::Test, make(&other, 2)?, 100).checked()?;
    s.receive(Network::Test, make(&fresh, 3)?, 100).checked()?;
    let status = s.status(Network::Test).ok().checked()?;
    assert_eq!(status["cards"][0]["used"], 16);
    assert_eq!(status["cards"][1]["used"], 4);
    assert_eq!(status["cards"][2]["used"], 1);
    Ok(())
}

#[test]
fn issuing_never_evicts_a_live_invitation() -> TestResult {
    let mut s = Saved {
        epoch: random_id().ok().checked()?,
        ..Saved::default()
    };
    let args = json!({"epoch":s.epoch,"limit":1});
    for _ in 0..MAX_SEPARATE {
        s.issue(&args).ok().checked()?;
    }
    assert!(s.issue(&args).is_err());
    let old = s.separate.first_mut().checked()?;
    old.used = 1;
    let expired = old.code.clone();
    s.issue(&args).ok().checked()?;
    assert_eq!(s.separate.len(), MAX_SEPARATE);
    assert!(!s.separate.iter().any(|c| c.code == expired));
    s.change_mode(Mode::Any, 100).ok().checked()?;
    assert!(s.separate.is_empty());
    Ok(())
}

// The list of `fly-safe-display` and the line and paragraph separators.
const NEVER_DRAWN: [(u32, u32); 15] = [
    (0x00AD, 0x00AD), (0x034F, 0x034F), (0x061C, 0x061C), (0x115F, 0x1160), (0x17B4, 0x17B5), (0x180B, 0x180F),
    (0x200B, 0x200F), (0x2028, 0x202E), (0x2060, 0x206F), (0x3164, 0x3164), (0xFEFF, 0xFEFF), (0xFFA0, 0xFFA0),
    (0xFFF9, 0xFFFB), (0x1D173, 0x1D17A), (0xE0000, 0xE007F),
];

#[test]
fn request_name_and_text_refuse_every_character_that_is_never_drawn() -> TestResult {
    let sent = |name: &str, text: &str| -> TestResult<bool> {
        let mut p = request("", [1; 32], [2; 32])?;
        p.name = name.into();
        p.text = text.into();
        Ok(p.prepare(Network::Test, "", [1; 32], [2; 32]).is_ok())
    };
    assert!(sent("paypal", "hello")?);
    for c in NEVER_DRAWN.into_iter().flat_map(|(first, last)| first..=last).filter_map(char::from_u32) {
        assert!(!wire::valid_name(&format!("pay{c}pal")), "U+{:04X}", u32::from(c));
        assert!(!wire::valid_name(&c.to_string()), "U+{:04X}", u32::from(c));
        assert!(!sent("paypal", &format!("hel{c}lo"))?, "U+{:04X}", u32::from(c));
    }
    for text in ["Алиса Ёлкина", "山田太郎", "김철수", "Zoe\u{308} \u{1f600}\u{fe0f}", "أحمد"] {
        assert!(wire::valid_name(text), "{text}");
        assert!(sent(text, text)?, "{text}");
    }
    Ok(())
}

// "From anyone" costs a stranger nothing but a new key for each request. Requests declined by the
// owner stay as records for a week; strangers may not take every place there is with them. The
// last places are kept for people the owner gave an invitation code to.
#[test]
fn requests_of_strangers_leave_room_for_an_invited_person() -> TestResult {
    let owner = [2; 32];
    let net = Network::Test;
    let mut s = Saved { owner, mode: Mode::Any, ..Saved::default() };
    let stranger = |n: u16| -> Key {
        let mut key = [7; 32];
        key[..2].copy_from_slice(&n.to_be_bytes());
        key
    };
    for n in 0..512u16 {
        let from = stranger(n);
        let _ = s.receive(net, (from, request("", from, owner)?.encode().ok().checked()?), 100);
        // the owner declines every one of them, a screen at a time
        if s.items.iter().filter(|i| i.phase == Phase::Incoming).count() == 64 {
            let shown: Vec<String> = s.items.iter().filter(|i| i.phase == Phase::Incoming).map(|i| i.handle.clone()).collect();
            for handle in shown {
                s.decide(&handle, "decline").ok().checked()?;
            }
        }
    }
    assert!(s.items.len() >= 448, "the strangers' requests were taken while there was room: {}", s.items.len());
    // the owner has had enough: by invitation only from now on
    let shown: Vec<Value> = s.items.iter().filter(|i| i.phase == Phase::Incoming).map(|i| json!(i.handle)).collect();
    s.set_mode(Mode::Card, &Value::Array(shown), 100).ok().checked()?;
    let code = issue_one(&mut s)?;
    let invited = [9; 32];
    let asked = s.receive(net, (invited, request(&code, invited, owner)?.encode().ok().checked()?), 100);
    assert!(asked.is_some(), "the invited person's request was refused: {} records", s.items.len());
    assert!(s.items.iter().any(|i| i.peer == invited && i.phase == Phase::Incoming));
    Ok(())
}

fn stranger(n: u16) -> Key {
    let mut key = [7; 32];
    key[..2].copy_from_slice(&n.to_be_bytes());
    key
}

fn ask(s: &mut Saved, from: Key, now: u64) -> TestResult<Option<()>> {
    let owner = s.owner;
    Ok(s.receive(Network::Test, (from, request("", from, owner)?.encode().ok().checked()?), now))
}

fn waiting(s: &Saved, peer: Key) -> bool {
    s.items.iter().any(|i| i.peer == peer && i.phase == Phase::Incoming)
}

fn count(s: &Saved, phase: Phase) -> usize {
    s.items.iter().filter(|i| i.phase == phase).count()
}

// "From anyone": when the places for uninvited requests are taken, a new request is no longer
// refused. It takes the place of the uninvited request that has waited longest for the owner.
#[test]
fn a_new_request_from_anyone_displaces_the_longest_waiting_one() -> TestResult {
    let mut s = Saved { owner: [2; 32], mode: Mode::Any, ..Saved::default() };
    // 448 requests of strangers: the owner declined six screens, the seventh is waiting
    for n in 0..448u16 {
        ask(&mut s, stranger(n), 100)?.checked()?;
        if n < 384 && count(&s, Phase::Incoming) == 64 {
            let shown: Vec<String> = s.items.iter().filter(|i| i.phase == Phase::Incoming).map(|i| i.handle.clone()).collect();
            for handle in shown {
                s.decide(&handle, "decline").ok().checked()?;
            }
        }
    }
    assert_eq!((s.items.len(), count(&s, Phase::Closed), count(&s, Phase::Incoming)), (448, 384, 64));
    let real = [9; 32];
    assert!(ask(&mut s, real, 100)?.is_some(), "a real request was refused because strangers hold every place");
    assert!(waiting(&s, real));
    assert!(!s.items.iter().any(|i| i.peer == stranger(384)), "the longest waiting stranger keeps its place");
    assert!(waiting(&s, stranger(385)) && waiting(&s, stranger(447)));
    // nothing grew, and no decision of the owner was given up for it
    assert_eq!((s.items.len(), count(&s, Phase::Closed), count(&s, Phase::Incoming)), (448, 384, 64));

    // a flood cannot turn the whole screen over at once: one place a minute
    assert!(ask(&mut s, stranger(1000), 110)?.is_none());
    assert!(waiting(&s, stranger(385)) && waiting(&s, real));
    assert!(ask(&mut s, stranger(1000), 100 + DISPLACE_EVERY)?.is_some());
    assert!(!waiting(&s, stranger(385)) && waiting(&s, stranger(386)) && waiting(&s, real));
    // one key holds one place: its second request displaces nobody, whenever it comes
    assert!(ask(&mut s, stranger(1000), 100 + 3 * DISPLACE_EVERY)?.is_none());
    assert!(waiting(&s, stranger(386)));
    assert_eq!((s.items.len(), count(&s, Phase::Closed), count(&s, Phase::Incoming)), (448, 384, 64));
    Ok(())
}

// By invitation only: a request that finds the list full waits for the owner's
// decisions; one refused for another reason does not.
#[test]
fn a_request_refused_for_want_of_room_is_told_from_the_rest() -> TestResult {
    let (owner, net) = ([2; 32], Network::Test);
    let mut s = Saved { owner, mode: Mode::Any, ..Saved::default() };
    for n in 0..64u16 { ask(&mut s, stranger(n), 100)?.checked()?; }
    s.mode = Mode::Card;
    s.epoch = random_id().ok().checked()?;
    let code = issue_one(&mut s)?;
    let packet = |from: Key| -> TestResult<Invitation> { Ok((from, request(&code, from, owner)?.encode().ok().checked()?)) };
    let late = packet([9; 32])?;
    s.mode = Mode::Any;
    let uninvited = ([9; 32], request("", [9; 32], owner)?.encode().ok().checked()?);
    assert!(!s.waits_for_room(net, &uninvited, 100), "'from anyone' makes room by itself");
    assert!(s.waits_for_room(net, &late, 100), "one with a code takes nobody's place, and is not lost");
    s.mode = Mode::Card;
    assert!(!s.waits_for_room(net, &uninvited, 100), "nobody without a card takes a place");
    assert!(s.receive(net, late.clone(), 100).is_none());
    assert!(s.waits_for_room(net, &late, 100));
    assert!(!s.waits_for_room(net, &packet(stranger(3))?, 100), "its sender is on the list already");
    assert!(!s.waits_for_room(net, &packet(owner)?, 100));
    assert!(!s.waits_for_room(net, &([9; 32], "gs-invite-v1:{}".into()), 100));
    s.blocked.insert([9; 32]);
    assert!(!s.waits_for_room(net, &late, 100));
    s.blocked.remove(&[9; 32]);
    let shown = s.items.iter().find(|i| i.phase == Phase::Incoming).map(|i| i.handle.clone()).checked()?;
    s.decide(&shown, "decline").ok().checked()?;
    assert!(!s.waits_for_room(net, &late, 100), "there is room now");
    Ok(())
}

// What did not fit even among the postponed is asked of the relay again, once
// there is room and not at every step.
#[test]
fn requests_left_at_the_relay_are_asked_for_again() -> TestResult {
    let (_home, mut places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
    let hands = fly_paycore_clock::FakeClock::new();
    places.clock = hands.clock();
    let mut service = Service::new(&places, &secrets);
    assert!(!service.asks_again());
    service.left_at_relay = true;
    service.put_off = (0..MAX_PUT_OFF as u16).map(|n| (stranger(n), String::new())).collect();
    assert!(!service.asks_again(), "no room yet");
    service.put_off.pop();
    assert!(service.asks_again() && service.asks_again(), "until the listener was closed");
    service.asked_again = Some(hands.clock().now());
    assert!(!service.asks_again(), "not at once");
    hands.advance(Duration::from_secs(59));
    assert!(!service.asks_again(), "nor before the minute is over");
    hands.advance(Duration::from_secs(1));
    assert!(service.asks_again());
    Ok(())
}

/// A step that could not be saved is tried again after ten seconds and not at
/// every look; otherwise there is a step each second.
#[test]
fn a_step_that_was_not_saved_is_tried_again_after_a_while() -> TestResult {
    let hands = fly_paycore_clock::FakeClock::new();
    let (_home, mut places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
    places.clock = hands.clock();
    let mut service = Service::new(&places, &secrets);
    assert!(!service.rests());
    assert!(service.rests(), "twice in one second");
    service.failed = Some(hands.clock().now());
    for _ in 0..9 {
        hands.advance(Duration::from_secs(1));
        assert!(service.rests(), "too early after the failure");
    }
    hands.advance(Duration::from_secs(1));
    assert!(!service.rests() && service.failed.is_none());
    hands.advance(Duration::from_secs(1));
    assert!(!service.rests());
    Ok(())
}

// The 65th waits, and comes in as soon as the owner has decided on one.
#[test]
fn a_request_put_off_comes_in_when_there_is_room() -> TestResult {
    let (owner, net) = ([2; 32], Network::Test);
    let mut s = Saved { owner, mode: Mode::Any, ..Saved::default() };
    for n in 0..64u16 { ask(&mut s, stranger(n), 100)?.checked()?; }
    s.mode = Mode::Card;
    s.epoch = random_id().ok().checked()?;
    let code = issue_one(&mut s)?;
    let late = ([9; 32], request(&code, [9; 32], owner)?.encode().ok().checked()?);
    let mut put_off = vec![];
    assert!(!s.receive_all(net, vec![late.clone(), late.clone()], &mut put_off, 100));
    assert_eq!(put_off.len(), 1, "one place for a sender");
    // the owner gives out another code: the request with it takes the place
    s.separate.clear();
    let code = issue_one(&mut s)?;
    let newer = ([9; 32], request(&code, [9; 32], owner)?.encode().ok().checked()?);
    assert!(!s.receive_all(net, vec![newer.clone(), late], &mut put_off, 100));
    assert!(put_off == [newer]);
    let shown = s.items.iter().find(|i| i.phase == Phase::Incoming).map(|i| i.handle.clone()).checked()?;
    s.decide(&shown, "decline").ok().checked()?;
    let again = std::mem::take(&mut put_off);
    assert!(s.receive_all(net, again, &mut put_off, 100));
    assert!(put_off.is_empty() && waiting(&s, [9; 32]));
    Ok(())
}

#[test]
fn displacement_keeps_decisions_blocks_and_invited_requests() -> TestResult {
    let owner = [2; 32];
    let net = Network::Test;
    let mut s = Saved { owner, mode: Mode::Any, ..Saved::default() };
    let handle = |s: &Saved, peer: Key| s.items.iter().find(|i| i.peer == peer).map(|i| i.handle.clone());
    let (blocked, declined, accepted) = (stranger(1), stranger(2), stranger(3));
    ask(&mut s, blocked, 100)?.checked()?;
    let declined_frame = (declined, request("", declined, owner)?.encode().ok().checked()?);
    s.receive(net, declined_frame.clone(), 100).checked()?;
    ask(&mut s, accepted, 100)?.checked()?;
    s.decide(&handle(&s, blocked).checked()?, "block").ok().checked()?;
    s.decide(&handle(&s, declined).checked()?, "decline").ok().checked()?;
    s.decide(&handle(&s, accepted).checked()?, "accept").ok().checked()?;
    for n in 100..164u16 {
        ask(&mut s, stranger(n), 100)?.checked()?;
    }
    assert_eq!(count(&s, Phase::Incoming), 64);
    // every place turns over, a minute at a time
    let mut now = 100;
    for n in 200..264u16 {
        now += DISPLACE_EVERY;
        assert!(ask(&mut s, stranger(n), now)?.is_some());
    }
    assert!((100..164).all(|n| !waiting(&s, stranger(n))) && (200..264).all(|n| waiting(&s, stranger(n))));
    // what the owner decided is still there
    assert!(s.blocked.contains(&blocked));
    assert!(s.items.iter().any(|i| i.peer == blocked && i.phase == Phase::Closed));
    assert!(s.items.iter().any(|i| i.peer == declined && i.phase == Phase::Closed));
    assert!(s.items.iter().any(|i| i.peer == accepted && i.phase == Phase::Approving));
    assert_eq!(s.items.len(), 67);
    // the blocked key does not come back through a freed place, nor does the declined request
    now += DISPLACE_EVERY;
    assert!(ask(&mut s, blocked, now)?.is_none());
    assert!(s.receive(net, declined_frame, now).is_none());
    assert!(waiting(&s, stranger(200)), "a refused sender displaced a waiting request");

    // by invitation nothing is displaced: the 65th invited request waits for the owner as before
    let shown: Vec<Value> = s.items.iter().filter(|i| i.phase == Phase::Incoming).map(|i| json!(i.handle)).collect();
    s.set_mode(Mode::Card, &Value::Array(shown), now).ok().checked()?;
    let issued = s.issue(&json!({"epoch":s.epoch,"limit":"unlimited"})).ok().checked()?;
    let code = field(&issued, "code").to_owned();
    let invite = |s: &mut Saved, n: u16, at: u64| -> TestResult<Option<()>> {
        let mut p = request(&code, stranger(n), owner)?;
        p.at = at;
        p.prepare(net, &code, stranger(n), owner).ok().checked()?;
        Ok(s.receive(net, (stranger(n), p.encode().ok().checked()?), at))
    };
    for n in 300..364u16 {
        invite(&mut s, n, now)?.checked()?;
    }
    assert!(invite(&mut s, 364, now + 10 * DISPLACE_EVERY)?.is_none());
    assert!((300..364).all(|n| waiting(&s, stranger(n))));
    Ok(())
}

/// Requests sent while the inbox was closed stay outside when it is opened to
/// anyone, those with the code of an earlier card too. One with a code that
/// lets in is taken by the code alone, and clocks may differ a little.
#[test]
fn what_came_to_a_closed_inbox_stays_outside_whatever_code_it_carries() -> TestResult {
    let (a, b) = ([1; 32], [2; 32]);
    let gone = "0".repeat(32);
    for (code, at, since, taken) in [
        ("", 100, 100 + SKEW + 1, false), (gone.as_str(), 100, 100 + SKEW + 1, false),
        ("", 100, 100 + SKEW, true), (gone.as_str(), 100, 100 + SKEW, true),
    ] {
        let mut s = Saved { owner: b, mode: Mode::Any, since, ..Saved::default() };
        let mut p = request(code, a, b)?;
        assert_eq!(p.at, at);
        if !code.is_empty() { assert!(!p.tag.is_empty()); }
        p.accept = false;
        let packet = (a, p.encode().ok().checked()?);
        assert_eq!(s.waits_for_room(Network::Test, &packet, since), false);
        assert_eq!(s.receive(Network::Test, packet, since).is_some(), taken, "{code:?} since {since}");
    }
    let mut s = Saved { owner: b, epoch: random_id().ok().checked()?, ..Saved::default() };
    let code = issue_one(&mut s)?;
    s.since = 100_000;
    assert!(s.receive(Network::Test, (a, request(&code, a, b)?.encode().ok().checked()?), 100_000).is_some());
    Ok(())
}
