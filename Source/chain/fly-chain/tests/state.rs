//! Collecting the state: the program against nodes that have a real chain
//! of the Grin node's own code behind them and give its state out in
//! segments cut by the node's segmenter. Run with
//! `cargo test --features test-net`.
//!
//! The chains behind the nodes are thin ones: on the test network the
//! node's network code carries no message of more than some fifteen
//! kilobytes, so the state has to be small - four segments in all. Several
//! segments of outputs, arriving in any order, are tried without the
//! network in `segments_out_of_turn`, on a chain with thousands of outputs;
//! the choice between the large segments of outputs and the small ones in
//! `the_large_segments_are_asked_for_first`, on a longer one.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

mod kit;

use fly_chain::schedule::Piece;
use fly_chain::state::{Arrived, Fetch, Took};
use fly_chain::TEST_START_FILE;
use fly_chain_headers::hash_bytes;
use fly_chain_headers::testkit::TestChain;
use fly_chain_state::testkit::Source;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::{Segment, SegmentIdentifier};
use kit::{apply, collect, hex, Node, Run, Temp};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// A thin chain of 40 blocks from the plain genesis block of the test
/// network, on a node that has pruned its files: it gives its state out at
/// height 20. Mined once; nothing here changes it.
fn shared() -> Arc<RwLock<Source>> {
    static SOURCE: OnceLock<Arc<RwLock<Source>>> = OnceLock::new();
    // The node's code reads the network from a setting of the thread it
    // runs on. The chain is mined on whichever test thread comes first;
    // every other one has to say for itself which network this is.
    grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::AutomatedTesting);
    SOURCE
        .get_or_init(|| {
            let source = Source::thin(40);
            source.compact();
            Arc::new(RwLock::new(source))
        })
        .clone()
}
/// Height of its archive header.
const ARCHIVE: u64 = 20;
/// A starting point below it: the lowest the header rules allow.
const START: u64 = 14;

/// A data directory with a starting point at `start` on `source`'s chain.
fn data(tag: &str, source: &Arc<RwLock<Source>>, start: u64) -> TestResult<Temp> {
    let t = Temp::new(tag)?;
    let record = TestChain::from_headers(source.read().checked()?.headers()).record(start);
    std::fs::write(t.0.join(TEST_START_FILE), record).checked()?;
    Ok(t)
}

fn number(run: &Run, line: &str, key: &str) -> TestResult<usize> {
    Ok(run.field(line, key)?.parse().checked()?)
}

/// From a node, piece by piece, every piece asked for once; then from the
/// file, without asking any node; then with no node at all.
#[test]
fn the_state_is_collected_and_kept() -> TestResult {
    let source = shared();
    let (archive, unspent) = {
        let source = source.read().checked()?;
        (source.archive(), source.unspent_at(ARCHIVE).len())
    };
    assert_eq!((archive.height, unspent), (ARCHIVE, 5));
    let node = Node::with_state(&source)?;
    let t = data("state", &source, START)?;

    let run = collect(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("state:", "height")?, ARCHIVE.to_string());
    assert_eq!(run.field("state:", "hash")?, hex(&hash_bytes(&archive)));
    assert_eq!(run.field("state:", "kept")?, "0");
    let segments = number(&run, "state:", "segments")?;
    assert_eq!(segments, 4, "one of the bitmap, one of outputs, two tails");
    assert_eq!(run.field("collected:", "height")?, ARCHIVE.to_string());
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);
    assert_eq!(node.served.asked.load(Ordering::Relaxed), segments, "every piece was asked for once");
    assert_eq!(*node.served.output_heights.lock().checked()?, vec![15], "the outputs in one large segment");

    // a restart has the state from the file: every piece passes again, and
    // no node is asked for anything
    let run = collect(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "state:", "kept")?, segments);
    assert_eq!(run.field("state:", "cut_bytes")?, "0");
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);
    assert_eq!(node.served.asked.load(Ordering::Relaxed), segments);

    // and with no node at all
    let run = collect(&t, &[], 30)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);

    // The same file in the data directory of another chain: it is the
    // state at a header that chain does not have. Nothing is done to it
    // until nodes are there and it is known what to collect instead.
    let other = Source::thin(50);
    other.compact();
    assert_ne!((*other.blocks.get(20).checked()?).hash(), (*source.read().checked()?.blocks.get(20).checked()?).hash());
    let other = Arc::new(RwLock::new(other));
    let node2 = Node::with_state(&other)?;
    let t2 = data("foreign", &other, START)?;
    // the headers of that chain first, so that it has a header at the
    // height the file names
    assert_eq!(kit::follow(&t2, &[node2.addr], 60)?.code, 0);
    let file = t.0.join(fly_chain_state::store::FILE_NAME);
    let file2 = t2.0.join(fly_chain_state::store::FILE_NAME);
    std::fs::copy(&file, &file2).checked()?;
    let run = collect(&t2, &[], 4)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(!run.out.contains("state:"), "{}", run.out);
    assert_eq!(std::fs::read(&file2).checked()?, std::fs::read(&file).checked()?, "left as it was");
    let run = collect(&t2, &[node2.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("state:", "height")?, "30");
    assert_eq!(run.field("state:", "kept")?, "0");
    assert_eq!(run.field("collected:", "hash")?, hex(&hash_bytes(&other.read().checked()?.archive())));
    Ok(())
}

/// A node that sends a segment that is not the state at the verified
/// header is left for good. What it sent before that and was true - the
/// bitmap - is kept; an honest node finishes the work.
#[test]
fn a_node_that_sends_what_is_not_the_state_is_left() -> TestResult {
    let source = shared();
    let unspent = source.read().checked()?.unspent_at(ARCHIVE).len();
    let liar = Node::with_state(&source)?;
    liar.served.bend.store(true, Ordering::Relaxed);
    let t = data("liar", &source, START)?;

    let run = collect(&t, &[liar.addr], 10)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("a node sent a piece of the state that does not fit the verified header; it was left"), "{}", run.out);
    assert!(run.out.contains(" state=1/"), "the bitmap, which was true, and nothing after it:\n{}", run.out);
    assert!(!run.out.contains(" state=2/"), "{}", run.out);
    let asked = liar.served.asked.load(Ordering::Relaxed);
    assert_eq!(asked, 2, "the bitmap and the segment of outputs");
    assert_eq!(liar.peers.lock().checked()?.len(), 1, "it was not connected to again");

    let honest = Node::with_state(&source)?;
    let run = collect(&t, &[liar.addr, honest.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("state:", "kept")?, "1", "the bitmap from the first run");
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);
    // The three pieces that were missing came from the two nodes between
    // them - the first one sends the tails as they are and may be asked
    // for one - but the segment of outputs can only have come from the
    // honest node.
    let from_honest = honest.served.asked.load(Ordering::Relaxed);
    let from_liar = liar.served.asked.load(Ordering::Relaxed) - asked;
    assert!(from_honest >= 1 && from_honest + from_liar >= 3, "{from_honest} and {from_liar}");
    Ok(())
}

/// A node that does not answer is not waited for without end: its pieces
/// go to another node, and after three unanswered requests in a row it is
/// left - for a while, not for good.
#[test]
fn a_node_that_does_not_answer_is_not_waited_for() -> TestResult {
    let source = shared();
    let unspent = source.read().checked()?.unspent_at(ARCHIVE).len();
    let mute = Node::with_state(&source)?;
    mute.served.limit.store(0, Ordering::Relaxed);
    let t = data("mute", &source, START)?;

    let run = collect(&t, &[mute.addr], 12)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains(" state=0/"), "{}", run.out);
    assert_eq!(mute.served.asked.load(Ordering::Relaxed), 3, "the first piece, three times; then the node was left\n{}", run.out);
    let left = run.out.lines().skip_while(|line| !line.contains("peers=1")).any(|line| line.contains("peers=0"));
    assert!(left, "{}", run.out);
    assert_eq!(mute.peers.lock().checked()?.len(), 1, "not for good, but not connected to again at once");

    let honest = Node::with_state(&source)?;
    let run = collect(&t, &[mute.addr, honest.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);
    Ok(())
}

/// A node that gives the output MMR only in the segments nodes exchange
/// with one another: the large one it is asked for first gets silence,
/// and then the small ones are asked for. The node is not left for it.
#[test]
fn a_node_that_gives_only_small_segments_is_asked_for_those() -> TestResult {
    let source = shared();
    let unspent = source.read().checked()?.unspent_at(ARCHIVE).len();
    let node = Node::with_state(&source)?;
    node.served.max_output_height.store(11, Ordering::Relaxed);
    let t = data("small-only", &source, START)?;

    let run = collect(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);
    assert_eq!(*node.served.output_heights.lock().checked()?, vec![15, 11], "the large one once, then the small one");
    assert_eq!(node.served.asked.load(Ordering::Relaxed), 5, "the four pieces and the one that was not given");
    let left = run.out.lines().skip_while(|line| !line.contains("peers=1")).any(|line| line.contains("peers=0"));
    assert!(!left, "{}", run.out);
    assert_eq!(node.peers.lock().checked()?.len(), 1, "one connection, kept");

    // the file is in small segments; a node that gives large ones is not
    // asked for anything
    let other = Node::with_state(&source)?;
    let run = collect(&t, &[other.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "state:", "kept")?, 4);
    assert_eq!(other.served.asked.load(Ordering::Relaxed), 0);
    Ok(())
}

/// Collecting that was cut short goes on from the file: what is there is
/// not asked for again.
#[test]
fn collecting_goes_on_after_a_restart() -> TestResult {
    let source = shared();
    let unspent = source.read().checked()?.unspent_at(ARCHIVE).len();
    let node = Node::with_state(&source)?;
    node.served.limit.store(2, Ordering::Relaxed);
    let t = data("resume", &source, START)?;

    let run = collect(&t, &[node.addr], 8)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains(" state=2/"), "{}", run.out);
    assert_eq!(node.served.answered.load(Ordering::Relaxed), 2);

    node.served.limit.store(usize::MAX, Ordering::Relaxed);
    let run = collect(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("state:", "kept")?, "2");
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);
    assert_eq!(node.served.answered.load(Ordering::Relaxed), number(&run, "state:", "segments")?, "two then, the rest now");
    Ok(())
}

/// Nodes give their state out only at the archive header they have now.
/// When the chain has grown past the next one, what was collected at the
/// old one cannot be finished: collecting begins again at the new one.
#[test]
fn collecting_begins_again_when_the_network_moves_on() -> TestResult {
    let source = Source::thin(40);
    source.compact();
    let source = Arc::new(RwLock::new(source));
    assert_eq!(source.read().checked()?.archive().height, 20);
    let node = Node::with_state(&source)?;
    node.served.limit.store(1, Ordering::Relaxed);
    let t = data("moves", &source, START)?;

    let run = collect(&t, &[node.addr], 6)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert_eq!(run.field("state: height", "height")?, "20");
    assert!(run.out.contains(" state=1/"), "{}", run.out);

    {
        let mut source = source.write().checked()?;
        source.grow(10);
        source.compact();
    }
    let (archive, unspent, headers) = {
        let source = source.read().checked()?;
        (source.archive(), source.unspent_at(30).len(), source.headers())
    };
    assert_eq!(archive.height, 30);
    node.set(&headers)?;
    node.served.limit.store(usize::MAX, Ordering::Relaxed);
    let run = collect(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("state: the network moved on from height 20; begun again"), "{}", run.out);
    assert_eq!(run.field("state: height", "height")?, "30");
    assert_eq!(run.field("state: height", "kept")?, "0");
    assert_eq!(run.field("collected:", "hash")?, hex(&hash_bytes(&archive)));
    assert_eq!(number(&run, "collected:", "unspent")?, unspent);

    // a state that is complete is kept when the network moves on: it is
    // not what nodes give out any more, and it does not need to be
    let asked = node.served.asked.load(Ordering::Relaxed);
    {
        let mut source = source.write().checked()?;
        source.grow(10);
        source.compact();
        assert_eq!(source.archive().height, 40);
        node.set(&source.headers())?;
    }
    let run = collect(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("collected:", "height")?, "30");
    assert_eq!(run.field("state: height", "kept")?, "4");
    assert_eq!(node.served.asked.load(Ordering::Relaxed), asked);
    Ok(())
}

#[test]
fn state_waits_for_coinbase_maturity_context_with_a_fresh_point() -> TestResult {
    use fly_chain_state::store::{Store, FILE_NAME};
    let source = Source::thin(40);
    source.compact();
    let source = Arc::new(RwLock::new(source));
    let node = Node::with_state(&source)?;
    let newest = data("no-maturity-context", &source, 19)?;
    let run = collect(&newest, &[node.addr], 5)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.out.contains("coinbase maturity requires headers from height 17 at archive 20"),
        "{}",
        run.out
    );
    assert_eq!(node.served.asked.load(Ordering::Relaxed), 0);

    let earlier = data("enough-maturity-context", &source, 17)?;
    let run = collect(&earlier, &[node.addr], 20)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.field("collected:", "height")?, "20");
    let asked = node.served.asked.load(Ordering::Relaxed);
    assert!(asked > 0);

    // An older process could already have saved this archive. Both a
    // partial and a complete local file must stay untouched during the wait.
    let state_file = newest.0.join(FILE_NAME);
    let archive = source.read().checked()?.archive();
    let (partial, _) = Store::open(&newest.0, archive).checked()?;
    drop(partial);
    let partial = std::fs::read(&state_file).checked()?;
    let waiting = collect(&newest, &[node.addr], 5)?;
    assert_eq!(waiting.code, 1, "{}", waiting.out);
    assert!(waiting.out.contains("it can be collected in 10 blocks"), "{}", waiting.out);
    assert_eq!(std::fs::read(&state_file).checked()?, partial);

    let complete = std::fs::read(earlier.0.join(FILE_NAME)).checked()?;
    std::fs::write(&state_file, &complete).checked()?;
    let waiting = apply(&newest, &[node.addr], 5)?;
    assert_eq!(waiting.code, 1, "{}", waiting.out);
    assert!(waiting.out.contains("it can be collected in 10 blocks"), "{}", waiting.out);
    assert!(!waiting.out.contains("blocks: base="), "{}", waiting.out);
    assert_eq!(std::fs::read(&state_file).checked()?, complete);
    assert_eq!(node.served.asked.load(Ordering::Relaxed), asked);

    // Once the nodes serve a compatible archive, the same profile catches
    // up normally and keeps the prior archive in its own directory.
    {
        let mut source = source.write().checked()?;
        source.grow(10);
        source.compact();
    }
    node.set(&source.read().checked()?.headers())?;
    let recovered = apply(&newest, &[node.addr], 40)?;
    assert_eq!(recovered.code, 0, "{}", recovered.out);
    assert_eq!(recovered.field("applied:", "base")?, "30");
    assert_eq!(recovered.field("applied:", "height")?, "50");
    let retired: Vec<_> = std::fs::read_dir(&newest.0).checked()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("retired-maturity-state-"))
        .collect();
    assert_eq!(retired.len(), 1);
    assert_eq!(std::fs::read(retired.first().checked()?.path().join(FILE_NAME)).checked()?, complete);
    Ok(())
}

/// The state cannot be collected at a header below the starting point: no
/// verified header is there to check it against. And a node that does not
/// give its state out in segments is not asked for it. Both are said.
#[test]
fn what_stands_in_the_way_is_said() -> TestResult {
    let source = shared();
    let node = Node::with_state(&source)?;
    let t = data("late", &source, 25)?;
    let run = collect(&t, &[node.addr], 5)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.out.contains("nodes give their state out at height 20, below this program's starting point (25); it can be collected in 10 blocks"),
        "{}",
        run.out
    );
    assert_eq!(node.served.asked.load(Ordering::Relaxed), 0);

    let headers = source.read().checked()?.headers();
    let old = Node::start(&headers)?;
    let t = data("old", &source, START)?;
    let run = collect(&t, &[old.addr], 5)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.out.contains("no connected node gives its state out in segments"), "{}", run.out);
    assert!(run.out.contains("PIBD_HIST_1"), "{}", run.out);
    assert_eq!(old.served.asked.load(Ordering::Relaxed), 0);

    // Eight such nodes take every place there is while the state is
    // wanted; after a while one of them is left to make room, and the node
    // that comes instead has it.
    let more = (0..7).map(|_| Node::start(&headers)).collect::<TestResult<Vec<_>>>()?;
    let mut addrs = vec![old.addr];
    addrs.extend(more.iter().map(|node| node.addr));
    addrs.push(node.addr);
    let run = collect(&t, &addrs, 40)?;
    assert_eq!(run.code, 0, "{}", run.out);
    // Once the state is there the blocks begin, and with them more places.
    let gathering = run.out.split("stage: name=archive event=end").next().checked()?;
    assert!(gathering.contains("peers=8") && !gathering.contains("peers=9"), "{}", run.out);
    assert_eq!(old.served.asked.load(Ordering::Relaxed) + more.iter().map(|node| node.served.asked.load(Ordering::Relaxed)).sum::<usize>(), 0);
    assert_eq!(node.served.asked.load(Ordering::Relaxed), 4);
    Ok(())
}

/// A real Grin handshake advertising the old encoding can still serve
/// recent blocks. Use the same data directory across all three runs.
#[test]
fn legacy_segments_are_refused_but_recent_blocks_are_requested() -> TestResult {
    use grin_p2p::Capabilities as C;
    let source = shared();
    let data = data("segment-encoding", &source, START)?;
    let partial = C::PEER_LIST | C::TX_KERNEL_HASH | C::PIBD_HIST | C::PIHD_HIST;
    let legacy = Node::with_services(&source, partial)?;
    legacy.served.mute_blocks.store(true, Ordering::Relaxed);
    let wait = collect(&data, &[legacy.addr], 4)?;
    assert_eq!(wait.code, 1, "{}", wait.out);
    assert!(wait.out.contains("PIBD_HIST_1"), "{}", wait.out);
    assert_eq!(legacy.served.asked.load(Ordering::Relaxed), 0);

    let current = Node::with_services(&source, C::PIBD_HIST_1)?;
    current.served.mute_blocks.store(true, Ordering::Relaxed);
    let state = collect(&data, &[current.addr], 30)?;
    assert_eq!(state.code, 0, "{}", state.out);
    assert_eq!(current.served.answered.load(Ordering::Relaxed), 4);

    let recent = Node::with_services(&source, partial)?;
    let run = apply(&data, &[recent.addr], 30)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "applied:", "height")?, 40);
    assert!(recent.served.blocks_asked.load(Ordering::Relaxed) > 0);
    assert_eq!(recent.served.asked.load(Ordering::Relaxed), 0);
    Ok(())
}

/// Segments of the output MMR are asked for ahead and may arrive in any
/// order. One that comes before its turn is checked against the header at
/// once and waits; one that nobody asked this peer for, or that is for
/// another header, is not looked at.
#[test]
fn segments_out_of_turn() -> TestResult {
    let source = Source::mine(236);
    let archive = source.archive();
    let block = archive.hash();
    let segmenter = source.chain.segmenter().checked()?;
    let dir = Temp::new("fetch")?;
    let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().checked()?, "127.0.0.1:2".parse().checked()?);
    let output = |idx| SegmentIdentifier { height: 11, idx };
    let step = Duration::from_millis(300);
    let mut now = Instant::now();

    // in the segments nodes exchange: this chain is two of them
    let mut fetch = Fetch::open_in(&dir.0, archive.clone(), false, 11).checked()?;
    let (total, _) = fetch.progress();
    // the bitmap: one segment, asked of one peer
    let id = SegmentIdentifier { height: 9, idx: 0 };
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Bitmap(id))]);
    let (segment, output_root) = segmenter.bitmap_segment(id).checked()?;
    let bitmap = || Arrived::Bitmap {
        output_root,
        segment: segment.clone(),
    };
    assert_eq!(fetch.arrived(b, block, bitmap()), Took::Unasked, "from a peer that was not asked");
    assert_eq!(fetch.arrived(a, Hash::from_vec(&[1; 32]), bitmap()), Took::Unasked, "for another header");
    assert_eq!(fetch.arrived(a, block, bitmap()), Took::Taken);
    assert_eq!(fetch.arrived(a, block, bitmap()), Took::Unasked, "twice");
    assert_eq!(fetch.progress(), (total, 1));
    // a peer that goes on sending what nobody asked it for
    let pushy: SocketAddr = "127.0.0.1:3".parse().checked()?;
    for _ in 0..fly_chain::schedule::MAX_STRAY {
        assert_eq!(fetch.arrived(pushy, block, bitmap()), Took::Unasked);
    }
    assert_eq!(fetch.arrived(pushy, block, bitmap()), Took::Pushy);

    // the outputs: both segments are asked for, one of each peer
    now += step;
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Output(output(0))), (b, Piece::Output(output(1)))]);
    let good = |idx| segmenter.output_segment(output(idx)).map(|(segment, _)| segment).checked();
    // the second comes first, and it is not the state: refused at once
    let (id, hash_pos, hashes, leaf_pos, mut leaves, proof) = good(1)?.parts();
    for leaf in &mut leaves {
        leaf.commit.0[9] ^= 1;
    }
    let bent = Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof);
    assert_eq!(fetch.arrived(b, block, Arrived::Output(bent)), Took::Invalid);
    // it is asked for again, of the other peer
    now += step;
    assert_eq!(fetch.plan(now, &[a]), vec![(a, Piece::Output(output(1)))]);
    assert_eq!(fetch.arrived(a, block, Arrived::Output(good(1)?)), Took::Taken, "it passes the check and waits for its turn");
    assert_eq!(fetch.progress(), (total, 1), "the collector has not been given it yet");
    now += step;
    assert_eq!(fetch.plan(now, &[a, b]), vec![], "nothing more to ask for until the first segment comes");
    assert_eq!(fetch.arrived(a, block, Arrived::Output(good(0)?)), Took::Taken);
    assert_eq!(fetch.progress(), (total, 3), "the first, and the one that waited");

    // the two tails
    now += step;
    let plan = fetch.plan(now, &[a, b]);
    let [(from, Piece::RangeproofTail(id))] = plan.as_slice() else { return Err(TestFailure::new(format_args!("unexpected fetch plan: {plan:?}"))) };
    assert_eq!(fetch.arrived(*from, block, Arrived::Rangeproof(segmenter.rangeproof_segment(*id).checked()?)), Took::Taken);
    now += step;
    let plan = fetch.plan(now, &[a, b]);
    let [(from, Piece::KernelTail(id))] = plan.as_slice() else { return Err(TestFailure::new(format_args!("unexpected fetch plan: {plan:?}"))) };
    assert!(fetch.state().is_none());
    assert_eq!(fetch.arrived(*from, block, Arrived::Kernel(segmenter.kernel_segment(*id).checked()?)), Took::Taken);
    let unspent = source.unspent_at(archive.height).len();
    assert_eq!(fetch.state().checked()?.unspent.len(), unspent);
    assert_eq!(fetch.progress(), (total, total));
    now += step;
    assert_eq!(fetch.plan(now, &[a, b]), vec![]);
    drop(fetch);

    // the file gives it all back - in the segments it was collected in,
    // whatever a new file would be begun in
    let fetch = Fetch::open(&dir.0, archive, false).checked()?;
    assert_eq!(fetch.opened().kept, total);
    assert_eq!(fetch.state().checked()?.unspent.len(), unspent);
    Ok(())
}

/// The output MMR is asked for in large segments first: fewer requests
/// for the same tree. A node is not bound to give those. When the first
/// that were asked for went unanswered and none has come from anybody,
/// the small ones every node gives are asked for from there on, and
/// nobody is held to have been silent. Once a large one has come the
/// large ones stay: segments of two heights do not go together. Either
/// way the state is the same.
#[test]
fn the_large_segments_are_asked_for_first() -> TestResult {
    use fly_chain::schedule::SEGMENT_TIMEOUT;
    let source = Source::mine(476);
    let archive = source.archive();
    let block = archive.hash();
    let segmenter = source.chain.segmenter().checked()?;
    let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().checked()?, "127.0.0.1:2".parse().checked()?);
    let large = |idx| SegmentIdentifier { height: 12, idx };
    let small = |idx| SegmentIdentifier { height: 11, idx };
    let give = |id| segmenter.output_segment(id).map(|(segment, _)| Arrived::Output(segment)).checked();
    let step = Duration::from_millis(300);
    let unspent = source.unspent_at(archive.height).len();
    // the bitmap, and the fetch stands before the output MMR
    let begin = |fetch: &mut Fetch, now: &mut Instant| -> TestResult {
        let id = SegmentIdentifier { height: 9, idx: 0 };
        assert_eq!(fetch.plan(*now, &[a, b]), vec![(a, Piece::Bitmap(id))]);
        let (segment, output_root) = segmenter.bitmap_segment(id).checked()?;
        assert_eq!(fetch.arrived(a, block, Arrived::Bitmap { output_root, segment }), Took::Taken);
        *now += step;
        Ok(())
    };
    // the two tails, and the state is there
    let end = |fetch: &mut Fetch, now: &mut Instant| -> TestResult<_> {
        *now += step;
        let plan = fetch.plan(*now, &[a, b]);
        let [(from, Piece::RangeproofTail(id))] = plan.as_slice() else { return Err(TestFailure::new(format_args!("unexpected fetch plan: {plan:?}"))) };
        assert_eq!(fetch.arrived(*from, block, Arrived::Rangeproof(segmenter.rangeproof_segment(*id).checked()?)), Took::Taken);
        *now += step;
        let plan = fetch.plan(*now, &[a, b]);
        let [(from, Piece::KernelTail(id))] = plan.as_slice() else { return Err(TestFailure::new(format_args!("unexpected fetch plan: {plan:?}"))) };
        assert_eq!(fetch.arrived(*from, block, Arrived::Kernel(segmenter.kernel_segment(*id).checked()?)), Took::Taken);
        let state = fetch.take_state().checked()?;
        Ok((state.unspent.clone(), state.outputs.clone(), state.bitmap.root()))
    };

    // a new file: the largest segments nodes give
    let dir = Temp::new("large-default")?;
    let fetch = Fetch::open(&dir.0, archive.clone(), false).checked()?;
    assert_eq!(fetch.output_height(), Some(15));
    drop(fetch);

    // Advance with regular ticks so a long request is not mistaken for
    // a sleeping device. Before three samples, large pieces have 30 s.
    let wait_for_large = |fetch: &mut Fetch, now: &mut Instant| {
        for _ in 0..30 {
            *now += Duration::from_secs(1);
            assert!(fetch.expire(*now).is_empty());
        }
    };
    // Nobody answers the large ones.
    let dir = Temp::new("large-unanswered")?;
    let mut now = Instant::now();
    let mut fetch = Fetch::open_in(&dir.0, archive.clone(), false, 12).checked()?;
    assert_eq!(fetch.output_height(), Some(12));
    let (total, _) = fetch.progress();
    assert_eq!(total, 5, "the bitmap, two large segments of outputs, two tails");
    begin(&mut fetch, &mut now)?;
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Output(large(0))), (b, Piece::Output(large(1)))]);
    // until the time for an answer is over they are waited for
    wait_for_large(&mut fetch, &mut now);
    assert_eq!(fetch.expire(now), vec![]);
    assert_eq!((fetch.output_height(), fetch.progress()), (Some(12), (5, 1)));
    assert!(fetch.plan(now, &[a]).is_empty(), "no hedge to the same source");
    // then the small ones are asked for: three of them, of the same peers
    now += Duration::from_millis(1);
    assert_eq!(fetch.expire(now), vec![], "nobody is left for it");
    assert_eq!((fetch.output_height(), fetch.progress()), (Some(11), (6, 1)));
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Output(small(0))), (b, Piece::Output(small(1)))]);
    // a large one that comes now was taken back: nobody waits for it
    assert_eq!(fetch.arrived(a, block, give(large(0))?), Took::Unasked);
    assert_eq!(fetch.progress(), (6, 1));
    // and no silence was counted: the requests that follow may go
    // unanswered twice more before anybody is left
    for _ in 0..2 {
        now += SEGMENT_TIMEOUT + Duration::from_millis(1);
        assert_eq!(fetch.expire(now), vec![]);
        assert_eq!(fetch.plan(now, &[a, b]).len(), 2);
    }
    assert_eq!(fetch.output_height(), Some(11), "and the choice is not made again");
    now += SEGMENT_TIMEOUT + Duration::from_millis(1);
    let mut left = fetch.expire(now);
    left.sort();
    assert_eq!(left, vec![a, b], "three in a row");
    for idx in 0..3 {
        now += step;
        let plan = fetch.plan(now, &[a]);
        assert!(plan.contains(&(a, Piece::Output(small(idx)))), "{plan:?}");
        assert_eq!(fetch.arrived(a, block, give(small(idx))?), Took::Taken);
    }
    assert_eq!(fetch.progress(), (6, 4));
    let from_small = end(&mut fetch, &mut now)?;
    assert_eq!(from_small.0.len(), unspent);
    drop(fetch);
    // the file was written in small segments and is read in them
    let mut fetch = Fetch::open_in(&dir.0, archive.clone(), false, 12).checked()?;
    assert_eq!(fetch.opened().kept, 6);
    assert_eq!(fetch.take_state().checked()?.unspent, from_small.0);
    drop(fetch);

    // One large segment has come: the large ones stay, and the peer that
    // did not answer is the one that is counted silent.
    let dir = Temp::new("large-answered")?;
    let mut now = Instant::now();
    let mut fetch = Fetch::open_in(&dir.0, archive.clone(), false, 12).checked()?;
    begin(&mut fetch, &mut now)?;
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Output(large(0))), (b, Piece::Output(large(1)))]);
    assert_eq!(fetch.arrived(b, block, give(large(1))?), Took::Taken, "before its turn: it waits");
    assert_eq!(fetch.progress(), (5, 1));
    for _ in 0..2 {
        wait_for_large(&mut fetch, &mut now);
        now += Duration::from_millis(1);
        assert_eq!(fetch.expire(now), vec![]);
        assert_eq!(fetch.output_height(), Some(12));
        // with nobody else to ask, the same peer again
        assert_eq!(fetch.plan(now, &[a]), vec![(a, Piece::Output(large(0)))]);
    }
    wait_for_large(&mut fetch, &mut now);
    now += Duration::from_millis(1);
    assert_eq!(fetch.expire(now), vec![a], "three in a row");
    assert_eq!(fetch.output_height(), Some(12));
    assert_eq!(fetch.plan(now, &[a, b]), vec![(b, Piece::Output(large(0)))], "of the other peer");
    // a small one is not what was asked for
    assert_eq!(fetch.arrived(b, block, give(small(0))?), Took::Unasked);
    assert_eq!(fetch.arrived(b, block, give(large(0))?), Took::Taken);
    assert_eq!(fetch.progress(), (5, 3), "the first, and the one that waited");
    drop(fetch);
    // a restart goes on in large segments, whatever it would begin in
    let mut fetch = Fetch::open_in(&dir.0, archive.clone(), false, 11).checked()?;
    assert_eq!((fetch.opened().kept, fetch.output_height(), fetch.progress()), (3, Some(12), (5, 3)));
    let from_large = end(&mut fetch, &mut now)?;
    assert!(from_large == from_small, "the same state from segments of either height");

    // The first large one has been taken: a later one that goes unanswered
    // changes nothing.
    let dir = Temp::new("large-begun")?;
    let mut now = Instant::now();
    let mut fetch = Fetch::open_in(&dir.0, archive, false, 12).checked()?;
    begin(&mut fetch, &mut now)?;
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Output(large(0))), (b, Piece::Output(large(1)))]);
    assert_eq!(fetch.arrived(a, block, give(large(0))?), Took::Taken);
    wait_for_large(&mut fetch, &mut now);
    now += Duration::from_millis(1);
    assert_eq!(fetch.expire(now), vec![]);
    assert_eq!((fetch.output_height(), fetch.progress()), (Some(12), (5, 2)));
    assert_eq!(fetch.plan(now, &[a, b]), vec![(a, Piece::Output(large(1)))]);
    Ok(())
}

/// Reopening a completed local archive does not need a peer. Briefly
/// holding either the archive or the blocks file does not require a restart.
#[test]
fn an_existing_archive_resumes_after_a_local_lock_is_released() -> TestResult {
    use fly_chain_headers::chain::HeaderChain;
    use fly_chain_headers::Net;
    use fly_chain_state::store::Store;
    use std::sync::atomic::AtomicBool;

    let source = shared();
    let dir = data("unlock-blocks", &source, START)?;
    let net = Net::Automated;
    {
        let source = source.read().checked()?;
        let record = std::fs::read(dir.0.join(TEST_START_FILE)).checked()?;
        let (mut chain, _) = HeaderChain::open(&dir.0, net, &record).checked()?;
        let first = usize::try_from(START.checked_add(1).checked()?).checked()?;
        let last = usize::try_from(ARCHIVE).checked()?;
        chain.offer(source.headers().get(first..=last).checked()?, 2_000_000_000).checked()?;
        assert_eq!(chain.tip().height, ARCHIVE);

        let mut store = Store::begin(&dir.0, source.archive()).checked()?;
        let (total, _) = store.progress();
        for _ in 0..total {
            source.serve_store(&mut store).checked()?;
        }
        assert!(store.finish().is_some());
    }
    let archive = std::fs::OpenOptions::new().read(true).write(true)
        .open(dir.0.join(fly_chain_state::store::FILE_NAME)).checked()?;
    archive.try_lock().checked()?;
    let blocks = std::fs::File::create(dir.0.join(fly_chain_state::blocks::FILE_NAME)).checked()?;
    blocks.try_lock().checked()?;
    let stop = Arc::new(AtomicBool::new(false));
    let (view, _events, worker) = fly_chain::start(
        net, net.genesis_hash(), dir.0.clone(), vec![], fly_chain::Sending::default(), stop.clone(),
    ).checked()?;
    kit::wait_for("the local archive lock", || Ok({
        let view = view.lock().checked()?;
        view.state.is_none() && view.problem.as_deref().is_some_and(|problem| {
            problem.starts_with("the saved archive cannot be read")
                || problem.starts_with("the state file cannot be used")
                || problem == "another process has the state file open"
        })
    }))?;
    drop(archive);
    kit::wait_for("archive reopened with the blocks file busy", || Ok({
        let view = view.lock().checked()?;
        view.state.as_ref().is_some_and(|s| s.complete) && view.blocks.is_none()
    }))?;
    drop(blocks);
    let until = Instant::now() + Duration::from_secs(10);
    let resumed = loop {
        if view.lock().checked()?.blocks.as_ref().is_some_and(|b| b.base == ARCHIVE && b.height == ARCHIVE) {
            break true;
        }
        if Instant::now() >= until { break false; }
        std::thread::sleep(Duration::from_millis(50));
    };
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    assert!(resumed, "the locally verified archive should become usable after both locks are released");
    Ok(())
}

#[test]
fn a_saved_archive_reopens_when_its_header_becomes_available() -> TestResult {
    let source = shared();
    let dir = data("state-ahead-of-headers", &source, START)?;
    {
        let source = source.read().checked()?;
        let mut store = fly_chain_state::store::Store::begin(&dir.0, source.archive()).checked()?;
        while store.wanted() != fly_chain_state::archive::Wanted::Nothing {
            source.serve_store(&mut store).checked()?;
        }
        assert!(store.finish().is_some());
    }
    // A peer that only provides the missing headers suffices. It never has
    // to announce a complete current tip or serve the archived state again.
    let headers = source.read().checked()?.headers();
    let available = usize::try_from(ARCHIVE).checked()?;
    let peer = Node::start(headers.get(..=available).checked()?)?;
    let run = collect(&dir, &[peer.addr], 30)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "collected:", "height")?, available);
    Ok(())
}

#[test]
fn an_interim_archive_leaves_the_saved_archive_until_its_header_arrives() -> TestResult {
    use fly_chain_headers::Net;
    use fly_chain_state::store::{Store, FILE_NAME};
    use std::sync::atomic::AtomicBool;

    let source = Arc::new(RwLock::new(Source::thin(40)));
    let dir = data("interim-archive", &source, START)?;
    let peer = Node::with_state(&source)?; // announce only the first 40 headers
    let (headers, archive) = {
        let mut source = source.write().checked()?;
        source.grow(30);
        let archive = source.archive();
        let mut store = Store::begin(&dir.0, archive.clone()).checked()?;
        while store.wanted() != fly_chain_state::archive::Wanted::Nothing {
            source.serve_store(&mut store).checked()?;
        }
        assert!(store.finish().is_some());
        (source.headers(), archive)
    };
    assert_eq!(archive.height, 50);
    let state_file = dir.0.join(FILE_NAME);
    let saved = std::fs::read(&state_file).checked()?;

    let net = Net::Automated;
    let stop = Arc::new(AtomicBool::new(false));
    let (view, _events, worker) = fly_chain::start(
        net, net.genesis_hash(), dir.0.clone(), vec![peer.addr.to_string()], fly_chain::Sending::default(), stop.clone(),
    ).checked()?;
    let checked = (|| -> TestResult {
        kit::wait_for("an older network archive to open separately", || Ok({
            let view = view.lock().checked()?;
            view.height == 40 && view.state.as_ref().is_some_and(|state| state.height == 20)
        }))?;
        assert_eq!(std::fs::read(&state_file).checked()?, saved);
        assert!(dir.0.join("staged-archive-v1").join(FILE_NAME).is_file());
        peer.set(&headers)?;
        peer.announce()?;
        kit::wait_for("the retained archive to open with its verified header", || Ok({
            let view = view.lock().checked()?;
            view.state.as_ref().is_some_and(|state| state.height == archive.height && state.hash == hash_bytes(&archive)
                && state.complete && state.kept > 0)
                && view.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 70)
        }))?;
        assert_eq!(std::fs::read(&state_file).checked()?, saved);
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked
}


/// A named node supplies headers and advertises a data source. The latter's
/// handshake boasts more work. Its segments are useful, its claim has no vote.
#[test]
fn referred_peer_supplies_state_without_influencing_the_verified_tip() -> TestResult {
    use fly_chain_headers::Net;
    use std::sync::atomic::AtomicBool;

    let source = shared();
    let headers = source.read().checked()?.headers();
    let target = headers.last().checked()?.height;
    let control = Node::start(&headers)?;
    let bulk = Node::bulk_with_claim(&source, u64::MAX)?;
    control.served.referrals.lock().checked()?.push(grin_p2p::PeerAddr(bulk.addr));
    let dir = data("bulk-referral", &source, START)?;
    // Keep the only source of output segments connected until we observe the
    // production view with both peers present. A completed download releases
    // the referral and would hide its influence on the comparison of work.
    let held_output = bulk.served.output_heights.lock().checked()?;
    let stop = Arc::new(AtomicBool::new(false));
    let net = Net::Automated;
    let (view, _events, worker) = fly_chain::start(net, net.genesis_hash(), dir.0.clone(),
        vec![control.addr.to_string()], fly_chain::Sending::default(), stop.clone()).checked()?;
    let mut caught_up = None;
    kit::wait_for("both peers and the verified tip while the archive is incomplete", || {
        let v = view.lock().checked()?;
        if v.peers == 2 && v.height == target && v.state.as_ref().is_some_and(|s| !s.complete) {
            caught_up = Some(v.caught_up);
        }
        Ok(caught_up.is_some())
    })?;
    drop(held_output);
    kit::wait_for("archive supplied by the referral", || {
        Ok(view.lock().checked()?.state.as_ref().is_some_and(|s| s.complete && s.height == ARCHIVE))
    })?;
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    assert_eq!(caught_up, Some(true), "a data source changed the wallet's assessment of verified work");
    assert!(bulk.served.answered.load(Ordering::Relaxed) > 0);
    assert_eq!(control.served.discovery_requests.load(Ordering::Relaxed), 1);
    assert_eq!(bulk.served.discovery_requests.load(Ordering::Relaxed), 0);
    assert_eq!(bulk.served.requests.load(Ordering::Relaxed), 0,
        "the referred peer's work must never trigger GetHeaders");
    Ok(())
}
