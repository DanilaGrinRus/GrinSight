//! Payments that travel by themselves: two wallets, each behind its bridge,
//! and a stand-in relay between their mailboxes. Nothing but JSON-RPC drives
//! the wallets.
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, CheckedError, TestResult};
#[path = "support/chain.rs"]
mod chain;
use chain::{kc, Chain};
#[path = "support/contact.rs"]
mod contact_fixture;
use contact_fixture::{contact, secret};

#[path = "support/glaux_payment_dial.rs"]
mod glaux_payment_dial;
#[path = "support/delivery_storm.rs"]
mod storm;
#[path = "support/two_ways.rs"]
mod two_ways;
#[path = "support/money.rs"]
mod money;
use fly_paycore_bridge::ports::{
    Broadcaster, ChainView, Clock, Envelope, Incoming, Mailbox, PaymentBasis, Ports, Published,
    SigningWait, SlateCodec,
};
use fly_paycore_bridge::{Bridge, MAX_PER_SENDER, MAX_RECEIVE, MAX_STRIKES};
use fly_paycore_clock::FakeClock;
use fly_paycore_store::sim::{Fault, Sim, SimDir, SimGuard};
use fly_paycore_store::{Identity, RootKey};
use fly_paycore_wallet::{Advance, Broadcast, ChainState, Core};
use grin_core::global::{self, ChainTypes};
use grin_keychain::ExtKeychain;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

const GRIN: u64 = 1_000_000_000;
const WINDOW_END: u64 = 5_000;
type B = Bridge<SimDir, SimGuard, ExtKeychain>;
type Tip = (u64, [u8; 32]);
/// id, from, to, text
type Stored = ([u8; 32], [u8; 32], [u8; 32], String);

// ----- the stand-in relay ---------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Stores and acknowledges.
    Up,
    /// Loses the message and says nothing.
    Down,
    /// Stores the message but the acknowledgement is lost.
    Silent,
    Busy,
    Full,
    /// The transport itself says the window is closed.
    Late,
}

struct Relay {
    mode: Mode,
    fail_finish_once: bool,
    /// id -> (from, to, text), in order of first arrival
    stored: Vec<Stored>,
    publishes: u32,
    next_id: u64,
}
impl Relay {
    fn new() -> Rc<RefCell<Relay>> {
        Rc::new(RefCell::new(Relay {
            mode: Mode::Up,
            fail_finish_once: false,
            stored: vec![],
            publishes: 0,
            next_id: 0,
        }))
    }
    fn fresh_id(&mut self) -> TestResult<[u8; 32]> {
        self.next_id = self.next_id.checked_add(1).checked()?;
        let mut id = [0xEE; 32];
        id[..8].copy_from_slice(&self.next_id.to_le_bytes());
        Ok(id)
    }
    fn store(&mut self, id: [u8; 32], from: [u8; 32], to: [u8; 32], text: &str) {
        if !self.stored.iter().any(|m| m.0 == id) {
            self.stored.push((id, from, to, text.to_string()));
        }
    }
    /// Someone publishes straight to the relay (spam, or a third party).
    fn inject(&mut self, from: [u8; 32], to: [u8; 32], text: &str) -> TestResult {
        let id = self.fresh_id()?;
        self.store(id, from, to, text);
        Ok(())
    }
    fn held_for(&self, to: [u8; 32]) -> usize {
        self.stored.iter().filter(|m| m.2 == to).count()
    }
}

/// One wallet's mailbox. Its state outlives a restart of the bridge, as a
/// real transport's storage would.
struct PostState {
    me: [u8; 32],
    relay: Rc<RefCell<Relay>>,
    done: BTreeSet<[u8; 32]>,
    round: BTreeSet<[u8; 32]>,
    replies: BTreeMap<[u8; 32], Envelope>,
    reply_store_full: bool,
    /// Until when incoming requests are answered.
    answered_until: Option<u64>,
    /// Incoming payments whose reply was to be stopped.
    stopped: Vec<[u8; 32]>,
    seals: u32,
}
#[derive(Clone)]
struct Post(Rc<RefCell<PostState>>);

fn pack(from: &[u8; 32], to: &[u8; 32], text: &str) -> Vec<u8> {
    let mut b = from.to_vec();
    b.extend_from_slice(to);
    b.extend_from_slice(text.as_bytes());
    b
}
fn unpack(bytes: &[u8]) -> TestResult<([u8; 32], [u8; 32], String)> {
    Ok((
        (*bytes.get(..32).checked()?).try_into().checked()?,
        (*bytes.get(32..64).checked()?).try_into().checked()?,
        String::from_utf8((*bytes.get(64..).checked()?).to_vec()).checked()?,
    ))
}

impl Mailbox for Post {
    fn invitation_step(
        &mut self,
        listen: bool,
        outgoing: Option<fly_paycore_mailbox::Invitation>,
    ) -> Result<fly_paycore_mailbox::InvitationBatch, String> {
        let items = if listen {
            vec![
                ([8; 32], "gs-invite-v1:{invalid}".into()),
                ([9; 32], r#"gs-invite-v1:{"name":"a \"quoted\" name"}"#.into()),
            ]
        } else { vec![] };
        Ok((outgoing.is_some(), items))
    }

    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        let mut s = self.0.borrow_mut();
        s.seals = s.seals.checked_add(1).checked()?;
        let event_id = s.relay.borrow_mut().fresh_id()?;
        Ok(Envelope {
            event_id,
            bytes: pack(&s.me, to, text),
            expires_at: WINDOW_END,
        })
    }
    fn publish(&mut self, envelope: &Envelope) -> Published {
        let s = self.0.borrow();
        let mut relay = s.relay.borrow_mut();
        let count = relay.publishes.checked_add(1);
        assert!(count.is_some(), "test relay publish counter overflow");
        let Some(count) = count else { return Published::Unknown; };
        relay.publishes = count;
        let packet = unpack(&envelope.bytes);
        assert!(packet.is_ok(), "invalid test relay packet: {:?}", packet.as_ref().err());
        let Ok((from, to, text)) = packet else { return Published::Unknown; };
        assert_eq!(from, s.me, "an envelope of someone else was published");
        match relay.mode {
            Mode::Up => {
                relay.store(envelope.event_id, from, to, &text);
                Published::Accepted
            }
            Mode::Silent => {
                relay.store(envelope.event_id, from, to, &text);
                Published::Unknown
            }
            Mode::Down => Published::Unknown,
            Mode::Busy => Published::Busy,
            Mode::Full => Published::Full,
            Mode::Late => Published::Expired,
        }
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        let mut s = self.0.borrow_mut();
        let me = s.me;
        let found = s
            .relay
            .borrow()
            .stored
            .iter()
            .find(|m| m.2 == me && !s.done.contains(&m.0) && !s.round.contains(&m.0))
            .cloned();
        match found {
            Some((id, from, _, text)) => {
                s.round.insert(id);
                Some(Incoming { id, from, text })
            }
            None => {
                s.round.clear();
                None
            }
        }
    }
    fn incoming_info(&mut self, id: &[u8; 32]) -> Result<(bool, Option<u64>), String> {
        let s = self.0.borrow();
        Ok((s.replies.contains_key(id), s.answered_until))
    }
    fn stop_reply(&mut self, incoming: &[u8; 32]) {
        self.0.borrow_mut().stopped.push(*incoming);
    }
    fn resend_reply(&mut self, incoming: &[u8; 32]) -> Option<Published> {
        let stored = self.0.borrow().replies.get(incoming).cloned()?;
        Some(self.publish(&stored))
    }
    fn reply(&mut self, incoming: &[u8; 32], text: &str) -> Published {
        if let Some(p) = self.resend_reply(incoming) {
            return p;
        }
        if self.0.borrow().reply_store_full { return Published::Full; }
        let to = {
            let s = self.0.borrow();
            let relay = s.relay.borrow();
            relay.stored.iter().find(|message| message.0 == *incoming).map(|message| message.1)
        };
        assert!(to.is_some(), "unknown incoming payment in test relay");
        let Some(to) = to else { return Published::Unknown; };
        let sealed = self.seal(&to, text);
        assert!(sealed.is_ok(), "test relay could not seal reply: {:?}", sealed.as_ref().err());
        let Ok(envelope) = sealed else { return Published::Unknown; };
        self.0.borrow_mut().replies.insert(*incoming, envelope.clone());
        self.publish(&envelope)
    }
    fn done(&mut self, incoming: &[u8; 32]) {
        self.0.borrow_mut().done.insert(*incoming);
    }
    fn finish_incoming(&mut self, incoming: &[u8; 32]) -> Result<(), String> {
        if std::mem::take(&mut self.0.borrow().relay.borrow_mut().fail_finish_once) {
            return Err("local completion not confirmed".into());
        }
        self.done(incoming);
        Ok(())
    }
}

// ----- the other ports --------------------------------------------------------

struct Net;
impl Broadcaster for Net {
    fn post_tx(&mut self, _tx: &[u8]) -> Broadcast {
        Broadcast::Accepted
    }
}
struct Time(Rc<Cell<Option<u64>>>);
impl Clock for Time {
    fn confirmed_time(&self) -> Option<u64> {
        self.0.get()
    }
}
struct View {
    auto_checks: Rc<Cell<Option<u8>>>,
    selected: Rc<Cell<Option<Tip>>>,
    clock: Rc<Cell<Option<u64>>>,
    state: Rc<Cell<ChainState>>,
    signing_block: Rc<Cell<Option<SigningWait>>>,
    settled_reads: Rc<Cell<Option<u8>>>,
}
impl ChainView for View {
    fn unattended_receive_allowed(&self) -> bool {
        match self.auto_checks.get() {
            None => true,
            Some(remaining) => {
                self.auto_checks.set(Some(remaining.saturating_sub(1)));
                remaining != 0
            }
        }
    }
    fn payment_basis(&self) -> PaymentBasis {
        let expired = self.settled_reads.get().is_some_and(|remaining| {
            self.settled_reads.set(Some(remaining.saturating_sub(1)));
            remaining == 0
        });
        PaymentBasis {
            state: if expired { ChainState::Behind } else { self.state.get() },
            selected: self.selected.get(),
            confirmed_time: self.clock.get(),
            k_conf: self.k_conf(),
            signing_block: self.signing_block.get(),
        }
    }
    fn k_conf(&self) -> u64 {
        3
    }
    fn rangeproofs_authenticated(&self) -> bool {
        true
    }
}
/// Slate JSON as text, counting how often untrusted text was decoded.
struct Counting(Rc<Cell<u32>>, Rc<Cell<u32>>);
impl SlateCodec for Counting {
    fn decode(&mut self, text: &str) -> Result<Vec<u8>, String> {
        self.0.set(self.0.get().checked_add(1).checked()?);
        Ok(text.as_bytes().to_vec())
    }
    fn encode(&mut self, slate: &[u8]) -> Result<String, String> {
        self.1.set(self.1.get().checked_add(1).checked()?);
        String::from_utf8(slate.to_vec()).map_err(|_| "slate is not text".to_string())
    }
}

struct Wallet {
    auto_checks: Rc<Cell<Option<u8>>>,
    b: Option<B>,
    seed: u8,
    sim: Sim,
    post: Post,
    clock: Rc<Cell<Option<u64>>>,
    /// The clocks of this device stand until a test moves them.
    hands: FakeClock,
    sel: Rc<Cell<Option<Tip>>>,
    state: Rc<Cell<ChainState>>,
    signing_block: Rc<Cell<Option<SigningWait>>>,
    settled_reads: Rc<Cell<Option<u8>>>,
    decodes: Rc<Cell<u32>>,
    encodes: Rc<Cell<u32>>,
}
fn identity(seed: u8) -> Identity {
    Identity {
        network: 2,
        genesis: [7; 32],
        instance: [seed; 16],
    }
}
impl Wallet {
    fn new(seed: u8, relay: &Rc<RefCell<Relay>>) -> TestResult<Wallet> {
        global::set_local_chain_type(ChainTypes::AutomatedTesting);
        let sim = Sim::new();
        let core = Core::create(
            sim.dir(),
            sim.guard(),
            &RootKey::new([0x42; 32]),
            identity(seed),
            kc(seed)?,
            0,
            3,
        )
        .checked()?;
        let mut w = Wallet {
            b: None,
            seed,
            sim,
            post: Post(Rc::new(RefCell::new(PostState {
                reply_store_full: false,
                answered_until: None,
                stopped: vec![],
                me: contact(seed)?,
                relay: relay.clone(),
                done: BTreeSet::new(),
                round: BTreeSet::new(),
                replies: BTreeMap::new(),
                seals: 0,
            }))),
            clock: Rc::new(Cell::new(Some(1_000))),
            auto_checks: Rc::new(Cell::new(None)),
            hands: FakeClock::new(),
            sel: Rc::new(Cell::new(None)),
            state: Rc::new(Cell::new(ChainState::AtTip)),
            signing_block: Rc::new(Cell::new(None)),
            settled_reads: Rc::new(Cell::new(None)),
            decodes: Rc::new(Cell::new(0)),
            encodes: Rc::new(Cell::new(0)),
        };
        w.b = Some(Bridge::new(core, w.ports()));
        // these tests pump as fast as they can; the pauses have their own test
        w.b()?.set_publish_retry(Duration::ZERO, Duration::ZERO);
        w.b()?.core_mut().identity_import(&secret(seed), false).checked()?;
        Ok(w)
    }
    fn ports(&self) -> Ports {
        Ports {
            broadcaster: Box::new(Net),
            clock: Box::new(Time(self.clock.clone())),
            local: self.hands.clock(),
            chain: Box::new(View {
                auto_checks: self.auto_checks.clone(),
                selected: self.sel.clone(), clock: self.clock.clone(), state: self.state.clone(),
                signing_block: self.signing_block.clone(), settled_reads: self.settled_reads.clone(),
            }),
            codec: Box::new(Counting(self.decodes.clone(), self.encodes.clone())),
            mailbox: Some(Box::new(self.post.clone())),
        }
    }
    fn b(&mut self) -> TestResult<&mut B> {
        Ok(self.b.as_mut().checked()?)
    }
    fn apply(&mut self, a: &Advance) -> TestResult {
        self.b()?.core_mut().chain_advance(a).checked()?;
        self.sel.set(Some((a.height, a.hash)));
        Ok(())
    }
    /// Close the wallet and open it again from its files.
    fn restart(&mut self) -> TestResult {
        drop(self.b.take());
        let (core, report) = Core::open(
            self.sim.dir(),
            self.sim.guard(),
            &RootKey::new([0x42; 32]),
            identity(self.seed),
            kc(self.seed)?,
            3,
        )
        .checked()?;
        assert!(!report.recovered);
        self.b = Some(Bridge::new(core, self.ports()));
        self.b()?.set_publish_retry(Duration::ZERO, Duration::ZERO);
        Ok(())
    }
    fn rpc(&mut self, method: &str, params: Value) -> TestResult<Result<Value, Value>> {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let text = self.b()?.call(&req.to_string());
        let v: Value = serde_json::from_str(&text).checked()?;
        Ok(match v.get("result") {
            Some(r) => Ok(r.clone()),
            None => Err((*v.get("error").checked()?).clone()),
        })
    }
    fn kinds(&mut self) -> TestResult<Vec<String>> {
        let received = self.rpc("paycore.delivery.receive", json!({}))?.checked()?;
        received.get("events").and_then(Value::as_array).checked()?.iter()
            .map(|event| Ok(event.get("kind").and_then(Value::as_str).checked()?.to_owned()))
            .collect()
    }
    fn signatures(&mut self) -> TestResult<u64> {
        Ok(self.b()?.core().signatures_made())
    }
}

#[path = "support/hex.rs"]
mod hex_fixture;
use hex_fixture::{hex, unhex};

struct World {
    relay: Rc<RefCell<Relay>>,
    a: Wallet,
    b: Wallet,
    chain: Chain,
}
/// Wallet 1 has funds and pays; wallet 2 receives unattended unless told
/// otherwise.
fn world(auto_receive: bool) -> TestResult<World> {
    let relay = Relay::new();
    let mut a = Wallet::new(1, &relay)?;
    let mut b = Wallet::new(2, &relay)?;
    let mut chain = Chain { height: 0, pos: 0 };
    chain.fund(1, &[5 * GRIN, 3 * GRIN, 2 * GRIN], &mut [&mut a, &mut b])?;
    chain.empty(1, &mut [&mut a, &mut b])?;
    a.b()?.core_mut().contact_set(contact(2)?, "Bob", None).checked()?;
    b.b()?.core_mut().contact_set(contact(1)?, "Alice", None).checked()?;
    if auto_receive {
        b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    }
    Ok(World { relay, a, b, chain })
}
fn prepare(a: &mut Wallet, to: u8, amount: u64) -> TestResult<Value> {
    Ok(a.rpc(
        "paycore.send.prepare",
        json!({"amount": amount.to_string(), "deliver_to": hex(&contact(to)?)}),
    )?
    .checked()?)
}
fn prepare_auto(a: &mut Wallet, to: u8, amount: u64, auto_finalize: bool) -> TestResult<Value> {
    Ok(a.rpc("paycore.send.prepare", json!({
        "amount": amount.to_string(),
        "deliver_to": hex(&contact(to)?),
        "auto_finalize": auto_finalize,
    }))?.checked()?)
}
fn status(w: &mut Wallet, op: &Value) -> TestResult<Value> {
    Ok(w.rpc("paycore.send.status", json!({"op": op}))?.checked()?)
}

// ----- scenarios ------------------------------------------------------------

#[test]
fn chat_approval_does_not_answer_a_payment_even_when_auto_receive_is_on() -> TestResult {
    let World { mut a, mut b, relay, .. } = world(true)?;
    let key = contact(1)?;
    b.b()?.core_mut().contact_remove(&key).checked()?;
    let added = b.rpc("paycore.contacts.add", json!({
        "key": hex(&key), "name":"Alice", "chat_only":true
    }))?.checked()?;
    assert_eq!(added.get("added"), Some(&json!(true)));
    b.restart()?;
    assert!(b.b()?.core().auto_receive_since().is_some());
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let before = b.sim.ops();
    let result = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(result.pointer("/events/0/kind"), Some(&json!("needs_approval")));
    assert_eq!(relay.borrow().publishes, 1);
    assert_eq!(b.sim.ops(), before);
    Ok(())
}

/// A payment of a contact added from a request is answered by itself only
/// while what was proved about the person holds for this very contact.
#[test]
fn a_proved_person_is_paid_from_without_a_question_and_nobody_else() -> TestResult {
    use fly_paycore_bridge::{ContactChannel, PersonRoutes, Proof, Proven};
    let relay = Relay::new();
    let address = |n| -> TestResult<Option<[u8; 32]>> {
        Ok(Some(Wallet::new(n, &relay)?.b()?.core().receive_address().checked()?))
    };
    let (own, other) = (address(1)?, address(3)?);
    let key = contact(1)?;
    let (person, stranger) = ([5; 32], [6; 32]);
    let link = |id, key, address| Some((id, Proven { keys: [key, [7; 32]], address, proof: Proof::Link }));
    let meeting = Some((person, Proven { keys: [[7; 32], key], address: own, proof: Proof::Meeting }));
    // name, what was proved, the channel is open, address of the card, address of the contact, answered
    let cases = [
        ("link", link(person, key, own), true, own, own, true),
        ("meeting, by the other key", meeting, true, own, own, true),
        ("no address anywhere", link(person, key, None), true, None, None, true),
        ("nothing was proved", None, true, own, own, false),
        ("somebody else was proved", link(stranger, key, own), true, own, own, false),
        ("another key was proved", link(person, [8; 32], own), true, own, own, false),
        ("another address was proved", link(person, key, other), true, own, own, false),
        ("the card has changed", link(person, key, own), true, other, own, false),
        ("the contact has another address", link(person, key, own), true, own, other, false),
        ("the address was taken out", link(person, key, own), true, own, None, false),
        ("the address was added later", link(person, key, None), true, None, own, false),
        ("closed channel", link(person, key, own), false, own, own, false),
    ];
    for (name, proven, active, card, saved, answered) in cases {
        let World { mut a, mut b, relay, .. } = world(true)?;
        b.b()?.core_mut().contact_remove(&key).checked()?;
        let mut params = json!({"key": hex(&key), "name":"Alice", "chat_only":true});
        if let Some(address) = saved { params["address"] = json!(hex(&address)); }
        b.rpc("paycore.contacts.add", params)?.checked()?;
        let mut routes = PersonRoutes::default();
        assert!(routes.bind(key, ContactChannel {
            owner: [3; 32], network: 1, encryption: [4; 32], destination: None, i2p_only: false, id: person,
            glaux: false, active, checked: false, moved: false, address: card,
        }));
        b.b()?.set_person_routes(routes);
        let shown = proven.as_ref().filter(|_| answered).map(|(_, p)| p.proof.name());
        b.b()?.set_proofs(proven.into_iter().collect());
        let list = b.rpc("paycore.contacts.list", json!({}))?.checked()?;
        assert_eq!(list.pointer("/contacts/0/proof").and_then(Value::as_str), shown, "{name}");
        assert_eq!(list.pointer("/contacts/0/checked"), Some(&json!(false)), "{name}: nobody compared the words");
        // "Details match" is said only of the address on the card
        let level = match shown { Some("meeting") => 3, Some(_) => 2, None => u8::from(active && card == saved) };
        assert_eq!(list.pointer("/contacts/0/level"), Some(&json!(level)), "{name}");
        if active { assert_eq!(list.pointer("/contacts/0/automatic"), Some(&json!(answered)), "{name}"); }
        // the words differed: neither the proof nor the card counts, until the address is another one
        b.b()?.set_refuted(std::iter::once((person, card)).collect());
        let list = b.rpc("paycore.contacts.list", json!({}))?.checked()?;
        assert_eq!((list.pointer("/contacts/0/level"), list.pointer("/contacts/0/proof")), (Some(&json!(0)), None), "{name}");
        b.b()?.set_refuted(std::iter::once((person, Some([9; 32]))).collect());
        assert_eq!(b.rpc("paycore.contacts.list", json!({}))?.checked()?.pointer("/contacts/0/level"), Some(&json!(level)), "{name}");
        prepare(&mut a, 2, GRIN)?;
        a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        let result = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
        let asked = result.pointer("/events/0/kind") == Some(&json!("needs_approval"));
        if active { assert_eq!(asked, !answered, "{name}: {result}"); }
        b.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        assert_eq!(relay.borrow().publishes, if answered { 2 } else { 1 }, "{name}");
        if answered {
            // put on hold: the next payment is asked about again
            b.b()?.set_proofs(Default::default());
            prepare(&mut a, 2, GRIN)?;
            a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
            let result = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
            assert!(result.to_string().contains("needs_approval"), "{name}: {result}");
        }
    }
    Ok(())
}

/// A payment that waits for somebody does not keep a new person out. It does
/// keep the contacts it concerns from being switched under it.
#[test]
fn a_waiting_payment_does_not_stop_a_new_person_from_being_added() -> TestResult {
    use fly_paycore_bridge::{ContactChannel, PersonRoutes};
    let World { mut a, .. } = world(true)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let channel = |id: u8, glaux: bool, active: bool| ContactChannel {
        owner: [3; 32], network: 1, encryption: [4; 32], destination: None, i2p_only: false, id: [id; 32],
        glaux, active, checked: false, moved: false, address: None,
    };
    let with = |rows: &[([u8; 32], ContactChannel)]| {
        let mut routes = PersonRoutes::default();
        for (key, channel) in rows { assert!(routes.bind(*key, channel.clone())); }
        routes
    };
    let (friend, new) = (contact(2)?, contact(3)?);
    assert!(a.b()?.person_transition_ready(&with(&[(new, channel(5, false, true))])));
    // the contact who is being paid turns out to be a person of the book: the same way stays open
    assert!(a.b()?.person_transition_ready(&with(&[(friend, channel(6, false, true))])));
    for (what, row) in [("closed", channel(6, false, false)), ("another way", channel(6, true, true))] {
        assert!(!a.b()?.person_transition_ready(&with(&[(friend, row)])), "{what}");
    }
    let known = with(&[(friend, channel(6, false, true))]);
    a.b()?.set_person_routes(known);
    assert!(a.b()?.person_transition_ready(&with(&[(friend, channel(6, false, true)), (new, channel(5, false, true))])));
    assert!(!a.b()?.person_transition_ready(&with(&[(new, channel(5, false, true))])), "the one being paid is gone");
    assert!(!a.b()?.person_transition_ready(&with(&[(friend, channel(6, false, false)), (new, channel(5, false, true))])));
    Ok(())
}

/// The whole payment: S1 goes out by itself, the recipient answers by
/// itself, the reply waits for the sender's decision, the transaction is
/// valid and confirms on both sides.
#[test]
fn payment_travels_by_itself_and_waits_for_the_user() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        mut chain,
    } = world(true)?;
    let p = prepare(&mut a, 2, 2 * GRIN)?;
    assert_eq!((*p.get("delivery").checked()?), "queued");
    assert_eq!(relay.borrow().publishes, 0, "preparing must not publish");
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("delivery").checked()?), "queued");

    let pumped = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*pumped.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "relay_accepted");
    assert_eq!((*(*(*pumped.get("published").checked()?).get(0).checked()?).get("op").checked()?), (*p.get("op").checked()?));
    // accepted once: nothing left to publish
    let again = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*again.get("published").checked()?), json!([]));
    assert_eq!(relay.borrow().publishes, 1);
    // an acknowledgement is not a payment
    let st = status(&mut a, p.get("op").checked()?)?;
    assert_eq!((st.get("state").checked()?, st.get("reply_held").checked()?), (&json!("prepared"), &json!(false)));

    // Unattended receive leaves no record of the payment; the event names it
    let read = b.rpc("paycore.slate.read", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let answered = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let events = answered.get("events").and_then(Value::as_array).checked()?;
    assert_eq!(events.len(), 1);
    let first = events.first().checked()?;
    assert_eq!((first.get("kind").checked()?, first.get("slate_id").checked()?, first.get("amount").checked()?),
        (&json!("payment_answered"), read.get("slate_id").checked()?, &json!((2 * GRIN).to_string())));
    assert_eq!(first.get("from").and_then(Value::as_str).map(str::len), Some(64));
    assert!(b.kinds()?.is_empty(), "an answered message came again");

    let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("kind").checked()?), "reply_held");
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("op").checked()?), (*p.get("op").checked()?));
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("from").checked()?), hex(&contact(2)?));
    let st = status(&mut a, p.get("op").checked()?)?;
    assert_eq!((st.get("state").checked()?, st.get("reply_held").checked()?), (&json!("prepared"), &json!(true)));
    assert_eq!(a.signatures()?, 0, "holding a reply must not sign");
    let hist = a.rpc("paycore.history", json!({}))?.checked()?;
    assert_eq!((*(*(*hist.get("sends").checked()?).get(0).checked()?).get("reply_held").checked()?), true);
    assert_eq!((*(*(*hist.get("sends").checked()?).get(0).checked()?).get("delivery").checked()?), "relay_accepted");
    // the window shows until when the request waits for its recipient
    assert_eq!((*(*(*hist.get("sends").checked()?).get(0).checked()?).get("delivery_expires_at").checked()?), json!(WINDOW_END));

    let fin = a
        .rpc("paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?
        .checked()?;
    assert_eq!(a.signatures()?, 1);
    let tx = unhex((*fin.get("tx").checked()?).as_str().checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    chain.empty(4, &mut [&mut a, &mut b])?;
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("state").checked()?), "confirmed");
    let bal = b.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    assert_eq!((*bal.get("spendable").checked()?), (2 * GRIN).to_string());
    // one envelope each way, sealed once each
    assert_eq!(relay.borrow().stored.len(), 2);
    assert_eq!((a.post.0.borrow().seals, b.post.0.borrow().seals), (1, 1));
    Ok(())
}

/// Without a mailbox the delivery methods say so and nothing else changes.
#[test]
fn without_a_mailbox_slates_travel_by_hand() -> TestResult {
    let World { mut a, .. } = world(true)?;
    let mut ports = a.ports();
    ports.mailbox = None;
    let core = a.b.take().checked()?.into_core();
    a.b = Some(Bridge::new(core, ports));
    let ops = a.sim.ops();
    for (method, params) in [
        ("paycore.send.prepare", json!({"amount": "1000000000", "deliver_to": hex(&contact(2)?)})),
        ("paycore.delivery.pump", json!({})),
        ("paycore.delivery.receive", json!({})),
        ("paycore.delivery.ack", json!({"id": hex(&[1; 32])})),
        ("paycore.delivery.reply", json!({"id": hex(&[1; 32]), "slate": "x"})),
    ] {
        let e = a.rpc(method, params)?.checked_error()?;
        assert_eq!((*(*e.get("data").checked()?).get("kind").checked()?), "no_mailbox", "{method}");
    }
    assert_eq!(a.sim.ops(), ops);
    assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), "0");
    // by hand it still works
    a.rpc("paycore.send.prepare", json!({"amount": "1000000000"}))?.checked()?;
    Ok(())
}

/// Unattended signing happens only on the tip the chain layer selected; a
/// reply that could not be signed stays held and is signed later.
#[test]
fn auto_sign_needs_the_selected_tip() -> TestResult {
    for scoped_auto in [false, true] {
        signing_needs_the_selected_tip(scoped_auto)?;
    }
    Ok(())
}

fn signing_needs_the_selected_tip(scoped_auto: bool) -> TestResult {
    let World {
        relay: _relay,
        mut a,
        mut b,
        mut chain,
    } = world(true)?;
    a.b()?.set_auto_sign(!scoped_auto);
    a.sel.set(Some(chain.tip()));
    let before = a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?;
    assert_eq!((*before.get("selected_height").checked()?), chain.height);
    assert_eq!((*before.get("tip_height").checked()?), chain.height);
    assert_eq!((*before.get("confirmed_time").checked()?), 1_000);
    let p = prepare_auto(&mut a, 2, GRIN, scoped_auto)?;
    let reserved = (*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?).clone();
    assert_ne!(reserved, "0");
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.kinds()?;
    // A previously used wallet loses its selected tip and confirmed time
    // between S1 and the arrival of S2.
    a.sel.set(None);
    a.clock.set(None);
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!(a.signatures()?, 0);
    assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), reserved);
    assert!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?.get("confirmed_time").checked()?).is_null());
    // A recovered clock alone does not permit automatic signing.
    a.clock.set(Some(1_100));
    assert!(a.kinds()?.is_empty());
    assert_eq!(a.signatures()?, 0);
    // it vouches for a tip the wallet does not stand on
    a.sel.set(Some((chain.height + 1, [9; 32])));
    assert!(a.kinds()?.is_empty());
    let mut fork = chain.tip();
    fork.1[3] ^= 1;
    a.sel.set(Some(fork));
    assert!(a.kinds()?.is_empty());
    assert_eq!(a.signatures()?, 0);
    assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), reserved);
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("reply_held").checked()?), true);
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("reply_needs_signature").checked()?), false);
    // The right tip is still insufficient without the same conditions
    // that the UI requires for a confirmed chain.
    a.sel.set(Some(chain.tip()));
    a.state.set(ChainState::Behind);
    assert!(a.kinds()?.is_empty());
    assert_eq!(a.signatures()?, 0);
    a.state.set(ChainState::AtTip);
    a.clock.set(None);
    assert!(a.kinds()?.is_empty());
    assert_eq!(a.signatures()?, 0);
    a.clock.set(Some(1_100));
    let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("kind").checked()?), "reply_signed");
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("op").checked()?), (*p.get("op").checked()?));
    assert_eq!(a.signatures()?, 1);
    assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), reserved);
    let op: [u8; 16] = unhex((*p.get("op").checked()?).as_str().checked()?)?.try_into().checked()?;
    assert_eq!(
        a.b()?.core().armed_at(&op),
        Some((chain.height, chain.tip().1.to_vec()))
    );
    assert!(a.kinds()?.is_empty(), "signed twice");
    assert_eq!(a.signatures()?, 1);

    // with the tip in place a fresh reply is signed as it arrives
    let q = prepare_auto(&mut a, 2, GRIN, scoped_auto)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.kinds()?;
    assert_eq!(a.kinds()?, vec!["reply_signed"]);
    assert_eq!(a.signatures()?, 2);
    for op in [p.get("op").checked()?, q.get("op").checked()?] {
        let fin = a.rpc("paycore.send.result", json!({"op": op}))?.checked()?;
        chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    }

    // a fresh reply that arrives while the tip is not the wallet's is held
    let mut fork = chain.tip();
    fork.1[5] ^= 1;
    a.sel.set(Some(fork));
    let f = prepare_auto(&mut a, 2, GRIN / 4, scoped_auto)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.kinds()?;
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!(a.signatures()?, 2);
    a.rpc("paycore.send.cancel", json!({"op": (*f.get("op").checked()?)}))?.checked()?;

    // switched off (the default), the same situation only holds the reply
    a.b()?.set_auto_sign(false);
    a.sel.set(Some(chain.tip()));
    let r = prepare(&mut a, 2, GRIN / 2)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.kinds()?;
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!(a.signatures()?, 2);
    assert_eq!((*status(&mut a, r.get("op").checked()?)?.get("state").checked()?), "prepared");
    assert_eq!((*status(&mut a, r.get("op").checked()?)?.get("reply_needs_signature").checked()?), true);
    Ok(())
}

#[test]
fn contact_auto_sign_rejects_a_reply_that_does_not_match() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(true)?;
    let payment = prepare_auto(&mut a, 2, GRIN, true)?;
    let op = payment.get("op").checked()?;
    let reply = b.rpc("paycore.receive.draft", json!({"slate": payment.get("slate")}))?.checked()?;
    let good: Value = serde_json::from_str(reply.get("slate").and_then(Value::as_str).checked()?).checked()?;
    let genuine = reply.get("slate").and_then(Value::as_str).checked()?;
    relay.borrow_mut().inject(contact(3)?, contact(1)?, genuine)?;
    assert_eq!(a.kinds()?, vec!["dropped"]);
    assert_eq!(a.signatures()?, 0, "a valid reply from a nonrecipient was signed");
    // Omitted terms in a normal response must never be replaced by new terms.
    let reserve = a.b()?.core().balance().reserved;
    for (field, term) in [("amt", json!("1000000001")), ("fee", json!("1")), ("feat", json!(1))] {
        let mut invalid = good.clone();
        invalid.as_object_mut().checked()?.insert(field.to_string(), term);
        relay.borrow_mut().inject(contact(2)?, contact(1)?, &invalid.to_string())?;
        let received = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
        let event = received.get("events").and_then(Value::as_array).and_then(|events| events.first()).checked()?;
        assert_eq!(event.get("kind").and_then(Value::as_str), Some("dropped"), "{field}");
        assert_eq!(event.get("op"), Some(op), "{field}");
        assert_eq!(a.signatures()?, 0);
        assert_eq!(a.b()?.core().balance().reserved, reserve);
        assert_eq!(status(&mut a, op)?.get("reply_held").and_then(Value::as_bool), Some(false));
    }
    Ok(())
}

#[test]
fn rollback_after_an_expired_contact_never_becomes_an_ordinary_cancellation() -> TestResult {
    let World { mut a, .. } = world(true)?;
    let payment = prepare_auto(&mut a, 2, GRIN, true)?;
    let op = payment.get("op").checked()?;
    a.restart()?;
    let expired = a.sim.disk_image();
    a.rpc("paycore.send.cancel", json!({"op": op}))?.checked()?;
    drop(a.b.take());
    a.sim.restore_disk(&expired);
    let (core, recovery) = Core::open(a.sim.dir(), a.sim.guard(), &RootKey::new([0x42; 32]),
        identity(a.seed), kc(a.seed)?, 3).checked()?;
    assert!(recovery.recovered);
    a.b = Some(Bridge::new(core, a.ports()));
    assert!(a.rpc("paycore.send.cancel", json!({"op": op}))?.is_err());
    assert!(a.rpc("paycore.send.quote", json!({"amount": GRIN.to_string(), "expired_contact_op": op}))?.is_err());
    assert!(a.b()?.core().balance().reserved > 0);
    assert_eq!(status(&mut a, op)?.get("session_expired").and_then(Value::as_bool), Some(false));
    Ok(())
}

#[test]
fn a_queued_contact_payment_also_passed_as_text_can_only_credit_one_output() -> TestResult {
    let World { relay, mut a, mut b, mut chain } = world(true)?;
    relay.borrow_mut().mode = Mode::Down;
    let prepared = prepare_auto(&mut a, 2, GRIN, true)?;
    let op = prepared.get("op").checked()?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(status(&mut a, op)?.get("delivery").and_then(Value::as_str), Some("waiting_relay"));
    let stored = a.rpc("paycore.send.review", json!({"op": op}))?.checked()?;
    assert_eq!(stored.get("slate"), prepared.get("slate"));
    let reply = b.rpc("paycore.receive.draft", json!({"slate": stored.get("slate")}))?.checked()?;
    let manual = a.rpc("paycore.send.finalize", json!({"op": op, "slate": reply.get("slate")}))?.checked()?;
    assert_eq!(a.signatures()?, 1);

    // Resume the queued route before manually completing S1 in a second run.
    // Here the delayed envelope is equivalent to a relay which already
    // accepted S1 but only delivered it after the text exchange finished.
    relay.borrow_mut().mode = Mode::Up;
    relay.borrow_mut().inject(contact(1)?, contact(2)?, stored.get("slate").and_then(Value::as_str).checked()?)?;
    // The existing draft belongs to a manual exchange. Receiving the same
    // request via a relay is not permission to create a second response.
    assert_eq!(b.kinds()?, vec!["needs_approval"]);
    assert!(a.kinds()?.is_empty());
    assert_eq!(a.signatures()?, 1);
    let tx = unhex(manual.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    assert_eq!(b.b()?.core().balance().spendable, GRIN);
    assert_eq!(status(&mut a, op)?.get("state").and_then(Value::as_str), Some("confirmed"));
    Ok(())
}

#[test]
fn contact_auto_progress_describes_the_current_open_wallet_session() -> TestResult {
    let World { mut a, mut b, .. } = world(true)?;
    let automatic = prepare_auto(&mut a, 2, GRIN, true)?;
    let op = automatic.get("op").checked()?;
    assert_eq!(status(&mut a, op)?.get("auto_finalizing_seconds").and_then(Value::as_u64), Some(0));
    a.hands.advance(Duration::from_secs(63));
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    assert_eq!(a.kinds()?, vec!["reply_signed"]);
    assert!(a.kinds()?.is_empty(), "no second signature on the next poll");
    let current = status(&mut a, op)?;
    assert_eq!(current.get("state").and_then(Value::as_str), Some("finalized"));
    assert_eq!(current.get("auto_finalizing_seconds").and_then(Value::as_u64), Some(63));
    assert_eq!(a.signatures()?, 1);
    let manual = prepare_auto(&mut a, 2, GRIN, false)?;
    let manual_op = manual.get("op").checked()?;
    assert_eq!(status(&mut a, manual_op)?.get("auto_finalizing_seconds"), Some(&Value::Null));
    a.restart()?;
    assert_eq!(status(&mut a, op)?.get("auto_finalizing_seconds"), Some(&Value::Null));
    assert_eq!(status(&mut a, manual_op)?.get("session_expired").and_then(Value::as_bool), Some(true));
    Ok(())
}

#[test]
fn lost_first_receipt_is_recovered_after_restart_without_a_second_payment() -> TestResult {
    let World { mut a, .. } = world(true)?;
    let intent = a.rpc("paycore.send.intent", json!({}))?.checked()?;
    let op = intent.get("intent_id").checked()?;
    let quote = a.rpc("paycore.send.quote", json!({"amount":"1000000000"}))?.checked()?;
    let params = json!({
        "intent_id":op, "amount":"1000000000", "expected_amount":quote.get("amount"),
        "expected_fee":quote.get("fee"), "deliver_to":hex(&contact(2)?), "auto_finalize":true
    });
    let first = a.rpc("paycore.send.prepare", params.clone())?.checked()?;
    assert_eq!(first.get("op"), Some(op));
    let reserved = a.b()?.core().balance().reserved;
    // The first answer did not reach its window.
    a.restart()?;
    assert_eq!(a.rpc("paycore.send.intent", json!({}))?.checked()?.get("pending"), Some(op));
    let replay = a.rpc("paycore.send.prepare", params.clone())?.checked()?;
    assert_eq!(replay.get("op"), Some(op));
    assert_eq!(replay.get("replayed"), Some(&json!(true)));
    let mut changed = params.clone();
    changed["auto_finalize"] = json!(false);
    assert!(a.rpc("paycore.send.prepare", changed)?.is_err());
    let mut separate = params.clone();
    separate["intent_id"] = json!("55".repeat(16));
    assert!(a.rpc("paycore.send.prepare", separate)?.is_err());
    assert_eq!(a.b()?.core().balance().reserved, reserved);
    assert_eq!(a.b()?.core().sends().len(), 1);
    a.rpc("paycore.send.ack", json!({"op":op}))?.checked()?;
    a.restart()?;
    assert!(a.rpc("paycore.send.intent", json!({}))?.checked()?.get("intent_id").is_some());
    assert_eq!(a.rpc("paycore.send.prepare", params)?.checked()?.get("op"), Some(op));
    assert_eq!(a.b()?.core().sends().len(), 1);
    Ok(())
}

#[test]
fn contact_expired_retry_quotes_its_reserve_without_releasing_it() -> TestResult {
    let World { mut a, mut b, mut chain, .. } = world(true)?;
    let amount = "9950000000";
    let payment = prepare_auto(&mut a, 2, amount.parse::<u64>().checked()?, true)?;
    let op = payment.get("op").checked()?;
    assert_eq!(a.b()?.core().balance().spendable, 0);
    assert!(a.rpc("paycore.send.quote", json!({"amount": amount, "expired_contact_op": op}))?.is_err());
    let old = a.b()?.core().balance().reserved;
    a.restart()?;
    let no_cancel = a.rpc("paycore.send.quote", json!({"amount": amount}))?;
    assert!(no_cancel.is_err());
    let quote = a.rpc("paycore.send.quote", json!({"amount": amount, "expired_contact_op": op}))?.checked()?;
    assert_eq!(quote.get("amount").and_then(Value::as_str), Some(amount));
    assert_eq!(a.b()?.core().balance().reserved, old);
    // Cancel alone is durable, even if preparing the new payment fails.
    a.rpc("paycore.send.cancel", json!({"op": op}))?.checked()?;
    let failed = a.rpc("paycore.send.prepare", json!({
        "amount": amount,
        "deliver_to": hex(&contact(2)?),
        "expected_amount": amount,
        "expected_fee": "1",
    }))?;
    assert!(failed.is_err());
    assert_eq!(a.b()?.core().balance().reserved, 0);
    a.restart()?;
    assert_eq!(status(&mut a, op)?.get("state").and_then(Value::as_str), Some("cancelled"));
    let replacement = a.rpc("paycore.send.prepare", json!({
        "amount": amount,
        "deliver_to": hex(&contact(2)?),
        "auto_finalize": true,
        "expected_amount": amount,
        "expected_fee": quote.get("fee"),
    }))?.checked()?;
    assert_ne!(replacement.get("op"), Some(op));
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    assert_eq!(a.kinds()?, vec!["reply_signed"]);
    let final_result = a.rpc("paycore.send.result", json!({"op": replacement.get("op")}))?.checked()?;
    let tx = unhex(final_result.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    assert_eq!(a.b()?.core().balance().reserved, 0);
    assert_eq!(b.b()?.core().balance().spendable, amount.parse::<u64>().checked()?);
    Ok(())
}

#[test]
fn manual_signing_waits_without_arming_and_only_the_owner_resumes() -> TestResult {
    for manual in ["paycore.send.finalize", "paycore.send.finalize_held"] {
        let World { mut a, mut b, .. } = world(true)?;
        let p = a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
        let op = p.get("op").checked()?;
        let op_id: [u8; 16] = unhex(op.as_str().checked()?)?.try_into().checked()?;
        let reply = b.rpc("paycore.receive.draft", json!({"slate": p.get("slate")}))?.checked()?;
        let s2 = reply.get("slate").and_then(Value::as_str).checked()?;
        let params = if manual.ends_with("_held") {
            a.b()?.core_mut().send_hold_reply(&op_id, s2.as_bytes()).checked()?;
            json!({"op": op})
        } else {
            json!({"op": op, "slate": s2})
        };
        a.b()?.set_auto_sign(true);
        let reserve = a.b()?.core().balance().reserved;
        let tip = a.b()?.core().tip().checked()?;
        for (state, selected, time, note, expected) in [
            (ChainState::Behind, Some(tip), Some(1_000), None, "catch_up"),
            (ChainState::Unknown, None, None, None, "connection"),
            (ChainState::AtTip, Some(tip), Some(1_000), Some(SigningWait::Preliminary), "preliminary"),
            (ChainState::AtTip, Some(tip), Some(1_000), Some(SigningWait::Comparison), "comparison"),
            (ChainState::AtTip, Some(tip), None, None, "time"),
            (ChainState::AtTip, Some((tip.0, [120; 32])), Some(1_000), None, "catch_up"),
        ] {
            a.state.set(state);
            a.sel.set(selected);
            a.clock.set(time);
            a.signing_block.set(note);
            assert_eq!(a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?.get("signing_wait"), Some(&json!(expected)));
            assert!(a.rpc(manual, params.clone())?.is_err());
            assert_eq!(a.signatures()?, 0);
            assert_eq!(a.b()?.core().armed_at(&op_id), None);
            let waiting = status(&mut a, op)?;
            assert_eq!(waiting.get("state"), Some(&json!("prepared")));
            assert_eq!(waiting.get("reply_held"), Some(&json!(true)));
            assert_eq!(a.b()?.core().balance().reserved, reserve);
        }
        a.state.set(ChainState::AtTip);
        a.sel.set(Some(tip));
        a.clock.set(Some(1_000));
        assert!(a.kinds()?.is_empty());
        assert_eq!(a.signatures()?, 0);

        // A new chain observation is required even after the arm is durable.
        a.settled_reads.set(Some(2));
        assert!(a.rpc(manual, params.clone())?.is_err());
        assert!(a.b()?.core().armed_at(&op_id).is_some());
        assert_eq!(a.signatures()?, 0);
        assert_eq!(status(&mut a, op)?.get("state"), Some(&json!("awaiting_chain")));
        let review = a.rpc("paycore.send.review", json!({"op": op}))?.checked()?;
        assert_eq!(review.get("can_cancel"), Some(&json!(false)));

        a.settled_reads.set(None);
        assert!(a.kinds()?.is_empty());
        let final_reply = a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
        assert_eq!(a.signatures()?, 1);
        a.sel.set(None);
        let replay = a.rpc(manual, params)?.checked()?;
        assert_eq!(replay, final_reply);
        assert_eq!(a.signatures()?, 1);
    }
    Ok(())
}

#[test]
fn invoice_payer_waits_for_the_selected_tip_and_receiving_needs_no_selection() -> TestResult {
    let World { mut a, mut b, .. } = world(true)?;
    b.state.set(ChainState::Unknown);
    b.sel.set(None);
    b.clock.set(None);
    let initial = a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
    assert!(b.rpc("paycore.receive.draft", json!({"slate": initial.get("slate")}))?.is_ok());
    let sent = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    a.rpc("paycore.send.cancel", json!({"op": sent.get("op")}))?.checked()?;

    let invoice = b.rpc("paycore.invoice.issue", json!({"amount": GRIN.to_string()}))?.checked()?;
    let slate = invoice.get("slate").checked()?;
    let limits = a.rpc("paycore.invoice.review", json!({"slate": slate}))?.checked()?;
    let request = json!({"slate": slate, "max_amount": limits.get("amount"), "max_fee": limits.get("fee")});
    let tip = a.b()?.core().tip().checked()?;
    let before = (a.b()?.core().journal_tail(), a.b()?.core().balance());
    for (state, selected, time, blocker) in [
        (ChainState::Behind, Some(tip), Some(1_000), None),
        (ChainState::Unknown, None, None, None),
        (ChainState::AtTip, Some(tip), Some(1_000), Some(SigningWait::Preliminary)),
        (ChainState::AtTip, Some(tip), Some(1_000), Some(SigningWait::Comparison)),
        (ChainState::AtTip, Some(tip), None, None),
    ] {
        a.state.set(state);
        a.sel.set(selected);
        a.clock.set(time);
        a.signing_block.set(blocker);
        assert!(a.rpc("paycore.invoice.pay", request.clone())?.is_err());
        assert_eq!(a.signatures()?, 0);
        assert_eq!((a.b()?.core().journal_tail(), a.b()?.core().balance()), before);
    }
    a.state.set(ChainState::AtTip);
    a.sel.set(Some(tip));
    a.clock.set(Some(1_000));
    a.settled_reads.set(Some(2));
    assert!(a.rpc("paycore.invoice.pay", request.clone())?.is_err());
    assert_eq!(a.signatures()?, 0);
    assert_eq!((a.b()?.core().journal_tail(), a.b()?.core().balance()), before);
    a.settled_reads.set(None);
    let paid = a.rpc("paycore.invoice.pay", request.clone())?.checked()?;
    assert_eq!(a.signatures()?, 1);
    a.sel.set(None);
    assert_eq!(a.rpc("paycore.invoice.pay", request)?.checked()?, paid);
    assert_eq!(a.signatures()?, 1);
    let done = b.rpc("paycore.invoice.finalize", json!({
        "slate_id": invoice.get("slate_id"), "slate": paid.get("slate"),
    }))?.checked()?;
    assert!(done.get("tx").and_then(Value::as_str).is_some_and(|tx| !tx.is_empty()));
    Ok(())
}

/// Whatever the relay does, the recipient gets the message once, a retry is
/// the same message, and a silent relay does not grow the journal.
#[test]
fn relay_troubles_never_duplicate_or_change_the_message() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        ..
    } = world(true)?;
    let p = prepare(&mut a, 2, GRIN)?;
    let op: [u8; 16] = unhex((*p.get("op").checked()?).as_str().checked()?)?.try_into().checked()?;
    let sealed = a.b()?.core().delivery_envelope(&op).checked()?;

    relay.borrow_mut().mode = Mode::Down;
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "waiting_relay");
    let ops = a.sim.ops();
    for _ in 0..5 {
        a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    }
    assert_eq!(a.sim.ops(), ops, "a silent relay grew the journal");
    assert_eq!(relay.borrow().held_for(contact(2)?), 0);

    for (mode, name) in [(Mode::Busy, "queue_busy"), (Mode::Full, "queue_full")] {
        relay.borrow_mut().mode = mode;
        let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), name);
    }

    // stored, but the acknowledgement is lost: the wallet tries again
    relay.borrow_mut().mode = Mode::Silent;
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "waiting_relay");
    assert_eq!(relay.borrow().held_for(contact(2)?), 1);
    relay.borrow_mut().mode = Mode::Up;
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "relay_accepted");
    {
        let relay = relay.borrow();
        assert_eq!(relay.held_for(contact(2)?), 1, "the retry was a second message");
        assert_eq!((*relay.stored.get(0).checked()?).0, sealed.event_id);
        let (_, from, to, text) = relay.stored.first().checked()?;
        assert_eq!(pack(from, to, text), sealed.bytes);
    }
    assert_eq!(a.post.0.borrow().seals, 1, "the envelope was sealed again");
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!(a.signatures()?, 0);
    Ok(())
}

#[test]
fn reopened_wallet_reports_expired_exchanges_and_does_not_deliver_the_old_request() -> TestResult {
    let World { relay, mut a, .. } = world(true)?;
    let send = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.invoice.issue", json!({"amount": GRIN.to_string()}))?.checked()?;
    let before = a.rpc("paycore.history", json!({}))?.checked()?;
    assert_eq!((*(*(*before.get("sends").checked()?).get(0).checked()?).get("session_expired").checked()?), false);
    assert_eq!((*(*(*before.get("incoming").checked()?).get(0).checked()?).get("session_expired").checked()?), false);

    a.restart()?;
    let after = a.rpc("paycore.history", json!({}))?.checked()?;
    assert_eq!((*(*(*after.get("sends").checked()?).get(0).checked()?).get("locked").checked()?), true);
    assert_eq!((*(*(*after.get("sends").checked()?).get(0).checked()?).get("session_expired").checked()?), true);
    assert_eq!((*(*(*after.get("incoming").checked()?).get(0).checked()?).get("session_expired").checked()?), true);
    assert_eq!((*(*(*after.get("incoming").checked()?).get(0).checked()?).get("signature_unknown").checked()?), false);
    let state = status(&mut a, send.get("op").checked()?)?;
    assert_eq!((*state.get("session_expired").checked()?), true);
    assert_eq!((*state.get("reserve").checked()?), true);
    a.b()?.set_auto_sign(true);
    let result = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*result.get("published").checked()?), json!([]));
    assert_eq!(relay.borrow().publishes, 0);
    assert_eq!(a.signatures()?, 0);
    Ok(())
}

/// The recipient's reply is stored by its mailbox and resent as it is.
#[test]
fn a_reply_is_resent_not_rebuilt() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        ..
    } = world(true)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    relay.borrow_mut().mode = Mode::Down;
    let pending = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(pending.pointer("/events/0/kind"), Some(&json!("reply_pending")));
    assert_eq!(pending.pointer("/events/0/stored"), Some(&json!(true)));
    assert_eq!(pending.pointer("/events/0/auto_output").and_then(Value::as_str).map(str::len), Some(66));
    assert_eq!(b.kinds()?, vec!["reply_pending"]);
    b.restart()?;
    relay.borrow_mut().mode = Mode::Up;
    let receipt = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(receipt.pointer("/events/0/kind"), Some(&json!("payment_answered")));
    for field in ["id", "from", "amount", "slate_id"] {
        let path = format!("/events/0/{field}");
        assert_eq!(pending.pointer(&path).checked()?, receipt.pointer(&path).checked()?);
    }
    assert!(b.kinds()?.is_empty());
    assert_eq!(b.post.0.borrow().seals, 1, "the reply was sealed again");
    assert_eq!(b.encodes.get(), 1, "the reply was built again");
    assert_eq!(relay.borrow().held_for(contact(1)?), 1);
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    Ok(())
}

/// A request that already carries a signature cannot be answered: it is
/// dropped by itself and does not hide what else came in the same round.
#[test]
fn a_request_signed_too_early_is_dropped_and_the_others_are_answered() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(true)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let other = prepare(&mut a, 2, GRIN)?;
    let mut early: Value = serde_json::from_str(other.get("slate").and_then(Value::as_str).checked()?).checked()?;
    early.pointer_mut("/sigs/0").and_then(Value::as_object_mut).checked()?.insert("part".into(), json!("11".repeat(64)));
    relay.borrow_mut().inject(contact(1)?, contact(2)?, &early.to_string())?;
    assert_eq!(b.kinds()?, vec!["payment_answered", "dropped"]);
    assert!(b.kinds()?.is_empty(), "nothing comes again");
    Ok(())
}

#[test]
fn auto_reply_output_reappears_in_the_verified_history_only_after_mining() -> TestResult {
    let World { mut a, mut b, mut chain, .. } = world(true)?;
    let request = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let answer = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let commit = answer.pointer("/events/0/auto_output").checked()?;
    assert_eq!(answer.pointer("/events/0/reply_time"), Some(&json!(1000)));
    assert_eq!(answer.pointer("/events/0/auto"), Some(&json!(true)));
    b.restart()?;
    let before = b.rpc("paycore.history", json!({}))?.checked()?;
    assert_eq!(before.get("found"), Some(&json!([])));
    assert_eq!(before.get("incoming"), Some(&json!([])));
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    let fin = a.rpc("paycore.send.finalize_held", json!({"op": request.get("op").checked()?}))?.checked()?;
    let tx = unhex(fin.get("tx").and_then(Value::as_str).checked()?)?;
    chain.mine(&tx, &mut [&mut a, &mut b])?;
    let after = b.rpc("paycore.history", json!({}))?.checked()?;
    assert_eq!(after.pointer("/found/0/commit"), Some(commit));
    assert_eq!(after.pointer("/found/0/amount"), answer.pointer("/events/0/amount"));
    assert_eq!(after.pointer("/found/0/height"), Some(&json!(chain.height)));
    assert_eq!(after.get("incoming"), Some(&json!([])));
    assert_eq!(after.get("receipt_time"), Some(&json!(1000)));
    b.clock.set(None);
    assert_eq!(b.rpc("paycore.history", json!({}))?.checked()?.get("receipt_time"), Some(&Value::Null));
    b.clock.set(Some(1000));
    let original = b.sel.replace(Some((chain.height, [0xaa; 32])));
    assert_eq!(b.rpc("paycore.history", json!({}))?.checked()?.get("receipt_time"), Some(&Value::Null));
    b.sel.set(original);
    b.rpc("paycore.search.start", json!({}))?.checked()?;
    assert_eq!(b.rpc("paycore.history", json!({}))?.checked()?.get("receipt_time"), Some(&Value::Null));
    Ok(())
}

#[test]
fn auto_reply_keeps_its_local_link_when_completion_must_be_retried() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(true)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    relay.borrow_mut().fail_finish_once = true;
    let first = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(first.pointer("/events/0/kind"), Some(&json!("reply_pending")));
    assert_eq!(first.pointer("/events/0/stored"), Some(&json!(true)));
    assert!(first.pointer("/events/0/auto_output").is_some());
    b.restart()?;
    let second = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(second.pointer("/events/0/kind"), Some(&json!("payment_answered")));
    assert_eq!(second.pointer("/events/0/id"), first.pointer("/events/0/id"));
    assert_eq!(b.encodes.get(), 1);
    Ok(())
}

#[test]
fn nostr_resends_saved_reply_after_auto_receive_is_disabled() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(true)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    relay.borrow_mut().mode = Mode::Down;
    assert_eq!(b.kinds()?, vec!["reply_pending"]);
    let (s1_id, saved) = b.post.0.borrow().replies.iter().next()
        .map(|(id, reply)| (*id, reply.clone())).checked()?;

    b.rpc("paycore.receive.set_auto", json!({"on": false}))?.checked()?;
    b.restart()?;
    let wallet_writes = b.sim.ops();
    for mode in [Mode::Silent, Mode::Late, Mode::Busy] {
        relay.borrow_mut().mode = mode;
        assert_eq!(b.kinds()?, vec!["reply_pending"]);
        assert!(!b.post.0.borrow().done.contains(&s1_id));
    }
    relay.borrow_mut().mode = Mode::Up;
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    assert!(b.post.0.borrow().done.contains(&s1_id));
    assert!(b.kinds()?.is_empty());
    assert_eq!(b.sim.ops(), wallet_writes, "resending created new wallet state");
    assert_eq!(b.encodes.get(), 1);
    assert_eq!(b.post.0.borrow().seals, 1);
    assert_eq!(relay.borrow().held_for(contact(1)?), 1);
    let s2 = relay.borrow().stored.iter().find(|m| m.0 == saved.event_id).cloned().checked()?;
    assert_eq!(pack(&s2.1, &s2.2, &s2.3), saved.bytes);
    Ok(())
}

#[test]
fn a_waypoint_conflict_before_or_during_automatic_receive_keeps_the_reply_private() -> TestResult {
    let World { mut a, mut b, .. } = world(true)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    for permitted_checks in [0, 1] {
        b.auto_checks.set(Some(permitted_checks));
        assert_eq!(b.kinds()?, vec!["deferred"]);
        assert_eq!(b.encodes.get(), 0);
        assert!(b.post.0.borrow().replies.is_empty());
    }
    b.auto_checks.set(None);
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    assert_eq!(b.encodes.get(), 1);
    Ok(())
}

/// An envelope the relay did not accept is not offered again at once: the
/// pause grows with every refusal up to a limit. Trouble on our own side of
/// the relay is retried soon, and the user can ask for a try right now.
#[test]
fn a_refused_envelope_waits_before_it_is_offered_again() -> TestResult {
    let World { relay, mut a, .. } = world(true)?;
    let (first, longest) = (Duration::from_millis(300), Duration::from_millis(900));
    a.b()?.set_publish_retry(first, longest);
    prepare(&mut a, 2, GRIN)?;
    relay.borrow_mut().mode = Mode::Down;
    let tries = |relay: &Rc<RefCell<Relay>>| relay.borrow().publishes;
    let before = tries(&relay);
    let pump = |wallet: &mut Wallet, now: bool| -> TestResult<(usize, u64)> {
        let response = wallet.rpc("paycore.delivery.pump", json!({"now": now}))?.checked()?;
        let published = response.get("published").and_then(Value::as_array).checked()?.len();
        let waiting = response.get("waiting").and_then(Value::as_u64).checked()?;
        Ok((published, waiting))
    };
    assert_eq!(pump(&mut a, false)?, (1, 0));
    assert_eq!(tries(&relay), before + 1);
    // at once, and again: nothing is offered, the envelope waits
    for _ in 0..3 {
        assert_eq!(pump(&mut a, false)?, (0, 1));
    }
    assert_eq!(tries(&relay), before + 1);
    // after the first pause it is offered once more, and then waits twice as long
    a.hands.advance(first + Duration::from_millis(50));
    assert_eq!(pump(&mut a, false)?, (1, 0));
    assert_eq!(tries(&relay), before + 2);
    a.hands.advance(first + Duration::from_millis(50));
    assert_eq!(pump(&mut a, false)?, (0, 1), "the pause did not grow");
    a.hands.advance(first);
    assert_eq!(pump(&mut a, false)?, (1, 0));
    assert_eq!(tries(&relay), before + 3);
    // the pause stops growing at the limit
    a.hands.advance(longest + Duration::from_millis(50));
    assert_eq!(pump(&mut a, false)?, (1, 0));
    a.hands.advance(longest + Duration::from_millis(50));
    assert_eq!(pump(&mut a, false)?, (1, 0), "the pause grew past its limit");
    assert_eq!(tries(&relay), before + 5);
    // the user asks: now
    assert_eq!(pump(&mut a, true)?, (1, 0));
    assert_eq!(tries(&relay), before + 6);
    // trouble before the relay is retried after the first pause, however
    // long the envelope has been waiting
    relay.borrow_mut().mode = Mode::Busy;
    assert_eq!(pump(&mut a, true)?, (1, 0));
    assert_eq!(pump(&mut a, false)?, (0, 1));
    a.hands.advance(first + Duration::from_millis(50));
    relay.borrow_mut().mode = Mode::Up;
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "relay_accepted");
    // accepted: nothing waits and nothing is offered
    assert_eq!(pump(&mut a, true)?, (0, 0));
    // the pauses are the bridge's own: the default is the product's
    assert_eq!(fly_paycore_bridge::PUBLISH_RETRY_FIRST, Duration::from_secs(2));
    assert_eq!(fly_paycore_bridge::PUBLISH_RETRY_MAX, Duration::from_secs(300));
    Ok(())
}

/// Past the delivery window nothing is published; the payment stays open
/// until the user cancels it.
#[test]
fn an_expired_envelope_is_not_published() -> TestResult {
    let World { relay, mut a, .. } = world(true)?;
    let p = prepare(&mut a, 2, GRIN)?;
    relay.borrow_mut().mode = Mode::Down;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    relay.borrow_mut().mode = Mode::Up;
    a.clock.set(Some(WINDOW_END));
    let before = relay.borrow().publishes;
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "expired");
    assert_eq!(relay.borrow().publishes, before);
    assert_eq!((*a.rpc("paycore.delivery.pump", json!({}))?.checked()?.get("published").checked()?), json!([]));
    let st = status(&mut a, p.get("op").checked()?)?;
    assert_eq!((st.get("state").checked()?, st.get("delivery").checked()?), (&json!("prepared"), &json!("expired")));
    assert_ne!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), "0");
    a.rpc("paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), "0");
    // without a confirmed clock the transport's own verdict is taken
    let late = prepare(&mut a, 2, GRIN)?;
    a.clock.set(None);
    relay.borrow_mut().mode = Mode::Late;
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "expired");
    assert_eq!((*a.rpc("paycore.delivery.pump", json!({}))?.checked()?.get("published").checked()?), json!([]));
    a.rpc("paycore.send.cancel", json!({"op": (*late.get("op").checked()?)}))?.checked()?;
    relay.borrow_mut().mode = Mode::Up;
    // an unconfirmed clock does not stop publishing: the relay enforces the window
    let q = prepare(&mut a, 2, GRIN)?;
    a.clock.set(None);
    let r = a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("op").checked()?), (*q.get("op").checked()?));
    assert_eq!((*(*(*r.get("published").checked()?).get(0).checked()?).get("delivery").checked()?), "relay_accepted");
    Ok(())
}

/// Garbage and floods cost a bounded amount of work, write nothing and sign
/// nothing; a sender who keeps sending rubbish is muted.
#[test]
fn floods_and_garbage_are_bounded() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        ..
    } = world(true)?;
    let p = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let ops = a.sim.ops();
    let me = contact(1)?;

    // the awaited contact floods us with rubbish, a stranger joins in
    for n in 0..40 {
        relay.borrow_mut().inject(contact(2)?, me, &format!("{{\"rubbish\":{n}}}"))?;
        relay.borrow_mut().inject(contact(9)?, me, "not even json")?;
    }
    relay.borrow_mut().inject(contact(8)?, me, &"x".repeat(200 * 1024))?;
    let mut rounds = 0;
    loop {
        let before = a.decodes.get();
        let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
        let events = (*ev.get("events").checked()?).as_array().checked()?.clone();
        if events.is_empty() {
            break;
        }
        rounds += 1;
        assert!(rounds < 100, "the flood never drained");
        assert!(events.len() <= MAX_RECEIVE);
        let worked = a.decodes.get() - before;
        assert!(
            worked <= 3 * MAX_PER_SENDER,
            "one call decoded {worked} messages"
        );
        for e in &events {
            assert!(
                ["dropped", "deferred"].contains(&e["kind"].as_str().checked()?),
                "{e}"
            );
        }
    }
    // every sender was cut off at the same number of invalid messages
    assert_eq!(a.decodes.get(), 2 * MAX_STRIKES, "muted senders were still read");
    assert_eq!(a.sim.ops(), ops, "rubbish reached the journal");
    assert_eq!(a.signatures()?, 0);
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("state").checked()?), "prepared");

    // while muted, even a good reply is not read
    b.kinds()?;
    let before = a.decodes.get();
    let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("reason").checked()?), "sender is muted");
    assert_eq!(a.decodes.get(), before);
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("reply_held").checked()?), false);

    // a new payment to the contact lifts the mute
    let q = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.kinds()?;
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!((*status(&mut a, q.get("op").checked()?)?.get("reply_held").checked()?), true);
    // reopening the wallet lifts it too
    for _ in 0..MAX_STRIKES {
        relay.borrow_mut().inject(contact(2)?, me, "rubbish")?;
    }
    while !a.kinds()?.is_empty() {}
    relay.borrow_mut().inject(contact(2)?, me, "rubbish")?;
    assert_eq!(
        (*(*(*a.rpc("paycore.delivery.receive", json!({}))?.checked()?.get("events").checked()?).get(0).checked()?).get("reason").checked()?),
        "sender is muted"
    );
    a.restart()?;
    relay.borrow_mut().inject(contact(2)?, me, "rubbish")?;
    assert_eq!(
        (*(*(*a.rpc("paycore.delivery.receive", json!({}))?.checked()?.get("events").checked()?).get(0).checked()?).get("reason").checked()?),
        "not a slate"
    );
    Ok(())
}

/// Replies to payments this copy of the wallet does not know, as after a return to
/// an older copy, do not mute the contact.
#[test]
fn replies_to_unknown_payments_do_not_mute_an_honest_contact() -> TestResult {
    let reply = {
        let World { relay, mut a, mut b, .. } = world(true)?;
        prepare(&mut a, 2, GRIN)?;
        a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        assert_eq!(b.kinds()?, vec!["payment_answered"]);
        let reply = relay.borrow().stored.last().checked()?.3.clone();
        reply
    };
    let World { relay, mut a, mut b, mut chain } = world(true)?;
    chain.fund(2, &[3 * GRIN], &mut [&mut a, &mut b])?;
    chain.empty(1, &mut [&mut a, &mut b])?;
    a.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    for _ in 0..=MAX_STRIKES {
        relay.borrow_mut().inject(contact(2)?, contact(1)?, &reply)?;
        while !a.kinds()?.is_empty() {}
    }
    prepare(&mut b, 1, GRIN)?;
    b.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(a.kinds()?, vec!["payment_answered"]);
    Ok(())
}

#[test]
fn replayed_signed_reply_never_prompts_for_a_second_signature() -> TestResult {
    let World { relay, mut a, mut b, mut chain } = world(true)?;
    let prepared = prepare(&mut a, 2, GRIN)?;
    let op = prepared.get("op").checked()?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    let reply = relay.borrow().stored.last().checked()?.3.clone();
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    let signed = a.rpc("paycore.send.finalize_held", json!({"op": op}))?.checked()?;
    let tx = unhex(signed.get("tx").and_then(Value::as_str).checked()?)?;
    assert_eq!(a.signatures()?, 1);
    for expected in ["finalized", "confirmed"] {
        if expected == "confirmed" {
            chain.mine(&tx, &mut [&mut a, &mut b])?;
            a.restart()?;
        }
        let before = (a.signatures()?, a.b()?.core().journal_tail(), a.b()?.core().balance());
        relay.borrow_mut().inject(contact(2)?, contact(1)?, &reply)?;
        assert_eq!(a.kinds()?, vec!["dropped"]);
        assert!(a.kinds()?.is_empty());
        let current = status(&mut a, op)?;
        assert_eq!(current.get("state").and_then(Value::as_str), Some(expected));
        assert_eq!(current.get("reply_held"), Some(&json!(false)));
        assert_eq!((a.signatures()?, a.b()?.core().journal_tail(), a.b()?.core().balance()), before);
    }
    Ok(())
}

/// A reply counts only from the contact the payment went to, only once, and
/// only while the payment is open.
#[test]
fn replies_from_the_wrong_place_or_time_are_refused() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        ..
    } = world(true)?;
    let mut c = Wallet::new(3, &relay)?;
    c.b()?
        .core_mut()
        .chain_advance(&Advance {
            height: 1,
            hash: [1; 32],
            ..Advance::default()
        })
        .checked()?;
    let p = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let ops = a.sim.ops();

    // a third party got hold of S1 and answers it with a valid reply
    let theirs = c
        .rpc("paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?
        .checked()?;
    relay
        .borrow_mut()
        .inject(contact(3)?, contact(1)?, (*theirs.get("slate").checked()?).as_str().checked()?)?;
    let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("kind").checked()?), "dropped");
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("reason").checked()?), "reply does not come from the recipient");
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("reply_held").checked()?), false);
    assert_eq!(a.sim.ops(), ops);

    // the real reply arrives twice; the second changes nothing
    b.kinds()?;
    let genuine = relay.borrow().stored.last().checked()?.3.clone();
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    let ops = a.sim.ops();
    relay.borrow_mut().inject(contact(2)?, contact(1)?, &genuine)?;
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!(a.sim.ops(), ops, "a repeated reply was written again");
    // the recipient changes its mind and sends another valid reply
    let other = b
        .rpc("paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?
        .checked()?;
    relay
        .borrow_mut()
        .inject(contact(2)?, contact(1)?, (*other.get("slate").checked()?).as_str().checked()?)?;
    let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("reason").checked()?), "another reply was already chosen");
    assert_eq!(a.signatures()?, 0);

    // a reply to a cancelled payment is not kept
    let q = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    a.rpc("paycore.send.cancel", json!({"op": (*q.get("op").checked()?)}))?.checked()?;
    b.kinds()?;
    let ev = a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("reason").checked()?), "operation was cancelled");
    assert!(a.rpc("paycore.send.finalize_held", json!({"op": (*q.get("op").checked()?)}))?.is_err());
    assert_eq!(a.signatures()?, 0);
    // none of this counted against the recipient
    let r = prepare(&mut a, 2, GRIN / 2)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.kinds()?;
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    assert_eq!((*status(&mut a, r.get("op").checked()?)?.get("reply_held").checked()?), true);
    Ok(())
}

#[test]
fn unattended_receive_is_on_by_default_unless_the_owner_chose() -> TestResult {
    let World { mut b, .. } = world(false)?;
    let since = |w: &mut Wallet| -> TestResult<Value> {
        Ok(w.rpc("paycore.info", json!({}))?.checked()?.get("auto_receive_since").cloned().unwrap_or(Value::Null))
    };
    assert_eq!(since(&mut b)?, Value::Null);
    b.b.as_mut().checked()?.set_auto_receive_default(true);
    b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert!(since(&mut b)?.is_u64(), "a profile whose owner never chose receives by itself");
    // The owner switches it off: that choice stays, also after a restart.
    b.rpc("paycore.receive.set_auto", json!({"on": false}))?.checked()?;
    b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(since(&mut b)?, Value::Null);
    b.restart()?;
    b.b.as_mut().checked()?.set_auto_receive_default(true);
    b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(since(&mut b)?, Value::Null);
    Ok(())
}

#[test]
fn default_auto_receive_storage_failure_is_visible_and_rate_limited() -> TestResult {
    let World { mut a, mut b, .. } = world(false)?;
    let payment = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.b()?.set_auto_receive_default(true);
    b.sim.set_fault(Some(Fault::Fail(b.sim.ops())));
    let pending = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let event = pending.get("events").and_then(|events| events.get(0)).checked()?;
    assert_eq!(event.get("kind"), Some(&json!("needs_approval")));
    assert_eq!(event.get("slate"), payment.get("slate"));
    let status = b.rpc("paycore.info", json!({}))?.checked()?;
    assert!(status.get("auto_receive_error").and_then(Value::as_str).checked()?.contains("automatic receive setup failed"));
    assert!(b.b()?.core_mut().auto_receive_since().is_none());
    let after_failure = b.sim.ops();
    b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(b.sim.ops(), after_failure, "the retry interval does not write repeatedly");
    let (events, _) = fly_paycore_bridge::runner::round(b.b()?);
    assert!(events.iter().any(|event| event.contains("auto_receive_setup_error")), "the background worker reports the failure");
    let (events, _) = fly_paycore_bridge::runner::round(b.b()?);
    assert!(!events.iter().any(|event| event.contains("auto_receive_setup_error")), "the same failure is not repeatedly notified");
    // half a minute later it is tried again, and not a second sooner; a journal
    // that failed once refuses until it is opened again, and that is told anew
    for (seconds, again) in [(29, false), (1, true)] {
        b.hands.advance(Duration::from_secs(seconds));
        let (events, _) = fly_paycore_bridge::runner::round(b.b()?);
        assert_eq!(events.iter().any(|event| event.contains("auto_receive_setup_error")), again);
    }
    Ok(())
}

/// Giving a receipt up stops the reply that is on its way to a relay.
#[test]
fn an_abandoned_receipt_stops_its_reply() -> TestResult {
    let World { mut a, mut b, .. } = world(false)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let event = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let s1 = event.pointer("/events/0/slate").checked()?.clone();
    let slate_id = event.pointer("/events/0/slate_id").checked()?.clone();
    b.rpc("paycore.receive.draft", json!({"slate": s1}))?.checked()?;
    assert!(b.post.0.borrow().stopped.is_empty());
    b.rpc("paycore.receive.abandon", json!({"slate_id": slate_id}))?.checked()?;
    let id = b.post.0.borrow().stopped.first().copied().checked()?;
    assert_eq!(event.pointer("/events/0/id").and_then(Value::as_str), Some(id.iter().map(|b| format!("{b:02x}")).collect::<String>().as_str()));
    assert_eq!(b.kinds()?, vec!["dropped"], "and the request goes with it");
    Ok(())
}

/// A disk that does not take the record of the key puts the answer off. The
/// request is not lost with it.
#[test]
fn an_automatic_answer_waits_for_the_record_of_its_key() -> TestResult {
    let World { mut a, mut b, .. } = world(false)?;
    b.rpc("paycore.receive.set_auto", json!({"on":true}))?.checked()?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    b.sim.set_fault(Some(Fault::Fail(b.sim.ops())));
    let event = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((event.pointer("/events/0/kind"), event.pointer("/events/0/reason")), (Some(&json!("deferred")), Some(&json!("key_record"))));
    assert!(b.post.0.borrow().replies.is_empty());
    b.sim.set_fault(None);
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    Ok(())
}

/// The same after a restart, when only the saved reply tells of the approval.
#[test]
fn a_receipt_abandoned_after_a_restart_stops_its_saved_reply() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(false)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let event = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let (id, slate_id) = (event.pointer("/events/0/id").checked()?.clone(), event.pointer("/events/0/slate_id").checked()?.clone());
    let draft = b.rpc("paycore.receive.draft", json!({"slate": event.pointer("/events/0/slate").checked()?}))?.checked()?;
    relay.borrow_mut().mode = Mode::Down;
    b.rpc("paycore.delivery.reply", json!({"id": id, "slate": draft.get("slate").checked()?}))?.checked()?;
    b.restart()?;
    assert_eq!(b.kinds()?, vec!["reply_pending"]);
    b.rpc("paycore.receive.abandon", json!({"slate_id": slate_id}))?.checked()?;
    assert_eq!(b.post.0.borrow().stopped.len(), 1);
    assert_eq!(b.kinds()?, vec!["dropped"]);
    Ok(())
}

/// A request that ran out leaves the screen and is not answered by itself.
#[test]
fn a_request_that_ran_out_is_dropped_and_never_answered() -> TestResult {
    let World { mut a, mut b, .. } = world(false)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["needs_approval"]);
    b.post.0.borrow_mut().answered_until = Some(u64::MAX);
    assert_eq!(b.kinds()?, vec!["needs_approval"]);
    b.post.0.borrow_mut().answered_until = Some(1);
    b.rpc("paycore.receive.set_auto", json!({"on":true}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["dropped"]);
    assert!(b.kinds()?.is_empty() && b.post.0.borrow().replies.is_empty());
    Ok(())
}

#[test]
fn a_manual_draft_survives_queue_failure_restart_and_auto_receive() -> TestResult {
    let World { relay, mut a, mut b, mut chain } = world(false)?;
    let p = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let event = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let id = event.pointer("/events/0/id").checked()?;
    let s1 = event.pointer("/events/0/slate").and_then(Value::as_str).checked()?;
    let draft = b.rpc("paycore.receive.draft", json!({"slate":s1}))?.checked()?;
    let reply = json!({"id":id,"slate":draft.get("slate").checked()?});
    b.post.0.borrow_mut().reply_store_full = true;
    let failed = b.rpc("paycore.delivery.reply", reply.clone())?.checked()?;
    assert_eq!(failed.get("stored"), Some(&json!(false)));
    b.post.0.borrow_mut().reply_store_full = false;
    b.restart()?;
    b.rpc("paycore.receive.set_auto", json!({"on":true}))?.checked()?;
    let mut changed: Value = serde_json::from_str(s1).checked()?;
    changed.as_object_mut().checked()?.insert("amt".into(), json!("1000000001"));
    relay.borrow_mut().inject(contact(3)?, contact(2)?, &changed.to_string())?;
    assert_eq!(b.kinds()?, vec!["needs_approval", "dropped"]);
    assert_eq!(b.kinds()?, vec!["needs_approval"]);
    assert!(b.post.0.borrow().replies.is_empty());
    assert!(b.rpc("paycore.delivery.reply", json!({"id":id,"slate":s1}))?.is_err());
    assert_eq!(b.rpc("paycore.receive.draft", json!({"slate":s1}))?.checked()?, draft);
    relay.borrow_mut().mode = Mode::Down;
    let queued = b.rpc("paycore.delivery.reply", reply)?.checked()?;
    assert_eq!(queued.get("stored"), Some(&json!(true)));
    assert_eq!(queued.get("sent"), Some(&json!(false)));
    b.restart()?;
    relay.borrow_mut().mode = Mode::Up;
    let receipt = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!(receipt.pointer("/events/0/kind"), Some(&json!("payment_answered")));
    assert_eq!(receipt.pointer("/events/0/auto"), Some(&json!(false)));
    assert_eq!(relay.borrow().stored.last().checked()?.3, draft.get("slate").and_then(Value::as_str).checked()?);
    assert_eq!(b.post.0.borrow().seals, 1);
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    let fin = a.rpc("paycore.send.finalize_held", json!({"op": p.get("op")}))?.checked()?;
    chain.mine(&unhex(fin.get("tx").and_then(Value::as_str).checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!(b.b()?.core().balance().spendable, GRIN);
    Ok(())
}

#[test]
fn a_manual_receipt_retries_only_the_failed_local_completion() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(false)?;
    a.b()?.set_slatepack(true);
    b.b()?.set_slatepack(true);
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let event = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let s1 = event.pointer("/events/0/slate").checked()?;
    let draft = b.rpc("paycore.receive.draft", json!({"slate": s1}))?.checked()?;
    let reply = json!({"id":event.pointer("/events/0/id"), "slate":draft.get("slate")});
    relay.borrow_mut().fail_finish_once = true;
    let failed = b.rpc("paycore.delivery.reply", reply.clone())?.checked_error()?;
    assert_eq!(failed.pointer("/data/kind"), Some(&json!("incoming_unavailable")));
    let attempts = relay.borrow().publishes;
    let done = b.rpc("paycore.delivery.reply", reply)?.checked()?;
    assert_eq!(done.get("sent"), Some(&json!(true)));
    assert_eq!(relay.borrow().publishes, attempts);
    assert!(b.kinds()?.is_empty());
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    Ok(())
}

/// With unattended receive off, an incoming payment waits for the user and
/// the approved reply goes back through the mailbox.
#[test]
fn an_incoming_payment_can_wait_for_approval() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        mut chain,
    } = world(false)?;
    let p = prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let ops = b.sim.ops();
    let ev = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("kind").checked()?), "needs_approval");
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("slate").checked()?), (*p.get("slate").checked()?));
    // The event names the payment, for the note of who delivered it
    let read = b.rpc("paycore.slate.read", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    let first = (*(*ev.get("events").checked()?).get(0).checked()?).clone();
    assert_eq!((first.get("slate_id").checked()?, first.get("amount").checked()?), (read.get("slate_id").checked()?, &json!(GRIN.to_string())));
    assert_eq!(b.sim.ops(), ops, "an unapproved payment was written");
    // it stays with the transport until the user decides
    b.restart()?;
    let ev = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    assert_eq!((*(*(*ev.get("events").checked()?).get(0).checked()?).get("kind").checked()?), "needs_approval");
    let id = (*(*(*ev.get("events").checked()?).get(0).checked()?).get("id").checked()?).clone();

    let s2 = b
        .rpc("paycore.receive.draft", json!({"slate": (*(*(*ev.get("events").checked()?).get(0).checked()?).get("slate").checked()?)}))?
        .checked()?;
    b.post.0.borrow_mut().reply_store_full = true;
    let failed = b.rpc("paycore.delivery.reply", json!({"id": id, "slate": s2.get("slate").checked()?}))?.checked()?;
    assert_eq!(failed.get("sent"), Some(&json!(false)));
    assert_eq!(failed.get("stored"), Some(&json!(false)));
    assert_eq!(b.kinds()?, vec!["needs_approval"]);
    b.post.0.borrow_mut().reply_store_full = false;
    relay.borrow_mut().mode = Mode::Down;
    let sent = b
        .rpc("paycore.delivery.reply", json!({"id": id, "slate": (*s2.get("slate").checked()?)}))?
        .checked()?;
    assert_eq!((*sent.get("sent").checked()?), false);
    assert_eq!(sent.get("stored"), Some(&json!(true)));
    assert_eq!(sent.get("expired"), Some(&json!(false)));
    relay.borrow_mut().mode = Mode::Up;
    let sent = b
        .rpc("paycore.delivery.reply", json!({"id": id, "slate": (*s2.get("slate").checked()?)}))?
        .checked()?;
    assert_eq!((*sent.get("sent").checked()?), true);
    assert_eq!(b.post.0.borrow().seals, 1);
    assert!(b.kinds()?.is_empty(), "an answered payment came again");

    assert_eq!(a.kinds()?, vec!["reply_held"]);
    let fin = a
        .rpc("paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?
        .checked()?;
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("state").checked()?), "confirmed");

    // the user may also decline: the message is acknowledged and gone
    prepare(&mut a, 2, GRIN / 2)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let ev = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    b.rpc("paycore.delivery.ack", json!({"id": (*(*(*ev.get("events").checked()?).get(0).checked()?).get("id").checked()?)}))?
        .checked()?;
    assert!(b.kinds()?.is_empty());
    Ok(())
}

/// The owner approves a payment, its sealed reply does not get through, and the
/// owner gives the payment up. The transport still keeps the reply: neither the
/// owner's press nor the request coming again may send it.
#[test]
fn a_payment_given_up_is_not_answered_with_the_kept_reply() -> TestResult {
    let World { relay, mut a, mut b, .. } = world(false)?;
    prepare(&mut a, 2, GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let ev = b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    let asked = ev.pointer("/events/0").checked()?.clone();
    let id = asked.get("id").checked()?.clone();
    let made = b.rpc("paycore.receive.draft", json!({"slate": asked.get("slate").checked()?}))?.checked()?;
    let s2 = made.get("slate").checked()?.clone();
    relay.borrow_mut().mode = Mode::Down;
    let sent = b.rpc("paycore.delivery.reply", json!({"id": id, "slate": s2}))?.checked()?;
    assert_eq!(sent.get("stored"), Some(&json!(true)));
    b.rpc("paycore.receive.abandon", json!({"slate_id": asked.get("slate_id").checked()?}))?.checked()?;
    relay.borrow_mut().mode = Mode::Up;
    let held = relay.borrow().held_for(contact(1)?);

    assert!(b.rpc("paycore.delivery.reply", json!({"id": id, "slate": s2}))?.is_err());
    b.kinds()?;
    b.restart()?;
    assert!(b.rpc("paycore.delivery.reply", json!({"id": id, "slate": s2}))?.is_err(), "nor after a restart, without an approval");
    b.kinds()?;
    assert_eq!(relay.borrow().held_for(contact(1)?), held, "the reply left");
    Ok(())
}

/// The same payment with slates as Slatepack text, the form the real
/// transport carries and other Grin wallets read.
#[test]
fn a_payment_travels_as_slatepack_text() -> TestResult {
    let World {
        relay,
        mut a,
        mut b,
        mut chain,
    } = world(true)?;
    a.b()?.set_slatepack(true);
    b.b()?.set_slatepack(true);
    let p = prepare(&mut a, 2, 2 * GRIN)?;
    let s1 = (*p.get("slate").checked()?).as_str().checked()?;
    assert!(s1.starts_with("BEGINSLATEPACK."), "{s1}");
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    // what crosses the relay is Slatepack text, in both directions
    assert_eq!((*relay.borrow().stored.get(0).checked()?).3, s1);
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    assert!((*relay.borrow().stored.get(1).checked()?).3.starts_with("BEGINSLATEPACK."));
    assert_eq!(a.kinds()?, vec!["reply_held"]);
    let fin = a
        .rpc("paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?
        .checked()?;
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    chain.empty(4, &mut [&mut a, &mut b])?;
    assert_eq!((*status(&mut a, p.get("op").checked()?)?.get("state").checked()?), "confirmed");
    assert_eq!(
        (*b.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("spendable").checked()?),
        (2 * GRIN).to_string()
    );
    // the port codec was not used at all
    assert_eq!((a.decodes.get(), a.encodes.get()), (0, 0));
    assert_eq!((b.decodes.get(), b.encodes.get()), (0, 0));

    // by hand, too: JSON is no longer taken, Slatepack text is
    let q = a
        .rpc("paycore.send.prepare", json!({"amount": "1000000000"}))?
        .checked()?;
    assert!((*q.get("slate").checked()?).as_str().checked()?.starts_with("BEGINSLATEPACK."));
    let e = b
        .rpc("paycore.receive.draft", json!({"slate": "{\"not\":\"armor\"}"}))?
        .checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("kind").checked()?), "codec");
    let s2 = b
        .rpc("paycore.receive.draft", json!({"slate": (*q.get("slate").checked()?)}))?
        .checked()?;
    a.rpc(
        "paycore.send.finalize",
        json!({"op": (*q.get("op").checked()?), "slate": (*s2.get("slate").checked()?)}),
    )?
    .checked()?;
    // so does armor longer than any request or reply, which is not even read
    let read = a.decodes.get();
    let long = format!("BEGINSLATEPACK. {} ENDSLATEPACK.", "a".repeat(fly_paycore_bridge::MAX_INCOMING_SLATEPACK));
    relay.borrow_mut().inject(contact(2)?, contact(1)?, &long)?;
    assert_eq!(a.rpc("paycore.delivery.receive", json!({}))?.checked()?["events"][0]["reason"], "too large");
    assert_eq!(a.decodes.get(), read);
    // rubbish in armor counts against the sender like any other rubbish
    relay
        .borrow_mut()
        .inject(contact(2)?, contact(1)?, "BEGINSLATEPACK. nonsense ENDSLATEPACK.")?;
    assert_eq!(
        (*(*(*a.rpc("paycore.delivery.receive", json!({}))?.checked()?.get("events").checked()?).get(0).checked()?).get("reason").checked()?),
        "not a slate"
    );
    Ok(())
}

/// An identity starts a transport and contact edits update the existing one.
#[test]
fn identity_and_contacts_drive_the_transport() -> TestResult {
    use fly_paycore_bridge::ports::{MailboxFactory, TransportSpec};
    use fly_paycore_wallet::{npub_encode, nsec_decode, nsec_encode};
    /// identity secret, store key, contacts
    type Spec = ([u8; 32], [u8; 32], Vec<[u8; 32]>);
    struct Seen {
        specs: Vec<Spec>,
        updates: Vec<Vec<[u8; 32]>>,
        alive: u32,
        overlap: bool,
        fail: bool,
    }
    struct Tracked(Rc<RefCell<Seen>>, Post);
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.0.borrow_mut().alive -= 1;
        }
    }
    impl Mailbox for Tracked {
        fn set_contacts(&mut self, contacts: &[[u8; 32]]) -> Result<(), String> {
            self.0.borrow_mut().updates.push(contacts.to_vec());
            Ok(())
        }
        fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
            self.1.seal(to, text)
        }
        fn publish(&mut self, e: &Envelope) -> Published {
            self.1.publish(e)
        }
        fn next_incoming(&mut self) -> Option<Incoming> {
            self.1.next_incoming()
        }
        fn resend_reply(&mut self, i: &[u8; 32]) -> Option<Published> {
            self.1.resend_reply(i)
        }
        fn reply(&mut self, i: &[u8; 32], t: &str) -> Published {
            self.1.reply(i, t)
        }
        fn done(&mut self, i: &[u8; 32]) {
            self.1.done(i)
        }
    }

    let relay = Relay::new();
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let sim = Sim::new();
    let core = Core::create(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), identity(5), kc(5)?, 0, 3).checked()?;
    let mut ports = Wallet::new(6, &relay)?.ports();
    ports.mailbox = None;
    let mut b: B = Bridge::new(core, ports);
    let seen = Rc::new(RefCell::new(Seen { specs: vec![], updates: vec![], alive: 0, overlap: false, fail: false }));
    let (log, post_relay) = (seen.clone(), relay.clone());
    let factory: MailboxFactory = Box::new(move |spec: &TransportSpec| {
        let mut s = log.borrow_mut();
        if s.alive != 0 {
            s.overlap = true;
        }
        if s.fail {
            return Err("Tor did not come up".to_string());
        }
        s.specs.push((*spec.identity_secret, *spec.store_key, spec.contacts.clone()));
        s.alive += 1;
        let post = Post(Rc::new(RefCell::new(PostState {
            me: [0; 32],
            relay: post_relay.clone(),
            reply_store_full: false,
            answered_until: None,
            stopped: vec![],
            done: BTreeSet::new(),
            round: BTreeSet::new(),
            replies: BTreeMap::new(),
            seals: 0,
        })));
        Ok(Box::new(Tracked(log.clone(), post)))
    });
    let rpc = |b: &mut B, method: &str, params: Value| -> TestResult<Result<Value, Value>> {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let v: Value = serde_json::from_str(&b.call(&req.to_string())).checked()?;
        Ok(match v.get("result") {
            Some(r) => Ok(r.clone()),
            None => Err(v.get("error").checked()?.clone()),
        })
    };

    // no identity: no transport, and nothing was started
    b.set_mailbox_factory(factory);
    assert_eq!(rpc(&mut b, "paycore.identity.get", json!({}))?.checked()?, json!({"public": null}));
    assert!(rpc(&mut b, "paycore.identity.export", json!({}))?.is_err());
    assert!(seen.borrow().specs.is_empty());

    // a new identity starts the transport with it
    let id = rpc(&mut b, "paycore.identity.create", json!({}))?.checked()?;
    let public: [u8; 32] = unhex((*id.get("public").checked()?).as_str().checked()?)?.try_into().checked()?;
    assert_eq!((*id.get("npub").checked()?), npub_encode(&public).checked()?);
    assert_eq!((id.get("imported").checked()?, id.get("previous").checked()?), (&json!(false), &json!([])));
    let exported = rpc(&mut b, "paycore.identity.export", json!({}))?.checked()?;
    let nsec = (*exported.get("nsec").checked()?).as_str().checked()?.to_string();
    assert!(nsec.starts_with("nsec1"));
    {
        let s = seen.borrow();
        assert_eq!(s.specs.len(), 1);
        assert_eq!((*s.specs.get(0).checked()?).0, *nsec_decode(&nsec).checked()?, "the transport got another key");
        assert!((*s.specs.get(0).checked()?).1 != (*s.specs.get(0).checked()?).0 && (*s.specs.get(0).checked()?).2.is_empty());
    }
    assert_eq!((*(*rpc(&mut b, "paycore.identity.create", json!({}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "refused");

    // A contact key changes the subscriptions, a rename does not.
    let bob = contact(2)?;
    rpc(&mut b, "paycore.contacts.set", json!({"npub": npub_encode(&bob).checked()?, "name": "Bob"}))?.checked()?;
    assert_eq!(seen.borrow().specs.len(), 1);
    assert_eq!(seen.borrow().updates, vec![vec![bob]]);
    rpc(&mut b, "paycore.contacts.set", json!({"key": hex(&bob), "name": "Robert"}))?.checked()?;
    assert_eq!(seen.borrow().updates.len(), 1);
    rpc(&mut b, "paycore.contacts.set", json!({"key": hex(&contact(3)?), "name": "Carol"}))?.checked()?;
    let list = rpc(&mut b, "paycore.contacts.list", json!({}))?.checked()?;
    assert_eq!((*(*(*list.get("contacts").checked()?).get(0).checked()?).get("name").checked()?), "Carol");
    assert_eq!((*(*list.get("contacts").checked()?).get(1).checked()?), json!({
        "key": hex(&bob),
        "npub": npub_encode(&bob).checked()?,
        "transport": "nostr",
        "linked_key": null,
        "needs_signed_invite": false,
        "name": "Robert",
        "glaux_route": null,
        "address": null,
        "phrase": "unavailable",
        "checked": false,
        // nothing is known of who this is; without an address a payment names nobody else
        "level": 0,
        "automatic": true
    }));
    for (params, kind) in [
        (json!({"npub": "npub1nonsense", "name": "X"}), "invalid_params"),
        (json!({"key": hex(&[0xFF; 32]), "name": "X"}), "refused"),
        (json!({"key": hex(&bob), "name": ""}), "refused"),
        (json!({"name": "nobody"}), "invalid_params"),
    ] {
        assert_eq!((*(*rpc(&mut b, "paycore.contacts.set", params)?.checked_error()?.get("data").checked()?).get("kind").checked()?), kind);
    }
    rpc(&mut b, "paycore.contacts.remove", json!({"key": hex(&contact(3)?)}))?.checked()?;
    assert_eq!((*(*rpc(&mut b, "paycore.contacts.remove", json!({"key": hex(&contact(3)?)}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "not_found");
    let mut both = vec![bob, contact(3)?];
    both.sort_unstable();
    assert_eq!(seen.borrow().specs.len(), 1);
    assert_eq!(seen.borrow().updates, vec![vec![bob], both, vec![bob]]);

    // an imported identity replaces the old one and the transport follows
    let theirs = nsec_encode(&secret(7)).checked()?;
    assert_eq!((*(*rpc(&mut b, "paycore.identity.import", json!({"nsec": "nsec1nonsense"}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "invalid_params");
    assert_eq!((*(*rpc(&mut b, "paycore.identity.import", json!({"nsec": theirs.as_str()}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "refused");
    let id = rpc(&mut b, "paycore.identity.import", json!({"nsec": theirs.as_str(), "replace": true}))?.checked()?;
    assert_eq!((*id.get("public").checked()?), hex(&contact(7)?));
    assert_eq!((id.get("imported").checked()?, id.get("previous").checked()?), (&json!(true), &json!([npub_encode(&public).checked()?])));
    // Only an explicit retry with the very same secret succeeds without rotating.
    let retry = rpc(&mut b, "paycore.identity.import", json!({"nsec": theirs.as_str(), "replace": true}))?.checked()?;
    assert_eq!(retry, id);
    let denied = rpc(&mut b, "paycore.identity.import", json!({"nsec": theirs.as_str()}))?.checked_error()?;
    assert_eq!(denied.get("data").and_then(|d| d.get("kind")).checked()?, "refused");
    // n - 7 has the same public x coordinate as 7, but another transport store key.
    let mut opposite = grin_util::secp::constants::CURVE_ORDER;
    let low = opposite.last_mut().checked()?;
    *low = low.checked_sub(7).checked()?;
    let other = nsec_encode(&opposite).checked()?;
    let conflict = rpc(&mut b, "paycore.identity.import", json!({"nsec": other.as_str(), "replace": true}))?.checked_error()?;
    assert_eq!(conflict.get("data").and_then(|d| d.get("kind")).checked()?, "conflict");
    assert_eq!(rpc(&mut b, "paycore.identity.get", json!({}))?.checked()?, id);
    {
        let s = seen.borrow();
        assert_eq!(s.specs.len(), 2);
        let new = s.specs.get(1).checked()?;
        assert_eq!(new.0, secret(7));
        assert_eq!(new.2, vec![bob]);
        assert_ne!(new.1, (*s.specs.first().checked()?).1, "the store key did not follow the identity");
        assert_eq!(s.alive, 1);
        assert!(!s.overlap, "two transports were alive at once");
    }

    // a transport that does not start leaves none running, and a later start works
    seen.borrow_mut().fail = true;
    let next = nsec_encode(&secret(8)).checked()?;
    rpc(&mut b, "paycore.identity.import", json!({"nsec": next.as_str(), "replace": true}))?.checked()?;
    assert_eq!(seen.borrow().alive, 0);
    let e = rpc(&mut b, "paycore.send.prepare", json!({"amount": "1", "deliver_to": hex(&bob)}))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("kind").checked()?), "no_mailbox");
    seen.borrow_mut().fail = false;
    let next = nsec_encode(&secret(9)).checked()?;
    rpc(&mut b, "paycore.identity.import", json!({"nsec": next.as_str(), "replace": true}))?.checked()?;
    assert_eq!(seen.borrow().alive, 1);
    drop(b);
    assert_eq!(seen.borrow().alive, 0, "the transport outlived the bridge");
    Ok(())
}

#[test]
fn contact_link_rpc_requires_reviewed_addresses_and_reports_both_keys() -> TestResult {
    let mut w = Wallet::new(1, &Relay::new())?;
    let n = contact(2)?;
    let g = ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes();
    let addr = w.b()?.core().receive_address().checked()?;
    w.b()?.core_mut().contact_set(n, "Bob", Some(addr)).checked()?;
    w.b()?.core_mut().contact_set_glaux(g, "Bob", "glaux2:test", None).checked()?;
    let link = "paycore.contacts.link";
    let mut request = json!({
        "nostr":hex(&n), "glaux":hex(&g), "linked":true,
        "nostr_address":hex(&addr), "glaux_address":null
    });
    for field in ["nostr", "glaux", "nostr_address", "glaux_address", "linked"] {
        let mut incomplete = request.clone();
        incomplete.as_object_mut().checked()?.remove(field);
        let error = w.rpc(link, incomplete)?.checked_error()?;
        assert_eq!(error.pointer("/data/kind").checked()?, "invalid_params");
    }
    let mut stale = request.clone();
    *stale.get_mut("nostr_address").checked()? = Value::Null;
    assert!(w.rpc(link, stale)?.is_err());
    assert_eq!(w.rpc(link, request.clone())?.checked()?, json!({"linked":true}));
    w.restart()?;
    let list = w.rpc("paycore.contacts.list", json!({}))?.checked()?;
    let rows = list.get("contacts").and_then(Value::as_array).checked()?;
    assert_eq!(rows.len(), 2);
    for (key, other, kind) in [(n, g, "nostr"), (g, n, "glaux")] {
        let key = hex(&key);
        let row = rows.iter().find(|r| r.get("key").and_then(Value::as_str) == Some(key.as_str())).checked()?;
        assert_eq!(row.get("linked_key").and_then(Value::as_str).checked()?, hex(&other));
        assert_eq!(row.get("transport").checked()?, kind);
    }
    *request.get_mut("linked").checked()? = Value::Bool(false);
    assert_eq!(w.rpc(link, request)?.checked()?, json!({"linked":false}));
    let list = w.rpc("paycore.contacts.list", json!({}))?.checked()?;
    assert!(list.get("contacts").and_then(Value::as_array).checked()?.iter()
        .all(|row| row.get("linked_key") == Some(&Value::Null)));
    Ok(())
}

fn pair_for_comparison() -> TestResult<World> {
    let mut world = world(false)?;
    let alice = world.a.b()?.core().receive_address().checked()?;
    let bob = world.b.b()?.core().receive_address().checked()?;
    world.a.b()?.core_mut().contact_set(contact(2)?, "Bob", Some(bob)).checked()?;
    world.b.b()?.core_mut().contact_set(contact(1)?, "Alice", Some(alice)).checked()?;
    Ok(world)
}

fn phrase_state(wallet: &mut Wallet, peer: u8) -> TestResult<String> {
    let key = hex(&contact(peer)?);
    let list = wallet.rpc("paycore.contacts.list", json!({}))?.checked()?;
    let contact = list.get("contacts").and_then(Value::as_array).checked()?.iter()
        .find(|item| item.get("key").and_then(Value::as_str) == Some(key.as_str())).checked()?;
    Ok(contact.get("phrase").and_then(Value::as_str).checked()?.to_owned())
}

fn start_phrase(wallet: &mut Wallet, peer: u8) -> TestResult {
    assert_eq!(wallet.rpc("paycore.contacts.compare", json!({"key":hex(&contact(peer)?)}))?.checked()?,
        json!({"check":"waiting"}));
    Ok(())
}

fn pump_phrase(world: &mut World) -> TestResult {
    world.a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    world.b.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    world.a.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    world.b.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    Ok(())
}

/// Both wallets pass after three words each and a final acknowledgement.
/// A replay to a newly opened wallet cannot answer a new responder challenge.
#[test]
fn contact_phrase_is_six_live_words_and_an_acknowledgement() -> TestResult {
    let mut world = pair_for_comparison()?;
    let alice = contact(1)?;
    let bob = contact(2)?;
    let seq_a = world.a.b()?.core().journal_tail();
    let seq_b = world.b.b()?.core().journal_tail();
    assert_eq!(phrase_state(&mut world.a, 2)?, "idle");
    start_phrase(&mut world.a, 2)?;
    for _ in 0..6 { pump_phrase(&mut world)?; }
    assert_eq!(phrase_state(&mut world.a, 2)?, "waiting");
    assert_eq!(phrase_state(&mut world.b, 1)?, "waiting");
    pump_phrase(&mut world)?;
    assert_eq!(phrase_state(&mut world.a, 2)?, "matches");
    assert_eq!(phrase_state(&mut world.b, 1)?, "matches");
    assert_eq!(world.a.b()?.core().journal_tail(), seq_a);
    assert_eq!(world.b.b()?.core().journal_tail(), seq_b);
    assert!(world.a.b()?.core().messages(&bob).is_empty());
    assert!(world.b.b()?.core().messages(&alice).is_empty());
    let packets = world.relay.borrow().stored.clone();
    assert_eq!(packets.len(), 7);
    for (number, (_, from, _, text)) in (1u8..=7).zip(&packets) {
        assert_eq!(*from, if number.is_multiple_of(2) { bob } else { alice });
        assert_eq!(text.split(' ').nth(3), Some(number.to_string().as_str()));
    }
    world.b.restart()?;
    for (_, from, to, text) in packets {
        if to == bob { world.relay.borrow_mut().inject(from, to, &text)?; }
    }
    pump_phrase(&mut world)?;
    assert_eq!(phrase_state(&mut world.b, 1)?, "waiting");
    assert_eq!(world.b.b()?.core().journal_tail(), seq_b);
    Ok(())
}

#[test]
fn contact_phrase_refuses_missing_data_and_reports_an_address_mismatch() -> TestResult {
    let mut missing = world(false)?;
    let bob = contact(2)?;
    let reason = missing.a.rpc("paycore.contacts.compare", json!({"key":hex(&bob)}))?.checked_error()?;
    assert_eq!(reason.pointer("/data/reason").and_then(Value::as_str), Some("the contact has no address to check"));
    let mut world = pair_for_comparison()?;
    let alice_address = world.a.b()?.core().receive_address().checked()?;
    let previous = world.b.b()?.core().receive_address().checked()?;
    world.a.rpc("paycore.contacts.set", json!({
        "key":hex(&bob), "name":"Bob", "address":hex(&alice_address)
    }))?.checked()?;
    let stale = world.a.rpc("paycore.contacts.compare", json!({"key":hex(&bob), "expected_address":hex(&previous)}))?.checked_error()?;
    assert_eq!(stale.pointer("/data/reason").and_then(Value::as_str), Some("the contact details changed"));
    assert_eq!(phrase_state(&mut world.a, 2)?, "idle");
    start_phrase(&mut world.a, 2)?;
    for _ in 0..7 { pump_phrase(&mut world)?; }
    assert_eq!(phrase_state(&mut world.a, 2)?, "mismatch");
    assert_eq!(phrase_state(&mut world.b, 1)?, "mismatch");
    assert!(world.a.b()?.core().contacts().iter().all(|c| !c.checked));
    assert!(world.b.b()?.core().contacts().iter().all(|c| !c.checked));
    Ok(())
}

#[test]
fn simultaneous_phrase_starts_choose_one_attempt_and_address_edits_clear_its_result() -> TestResult {
    let mut world = pair_for_comparison()?;
    let alice = contact(1)?;
    let bob = contact(2)?;
    start_phrase(&mut world.a, 2)?;
    start_phrase(&mut world.b, 1)?;
    for _ in 0..8 { pump_phrase(&mut world)?; }
    assert_eq!(phrase_state(&mut world.a, 2)?, "matches");
    assert_eq!(phrase_state(&mut world.b, 1)?, "matches");
    let bob_address = world.b.b()?.core().receive_address().checked()?;
    world.a.rpc("paycore.contacts.set", json!({
        "key":hex(&bob), "name":"Robert", "address":hex(&bob_address)
    }))?.checked()?;
    assert_eq!(phrase_state(&mut world.a, 2)?, "matches");
    world.a.rpc("paycore.contacts.set", json!({"key":hex(&bob), "name":"Robert"}))?.checked()?;
    assert_eq!(phrase_state(&mut world.a, 2)?, "unavailable");
    world.a.rpc("paycore.contacts.set", json!({
        "key":hex(&bob), "name":"Robert", "address":hex(&bob_address)
    }))?.checked()?;
    assert_eq!(phrase_state(&mut world.a, 2)?, "idle");
    assert!(world.b.b()?.core().messages(&alice).is_empty());
    Ok(())
}

fn phrase_notice(token: u8, started: u64, word: &str) -> String {
    format!(
        "{}\x1eGrinSight-contact-check-v1\n{} {} {started} 9 {word}",
        fly_paycore_wallet::MESSAGE_PREFIX, hex(&[token; 16]), hex(&[0x32; 16]),
    )
}

fn take_phrase_event(wallet: &mut Wallet) -> TestResult<Value> {
    let received = wallet.rpc("paycore.delivery.receive", json!({}))?.checked()?;
    Ok(received.pointer("/events/0").checked()?.clone())
}

#[test]
fn owner_mark_delivers_one_address_bound_hint_without_marking_the_peer() -> TestResult {
    let mut world = pair_for_comparison()?;
    let alice = contact(1)?;
    let bob = contact(2)?;
    let alice_address = world.a.b()?.core().receive_address().checked()?;
    let bob_tail = world.b.b()?.core().journal_tail();

    for on in [true, true, false] {
        assert_eq!(world.a.rpc("paycore.contacts.check", json!({"key":hex(&bob), "on":on}))?.checked()?,
            json!({"checked":on}));
        world.a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
        assert_eq!(world.relay.borrow().held_for(bob), 1);
    }
    let (_, from, to, text) = world.relay.borrow().stored.first().checked()?.clone();
    assert_eq!((from, to), (alice, bob));
    let mut fields = text.strip_prefix("GSTEXT1\n\x1eGrinSight-contact-check-v1\n").checked()?.split(' ');
    for _ in 0..2 {
        let nonce = unhex(fields.next().checked()?)?;
        assert_eq!(nonce.len(), 16);
        assert!(nonce.iter().any(|b| *b != 0));
    }
    assert!(fields.next().checked()?.parse::<u64>().checked()? > 0);
    assert_eq!(fields.next(), Some("9"));
    let words = world.b.b()?.core().contact_code(&alice).checked()?;
    assert_eq!(fields.next(), words.first().map(String::as_str));

    let received = take_phrase_event(&mut world.b)?;
    assert_eq!(received.get("kind"), Some(&json!("contact_phrase")));
    assert_eq!(received.get("from"), Some(&json!(hex(&alice))));
    assert_eq!(received.get("check"), Some(&json!("peer_checked")));
    assert_eq!(received.get("address"), Some(&json!(hex(&alice_address))));
    assert_eq!(phrase_state(&mut world.b, 1)?, "idle");
    assert_eq!(world.b.b()?.core().journal_tail(), bob_tail);
    assert!(world.b.b()?.core().contacts().iter().all(|c| !c.checked));
    assert!(world.b.b()?.core().messages(&alice).is_empty());

    // Even a repackaged copy with another event ID carries the same token.
    world.relay.borrow_mut().inject(alice, bob, &text)?;
    assert_eq!(take_phrase_event(&mut world.b)?.get("kind"), Some(&json!("dropped")));
    assert_eq!(world.b.b()?.core().journal_tail(), bob_tail);
    Ok(())
}

#[test]
fn contact_mark_hint_checks_sender_address_age_and_local_mark() -> TestResult {
    let mut world = pair_for_comparison()?;
    let alice = contact(1)?;
    let bob = contact(2)?;
    let words = world.b.b()?.core().contact_code(&alice).checked()?;
    let first = words.first().checked()?;
    // No wall-clock test fixtures in the wallet data or confirmed chain time.
    let now = world.b.hands.clock().unix();
    let recent_offline = now.checked_sub(6 * 24 * 60 * 60).checked()?;
    let too_old = now.checked_sub(7 * 24 * 60 * 60 + 1).checked()?;
    let future = now.checked_add(120).checked()?;
    let tail = world.b.b()?.core().journal_tail();

    for (sender, token, started, word, reason) in [
        (contact(3)?, 1, now, first.as_str(), "contact comparison message did not apply"),
        (alice, 2, too_old, first.as_str(), "contact comparison message did not apply"),
        (alice, 3, future, first.as_str(), "contact comparison message did not apply"),
        (alice, 4, now, "wrongword", "contact comparison needs a fresh check"),
        (alice, 4, now, "wrongword", "contact comparison message did not apply"),
    ] {
        world.relay.borrow_mut().inject(sender, bob, &phrase_notice(token, started, word))?;
        let received = take_phrase_event(&mut world.b)?;
        assert_eq!(received.get("kind"), Some(&json!("dropped")));
        assert_eq!(received.get("reason"), Some(&json!(reason)));
        assert_eq!(received.get("check"), None);
    }
    world.relay.borrow_mut().inject(alice, bob, &phrase_notice(5, recent_offline, first))?;
    assert_eq!(take_phrase_event(&mut world.b)?.get("check"), Some(&json!("peer_checked")));
    assert_eq!(world.b.b()?.core().journal_tail(), tail);

    world.b.rpc("paycore.contacts.check", json!({"key":hex(&alice), "on":true}))?.checked()?;
    world.relay.borrow_mut().inject(alice, bob, &phrase_notice(6, now, first))?;
    assert_eq!(take_phrase_event(&mut world.b)?.get("kind"), Some(&json!("dropped")));
    world.b.rpc("paycore.contacts.check", json!({"key":hex(&alice), "on":false}))?.checked()?;
    world.relay.borrow_mut().inject(alice, bob, &phrase_notice(6, now, first))?;
    assert_eq!(take_phrase_event(&mut world.b)?.get("kind"), Some(&json!("dropped")));

    world.b.rpc("paycore.contacts.set", json!({"key":hex(&alice), "name":"Alice"}))?.checked()?;
    world.relay.borrow_mut().inject(alice, bob, &phrase_notice(7, now, first))?;
    assert_eq!(take_phrase_event(&mut world.b)?.get("kind"), Some(&json!("dropped")));
    assert!(world.b.b()?.core().messages(&alice).is_empty());
    Ok(())
}

#[test]
fn pending_hint_cannot_leave_after_the_owner_removes_the_mark_or_edits_the_address() -> TestResult {
    let mut world = pair_for_comparison()?;
    let bob = contact(2)?;
    world.a.rpc("paycore.contacts.check", json!({"key":hex(&bob), "on":true}))?.checked()?;
    world.a.rpc("paycore.contacts.check", json!({"key":hex(&bob), "on":false}))?.checked()?;
    world.a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(world.relay.borrow().held_for(bob), 0);

    world.a.rpc("paycore.contacts.check", json!({"key":hex(&bob), "on":true}))?.checked()?;
    let alice_address = world.a.b()?.core().receive_address().checked()?;
    world.a.rpc("paycore.contacts.set", json!({"key":hex(&bob), "name":"Bob", "address":hex(&alice_address)}))?.checked()?;
    world.a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(world.relay.borrow().held_for(bob), 0);
    assert!(world.a.b()?.core().contacts().iter().all(|c| !c.checked));
    Ok(())
}

/// Messages of an earlier conversation come back from the owner's
/// contact book: shown by their time as from the archive, never sent, kept
/// once; and a conversation can be cleared on this device.
#[test]
fn archived_messages_are_kept_once_and_a_conversation_can_be_cleared() -> TestResult {
    let mut w = world(false)?;
    let a = &mut w.a;
    let bob = hex(&contact(2)?);
    a.rpc("paycore.messages.send", json!({"key": bob, "text": "новое"}))?.checked()?;
    let items = json!([
        {"id": "11".repeat(32), "dir": "out", "at": 100, "text": "давно, от меня"},
        {"id": "22".repeat(32), "dir": "in", "at": 50, "text": "ещё раньше, мне"},
    ]);
    let first = a.rpc("paycore.messages.archive", json!({"key": bob, "items": items}))?.checked()?;
    assert_eq!((first.get("added").and_then(Value::as_u64), first.get("kept").and_then(Value::as_u64)), (Some(2), Some(0)));
    let again = a.rpc("paycore.messages.archive", json!({"key": bob, "items": items}))?.checked()?;
    assert_eq!((again.get("added").and_then(Value::as_u64), again.get("kept").and_then(Value::as_u64)), (Some(0), Some(2)));
    let seals = a.post.0.borrow().seals;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(a.post.0.borrow().seals, seals, "an archived message was sealed");
    a.restart()?;
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    let seen: Vec<_> = list.as_array().checked()?.iter()
        .map(|m| (m.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(), m.get("state").and_then(Value::as_str).unwrap_or_default().to_owned())).collect();
    assert_eq!(seen.first().map(|m| (m.0.as_str(), m.1.as_str())), Some(("ещё раньше, мне", "archived")));
    assert_eq!(seen.get(1).map(|m| (m.0.as_str(), m.1.as_str())), Some(("давно, от меня", "archived")));
    assert_eq!(seen.get(2).map(|m| m.0.as_str()), Some("новое"));
    // someone who is not a contact gets nothing
    assert!(a.rpc("paycore.messages.archive", json!({"key": "77".repeat(32), "items": items}))?.checked().is_err());

    a.rpc("paycore.messages.clear", json!({"key": bob}))?.checked()?;
    a.restart()?;
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert!(list.as_array().checked()?.is_empty());
    let contacts = a.rpc("paycore.contacts.list", json!({}))?.checked()?;
    assert!(contacts.get("contacts").and_then(Value::as_array).is_some_and(|list| !list.is_empty()), "the contact stays");
    Ok(())
}

#[test]
fn invitation_step_only_uses_the_host_nostr_port() -> TestResult {
    let mut a = Wallet::new(1, &Relay::new())?;
    let stranger = contact(3)?;
    let item = (stranger, r#"gs-invite-v1:{"type":"request"}"#.to_owned());
    let ops = a.sim.ops();
    assert!(a.b()?.invitation_step(false, Some((stranger, "gs-invite-v1:{bad}".into()))).is_err());
    assert_eq!(a.b()?.invitation_step(false, Some(item.clone())), Ok((true, vec![])));
    let got = a.b()?.invitation_step(true, None).checked()?;
    assert_eq!(got, (false, vec![([9; 32], r#"gs-invite-v1:{"name":"a \"quoted\" name"}"#.into())]));
    assert_eq!(a.sim.ops(), ops);
    assert!(a.b()?.core().contacts().is_empty());
    assert!(a.rpc("paycore.invitation_step", json!({}))?.is_err());
    assert_eq!(a.post.0.borrow().seals, 0);

    // Even a live GlauxMail implementation with the same capabilities
    // must not pick up invitations when Nostr is disabled.
    let glaux = a.post.clone();
    a.b()?.set_glaux_mailbox(Box::new(glaux));
    a.b()?.replace_nostr(None, None, || false);
    assert!(a.b()?.invitation_step(true, Some(item)).is_err());
    Ok(())
}

#[test]
fn invitations_cannot_be_delivered_as_chat_or_payment_replies() -> TestResult {
    let mut w = world(false)?;
    let alice = contact(1)?;
    let bob = contact(2)?;
    let decodes = w.b.decodes.get();
    for text in ["gs-invite-v1:{}", "GSTEXT1\ngs-invite-v1:{}"] {
        assert!(w.a.rpc("paycore.messages.send", json!({"key":hex(&bob), "text":text}))?.is_err());
        let err = w.a.rpc("paycore.delivery.reply", json!({"id":hex(&[9; 32]), "slate":text}))?.checked_error()?;
        assert_eq!(err.pointer("/data/kind"), Some(&json!("invalid_params")));
        w.relay.borrow_mut().inject(alice, bob, text)?;
        assert_eq!(w.b.kinds()?, vec!["dropped"]);
    }
    assert_eq!(w.a.post.0.borrow().seals, 0);
    assert_eq!(w.b.decodes.get(), decodes);
    let history = w.b.rpc("paycore.messages.list", json!({"key":hex(&alice)}))?.checked()?;
    assert_eq!(history.get("messages"), Some(&json!([])));
    Ok(())
}

#[test]
fn chat_block_drops_words_but_allows_payments_and_unblock_restores_chat() -> TestResult {
    let mut w = world(true)?;
    let (a, b) = (&mut w.a, &mut w.b);
    let alice = contact(1)?;
    let bob = hex(&contact(2)?);
    b.b()?.set_blocked_chat(&std::collections::BTreeSet::from([alice]));
    a.rpc("paycore.messages.send", json!({"key": bob, "text": "not saved"}))?.checked()?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["dropped"]);
    assert!(b.rpc("paycore.messages.list", json!({"key":hex(&alice)}))?.checked()?
        .get("messages").and_then(Value::as_array).checked()?.is_empty());
    let _ = prepare(a, 2, 2 * GRIN)?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["payment_answered"]);
    b.b()?.set_blocked_chat(&Default::default());
    a.rpc("paycore.messages.send", json!({"key": bob, "text": "after unblock"}))?.checked()?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(b.kinds()?, vec!["message"]);
    Ok(())
}

/// K120–K122: words between contacts travel the same way as payments, are
/// kept in the journal and are never taken for a slate.
#[test]
fn text_messages_travel_and_are_kept() -> TestResult {
    let mut w = world(false)?;
    let (a, b, relay) = (&mut w.a, &mut w.b, &w.relay);
    let bob = hex(&contact(2)?);
    let alice = hex(&contact(1)?);
    let sent = a.rpc("paycore.messages.send", json!({"key": bob, "text": "Привет, это я\nвторая строка"}))?.checked()?;
    assert_eq!((*sent.get("state").checked()?), "waiting");
    let outgoing = a.rpc("paycore.messages.summary", json!({}))?.checked()?;
    assert_eq!(outgoing.pointer("/conversations/0/received_in_session").and_then(Value::as_u64), Some(0));
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!(((*(*list.get(0).checked()?).get("dir").checked()?).as_str(), (*(*list.get(0).checked()?).get("state").checked()?).as_str()), (Some("out"), Some("waiting")));

    // the delivery round publishes it; a relay accepting it is all that is said
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!((*(*list.get(0).checked()?).get("state").checked()?), "relay_accepted");

    // the other side keeps it; it is not decoded as a slate
    let decodes = b.decodes.get();
    assert_eq!(b.kinds()?, vec!["message"]);
    assert_eq!(b.decodes.get(), decodes, "a text message was taken for a slate");
    let got = (*b.rpc("paycore.messages.list", json!({"key": alice}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!(((*(*got.get(0).checked()?).get("dir").checked()?).as_str(), (*(*got.get(0).checked()?).get("text").checked()?).as_str()), (Some("in"), Some("Привет, это я\nвторая строка")));
    assert_eq!((*(*got.get(0).checked()?).get("id").checked()?), (*sent.get("id").checked()?));
    let incoming = b.rpc("paycore.messages.summary", json!({}))?.checked()?;
    assert_eq!(incoming.pointer("/conversations/0/received_in_session").and_then(Value::as_u64), Some(1));
    // kept in the journal: after a restart it is there, and not offered again
    b.restart()?;
    assert_eq!((*b.rpc("paycore.messages.list", json!({"key": alice}))?.checked()?.get("messages").checked()?).as_array().checked()?.len(), 1);
    assert!(b.kinds()?.is_empty());
    let summary = (*b.rpc("paycore.messages.summary", json!({}))?.checked()?.get("conversations").checked()?).clone();
    assert_eq!(((*(*summary.get(0).checked()?).get("key").checked()?).as_str(), (*(*summary.get(0).checked()?).get("count").checked()?).as_u64()), (Some(alice.as_str()), Some(1)));
    assert_eq!(summary.pointer("/0/received_in_session").and_then(Value::as_u64), Some(0));

    // a relay that loses it: the same envelope again, never a new one
    relay.borrow_mut().mode = Mode::Down;
    a.rpc("paycore.messages.send", json!({"key": bob, "text": "ещё"}))?.checked()?;
    let seals = a.post.0.borrow().seals;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!((*(*list.get(1).checked()?).get("state").checked()?), "waiting");
    // a restart keeps the waiting envelope
    a.restart()?;
    relay.borrow_mut().mode = Mode::Up;
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!(a.post.0.borrow().seals, seals, "the message was sealed again");
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!((*(*list.get(1).checked()?).get("state").checked()?), "relay_accepted");
    assert_eq!(b.kinds()?, vec!["message"]);
    assert_eq!(relay.borrow().stored.iter().filter(|m| m.3.ends_with("ещё")).count(), 1);

    // a closed window: not published, said so, the envelope gone
    relay.borrow_mut().mode = Mode::Down;
    a.rpc("paycore.messages.send", json!({"key": bob, "text": "поздно"}))?.checked()?;
    a.clock.set(Some(WINDOW_END));
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    let list = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!((*(*list.get(2).checked()?).get("state").checked()?), "expired");
    let publishes = relay.borrow().publishes;
    a.rpc("paycore.delivery.pump", json!({"now": true}))?.checked()?;
    assert_eq!(relay.borrow().publishes, publishes, "an expired message was published");
    a.clock.set(Some(1_000));
    relay.borrow_mut().mode = Mode::Up;
    Ok(())
}

#[test]
fn conversation_list_reports_the_receive_count_for_that_snapshot() -> TestResult {
    let mut w = world(false)?;
    let alice = contact(1)?;
    let bob = contact(2)?;
    let query = json!({"key": hex(&alice)});
    w.relay.borrow_mut().inject(alice, bob, "GSTEXT1\nfirst")?;
    assert_eq!(w.b.kinds()?, vec!["message"]);
    let shown = w.b.rpc("paycore.messages.list", query.clone())?.checked()?;

    // A later summary may include a message the window hasn't displayed yet.
    w.relay.borrow_mut().inject(alice, bob, "GSTEXT1\nsecond")?;
    assert_eq!(w.b.kinds()?, vec!["message"]);
    let summary = w.b.rpc("paycore.messages.summary", json!({}))?.checked()?;
    assert_eq!(summary.pointer("/conversations/0/received_in_session"), Some(&json!(2)));
    assert_eq!(shown.get("received_in_session"), Some(&json!(1)));
    assert_eq!(shown.pointer("/messages/0/text"), Some(&json!("first")));
    assert!(shown.pointer("/messages/1").is_none());
    let next = w.b.rpc("paycore.messages.list", query.clone())?.checked()?;
    assert_eq!(next.get("received_in_session"), Some(&json!(2)));
    assert_eq!(next.pointer("/messages/1/text"), Some(&json!("second")));
    let other = w.b.rpc("paycore.messages.list", json!({"key": hex(&contact(3)?)}))?.checked()?;
    assert_eq!(other, json!({"messages": [], "received_in_session": 0}));
    w.b.restart()?;
    let reopened = w.b.rpc("paycore.messages.list", query)?.checked()?;
    assert_eq!(reopened.get("messages"), next.get("messages"));
    assert_eq!(reopened.get("received_in_session"), Some(&json!(0)));
    Ok(())
}

/// K120, K122: only contacts, only words of a bounded size, a bounded history.
#[test]
fn text_messages_are_bounded() -> TestResult {
    let mut w = world(false)?;
    let (a, b, relay) = (&mut w.a, &mut w.b, &w.relay);
    let bob = hex(&contact(2)?);
    let alice = hex(&contact(1)?);
    // the sender's limits come before sealing
    let long = "я".repeat(1001); // 2002 bytes
    assert_eq!((*(*a.rpc("paycore.messages.send", json!({"key": bob, "text": long}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "refused");
    assert_eq!((*(*a.rpc("paycore.messages.send", json!({"key": bob, "text": ""}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "refused");
    assert_eq!((*(*a.rpc("paycore.messages.send", json!({"key": hex(&contact(3)?), "text": "hi"}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "refused");
    assert_eq!(a.post.0.borrow().seals, 0, "a refused message was sealed");

    // a stranger's words are not kept; an oversized text counts against the sender
    relay.borrow_mut().inject(contact(3)?, contact(2)?, "GSTEXT1\nkauf jetzt")?;
    let ev = (*(*b.rpc("paycore.delivery.receive", json!({}))?.checked()?.get("events").checked()?).get(0).checked()?).clone();
    assert_eq!(((*ev.get("kind").checked()?).as_str(), (*ev.get("reason").checked()?).as_str()), (Some("dropped"), Some("not a contact")));
    relay.borrow_mut().inject(contact(1)?, contact(2)?, &format!("GSTEXT1\n{}", "x".repeat(2001)))?;
    let ev = (*(*b.rpc("paycore.delivery.receive", json!({}))?.checked()?.get("events").checked()?).get(0).checked()?).clone();
    assert_eq!((*ev.get("kind").checked()?), "dropped");
    assert!((*b.rpc("paycore.messages.summary", json!({}))?.checked()?.get("conversations").checked()?).as_array().checked()?.is_empty());

    // a hundred are kept, the oldest go
    for n in 0..105 {
        a.rpc("paycore.messages.send", json!({"key": bob, "text": format!("n{n}")}))?.checked()?;
        a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    }
    let mine = (*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!(mine.as_array().checked()?.len(), 100);
    assert_eq!((*(*mine.get(0).checked()?).get("text").checked()?), "n5");
    for _ in 0..60 {
        if b.kinds()?.is_empty() {
            break;
        }
    }
    let snapshot = b.rpc("paycore.messages.list", json!({"key": alice}))?.checked()?;
    assert_eq!(snapshot.get("received_in_session"), Some(&json!(105)));
    let theirs = snapshot.get("messages").checked()?;
    assert_eq!(theirs.as_array().checked()?.len(), 100);
    assert_eq!((*(*theirs.get(99).checked()?).get("text").checked()?), "n104");

    // removing the contact removes the conversation
    a.rpc("paycore.contacts.remove", json!({"key": bob}))?.checked()?;
    a.b()?.core_mut().contact_set(contact(2)?, "Bob", None).checked()?;
    assert!((*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).as_array().checked()?.is_empty());
    a.restart()?;
    assert!((*a.rpc("paycore.messages.list", json!({"key": bob}))?.checked()?.get("messages").checked()?).as_array().checked()?.is_empty());
    Ok(())
}

#[test]
fn waiting_messages_outlive_the_rotation() -> TestResult {
    // audit round 2, finding 24: a full conversation must not drop an own
    // message the relay has not accepted yet (K122, ред. 0.41)
    let mut w = world(false)?;
    let a = &mut w.a;
    let bob = contact(2)?;
    let before = a.rpc("paycore.messages.send", json!({"key": hex(&bob), "text": "pending"}))?.checked()?;
    let id = *a.b()?.core().message_pending().get(0).checked()?;
    let envelope = a.b()?.core().message_envelope(&id).checked()?.bytes;
    for n in 0..100u8 {
        a.b()?.core_mut().message_received(bob, [n; 32], "fixture", u64::from(n)).checked()?;
    }
    let shown = (*a.rpc("paycore.messages.list", json!({"key": hex(&bob)}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!(shown.as_array().checked()?.len(), 101);
    assert_eq!((*(*shown.get(0).checked()?).get("text").checked()?), "pending");
    // one more from the contact: the oldest of the others goes, not the waiting one
    a.b()?.core_mut().message_received(bob, [200; 32], "fixture", 200).checked()?;
    let shown = (*a.rpc("paycore.messages.list", json!({"key": hex(&bob)}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!(shown.as_array().checked()?.len(), 101);
    assert_eq!((*(*shown.get(0).checked()?).get("text").checked()?), "pending");
    a.b()?.core_mut().checkpoint().checked()?;
    a.restart()?;
    assert_eq!(a.b()?.core().message_envelope(&id).map(|e| e.bytes), Some(envelope));
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    assert!(!a.b()?.core().message_pending().contains(&id));
    assert_eq!(w.b.kinds()?, vec!["message"]);
    assert_eq!((*(*(*w.b.rpc("paycore.messages.list", json!({"key": hex(&contact(1)?)}))?.checked()?.get("messages").checked()?).get(0).checked()?).get("id").checked()?), (*before.get("id").checked()?));
    // accepted, it is an ordinary row again: the next message trims to a hundred
    w.a.b()?.core_mut().message_received(bob, [201; 32], "fixture", 201).checked()?;
    let shown = (*w.a.rpc("paycore.messages.list", json!({"key": hex(&bob)}))?.checked()?.get("messages").checked()?).clone();
    assert_eq!(shown.as_array().checked()?.len(), 100);
    assert_ne!((*(*shown.get(0).checked()?).get("text").checked()?), "pending");
    Ok(())
}

#[test]
fn busy_chat_queue_does_not_starve_the_next_batch() -> TestResult {
    let World { relay, mut a, .. } = world(false)?;
    let bob = hex(&contact(2)?);
    let mut ids = BTreeSet::new();
    for n in 0..=fly_paycore_bridge::MAX_PUMP {
        let msg = a.rpc("paycore.messages.send", json!({"key": bob, "text": format!("pending {n}")}))?.checked()?;
        ids.insert(msg.get("id").and_then(Value::as_str).checked()?.to_owned());
    }
    relay.borrow_mut().mode = Mode::Busy;
    // Each poll can stop early at its time budget, but attempts must advance.
    for _ in 0..=fly_paycore_bridge::MAX_PUMP {
        let round = a.rpc("paycore.delivery.pump", json!({"now": true}))?.checked()?;
        for item in round.get("published").and_then(Value::as_array).checked()? {
            if let Some(id) = item.get("message").and_then(Value::as_str) {
                ids.remove(id);
            }
        }
        if ids.is_empty() { break; }
    }
    assert!(ids.is_empty(), "some messages were never offered");
    assert_eq!(a.b()?.core().message_pending().len(), fly_paycore_bridge::MAX_PUMP + 1);
    Ok(())
}

#[test]
fn waiting_messages_are_bounded() -> TestResult {
    // K121 (ред. 0.41): at most a hundred own messages wait for one contact
    let mut w = world(false)?;
    let a = &mut w.a;
    let bob = hex(&contact(2)?);
    for n in 0..MAX_WAITING {
        a.rpc("paycore.messages.send", json!({"key": bob, "text": format!("w{n}")}))?.checked()?;
    }
    let seals = a.post.0.borrow().seals;
    let err = a.rpc("paycore.messages.send", json!({"key": bob, "text": "one more"}))?.checked_error()?;
    assert_eq!((*(*err.get("data").checked()?).get("kind").checked()?), "refused");
    assert_eq!(a.post.0.borrow().seals, seals, "a refused message was sealed");
    a.rpc("paycore.delivery.pump", json!({}))?.checked()?;
    a.rpc("paycore.messages.send", json!({"key": bob, "text": "after the relay"}))?.checked()?;
    Ok(())
}

const MAX_WAITING: usize = fly_paycore_wallet::MAX_WAITING_MESSAGES;

/// What an interface needs to let go of a payment, and what it is told
/// about one a rollback has locked. Every prepared payment is listed with
/// who it was sent to (or nobody, when passed on by hand) and whether it is
/// locked; its stored text can be had again. After a detected rollback a
/// prepared payment may have been signed in the part of the journal that
/// was lost: an ordinary cancel is refused, the reserve stays, and only the
/// user's explicit word releases it - as "released", never as "cancelled".
#[test]
fn a_payment_locked_by_a_rollback_is_released_not_cancelled() -> TestResult {
    let World { mut a, .. } = world(false)?;
    let sent = prepare(&mut a, 2, GRIN)?;
    let by_hand = a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
    let row = |wallet: &mut Wallet, op: &Value| -> TestResult<Value> {
        let history = wallet.rpc("paycore.history", json!({}))?.checked()?;
        Ok(history.get("sends").and_then(Value::as_array).checked()?.iter()
            .find(|row| row.get("op") == Some(op)).checked()?.clone())
    };
    let (r_sent, r_hand) = (row(&mut a, sent.get("op").checked()?)?, row(&mut a, by_hand.get("op").checked()?)?);
    assert_eq!((r_sent.get("state").checked()?, r_sent.get("locked").checked()?, r_sent.get("deliver_to").checked()?), (&json!("prepared"), &json!(false), &json!(hex(&contact(2)?))));
    assert_eq!((r_hand.get("state").checked()?, r_hand.get("locked").checked()?, r_hand.get("deliver_to").checked()?), (&json!("prepared"), &json!(false), &Value::Null));
    // the text of a prepared payment again, as it was given out
    let review = a.rpc("paycore.send.review", json!({"op": (*by_hand.get("op").checked()?)}))?.checked()?;
    assert_eq!((*review.get("slate").checked()?), (*by_hand.get("slate").checked()?));
    let read = a.rpc("paycore.slate.read", json!({"slate": (*by_hand.get("slate").checked()?)}))?.checked()?;
    assert_eq!((*review.get("slate_id").checked()?), (*read.get("slate_id").checked()?));
    // releasing is not for a payment that is not locked
    let e = a.rpc("paycore.send.cancel", json!({"op": (*by_hand.get("op").checked()?), "release_locked": true}))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("kind").checked()?), "refused");
    assert_eq!((*row(&mut a, by_hand.get("op").checked()?)?.get("state").checked()?), "prepared");

    // the journal goes back to a copy taken now; one more frame is lost
    let copy = a.sim.disk_image();
    a.rpc("paycore.send.prepare", json!({"amount": (GRIN / 10).to_string()}))?.checked()?;
    drop(a.b.take());
    a.sim.restore_disk(&copy);
    let (core, report) = Core::open(a.sim.dir(), a.sim.guard(), &RootKey::new([0x42; 32]), identity(a.seed), kc(a.seed)?, 3).checked()?;
    assert!(report.recovered);
    a.b = Some(Bridge::new(core, a.ports()));

    let reserved = (*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?).clone();
    assert_ne!(reserved, "0");
    for op in [sent.get("op").checked()?, by_hand.get("op").checked()?] {
        assert_eq!((row(&mut a, op)?.get("state").checked()?, row(&mut a, op)?.get("locked").checked()?), (&json!("prepared"), &json!(true)));
        let e = a.rpc("paycore.send.cancel", json!({"op": op}))?.checked_error()?;
        assert_eq!((*(*e.get("data").checked()?).get("kind").checked()?), "refused");
        assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), reserved, "the reserve stays");
    }
    // nothing is published for a locked payment
    assert_eq!((*a.rpc("paycore.delivery.pump", json!({}))?.checked()?.get("published").checked()?), json!([]));
    for op in [sent.get("op").checked()?, by_hand.get("op").checked()?] {
        a.rpc("paycore.send.cancel", json!({"op": op, "release_locked": true}))?.checked()?;
        let after = row(&mut a, op)?;
        assert_eq!((after.get("state").checked()?, after.get("locked").checked()?), (&json!("released"), &json!(false)));
        assert_eq!((*status(&mut a, op)?.get("state").checked()?), "released");
        assert_eq!((*(*a.rpc("paycore.send.review", json!({"op": op}))?.checked_error()?.get("data").checked()?).get("kind").checked()?), "refused");
    }
    assert_eq!((*a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone().get("reserved").checked()?), "0");
    assert_eq!(a.signatures()?, 0);
    Ok(())
}
