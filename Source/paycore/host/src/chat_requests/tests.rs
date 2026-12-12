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
            !bad.admits(&s, net, a)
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
    let plain = request("", a, b)?;
    s.receive(net, (a, plain.encode().ok().checked()?), 100)
        .checked()?;
    let next = s.items.last().checked()?.handle.clone();
    s.decide(&next, "block").ok().checked()?;
    assert!(s
        .receive(net, (a, another.encode().ok().checked()?), 100)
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
