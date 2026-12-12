use super::*;
use crate::checked::{Checked, TestResult};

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
        code: random_id().ok().checked()?,
        ..Saved::default()
    };
    let net = Network::Test;
    let p = request(&s.code, a, b)?;
    let frame = (a, p.encode().ok().checked()?);
    assert!(!frame.1.contains(&s.code));
    assert!(s.receive(Network::Main, frame.clone(), 100).is_none());
    assert!(s.receive(net, frame.clone(), 100 + TTL).is_none());
    assert!(s.receive(net, ([4; 32], frame.1.clone()), 100).is_none());
    assert!(s
        .receive(net, (a, request("", a, b)?.encode().ok().checked()?), 100)
        .is_none());
    let mut tamper = p.clone();
    tamper.text = "x".repeat(201);
    assert!(tamper.prepare(net, &s.code, a, b).is_err());
    tamper.text = "normal".into();
    tamper.name = "X\u{202e}Y".into();
    assert!(tamper.prepare(net, &s.code, a, b).is_err());
    // Choose a definitely invalid work nonce instead of relying on probability.
    let mut bad = p.clone();
    bad.work = (0..256)
        .find(|n| {
            bad.work = *n;
            bad.admits(&s, net, a).is_none()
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
    let another = request(&s.code, a, b)?;
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert!(s
        .receive(net, (a, another.encode().ok().checked()?), 100)
        .is_none());
    s.change_mode(Mode::Any, 100).ok().checked()?;
    assert!(s
        .receive(net, (a, another.encode().ok().checked()?), 100)
        .is_none());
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
    let migrated: Saved = serde_json::from_value(partial).checked()?;
    assert_eq!(migrated.remaining(), Some(3));
    let mut s: Saved = serde_json::from_value(legacy).checked()?;
    assert_eq!(s.remaining(), Some(10));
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
        assert_eq!(s.remaining(), Some(10u64.saturating_sub(u64::from(n))));
    }
    let mut service = Service::new(&places, &secrets);
    service.save(s).ok().checked()?;
    drop(service);
    let reopened = Service::new(&places, &secrets);
    let mut s: Saved = reopened.file.as_ref().checked()?.load().checked()?;
    assert_eq!(s.remaining(), Some(0));
    let next = [45; 32];
    let overflow = (next, request(&code, next, owner)?.encode().ok().checked()?);
    assert!(s.receive(net, overflow.clone(), 100).is_none());
    let mut expired = s.clone();
    expired.items.clear();
    assert_eq!(expired.remaining(), Some(0));
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert_eq!(s.remaining(), Some(1));
    assert_eq!(
        s.status()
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
    let valid = (
        next,
        request(&s.code, next, owner)?.encode().ok().checked()?,
    );
    s.receive(net, valid, 100).checked()?;
    assert_eq!(s.remaining(), Some(0));
    Ok(())
}

#[test]
fn changing_the_cap_never_refills_a_shared_card() -> TestResult {
    let owner = [90; 32];
    let net = Network::Test;
    let code = random_id().ok().checked()?;
    let mut s = Saved {
        owner,
        code: code.clone(),
        ..Saved::default()
    };
    let make = |n: u8| -> TestResult<Invitation> {
        let key = [n; 32];
        Ok((key, request(&code, key, owner)?.encode().ok().checked()?))
    };
    let limit = |n: Value| json!({"code":code,"limit":n});
    assert_eq!(s.remaining(), Some(1));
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
    assert_eq!(s.remaining(), Some(0));
    s.set_limit(&limit(json!(3))).ok().checked()?;
    assert_eq!(s.remaining(), Some(2));
    s.receive(net, make(2)?, 100).checked()?;
    s.set_limit(&limit(json!(1))).ok().checked()?;
    assert_eq!(s.remaining(), Some(0));
    s.set_limit(&limit(json!("unlimited"))).ok().checked()?;
    for n in 3..=12 {
        s.receive(net, make(n)?, 100).checked()?;
    }
    assert_eq!(s.remaining(), None);
    assert_eq!(s.card_used, 12);
    assert!(s.receive(net, make(3)?, 100).is_none());
    let no_code = request("", [13; 32], owner)?.encode().ok().checked()?;
    assert!(s.receive(net, ([13; 32], no_code), 100).is_none());
    s.set_limit(&limit(json!(14))).ok().checked()?;
    assert_eq!(s.remaining(), Some(2));
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert!(s.set_limit(&limit(json!("unlimited"))).is_err());
    assert_eq!(s.remaining(), Some(1));
    Ok(())
}

#[test]
fn separate_cards_survive_restart_and_spend_only_the_matched_limit() -> TestResult {
    let (_home, places, secrets) =
        crate::module_file::fixture(crate::connection::Route::pending(1))?;
    let net = Network::Test;
    let owner = [91; 32];
    let shared = random_id().ok().checked()?;
    let mut s = Saved {
        owner,
        code: shared.clone(),
        ..Saved::default()
    };
    let adjust = |code: &str, n: Value| json!({"code":code,"scope":"card","limit":n});
    let issue = |s: &mut Saved| -> TestResult<String> {
        let v = s
            .set_limit(&adjust(&shared, json!(1)))
            .ok()
            .checked()?
            .checked()?;
        Ok(field(&v, "code").to_owned())
    };
    let a = issue(&mut s)?;
    let b = issue(&mut s)?;
    assert!(a != b && a != shared && b != shared);
    assert!(!s.status().ok().checked()?.to_string().contains(&a));
    let make = |code: &str, n: u8| -> TestResult<Invitation> {
        let key = [n; 32];
        Ok((key, request(code, key, owner)?.encode().ok().checked()?))
    };
    let frame = make(&a, 1)?;
    s.receive(net, frame.clone(), 100).checked()?;
    assert!(s.receive(net, make(&a, 2)?, 100).is_none());
    assert_eq!(s.remaining(), Some(1));
    s.receive(net, make(&shared, 2)?, 100).checked()?;
    let mut file = Service::new(&places, &secrets);
    file.save(s).ok().checked()?;
    drop(file);
    let reopened = Service::new(&places, &secrets);
    let mut s: Saved = reopened.file.as_ref().checked()?.load().checked()?;
    assert_eq!(s.remaining(), Some(0));
    s.receive(net, make(&b, 3)?, 100).checked()?;
    assert!(s.receive(net, make(&a, 4)?, 100).is_none());
    assert!(s
        .set_limit(&adjust(&a, json!("unlimited")))
        .ok()
        .checked()?
        .is_none());
    assert!(s.receive(net, frame, 100).is_none());
    s.receive(net, make(&a, 4)?, 100).checked()?;
    s.set_limit(&adjust(&a, json!(3))).ok().checked()?;
    let status = s.status().ok().checked()?;
    assert_eq!(status["cards"][0]["remaining"], 1);
    assert_eq!(status["cards"][1]["remaining"], 0);
    assert_eq!(status["remaining"], 0);
    assert!(s
        .set_limit(&json!({"scope":"invalid","code":shared,"limit":2}))
        .is_err());
    s.change_mode(Mode::Card, 100).ok().checked()?;
    assert!(s.separate.is_empty() && s.receive(net, make(&a, 5)?, 100).is_none());
    assert!(s.set_limit(&adjust(&a, json!(1))).is_err());
    assert_eq!(s.items.len(), 4);
    Ok(())
}

#[test]
fn issuing_never_evicts_a_live_invitation() -> TestResult {
    let mut s = Saved {
        code: random_id().ok().checked()?,
        ..Saved::default()
    };
    let args = json!({"code":s.code,"scope":"card","limit":1});
    for _ in 0..MAX_SEPARATE {
        s.set_limit(&args).ok().checked()?;
    }
    assert!(s.set_limit(&args).is_err());
    let old = s.separate.first_mut().checked()?;
    old.used = 1;
    let expired = old.code.clone();
    s.set_limit(&args).ok().checked()?;
    assert_eq!(s.separate.len(), MAX_SEPARATE);
    assert!(!s.separate.iter().any(|c| c.code == expired));
    s.change_mode(Mode::Any, 100).ok().checked()?;
    assert!(s.separate.is_empty());
    Ok(())
}
