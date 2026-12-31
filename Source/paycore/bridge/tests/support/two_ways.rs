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
        let mut pair = { join(&mut world.a, 2, &direct)?; join(&mut world.b, 1, &direct)?; Pair { world, direct } };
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
