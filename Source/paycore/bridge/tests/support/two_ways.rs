//! One person, two ways: GlauxMail first, the relays in reserve (ADR-097).
use super::*;
use fly_paycore_bridge::ports::GlauxControl;
use fly_paycore_bridge::{ContactChannel, PersonRoutes};

/// The same stand-in mailbox, whose letters are those of GlauxMail.
#[derive(Clone)]
struct Direct(Post);

impl Mailbox for Direct {
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        let mut letter = self.0.seal(to, text)?;
        letter.bytes = [fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC, &letter.bytes].concat();
        Ok(letter)
    }
    fn publish(&mut self, letter: &Envelope) -> Published {
        let mut plain = letter.clone();
        plain.bytes = letter.bytes.strip_prefix(fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC).unwrap_or_default().to_vec();
        self.0.publish(&plain)
    }
    fn next_incoming(&mut self) -> Option<Incoming> { self.0.next_incoming() }
    fn incoming_info(&mut self, id: &[u8; 32]) -> Result<(bool, Option<u64>), String> { self.0.incoming_info(id) }
    fn owns_incoming(&mut self, id: &[u8; 32]) -> Result<bool, String> {
        let post = self.0.0.borrow();
        let relay = post.relay.borrow();
        Ok(relay.stored.iter().any(|m| m.0 == *id && m.2 == post.me))
    }
    fn stop_reply(&mut self, id: &[u8; 32]) { self.0.stop_reply(id); }
    fn resend_reply(&mut self, id: &[u8; 32]) -> Option<Published> { self.0.resend_reply(id) }
    fn reply(&mut self, id: &[u8; 32], text: &str) -> Published { self.0.reply(id, text) }
    fn done(&mut self, id: &[u8; 32]) { self.0.done(id); }
}
impl GlauxControl for Direct {
    fn active(&self) -> bool { true }
    fn status(&self) -> Value { Value::Null }
    fn configure(&mut self, _: bool, _: &str, _: &str) -> Result<(), String> { Ok(()) }
    fn inspect_invite(&self, _: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> { Err("unused".into()) }
    fn update_contacts(&mut self, _: &[([u8; 32], String)]) {}
}

fn direct_key(seed: u8) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(&[seed + 100; 32]).verifying_key().to_bytes()
}

struct Pair { world: World, direct: Rc<RefCell<Relay>> }

impl Pair {
    fn new(auto_receive: bool) -> TestResult<Pair> {
        let mut world = world(auto_receive)?;
        let direct = Relay::new();
        direct.borrow_mut().next_id = 1_000;
        let pair = { join(&mut world.a, 2, &direct)?; join(&mut world.b, 1, &direct)?; Pair { world, direct } };
        pair.direct.borrow_mut().mode = Mode::Down;
        pair.world.a.hands.show(Instant::now());
        pair.world.b.hands.show(Instant::now());
        Ok(pair)
    }
    fn pay(&mut self) -> TestResult<Value> {
        self.world.a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string(), "deliver_to": hex(&direct_key(2))}))?.checked()
            .map_err(Into::into)
    }
    fn pump(&mut self) -> TestResult { self.world.a.rpc("paycore.delivery.pump", json!({"now": true}))?.checked()?; Ok(()) }
    /// A minute in which GlauxMail alone was tried.
    fn wait(&mut self) { let at = self.world.a.hands.clock().now(); self.world.a.hands.show(at + Duration::from_secs(61)); }
}

/// The wallet knows the other one by both keys, as one signed card names them.
fn join(w: &mut Wallet, other: u8, direct: &Rc<RefCell<Relay>>) -> TestResult {
    let me = direct_key(w.seed);
    let post = Direct(Post(Rc::new(RefCell::new(PostState {
        me, relay: direct.clone(), done: BTreeSet::new(), reply_store_full: false, answered_until: None,
        stopped: vec![], round: BTreeSet::new(), replies: BTreeMap::new(), seals: 0,
    }))));
    w.b()?.core_mut().contact_set_glaux(direct_key(other), "The same person", "glaux2:test", None).checked()?;
    w.b()?.set_glaux_mailbox(Box::new(post));
    let mut routes = PersonRoutes::default();
    for (key, glaux) in [(contact(other)?, false), (direct_key(other), true)] {
        assert!(routes.bind(key, ContactChannel {
            id: [other; 32], owner: [w.seed; 32], network: 1, encryption: [7; 32], destination: None, i2p_only: false,
            glaux, active: true, checked: true, moved: false, address: None,
        }));
    }
    w.b()?.set_person_routes(routes);
    Ok(())
}

#[test]
fn the_reserve_waits_a_minute_and_carries_the_same_request() -> TestResult {
    let mut pair = Pair::new(true)?;
    let sent = pair.pay()?;
    pair.pump()?;
    assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), 0, "GlauxMail is tried alone first");
    pair.wait();
    pair.pump()?;
    pair.pump()?;
    let relay = pair.world.relay.borrow();
    let letters: Vec<_> = relay.stored.iter().filter(|m| m.2 == contact(2).unwrap_or_default()).collect();
    assert_eq!(letters.len(), 1, "one letter, however often it is asked for");
    assert_eq!(letters.first().map(|m| m.3.as_str()), sent.get("slate").and_then(Value::as_str), "the very same request");
    Ok(())
}

#[test]
fn a_delivered_payment_never_goes_to_the_relays() -> TestResult {
    let mut pair = Pair::new(true)?;
    pair.direct.borrow_mut().mode = Mode::Up;
    pair.pay()?;
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), 0);
    Ok(())
}

#[test]
fn a_cancelled_payment_does_not_start_or_repeat_the_second_way() -> TestResult {
    let mut pair = Pair::new(true)?;
    let sent = pair.pay()?;
    pair.pump()?;
    pair.world.a.rpc("paycore.send.cancel", json!({"op": sent.get("op")}))?.checked()?;
    pair.wait();
    pair.pump()?;
    assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), 0);
    Ok(())
}

/// Cancelled when the second way was already tried and the relays were down:
/// nothing goes out when they are back.
#[test]
fn a_payment_cancelled_while_the_relays_are_down_never_leaves_by_them() -> TestResult {
    for cancelled in [false, true] {
        let mut pair = Pair::new(true)?;
        pair.direct.borrow_mut().mode = Mode::Silent;
        pair.world.relay.borrow_mut().mode = Mode::Down;
        let sent = pair.pay()?;
        pair.pump()?;
        pair.wait();
        pair.pump()?;
        if cancelled { pair.world.a.rpc("paycore.send.cancel", json!({"op": sent.get("op")}))?.checked()?; }
        pair.world.relay.borrow_mut().mode = Mode::Up;
        for _ in 0..3 { pair.wait(); pair.pump()?; }
        assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), usize::from(!cancelled), "cancelled {cancelled}");
    }
    Ok(())
}

/// The first way ran out, and the relays have the request or may still take it:
/// the owner is not told that it is over, or they would pay again.
#[test]
fn a_request_still_on_its_second_way_is_not_called_over() -> TestResult {
    let mut pair = Pair::new(true)?;
    pair.direct.borrow_mut().mode = Mode::Late;
    pair.world.relay.borrow_mut().mode = Mode::Down;
    let op = pair.pay()?.get("op").checked()?.clone();
    let told = |pair: &mut Pair| -> TestResult<(Value, Value)> {
        let all = pair.world.a.rpc("paycore.history", json!({}))?.checked()?;
        let row = all.get("sends").and_then(Value::as_array).checked()?.iter().find(|row| row.get("op") == Some(&op)).checked()?.clone();
        Ok((row.get("delivery").checked()?.clone(), row.get("delivery_expires_at").checked()?.clone()))
    };
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    assert_eq!(told(&mut pair)?.0, "waiting_relay", "the relays do not answer yet");
    pair.world.relay.borrow_mut().mode = Mode::Up;
    for _ in 0..3 { pair.wait(); pair.pump()?; }
    let (state, until) = told(&mut pair)?;
    assert_eq!((state, until.is_u64()), (json!("relay_accepted"), true));
    // both ways are over
    let mut pair = Pair::new(true)?;
    pair.direct.borrow_mut().mode = Mode::Late;
    pair.world.relay.borrow_mut().mode = Mode::Late;
    let op = pair.pay()?.get("op").checked()?.clone();
    for _ in 0..3 { pair.pump()?; pair.wait(); }
    let all = pair.world.a.rpc("paycore.history", json!({}))?.checked()?;
    let row = all.get("sends").and_then(Value::as_array).checked()?.iter().find(|row| row.get("op") == Some(&op)).checked()?.clone();
    assert_eq!(row.get("delivery"), Some(&json!("expired")));
    Ok(())
}

/// Both letters arrive, in either order: one answer, one signature, one output.
#[test]
fn a_request_that_came_both_ways_is_answered_and_signed_once() -> TestResult {
    for relays_first in [false, true] {
        for auto in [true, false] {
            let mut pair = Pair::new(auto)?;
            // GlauxMail delivers, but its receipt is lost
            pair.direct.borrow_mut().mode = Mode::Silent;
            let sent = pair.pay()?;
            let op = sent.get("op").checked()?.clone();
            pair.pump()?;
            pair.wait();
            pair.pump()?;
            assert_eq!((pair.direct.borrow().held_for(direct_key(2)), pair.world.relay.borrow().held_for(contact(2)?)), (1, 1));
            let held = if relays_first { Some(std::mem::take(&mut pair.direct.borrow_mut().stored)) } else { None };
            pair.direct.borrow_mut().mode = Mode::Up;
            let mut asked = 0;
            for round in 0..5 {
                if round == 1 { if let Some(letters) = &held { pair.direct.borrow_mut().stored.extend(letters.iter().cloned()); } }
                let events = pair.world.b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
                for event in events.get("events").and_then(Value::as_array).checked()? {
                    if event["kind"] != "needs_approval" { continue; }
                    asked += 1;
                    let drafted = pair.world.b.rpc("paycore.receive.draft", json!({"slate": event["slate"]}))?.checked()?;
                    pair.world.b.rpc("paycore.delivery.reply", json!({"id": event["id"], "slate": drafted.get("slate")}))?.checked()?;
                }
                pair.world.a.kinds()?;
            }
            assert_eq!(asked, usize::from(!auto), "relays first {relays_first}: the owner is asked once");
            let replies: BTreeSet<String> = pair.world.relay.borrow().stored.iter().chain(pair.direct.borrow().stored.iter())
                .filter(|m| m.2 == contact(1).unwrap_or_default() || m.2 == direct_key(1)).map(|m| m.3.clone()).collect();
            assert_eq!(replies.len(), 1, "relays first {relays_first}, auto {auto}: one answer, whichever way it goes");
            assert_eq!(status(&mut pair.world.a, &op)?.get("reply_held"), Some(&json!(true)));
            assert_eq!(pair.world.a.signatures()?, 0, "nothing is signed without the owner");
            let tx = pair.world.a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
            assert!(tx.get("tx").is_some());
            // whatever still comes from either side signs nothing more
            for _ in 0..3 { pair.world.b.kinds()?; pair.world.a.kinds()?; }
            assert_eq!(pair.world.a.signatures()?, 1, "relays first {relays_first}, auto {auto}");
        }
    }
    Ok(())
}

/// The other key of the same card may answer; a stranger's or an unlinked one may not.
#[test]
fn only_the_same_person_may_answer_the_other_way() -> TestResult {
    for linked in [true, false] {
        let mut pair = Pair::new(true)?;
        let sent = pair.pay()?;
        pair.pump()?;
        if !linked { pair.world.a.b()?.set_person_routes(PersonRoutes::default()); }
        let answer = pair.world.b.rpc("paycore.receive.draft", json!({"slate": sent.get("slate")}))?.checked()?;
        let text = answer.get("slate").and_then(Value::as_str).checked()?;
        pair.world.relay.borrow_mut().inject(contact(2)?, contact(1)?, text)?;
        pair.world.a.kinds()?;
        assert_eq!(status(&mut pair.world.a, sent.get("op").checked()?)?.get("reply_held"), Some(&json!(linked)), "{linked}");
    }
    Ok(())
}

/// A restart forgets the reserve: the same request may be left once more, never another one.
#[test]
fn after_a_restart_the_same_request_is_left_again() -> TestResult {
    let mut pair = Pair::new(true)?;
    pair.pay()?;
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    pair.world.a.restart()?;
    join(&mut pair.world.a, 2, &pair.direct.clone())?;
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    let relay = pair.world.relay.borrow();
    let texts: BTreeSet<_> = relay.stored.iter().filter(|m| m.2 == contact(2).unwrap_or_default()).map(|m| m.3.clone()).collect();
    assert_eq!(texts.len(), 1);
    Ok(())
}

fn say(w: &mut Wallet, to: u8, text: &str) -> TestResult {
    w.rpc("paycore.messages.send", json!({"key": hex(&direct_key(to)), "text": text}))?.checked()?;
    Ok(())
}
fn read(w: &mut Wallet, with: [u8; 32]) -> TestResult<Vec<String>> {
    let list = w.rpc("paycore.messages.list", json!({"key": hex(&with)}))?.checked()?;
    list.get("messages").and_then(Value::as_array).checked()?.iter()
        .map(|m| Ok(m.get("text").and_then(Value::as_str).checked()?.to_owned())).collect()
}

/// A letter GlauxMail could not take is left at the relays, and stands in the same conversation.
#[test]
fn a_letter_goes_the_second_way_into_the_same_conversation() -> TestResult {
    let mut pair = Pair::new(true)?;
    say(&mut pair.world.a, 2, "hello")?;
    pair.pump()?;
    assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), 0, "GlauxMail is tried alone first");
    pair.wait();
    pair.pump()?;
    assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), 1);
    pair.world.b.kinds()?;
    assert_eq!(read(&mut pair.world.b, direct_key(1))?, ["hello"]);
    assert!(read(&mut pair.world.b, contact(1)?)?.is_empty(), "one person, one conversation");
    pair.pump()?;
    assert_eq!(pair.world.relay.borrow().held_for(contact(2)?), 1, "it is sent, nothing repeats it");
    Ok(())
}

/// It came both ways: shown once. The same words said twice are shown twice.
#[test]
fn a_letter_that_came_both_ways_is_shown_once() -> TestResult {
    let mut pair = Pair::new(true)?;
    pair.direct.borrow_mut().mode = Mode::Silent;
    say(&mut pair.world.a, 2, "yes")?;
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    assert_eq!((pair.direct.borrow().held_for(direct_key(2)), pair.world.relay.borrow().held_for(contact(2)?)), (1, 1));
    for _ in 0..3 { pair.world.b.kinds()?; }
    assert_eq!(read(&mut pair.world.b, direct_key(1))?, ["yes"]);
    pair.direct.borrow_mut().mode = Mode::Up;
    say(&mut pair.world.a, 2, "yes")?;
    pair.pump()?;
    pair.world.b.kinds()?;
    assert_eq!(read(&mut pair.world.b, direct_key(1))?, ["yes", "yes"]);
    // and once more, now only over the relays: it is another letter
    pair.direct.borrow_mut().mode = Mode::Down;
    say(&mut pair.world.a, 2, "yes")?;
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    pair.world.b.kinds()?;
    assert_eq!(read(&mut pair.world.b, direct_key(1))?.len(), 3);
    Ok(())
}

/// The first way runs out long before the second: the letter is not given up with it.
#[test]
fn a_letter_outlives_its_first_way() -> TestResult {
    let mut pair = Pair::new(true)?;
    say(&mut pair.world.a, 2, "later")?;
    pair.pump()?;
    pair.world.relay.borrow_mut().mode = Mode::Down;
    pair.direct.borrow_mut().mode = Mode::Late;
    pair.wait();
    for _ in 0..3 { pair.pump()?; }
    pair.world.relay.borrow_mut().mode = Mode::Up;
    pair.pump()?;
    pair.world.b.kinds()?;
    assert_eq!(read(&mut pair.world.b, direct_key(1))?, ["later"]);
    Ok(())
}

/// GlauxMail that remembers whether somebody has chosen and what it was told.
struct Choice(Rc<RefCell<(bool, Vec<bool>)>>);
impl Mailbox for Choice {
    fn seal(&mut self, _: &[u8; 32], _: &str) -> Result<Envelope, String> { Err("unused".into()) }
    fn publish(&mut self, _: &Envelope) -> Published { Published::Busy }
    fn next_incoming(&mut self) -> Option<Incoming> { None }
    fn resend_reply(&mut self, _: &[u8; 32]) -> Option<Published> { None }
    fn reply(&mut self, _: &[u8; 32], _: &str) -> Published { Published::Busy }
    fn done(&mut self, _: &[u8; 32]) {}
}
impl GlauxControl for Choice {
    fn active(&self) -> bool { true }
    fn status(&self) -> Value { json!({"chosen": self.0.borrow().0}) }
    fn configure(&mut self, enabled: bool, _: &str, _: &str) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.0 = true;
        state.1.push(enabled);
        Ok(())
    }
    fn inspect_invite(&self, _: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> { Err("unused".into()) }
    fn update_contacts(&mut self, _: &[([u8; 32], String)]) {}
}

#[test]
fn the_wallet_switches_glauxmail_on_once_and_never_against_the_owner() -> TestResult {
    let mut world = world(false)?;
    let state = Rc::new(RefCell::new((false, Vec::new())));
    world.a.b()?.set_glaux_mailbox(Box::new(Choice(state.clone())));
    let ask = |w: &mut Wallet, on: bool, first: Option<bool>| -> TestResult {
        let mut params = json!({"enabled": on, "listen": "", "advertise": ""});
        if let Some(first) = first { params["first"] = first.into(); }
        w.rpc("host.glaux.configure", params)?.checked()?;
        Ok(())
    };
    ask(&mut world.a, true, Some(true))?;
    ask(&mut world.a, true, Some(true))?;
    assert_eq!(state.borrow().1, [true]);
    // the owner switches it off; a late answer to an old look changes nothing
    ask(&mut world.a, false, None)?;
    ask(&mut world.a, true, Some(true))?;
    assert_eq!(state.borrow().1, [true, false]);
    ask(&mut world.a, true, None)?;
    assert_eq!(state.borrow().1, [true, false, true]);
    Ok(())
}

/// Its number is kept with the letter: a restart between the two copies does not show it twice.
#[test]
fn a_letter_that_came_both_ways_is_shown_once_after_a_restart() -> TestResult {
    for relays_first in [false, true] {
        let mut pair = Pair::new(true)?;
        pair.direct.borrow_mut().mode = Mode::Silent;
        say(&mut pair.world.a, 2, "once")?;
        pair.pump()?;
        pair.wait();
        pair.pump()?;
        let first = if relays_first { &pair.direct } else { &pair.world.relay };
        let held = std::mem::take(&mut first.borrow_mut().stored);
        assert_eq!(held.len(), 1);
        pair.world.b.kinds()?;
        pair.world.b.restart()?;
        join(&mut pair.world.b, 1, &pair.direct.clone())?;
        first.borrow_mut().stored.extend(held);
        for _ in 0..3 { pair.world.b.kinds()?; }
        assert_eq!(read(&mut pair.world.b, direct_key(1))?, ["once"], "relays first {relays_first}");
    }
    Ok(())
}

/// Who asked went away before the answer: after a minute it waits at the relays, the same one.
#[test]
fn an_answer_goes_the_second_way_too() -> TestResult {
    for auto in [true, false] {
        let mut pair = Pair::new(auto)?;
        pair.direct.borrow_mut().mode = Mode::Up;
        let sent = pair.pay()?;
        pair.pump()?;
        pair.direct.borrow_mut().mode = Mode::Down;
        let answer = |pair: &mut Pair| -> TestResult {
            let events = pair.world.b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
            for event in events.get("events").and_then(Value::as_array).checked()? {
                if event["kind"] != "needs_approval" { continue; }
                let drafted = pair.world.b.rpc("paycore.receive.draft", json!({"slate": event["slate"]}))?.checked()?;
                pair.world.b.rpc("paycore.delivery.reply", json!({"id": event["id"], "slate": drafted.get("slate")}))?.checked()?;
            }
            pair.world.b.rpc("paycore.delivery.pump", json!({"now": true}))?.checked()?;
            Ok(())
        };
        for _ in 0..2 { answer(&mut pair)?; }
        assert_eq!(pair.world.relay.borrow().held_for(contact(1)?), 0, "GlauxMail is tried alone first");
        let at = pair.world.b.hands.clock().now();
        pair.world.b.hands.show(at + Duration::from_secs(61));
        for _ in 0..3 { answer(&mut pair)?; }
        assert_eq!(pair.world.relay.borrow().held_for(contact(1)?), 1, "auto {auto}");
        pair.world.a.kinds()?;
        let op = sent.get("op").checked()?.clone();
        assert_eq!(status(&mut pair.world.a, &op)?.get("reply_held"), Some(&json!(true)), "auto {auto}");
        pair.world.a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
        pair.direct.borrow_mut().mode = Mode::Up;
        for _ in 0..3 { answer(&mut pair)?; pair.world.a.kinds()?; }
        assert_eq!(pair.world.a.signatures()?, 1, "auto {auto}");
    }
    Ok(())
}

/// GlauxMail was switched off while the owner was being asked: the copy from the relays is asked about.
#[test]
fn switching_glauxmail_off_does_not_hide_a_payment() -> TestResult {
    let mut pair = Pair::new(false)?;
    pair.direct.borrow_mut().mode = Mode::Silent;
    pair.pay()?;
    pair.pump()?;
    pair.wait();
    pair.pump()?;
    let asked = |w: &mut Wallet| -> TestResult<Vec<Value>> {
        let events = w.rpc("paycore.delivery.receive", json!({}))?.checked()?;
        Ok(events.get("events").and_then(Value::as_array).checked()?.iter().filter(|e| e["kind"] == "needs_approval").cloned().collect())
    };
    let relays = std::mem::take(&mut pair.world.relay.borrow_mut().stored);
    assert_eq!(asked(&mut pair.world.b)?.len(), 1);
    pair.world.b.b()?.set_glaux_mailbox(Box::new(Choice(Rc::new(RefCell::new((true, Vec::new()))))));
    pair.world.relay.borrow_mut().stored.extend(relays);
    let mut again = Vec::new();
    for _ in 0..3 { again.extend(asked(&mut pair.world.b)?); }
    let event = again.first().checked()?;
    let drafted = pair.world.b.rpc("paycore.receive.draft", json!({"slate": event["slate"]}))?.checked()?;
    let sent = pair.world.b.rpc("paycore.delivery.reply", json!({"id": event["id"], "slate": drafted.get("slate")}))?.checked()?;
    assert_eq!(sent.get("sent"), Some(&json!(true)));
    Ok(())
}

/// Words of a group stay with the key the group knows, also from a person with two.
#[test]
fn words_of_a_group_stay_with_the_key_the_group_knows() -> TestResult {
    let mut pair = Pair::new(true)?;
    let text = |id: &str| format!("grinsight-group 1 {}", json!({"g": "1".repeat(32), "i": id.repeat(32),
        "m": [hex(&contact(1).unwrap_or_default()), hex(&contact(2).unwrap_or_default())], "n": "Two", "t": "same words"}));
    for id in ["2", "3"] {
        pair.world.relay.borrow_mut().inject(contact(1)?, contact(2)?, &format!("GSTEXT1\n{}", text(id)))?;
    }
    for _ in 0..2 { pair.world.b.kinds()?; }
    assert_eq!(read(&mut pair.world.b, contact(1)?)?.len(), 2);
    assert!(read(&mut pair.world.b, direct_key(1))?.is_empty());
    Ok(())
}

/// Two entries the owner joined are one person too. Entries with two addresses cannot be joined.
#[test]
fn entries_joined_by_the_owner_have_two_ways_as_well() -> TestResult {
    for joined in [true, false] {
        for same in [true, false] {
            let mut pair = Pair::new(true)?;
            pair.world.a.b()?.set_person_routes(PersonRoutes::default());
            let core = pair.world.a.b()?.core_mut();
            let (n, g) = (contact(2)?, direct_key(2));
            core.contact_edit_glaux(g, "The same person", Some(direct_key(7))).checked()?;
            let other = direct_key(if same { 7 } else { 8 });
            core.contact_set(n, "The same person", Some(other)).checked()?;
            if joined { assert_eq!(core.contact_link(n, g, Some(other), Some(direct_key(7)), true).is_ok(), same); }
            say(&mut pair.world.a, 2, "hello")?;
            pair.pump()?;
            pair.wait();
            pair.pump()?;
            assert_eq!(pair.world.relay.borrow().held_for(n), usize::from(joined && same), "joined {joined}, one address {same}");
        }
    }
    Ok(())
}
