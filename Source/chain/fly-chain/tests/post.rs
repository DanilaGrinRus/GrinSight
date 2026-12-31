//! Handing the wallet's transactions to the network: what is checked
//! before one is sent, how it goes out - through Tor, to a public node's
//! API or to one node as a stem transaction, once more to be announced if
//! it does not come back, over the program's own connections only if the
//! user agreed - and how the program comes to know that nodes hold it or
//! that it is in a block. In a test build "Tor" is a straight connection
//! to nodes on this computer.
//! First without a network, on the verified state of a chain mined here;
//! then with the Grin node's own network code on the other end. Run with
//! `cargo test --features test-net`.
#[path = "../../../test-support/checked.rs"]
mod checked;
include!("../../../transport/tls_provider.rs");

use checked::{Checked, TestFailure, TestResult};

mod kit;

use fly_chain::post::{held_back, Do, Outbox, ANNOUNCE_EVERY, ASK_EVERY, FULL, MAX_SENT, RESEND_EVERY, RETRY_AFTER, SPENT, STEM_FOR};
use fly_chain::TEST_START_FILE;
use fly_chain_headers::testkit::TestChain;
use fly_chain_headers::Net;
use fly_chain_state::advance::{Check, Live, Maturity};
use fly_chain_state::testkit::Source;
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level, Posted};
use grin_core::consensus::REWARD;
use grin_core::core::hash::Hashed;
use grin_core::core::Transaction;
use grin_core::global::{self, ChainTypes};
use fly_chain::accept::{TEST_ROOTS_FILE, TEST_SOURCES_FILE};
use fly_chain::send::{Failed, TEST_NO_TOR_FILE};
use kit::{wait_for, Node, Temp, FLY};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// A fee nodes take for one input and one output, and for two of each.
const FEE: u32 = 15_000_000;
const FEE_2: u32 = 30_000_000;

/// Forty blocks of others and twenty whose rewards the tests can spend
/// (41..=60), with the verified state at the tip.
fn shared() -> TestResult<&'static (Source, Live)> {
    static SOURCE: std::sync::OnceLock<TestResult<(Source, Live)>> = std::sync::OnceLock::new();
    let shared = SOURCE.get_or_init(|| {
        let mut source = Source::thin(40);
        source.grow_paying(20);
        let live = live_at(&source)?;
        Ok((source, live))
    });
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    shared.as_ref().map_err(TestFailure::new)
}

fn live_at(source: &Source) -> TestResult<Live> {
    let mut live = Live::new(source.collect()).checked()?;
    let archive = usize::try_from(source.archive().height).checked()?;
    let start = archive.checked_add(1).checked()?;
    for block in source.blocks.get(start..).checked()? {
        let maturity = Maturity::at(block.header.height, |height| {
            source.blocks.get(usize::try_from(height).ok()?).map(|block| block.header.clone())
        });
        live.apply(block, &block.header, Check::Kept, maturity).checked()?;
    }
    Ok(live)
}

fn bytes(tx: &Transaction) -> TestResult<Vec<u8>> {
    Ok(grin_core::ser::ser_vec(tx, grin_core::ser::ProtocolVersion::local()).checked()?)
}
fn excess(tx: &Transaction) -> TestResult<[u8; 33]> {
    Ok((*tx.kernels().get(0).checked()?).excess.0)
}
fn peers() -> Vec<SocketAddr> {
    (1..=3).map(|host| SocketAddr::from(([10, 0, 0, host], 3414))).collect()
}

/// A genuine aggregate must be checked before it can stop a payment's retry.
#[test]
fn an_observed_aggregate_waits_for_verification() -> TestResult {
    use fly_chain::adapter::{Adapter, Event, OurTip, Watch};
    use grin_p2p::ChainAdapter;
    use std::sync::{atomic::AtomicUsize, mpsc};

    let (_, live) = shared()?;
    let ours = Source::spend_paid(41, FEE);
    let other = Source::spend_paid(42, FEE);
    let combined = grin_core::core::transaction::aggregate(&[ours.clone(), other]).checked()?;
    let mut outbox = Outbox::new(false);
    let (reply, job) = outbox.post(&bytes(&ours)?, Instant::now(), Some(live), true);
    assert_eq!(reply, Posted::Unknown);
    assert!(job.is_some());
    let (events, observed) = mpsc::sync_channel(1);
    let watch = Watch { kernels: outbox.watched(), ..Watch::default() };
    let adapter = Adapter::new(Net::Automated, events, Arc::new(OurTip::default()), Arc::new(AtomicUsize::new(0)), Arc::new(std::sync::Mutex::new(watch)));
    let secp = grin_util::static_secp_instance();
    let busy = secp.lock();
    let (starting, started) = mpsc::sync_channel(0);
    let worker = std::thread::spawn(move || {
        global::set_local_chain_type(ChainTypes::AutomatedTesting);
        starting.send(()).checked()?;
        adapter.transaction_received(combined, false).checked()
    });
    started.recv_timeout(Duration::from_secs(5)).checked()?;
    let premature = observed.recv_timeout(Duration::from_millis(250));
    drop(busy);
    assert!(worker.join().checked()?.checked()?);
    assert!(matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)),
        "the outbox was told of an aggregate while verification was unavailable");
    assert!(matches!(observed.recv_timeout(Duration::from_secs(5)), Ok(Event::Heard { .. })));
    Ok(())
}

/// Nothing is sent that cannot be valid on the verified chain, and the
/// wallet is told so; nothing is sent, or judged, without a verified state
/// at the tip - then the answer is "unknown", never "refused".
#[test]
fn a_transaction_is_checked_before_it_is_sent() -> TestResult {
    let (_, live) = shared()?;
    let (now, peers) = (Instant::now(), peers());
    let mut outbox = Outbox::new(false);
    let mut refused = |what: &str, bytes: &[u8]| {
        let (answer, todo) = outbox.post(bytes, now, Some(live), true);
        assert!(answer == Posted::Rejected && todo.is_none(), "{what}: {answer:?}");
        assert!(outbox.is_empty(), "{what}: nothing is kept track of");
    };
    let good = Source::spend_paid(41, FEE);
    refused("not a transaction", b"not a transaction");
    refused("nothing", b"");
    let mut longer = bytes(&good)?;
    longer.push(0);
    refused("a transaction and something after it", &longer);
    let mut bent = bytes(&good)?;
    let last = bent.len() - 1;
    (*bent.get_mut(last).checked()?) ^= 1;
    refused("a signature that does not hold", &bent);
    refused("a fee below what nodes take", &bytes(&Source::spend_paid(41, 20_000))?);
    refused("an input that is not there", &bytes(&Source::spend_paid(77, FEE))?);
    refused("amounts that do not add up", &bytes(&Source::paid_tx(&[41], &[(REWARD, 3, 41)], FEE, None))?);
    refused("locked to a later height", &bytes(&Source::paid_tx(&[41], &[(REWARD - u64::from(FEE), 3, 41)], FEE, Some(62)))?);
    // the reward of block 43 is an unspent output: no second one like it
    let twice = Source::paid_tx(&[41, 42], &[(REWARD, 1, 43), (REWARD - u64::from(FEE_2), 3, 9)], FEE_2, None);
    refused("an output that is there already", &bytes(&twice)?);

    // "unknown" when this program cannot judge
    let mut outbox = Outbox::new(false);
    for (what, live, at_tip) in [("no verified state", None, true), ("not at the tip", Some(live), false)] {
        let (answer, todo) = outbox.post(&bytes(&good)?, now, live, at_tip);
        assert!(answer == Posted::Unknown && todo.is_none() && outbox.is_empty(), "{what}: {answer:?}");
    }
    // what can be valid goes through Tor, as a stem transaction; no node
    // of the program's own is needed for that
    let locked_now = Source::paid_tx(&[42], &[(REWARD - u64::from(FEE), 3, 42)], FEE, Some(61));
    for tx in [&good, &locked_now] {
        let (answer, todo) = outbox.post(&bytes(tx)?, now, Some(live), true);
        let Some(Do::Send { key, tx: sent, fluff: false, .. }) = todo else { return Err(TestFailure::new(format_args!("unexpected next action: {todo:?}"))) };
        assert!(answer == Posted::Unknown && sent.hash() == tx.hash() && key == vec![excess(tx)?]);
    }
    assert!(outbox.waiting());
    assert!(outbox.announced().is_empty(), "nothing sent through Tor is given out over the program's own connections");
    let _ = peers;
    Ok(())
}

/// A transaction that was sent is not sent again. Through Tor: while a
/// try is under way nothing more is done; the time of the stem runs from
/// when it went; when it is up, the transaction is sent once more to be
/// announced, and so again every so often - each time starting at another
/// node. Nothing goes over the program's own connections: nobody there is
/// told of it or asked for it. Once a node handed it over - alone or
/// joined with others - it is "accepted" and nothing more is sent; in a
/// block it is no longer looked out for; taken out of the block by a turn
/// of the chain, it is again.
#[test]
fn a_sent_transaction_is_followed() -> TestResult {
    let (_, live) = shared()?;
    let (t0, peers) = (Instant::now(), peers());
    let tx = Source::spend_paid(41, FEE);
    let mut outbox = Outbox::new(false);
    let raw = bytes(&tx)?;
    let post = |outbox: &mut Outbox, at: Instant| outbox.post(&raw, at, Some(live), true);
    let (answer, todo) = post(&mut outbox, t0);
    let Some(Do::Send { key, fluff: false, turn: first, .. }) = todo else { return Err(TestFailure::new(format_args!("unexpected next action: {todo:?}"))) };
    assert_eq!(answer, Posted::Unknown);
    assert!(matches!(post(&mut outbox, t0), (Posted::Unknown, None)), "not sent twice");
    assert_eq!(outbox.watched(), vec![(excess(&tx)?, (*tx.kernels().get(0).checked()?).hash())]);
    // under way: nothing, however long
    assert!(outbox.tend(t0 + STEM_FOR * 10, &peers).is_empty());
    // it went a second later; the stem's time runs from then
    let went = t0 + Duration::from_secs(1);
    assert!(outbox.sent(&key, Ok(()), went, &peers).is_none());
    assert!(outbox.tend(went + STEM_FOR - Duration::from_millis(1), &peers).is_empty());
    let t1 = went + STEM_FOR;
    let due = outbox.tend(t1, &[]);
    let [Do::Send { fluff: true, turn: second, tx: told, .. }] = &due[..] else { return Err(TestFailure::new(format_args!("unexpected scheduled actions: {due:?}"))) };
    assert!(told.hash() == tx.hash() && *second != first, "announced, starting elsewhere");
    assert!(outbox.announced().is_empty(), "given to nobody over the program's own connections");
    assert!(outbox.tend(t1 + RESEND_EVERY * 5, &peers).is_empty(), "under way again");
    assert!(outbox.sent(&key, Ok(()), t1, &peers).is_none());
    assert!(outbox.tend(t1 + RESEND_EVERY - Duration::from_millis(1), &peers).is_empty());
    let mut turns = vec![first, *second];
    for round in 1..=3u32 {
        let at = t1 + RESEND_EVERY * round;
        let due = outbox.tend(at, &peers);
        let [Do::Send { fluff: true, turn, .. }] = &due[..] else { return Err(TestFailure::new(format_args!("unexpected scheduled actions: {due:?}"))) };
        assert!(!turns.contains(turn), "each time elsewhere");
        turns.push(*turn);
        assert!(outbox.sent(&key, Ok(()), at, &peers).is_none());
    }
    // nothing of it ever went over the program's own connections
    assert!(outbox.announced().is_empty());
    assert!(outbox.trouble().is_none());

    // a node hands it over: accepted, nothing more is sent
    let other = Source::spend_paid(42, FEE);
    assert!(!outbox.heard(&[(*other.kernels().get(0).checked()?).hash()]), "somebody else's transaction");
    assert_eq!(post(&mut outbox, t1).0, Posted::Unknown);
    assert!(outbox.heard(&[(*other.kernels().get(0).checked()?).hash(), (*tx.kernels().get(0).checked()?).hash()]), "joined with another on its way");
    assert_eq!(post(&mut outbox, t1).0, Posted::Accepted);
    assert!(outbox.tend(t1 + RESEND_EVERY * 20, &peers).is_empty(), "nothing more is sent");

    // in a block, out of it, in again
    outbox.block(61, &[excess(&other)?]);
    assert!(outbox.waiting());
    outbox.block(62, &[excess(&tx)?, excess(&other)?]);
    assert!(!outbox.is_empty(), "keep mined history for a rollback while allowing peer changes");
    assert!(!outbox.waiting() && outbox.watched().is_empty() && outbox.announced().is_empty());
    outbox.taken_back(Some(62));
    assert!(!outbox.waiting(), "the chain turned above its block");
    outbox.taken_back(Some(61));
    assert!(outbox.waiting() && outbox.watched() == vec![(excess(&tx)?, (*tx.kernels().get(0).checked()?).hash())]);
    // Inclusion consumed the earlier pool evidence. On the new branch
    // neither a block nor a fresh observation in the pool is known yet.
    assert_eq!(post(&mut outbox, t1).0, Posted::Unknown);
    assert!(t1.checked_add(RESEND_EVERY.saturating_mul(10))
        .is_some_and(|due| !outbox.tend(due, &peers).is_empty()));
    outbox.block(63, &[excess(&tx)?]);
    outbox.taken_back(None);
    assert!(outbox.is_empty(), "a turn below everything remembered: the wallet decides anew");
    assert!(matches!(post(&mut outbox, t1), (Posted::Unknown, Some(Do::Send { .. }))), "and hands it over again");

    // somebody else took its coin: forgotten, though the coin may come back
    let inputs: Vec<[u8; 33]> = Vec::<grin_core::core::transaction::CommitWrapper>::from(tx.inputs()).iter().map(|i| i.commitment().0).collect();
    outbox.spent(&[[9; 33]]);
    assert!(!outbox.is_empty(), "another coin");
    outbox.block(64, &[excess(&other)?]);
    outbox.spent(&inputs);
    assert!(outbox.is_empty() && outbox.tend(t1 + RESEND_EVERY * 40, &peers).is_empty(), "never sent again by itself");
    // its own block takes its coins too: kept for a rollback
    assert!(matches!(post(&mut outbox, t1), (Posted::Unknown, Some(Do::Send { .. }))));
    outbox.block(65, &[excess(&tx)?]);
    outbox.spent(&inputs);
    outbox.taken_back(Some(64));
    assert!(outbox.waiting());

    // seen before the stem's time: never sent again
    let mut outbox = Outbox::new(false);
    let (_, todo) = post(&mut outbox, t0);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    outbox.sent(&key, Ok(()), t0, &peers);
    assert!(outbox.heard(&[(*tx.kernels().get(0).checked()?).hash()]));
    assert!(outbox.tend(t0 + STEM_FOR * 10, &peers).is_empty() && outbox.announced().is_empty());
    // in a block before the stem's time: the same
    let mut outbox = Outbox::new(false);
    let (_, todo) = post(&mut outbox, t0);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    outbox.sent(&key, Ok(()), t0, &peers);
    outbox.block(61, &[excess(&tx)?]);
    assert!(outbox.tend(t0 + STEM_FOR * 10, &peers).is_empty());
    // an answer for a transaction it does not know changes nothing
    assert!(outbox.sent(&[[9u8; 33]], Err(Failed::tor("x")), t0, &peers).is_none());
    Ok(())
}

/// When Tor fails, the transaction does not go out from this computer's
/// address: the try is made again after a while, as what it was - a stem
/// as a stem, an announcement as an announcement - and the reason is kept
/// for the wallet to show until a try succeeds. Only if the user agreed
/// does it go over the program's own connections instead: then as a stem
/// to one of them, and from there on the way it always went that way -
/// announced to all of them when the stem's time is up, then asked for one
/// node at a time, and given to whoever asks.
#[test]
fn when_tor_fails() -> TestResult {
    let (_, live) = shared()?;
    let (t0, peers) = (Instant::now(), peers());
    let tx = Source::spend_paid(41, FEE);

    // without the user's agreement
    let mut outbox = Outbox::new(false);
    let (_, todo) = outbox.post(&bytes(&tx)?, t0, Some(live), true);
    let Some(Do::Send { key, turn: first, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(outbox.sent(&key, Err(Failed::tor("Tor did not come up")), t0, &peers).is_none(), "not over the program's own connections");
    assert_eq!(outbox.trouble(), Some("Tor did not come up"));
    assert!(outbox.tend(t0 + RETRY_AFTER - Duration::from_millis(1), &peers).is_empty());
    let due = outbox.tend(t0 + RETRY_AFTER, &peers);
    let [Do::Send { fluff: false, turn, .. }] = &due[..] else { return Err(TestFailure::new(format_args!("unexpected scheduled actions: {due:?}"))) };
    assert_ne!(*turn, first, "again, as a stem, elsewhere");
    assert!(outbox.tend(t0 + RETRY_AFTER * 10, &peers).is_empty(), "under way");
    assert_eq!(outbox.trouble(), Some("Tor did not come up"), "the reason stays until a try succeeds");
    let t1 = t0 + RETRY_AFTER;
    assert!(outbox.sent(&key, Ok(()), t1, &peers).is_none());
    assert_eq!(outbox.trouble(), None);
    // the stem's time is up; the announcement fails and is tried again as one
    let due = outbox.tend(t1 + STEM_FOR, &peers);
    assert!(matches!(&due[..], [Do::Send { fluff: true, .. }]));
    outbox.sent(&key, Err(Failed::tor("Tor did not reach the node")), t1 + STEM_FOR, &peers);
    let due = outbox.tend(t1 + STEM_FOR + RETRY_AFTER, &peers);
    assert!(matches!(&due[..], [Do::Send { fluff: true, .. }]), "{due:?}");
    assert!(outbox.announced().is_empty());
    // a transaction in a block needs no more tries, and has no trouble
    outbox.sent(&key, Err(Failed::tor("Tor did not come up")), t1 + STEM_FOR, &peers);
    outbox.block(61, &[excess(&tx)?]);
    assert_eq!(outbox.trouble(), None);
    assert!(outbox.tend(t1 + STEM_FOR * 10, &peers).is_empty());

    // with the user's agreement
    let mut outbox = Outbox::new(true);
    assert!(outbox.direct());
    let (_, todo) = outbox.post(&bytes(&tx)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    // with nobody connected it stays with Tor
    assert!(outbox.sent(&key, Err(Failed::tor("Tor did not come up")), t0, &[]).is_none());
    let due = outbox.tend(t0 + RETRY_AFTER, &peers);
    assert!(matches!(&due[..], [Do::Send { fluff: false, .. }]));
    let todo = outbox.sent(&key, Err(Failed::tor("Tor did not come up")), t0 + RETRY_AFTER, &peers);
    let Some(Do::Stem { to, tx: sent }) = todo else { return Err(TestFailure::new(format_args!("unexpected next action: {todo:?}"))) };
    assert!(peers.contains(&to) && sent.hash() == tx.hash());
    assert_eq!(outbox.trouble(), None, "it went");
    assert!(outbox.announced().is_empty(), "a stem transaction is given to nobody who asks");
    let t1 = t0 + RETRY_AFTER;
    assert!(outbox.tend(t1 + STEM_FOR - Duration::from_millis(1), &peers).is_empty());
    assert!(outbox.tend(t1 + STEM_FOR, &[]).is_empty(), "nobody to tell");
    let t2 = t1 + STEM_FOR;
    let due = outbox.tend(t2, &peers);
    assert!(matches!(&due[..], [Do::Announce { to, tx: told }] if *to == peers && told.hash() == tx.hash()), "{due:?}");
    let announced = outbox.announced();
    assert!(announced.len() == 1 && (*announced.get(0).checked()?).1.hash() == tx.hash() && (*announced.get(0).checked()?).0 == (*tx.kernels().get(0).checked()?).hash());
    assert!(outbox.tend(t2 + ASK_EVERY - Duration::from_millis(1), &peers).is_empty());
    let mut asked = Vec::new();
    for round in 1..=3u32 {
        let due = outbox.tend(t2 + ASK_EVERY * round, &peers);
        let [Do::Ask { to, kernel }] = &due[..] else { return Err(TestFailure::new(format_args!("unexpected scheduled actions: {due:?}"))) };
        assert!(*kernel == (*tx.kernels().get(0).checked()?).hash() && peers.contains(to));
        asked.push(*to);
    }
    assert!((*asked.get(0).checked()?) != (*asked.get(1).checked()?) && (*asked.get(1).checked()?) != (*asked.get(2).checked()?), "another node each time");
    // an answer from Tor arriving late changes nothing on this way
    assert!(outbox.sent(&key, Ok(()), t2, &peers).is_none());
    assert!(outbox.heard(&[(*tx.kernels().get(0).checked()?).hash()]));
    assert!(outbox.tend(t2 + ASK_EVERY * 20, &peers).is_empty());

    // with the agreement, an announcement that fails through Tor goes to all
    let mut outbox = Outbox::new(true);
    let (_, todo) = outbox.post(&bytes(&tx)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    outbox.sent(&key, Ok(()), t0, &peers);
    assert!(matches!(&outbox.tend(t0 + STEM_FOR, &peers)[..], [Do::Send { fluff: true, .. }]));
    let todo = outbox.sent(&key, Err(Failed::tor("Tor did not reach the node")), t0 + STEM_FOR, &peers);
    assert!(matches!(&todo, Some(Do::Announce { to, .. }) if *to == peers), "{todo:?}");
    assert_eq!(outbox.announced().len(), 1);
    Ok(())
}

/// An announcement can be lost: on the direct way it is made again every so
/// often, to the nodes connected then, until a node is found to hold the
/// transaction. In between nodes are asked for it.
#[test]
fn an_announcement_nobody_answers_is_made_again() -> TestResult {
    let (_, live) = shared()?;
    let (t0, later) = (Instant::now(), peers());
    let first = later.get(..1).checked()?;
    let tx = Source::spend_paid(41, FEE);
    let mut outbox = Outbox::new(true);
    let (_, todo) = outbox.post(&bytes(&tx)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(matches!(outbox.sent(&key, Err(Failed::tor("Tor did not come up")), t0, first), Some(Do::Stem { .. })));
    let told = t0 + STEM_FOR;
    assert!(matches!(&outbox.tend(told, first)[..], [Do::Announce { to, .. }] if to == first));
    let (mut again, mut asked) = (Vec::new(), 0u32);
    let mut at = told + ASK_EVERY;
    while at <= told + ANNOUNCE_EVERY * 3 {
        for action in outbox.tend(at, &later) {
            match action {
                Do::Announce { to, tx: sent } => {
                    assert!(to == later && sent.hash() == tx.hash());
                    again.push(at.duration_since(told));
                }
                Do::Ask { .. } => asked += 1,
                other => return Err(TestFailure::new(format_args!("unexpected action: {other:?}"))),
            }
        }
        at += ASK_EVERY;
    }
    assert_eq!(again, [ANNOUNCE_EVERY, ANNOUNCE_EVERY * 2, ANNOUNCE_EVERY * 3]);
    assert!(asked >= 3, "nodes are still asked in between: {asked}");
    assert!(outbox.heard(&[tx.kernels().first().checked()?.hash()]));
    assert!(outbox.tend(at + ANNOUNCE_EVERY * 2, &later).is_empty(), "a node holds it");
    Ok(())
}

/// The program keeps no list of what it sent when it is started again:
/// the wallet remembers and hands a transaction over once more. If it is
/// not in a block yet, it is new to the program: checked, and sent as a
/// stem. If it is in the chain - all its outputs are unspent there and its
/// inputs are gone - the answer is "accepted" and nothing is sent or kept
/// track of. That is said only of a transaction that holds by itself and
/// only when everything fits: a changed signature, an output that is not
/// there, an input that still is - refused, as before.
#[test]
fn a_transaction_handed_over_again_after_a_restart() -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let mut source = Source::thin(40);
    source.grow_paying(20);
    let (now, peers) = (Instant::now(), peers());
    let one = Source::spend_paid(41, FEE);
    let two = Source::paid_tx(&[42, 43], &[(REWARD, 3, 142), (REWARD - u64::from(FEE_2), 3, 143)], FEE_2, None);

    // started anew before the transactions reached a block: each is sent again
    let live = live_at(&source)?;
    let mut outbox = Outbox::new(false);
    for tx in [&one, &two] {
        let (answer, todo) = outbox.post(&bytes(tx)?, now, Some(&live), true);
        assert!(answer == Posted::Unknown && matches!(todo, Some(Do::Send { fluff: false, .. })), "{answer:?}");
    }

    // a block with both; the program is started anew after it
    source.mine_with(&[one.clone(), two.clone()]);
    let live = live_at(&source)?;
    let mut outbox = Outbox::new(false);
    for tx in [&one, &two, &one] {
        let (answer, todo) = outbox.post(&bytes(tx)?, now, Some(&live), true);
        assert!(answer == Posted::Accepted && todo.is_none(), "{answer:?} {todo:?}");
    }
    assert!(outbox.is_empty() && !outbox.waiting(), "nothing is kept track of");
    assert!(outbox.tend(now + STEM_FOR * 2, &peers).is_empty(), "and nothing is sent later");
    // without a verified state at the tip nothing is said
    let (answer, _) = outbox.post(&bytes(&one)?, now, Some(&live), false);
    assert_eq!(answer, Posted::Unknown);
    let (answer, _) = outbox.post(&bytes(&one)?, now, None, true);
    assert_eq!(answer, Posted::Unknown);

    let mut refused = |what: &str, bytes: &[u8]| {
        let (answer, todo) = outbox.post(bytes, now, Some(&live), true);
        assert!(answer == Posted::Rejected && todo.is_none() && outbox.is_empty(), "{what}: {answer:?}");
    };
    // the same transaction with a signature that does not hold
    let mut bent = bytes(&one)?;
    let last = bent.len() - 1;
    (*bent.get_mut(last).checked()?) ^= 1;
    refused("in the chain, but not this transaction", &bent);
    // its inputs are gone and its output is not there: another
    // transaction took them
    refused("the inputs were spent by another transaction", &bytes(&Source::spend_paid(41, FEE + 1_000))?);
    // one of its two outputs is in the chain, the other is not
    let half = Source::paid_tx(&[42, 43], &[(REWARD, 3, 142), (REWARD - u64::from(FEE_2), 3, 999)], FEE_2, None);
    refused("only one of its outputs is there", &bytes(&half)?);
    // all its outputs are there and an input is unspent as well
    let again = Source::paid_tx(&[44], &[(REWARD - u64::from(FEE), 3, 41)], FEE, None);
    assert!(live.unspent(&again.outputs().first().checked()?.commitment().0).is_some(), "the output of the first transaction");
    refused("an output that is there, with an input that is too", &bytes(&again)?);
    Ok(())
}

/// Only so many transactions are kept track of. When there is no room, one
/// that is in a block makes way for a new one - the one longest in a block
/// first; if none is in a block, the new one is not sent.
#[test]
fn room_is_made_by_what_is_in_a_block() -> TestResult {
    let (_, live) = shared()?;
    let now = Instant::now();
    let txs: Vec<Transaction> = (41..=41 + MAX_SENT as u64 + 1).map(|height| Source::spend_paid(height, FEE)).collect();
    let mut outbox = Outbox::new(false);
    for tx in txs.get(..MAX_SENT).checked()? {
        assert!(matches!(outbox.post(&bytes(tx)?, now, Some(live), true), (Posted::Unknown, Some(Do::Send { fluff: false, .. }))));
    }
    let (one_more, another) = (txs.get(MAX_SENT).checked()?, txs.get(MAX_SENT + 1).checked()?);
    assert!(matches!(outbox.post(&bytes(one_more)?, now, Some(live), true), (Posted::Unknown, None)), "no room");
    assert_eq!(outbox.watched().len(), MAX_SENT);
    outbox.block(70, &[excess(txs.get(5).checked()?)?]);
    outbox.block(65, &[excess(txs.get(3).checked()?)?]);
    assert!(matches!(outbox.post(&bytes(one_more)?, now, Some(live), true), (Posted::Unknown, Some(Do::Send { fluff: false, .. }))));
    // the one that made way is not known any more: its inputs are in the
    // state this test stands on, so it would be sent anew - the one longest in a block
    assert!(matches!(outbox.post(&bytes(txs.get(5).checked()?)?, now, Some(live), true), (Posted::Accepted, None)), "the newer block stays");
    assert!(matches!(outbox.post(&bytes(another)?, now, Some(live), true), (Posted::Unknown, Some(Do::Send { fluff: false, .. }))));
    assert!(matches!(outbox.post(&bytes(txs.get(5).checked()?)?, now, Some(live), true), (Posted::Unknown, None)), "it made way, and there is no room for it now");
    Ok(())
}

/// A transaction whose input another one spent cannot be mined: it is not
/// handed to the sending thread, with the reason said, and when there is no
/// room it makes way. A box full of payments that can still be mined turns
/// a new one away and says so.
#[test]
fn room_is_made_by_what_can_no_longer_be_mined() -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let mut source = Source::thin(40);
    source.grow_paying(20);
    let live = live_at(&source)?;
    let now = Instant::now();
    let txs: Vec<Transaction> = (41..=41 + MAX_SENT as u64).map(|height| Source::spend_paid(height, FEE)).collect();
    let mut outbox = Outbox::new(false);
    for tx in txs.get(..MAX_SENT).checked()? {
        assert!(matches!(outbox.post(&bytes(tx)?, now, Some(&live), true), (Posted::Unknown, Some(Do::Send { .. }))));
    }
    assert_eq!(outbox.trouble(), None);
    let one_more = txs.get(MAX_SENT).checked()?;
    assert!(matches!(outbox.post(&bytes(one_more)?, now, Some(&live), true), (Posted::Unknown, None)));
    assert_eq!(outbox.trouble(), Some(FULL));
    assert!(!outbox.tor_trouble(), "Tor is not to blame");

    // another device spends the coin of the fourth, and the fifth is mined
    let (dead, mined) = (txs.get(3).checked()?, txs.get(4).checked()?);
    assert_eq!(held_back(dead, Some(&live)), None);
    source.mine_with(&[Source::spend_paid(44, FEE + 1_000), mined.clone()]);
    let before = live;
    let live = live_at(&source)?;
    assert_eq!(held_back(dead, Some(&live)), Some(SPENT));
    assert_eq!(held_back(mined, Some(&live)), Some(fly_chain::send::HELD), "its own block took its input");
    assert_eq!(held_back(one_more, None), Some(fly_chain::send::HELD));

    assert!(matches!(outbox.post(&bytes(one_more)?, now, Some(&live), true), (Posted::Unknown, Some(Do::Send { .. }))));
    assert_eq!(outbox.trouble(), None);
    let watched: Vec<_> = outbox.watched().into_iter().map(|(excess, _)| excess).collect();
    assert!(watched.len() == MAX_SENT && watched.contains(&excess(one_more)?));
    assert!(!watched.contains(&excess(dead)?), "the one that cannot be mined made way");
    assert!(watched.contains(&excess(mined)?), "one that is in the chain did not");

    // after a gap in the blocks the coins are looked at once, not the kernels
    let mut outbox = Outbox::new(false);
    let waits = txs.first().checked()?;
    for tx in [dead, mined, waits] {
        assert!(matches!(outbox.post(&bytes(tx)?, now, Some(&before), true), (Posted::Unknown, Some(Do::Send { .. }))));
    }
    outbox.settle(&live);
    assert_eq!(outbox.watched().len(), 3, "without a gap the blocks say it");
    outbox.taken_back(None);
    outbox.settle(&live);
    let watched: Vec<_> = outbox.watched().into_iter().map(|(excess, _)| excess).collect();
    assert_eq!(watched, vec![excess(mined)?, excess(waits)?], "the one whose coin was taken is forgotten");
    Ok(())
}

/// A payment held back by the program itself does not hide that Tor keeps
/// another one back: only of that is the owner asked.
#[test]
fn a_held_payment_does_not_hide_the_trouble_with_tor() -> TestResult {
    let (_, live) = shared()?;
    let now = Instant::now();
    let (waiting, held) = (Source::spend_paid(41, FEE), Source::spend_paid(42, FEE));
    let mut outbox = Outbox::new(false);
    for tx in [&waiting, &held] {
        assert!(matches!(outbox.post(&bytes(tx)?, now, Some(live), true), (Posted::Unknown, Some(Do::Send { .. }))));
    }
    outbox.sent(&[excess(&waiting)?], Err(Failed::tor("Tor did not come up")), now, &[]);
    outbox.sent(&[excess(&held)?], Err(Failed::held(SPENT)), now, &[]);
    assert!(outbox.tor_trouble());
    assert_eq!(outbox.trouble(), Some("Tor did not come up"));
    let kernels: Vec<_> = waiting.kernels().iter().map(|kernel| kernel.hash()).collect();
    assert!(outbox.heard(&kernels));
    outbox.sent(&[excess(&held)?], Err(Failed::held(SPENT)), now, &[]);
    assert!(!outbox.tor_trouble());
    assert_eq!(outbox.trouble(), Some(SPENT));
    Ok(())
}

fn chain_with_funds() -> Arc<RwLock<Source>> {
    let mut source = Source::thin(40);
    source.grow_paying(6);
    Arc::new(RwLock::new(source))
}

/// How the program is started.
#[derive(Clone, Copy, Default)]
struct Start {
    /// The user agreed to the direct way.
    direct: bool,
    /// "Tor" does not come up.
    no_tor: bool,
    /// The user switched Tor off.
    tor_off: bool,
    /// How many of the public nodes given, the last ones, are the user's
    /// own rather than listed.
    own: usize,
}

fn program(tag: &str, source: &Arc<RwLock<Source>>, nodes: &[&Node], public: &[&Public], start: Start) -> TestResult<(Temp, PipeChain)> {
    let addrs: Vec<SocketAddr> = nodes.iter().map(|node| node.addr).collect();
    program_at(tag, source, &addrs, public, start)
}

fn program_at(tag: &str, source: &Arc<RwLock<Source>>, nodes: &[SocketAddr], public: &[&Public], start: Start) -> TestResult<(Temp, PipeChain)> {
    let t = Temp::new(tag)?;
    let record = TestChain::from_headers(source.read().checked()?.headers()).record(14);
    std::fs::write(t.0.join(TEST_START_FILE), record).checked()?;
    let listed_count = public.len().checked_sub(start.own).checked()?;
    let (public, own) = public.split_at_checked(listed_count).checked()?;
    if !own.is_empty() {
        let mine: String = own.iter().map(|p| format!("https://localhost:{}\n", p.port)).collect();
        std::fs::write(t.0.join(fly_chain::accept::OWN_NODES_FILE), mine).checked()?;
        std::fs::write(t.0.join(TEST_ROOTS_FILE), include_bytes!("../../tips/tests/certs/ca.pem")).checked()?;
    }
    if !public.is_empty() {
        let listed: String = public.iter().enumerate().map(|(i, p)| format!("https://localhost:{} Operator-{i} {}\n", p.port, i.saturating_add(1))).collect();
        std::fs::write(t.0.join(TEST_SOURCES_FILE), listed).checked()?;
        std::fs::write(t.0.join(TEST_ROOTS_FILE), include_bytes!("../../tips/tests/certs/ca.pem")).checked()?;
    }
    if start.no_tor {
        std::fs::write(t.0.join(TEST_NO_TOR_FILE), b"").checked()?;
    }
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_string(),
        peers: nodes.iter().map(|node| node.to_string()).collect(),
        start_timeout_secs: 30,
        direct_post: start.direct,
        tor_off: start.tor_off,
        tor_bridges: String::new(), sync_over_tor: false, own_point_digest: None,
    };
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    Ok((t, chain))
}

/// A public node of the test: takes `push_transaction` over TLS and keeps
/// what it was given, or answers that it will not take it.
struct Public {
    port: u16,
    /// The transactions and whether each was to be announced at once.
    pushed: Arc<Mutex<Vec<(Transaction, bool)>>>,
    refuse: Arc<std::sync::atomic::AtomicBool>,
}

impl Public {
    fn start() -> TestResult<Public> {
        Self::before_push_reply(|| {})
    }

    fn before_push_reply(before_reply: impl Fn() + Send + 'static) -> TestResult<Public> {
        let chain = vec![CertificateDer::from_pem_slice(include_bytes!("../../tips/tests/certs/localhost.pem")).checked()?];
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("../../tips/tests/certs/localhost.key")).checked()?;
        let config = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(tls_provider()))
                .with_safe_default_protocol_versions()
                .checked()?
                .with_no_client_auth()
                .with_single_cert(chain, key)
                .checked()?,
        );
        let listener = TcpListener::bind("127.0.0.1:0").checked()?;
        let public = Public {
            port: listener.local_addr().checked()?.port(),
            pushed: Arc::new(Mutex::new(Vec::new())),
            refuse: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let (pushed, refuse) = (public.pushed.clone(), public.refuse.clone());
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(socket) = socket else { continue };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(connection) = ServerConnection::new(config.clone()) else { continue };
                let mut tls = StreamOwned::new(connection, socket);
                let mut asked = Vec::new();
                let mut chunk = [0u8; 4096];
                // the head, then as many bytes as it says
                let body = loop {
                    match tls.read(&mut chunk) {
                        Ok(0) | Err(_) => break None,
                        Ok(n) => match chunk.get(..n) {
                            Some(bytes) => asked.extend_from_slice(bytes),
                            None => break None,
                        },
                    }
                    let Some(end) = asked.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let Some(header) = asked.get(..end) else { break None };
                    let head = String::from_utf8_lossy(header).to_lowercase();
                    let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length: ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                    let Some(start) = end.checked_add(4) else { break None };
                    let Some(end) = start.checked_add(len) else { break None };
                    if let Some(body) = asked.get(start..end) {
                        break Some(body.to_vec());
                    }
                };
                let Some(body) = body else { continue };
                let Ok(call) = serde_json::from_slice::<serde_json::Value>(&body) else { continue };
                if call.get("method").and_then(serde_json::Value::as_str) == Some("push_transaction") {
                    before_reply();
                }
                let answer = if call.get("method").and_then(serde_json::Value::as_str) == Some("push_transaction") && !refuse.load(std::sync::atomic::Ordering::SeqCst) {
                    let Some(params) = call.get("params") else { continue };
                    let Some(tx) = params.get(0) else { continue };
                    let Ok(tx) = serde_json::from_value::<Transaction>(tx.clone()) else { continue };
                    let Some(fluff) = params.get(1).and_then(serde_json::Value::as_bool) else { continue };
                    let Ok(mut pushed) = pushed.lock() else { return };
                    pushed.push((tx, fluff));
                    r#"{"id":1,"jsonrpc":"2.0","result":{"Ok":null}}"#.to_string()
                } else {
                    r#"{"id":1,"jsonrpc":"2.0","result":{"Err":{"Internal":"not now"}}}"#.to_string()
                };
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{answer}", answer.len());
                let _ = tls.write_all(reply.as_bytes());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
        Ok(public)
    }
    fn count(&self) -> TestResult<usize> {
        Ok(self.pushed.lock().checked()?.len())
    }
}

/// Through "Tor" to the nodes of the network, when no public node is
/// listed: the transaction goes to one node only, as a stem transaction,
/// over a connection of its own, and only once. When another node passes
/// it on (as the network does once a stem transaction has been announced),
/// the wallet is told "accepted", and no node was asked anything. In a
/// block it stays "accepted". What cannot be valid reaches no node.
#[test]
fn a_payment_goes_out_as_a_stem_and_is_known_when_the_network_has_it() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let (_t, mut chain) = program("stem", &source, &[&a, &b], &[], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);

    assert_eq!(chain.post(b"not a transaction"), Posted::Rejected);
    assert_eq!(chain.post(&bytes(&Source::spend_paid(77, FEE))?), Posted::Rejected, "an input that is not there");
    let tx = Source::spend_paid(41, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown, "no node says whether it took it");
    wait_for("the stem", || Ok(a.stems()? + b.stems()? == 1))?;
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((a.stems()? + b.stems()?, a.pooled()? + b.pooled()?), (1, 0), "one node, once, and nothing else reached any node");
    let (stem, other) = if a.stems()? == 1 { (&a, &b) } else { (&b, &a) };
    assert_eq!((*stem.served.stems.lock().checked()?.get(0).checked()?).hash(), tx.hash());

    // the network has it: the other node passes it on
    other.relay(&tx)?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    assert_eq!(a.served.txs_asked.load(std::sync::atomic::Ordering::Relaxed) + b.served.txs_asked.load(std::sync::atomic::Ordering::Relaxed), 0, "nobody was asked for it");
    // long after the stem's time: it was seen, so nothing more is sent
    std::thread::sleep(STEM_FOR + Duration::from_secs(1));
    assert_eq!((stem.pooled()?, a.stems()? + b.stems()?), (0, 1));

    // in a block
    let headers = {
        let mut source = source.write().checked()?;
        source.mine_with(std::slice::from_ref(&tx));
        source.headers()
    };
    for node in [&a, &b] {
        node.set(&headers)?;
        node.announce()?;
    }
    wait_for("the block", || Ok(chain.status().is_some_and(|s| s.tip.is_some_and(|tip| tip.height == 47))))?;
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Accepted);
    Ok(())
}

/// A stem that does not come back from the network is sent through "Tor"
/// once more when its time is up - not before - to another node, and so
/// again every so often. Nothing about it goes over the program's own
/// connections: no node there is told of it or asked for it. When a node
/// hands it back, the wallet is told "accepted".
#[test]
fn a_stem_that_does_not_come_back_is_sent_again() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let (_t, mut chain) = program("embargo", &source, &[&a, &b], &[], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);

    let tx = Source::spend_paid(42, FEE);
    let began = Instant::now();
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem", || Ok(a.stems()? + b.stems()? == 1))?;
    let first_to_a = a.stems()? == 1;
    while began.elapsed() + Duration::from_millis(600) < STEM_FOR {
        assert_eq!(a.stems()? + b.stems()?, 1, "not again before the stem's time");
        assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
        std::thread::sleep(Duration::from_millis(200));
    }
    wait_for("the second try", || Ok(a.stems()? + b.stems()? == 2))?;
    assert!(began.elapsed() >= STEM_FOR);
    assert_eq!((a.stems()?, b.stems()?), (1, 1), "the other node this time (first to a: {first_to_a})");
    wait_for("and again", || Ok(a.stems()? + b.stems()? >= 3))?;
    let asked = a.served.txs_asked.load(std::sync::atomic::Ordering::Relaxed) + b.served.txs_asked.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!((a.pooled()? + b.pooled()?, asked), (0, 0), "nothing over the program's own connections");
    a.relay(&tx)?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    let sent = a.stems()? + b.stems()?;
    std::thread::sleep(post_resend() * 2);
    assert_eq!(a.stems()? + b.stems()?, sent, "nothing more once a node handed it back");
    Ok(())
}

fn post_resend() -> Duration {
    fly_chain::post::RESEND_EVERY.saturating_add(Duration::from_millis(500))
}

/// Keep a real Tor API attempt in flight while the selected branch changes
/// below the archive. The fixture signs a spend from the common prefix.
#[test]
fn failed_attempt_during_reorg_waits_for_the_new_archive() -> TestResult {
    use std::sync::{atomic::Ordering, mpsc};

    let mut source = Source::thin(16);
    source.grow_paying(4);
    source.grow(24);
    let source = Arc::new(RwLock::new(source));
    let peer = Node::with_state(&source)?;
    let (entered, request) = mpsc::sync_channel(1);
    let (release, hold) = mpsc::sync_channel(1);
    let public = Public::before_push_reply(move || {
        let _ = entered.try_send(());
        let _ = hold.recv_timeout(fly_chain::send::CALL_WITHIN);
    })?;
    public.refuse.store(true, Ordering::SeqCst);
    let (_dir, mut chain) = program("reorg-fallback", &source, &[&peer], &[&public], Start::default())?;
    // One previously announced payment can already be requested by kernel.
    let announced = Source::spend_paid(18, FEE);
    let kernel = announced.kernels().first().checked()?.hash();
    let request_announced = || -> TestResult {
        let links = peer.peers.lock().checked()?;
        links.iter().find(|link| link.is_connected()).checked()?.send_tx_request(kernel).checked()?;
        Ok(())
    };
    assert!(chain.set_tor(true));
    assert_eq!(chain.post_direct(&bytes(&announced)?), Posted::Unknown);
    wait_for("the direct announcement", || Ok(peer.pooled()? == 1))?;
    assert!(chain.set_tor(false));
    let tx = bytes(&Source::spend_paid(17, FEE))?;
    peer.served.limit.store(0, Ordering::Relaxed);
    let headers = {
        let mut source = source.write().checked()?;
        source.branch(18, 30);
        source.headers()
    };
    assert_eq!(chain.post(&tx), Posted::Unknown);
    request.recv_timeout(Duration::from_secs(10)).checked()?;
    peer.set(&headers)?;
    peer.announce()?;
    wait_for("the replacement archive to be pending", || Ok(chain.status().is_some_and(|s| s.level == Level::Unknown)))?;
    request_announced()?;
    assert!(chain.set_tor(true));
    assert_eq!(chain.post_direct(&tx), Posted::Unknown);
    release.send(()).checked()?;
    wait_for("the Tor result while delivery is paused", || Ok(chain.problem().is_some_and(|why| why.contains("Tor did not come up"))))?;
    assert!(chain.set_tor(false), "only the per-transaction fallback remains");
    std::thread::sleep(RETRY_AFTER + Duration::from_millis(100));
    assert_eq!((peer.stems()?, peer.pooled()?, public.count()?), (1, 1, 0), "no stem, API delivery or reply to a peer during reorg");
    peer.served.limit.store(usize::MAX, Ordering::Relaxed);
    wait_for("one deferred direct stem", || Ok(peer.stems()? == 2))?;
    assert_eq!(bytes(peer.served.stems.lock().checked()?.last().checked()?)?, tx);
    request_announced()?;
    wait_for("peer requests answered again", || Ok(
        peer.served.pool.lock().checked()?.iter().filter(|held| held.hash() == announced.hash()).count() == 2
    ))?;
    assert!(request.try_recv().is_err(), "the failed attempt was not retried through the API");
    Ok(())
}

#[test]
fn paused_outbox_keeps_results_and_uses_current_route_permission() -> TestResult {
    let (_, live) = shared()?;
    let (now, peers) = (Instant::now(), peers());
    let mut outbox = Outbox::new(false);
    let granted_tx = bytes(&Source::spend_paid(42, FEE))?;
    let mut keys = Vec::new();
    for tx in [bytes(&Source::spend_paid(41, FEE))?, granted_tx.clone(), bytes(&Source::spend_paid(43, FEE))?] {
        let (_, action) = outbox.post(&tx, now, Some(live), true);
        let Some(Do::Send { key, .. }) = action else { return Err(TestFailure::new("expected Tor stem")); };
        keys.push(key);
    }
    let [failed, granted, success] = keys.as_slice() else { return Err(TestFailure::new("expected three jobs")); };
    let fail = || Err(Failed::tor("Tor unavailable"));
    assert!(outbox.sent(failed, fail(), now, &peers).is_none());
    outbox.set_delivery_ready(false);
    assert!(outbox.tor_switched(true, now, &peers).is_empty());
    assert!(matches!(outbox.agree_direct(&granted_tx, now, &peers), (true, None)));
    assert!(outbox.sent(granted, fail(), now, &peers).is_none());
    assert!(outbox.sent(success, Ok(()), now, &peers).is_none());
    assert!(outbox.tor_switched(false, now, &peers).is_empty());
    assert!(outbox.tend(now, &peers).is_empty());
    assert!(outbox.announced().is_empty());
    outbox.set_delivery_ready(true);
    let due = outbox.tend(now, &peers);
    assert!(matches!(due.as_slice(), [Do::Stem { tx, .. }] if excess(tx)? == *granted.first().checked()?));
    assert!(outbox.tend(now, &peers).is_empty(), "deferred stem goes only once");
    let due = outbox.tend(now + RETRY_AFTER, &peers);
    assert!(matches!(due.as_slice(), [Do::Send { key, fluff: false, .. }] if key == failed));
    let due = outbox.tend(now + STEM_FOR, &peers);
    assert!(due.iter().any(|action| matches!(action, Do::Send { key, fluff: true, .. } if key == success)));
    assert_eq!(outbox.announced().len(), 1);
    outbox.set_delivery_ready(false);
    assert!(outbox.announced().is_empty(), "announced payloads also wait for the basis");
    Ok(())
}

/// A transaction that gets into a block before any node handed it over is
/// "accepted" because of the block alone, and is not sent again. When the
/// chain turns onto a branch that does not have it, it is in no block any
/// more: it is sent through "Tor" once more, so that it can get into a
/// block of the chain there is now.
#[test]
fn a_transaction_that_falls_out_of_the_chain_is_sent_again() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let (_t, mut chain) = program("turn", &source, &[&a, &b], &[], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let tell = |source: &Arc<RwLock<Source>>| -> TestResult {
        let headers = source.read().checked()?.headers();
        for node in [&a, &b] {
            node.set(&headers)?;
            node.announce()?;
        }
        Ok(())
    };

    let tx = Source::spend_paid(43, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem", || Ok(a.stems()? + b.stems()? == 1))?;
    source.write().checked()?.mine_with(std::slice::from_ref(&tx));
    tell(&source)?;
    wait_for("the block", || Ok(chain.status().is_some_and(|s| s.tip.is_some_and(|tip| tip.height == 47))))?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    std::thread::sleep(STEM_FOR + Duration::from_millis(1500));
    assert_eq!((a.stems()? + b.stems()?, a.pooled()? + b.pooled()?), (1, 0), "what is in a block is not sent again");

    // another branch from 46 on, three blocks long, without the transaction
    source.write().checked()?.branch(46, 3);
    tell(&source)?;
    wait_for("the other branch", || Ok(chain.status().is_some_and(|s| s.tip.is_some_and(|tip| tip.height == 49))))?;
    wait_for("the transaction sent again", || Ok(a.stems()? + b.stems()? >= 2))?;
    assert_eq!(a.pooled()? + b.pooled()?, 0);
    a.relay(&tx)?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    Ok(())
}

/// With public nodes listed, the transaction goes to one of them by its
/// API, as a stem; no node of the network gets it from this program. When
/// the stem's time is up it goes once more, to another public node, to be
/// announced at once. A public node that will not take it is passed by for
/// the next one; when no public node takes it, a node of the network gets
/// it as a stem. What arrives is the very transaction the wallet handed
/// over.
#[test]
fn public_nodes_take_it_by_their_api() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let (one, two) = (Public::start()?, Public::start()?);
    let (_t, mut chain) = program("api", &source, &[&a, &b], &[&one, &two], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);

    let tx = Source::spend_paid(44, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the push", || Ok(one.count()? + two.count()? == 1))?;
    let (first, second) = if one.count()? == 1 { (&one, &two) } else { (&two, &one) };
    let (given, fluff) = (*first.pushed.lock().checked()?.get(0).checked()?).clone();
    assert!(given.hash() == tx.hash() && bytes(&given)? == bytes(&tx)? && !fluff, "the very transaction, as a stem");
    wait_for("the announcement", || Ok(second.count()? == 1))?;
    assert!((*second.pushed.lock().checked()?.get(0).checked()?).1, "to be announced, by the other public node");
    assert_eq!((a.stems()? + b.stems()?, a.pooled()? + b.pooled()?), (0, 0), "no node of the network got it");

    // both refuse: the next goes to a node of the network
    one.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    two.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    let other = Source::spend_paid(45, FEE);
    assert_eq!(chain.post(&bytes(&other)?), Posted::Unknown);
    wait_for("the stem to a node", || Ok(a.stems()? + b.stems()? == 1))?;
    assert_eq!(one.count()? + two.count()?, 2, "neither took it");
    Ok(())
}

/// When "Tor" does not come up, nothing goes out from this computer's
/// address and the wallet is told why. With the user's agreement the
/// transaction goes over the program's own connections instead.
#[test]
fn without_tor() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let public = Public::start()?;
    let (_t, mut chain) = program("no-tor", &source, &[&a, &b], &[&public], Start { no_tor: true, ..Start::default() })?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let tx = Source::spend_paid(41, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the reason", || Ok({
        chain.problem().is_some_and(|text| {
            text.starts_with("a transaction is not sent: Tor did not come up; tried again, never from this computer's address without your agreement; headers verified")
        })
    }))?;
    std::thread::sleep(fly_chain::post::RETRY_AFTER * 3);
    assert_eq!((a.stems()? + b.stems()?, a.pooled()? + b.pooled()?, public.count()?), (0, 0, 0), "nothing went anywhere");
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    drop(chain);

    // with the agreement
    let (_t, mut chain) = program("no-tor-agreed", &source, &[&a, &b], &[&public], Start { no_tor: true, direct: true, ..Start::default() })?;
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem over the program's own connection", || Ok(a.stems()? + b.stems()? == 1))?;
    assert_eq!(public.count()?, 0);
    // announced to all when the stem's time is up, as before
    wait_for("the announcement", || Ok(a.pooled()? == 1 && b.pooled()? == 1))?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    let text = chain.problem().unwrap_or_default();
    assert!(!text.contains("is not sent"), "{text}");
    Ok(())
}

/// K192: the owner's agreement to the direct way for one transaction. Given
/// while a try through Tor is under way, it changes nothing until that try
/// fails - and a transaction Tor does send is not sent directly as well.
/// Given after a try has failed, the transaction goes over the program's
/// own connections at once. It is for that transaction only, and for no
/// transaction this program does not keep track of.
#[test]
fn the_agreement_to_the_direct_way_for_one() -> TestResult {
    let (_, live) = shared()?;
    let (t0, peers) = (Instant::now(), peers());
    let (first, second) = (Source::spend_paid(41, FEE), Source::spend_paid(42, FEE));
    let fail = || Err(Failed::tor("Tor did not come up"));

    // a transaction never handed over is not agreed to
    let mut outbox = Outbox::new(false);
    assert!(matches!(outbox.agree_direct(&bytes(&first)?, t0, &peers), (false, None)));
    assert!(matches!(outbox.agree_direct(b"not a transaction", t0, &peers), (false, None)));

    // agreed to while the try is under way: nothing yet; Tor sends it - never directly
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(matches!(outbox.agree_direct(&bytes(&first)?, t0, &peers), (true, None)));
    assert!(outbox.sent(&key, Ok(()), t0, &peers).is_none());
    assert!(matches!(outbox.agree_direct(&bytes(&first)?, t0, &peers), (true, None)), "Tor has sent it");
    assert!(!outbox.direct(), "the agreement is not for everything");

    // agreed to while the try is under way, and the try fails: directly then
    let mut outbox = Outbox::new(false);
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    let (_, todo) = outbox.post(&bytes(&second)?, t0, Some(live), true);
    let Some(Do::Send { key: other, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(matches!(outbox.agree_direct(&bytes(&first)?, t0, &peers), (true, None)));
    let todo = outbox.sent(&key, fail(), t0, &peers);
    let Some(Do::Stem { to, tx: sent }) = todo else { return Err(TestFailure::new(format_args!("unexpected next action: {todo:?}"))) };
    assert!(peers.contains(&to) && sent.hash() == first.hash());
    // the other one was not agreed to: it waits for Tor, and that is said
    assert!(outbox.sent(&other, fail(), t0, &peers).is_none());
    assert_eq!(outbox.trouble(), Some("Tor did not come up"));
    let due = outbox.tend(t0 + RETRY_AFTER, &peers);
    assert!(matches!(&due[..], [Do::Send { key, .. }] if *key == other), "{due:?}");

    // agreed to after the try failed: directly at once; nothing waits any more
    let mut outbox = Outbox::new(false);
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(outbox.sent(&key, fail(), t0, &peers).is_none());
    assert_eq!(outbox.trouble(), Some("Tor did not come up"));
    // with nobody connected it cannot go; the agreement is kept for the next failure
    assert!(matches!(outbox.agree_direct(&bytes(&first)?, t0, &[]), (true, None)));
    assert_eq!(outbox.trouble(), Some("Tor did not come up"));
    let (known, todo) = outbox.agree_direct(&bytes(&first)?, t0, &peers);
    let Some(Do::Stem { tx: sent, .. }) = todo else { return Err(TestFailure::new(format_args!("unexpected next action: {todo:?}"))) };
    assert!(known && sent.hash() == first.hash());
    assert_eq!(outbox.trouble(), None, "it went");
    assert!(outbox.tend(t0 + RETRY_AFTER, &peers).is_empty(), "not through Tor again");
    Ok(())
}

/// A4.13: a stem that went out directly while Tor was off, and that nobody
/// handed back, is not left with no one once Tor is on again and the direct
/// way is not agreed to: when the stem's time is up it is sent through Tor
/// to be announced. Nothing more goes out directly.
#[test]
fn a_direct_stem_is_followed_up_through_tor_once_tor_is_back() -> TestResult {
    let (_, live) = shared()?;
    let (t0, peers) = (Instant::now(), peers());
    let first = Source::spend_paid(41, FEE);
    let mut outbox = Outbox::with_tor(false, true);
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(matches!(outbox.sent(&key, Err(Failed::tor("Tor is off")), t0, &peers), Some(Do::Stem { .. })));
    assert!(outbox.tor_switched(false, t0, &peers).is_empty());
    assert!(!outbox.direct());
    let expired = t0.checked_add(STEM_FOR).unwrap_or(t0);
    assert!(outbox.tend(expired - Duration::from_millis(1), &peers).is_empty(), "the stem's time is not up");
    let due = outbox.tend(expired, &[]);
    assert!(matches!(&due[..], [Do::Send { key: again, fluff: true, .. }] if *again == key), "{due:?}");
    assert!(outbox.announced().is_empty());
    assert!(outbox.tend(expired, &peers).is_empty(), "the try is under way");
    assert!(outbox.sent(&key, Ok(()), expired, &peers).is_none());
    assert!(outbox.announced().is_empty());
    Ok(())
}

/// K193: the owner's Tor switch, turned while transactions are kept track
/// of. Off: what a try through Tor has failed for goes over the program's
/// own connections at once, what a try is under way for goes when that
/// try ends, and a new one goes that way too. Back on: the direct way is
/// open only where it was agreed to; what went out directly stays so, and
/// what has not gone out is tried through Tor again.
#[test]
fn the_tor_switch_turned_while_transactions_wait() -> TestResult {
    let (_, live) = shared()?;
    let (t0, peers) = (Instant::now(), peers());
    let (first, second, third) = (Source::spend_paid(41, FEE), Source::spend_paid(42, FEE), Source::spend_paid(43, FEE));
    let fail = || Err(Failed::tor("Tor did not come up"));

    let mut outbox = Outbox::new(false);
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key: a, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    let (_, todo) = outbox.post(&bytes(&second)?, t0, Some(live), true);
    let Some(Do::Send { key: b, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    // the first has failed, the second is under way
    assert!(outbox.sent(&a, fail(), t0, &peers).is_none());
    assert!(!outbox.direct());
    let due = outbox.tor_switched(true, t0, &peers);
    assert!(matches!(&due[..], [Do::Stem { tx, .. }] if tx.hash() == first.hash()), "{due:?}");
    assert!(outbox.direct());
    assert_eq!(outbox.trouble(), None, "nothing waits for a Tor that failed");
    let todo = outbox.sent(&b, fail(), t0, &peers);
    assert!(matches!(&todo, Some(Do::Stem { tx, .. }) if tx.hash() == second.hash()), "{todo:?}");
    // turned again with nothing waiting: nothing to do
    assert!(outbox.tor_switched(true, t0, &peers).is_empty());

    // back on: a new one waits for Tor again, and is not sent directly when Tor fails
    assert!(outbox.tor_switched(false, t0, &peers).is_empty());
    assert!(!outbox.direct());
    let (_, todo) = outbox.post(&bytes(&third)?, t0, Some(live), true);
    let Some(Do::Send { key: c, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(outbox.sent(&c, fail(), t0, &peers).is_none());
    assert_eq!(outbox.trouble(), Some("Tor did not come up"));
    let due = outbox.tend(t0 + RETRY_AFTER, &peers);
    assert!(matches!(&due[..], [Do::Send { key, .. }] if *key == c), "only the one that has not gone out: {due:?}");

    // Old direct routing describes what went out while Tor was off.
    // An automatic follow-up needs current permission to go directly:
    // without it the two stems whose time is up go through Tor.
    let expired = t0.checked_add(STEM_FOR).unwrap_or(t0);
    let due = outbox.tend(expired, &peers);
    assert!(
        matches!(&due[..], [Do::Send { key: x, fluff: true, .. }, Do::Send { key: y, fluff: true, .. }] if *x == a && *y == b),
        "Tor is on and neither has direct permission: {due:?}"
    );
    assert!(outbox.announced().is_empty());
    assert!(matches!(outbox.agree_direct(&bytes(&first)?, expired, &peers), (true, None)));
    let todo = outbox.sent(&a, fail(), expired, &peers);
    assert!(matches!(&todo, Some(Do::Announce { tx, .. }) if tx.hash() == first.hash()), "{todo:?}");

    // While Tor is off both can go out. Turning it on afterwards also
    // withdraws the entries from which the node answers direct requests.
    assert!(outbox.tor_switched(true, expired, &peers).is_empty());
    let todo = outbox.sent(&b, fail(), expired, &peers);
    assert!(matches!(&todo, Some(Do::Announce { tx, .. }) if tx.hash() == second.hash()), "{todo:?}");
    assert_eq!(outbox.announced().len(), 2);
    assert!(outbox.tor_switched(false, expired, &peers).is_empty());
    let visible: Vec<_> = outbox.announced().iter().map(|(_, tx)| tx.hash()).collect();
    assert_eq!(visible, [first.hash()]);

    // off from the start is the same as switched off; the agreement for
    // everything outlives the switch
    let mut outbox = Outbox::with_tor(true, true);
    assert!(outbox.direct());
    outbox.tor_switched(false, t0, &peers);
    assert!(outbox.direct(), "the owner agreed to the direct way for everything");
    let mut outbox = Outbox::with_tor(false, true);
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(matches!(outbox.sent(&key, fail(), t0, &peers), Some(Do::Stem { .. })));
    // with nobody connected nothing can go; it goes at the next failed try
    let mut outbox = Outbox::new(false);
    let (_, todo) = outbox.post(&bytes(&first)?, t0, Some(live), true);
    let Some(Do::Send { key, .. }) = todo else { return Err(TestFailure::new("expected a queued send")) };
    assert!(outbox.sent(&key, fail(), t0, &peers).is_none());
    assert!(outbox.tor_switched(true, t0, &[]).is_empty());
    let due = outbox.tend(t0 + RETRY_AFTER, &peers);
    assert!(matches!(&due[..], [Do::Send { .. }]), "{due:?}");
    assert!(matches!(outbox.sent(&key, fail(), t0 + RETRY_AFTER, &peers), Some(Do::Stem { .. })));
    Ok(())
}

/// K193 with the program as a whole: "Tor" does not come up and nothing
/// goes out; the owner switches Tor off while the program runs, and the
/// transaction goes over the program's own connections with no public
/// node asked; switched back on, the next transaction waits for "Tor"
/// again and the wallet is told why.
#[test]
fn tor_switched_off_and_on_while_the_program_runs() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let public = Public::start()?;
    let (_t, mut chain) = program("tor-switch", &source, &[&a, &b], &[&public], Start { no_tor: true, ..Start::default() })?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let first = Source::spend_paid(41, FEE);
    let second = Source::spend_paid(42, FEE);
    assert_eq!(chain.post(&bytes(&first)?), Posted::Unknown);
    wait_for("the reason", || Ok(chain.problem().is_some_and(|text| text.contains("a transaction is not sent: Tor did not come up"))))?;
    assert_eq!((a.stems()? + b.stems()?, public.count()?), (0, 0));
    assert!(chain.set_tor(true), "the program has the switch");
    wait_for("the stem over the program's own connection", || Ok(a.stems()? + b.stems()? == 1))?;
    wait_for("the announcement", || Ok(a.pooled()? == 1 && b.pooled()? == 1))?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&first)?) == Posted::Accepted))?;
    assert!(!chain.problem().unwrap_or_default().contains("is not sent"));
    // back on: the next one waits for "Tor", which does not come up here
    assert!(chain.set_tor(false));
    assert_eq!(chain.post(&bytes(&second)?), Posted::Unknown);
    wait_for("the reason again", || Ok(chain.problem().is_some_and(|text| text.contains("a transaction is not sent: Tor did not come up"))))?;
    std::thread::sleep(fly_chain::post::RETRY_AFTER * 2);
    assert_eq!((a.stems()? + b.stems()?, public.count()?), (1, 0), "the second went nowhere");
    Ok(())
}

/// K193: "Tor" would come up here, but the owner switched it off while
/// the program runs, before anything was sent: the thread that sends
/// through "Tor" is told too, no public node is reached through it, and
/// the transaction goes over the program's own connections.
#[test]
fn tor_switched_off_before_a_transaction() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let public = Public::start()?;
    let (_t, mut chain) = program("tor-switch-early", &source, &[&a, &b], &[&public], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    assert!(chain.set_tor(true));
    let tx = Source::spend_paid(41, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem over the program's own connection", || Ok(a.stems()? + b.stems()? == 1))?;
    assert_eq!(public.count()?, 0, "a public node was reached through \"Tor\"");
    wait_for("the announcement", || Ok(a.pooled()? == 1 && b.pooled()? == 1))?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    assert_eq!(public.count()?, 0);
    Ok(())
}

/// K192: when "Tor" does not come up and the direct way is not agreed to
/// for everything, nothing goes out - until the owner agrees for this one
/// transaction: then it goes over the program's own connections at once.
/// Another transaction, handed over without that agreement, still waits.
#[test]
fn the_direct_way_agreed_to_for_one_transaction() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let public = Public::start()?;
    let (_t, mut chain) = program("direct-once", &source, &[&a, &b], &[&public], Start { no_tor: true, ..Start::default() })?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let first = Source::spend_paid(41, FEE);
    let second = Source::spend_paid(42, FEE);
    assert_eq!(chain.post(&bytes(&first)?), Posted::Unknown);
    assert_eq!(chain.post(&bytes(&second)?), Posted::Unknown);
    wait_for("the reason", || Ok(chain.problem().is_some_and(|text| text.contains("a transaction is not sent: Tor did not come up"))))?;
    std::thread::sleep(fly_chain::post::RETRY_AFTER * 2);
    assert_eq!((a.stems()? + b.stems()?, public.count()?), (0, 0), "something went out without the agreement");
    // the owner agrees for the first one
    assert_eq!(chain.post_direct(&bytes(&first)?), Posted::Unknown);
    wait_for("the stem of the first over the program's own connection", || Ok(a.stems()? + b.stems()? == 1))?;
    wait_for("the announcement of the first", || Ok(a.pooled()? == 1 && b.pooled()? == 1))?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&first)?) == Posted::Accepted))?;
    // the second was not agreed to: it has gone nowhere and is still said to wait
    std::thread::sleep(fly_chain::post::RETRY_AFTER * 2);
    assert_eq!((a.stems()? + b.stems()?, a.pooled()?, b.pooled()?, public.count()?), (1, 1, 1, 0));
    assert_eq!(chain.post(&bytes(&second)?), Posted::Unknown);
    let text = chain.problem().unwrap_or_default();
    assert!(text.contains("a transaction is not sent: Tor did not come up"), "{text}");
    Ok(())
}

/// K189: with Tor switched off by the user no "Tor" is brought up and no
/// public node is asked through it; the transaction goes over the
/// program's own connections at once, without the separate agreement to
/// the direct way, and the wallet is not told of any trouble.
#[test]
fn with_tor_switched_off() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let public = Public::start()?;
    // "Tor" would come up here, and the direct way is not agreed to
    let (_t, mut chain) = program("tor-off", &source, &[&a, &b], &[&public], Start { tor_off: true, ..Start::default() })?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let tx = Source::spend_paid(41, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem over the program's own connection", || Ok(a.stems()? + b.stems()? == 1))?;
    assert_eq!(public.count()?, 0, "a public node was reached through \"Tor\"");
    wait_for("the announcement", || Ok(a.pooled()? == 1 && b.pooled()? == 1))?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    assert_eq!(public.count()?, 0);
    let text = chain.problem().unwrap_or_default();
    assert!(!text.contains("is not sent"), "{text}");
    Ok(())
}

/// A node the user listed as their own gets the transaction first - the
/// stem and the announcement - and the listed public nodes only when it
/// will not take it.
#[test]
fn the_users_own_node_comes_first() -> TestResult {
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    let (one, two, mine) = (Public::start()?, Public::start()?, Public::start()?);
    let (_t, mut chain) = program("own", &source, &[&a, &b], &[&one, &two, &mine], Start { own: 1, ..Start::default() })?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);

    let tx = Source::spend_paid(44, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem", || Ok(mine.count()? == 1))?;
    assert!(!(*mine.pushed.lock().checked()?.get(0).checked()?).1, "as a stem");
    wait_for("the announcement", || Ok(mine.count()? == 2))?;
    assert!((*mine.pushed.lock().checked()?.get(1).checked()?).1, "to be announced");
    assert_eq!((one.count()? + two.count()?, a.stems()? + b.stems()?), (0, 0), "nobody else got it");

    // it will not take the next: a listed one does
    mine.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    let other = Source::spend_paid(45, FEE);
    assert_eq!(chain.post(&bytes(&other)?), Posted::Unknown);
    wait_for("a listed public node", || Ok(one.count()? + two.count()? == 1))?;
    assert_eq!(mine.count()?, 2);
    Ok(())
}

/// A node passes on a transaction that is not a usable one. Its connection
/// carries on: the chain is followed over it, and what the node passes on
/// next still reaches the wallet.
#[test]
fn an_unusable_transaction_from_a_node_keeps_its_connection() -> TestResult {
    let source = chain_with_funds();
    let a = Node::with_state(&source)?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let front = a.in_front(kit::frame(grin_p2p::msg::Type::Transaction, &Transaction::empty())?)?;
    let (_t, mut chain) = program_at("unusable", &source, &[front.addr], &[], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    assert!(front.accepted.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    let tx = Source::spend_paid(41, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem", || Ok(a.stems()? == 1))?;
    a.relay(&tx)?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    Ok(())
}

/// A connection that stays open but over which the node says nothing any
/// more - for whatever reason, here a fixture that stops passing on what the
/// node sends once the chain is followed - is closed by the wallet, and the
/// wallet goes on with the other node.
#[test]
fn a_connection_that_falls_silent_is_left() -> TestResult {
    use std::sync::atomic::Ordering::Relaxed;
    let source = chain_with_funds();
    let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let front = a.in_front(Vec::new())?;
    let (_t, mut chain) = program_at("silent", &source, &[front.addr, b.addr], &[], Start::default())?;
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    wait_for("a connection through the fixture", || Ok(front.accepted.load(Relaxed) >= 1))?;
    // nothing is asked of anybody now: only the pings would notice
    std::thread::sleep(Duration::from_secs(2));
    let closed_before = front.closed.load(Relaxed);
    front.mute.store(true, Relaxed);
    let muted = Instant::now();
    while front.closed.load(Relaxed) == closed_before {
        assert!(muted.elapsed() < Duration::from_secs(55), "the silent connection was never left");
        std::thread::sleep(Duration::from_millis(200));
    }
    // the wallet still follows the network through the other node
    let tx = Source::spend_paid(41, FEE);
    assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
    wait_for("the stem", || Ok(a.stems()? + b.stems()? == 1))?;
    b.relay(&tx)?;
    wait_for("the wallet to be told", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
    Ok(())
}

/// Compare the same observable delivery counters with the card closed and
/// polled. Both the Tor route and its failure use the isolated local harness.
#[test]
fn diagnostic_reads_do_not_create_payment_traffic_or_start_a_server() -> TestResult {
    use std::sync::atomic::Ordering::Relaxed;
    let source = chain_with_funds();
    for no_tor in [false, true] {
        let mut traces = Vec::new();
        for poll in [false, true] {
            let (a, b) = (Node::with_state(&source)?, Node::with_state(&source)?);
            let (_temp, mut chain) = program("p2p-read", &source, &[&a, &b], &[], Start {
                no_tor, ..Start::default()
            })?;
            global::set_local_chain_type(ChainTypes::AutomatedTesting);
            let tx = Source::spend_paid(41, FEE);
            let key: String = excess(&tx)?.iter().map(|v| format!("{v:02x}")).collect();
            let query = serde_json::json!({"action":"tx_observation", "kernel":key}).to_string();
            assert_eq!(chain.post(&bytes(&tx)?), Posted::Unknown);
            if no_tor {
                wait_for("Tor refusal", || Ok(chain.problem().is_some_and(|p| p.contains("Tor did not come up"))))?;
            } else {
                wait_for("one stem", || Ok(a.stems()? + b.stems()? == 1))?;
                let other = if a.stems()? == 1 { &b } else { &a };
                other.relay(&tx)?;
                wait_for("fluff observed", || Ok(chain.post(&bytes(&tx)?) == Posted::Accepted))?;
                other.relay(&tx)?;
            }
            if poll {
                for _ in 0..3 {
                    let text = chain.checkpoint_control(&query).checked()?;
                    let report: serde_json::Value = serde_json::from_str(&text).checked()?;
                    assert_eq!(report["count"], 0, "loopback is not a source identity");
                    assert!(!text.contains(&key));
                    let panel = chain.checkpoint_control(r#"{"action":"gszkr"}"#).checked()?;
                    let status: serde_json::Value = serde_json::from_str(&panel).checked()?;
                    assert_eq!(status["mode"], "local");
                    assert_eq!(status["serving"], false);
                    assert_eq!((status["received"].as_u64(), status["sent"].as_u64()), (Some(0), Some(0)));
                }
            }
            std::thread::sleep(STEM_FOR + Duration::from_millis(500));
            // kit::Node::relay inserts its own copy in its local pool
            // before sending. Exclude just the two copies injected above.
            let injected = if no_tor { 0 } else { 2 };
            let received = (a.pooled()? + b.pooled()?).checked_sub(injected).checked()?;
            traces.push((
                a.stems()? + b.stems()?,
                received,
                a.served.txs_asked.load(Relaxed) + b.served.txs_asked.load(Relaxed),
            ));
        }
        assert_eq!(traces.first(), traces.last());
        assert_eq!(traces.first(), Some(&(usize::from(!no_tor), 0, 0)));
        println!("TRACE no_tor={no_tor} stem_pool_queries={traces:?}");
    }
    Ok(())
}
