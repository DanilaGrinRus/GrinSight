//! The one worker of an unlocked profile, on real files, with a stand-in
//! relay shared between two profiles.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};
#[path = "../../../test-support/temp.rs"]
mod temp;
use temp::Temp;
#[path = "support/contact.rs"]
mod contact_fixture;
use contact_fixture::{contact, secret};
#[path = "support/hex.rs"]
mod hex_fixture;
use hex_fixture::hex;

use fly_paycore_bridge::ports::{
    Broadcaster, ChainView, Clock, Envelope, Incoming, JsonCodec, Kept, Mailbox, Ports, Published,
};
use fly_paycore_bridge::runner::{ProfileServices, Runner, RunnerError};
use fly_paycore_bridge::Bridge;
use fly_paycore_clock::{FakeClock, LocalClock};
use fly_paycore_keys::path::KeyPath;
use fly_paycore_store::{FileGuard, FsDir, Identity, RootKey};
use fly_paycore_wallet::{Advance, Broadcast, ChainState, Core};
use grin_core::global::{self, ChainTypes};
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GRIN: u64 = 1_000_000_000;
const TICK: Duration = Duration::from_millis(200);
type B = Bridge<FsDir, FileGuard, ExtKeychain>;
/// id, from, to, text
type Stored = ([u8; 32], [u8; 32], [u8; 32], String);

#[derive(Default)]
struct Relay {
    down: AtomicBool,
    publishing: AtomicBool,
    saw_waiter: AtomicBool,
    stored: Mutex<Vec<Stored>>,
    publishes: AtomicU32,
    next_id: AtomicU32,
}
struct Post {
    me: [u8; 32],
    relay: Arc<Relay>,
    done: BTreeSet<[u8; 32]>,
    round: BTreeSet<[u8; 32]>,
    replies: BTreeMap<[u8; 32], Envelope>,
    /// Set when the mailbox is dropped: the profile's transport is gone.
    gone: Arc<AtomicBool>,
}
impl Drop for Post {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
    }
}
impl Mailbox for Post {
    fn publication_busy(&mut self) -> bool {
        if !self.relay.publishing.load(Ordering::SeqCst) { return false; }
        self.relay.saw_waiter.store(true, Ordering::SeqCst);
        true
    }
    fn seal(&mut self, to: &[u8; 32], text: &str) -> Result<Envelope, String> {
        if self.relay.publishing.load(Ordering::SeqCst) {
            return Err("the previous publish still owns the link".into());
        }
        let previous = self.relay.next_id.try_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
            value.checked_add(1)
        }).checked()?;
        let n = previous.checked_add(1).checked()?;
        let mut event_id = [0xEE; 32];
        event_id[..4].copy_from_slice(&n.to_le_bytes());
        let mut bytes = self.me.to_vec();
        bytes.extend_from_slice(to);
        bytes.extend_from_slice(text.as_bytes());
        Ok(Envelope {
            event_id,
            bytes,
            expires_at: u64::MAX,
        })
    }
    fn publish(&mut self, e: &Envelope) -> Published {
        self.relay.publishes.fetch_add(1, Ordering::SeqCst);
        if self.relay.down.load(Ordering::SeqCst) {
            return Published::Unknown;
        }
        let locked = self.relay.stored.lock();
        assert!(locked.is_ok(), "test relay store lock");
        let Ok(mut stored) = locked else { return Published::Unknown; };
        if !stored.iter().any(|m| m.0 == e.event_id) {
            let packet = fixture_packet(&e.bytes);
            assert!(packet.is_ok(), "invalid test relay packet: {:?}", packet.as_ref().err());
            let Ok((from, to, text)) = packet else { return Published::Unknown; };
            stored.push((e.event_id, from, to, text));
        }
        Published::Accepted
    }
    fn next_incoming(&mut self) -> Option<Incoming> {
        let locked = self.relay.stored.lock();
        assert!(locked.is_ok(), "test relay store lock");
        let found = locked.ok()?
            .iter()
            .find(|m| m.2 == self.me && !self.done.contains(&m.0) && !self.round.contains(&m.0))
            .cloned();
        match found {
            Some((id, from, _, text)) => {
                self.round.insert(id);
                Some(Incoming { id, from, text })
            }
            None => {
                self.round.clear();
                None
            }
        }
    }
    fn resend_reply(&mut self, incoming: &[u8; 32]) -> Option<Published> {
        let stored = self.replies.get(incoming).cloned()?;
        Some(self.publish(&stored))
    }
    fn reply(&mut self, incoming: &[u8; 32], text: &str) -> Published {
        if let Some(p) = self.resend_reply(incoming) {
            return p;
        }
        let locked = self.relay.stored.lock();
        assert!(locked.is_ok(), "test relay store lock");
        let destination = locked.ok()
            .and_then(|stored| stored.iter().find(|message| message.0 == *incoming).map(|message| message.1));
        assert!(destination.is_some(), "unknown incoming message in test relay");
        let Some(to) = destination else { return Published::Unknown; };
        let sealed = self.seal(&to, text);
        assert!(sealed.is_ok(), "test relay could not seal reply: {:?}", sealed.as_ref().err());
        let Ok(envelope) = sealed else { return Published::Unknown; };
        self.replies.insert(*incoming, envelope.clone());
        self.publish(&envelope)
    }
    fn done(&mut self, incoming: &[u8; 32]) {
        self.done.insert(*incoming);
    }
}

fn fixture_packet(bytes: &[u8]) -> TestResult<([u8; 32], [u8; 32], String)> {
    let (from, remainder) = bytes.split_first_chunk::<32>().checked()?;
    let (to, text) = remainder.split_first_chunk::<32>().checked()?;
    Ok((*from, *to, std::str::from_utf8(text).checked()?.to_owned()))
}

struct Net;
impl Broadcaster for Net {
    fn post_tx(&mut self, _tx: &[u8]) -> Broadcast {
        Broadcast::Accepted
    }
}
/// The confirmed time of the profile in a folder: 1000 seconds, unless a
/// test moved it for that folder.
struct Time(PathBuf);
static CLOCKS: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());
fn set_clock(base: &Path, seconds: u64) -> TestResult {
    let mut clocks = CLOCKS.lock().checked()?;
    clocks.retain(|(of, _)| of != base);
    clocks.push((base.to_path_buf(), seconds));
    Ok(())
}
impl Clock for Time {
    fn confirmed_time(&self) -> Option<u64> {
        let locked = CLOCKS.lock();
        assert!(locked.is_ok(), "test clock lock");
        let clocks = locked.ok()?;
        Some(clocks.iter().find(|(of, _)| of == &self.0).map_or(1_000, |(_, at)| *at))
    }
}
struct View(PathBuf);
impl ChainView for View {
    fn payment_basis(&self) -> fly_paycore_bridge::ports::PaymentBasis {
        fly_paycore_bridge::ports::PaymentBasis {
            state: ChainState::AtTip,
            selected: Some((2, [2; 32])),
            confirmed_time: Time(self.0.clone()).confirmed_time(),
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
}

impl Temp {
    fn new(tag: &str) -> TestResult<Temp> {
        Temp::make("fly-runner", tag, Some("os"))
    }
}

/// Open (or create and fund) the profile `seed` in `base`, on this thread.
fn open(base: &Path, seed: u8, relay: Arc<Relay>, gone: Arc<AtomicBool>) -> Result<B, String> {
    open_by(base, seed, relay, gone, LocalClock::system())
}
fn open_by(base: &Path, seed: u8, relay: Arc<Relay>, gone: Arc<AtomicBool>, local: LocalClock) -> Result<B, String> {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let kc = ExtKeychain::from_seed(&[seed; 32], true).map_err(|e| format!("{e:?}"))?;
    let dir = FsDir::new(&base.join("wallet")).map_err(|e| e.to_string())?;
    let guard = FileGuard::new(&base.join("os").join("guard"), [7; 32]).map_err(|e| e.to_string())?;
    let root = RootKey::new([0x42; 32]);
    let id = Identity {
        network: 2,
        genesis: [7; 32],
        instance: [seed; 16],
    };
    let fresh = !base.join("wallet").join("CURRENT").exists()
        && std::fs::read_dir(base.join("wallet")).map(|d| d.count() <= 1).unwrap_or(true);
    let core = if fresh {
        let mut core = Core::create(dir, guard, &root, id, kc.clone(), 0, 3).map_err(|e| format!("{e:?}"))?;
        // one block with funds for profile 1, one empty block
        let mut a = Advance {
            height: 1,
            hash: [1; 32],
            ..Advance::default()
        };
        if seed == 1 {
            let builder = ProofBuilder::new(&kc);
            for (n, v) in [5 * GRIN, 3 * GRIN].iter().enumerate() {
                let key = KeyPath::Legacy {
                    account: 0,
                    index: u32::try_from(n).checked()?,
                }
                .to_identifier();
                let commit = kc.commit(*v, &key, SwitchCommitmentType::Regular).checked()?;
                let rp = proof::create(&kc, &builder, *v, &key, SwitchCommitmentType::Regular, commit, None)
                    .checked()?;
                let position = u64::try_from(n).checked()?.checked_add(1).checked()?;
                a.outputs.push((commit, rp, position, false));
            }
        }
        core.chain_advance(&a).map_err(|e| format!("{e:?}"))?;
        core.chain_advance(&Advance {
            height: 2,
            hash: [2; 32],
            ..Advance::default()
        })
        .map_err(|e| format!("{e:?}"))?;
        // profiles 1 and 2 know each other
        core.identity_import(&secret(seed), false).map_err(|e| format!("{e:?}"))?;
        let other = 3u8.checked_sub(seed).checked()?;
        core.contact_set(contact(other)?, "the other one", None).map_err(|e| format!("{e:?}"))?;
        core
    } else {
        Core::open(dir, guard, &root, id, kc, 3).map_err(|e| format!("{e:?}"))?.0
    };
    Ok(Bridge::new(
        core,
        Ports {
            broadcaster: Box::new(Net),
            clock: Box::new(Time(base.to_path_buf())),
            local,
            chain: Box::new(View(base.to_path_buf())),
            codec: Box::new(JsonCodec),
            mailbox: Some(Box::new(Post {
                me: contact(seed)?,
                relay,
                done: BTreeSet::new(),
                round: BTreeSet::new(),
                replies: BTreeMap::new(),
                gone,
            })),
        },
    ))
}

struct Profile {
    runner: Runner,
    events: Arc<Mutex<Vec<Value>>>,
    gone: Arc<AtomicBool>,
}
fn start(base: &Path, seed: u8, relay: &Arc<Relay>) -> Result<Profile, String> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let gone = Arc::new(AtomicBool::new(false));
    let (b, r, g) = (base.to_path_buf(), relay.clone(), gone.clone());
    let runner = Runner::start(
        move || open(&b, seed, r, g),
        TICK,
        Box::new(move |note| {
            let recorded = record_notification(&sink, note);
            assert!(recorded.is_ok(), "test notification: {recorded:?}");
        }),
    )?;
    Ok(Profile {
        runner,
        events,
        gone,
    })
}
fn rpc(r: &Runner, method: &str, params: Value) -> TestResult<Result<Value, Value>> {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let v: Value = serde_json::from_str(&r.call(&req.to_string()).checked()?).checked()?;
    Ok(match v.get("result") {
        Some(x) => Ok(x.clone()),
        None => Err((*v.get("error").checked()?).clone()),
    })
}
fn record_notification(sink: &Mutex<Vec<Value>>, note: &str) -> TestResult {
    let event = serde_json::from_str(note).checked()?;
    sink.lock().checked()?.push(event);
    Ok(())
}

fn wait_for(what: &str, mut ready: impl FnMut() -> TestResult<bool>) -> TestResult {
    let until = Instant::now().checked_add(Duration::from_secs(20)).checked()?;
    while !ready()? {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// A chain layer far ahead of the wallet: a starting block and many empty
/// blocks after it.
struct Far(u64);
impl fly_paycore_bridge::chain_port::ChainFeed for Far {
    fn status(&mut self) -> Option<fly_paycore_bridge::chain_port::Status> {
        None
    }
    fn next(&mut self, at: Option<fly_paycore_bridge::chain_port::Tip>) -> Result<fly_paycore_bridge::chain_port::Step, fly_paycore_bridge::chain_port::Unknown> {
        use fly_paycore_bridge::chain_port::{BlockFacts, Step, Tip};
        let hash = |height: u64| [(height % 251) as u8; 32];
        Ok(match at {
            Some(at) if at.hash == hash(at.height) && at.height >= 100 => {
                if at.height >= self.0 {
                    Step::Nothing
                } else {
                    let height = at.height.checked_add(1).ok_or(fly_paycore_bridge::chain_port::Unknown)?;
                    Step::Block(Box::new(BlockFacts { height, hash: hash(height), ..BlockFacts::default() }))
                }
            }
            _ => Step::Reanchor(Tip { height: 100, hash: hash(100) }),
        })
    }
    fn post(&mut self, _tx: &[u8]) -> fly_paycore_bridge::chain_port::Posted {
        fly_paycore_bridge::chain_port::Posted::Unknown
    }
}

/// A wallet with a long way to go does not sit out the pause between
/// rounds: while the chain layer has more than one round takes, the next
/// round follows at once. With a pause of a minute, six hundred blocks -
/// ten rounds - are taken in seconds, and requests are answered meanwhile.
#[test]
fn a_wallet_that_is_behind_does_not_pause_between_rounds() -> TestResult {
    let t = Temp::new("behind")?;
    let (relay, gone) = (Arc::new(Relay::default()), Arc::new(AtomicBool::new(false)));
    let base = t.0.clone();
    let runner = Runner::start(
        move || {
            let mut bridge = open(&base, 1, relay, gone)?;
            bridge.set_chain_feed(Box::new(Far(700)));
            Ok(bridge)
        },
        Duration::from_secs(60),
        Box::new(|_| {}),
    )
    .checked()?;
    let tip = |r: &Runner| -> TestResult<Option<u64>> {
        let info = rpc(r, "paycore.info", json!({}))?.checked()?;
        Ok(info.get("tip_height").and_then(Value::as_u64))
    };
    let started = Instant::now();
    wait_for("the tip", || Ok(tip(&runner)? == Some(700)))?;
    assert!(started.elapsed() < Duration::from_secs(20));
    // at the tip the pause is the pause again: nothing asks the chain layer for a while
    assert_eq!(tip(&runner)?, Some(700));
    runner.stop();
    Ok(())
}

#[test]
fn opening_retries_only_the_chain_and_delivers_its_events() -> TestResult {
    use fly_paycore_bridge::chain_port::{BlockFacts, ChainFeed, Posted, Status, Step, Tip, Unknown};

    struct Starting(bool);
    impl ChainFeed for Starting {
        fn status(&mut self) -> Option<Status> { None }
        fn next(&mut self, at: Option<Tip>) -> Result<Step, Unknown> {
            if std::mem::take(&mut self.0) {
                return Err(Unknown);
            }
            let tip = at.ok_or(Unknown)?;
            if tip.height >= 3 {
                return Ok(Step::Nothing);
            }
            Ok(Step::Block(Box::new(BlockFacts { height: 3, hash: [3; 32], ..BlockFacts::default() })))
        }
        fn post(&mut self, _: &[u8]) -> Posted { Posted::Unknown }
    }
    struct Services(Arc<AtomicU32>);
    impl ProfileServices<B> for Services {
        fn call(&mut self, _: &mut B, _: &str) -> Option<String> { None }
        fn poll(&mut self, _: &mut B) -> Vec<String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        }
        fn pause_network(&mut self) {}
    }

    let t = Temp::new("opening-retry")?;
    let base = t.0.clone();
    let polls = Arc::new(AtomicU32::new(0));
    let services = Services(polls.clone());
    let (send, notes) = std::sync::mpsc::channel();
    let runner = Runner::start_with_services(
        move || {
            let mut bridge = open(&base, 2, Arc::new(Relay::default()), Arc::new(AtomicBool::new(false)))?;
            bridge.set_chain_feed(Box::new(Starting(true)));
            Ok((bridge, services))
        },
        Duration::from_secs(60),
        Box::new(move |note| { let _ = send.send(note.to_owned()); }),
    )?;
    let info = || rpc(&runner, "paycore.info", json!({}))?.checked();
    wait_for("the first block", || Ok(info()?.get("tip_height") == Some(&json!(3))))?;
    assert_eq!(polls.load(Ordering::SeqCst), 1, "a chain retry also polled the profile services");
    let events: Vec<_> = notes.try_iter().filter_map(|line| serde_json::from_str::<Value>(&line).ok())
        .filter(|event| event.pointer("/params/source") == Some(&json!("chain"))).collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events.first().and_then(|e| e.pointer("/params/event/applied")), Some(&json!(1)));
    runner.stop();
    Ok(())
}

/// A chain layer at block 100 whose pieces of old outputs come one after
/// another, a little apart - as they do from nodes on a network.
struct Trickle {
    began: Option<Instant>,
    every: Duration,
    pieces: u64,
}
impl fly_paycore_bridge::chain_port::ChainFeed for Trickle {
    fn status(&mut self) -> Option<fly_paycore_bridge::chain_port::Status> {
        None
    }
    fn next(&mut self, at: Option<fly_paycore_bridge::chain_port::Tip>) -> Result<fly_paycore_bridge::chain_port::Step, fly_paycore_bridge::chain_port::Unknown> {
        use fly_paycore_bridge::chain_port::{Step, Tip};
        Ok(match at {
            Some(at) if at.height == 100 => Step::Nothing,
            _ => Step::Reanchor(Tip { height: 100, hash: [100; 32] }),
        })
    }
    fn post(&mut self, _tx: &[u8]) -> fly_paycore_bridge::chain_port::Posted {
        fly_paycore_bridge::chain_port::Posted::Unknown
    }
    fn old_outputs(&mut self, piece: u64) -> Result<fly_paycore_bridge::chain_port::OldOutputs, fly_paycore_bridge::chain_port::Unknown> {
        use fly_paycore_bridge::chain_port::{OldOutputs, Tip, Unknown};
        // the first piece is there when it is first asked for, each later one `every` after the one before
        let began = *self.began.get_or_insert_with(Instant::now);
        let there = began.elapsed().as_millis().checked_div(self.every.as_millis().max(1))
            .ok_or(fly_paycore_bridge::chain_port::Unknown)?;
        if u128::from(piece) > there {
            return Err(Unknown);
        }
        Ok(OldOutputs {
            outputs: Vec::new(),
            at: Tip { height: 100, hash: [100; 32] },
            before: 100,
            next: Some(piece.checked_add(1).ok_or(fly_paycore_bridge::chain_port::Unknown)?)
                .filter(|next| *next < self.pieces),
            pieces: self.pieces,
            bare: false,
        })
    }
}

/// Pieces of old outputs that come a little apart are read as they come:
/// a round that finds the next piece not there yet does not send the
/// handler into its pause, even a round that read nothing at all. The
/// pieces here come further apart than rounds follow one another, so
/// every other round reads nothing; with a pause of a minute, twelve
/// pieces half a second apart are still read in seconds.
#[test]
fn pieces_that_trickle_in_are_read_without_the_pause() -> TestResult {
    let t = Temp::new("trickle")?;
    let (relay, gone) = (Arc::new(Relay::default()), Arc::new(AtomicBool::new(false)));
    let base = t.0.clone();
    let runner = Runner::start(
        move || {
            let mut bridge = open(&base, 1, relay, gone)?;
            bridge.set_chain_feed(Box::new(Trickle { began: None, every: Duration::from_millis(500), pieces: 12 }));
            Ok(bridge)
        },
        Duration::from_secs(60),
        Box::new(|_| {}),
    )
    .checked()?;
    // The wallet of these tests stands on blocks of its own; the chain
    // layer puts it on block 100, past blocks it has not seen, and the
    // search for old outputs starts by itself.
    let started = Instant::now();
    wait_for("the search", || {
        let status = rpc(&runner, "paycore.search.status", json!({}))?.checked()?;
        Ok(status.get("state").and_then(Value::as_str) == Some("done"))
    })?;
    assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    #[cfg(feature = "timing")]
    {
        let timing = rpc(&runner, "paycore.chain.timing", json!({}))?.checked()?;
        assert_eq!((*(*timing.get("pieces").checked()?).get("read").checked()?), json!(12), "{timing}");
        assert!((*(*timing.get("pieces").checked()?).get("not_ready").checked()?).as_u64() > Some(12), "most rounds found the next piece not there yet: {timing}");
    }
    runner.stop();
    Ok(())
}

#[test]
fn a_busy_publication_defers_only_the_new_seal_and_never_replays_it() -> TestResult {
    let t = Temp::new("publication")?;
    let relay = Arc::new(Relay::default());
    let a = Arc::new(start(&t.0, 1, &relay).checked()?);
    let key = hex(&contact(2)?);
    for (method, params) in [
        ("paycore.messages.send", json!({"key":key,"text":"after restart"})),
        ("paycore.send.prepare", json!({"deliver_to":key,"amount":GRIN.to_string()})),
    ] {
        let before = relay.next_id.load(Ordering::SeqCst);
        relay.saw_waiter.store(false, Ordering::SeqCst);
        relay.publishing.store(true, Ordering::SeqCst);
        let caller = a.clone();
        let pending = std::thread::spawn(move || rpc(&caller.runner, method, params));
        wait_for("a queued seal", || Ok(relay.saw_waiter.load(Ordering::SeqCst)))?;
        rpc(&a.runner, "paycore.contacts.list", json!({}))?.checked()?;
        assert_eq!(relay.next_id.load(Ordering::SeqCst), before);
        relay.publishing.store(false, Ordering::SeqCst);
        pending.join().ok().checked()??.checked()?;
        assert_eq!(relay.next_id.load(Ordering::SeqCst), before + 1);
    }
    relay.publishing.store(true, Ordering::SeqCst);
    let before = relay.next_id.load(Ordering::SeqCst);
    let expired = a.runner.call(&json!({
        "jsonrpc":"2.0", "id":4, "method":"paycore.messages.send",
        "params":{"key":key,"text":"must not leave after timeout"}
    }).to_string());
    assert_eq!(expired, Err(RunnerError::Busy));
    relay.publishing.store(false, Ordering::SeqCst);
    rpc(&a.runner, "paycore.contacts.list", json!({}))?.checked()?;
    assert_eq!(relay.next_id.load(Ordering::SeqCst), before);
    relay.saw_waiter.store(false, Ordering::SeqCst);
    relay.publishing.store(true, Ordering::SeqCst);
    let caller = a.clone();
    let pending = std::thread::spawn(move || caller.runner.call(&json!({
        "jsonrpc":"2.0", "id":5, "method":"paycore.messages.send",
        "params":{"key":key,"text":"must not leave after lock"}
    }).to_string()));
    wait_for("waiting before lock", || Ok(relay.saw_waiter.load(Ordering::SeqCst)))?;
    a.runner.lock_now();
    assert_eq!(pending.join().ok().checked()?, Err(RunnerError::Stopped));
    assert_eq!(relay.next_id.load(Ordering::SeqCst), before);
    Ok(())
}

/// Nobody asks for delivery: the worker publishes, receives and reports by
/// itself, and the interface only prepares and confirms.
#[test]
fn the_worker_delivers_without_being_asked() -> TestResult {
    let (ta, tb) = (Temp::new("a")?, Temp::new("b")?);
    let relay = Arc::new(Relay::default());
    let a = start(&ta.0, 1, &relay).checked()?;
    let b = start(&tb.0, 2, &relay).checked()?;
    rpc(&b.runner, "paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let p = rpc(
        &a.runner,
        "paycore.send.prepare",
        json!({"amount": GRIN.to_string(), "deliver_to": hex(&contact(2)?)}),
    )?
    .checked()?;
    let held = |events: &Arc<Mutex<Vec<Value>>>| -> TestResult<bool> {
        let op = p.get("op").checked()?;
        Ok(events.lock().checked()?.iter().any(|event| {
            event.pointer("/params/event/kind").and_then(Value::as_str) == Some("reply_held")
                && event.pointer("/params/event/op") == Some(op)
        }))
    };
    wait_for("the reply to be held", || held(&a.events))?;
    {
        let ev = a.events.lock().checked()?;
        assert!(ev.iter().all(|e| e.get("method").and_then(Value::as_str) == Some("paycore.event")));
        assert!(ev
            .iter()
            .any(|event| event.pointer("/params/source").and_then(Value::as_str) == Some("published")
                && event.pointer("/params/event/delivery").and_then(Value::as_str) == Some("relay_accepted")));
    }
    assert!(b
        .events
        .lock()
        .checked()?
        .iter()
        .any(|event| event.pointer("/params/event/kind").and_then(Value::as_str) == Some("payment_answered")));
    let st = rpc(&a.runner, "paycore.send.status", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!((st.get("state").checked()?, st.get("reply_held").checked()?), (&json!("prepared"), &json!(true)));
    // the worker never signs by itself: that takes the user's confirmation
    std::thread::sleep(TICK * 3);
    assert_eq!((*rpc(&a.runner, "paycore.send.status", json!({"op": (*p.get("op").checked()?)}))?.checked()?.get("state").checked()?), "prepared");
    let fin = rpc(&a.runner, "paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert!((*fin.get("tx").checked()?).as_str().checked()?.len() > 100);
    assert_eq!(relay.stored.lock().checked()?.len(), 2, "one message each way");
    Ok(())
}

/// A payment the user accepted and the sender never completed (cancelled
/// on their side, or simply left) does not stay open for ever: after seven
/// days of confirmed time the worker closes the draft by itself, without
/// the interface asking. One second earlier it is still open.
#[test]
fn the_worker_closes_receive_drafts_whose_time_ran_out() -> TestResult {
    let (ta, tb) = (Temp::new("a")?, Temp::new("b")?);
    let relay = Arc::new(Relay::default());
    let a = start(&ta.0, 1, &relay).checked()?;
    let b = start(&tb.0, 2, &relay).checked()?;
    let p = rpc(&a.runner, "paycore.send.prepare", json!({"amount": GRIN.to_string()}))?.checked()?;
    rpc(&b.runner, "paycore.receive.draft", json!({"slate": (*p.get("slate").checked()?)}))?.checked()?;
    // the sender cancels; nothing tells the recipient
    rpc(&a.runner, "paycore.send.cancel", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    let abandoned = || -> TestResult<Value> {
        let history = rpc(&b.runner, "paycore.history", json!({}))?.checked()?;
        Ok(history.pointer("/incoming/0/abandoned").checked()?.clone())
    };
    let week = 7 * 24 * 3600;
    set_clock(&tb.0, 1_000 + week - 1)?;
    std::thread::sleep(TICK * 4);
    assert_eq!(abandoned()?, false, "a second short of seven days");
    set_clock(&tb.0, 1_000 + week)?;
    wait_for("the draft to be closed by the worker", || Ok(abandoned()? == true))?;
    Ok(())
}

/// Locking the profile ends the worker: nothing is published afterwards, the
/// transport is dropped, the files can be opened again, and only then.
#[test]
fn locking_the_profile_ends_everything() -> TestResult {
    let t = Temp::new("lock")?;
    let relay = Arc::new(Relay::default());
    relay.down.store(true, Ordering::SeqCst);
    let a = start(&t.0, 1, &relay).checked()?;
    let p = rpc(
        &a.runner,
        "paycore.send.prepare",
        json!({"amount": GRIN.to_string(), "deliver_to": hex(&contact(2)?)}),
    )?
    .checked()?;
    // the relay is silent, so the worker keeps trying
    wait_for("several attempts", || Ok(relay.publishes.load(Ordering::SeqCst) >= 3))?;
    // a second worker on the same profile is refused while this one runs
    assert!(start(&t.0, 1, &relay).is_err(), "two workers on one profile");
    assert!(!a.gone.load(Ordering::SeqCst));

    let Profile { runner, gone, .. } = a;
    runner.stop();
    assert!(gone.load(Ordering::SeqCst), "the transport outlived the lock");
    let after = relay.publishes.load(Ordering::SeqCst);
    std::thread::sleep(TICK * 4);
    assert_eq!(relay.publishes.load(Ordering::SeqCst), after, "published after the lock");

    // Reopening preserves the record and reserve. The lost signing session
    // cannot finish this exchange, even when its relay comes back.
    let again = start(&t.0, 1, &relay).checked()?;
    let st = rpc(&again.runner, "paycore.send.status", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert_eq!((st.get("state").checked()?, st.get("delivery").checked()?), (&json!("prepared"), &json!("waiting_relay")));
    assert_eq!((*st.get("session_expired").checked()?), true);
    assert_eq!((*st.get("reserve").checked()?), true);
    relay.down.store(false, Ordering::SeqCst);
    let pump = rpc(&again.runner, "paycore.delivery.pump", json!({}))?.checked()?;
    assert_eq!((*pump.get("published").checked()?), json!([]));
    std::thread::sleep(TICK * 4);
    assert_eq!(relay.publishes.load(Ordering::SeqCst), after);
    assert!(relay.stored.lock().checked()?.is_empty());
    // dropping the handle locks as well
    let gone = again.gone.clone();
    drop(again);
    assert!(gone.load(Ordering::SeqCst));
    Ok(())
}

/// A helper may hold the worker past the queue deadline. The call already
/// handed to the dispatcher must finish, but the queued payment must not run.
#[test]
fn a_busy_payment_never_runs_after_the_worker_resumes() -> TestResult {
    use std::sync::mpsc;

    struct HoldFirst {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        calls: Arc<AtomicU32>,
    }
    impl ProfileServices<B> for HoldFirst {
        fn call(&mut self, _: &mut B, _: &str) -> Option<String> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                let _ = self.entered.send(());
                // Bound the failure path even on a worker without queue deadlines.
                let _ = self.release.recv_timeout(Duration::from_secs(12));
            }
            None
        }
        fn poll(&mut self, _: &mut B) -> Vec<String> { Vec::new() }
        fn pause_network(&mut self) {}
    }

    let t = Temp::new("queue-deadline")?;
    let base = t.0.clone();
    let (entered, first) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let calls = Arc::new(AtomicU32::new(0));
    let services = HoldFirst { entered, release, calls: calls.clone() };
    let runner = Runner::start_with_services(
        move || open(&base, 1, Arc::new(Relay::default()), Arc::new(AtomicBool::new(false)))
            .map(|bridge| (bridge, services)),
        TICK,
        Box::new(|_| {}),
    )?;
    std::thread::scope(|scope| -> TestResult {
        let running = scope.spawn(|| rpc(&runner, "paycore.info", json!({})));
        first.recv_timeout(Duration::from_secs(5)).checked()?;
        let before = Instant::now();
        let payment = runner.call(r#"{"jsonrpc":"2.0","id":2,"method":"paycore.send.prepare","params":{"amount":"1000"}}"#);
        let elapsed = before.elapsed();
        let _ = resume.send(());
        let info = running.join().checked()??.checked()?;
        assert_eq!(info.get("tip_height"), Some(&json!(2)));
        assert_eq!(payment, Err(RunnerError::Busy));
        assert!(elapsed < Duration::from_secs(10), "the UI would have timed out");
        Ok(())
    })?;
    let balance = rpc(&runner, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    assert_eq!(balance.get("reserved"), Some(&json!("0")));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "the cancelled call reached the dispatcher");
    Ok(())
}

/// Requests from many threads are handled one at a time, and after the lock
/// they are refused rather than left hanging.
#[test]
fn requests_are_serialized_and_refused_after_the_lock() -> TestResult {
    let t = Temp::new("many")?;
    let relay = Arc::new(Relay::default());
    let a = Arc::new(start(&t.0, 1, &relay).checked()?);
    let mut threads = Vec::new();
    for n in 0..8u64 {
        let a = a.clone();
        threads.push(std::thread::spawn(move || -> TestResult<usize> {
            let mut ops = Vec::new();
            for _ in 0..5 {
                // each thread prepares and cancels its own small payments
                let amount = 1000u64.checked_add(n).checked()?;
                let p = rpc(&a.runner, "paycore.send.prepare", json!({"amount": amount.to_string()}))?;
                if let Ok(p) = p {
                    let op = p.get("op").checked()?;
                    rpc(&a.runner, "paycore.send.cancel", json!({"op": op}))?.checked()?;
                    ops.push(op.clone());
                }
                let bal = rpc(&a.runner, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
                let mut sum = 0u64;
                for field in ["spendable", "reserved", "immature"] {
                    let value: u64 = bal.get(field).and_then(Value::as_str).checked()?.parse().checked()?;
                    sum = sum.checked_add(value).checked()?;
                }
                assert_eq!(sum, 8 * GRIN, "a torn view of the balance: {bal}");
            }
            Ok(ops.len())
        }));
    }
    let mut made = 0usize;
    for thread in threads {
        made = made.checked_add(thread.join().checked()??).checked()?;
    }
    assert!(made > 0, "no payment could be prepared at all");
    let bal = rpc(&a.runner, "paycore.wallet.chain_status", json!({}))?.checked()?["balance"].clone();
    assert_eq!((*bal.get("reserved").checked()?), "0");
    let hist = rpc(&a.runner, "paycore.history", json!({}))?.checked()?;
    assert_eq!((*hist.get("sends").checked()?).as_array().checked()?.len(), made);

    let a = Arc::try_unwrap(a).ok().checked()?;
    let Profile { runner, gone, .. } = a;
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        runner.stop();
        tx.send(()).checked()
    });
    rx.recv_timeout(Duration::from_secs(20)).checked().map_err(|error| TestFailure::new(format_args!("{}: {error}", "the lock hangs")))?;
    handle.join().checked()??;
    assert!(gone.load(Ordering::SeqCst));
    Ok(())
}

/// A profile that cannot be opened starts no worker, and a stopped handle
/// answers every call with "stopped".
#[test]
fn a_profile_that_does_not_open_starts_no_worker() -> TestResult {
    let r = Runner::start(
        || Err::<B, String>("wrong password".into()),
        TICK,
        Box::new(|_| {}),
    );
    assert_eq!(r.err().as_deref(), Some("wrong password"));

    // requests that wait while the profile is being locked are not started
    let t = Temp::new("stopped")?;
    let relay = Arc::new(Relay::default());
    let a = Arc::new(start(&t.0, 1, &relay).checked()?);
    let mut callers = Vec::new();
    for _ in 0..16 {
        let a = a.clone();
        callers.push(std::thread::spawn(move || -> TestResult<u32> {
            let mut stopped = 0u32;
            for _ in 0..200 {
                match a.runner.call(r#"{"jsonrpc":"2.0","id":1,"method":"paycore.history"}"#) {
                    Ok(text) => assert!(text.contains("\"result\"")),
                    Err(RunnerError::Stopped) => stopped = stopped.checked_add(1).checked()?,
                    Err(RunnerError::Busy) => {}
                }
            }
            Ok(stopped)
        }));
    }
    std::thread::sleep(Duration::from_millis(30));
    a.runner.lock_now();
    let mut stopped = 0u32;
    for caller in callers {
        stopped = stopped.checked_add(caller.join().checked()??).checked()?;
    }
    assert!(stopped > 0, "the lock came too late to refuse anything");
    assert!(a.gone.load(Ordering::SeqCst), "the transport outlived the lock");
    assert_eq!(
        a.runner.call(r#"{"jsonrpc":"2.0","id":1,"method":"paycore.info"}"#),
        Err(RunnerError::Stopped)
    );
    Ok(())
}

/// The topology of v0.2 with a stand-in transport: each profile's worker
/// talks through the pipe to its own transport process, and the two
/// transport processes share a directory as their relay.
/// Run with `cargo test --features stub`.
#[cfg(feature = "stub")]
#[test]
fn two_profiles_pay_through_two_transport_processes() -> TestResult {
    use fly_paycore_bridge::pipe::{Config, PipeMailbox};
    const STUB: &str = env!("CARGO_BIN_EXE_bridge-mailbox-stub");
    let (ta, tb, shared) = (Temp::new("pa")?, Temp::new("pb")?, Temp::new("relay")?);
    let pids = Arc::new(Mutex::new(Vec::new()));
    let start_piped = |base: &Path, seed: u8| -> TestResult<Profile> {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let (b, dir, pids) = (base.to_path_buf(), shared.0.clone(), pids.clone());
        let runner = Runner::start(
            move || {
                let bridge = open(&b, seed, Arc::new(Relay::default()), Arc::new(AtomicBool::new(false)))?;
                let mut bridge = Bridge::new(bridge.into_core(), fresh_ports());
                // the bridge starts the transport process itself, from what
                // the journal says about the identity and the contacts
                bridge.set_mailbox_factory(Box::new(move |spec| {
                    assert_eq!(*spec.identity_secret, secret(seed));
                    let other_seed = 3u8.checked_sub(seed).checked()?;
                    assert_eq!(spec.contacts, vec![contact(other_seed)?]);
                    assert_eq!(spec.identity_public, contact(seed)?);
                    let config = Config {
                        identity_secret: *spec.identity_secret,
                        identity_public: spec.identity_public,
                        store_key: *spec.store_key,
                        relay: "wss://relay.example".into(),
                        chat_relay: String::new(),
                        data_dir: dir.to_string_lossy().into_owned(),
                        contacts: spec.contacts.clone(),
                        delivery_window_secs: 900,
                        publish_timeout_ms: 1000,
                        poll_ms: 100,
                        start_timeout_secs: 10,
                        socks_proxy: String::new(),
                        direct_chat: false,
                        payments_without_tor: false,
                        tor_bridges: String::new(),
                    };
                    let mailbox = PipeMailbox::spawn(Path::new(STUB), &config, Duration::from_secs(5))?;
                    pids.lock().checked()?.push(mailbox.process_id().checked()?);
                    Ok(Box::new(mailbox))
                }));
                Ok(bridge)
            },
            TICK,
            Box::new(move |note| {
                let recorded = record_notification(&sink, note);
                assert!(recorded.is_ok(), "test notification: {recorded:?}");
            }),
        )
        .checked()?;
        Ok(Profile {
            runner,
            events,
            gone: Arc::new(AtomicBool::new(false)),
        })
    };
    let a = start_piped(&ta.0, 1)?;
    let b = start_piped(&tb.0, 2)?;
    {
        let pids = pids.lock().checked()?;
        assert_eq!(pids.len(), 2);
        assert!((*pids.get(0).checked()?) != (*pids.get(1).checked()?) && !pids.contains(&std::process::id()));
    }
    let alive = || -> TestResult<usize> {
        Ok(std::fs::read_dir(&shared.0)
            .checked()?
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "alive"))
            .count())
    };
    assert_eq!(alive()?, 2);
    rpc(&b.runner, "paycore.receive.set_auto", json!({"on": true}))?.checked()?;
    let p = rpc(
        &a.runner,
        "paycore.send.prepare",
        json!({"amount": GRIN.to_string(), "deliver_to": hex(&contact(2)?)}),
    )?
    .checked()?;
    wait_for("the reply to be held", || {
        let op = p.get("op").checked()?;
        Ok(a.events.lock().checked()?.iter().any(|event| {
            event.pointer("/params/event/kind").and_then(Value::as_str) == Some("reply_held")
                && event.pointer("/params/event/op") == Some(op)
        }))
    })?;
    let fin = rpc(&a.runner, "paycore.send.finalize_held", json!({"op": (*p.get("op").checked()?)}))?.checked()?;
    assert!((*fin.get("tx").checked()?).as_str().checked()?.len() > 100);
    // locking a profile ends its transport process as well
    drop(a);
    wait_for("the first transport process to end", || Ok(alive()? == 1))?;
    drop(b);
    wait_for("the second transport process to end", || Ok(alive()? == 0))?;
    Ok(())
}

#[cfg(feature = "stub")]
fn fresh_ports() -> Ports {
    Ports {
        broadcaster: Box::new(Net),
        clock: Box::new(Time(PathBuf::new())),
        local: LocalClock::system(),
        chain: Box::new(View(PathBuf::new())),
        codec: Box::new(JsonCodec),
        mailbox: None,
    }
}

// ----- a change of the network settings (0.5.4A, security item 4) -----------

type Stops = Arc<Mutex<Vec<&'static str>>>;
fn note_stop(stops: &Stops, what: &'static str) {
    let locked = stops.lock();
    assert!(locked.is_ok(), "test stop log lock");
    if let Ok(mut log) = locked {
        log.push(what);
    }
}
fn take_stops(stops: &Stops) -> TestResult<Vec<&'static str>> {
    Ok(std::mem::take(&mut *stops.lock().ok().checked()?))
}

/// Services that can tell their helpers apart.
struct Helpers(Stops);
impl ProfileServices<B> for Helpers {
    fn call(&mut self, _: &mut B, _: &str) -> Option<String> {
        None
    }
    fn poll(&mut self, _: &mut B) -> Vec<String> {
        Vec::new()
    }
    fn pause_network(&mut self) {
        note_stop(&self.0, "all");
    }
    fn pause_network_except(&mut self, kept: &Kept) {
        if !kept.board {
            note_stop(&self.0, "board");
        }
        if !kept.exchange {
            note_stop(&self.0, "exchange");
        }
    }
}

/// Services written before 0.5.4A: one stop for everything.
struct Coarse(Stops);
impl ProfileServices<B> for Coarse {
    fn call(&mut self, _: &mut B, _: &str) -> Option<String> {
        None
    }
    fn poll(&mut self, _: &mut B) -> Vec<String> {
        Vec::new()
    }
    fn pause_network(&mut self) {
        note_stop(&self.0, "all");
    }
}

const ALL_KEPT: Kept = Kept { chain: true, glaux: true, glaux_if_permitted: false, direct_modules: false,
    nostr: true, onion: true, board: true, exchange: true };

/// The worker tells the profile services which helpers a change touches:
/// the same setting again stops none, a board route stops the board alone,
/// and a change that could not be saved stops them all. The Nostr mailbox
/// of the profile lives through everything that does not name it.
#[test]
fn a_route_change_stops_only_the_services_it_names() -> TestResult {
    let tmp = Temp::new("route-services")?;
    let relay = Arc::new(Relay::default());
    let stops = Stops::default();
    let gone = Arc::new(AtomicBool::new(false));
    let (base, r, g, log) = (tmp.0.clone(), relay.clone(), gone.clone(), stops.clone());
    let runner = Runner::start_with_services(
        move || open(&base, 1, r, g).map(|bridge| (bridge, Helpers(log))),
        TICK,
        Box::new(|_| {}),
    )?;
    for _ in 0..3 {
        assert!(runner.reconfigure_changed(ALL_KEPT, || Ok(())).ok().checked()?.is_ok());
    }
    assert!(take_stops(&stops)?.is_empty(), "a repeated setting stopped a service");
    assert!(!gone.load(Ordering::SeqCst), "a repeated setting stopped the Nostr mailbox");
    assert!(runner.reconfigure_changed(Kept { board: false, ..ALL_KEPT }, || Ok(())).ok().checked()?.is_ok());
    assert_eq!(take_stops(&stops)?, vec!["board"]);
    assert!(runner.reconfigure_changed(Kept { exchange: false, ..ALL_KEPT }, || Ok(())).ok().checked()?.is_ok());
    assert_eq!(take_stops(&stops)?, vec!["exchange"]);
    assert!(runner.reconfigure_changed(Kept { chain: false, ..ALL_KEPT }, || Ok(())).ok().checked()?.is_ok());
    assert!(take_stops(&stops)?.is_empty(), "a chain route stopped a service");
    assert!(!gone.load(Ordering::SeqCst), "the Nostr mailbox was stopped for another participant's route");
    // a change that keeps only the chain stops both services and the mailbox
    assert!(runner.reconfigure_changed(Kept { chain: true, ..Kept::default() }, || Ok(())).ok().checked()?.is_ok());
    assert_eq!(take_stops(&stops)?, vec!["board", "exchange"]);
    assert!(gone.load(Ordering::SeqCst), "a full change left the Nostr mailbox running");
    // nothing saved, no route: everything stops, whatever was to be kept
    let failed = runner.reconfigure_changed(ALL_KEPT, || Err(std::io::Error::other("not saved"))).ok().checked()?;
    assert!(failed.is_err());
    assert_eq!(take_stops(&stops)?, vec!["all"]);
    drop(runner);

    // services that cannot tell their helpers apart stop all of them, always
    let tmp = Temp::new("route-services-coarse")?;
    let (base, r, g, log) = (tmp.0.clone(), relay, Arc::new(AtomicBool::new(false)), stops.clone());
    let runner = Runner::start_with_services(
        move || open(&base, 1, r, g).map(|bridge| (bridge, Coarse(log))),
        TICK,
        Box::new(|_| {}),
    )?;
    assert!(runner.reconfigure_changed(ALL_KEPT, || Ok(())).ok().checked()?.is_ok());
    assert_eq!(take_stops(&stops)?, vec!["all"]);
    Ok(())
}

/// Services of a profile that count their rounds and hold the worker up when asked.
struct Held {
    rounds: Arc<AtomicU32>,
    asked: Arc<AtomicU32>,
    entered: std::sync::mpsc::Sender<()>,
    go_on: std::sync::mpsc::Receiver<()>,
}
impl ProfileServices<B> for Held {
    fn call(&mut self, _: &mut B, request: &str) -> Option<String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if request.contains("host.hold") {
            let _ = self.entered.send(());
            let _ = self.go_on.recv_timeout(Duration::from_secs(10));
        }
        Some(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#.into())
    }
    fn poll(&mut self, _: &mut B) -> Vec<String> {
        self.rounds.fetch_add(1, Ordering::SeqCst);
        Vec::new()
    }
    fn pause_network(&mut self) {}
}

/// Rounds follow the pause they were given, and a request that could not
/// start in four seconds is refused and never run afterwards.
#[test]
fn the_worker_keeps_its_pause_and_the_end_of_the_queue() -> TestResult {
    let tmp = Temp::new("worker-waits")?;
    let (hands, base) = (FakeClock::new(), tmp.0.clone());
    let (rounds, asked) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let (entered, inside) = std::sync::mpsc::channel();
    let (release, go_on) = std::sync::mpsc::channel();
    let services = Held { rounds: rounds.clone(), asked: asked.clone(), entered, go_on };
    let clock = hands.clock();
    let runner = Arc::new(Runner::start_with_services(
        move || Ok((open_by(&base, 1, Arc::new(Relay::default()), Arc::new(AtomicBool::new(false)), clock)?, services)),
        Duration::from_secs(60),
        Box::new(|_| {}),
    )?);
    let seen = |count: u32| wait_for("a round", || Ok(rounds.load(Ordering::SeqCst) == count));
    seen(1)?;
    hands.until_waiting(1);
    hands.advance(Duration::from_secs(59));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(rounds.load(Ordering::SeqCst), 1, "a round before its time");
    hands.advance(Duration::from_secs(1));
    seen(2)?;
    hands.until_waiting(1);

    let ask = |method: &str| {
        let (runner, request) = (runner.clone(), format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}"}}"#));
        std::thread::spawn(move || runner.call(&request))
    };
    let holding = ask("host.hold");
    inside.recv_timeout(Duration::from_secs(10)).checked()?;
    let late = ask("host.later");
    hands.until_waiting(2);
    hands.advance(Duration::from_millis(3999));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!late.is_finished(), "refused before its time");
    hands.advance(Duration::from_millis(1));
    assert_eq!(late.join().ok().checked()?, Err(RunnerError::Busy));
    // the one that has begun is waited for, however long it takes
    assert!(!holding.is_finished());
    release.send(()).checked()?;
    assert!(holding.join().ok().checked()?.is_ok());
    assert!(ask("host.after").join().ok().checked()?.is_ok());
    assert_eq!(asked.load(Ordering::SeqCst), 2, "the refused request was run all the same");
    Ok(())
}
