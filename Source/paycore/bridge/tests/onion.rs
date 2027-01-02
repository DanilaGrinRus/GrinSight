//! Payments to and from an address through Tor (specification 7.25,
//! K151-K158): two wallets, each behind its bridge, and a stand-in for Tor
//! between their onion services. Nothing but JSON-RPC drives the wallets.
#[path = "../../../test-support/checked_with_errors.rs"]
mod checked;
use checked::{Checked, CheckedError, TestFailure, TestResult};
#[path = "support/chain.rs"]
mod chain;
use chain::{kc, Chain};
#[path = "onion/payouts.rs"]
mod payouts;

use fly_paycore_bridge::onion_pipe::{Event, Onion, Phase, State};
use fly_paycore_bridge::chain_port::{ChainFeed, Posted, Step, Unknown};
use fly_paycore_bridge::ports::{
    Broadcaster, ChainView, Clock, Envelope, GlauxControl, Incoming, JsonCodec, Kept, Mailbox, PaymentBasis, Ports, Published,
};
use fly_paycore_bridge::{Bridge, ONION_MAX_ASKS, ONION_MIN_AMOUNT};
use fly_paycore_clock::{FakeClock, LocalClock};
use fly_paycore_store::sim::{Sim, SimDir, SimGuard};
use fly_paycore_store::{Identity, RootKey};
use fly_paycore_wallet::{Advance, Broadcast, ChainState, Core};
use grin_core::global::{self, ChainTypes};
use grin_keychain::ExtKeychain;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

const GRIN: u64 = 1_000_000_000;
type B = Bridge<SimDir, SimGuard, ExtKeychain>;
type Selected = Rc<Cell<Option<(u64, [u8; 32])>>>;

// ----- the stand-in for Tor -------------------------------------------------

/// Every onion service there is: what waits at each, and where the answer
/// to each request goes back to.
#[derive(Default)]
struct Tor {
    /// address key -> events of the wallet that listens there
    events: BTreeMap<[u8; 32], VecDeque<Event>>,
    /// request id -> (who posted, with which ticket)
    back: BTreeMap<u64, ([u8; 32], [u8; 16])>,
    next: u64,
    /// every post, as it went out
    posts: Vec<([u8; 32], String)>,
    /// every answer a service gave
    answers: Vec<String>,
    up: bool,
    refuse_reply: bool,
    /// whether the process can go on without the key of its address, and the
    /// key it was last given (ADR-098)
    works_without_key: bool,
    told_key: Option<Option<[u8; 32]>>,
    /// how often a wallet's Tor was retired and started again for a route change
    suspends: u32,
    resumes: u32,
}

struct Wire {
    me: [u8; 32],
    tor: Rc<RefCell<Tor>>,
}

impl Onion for Wire {
    fn set_address_key(&mut self, key: Option<(&[u8; 32], &[u8; 32])>) -> bool {
        let mut tor = self.tor.borrow_mut();
        tor.told_key = Some(key.map(|(_, public)| *public));
        tor.works_without_key
    }
    fn suspend_network(&mut self) {
        let mut tor = self.tor.borrow_mut();
        tor.suspends = tor.suspends.saturating_add(1);
    }
    fn resume_network(&mut self) {
        let mut tor = self.tor.borrow_mut();
        tor.resumes = tor.resumes.saturating_add(1);
    }
    fn post(&mut self, ticket: &[u8; 16], to: &[u8; 32], body: &str) -> bool {
        let mut tor = self.tor.borrow_mut();
        if !tor.up {
            return false;
        }
        tor.posts.push((*to, body.to_string()));
        let next = tor.next.checked_add(1);
        assert!(next.is_some(), "test onion request counter overflow");
        let Some(id) = next else { return false; };
        tor.next = id;
        tor.back.insert(id, (self.me, *ticket));
        if let Some(queue) = tor.events.get_mut(to) {
            queue.push_back(Event::Request { id, body: body.to_string() });
        } else {
            // nobody listens at that address
            tor.back.remove(&id);
            tor.events.entry(self.me).or_default().push_back(Event::Posted {
                ticket: *ticket,
                result: Err("Tor did not reach the wallet at this address".into()),
            });
        }
        true
    }
    fn next(&mut self) -> Option<Event> {
        self.tor.borrow_mut().events.get_mut(&self.me)?.pop_front()
    }
    fn awaiting(&mut self, id: u64) -> bool {
        self.tor.borrow().back.contains_key(&id)
    }
    fn answer(&mut self, id: u64, body: &str) -> bool {
        let mut tor = self.tor.borrow_mut();
        if tor.refuse_reply {
            return false;
        }
        tor.answers.push(body.to_string());
        if let Some((who, ticket)) = tor.back.remove(&id) {
            tor.events.entry(who).or_default().push_back(Event::Posted { ticket, result: Ok(body.to_string()) });
            return true;
        }
        false
    }
    fn state(&mut self) -> State {
        State { phase: Phase::Listening, problem: String::new() }
    }
}

// ----- wallets --------------------------------------------------------------

struct Net;
impl Broadcaster for Net {
    fn post_tx(&mut self, _tx: &[u8]) -> Broadcast {
        Broadcast::Accepted
    }
}
struct Time;
impl Clock for Time {
    fn confirmed_time(&self) -> Option<u64> {
        Some(1_000)
    }
}
struct View(Selected);
impl ChainView for View {
    fn payment_basis(&self) -> PaymentBasis {
        PaymentBasis {
            state: ChainState::AtTip,
            selected: self.0.get(),
            confirmed_time: Time.confirmed_time(),
            k_conf: self.k_conf(),
            signing_block: None,
        }
    }
    fn k_conf(&self) -> u64 {
        3
    }
    fn rangeproofs_authenticated(&self) -> bool {
        true
    }
    fn payout_receive_allowed(&self) -> bool {
        self.0.get().is_some()
    }
}

struct Wallet {
    b: B,
    sim: Sim,
    address: [u8; 32],
    sel: Selected,
    /// The clocks of this device stand until a test moves them.
    hands: FakeClock,
}
impl Wallet {
    fn new(seed: u8, tor: &Rc<RefCell<Tor>>) -> TestResult<Wallet> {
        global::set_local_chain_type(ChainTypes::AutomatedTesting);
        let sim = Sim::new();
        let identity = Identity { network: 2, genesis: [7; 32], instance: [seed; 16] };
        let core = Core::create(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), identity, kc(seed)?, 0, 3).checked()?;
        let sel = Rc::new(Cell::new(None));
        let hands = FakeClock::new();
        let ports = Ports {
            broadcaster: Box::new(Net),
            clock: Box::new(Time),
            local: hands.clock(),
            chain: Box::new(View(sel.clone())),
            codec: Box::new(JsonCodec),
            mailbox: None,
        };
        let mut b = Bridge::new(core, ports);
        let address = b.core().receive_address().checked()?;
        tor.borrow_mut().events.insert(address, VecDeque::new());
        b.set_onion(Box::new(Wire { me: address, tor: tor.clone() }));
        Ok(Wallet { b, sim, address, sel, hands })
    }
    fn apply(&mut self, a: &Advance) -> TestResult {
        self.b.core_mut().chain_advance(a).checked()?;
        self.sel.set(Some((a.height, a.hash)));
        Ok(())
    }
    fn rpc(&mut self, method: &str, params: Value) -> TestResult<Result<Value, Value>> {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let v: Value = serde_json::from_str(&self.b.call(&req.to_string())).checked()?;
        Ok(match v.get("result") {
            Some(r) => Ok(r.clone()),
            None => Err((*v.get("error").checked()?).clone()),
        })
    }
    /// One round of the Tor side; the kinds of what happened.
    fn pump(&mut self) -> TestResult<Vec<String>> {
        Ok((*self.rpc("paycore.onion.pump", json!({}))?.checked()?.get("onion").checked()?)
            .as_array()
            .checked()?
            .iter()
            .map(|event| Ok(event.get("kind").and_then(Value::as_str).checked()?.to_owned()))
            .collect::<TestResult<Vec<_>>>()?)
    }
    fn status(&mut self) -> TestResult<Value> {
        Ok(self.rpc("paycore.onion.status", json!({}))?.checked()?)
    }
    fn signatures(&self) -> u64 {
        self.b.core().signatures_made()
    }
    fn approve_request(&mut self) -> TestResult {
        assert_eq!(self.pump()?, vec!["needs_approval"]);
        let ask = (*(*self.status()?.get("asks").checked()?).get(0).checked()?).clone();
        assert_eq!((*self.rpc("paycore.onion.accept", approval(&ask))?.checked()?.get("reply_queued").checked()?), true);
        Ok(())
    }
    fn knows(&mut self, seed: u8, other: &Wallet) -> TestResult {
        self.b.core_mut().contact_set([seed; 32], "a contact", Some(other.address)).checked()?;
        Ok(())
    }
}

fn approval(ask: &Value) -> Value {
    json!({"id": ask["id"], "slate_id": ask["slate_id"]})
}

#[path = "support/hex.rs"]
mod hex_fixture;
use hex_fixture::{hex, unhex};

#[test]
fn cancellation_discards_the_tor_waiter_and_refuses_a_repeated_held_reply() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let signatures = a.signatures();
    let mut cancelled: Vec<[u8; 16]> = Vec::new();
    for hold_first in [false, true] {
        let payment = prepare(&mut a, &b.address, GRIN)?;
        cancelled.push(unhex(payment["op"].as_str().checked()?)?.try_into().ok().checked()?);
        let target = json!({"op": payment["op"]});
        a.rpc("paycore.onion.send", target.clone())?.checked()?;
        if hold_first {
            b.approve_request()?;
            assert_eq!(a.pump()?, vec!["reply_held"]);
        }
        a.rpc("paycore.send.cancel", target.clone())?.checked()?;
        assert_eq!(a.status()?["sends"], json!([]));
        if !hold_first {
            b.approve_request()?;
            assert!(a.pump()?.is_empty());
        }
        let response: Value = serde_json::from_str(tor.borrow().answers.last().checked()?).checked()?;
        let replay = json!({"op": payment["op"], "slate": response["result"]["Ok"].to_string()});
        assert!(a.rpc("paycore.send.hold_reply", replay)?.is_err());
        assert!(a.rpc("paycore.send.finalize_held", target)?.is_err());
        let status = send_state(&mut a, &payment["op"])?;
        assert_eq!(status["state"], "cancelled");
        assert_eq!(status["reserve"], false);
        assert_eq!(status["reply_held"], false);
        assert_eq!(a.signatures(), signatures);
    }
    let sim = a.sim;
    drop(a.b);
    let identity = Identity { network: 2, genesis: [7; 32], instance: [1; 16] };
    let (reopened, _) = Core::open(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), identity, kc(1)?, 0).checked()?;
    for op in cancelled {
        assert_eq!(reopened.send_status(&op), Some(fly_paycore_wallet::SendStatus::Cancelled));
        assert!(reopened.send_held(&op).is_none());
        assert!(!reopened.observe_send(&op).checked()?.reserve);
    }
    Ok(())
}

struct World {
    tor: Rc<RefCell<Tor>>,
    a: Wallet,
    b: Wallet,
    chain: Chain,
}
/// Wallet 1 has money and pays; wallet 2 receives.
fn world() -> TestResult<World> {
    let tor = Rc::new(RefCell::new(Tor { up: true, ..Tor::default() }));
    let mut a = Wallet::new(1, &tor)?;
    let mut b = Wallet::new(2, &tor)?;
    let mut chain = Chain { height: 0, pos: 0 };
    chain.fund(1, &[5 * GRIN, 3 * GRIN, 2 * GRIN, GRIN, GRIN], &mut [&mut a, &mut b])?;
    chain.push(Advance::default(), &mut [&mut a, &mut b])?;
    Ok(World { tor, a, b, chain })
}
/// A payment prepared for an address, as the window does it.
fn prepare(a: &mut Wallet, to: &[u8; 32], amount: u64) -> TestResult<Value> {
    Ok(a.rpc("paycore.send.prepare", json!({"amount": amount.to_string(), "proof_to": hex(to)}))?.checked()?)
}
fn send_state(w: &mut Wallet, op: &Value) -> TestResult<Value> {
    Ok(w.rpc("paycore.send.status", json!({"op": op}))?.checked()?)
}
/// A request as another wallet's Tor would bring it.
fn arrive(tor: &Rc<RefCell<Tor>>, at: &Wallet, body: &str) -> TestResult<u64> {
    let mut tor = tor.borrow_mut();
    tor.next = tor.next.checked_add(1).checked()?;
    let id = tor.next;
    tor.back.insert(id, ([0xee; 32], [0; 16]));
    tor.events.get_mut(&at.address).checked()?.push_back(Event::Request { id, body: body.to_string() });
    Ok(id)
}
fn receive_tx(slate: &Value) -> String {
    json!({"jsonrpc": "2.0", "id": 7, "method": "receive_tx", "params": [slate, null, null]}).to_string()
}
fn slate_of(p: &Value) -> TestResult<Value> {
    Ok(serde_json::from_str(p["slate"].as_str().checked()?).checked()?)
}

// ----- scenarios ------------------------------------------------------------

/// K151, K152, K154: the whole payment. The payment goes to the onion
/// service of the address it names; the recipient is asked in the window
/// and says yes; the reply comes back in the same connection and waits
/// for the sender's signature; the transaction is valid and confirms.
#[test]
fn a_payment_travels_to_an_address_and_waits_for_both_users() -> TestResult {
    let World { tor, mut a, mut b, mut chain } = world()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    let signed = (a.signatures(), b.signatures());
    let ops = (a.sim.ops(), b.sim.ops());
    let sent = a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!((*sent.get("state").checked()?), "posted");
    // it went to the address the payment names, in the words of Grin wallets
    {
        let tor = tor.borrow();
        assert_eq!(tor.posts.len(), 1);
        assert_eq!((*tor.posts.get(0).checked()?).0, b.address);
        let body: Value = serde_json::from_str(&tor.posts.first().checked()?.1).checked()?;
        assert_eq!((*body.get("method").checked()?), "receive_tx");
        assert_eq!((*(*body.get("params").checked()?).get(0).checked()?), slate_of(&p)?);
        assert_eq!((*(*(*body.get("params").checked()?).get(0).checked()?).get("sta").checked()?), "S1");
    }
    // sending signed nothing and wrote nothing
    assert_eq!((a.signatures(), a.sim.ops()), (signed.0, ops.0));
    // the same request again posts nothing twice
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(tor.borrow().posts.len(), 1);
    assert_eq!((*(*(*a.status()?.get("sends").checked()?).get(0).checked()?).get("state").checked()?), "posted");

    // the recipient does not know the sender: the user is asked, nothing
    // is signed or written meanwhile
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!((b.signatures(), b.sim.ops()), (signed.1, ops.1));
    let asked = b.status()?;
    assert_eq!((*asked.get("asks").checked()?).as_array().checked()?.len(), 1);
    assert_eq!((*(*(*asked.get("asks").checked()?).get(0).checked()?).get("amount").checked()?), GRIN.to_string());
    assert!(tor.borrow().answers.is_empty());
    assert!(a.pump()?.is_empty());

    let reply = b.rpc("paycore.onion.accept", approval((*asked.get("asks").checked()?).get(0).checked()?))?.checked()?;
    assert_eq!((*reply.get("reply_queued").checked()?), true);
    assert!(b.sim.ops() > ops.1, "the accepted payment was not written down");
    assert!((*b.status()?.get("asks").checked()?).as_array().checked()?.is_empty());
    // what the sender got is what the wallet keeps for showing again
    let answer: Value = serde_json::from_str(tor.borrow().answers.get(0).checked()?).checked()?;
    assert_eq!((*answer.get("id").checked()?), 1);
    assert_eq!((*(*answer.get("result").checked()?).get("Ok").checked()?), serde_json::from_str::<Value>((*reply.get("slate").checked()?).as_str().checked()?).checked()?);
    assert_eq!((*(*(*answer.get("result").checked()?).get("Ok").checked()?).get("sta").checked()?), "S2");

    // K152: the reply is kept; the sender's wallet signs nothing by itself
    assert_eq!(a.pump()?, vec!["reply_held"]);
    assert_eq!(a.signatures(), signed.0);
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("reply_held").checked()?), true);
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "prepared");
    assert!((*a.status()?.get("sends").checked()?).as_array().checked()?.is_empty());
    // with the reply here the payment is not sent again
    let e = a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("reason").checked()?), "a reply is already here");
    assert_eq!(tor.borrow().posts.len(), 1);
    let fin = a.rpc("paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert!(!(*fin.get("payment_proof").checked()?).is_null());
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "confirmed");
    let got = b.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    assert_eq!((*got.get("immature").checked()?).as_str().checked()?.parse::<u64>().checked()? + (*got.get("spendable").checked()?).as_str().checked()?.parse::<u64>().checked()?, GRIN);
    Ok(())
}

/// K151: only a prepared payment that names an address is sent, and only
/// where there is Tor.
#[test]
fn what_is_not_a_payment_to_an_address_is_not_sent() -> TestResult {
    let World { tor, mut a, b, .. } = world()?;
    // a payment by hand names nobody
    let plain = a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
    let e = a.rpc("paycore.onion.send", json!({"op": (*plain.get("op").checked()?)}))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("reason").checked()?), "the payment names no address");
    let e = a.rpc("paycore.onion.send", json!({"op": hex(&[9; 16])}))?.checked_error()?;
    assert_eq!((*e.get("message").checked()?), "not_found");
    // a cancelled payment
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    let e = a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("reason").checked()?), "payment is not prepared");
    // Tor is not up: nothing is taken, the payment is as it was
    let p = prepare(&mut a, &b.address, GRIN)?;
    tor.borrow_mut().up = false;
    let e = a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("reason").checked()?), "Tor is not ready yet");
    assert!((*a.status()?.get("sends").checked()?).as_array().checked()?.is_empty());
    assert!(tor.borrow().posts.is_empty());
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "prepared");
    Ok(())
}

/// Without a Tor process every method says so; nothing else changes.
#[test]
fn without_tor_the_methods_say_so() -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let sim = Sim::new();
    let identity = Identity { network: 2, genesis: [7; 32], instance: [5; 16] };
    let core = Core::create(sim.dir(), sim.guard(), &RootKey::new([0x42; 32]), identity, kc(5)?, 0, 3).checked()?;
    let ports = Ports {
        broadcaster: Box::new(Net),
        clock: Box::new(Time),
        local: LocalClock::system(),
        chain: Box::new(View(Rc::new(Cell::new(None)))),
        codec: Box::new(JsonCodec),
        mailbox: None,
    };
    let mut b: B = Bridge::new(core, ports);
    let mut call = |method: &str, params: Value| -> TestResult<Value> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        serde_json::from_str(&b.call(&request.to_string())).checked()
    };
    assert_eq!((*(*call("paycore.onion.pump", json!({}))?.get("error").checked()?).get("message").checked()?), "no_onion");
    assert_eq!((*(*call("paycore.onion.send", json!({"op": hex(&[1; 16])}))?.get("error").checked()?).get("message").checked()?), "no_onion");
    assert_eq!((*(*call("paycore.onion.status", json!({}))?.get("result").checked()?).get("phase").checked()?), "none");
    Ok(())
}

/// K158: the Tor process is given the key of the wallet's address and
/// nothing else of the wallet.
#[test]
fn the_tor_process_gets_the_address_key_and_nothing_else() -> TestResult {
    let World { tor, mut a, .. } = world()?;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (seen_in, tor_in, me) = (seen.clone(), tor.clone(), a.address);
    a.b.set_onion_factory(Box::new(move |secret, public| {
        assert_eq!(*public, me);
        seen_in.borrow_mut().push(**secret);
        Ok(Box::new(Wire { me, tor: tor_in.clone() }))
    }));
    let seen = seen.borrow();
    assert_eq!(seen.len(), 1);
    // the public half of what it got is the address
    let public = ed25519_public(seen.get(0).checked()?);
    assert_eq!(public, a.address);
    assert_eq!((*a.status()?.get("phase").checked()?), "listening");
    Ok(())
}
fn ed25519_public(secret: &[u8; 32]) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(secret).verifying_key().to_bytes()
}

/// The address a payment names is not vouched for. Direct Foreign requests always need approval.
#[test]
fn direct_payments_require_approval_even_when_the_claimed_address_is_saved() -> TestResult {
    let World { tor, mut a, mut b, mut chain } = world()?;
    b.knows(1, &a)?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    let before = (b.signatures(), b.sim.ops());
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let ask = (*(*b.status()?.get("asks").checked()?).get(0).checked()?).clone();
    assert_eq!((b.signatures(), b.sim.ops()), before);
    assert!(tor.borrow().answers.is_empty());
    b.rpc("paycore.onion.accept", approval(&ask))?.checked()?;
    assert!((*b.status()?.get("asks").checked()?).as_array().checked()?.is_empty());
    assert_eq!(a.pump()?, vec!["reply_held"]);
    let fin = a.rpc("paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    chain.mine(&unhex((*fin.get("tx").checked()?).as_str().checked()?)?, &mut [&mut a, &mut b])?;
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "confirmed");

    // unattended receive on, the sender is nobody the user added: asked
    let World { mut a, mut b, .. } = world()?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let signed = b.signatures();
    let ops_asked = b.sim.ops();
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.signatures(), signed);
    assert_eq!(b.sim.ops(), ops_asked, "a payment nobody approved was written");

    // a contact, but unattended receive is off: asked
    let World { mut a, mut b, .. } = world()?;
    b.knows(1, &a)?;
    let signed = b.signatures();
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.signatures(), signed);

    // a payment that names no sender at all is nobody's: asked
    let World { tor: tor2, mut a, mut b, .. } = world()?;
    b.knows(1, &a)?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let signed = b.signatures();
    let plain = a.rpc("paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
    arrive(&tor2, &b, &receive_tx(&slate_of(&plain)?))?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.signatures(), signed);
    drop(tor);
    Ok(())
}

/// K154: at most three payments wait for the user; the fourth is refused
/// at once and leaves no trace.
#[test]
fn no_more_than_three_payments_wait_for_the_user() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let ops = b.sim.ops();
    let mut prepared = Vec::new();
    for _ in 0..ONION_MAX_ASKS + 1 {
        let p = prepare(&mut a, &b.address, GRIN / 4)?;
        a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
        prepared.push(p);
    }
    assert_eq!(b.pump()?, vec!["needs_approval", "needs_approval", "needs_approval", "dropped"]);
    assert_eq!((*b.status()?.get("asks").checked()?).as_array().checked()?.len(), ONION_MAX_ASKS);
    assert_eq!(b.sim.ops(), ops);
    // the fourth sender is told to come back, and learns nothing else
    let refusal: Value = serde_json::from_str(tor.borrow().answers.get(0).checked()?).checked()?;
    assert_eq!((*(*refusal.get("error").checked()?).get("message").checked()?), "the wallet is busy, try again later");
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    let failed = a.status()?;
    assert_eq!((*failed.get("sends").checked()?).as_array().checked()?.iter().filter(|s| s["state"] == "failed").count(), 1);
    assert_eq!((*send_state(&mut a, (*prepared.get(3).checked()?).get("op").checked()?)?.get("state").checked()?), "prepared");
    // once the user has decided about one, there is room again
    let first = (*(*(*b.status()?.get("asks").checked()?).get(0).checked()?).get("id").checked()?).clone();
    b.rpc("paycore.onion.decline", json!({"id": first}))?.checked()?;
    assert_eq!((*b.status()?.get("asks").checked()?).as_array().checked()?.len(), ONION_MAX_ASKS - 1);
    // the same payment arriving again while it waits is not a second one,
    // room or no room
    arrive(&tor, &b, &receive_tx(&slate_of(prepared.get(1).checked()?)?))?;
    assert_eq!(b.pump()?, vec!["dropped"]);
    assert_eq!((*b.status()?.get("asks").checked()?).as_array().checked()?.len(), ONION_MAX_ASKS - 1);
    let again: Value = serde_json::from_str(tor.borrow().answers.last().checked()?).checked()?;
    assert_eq!((*(*again.get("error").checked()?).get("message").checked()?), "this payment already waits for the owner of the wallet");
    a.rpc("paycore.onion.send", json!({"op": (*(*prepared.get(3).checked()?).get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    assert_eq!(b.sim.ops(), ops, "a payment nobody approved was written");
    Ok(())
}

/// A sender who has left holds no place, and his payment may come again.
#[test]
fn a_sender_who_left_frees_the_place() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let mut ids = Vec::new();
    let mut slates = Vec::new();
    for _ in 0..ONION_MAX_ASKS {
        slates.push(slate_of(&prepare(&mut a, &b.address, GRIN / 4)?)?);
        ids.push(arrive(&tor, &b, &receive_tx(slates.last().checked()?))?);
    }
    assert_eq!(b.pump()?, vec!["needs_approval"; ONION_MAX_ASKS]);
    tor.borrow_mut().back.remove(ids.first().checked()?);
    assert_eq!(b.status()?["asks"].as_array().checked()?.len(), ONION_MAX_ASKS - 1);
    assert_eq!(b.pump()?, vec!["ask_expired"]);
    arrive(&tor, &b, &receive_tx(slates.first().checked()?))?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    Ok(())
}

/// A payment prepared before the person moved is not sent to the address
/// that person has left; the address of the accepted card is paid as before.
#[test]
fn a_prepared_payment_does_not_go_to_an_address_the_contact_has_left() -> TestResult {
    let World { mut a, b, .. } = world()?;
    a.knows(7, &b)?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    let routes = |id: u8, address: Option<[u8; 32]>| -> TestResult<fly_paycore_bridge::PersonRoutes> {
        let mut routes = fly_paycore_bridge::PersonRoutes::default();
        assert!(routes.bind([7; 32], fly_paycore_bridge::ContactChannel {
            owner: [3; 32], network: 1, encryption: [4; 32], destination: None, i2p_only: false, id: [id; 32],
            glaux: false, active: false, checked: false, moved: id != 5, address,
        }));
        Ok(routes)
    };
    a.b.set_person_routes(routes(6, Some([9; 32]))?);
    let e = a.rpc("paycore.onion.send", json!({"op": p["op"]}))?.checked_error()?;
    assert_eq!(e["data"]["reason"], "the contact has left this address");
    assert_eq!(send_state(&mut a, &p["op"])?["state"], "prepared");
    let told = |a: &mut Wallet| -> TestResult<Value> { Ok(a.rpc("paycore.contacts.list", json!({}))?.checked()?["contacts"][0]["left_address"].clone()) };
    assert_eq!(told(&mut a)?, true);
    // a card without an address says nothing about the one the owner typed
    a.b.set_person_routes(routes(6, None)?);
    assert_eq!(told(&mut a)?, Value::Null);
    // the move itself: it waits for the payment, then takes the address out
    let (before, now) = (routes(5, Some(b.address))?, routes(6, None)?);
    a.b.set_person_routes(before.clone());
    assert!(!a.b.person_transition_ready(&now));
    assert!(a.b.person_transition_ready(&routes(6, Some(b.address))?), "the address stays");
    let q = prepare(&mut a, &b.address, GRIN / 4)?;
    a.rpc("paycore.send.cancel", json!({"op": q["op"]}))?.checked()?;
    a.rpc("paycore.send.cancel", json!({"op": p["op"]}))?.checked()?;
    assert!(a.b.person_transition_ready(&now));
    assert!(a.b.forget_left_addresses(&before, &routes(6, Some(b.address))?));
    assert_eq!(a.b.core().contacts()[0].address, Some(b.address));
    assert!(a.b.forget_left_addresses(&before, &now));
    let kept = a.b.core().contacts();
    assert_eq!((kept[0].address, kept[0].name.as_str()), (None, "a contact"));
    // what the owner types afterwards stays, whatever else changes
    a.knows(7, &b)?;
    a.b.set_person_routes(now.clone());
    assert!(a.b.forget_left_addresses(&now, &now));
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": p["op"]}))?.checked()?;
    Ok(())
}

/// K154: the user says no, or does not answer in time: nothing is signed
/// or written, and the sender is told plainly.
#[test]
fn a_declined_or_late_payment_signs_nothing() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let (signed, ops) = (b.signatures(), b.sim.ops());
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let ask = (*(*b.status()?.get("asks").checked()?).get(0).checked()?).clone();
    let id = (*ask.get("id").checked()?).clone();
    b.rpc("paycore.onion.decline", json!({"id": id}))?.checked()?;
    assert!((*b.status()?.get("asks").checked()?).as_array().checked()?.is_empty());
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    assert_eq!(
        (*(*(*a.status()?.get("sends").checked()?).get(0).checked()?).get("reason").checked()?),
        "the wallet at this address refused: the owner of the wallet declined the payment"
    );
    // a decision about what no longer waits
    let e = b.rpc("paycore.onion.accept", approval(&ask))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("reason").checked()?), "the sender no longer waits");
    b.rpc("paycore.onion.decline", json!({"id": id}))?.checked()?;

    // the sender tries again; this time nobody answers in time
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let ask = (*(*b.status()?.get("asks").checked()?).get(0).checked()?).clone();
    b.b.set_onion_waits(Duration::ZERO, Duration::from_secs(600));
    // yes after the time is up reaches nobody: it is not signed
    let e = b.rpc("paycore.onion.accept", approval(&ask))?.checked_error()?;
    assert_eq!((*(*e.get("data").checked()?).get("reason").checked()?), "the sender no longer waits");
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval", "ask_expired"]);
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    assert_eq!(
        (*(*(*a.status()?.get("sends").checked()?).get(0).checked()?).get("reason").checked()?),
        "the wallet at this address refused: the owner of the wallet did not answer in time"
    );
    assert_eq!((b.signatures(), b.sim.ops()), (signed, ops));
    // the sender's payment is as it was and can be cancelled
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "prepared");
    a.rpc("paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    drop(tor);
    Ok(())
}

#[test]
fn tor_approval_requires_the_displayed_slate_and_a_waiting_connection() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let ask = (*(*b.status()?.get("asks").checked()?).get(0).checked()?).clone();
    let before = b.sim.ops();
    let wrong = json!({"id": (*ask.get("id").checked()?), "slate_id": "00".repeat(16)});
    let err = b.rpc("paycore.onion.accept", wrong)?.checked_error()?;
    assert_eq!((*(*err.get("data").checked()?).get("reason").checked()?), "the sender no longer waits");
    assert_eq!((*(*(*b.status()?.get("asks").checked()?).get(0).checked()?).get("slate_id").checked()?), (*ask.get("slate_id").checked()?));
    assert_eq!(b.sim.ops(), before);

    tor.borrow_mut().back.remove(&ask.get("id").and_then(Value::as_u64).checked()?).checked()?;
    let err = b.rpc("paycore.onion.accept", approval(&ask))?.checked_error()?;
    assert_eq!((*(*err.get("data").checked()?).get("reason").checked()?), "the sender no longer waits");
    assert_eq!(b.sim.ops(), before);
    assert!(tor.borrow().answers.is_empty());
    Ok(())
}

#[test]
fn a_reply_that_cannot_be_queued_is_kept_for_manual_delivery() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    let ask = (*(*b.status()?.get("asks").checked()?).get(0).checked()?).clone();
    tor.borrow_mut().refuse_reply = true;
    let reply = b.rpc("paycore.onion.accept", approval(&ask))?.checked()?;
    assert_eq!((*reply.get("slate_id").checked()?), (*ask.get("slate_id").checked()?));
    assert_eq!((*reply.get("reply_queued").checked()?), false);
    assert!(tor.borrow().answers.is_empty());
    let saved = b.rpc("paycore.receive.reply", json!({"slate_id": (*ask.get("slate_id").checked()?)}))?.checked()?;
    assert_eq!((*reply.get("slate").checked()?), (*saved.get("slate").checked()?));
    Ok(())
}

/// K155: dust is refused before anything else is done with it, whoever
/// it says it is from.
#[test]
fn dust_is_refused() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    b.knows(1, &a)?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let (signed, ops) = (b.signatures(), b.sim.ops());
    let p = prepare(&mut a, &b.address, ONION_MIN_AMOUNT - 1)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["dropped"]);
    assert!((*b.status()?.get("asks").checked()?).as_array().checked()?.is_empty());
    assert_eq!((b.signatures(), b.sim.ops()), (signed, ops));
    let refusal: Value = serde_json::from_str(tor.borrow().answers.get(0).checked()?).checked()?;
    assert_eq!((*(*refusal.get("error").checked()?).get("message").checked()?), "the amount is too small for this wallet");
    // the smallest amount that is taken
    let p = prepare(&mut a, &b.address, ONION_MIN_AMOUNT)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    // the host may set the bound
    b.b.set_onion_min_amount(GRIN);
    let p = prepare(&mut a, &b.address, GRIN - 1)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(b.pump()?, vec!["dropped"]);
    assert_eq!((*b.status()?.get("min_amount").checked()?), GRIN.to_string());
    Ok(())
}

/// K156: whatever arrives at the onion service is anybody's text. It is
/// refused in fixed words that repeat nothing of it, signs nothing and
/// writes nothing.
#[test]
fn garbage_at_the_onion_service_is_refused_and_leaves_no_trace() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    b.knows(1, &a)?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let (signed, ops) = (b.signatures(), b.sim.ops());
    let p = prepare(&mut a, &b.address, GRIN)?;
    let s1 = slate_of(&p)?;
    let invoice = b.rpc("paycore.invoice.issue", json!({"amount": GRIN.to_string()}))?.checked()?;
    let ops = ops.max(b.sim.ops());
    let signed = signed.max(b.signatures());
    let mut broken = s1.clone();
    (*broken.get_mut("sigs").checked()?) = json!("SECRET-MARKER");
    let mut reply_as_payment = s1.clone();
    (*reply_as_payment.get_mut("sta").checked()?) = json!("S2");
    let huge = format!("{{\"method\":\"receive_tx\",\"params\":[\"{}\"]}}", "x".repeat(100 * 1024));
    let cases: Vec<(String, &str)> = vec![
        ("".into(), "the request is not one"),
        ("SECRET-MARKER not json".into(), "the request is not one"),
        ("[1,2,3]".into(), "this wallet takes payments only"),
        (huge, "the request is too large"),
        (json!({"method": "finalize_tx", "id": "SECRET MARKER", "params": [s1]}).to_string(), "this wallet takes payments only"),
        (json!({"method": "build_coinbase", "params": [{"fees": 1, "height": 2}]}).to_string(), "this wallet takes payments only"),
        (json!({"method": "SECRET-MARKER"}).to_string(), "this wallet takes payments only"),
        (json!({"method": "receive_tx"}).to_string(), "the request holds no payment"),
        (json!({"method": "receive_tx", "params": ["SECRET-MARKER"]}).to_string(), "the request holds no payment"),
        (json!({"method": "receive_tx", "params": {"slate": s1}}).to_string(), "the request holds no payment"),
        (json!({"method": "receive_tx", "params": [{"SECRET-MARKER": 1}]}).to_string(), "not a payment this wallet can read"),
        (receive_tx(&broken), "not a payment this wallet can read"),
        // two bytes for one letter: the hex reader used to cut it and panic
        (receive_tx(&json!({"sigs": [{"xs": "a\u{e9}a"}]})), "not a payment this wallet can read"),
        // an invoice asks this wallet to pay: never through here
        (receive_tx(&slate_of(&invoice)?), "this wallet takes payments only"),
        (receive_tx(&reply_as_payment), "this wallet takes payments only"),
    ];
    for (body, words) in &cases {
        let before = tor.borrow().answers.len();
        arrive(&tor, &b, body)?;
        assert_eq!(b.pump()?, vec!["dropped"], "{words}");
        let tor = tor.borrow();
        assert_eq!(tor.answers.len(), before + 1);
        let answer: Value = serde_json::from_str(tor.answers.last().checked()?).checked()?;
        assert_eq!((*(*answer.get("error").checked()?).get("message").checked()?), *words);
        assert!(!tor.answers.last().checked()?.contains("SECRET"), "a refusal repeated the request");
        assert!(answer.get("result").is_none());
    }
    assert!((*b.status()?.get("asks").checked()?).as_array().checked()?.is_empty());
    assert_eq!((b.signatures(), b.sim.ops()), (signed, ops));
    // the one question that is answered: which wallets this one speaks to
    arrive(&tor, &b, &json!({"jsonrpc": "2.0", "id": 3, "method": "check_version", "params": []}).to_string())?;
    assert_eq!(b.pump()?, vec!["asked_version"]);
    let answer: Value = serde_json::from_str(tor.borrow().answers.last().checked()?).checked()?;
    assert_eq!(answer, json!({"id": 3, "jsonrpc": "2.0", "result": {"Ok": {"foreign_api_version": 2, "supported_slate_versions": ["V4"]}}}));
    assert_eq!((b.signatures(), b.sim.ops()), (signed, ops));
    Ok(())
}

/// K157: what comes back to a post is anybody's text too. Only the reply
/// to this very payment is kept; anything else leaves the payment as it
/// was, with plain words about why.
#[test]
fn only_the_reply_to_this_payment_is_kept() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    b.knows(1, &a)?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    // a real reply, to another payment of the same sender
    let other = prepare(&mut a, &b.address, GRIN / 2)?;
    a.rpc("paycore.onion.send", json!({"op": (*other.get("op").checked()?)}))?.checked()?;
    b.approve_request()?;
    let other_reply = (*tor.borrow().answers.get(0).checked()?).clone();
    assert_eq!(a.pump()?, vec!["reply_held"]);

    let p = prepare(&mut a, &b.address, GRIN)?;
    let (signed, ops) = (a.signatures(), a.sim.ops());
    let s1 = slate_of(&p)?;
    let cases: Vec<(String, &str)> = vec![
        (other_reply, "the reply does not match the payment"),
        (json!({"result": {"Ok": s1}}).to_string(), "the answer is not a reply to a payment"),
        (json!({"result": {"Ok": {"junk": true}}}).to_string(), "the answer is not a reply to a payment"),
        ("<html>502</html>".into(), "the answer is not a wallet's answer"),
        (json!({"error": {"message": "go away"}}).to_string(), "the wallet at this address refused: go away"),
    ];
    for (answer, words) in cases {
        // somebody else sits at the address and answers what it likes
        tor.borrow_mut().events.remove(&b.address);
        tor.borrow_mut().events.insert(b.address, VecDeque::new());
        a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
        let id = match tor.borrow_mut().events.get_mut(&b.address).checked()?.pop_front() {
            Some(Event::Request { id, .. }) => id,
            _ => return Err(TestFailure::new("no request")),
        };
        Wire { me: b.address, tor: tor.clone() }.answer(id, &answer);
        assert_eq!(a.pump()?, vec!["tor_failed"], "{words}");
        let status = a.status()?;
        let op = p.get("op").checked()?;
        let mine = status.get("sends").and_then(Value::as_array).checked()?.iter()
            .find(|row| row.get("op") == Some(op)).checked()?;
        assert_eq!(mine["reason"], words);
        assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("reply_held").checked()?), false);
        assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "prepared");
    }
    assert_eq!((a.signatures(), a.sim.ops()), (signed, ops));
    // an outcome nobody waits for changes nothing
    tor.borrow_mut().events.get_mut(&a.address).checked()?.push_back(Event::Posted { ticket: [9; 16], result: Ok("{}".into()) });
    assert!(a.pump()?.is_empty());
    Ok(())
}

#[test]
fn manual_reply_ends_the_tor_wait_without_a_spurious_timeout() -> TestResult {
    let World { tor, mut a, mut b, .. } = world()?;
    let payment = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": payment["op"]}))?.checked()?;
    b.approve_request()?;
    let response: Value = serde_json::from_str(tor.borrow().answers.last().checked()?).checked()?;
    let manual = json!({"op": payment["op"], "slate": response["result"]["Ok"].to_string()});
    a.rpc("paycore.send.hold_reply", manual)?.checked()?;
    assert_eq!(a.status()?["sends"], json!([]));
    assert!(a.pump()?.is_empty());
    assert_eq!(send_state(&mut a, &payment["op"])?["reply_held"], true);
    assert_eq!(a.signatures(), 0);
    Ok(())
}

#[test]
fn a_late_tor_failure_cannot_take_the_place_of_a_retry() -> TestResult {
    for change_port in [false, true] {
        let World { tor, mut a, mut b, .. } = world()?;
        let p = prepare(&mut a, &b.address, GRIN)?;
        let params = json!({"op": p.get("op").checked()?});
        a.rpc("paycore.onion.send", params.clone())?.checked()?;
        let first = match tor.borrow_mut().events.get_mut(&b.address).checked()?.pop_front() {
            Some(Event::Request { id, .. }) => id,
            _ => return Err(TestFailure::new("missing initial request")),
        };
        let reserved = a.b.core().balance().reserved;
        assert!(reserved > 0);
        if change_port {
            a.b.set_onion(Box::new(Wire { me: a.address, tor: tor.clone() }));
        } else {
            a.b.set_onion_waits(Duration::from_secs(40), Duration::ZERO);
            assert_eq!(a.pump()?, vec!["tor_failed"]);
            a.b.set_onion_waits(Duration::from_secs(40), Duration::from_secs(180));
        }
        assert_eq!(a.status()?.pointer("/sends/0/state"), Some(&json!("failed")));
        a.rpc("paycore.onion.send", params)?.checked()?;
        assert_eq!(tor.borrow().posts.len(), 2);
        let mut old = Wire { me: b.address, tor: tor.clone() };
        assert!(old.answer(first, r#"{"error":{"message":"late refusal"}}"#));
        assert!(a.pump()?.is_empty());
        assert_eq!(a.status()?.pointer("/sends/0/state"), Some(&json!("posted")));
        b.approve_request()?;
        assert_eq!(a.pump()?, vec!["reply_held"]);
        assert_eq!(a.signatures(), 0);
        assert_eq!(a.b.core().balance().reserved, reserved);
    }
    Ok(())
}

/// Both waits of a payment through Tor by the product's own terms: the
/// owner is waited for forty seconds, the outcome of a post three minutes.
#[test]
fn the_waits_of_a_payment_through_tor_end_to_the_second() -> TestResult {
    let World { mut a, mut b, .. } = world()?;
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": p["op"]}))?.checked()?;
    assert_eq!(b.pump()?, vec!["needs_approval"]);
    b.hands.advance(Duration::from_secs(39));
    // whoever sets the clock of the device neither ends the wait nor prolongs it
    b.hands.set_wall(std::time::SystemTime::UNIX_EPOCH);
    assert!(b.pump()?.is_empty(), "given up too early");
    assert_eq!(b.status()?["asks"][0]["left_secs"], 1);
    a.hands.advance(Duration::from_secs(179));
    assert!(a.pump()?.is_empty(), "the outcome was given up too early");
    assert_eq!(a.status()?["sends"][0]["state"], "posted");
    a.hands.advance(Duration::from_secs(1));
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    let sends = a.status()?;
    assert!(sends["sends"][0]["reason"].as_str().checked()?.starts_with("Tor gave no outcome"));
    assert_eq!(send_state(&mut a, &p["op"])?["state"], "prepared");
    b.hands.advance(Duration::from_secs(1));
    assert_eq!(b.pump()?, vec!["ask_expired"]);
    assert_eq!(b.signatures(), 0);
    Ok(())
}

/// K157: a post that got no answer is "not known", never "not received":
/// the payment stays prepared, the money reserved, and the user decides.
#[test]
fn a_post_without_an_outcome_leaves_the_payment_as_it_was() -> TestResult {
    let World { tor, mut a, b, .. } = world()?;
    // nobody listens at the address
    let nobody = [0x33; 32];
    let p = prepare(&mut a, &nobody, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    assert_eq!((*(*(*a.status()?.get("sends").checked()?).get(0).checked()?).get("reason").checked()?), "Tor did not reach the wallet at this address");
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "prepared");
    // the Tor process never says what became of a post
    let q = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*q.get("op").checked()?)}))?.checked()?;
    assert!(a.pump()?.is_empty());
    a.b.set_onion_waits(Duration::from_secs(40), Duration::ZERO);
    assert_eq!(a.pump()?, vec!["tor_failed"]);
    let status = a.status()?;
        let op = q.get("op").checked()?;
        let mine = status.get("sends").and_then(Value::as_array).checked()?.iter()
            .find(|row| row.get("op") == Some(op)).checked()?;
    assert_eq!(mine["reason"], "Tor gave no outcome; whether the wallet at this address got the payment is not known");
    let balance = a.rpc("paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    assert_ne!((*balance.get("reserved").checked()?), "0");
    // the answer that comes after all is not taken for one that is waited for
    let id = match tor.borrow_mut().events.get_mut(&b.address).checked()?.pop_front() {
        Some(Event::Request { id, .. }) => id,
        _ => return Err(TestFailure::new("no request")),
    };
    Wire { me: b.address, tor: tor.clone() }.answer(id, "{}");
    assert!(a.pump()?.is_empty());
    assert_eq!((*send_state(&mut a, q.get("op").checked()?)?.get("reply_held").checked()?), false);
    Ok(())
}

/// K152 with the host's switch for signing replies by itself: the same
/// rule as for replies that come through the message transport - only on
/// the selected tip.
#[test]
fn a_reply_through_tor_is_signed_by_itself_only_where_the_host_allows() -> TestResult {
    let World { mut a, mut b, .. } = world()?;
    b.knows(1, &a)?;
    b.rpc("paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    a.b.set_auto_sign(true);
    let p = prepare(&mut a, &b.address, GRIN)?;
    a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    b.approve_request()?;
    assert_eq!(a.pump()?, vec!["reply_signed"]);
    assert_eq!((*send_state(&mut a, p.get("op").checked()?)?.get("state").checked()?), "finalized");
    // without a selected tip the reply waits for the user
    let q = prepare(&mut a, &b.address, GRIN)?;
    a.sel.set(None);
    a.rpc("paycore.onion.send", json!({"op": (*q.get("op").checked()?)}))?.checked()?;
    b.approve_request()?;
    assert_eq!(a.pump()?, vec!["reply_held"]);
    assert_eq!((*send_state(&mut a, q.get("op").checked()?)?.get("state").checked()?), "prepared");
    Ok(())
}

// ----- a change of the network settings (0.5.4A, security item 4) -----------

/// What was started and stopped at wallet 2, counted by its stand-ins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Seen {
    nostr_starts: u32,
    nostr_stops: u32,
    onion_suspends: u32,
    onion_resumes: u32,
    glaux_suspends: u32,
    glaux_pauses: u32,
    chain_suspends: u32,
}
type Counts = Rc<RefCell<Seen>>;
fn count(counts: &Counts, bump: impl FnOnce(&mut Seen) -> &mut u32) {
    let mut seen = counts.borrow_mut();
    let slot = bump(&mut seen);
    *slot = slot.saturating_add(1);
}

struct QuietPost(Counts);
impl Drop for QuietPost {
    fn drop(&mut self) {
        count(&self.0, |seen| &mut seen.nostr_stops);
    }
}
impl Mailbox for QuietPost {
    fn seal(&mut self, _: &[u8; 32], _: &str) -> Result<Envelope, String> {
        Err("unused".into())
    }
    fn publish(&mut self, _: &Envelope) -> Published {
        Published::Busy
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        None
    }
    fn resend_reply(&mut self, _: &[u8; 32]) -> Option<Published> {
        None
    }
    fn reply(&mut self, _: &[u8; 32], _: &str) -> Published {
        Published::Busy
    }
    fn done(&mut self, _: &[u8; 32]) {}
}

struct QuietMail(Counts);
impl Mailbox for QuietMail {
    fn seal(&mut self, _: &[u8; 32], _: &str) -> Result<Envelope, String> {
        Err("unused".into())
    }
    fn publish(&mut self, _: &Envelope) -> Published {
        Published::Busy
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        None
    }
    fn resend_reply(&mut self, _: &[u8; 32]) -> Option<Published> {
        None
    }
    fn reply(&mut self, _: &[u8; 32], _: &str) -> Published {
        Published::Busy
    }
    fn done(&mut self, _: &[u8; 32]) {}
}
impl GlauxControl for QuietMail {
    fn suspend_network(&mut self) {
        count(&self.0, |seen| &mut seen.glaux_suspends);
    }
    fn pause_signalling(&mut self) {
        count(&self.0, |seen| &mut seen.glaux_pauses);
    }
    fn active(&self) -> bool {
        true
    }
    fn status(&self) -> Value {
        json!({})
    }
    fn configure(&mut self, _: bool, _: &str, _: &str) -> Result<(), String> {
        Err("unused".into())
    }
    fn inspect_invite(&self, _: &str) -> Result<([u8; 32], Option<[u8; 32]>, String), String> {
        Err("unused".into())
    }
    fn update_contacts(&mut self, _: &[([u8; 32], String)]) {}
}

struct QuietFeed(Counts);
impl ChainFeed for QuietFeed {
    fn suspend_network(&mut self) {
        count(&self.0, |seen| &mut seen.chain_suspends);
    }
    fn status(&mut self) -> Option<fly_paycore_bridge::chain_port::Status> {
        None
    }
    fn next(&mut self, _: Option<fly_paycore_bridge::chain_port::Tip>) -> Result<Step, Unknown> {
        Ok(Step::Nothing)
    }
    fn post(&mut self, _: &[u8]) -> Posted {
        Posted::Unknown
    }
}

/// Wallet 2 with every network port the bridge owns, each a counting
/// stand-in, and one payment to its address waiting for the owner's word.
struct Routed {
    tor: Rc<RefCell<Tor>>,
    a: Wallet,
    b: Wallet,
    counts: Counts,
}
impl Routed {
    fn new() -> TestResult<Routed> {
        let World { tor, a, mut b, .. } = world()?;
        let counts = Counts::default();
        let mut identity = [0u8; 32];
        identity[31] = 2;
        b.b.core_mut().identity_import(&identity, false).checked()?;
        let started = counts.clone();
        b.b.set_mailbox_factory(Box::new(move |_| {
            count(&started, |seen| &mut seen.nostr_starts);
            Ok(Box::new(QuietPost(started.clone())))
        }));
        b.b.set_glaux_mailbox(Box::new(QuietMail(counts.clone())));
        b.b.set_chain_feed(Box::new(QuietFeed(counts.clone())));
        let mut routed = Routed { tor, a, b, counts };
        assert_eq!(routed.seen(), Seen { nostr_starts: 1, ..Seen::default() }, "one Nostr helper, nothing restarted yet");
        routed.ask()?;
        Ok(routed)
    }
    /// A payment arrives at wallet 2 and waits for its owner.
    fn ask(&mut self) -> TestResult {
        let p = prepare(&mut self.a, &self.b.address, GRIN)?;
        self.a.rpc("paycore.onion.send", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
        assert_eq!(self.b.pump()?, vec!["needs_approval"]);
        assert_eq!(self.asks()?, 1);
        Ok(())
    }
    fn seen(&self) -> Seen {
        let tor = self.tor.borrow();
        Seen { onion_suspends: tor.suspends, onion_resumes: tor.resumes, ..*self.counts.borrow() }
    }
    fn asks(&mut self) -> TestResult<usize> {
        Ok((*self.b.status()?.get("asks").checked()?).as_array().checked()?.len())
    }
    /// The host saved a change that leaves `kept` on their routes.
    fn change(&mut self, kept: Kept, saved: bool) -> bool {
        self.b.b.reconfigure_network(kept, move || {
            if saved { Ok(()) } else { Err(std::io::Error::other("the settings could not be saved")) }
        }).is_ok()
    }
}
const ALL_KEPT: Kept = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
    nostr: true, onion: true, board: true, exchange: true };

/// The same setting sent again changes no route: no helper is stopped or
/// started, and the payment that waits for the owner still waits and can
/// still be answered in the connection its sender holds open.
#[test]
fn a_repeated_network_setting_restarts_nothing_and_keeps_the_waiting_payment() -> TestResult {
    let mut w = Routed::new()?;
    let before = w.seen();
    for _ in 0..3 {
        assert!(w.change(ALL_KEPT, true));
    }
    assert_eq!(w.seen(), before, "a repeated setting restarted a helper");
    assert_eq!(w.asks()?, 1, "the waiting payment was lost without any restart");
    let ask = (*(*w.b.status()?.get("asks").checked()?).get(0).checked()?).clone();
    assert_eq!((*w.b.rpc("paycore.onion.accept", approval(&ask))?.checked()?.get("reply_queued").checked()?), true);
    assert_eq!(w.a.pump()?, vec!["reply_held"]);
    Ok(())
}

/// A change of one participant's route restarts that participant alone.
/// The waiting payment is lost only with the Tor of the address itself.
#[test]
fn a_route_change_restarts_only_the_helper_it_names() -> TestResult {
    // the board and the exchange are services of the host: nothing of the bridge moves
    for kept in [Kept { board: false, ..ALL_KEPT }, Kept { exchange: false, ..ALL_KEPT }] {
        let mut w = Routed::new()?;
        let before = w.seen();
        assert!(w.change(kept, true));
        assert_eq!(w.seen(), before, "{kept:?}");
        assert_eq!(w.asks()?, 1, "{kept:?}");
    }
    // the chain alone
    let mut w = Routed::new()?;
    let before = w.seen();
    assert!(w.change(Kept { chain: false, ..ALL_KEPT }, true));
    assert_eq!(w.seen(), Seen { chain_suspends: 1, ..before });
    assert_eq!(w.asks()?, 1, "a chain route change lost the waiting payment");
    // GlauxMail alone
    let mut w = Routed::new()?;
    let before = w.seen();
    assert!(w.change(Kept { glaux: false, ..ALL_KEPT }, true));
    assert_eq!(w.seen(), Seen { glaux_suspends: 1, ..before });
    assert_eq!(w.asks()?, 1, "a GlauxMail route change lost the waiting payment");
    // Nostr alone: its helper is replaced, and the signalling that runs on the same route with it
    let mut w = Routed::new()?;
    let before = w.seen();
    assert!(w.change(Kept { nostr: false, ..ALL_KEPT }, true));
    assert_eq!(w.seen(), Seen { nostr_starts: 2, nostr_stops: 1, glaux_pauses: 1, ..before });
    assert_eq!(w.asks()?, 1, "a Nostr route change lost the payment that waits at the address");
    // the Tor of the address alone: only here the sender's connection is gone
    let mut w = Routed::new()?;
    let before = w.seen();
    assert!(w.change(Kept { onion: false, ..ALL_KEPT }, true));
    assert_eq!(w.seen(), Seen { onion_suspends: 1, onion_resumes: 1, ..before });
    assert_eq!(w.asks()?, 0);
    // every route at once, as before
    let mut w = Routed::new()?;
    let before = w.seen();
    assert!(w.change(Kept::default(), true));
    assert_eq!(w.seen(), Seen {
        nostr_starts: 2, nostr_stops: 1, onion_suspends: 1, onion_resumes: 1, glaux_suspends: 1, chain_suspends: 1, ..before
    });
    assert_eq!(w.asks()?, 0);
    Ok(())
}

/// A change that could not be saved selects no route at all: whatever the
/// host meant to keep is stopped, and the Tor of the address is not resumed.
#[test]
fn a_failed_save_stops_every_helper_whatever_was_kept() -> TestResult {
    let mut w = Routed::new()?;
    let before = w.seen();
    assert!(!w.change(ALL_KEPT, false));
    assert_eq!(w.seen(), Seen {
        // the replacement is made at once and finds no route to use
        nostr_starts: 2, nostr_stops: 1, onion_suspends: 1, onion_resumes: 0, glaux_suspends: 1, chain_suspends: 1, ..before
    });
    assert_eq!(w.asks()?, 0);
    Ok(())
}

/// Locking the money takes the key of the address from the Tor process, and
/// the payment that waited there is not answered later. A process that cannot
/// go on without the key is ended (ADR-098).
#[test]
fn the_tor_process_keeps_no_key_while_the_money_is_locked() -> TestResult {
    for works_without_key in [true, false] {
        let World { tor, mut a, mut b, .. } = world()?;
        tor.borrow_mut().works_without_key = works_without_key;
        let p = prepare(&mut a, &b.address, GRIN)?;
        a.rpc("paycore.onion.send", json!({"op": p["op"]}))?.checked()?;
        assert_eq!(b.pump()?, vec!["needs_approval"]);
        let ask = b.status()?["asks"][0].clone();
        let keys = std::sync::Arc::new(std::sync::Mutex::new(None));
        b.b.set_money_keys(keys.clone());
        let signed = b.signatures();
        b.rpc("paycore.money.lock", json!({}))?.checked()?;
        assert_eq!(tor.borrow().told_key, Some(None));
        assert_eq!(b.status()?["asks"], json!([]));
        assert_eq!(b.status()?["phase"], if works_without_key { "listening" } else { "none" });
        let refused = b.rpc("paycore.onion.accept", approval(&ask))?.err().checked()?;
        assert_eq!(refused.pointer("/data/kind"), Some(&json!("money_locked")));
        *keys.lock().ok().checked()? = Some(Box::new(kc(2)?));
        b.rpc("paycore.money.unlock", json!({}))?.checked()?;
        assert_eq!(tor.borrow().told_key, Some(works_without_key.then_some(b.address)));
        assert!(b.rpc("paycore.onion.accept", approval(&ask))?.is_err(), "its sender was let go");
        assert_eq!(b.signatures(), signed);
    }
    Ok(())
}

/// What takes money with nobody at the screen cannot go on without the key:
/// the money is not locked under it, and a locked wallet does not start it.
#[test]
fn money_is_not_locked_under_payouts_or_an_expected_withdrawal() -> TestResult {
    let World { mut b, .. } = world()?;
    b.rpc("paycore.onion.payouts", json!({"on": true, "min_amount": (2 * GRIN).to_string()}))?.checked()?;
    assert!(b.rpc("paycore.money.lock", json!({"give_up": true}))?.is_err());
    b.rpc("paycore.onion.payouts", json!({"on": false}))?.checked()?;
    b.b.set_onion_withdrawals(std::iter::once(GRIN).collect());
    assert!(b.rpc("paycore.money.lock", json!({}))?.is_err());
    assert!(!b.b.core().money_locked());
    b.rpc("paycore.money.lock", json!({"give_up": true}))?.checked()?;
    assert!(b.b.core().money_locked() && !b.b.withdrawal_may_accept());
    Ok(())
}
