//! Following the chain with blocks: the program against nodes that have a
//! real chain of the Grin node's own code behind them. Run with
//! `cargo test --features test-net`.
#![cfg(feature = "test-net")]
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

mod kit;

use fly_chain::follow::{Follow, Got, WINDOW};
use fly_chain::TEST_START_FILE;
use fly_chain_headers::chain::HeaderChain;
use fly_chain_headers::testkit::TestChain;
use fly_chain_headers::{hash_bytes, Net};
use fly_chain_state::testkit::Source;
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level, Posted, Step, Tip, Unknown};
use grin_core::core::pmmr;
use kit::{apply, hex, wait_for, Node, Run, Temp, FLY};
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// A thin chain of 40 blocks on a node that has pruned its files: the
/// state is given out at 20, and the blocks 21 to 40 lead to the tip.
fn chain_of_40() -> Arc<RwLock<Source>> {
    let source = Source::thin(40);
    source.compact();
    Arc::new(RwLock::new(source))
}

fn data(tag: &str, source: &Arc<RwLock<Source>>) -> TestResult<Temp> {
    let t = Temp::new(tag)?;
    let record = TestChain::from_headers(source.read().checked()?.headers()).record(14);
    std::fs::write(t.0.join(TEST_START_FILE), record).checked()?;
    Ok(t)
}

fn number(run: &Run, line: &str, key: &str) -> TestResult<u64> {
    Ok(run.field(line, key)?.parse().checked()?)
}

/// A program not opened for longer than nodes keep their blocks: with no node
/// that has them all, the present state is collected anew beside the old one.
#[test]
fn a_state_left_behind_the_pruning_horizon_is_collected_anew_from_ordinary_nodes() -> TestResult {
    use grin_p2p::Capabilities;
    let source = Arc::new(RwLock::new(Source::thin(40)));
    let ordinary = Capabilities::HEADER_HIST | Capabilities::TXHASHSET_HIST | Capabilities::PIBD_HIST
        | Capabilities::PIBD_HIST_1 | Capabilities::TX_KERNEL_HASH;
    let node = Node::with_services(&source, ordinary)?;
    let t = data("left-behind", &source)?;
    let first = apply(&t, &[node.addr], 60)?;
    assert_eq!((first.code, number(&first, "applied:", "height")?, number(&first, "applied:", "base")?), (0, 40, 20), "{}", first.out);
    let headers = {
        let mut source = source.write().checked()?;
        // The test network carries some twenty range proofs in a segment: the
        // rewards become one output below the archive header.
        source.grow_paying(28);
        let spend: Vec<u64> = (41..=65).collect();
        let fee = 1_000_000_000;
        let whole = grin_core::consensus::REWARD * 25 - u64::from(fee);
        source.mine_with(&[Source::paid_tx(&spend, &[(whole, 2, 1)], fee, None)]);
        source.grow(21);
        // as ordinary nodes do: the blocks up to the archive header are gone there
        source.compact();
        source.headers()
    };
    node.set(&headers)?;
    let later = apply(&t, &[node.addr], 90)?;
    assert_eq!((later.code, number(&later, "applied:", "height")?, number(&later, "applied:", "base")?), (0, 90, 70), "{}", later.out);
    // and the next start begins from the new one, with no node at hand
    let alone = apply(&t, &[], 5)?;
    assert_eq!(number(&alone, "blocks:", "base")?, 70, "{}", alone.out);
    Ok(())
}

/// From the collected state to the tip, every block asked for once; again
/// from the file without asking; on as the chain grows; and over to
/// another branch when the chain moves, taking back what is not on it.
#[test]
fn blocks_are_applied_to_the_tip() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = data("blocks", &source)?;
    let tip = |source: &Arc<RwLock<Source>>| -> TestResult<_> {
        let source = source.read().checked()?;
        let last = &source.blocks.last().checked()?.header;
        Ok((last.height, hex(&hash_bytes(last)), source.unspent_at(last.height).len() as u64))
    };

    let run = apply(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!((number(&run, "blocks:", "base")?, number(&run, "blocks:", "kept")?), (20, 0));
    let (height, hash, unspent) = tip(&source)?;
    assert_eq!(height, 40);
    assert_eq!((number(&run, "applied:", "height")?, run.field("applied:", "hash")?, number(&run, "applied:", "unspent")?), (40, hash, unspent));
    assert_eq!(number(&run, "applied:", "blocks")?, 20);
    assert_eq!(node.served.blocks_asked.load(Ordering::Relaxed), 20, "every block was asked for once");

    // a restart applies the blocks from the file again and asks for none
    let run = apply(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!((number(&run, "blocks:", "kept")?, number(&run, "blocks:", "cut_bytes")?), (20, 0));
    assert_eq!(number(&run, "applied:", "unspent")?, unspent);
    assert_eq!(node.served.blocks_asked.load(Ordering::Relaxed), 20);

    // the chain grows
    source.write().checked()?.grow(5);
    node.set(&source.read().checked()?.headers())?;
    let run = apply(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    let (height, hash, unspent) = tip(&source)?;
    assert_eq!(height, 45);
    assert_eq!((number(&run, "applied:", "height")?, run.field("applied:", "hash")?, number(&run, "applied:", "unspent")?), (45, hash, unspent));
    assert_eq!(node.served.blocks_asked.load(Ordering::Relaxed), 25);

    // The chain moves to another branch that leaves this one at 42: the
    // blocks 43 to 45 are taken back, and the six of the branch applied.
    source.write().checked()?.branch(42, 6);
    node.set(&source.read().checked()?.headers())?;
    let run = apply(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("the chain moved to another branch; the blocks of the old one were taken back"), "{}", run.out);
    let (height, hash, unspent) = tip(&source)?;
    assert_eq!(height, 48);
    assert_eq!((number(&run, "applied:", "height")?, run.field("applied:", "hash")?, number(&run, "applied:", "unspent")?), (48, hash, unspent));
    assert_eq!(number(&run, "blocks:", "kept")?, 25, "the file still held the old branch when it was opened");
    assert_eq!(node.served.blocks_asked.load(Ordering::Relaxed), 31);
    // And the file now holds the new branch. With no node there, the
    // blocks are applied from it all the same - but nobody says that this
    // is the tip, and the program does not say so either.
    let run = apply(&t, &[], 4)?;
    assert_eq!((run.code, number(&run, "blocks:", "kept")?), (1, 28), "{}", run.out);
    assert!(run.out.contains(" blocks=48/48") && run.out.contains("blocks applied to 48;"), "{}", run.out);
    assert!(!run.out.contains("applied:"), "{}", run.out);
    Ok(())
}

#[test]
fn nrd_block_passes_the_real_peer_decoder_and_body_worker() -> TestResult {
    Net::Automated.enter();
    let mut source = Source::thin(25);
    source.grow_paying(4);
    let tx = Source::spend_paid_nrd(26, 10_000_000).checked()?;
    source.mine_with(&[tx]);
    source.grow(10);
    source.compact();
    let source = Arc::new(RwLock::new(source));
    let node = Node::with_state(&source)?;
    let t = data("wire-nrd", &source)?;
    let run = apply(&t, &[node.addr], 30)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "applied:", "height")?, 40);
    assert_eq!(number(&run, "applied:", "maturity_unknown_refusals")?, 0);
    Ok(())
}

/// A node that sends, under a verified header, a block that is not that
/// header's block is left for good; an honest node goes on from there.
#[test]
fn a_node_that_sends_another_block_is_left() -> TestResult {
    let source = chain_of_40();
    let liar = Node::with_state(&source)?;
    liar.served.bend_blocks.store(true, Ordering::Relaxed);
    let t = data("badblock", &source)?;

    let run = apply(&t, &[liar.addr], 12)?;
    assert_eq!(run.code, 1, "{}", run.out);
    // two blocks are asked for at once, both come bent, and either may be looked at first
    assert!(["at 21,", "at 22,"].iter().any(|at| run.out.contains(&format!("for the verified header {at}"))), "{}", run.out);
    assert!(run.out.contains("it was left"), "{}", run.out);
    assert!(run.out.contains("no block has been applied yet"), "the invalid body was rejected while the archive was being built:\n{}", run.out);
    assert!(!run.out.contains(" blocks=21/40"), "{}", run.out);
    assert_eq!(liar.peers.lock().checked()?.len(), 1, "it was not connected to again");
    assert!(liar.served.blocks_asked.load(Ordering::Relaxed) <= 2, "and not asked for more");

    let honest = Node::with_state(&source)?;
    let run = apply(&t, &[liar.addr, honest.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "applied:", "height")?, 40);
    assert_eq!(honest.served.blocks_asked.load(Ordering::Relaxed), 20);
    Ok(())
}

/// The wallet is answered from the blocks that were applied: where to
/// start, block after block, nothing new at the tip, a step back for a
/// block that is not on the chain, a new start for a position below the
/// blocks - and "unknown", never "nothing new", for anything else.
#[test]
fn the_wallet_is_given_the_blocks() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = data("feed", &source)?;
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_string(),
        peers: vec![node.addr.to_string()],
        start_timeout_secs: 30,
        tor_off: false,
        tor_bridges: String::new(), sync_over_tor: false, own_point_digest: None,
    };
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    // before anything is collected: unknown, and no position leads anywhere
    let first = chain.status().checked()?;
    assert!(matches!(first.level, Level::Unknown | Level::Behind | Level::AtTip));
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;

    let (blocks, headers) = {
        let source = source.read().checked()?;
        (source.blocks.clone(), source.headers())
    };
    let tip_of = |height: usize| -> TestResult<Tip> { Ok(Tip { height: height as u64, hash: hash_bytes(headers.get(height).checked()?) }) };
    let status = chain.status().checked()?;
    assert_eq!((status.level, status.tip, status.selected), (Level::AtTip, Some(tip_of(40)?), None), "no tip is called selected");
    assert_eq!((status.confirmed_time, status.k_conf, status.rangeproofs_authenticated), (None, 10, true));

    // a wallet without a position starts at the archive header
    assert_eq!(chain.next(None), Ok(Step::Reanchor(tip_of(20)?)));
    // and is given every block above it, as the block is
    let mut at = tip_of(20)?;
    for height in 21..=40usize {
        let Ok(Step::Block(facts)) = chain.next(Some(at)) else { return Err(TestFailure::new(format_args!("expected verified block {height}"))) };
        let block = blocks.get(height).checked()?;
        assert_eq!((facts.height, facts.hash), (height as u64, hash_bytes(&block.header)));
        let first = (*headers.get(height - 1).checked()?).output_mmr_count();
        assert_eq!(facts.outputs.len(), block.outputs().len());
        for (i, (fact, output)) in facts.outputs.iter().zip(block.outputs()).enumerate() {
            let proof = output.proof();
            assert_eq!(fact.commit, output.commitment().0);
            assert_eq!(fact.proof, (*proof.proof.get(..proof.plen).checked()?).to_vec());
            assert_eq!(fact.pos, pmmr::insertion_to_pmmr_index(first + i as u64));
            assert_eq!(fact.coinbase, output.is_coinbase());
        }
        let inputs: Vec<grin_core::core::CommitWrapper> = block.inputs().into();
        assert_eq!(facts.inputs, inputs.iter().map(|i| i.commitment().0).collect::<Vec<_>>());
        assert_eq!(facts.kernels, block.kernels().iter().map(|k| k.excess.0).collect::<Vec<_>>());
        at = tip_of(height)?;
    }
    assert_eq!(chain.next(Some(at)), Ok(Step::Nothing), "at the tip");

    // a block that is not on the chain: one step back, and again from there
    let strange = Tip { height: 30, hash: [7; 32] };
    assert_eq!(chain.next(Some(strange)), Ok(Step::Rollback { to: 29 }));
    assert!(matches!(chain.next(Some(tip_of(29)?)), Ok(Step::Block(facts)) if facts.height == 30));
    // at the archive header itself, or below it, no step back leads anywhere
    assert_eq!(chain.next(Some(Tip { height: 20, hash: [7; 32] })), Ok(Step::ReanchorForked(tip_of(20)?)));
    assert_eq!(chain.next(Some(tip_of(15)?)), Ok(Step::ReanchorExtending(tip_of(20)?)));
    assert_eq!(chain.next(Some(Tip { height: 15, hash: [7; 32] })), Ok(Step::ReanchorForked(tip_of(20)?)));
    // a position above what has been applied: unknown
    assert_eq!(chain.next(Some(Tip { height: 41, hash: [7; 32] })), Err(Unknown));
    assert_eq!(chain.post(&[1, 2, 3]), Posted::Rejected, "three bytes are not a transaction: refused here, and nothing was sent anywhere");

    // The chain grows, and for a while the node gives out the new header
    // but not the block: the program is behind, and a wallet at the old
    // tip is not told "nothing new".
    node.served.mute_blocks.store(true, Ordering::Relaxed);
    source.write().checked()?.grow(1);
    node.set(&source.read().checked()?.headers())?;
    node.announce()?;
    wait_for("the new header", || Ok(chain.status().is_some_and(|s| s.level == Level::Behind)))?;
    assert_eq!(chain.status().checked()?.tip, Some(at), "what can be handed over ends at the old tip");
    assert_eq!(chain.next(Some(at)), Err(Unknown));
    // then the block comes: the wallet at the old tip is given it
    node.served.mute_blocks.store(false, Ordering::Relaxed);
    let new = (*source.read().checked()?.blocks.get(41).checked()?).header.clone();
    wait_for("the new block", || Ok(chain.status().is_some_and(|s| s.tip.is_some_and(|tip| tip.height == 41))))?;
    assert!(matches!(chain.next(Some(at)), Ok(Step::Block(facts)) if facts.hash == hash_bytes(&new)));
    let text = chain.problem().checked()?;
    assert!(text.contains("blocks applied to the tip, 41") && text.contains("nobody vouches for it"), "{text}");
    Ok(())
}

/// Blocks are asked for ahead and may arrive in any order. One that comes
/// before its turn waits only under the verified header itself; one that
/// nobody asked this peer for is not looked at.
#[test]
fn blocks_out_of_turn() -> TestResult {
    let source = Source::thin(40);
    source.compact();
    let headers = source.headers();
    let dir = Temp::new("follow")?;
    let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &TestChain::from_headers(headers.clone()).record(14)).checked()?;
    chain.offer(headers.get(15..).checked()?, 2_000_000_000).checked()?;
    assert_eq!(chain.tip().height, 40);
    let mut follow = Follow::open(&dir.0, source.collect(), &chain).checked()?;
    assert_eq!((follow.base(), follow.header().height), (20, 20));
    let (a, b): (std::net::SocketAddr, std::net::SocketAddr) = ("127.0.0.1:1".parse().checked()?, "127.0.0.1:2".parse().checked()?);
    let step = Duration::from_millis(300);
    let mut now = std::time::Instant::now();
    let block = |height: usize| source.blocks.get(height).cloned().checked();
    let tip_of = |height: usize| -> TestResult<Tip> { Ok(Tip { height: height as u64, hash: hash_bytes(headers.get(height).checked()?) }) };

    // one request to each peer in a round, the next blocks in order, each
    // by the hash of its verified header
    assert_eq!(follow.plan(now, &chain, &[a, b]), vec![(a, 21, hash_bytes(headers.get(21).checked()?)), (b, 22, hash_bytes(headers.get(22).checked()?))]);
    now += step;
    assert_eq!(follow.plan(now, &chain, &[a, b]), vec![(a, 23, hash_bytes(headers.get(23).checked()?)), (b, 24, hash_bytes(headers.get(24).checked()?))]);
    // from a peer that was not asked for it, and one never asked for
    assert_eq!(follow.arrived(b, block(21)?, &chain), Got::Unasked);
    assert_eq!(follow.arrived(a, block(30)?, &chain), Got::Unasked);
    // The second comes first. Under a header that has the verified hash
    // and says something else it does not wait...
    let mut other = block(22)?;
    other.header.total_kernel_offset = (*headers.get(21).checked()?).total_kernel_offset.clone();
    assert_eq!(follow.arrived(b, other, &chain), Got::Invalid(b));
    // ...asked for again, as it is, it does
    now += step;
    assert_eq!(follow.plan(now, &chain, &[a]), vec![(a, 22, hash_bytes(headers.get(22).checked()?))]);
    assert_eq!(follow.arrived(a, block(22)?, &chain), Got::Taken);
    assert_eq!(follow.arrived(b, block(24)?, &chain), Got::Taken);
    assert_eq!(follow.header().height, 20, "nothing is applied before the first comes");
    // while the wallet stands where the blocks end, short of the tip, it
    // is not told "nothing new"
    assert_eq!(follow.step(Some(tip_of(20)?), &chain, false), Err(Unknown));
    assert_eq!(follow.arrived(a, block(21)?, &chain), Got::Taken);
    assert_eq!(follow.header().height, 22, "the first, and the one that waited behind it");
    assert_eq!(follow.arrived(a, block(23)?, &chain), Got::Taken);
    assert_eq!(follow.header().height, 24);
    assert_eq!(follow.unspent(), source.unspent_at(24).len());
    assert!(matches!(follow.step(Some(tip_of(23)?), &chain, false), Ok(Step::Block(facts)) if facts.height == 24));
    assert_eq!(follow.step(Some(tip_of(24)?), &chain, false), Err(Unknown));
    assert_eq!(follow.step(Some(tip_of(24)?), &chain, true), Ok(Step::Nothing));
    // a window ahead and no more
    now += step;
    let mut asked = Vec::new();
    for _ in 0..40 {
        asked.extend(follow.plan(now, &chain, &[a, b]).into_iter().map(|(_, height, _)| height));
        now += step;
    }
    assert_eq!(asked, (25..25 + 8).collect::<Vec<u64>>(), "four to each of two peers; the window is {WINDOW}");
    // a peer that keeps sending blocks nobody asked it for
    let pushy: std::net::SocketAddr = "127.0.0.1:3".parse().checked()?;
    for _ in 0..fly_chain::schedule::MAX_STRAY {
        assert_eq!(follow.arrived(pushy, block(30)?, &chain), Got::Unasked);
    }
    assert_eq!(follow.arrived(pushy, block(30)?, &chain), Got::Pushy);

    // The header worker has switched; block housekeeping has not run yet.
    // A wallet at the common prefix must wait for the new branch's body.
    let mut alt = TestChain::from_headers(headers.clone()).fork_at(23);
    alt.mine_salted(22, 60, 173);
    let tail = alt.headers.get(24..).checked()?;
    chain.offer(tail, 2_000_000_000).checked()?;
    assert_eq!(chain.hash_at(24), Some(hash_bytes(tail.first().checked()?)));
    assert_ne!(chain.hash_at(24), Some(tip_of(24)?.hash));
    assert!(matches!(follow.step(Some(tip_of(23)?), &chain, false), Err(Unknown)));
    // A legitimate answer can cross the branch change, including after the
    // same peer was asked again for a different hash at the same height.
    assert_eq!(follow.arrived(a, block(25)?, &chain), Got::Unasked);
    assert_eq!(follow.rewind(&chain), 1);
    let first = follow.plan(now, &chain, &[a,b]);
    let sender = first.iter().find(|(_, h, _)| *h == 25).checked()?.0;
    assert_eq!(follow.arrived(sender, block(25)?, &chain), Got::Unasked);
    let following = follow.plan(now + step, &chain, &[a,b]);
    assert!(following.iter().all(|(_, h, _)| *h != 25), "the new request is still outstanding");


    Ok(())
}

#[test]
fn missing_local_maturity_stops_body_application_without_blaming_its_source() -> TestResult {
    let source = Source::thin(40);
    let headers = source.headers();
    let dir = Temp::new("blocked-maturity")?;
    // The ordinary next block is valid on the source's chain. This client
    // has its predecessor, but not the separate maturity header.
    let record = TestChain::from_headers(headers.clone()).record(20);
    let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).checked()?;
    chain.offer(headers.get(21..).checked()?, 2_000_000_000).checked()?;
    assert!(chain.header_at(18).checked()?.is_none());
    let mut follow = Follow::open(&dir.0, source.collect(), &chain).checked()?;
    let peer = "127.0.0.1:1".parse().checked()?;
    let now = std::time::Instant::now();
    assert!(follow.plan(now, &chain, &[peer]).iter().any(|(_, height, _)| *height == 21));
    let block = source.blocks.get(21).checked()?.clone();
    let before = follow.file_len();
    assert_eq!(follow.arrived(peer, block, &chain), Got::MaturityUnknown(21));
    assert_eq!(follow.header().height, 20);
    assert_eq!(follow.file_len(), before);
    let later = now + Duration::from_secs(180);
    assert!(follow.expire(later).is_empty());
    assert!(follow.plan(later, &chain, &[peer]).is_empty());
    Ok(())
}

/// While there is much to fetch - the state, a long run of blocks - more
/// nodes are kept connected than otherwise: no node is asked faster, there
/// are more of them to ask. With everything on file and nothing to fetch,
/// three are enough.
#[test]
fn more_nodes_are_asked_while_there_is_much_to_fetch() -> TestResult {
    let source = chain_of_40();
    let six = || (0..6).map(|_| Node::with_state(&source)).collect::<TestResult<Vec<Node>>>();
    let addrs = |nodes: &[Node]| nodes.iter().map(|node| node.addr).collect::<Vec<std::net::SocketAddr>>();
    let connected = |nodes: &[Node]| nodes.iter().map(|node| node.peers.lock().map(|peers| peers.len()).checked()).collect::<TestResult<Vec<_>>>();

    // The state is wanted, and no node gives a piece of it: within four
    // seconds - long before any of them is left for its silence - all six
    // are connected to.
    let silent = six()?;
    silent.iter().for_each(|node| node.served.limit.store(0, Ordering::Relaxed));
    let run = kit::collect(&data("manysilent", &source)?, &addrs(&silent), 4)?;
    assert_eq!(run.code, 1, "{}", run.out);
    assert_eq!(connected(&silent)?, vec![1; 6], "the state is wanted");

    // The state is on file - collected from one node that gave no blocks -
    // and twenty blocks are to be fetched: all of six fresh nodes.
    let t = data("many", &source)?;
    let first = Node::with_state(&source)?;
    first.served.mute_blocks.store(true, Ordering::Relaxed);
    assert_eq!(kit::collect(&t, &[first.addr], 60)?.code, 0);
    let nodes = six()?;
    let run = apply(&t, &addrs(&nodes), 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!((number(&run, "state:", "kept")?, number(&run, "blocks:", "kept")?, number(&run, "applied:", "height")?), (4, 0, 40));
    assert_eq!(connected(&nodes)?, vec![1; 6], "twenty blocks are wanted");

    // again, from the files: nothing to fetch
    let run = apply(&t, &addrs(&nodes), 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "blocks:", "kept")?, 20);
    // The fixture retains even closed sessions. A tip survey may open one
    // short session for this loopback group, outside the download pool.
    let counts = run.out.lines().filter(|line| line.contains(" nodes_at="))
        .flat_map(str::split_whitespace)
        .filter_map(|field| field.strip_prefix("peers="))
        .map(str::parse::<usize>)
        .collect::<Result<Vec<_>, _>>().checked()?;
    assert_eq!(counts.iter().max(), Some(&3), "{}", run.out);
    assert_eq!(counts.last(), Some(&3), "{}", run.out);
    let now = connected(&nodes)?;
    let probes = nodes.iter().map(Node::requests).sum::<usize>();
    assert!(probes <= 1, "repeated header requests with a local tip: {probes}");
    // The survey starts 1.5 s in, just as this run ends: its session may be
    // closed before the request it was opened for is sent.
    let extra = now.iter().sum::<usize>().checked_sub(6 + 3).checked()?;
    assert!((probes..=1).contains(&extra), "unexpected handshake: {now:?} probes={probes}\n{}", run.out);
    Ok(())
}

/// A node that keeps silent about blocks does not hold the others up: the
/// block whose turn it is goes to a second node as well after a moment,
/// long before the request to the silent one times out, and the blocks go
/// on from there.
#[test]
fn a_silent_node_holds_nothing_up() -> TestResult {
    let source = chain_of_40();
    let t = data("hedge", &source)?;
    let first = Node::with_state(&source)?;
    first.served.mute_blocks.store(true, Ordering::Relaxed);
    assert_eq!(kit::collect(&t, &[first.addr], 60)?.code, 0);
    // one node keeps silent about every block, one answers
    let (silent, honest) = (Node::with_state(&source)?, Node::with_state(&source)?);
    silent.served.mute_blocks.store(true, Ordering::Relaxed);
    let began = std::time::Instant::now();
    let run = apply(&t, &[silent.addr, honest.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(number(&run, "applied:", "height")?, 40);
    // twenty blocks; a request times out after three seconds in this
    // build, a second node is asked after one
    let took = began.elapsed();
    assert!(silent.served.blocks_asked.load(Ordering::Relaxed) >= 1, "the silent one was asked");
    assert!(took < std::time::Duration::from_secs(25), "{took:?}\n{}", run.out);
    Ok(())
}

/// An unmodified Grin peer serves the entire header chain (no authored
/// starting point or provider), state segments and every block after A.
// The CLI exits at the tip and may cancel a still-running export. Only a
// verified pair and a durable receipt allow retirement of the old journal.
fn reopen_until_transferred(t: &Temp, node: &Node) -> TestResult {
    let prefix = t.0.join("autonomous-prefix-v1");
    let index = prefix.join("autonomous-index-v1.bin");
    let snapshot = prefix.join("autonomous-verifier-v1.bin");
    let config = Config {
        network: Net::Automated.tag(),
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_string(),
        peers: vec![node.addr.to_string()],
        start_timeout_secs: 30,
        tor_off: true,
        tor_bridges: String::new(), sync_over_tor: false, own_point_digest: None,
    };
    let mut restarted = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("restarted wallet reaches the checked tip", || Ok(restarted.status().is_some_and(|s|
        s.level == Level::AtTip && s.tip.is_some_and(|tip| tip.height == 40))))?;
    wait_for("durable background transfer and index retirement", || {
        let status = fly_chain::genesis_transfer_status(Net::Automated, &t.0).checked()?;
        Ok(status.get("state").and_then(serde_json::Value::as_str) == Some("ready")
            && !index.exists() && !snapshot.exists() && !t.0.join("autonomous-headers-v1.bin").exists())
    })?;
    Ok(())
}

#[test]
fn autonomous_genesis_pibd_and_restart_on_an_ordinary_node() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = Temp::new("genesis-pibd")?;
    fly_paycore_chain_port::bootstrap::schedule(&t.0, Net::Automated.tag()).checked()?;
    let run = apply(&t, &[node.addr], 180)?;
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.out.contains("headers checked from network genesis"), "{}", run.out);
    let history = t.0.join("autonomous-headers-v1.bin");
    let manifest = t.0.join("autonomous-compact-v1.bin");
    assert!(manifest.is_file());
    assert!(!history.exists(), "the full journal must have been retired");
    // Establish the published pair before simulating a crash during cleanup.
    reopen_until_transferred(&t, &node)?;
    assert_eq!(std::fs::read_dir(t.0.join("history-exports")).checked()?.count(), 1);
    std::fs::write(&history, b"stale intermediate journal").checked()?;
    let before = node.requests();
    reopen_until_transferred(&t, &node)?;
    assert!(!history.exists());
    assert_eq!(node.requests(), before, "no history downloaded again");
    let raw = t.0.join("autonomous-live").join(fly_chain_headers::chain::FILE_NAME);
    std::fs::write(&raw, b"broken published tail magic").checked()?;
    let rejected = apply(&t, &[node.addr], 10)?;
    assert_ne!(rejected.code, 0);
    assert_eq!(std::fs::read(raw).checked()?, b"broken published tail magic");
    assert!(!history.exists(), "no implicit fallback");
    Ok(())
}

#[test]
fn genesis_rotation_waits_for_applied_bodies_on_the_same_branch() -> TestResult {
    use std::sync::atomic::AtomicBool;

    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = Temp::new("genesis-body-lag")?;
    let net = Net::Automated;
    fly_paycore_chain_port::bootstrap::schedule(&t.0, net.tag()).checked()?;
    let first = apply(&t, &[node.addr], 90)?;
    assert_eq!(first.code, 0, "{}", first.out);

    let stop = Arc::new(AtomicBool::new(false));
    let (view, events, worker) = fly_chain::start(
        net, net.genesis_hash(), t.0.clone(), vec![node.addr.to_string()], fly_chain::Sending::default(), stop.clone(),
    ).checked()?;
    let checked = (|| -> TestResult {
        wait_for("the existing archive and applied bodies", || Ok({
            view.lock().checked()?.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 40)
        }))?;
        node.served.mute_blocks.store(true, Ordering::Relaxed);
        source.write().checked()?.grow(40);
        let headers = source.read().checked()?.headers();
        node.set(&headers)?;
        node.announce()?;
        // The tip can be published before the checkpoint rotation is durable
        // (for example while a local write is retried). Never allow the start
        // to outrun the applied bodies, including those intermediate views.
        wait_for("headers and rotation capped at the applied bodies", || {
            let current = view.lock().checked()?;
            assert!(current.start <= 37, "lost maturity context while bodies were paused");
            Ok(current.height == 80 && current.start == 37)
        })?;
        {
            let view = view.lock().checked()?;
            // The normal rotation target for tip 80 is 57, beyond the applied
            // height. The capped rotation must retain its maturity context.
            assert_eq!(view.start, 37);
            let blocks = view.blocks.as_ref().checked()?;
            assert_eq!((blocks.base, blocks.height, blocks.at_tip), (20, 40, false));
        }
        node.served.mute_blocks.store(false, Ordering::Relaxed);
        wait_for("the bodies to catch up without replacing the archive", || Ok({
            let view = view.lock().checked()?;
            view.start == 57 && view.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 80)
        }))?;
        let final_view = view.lock().checked()?;
        let blocks = final_view.blocks.as_ref().checked()?;
        assert_eq!(blocks.base, 20);
        assert_eq!(blocks.hash, hash_bytes(headers.last().checked()?));
        assert_eq!(final_view.maturity_unknown_refusals, 0);
        drop(final_view);

        // A wallet was idle at the original archive while bodies and the
        // compact point advanced. It can read the whole verified suffix.
        let mut feed = fly_chain::feed::Feed::new(view.clone(), events);
        let mut at = Tip { height: 20, hash: hash_bytes(headers.get(20).checked()?) };
        for expected in headers.iter().skip(21) {
            let step = feed.next(Some(at)).checked()?;
            let Step::Block(block) = step else {
                return Err(TestFailure::new(format_args!("expected block {}, got {step:?}", expected.height)));
            };
            assert_eq!((block.height, block.hash), (expected.height, hash_bytes(expected)));
            at = Tip { height: block.height, hash: block.hash };
        }
        assert_eq!(feed.next(Some(at)).checked()?, Step::Nothing);
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked
}

#[test]
fn the_live_follower_uses_the_new_archive_when_the_old_branch_ends_before_it() -> TestResult {
    use std::sync::atomic::AtomicBool;

    let source = Arc::new(RwLock::new(Source::thin(40)));
    let node = Node::with_state(&source)?;
    let dir = Temp::new("archive-branch-transition")?;
    let net = Net::Automated;
    fly_paycore_chain_port::bootstrap::schedule(&dir.0, net.tag()).checked()?;
    let first = apply(&dir, &[node.addr], 90)?;
    assert_eq!(first.code, 0, "{}", first.out);

    let state_file = dir.0.join(fly_chain_state::store::FILE_NAME);
    let bodies_file = dir.0.join(fly_chain_state::blocks::FILE_NAME);
    let (old_state, old_bodies) = (std::fs::read(&state_file).checked()?, std::fs::read(&bodies_file).checked()?);
    let stop = Arc::new(AtomicBool::new(false));
    let (view, events, worker) = fly_chain::start(
        net, net.genesis_hash(), dir.0.clone(), vec![node.addr.to_string()], fly_chain::Sending::default(), stop.clone(),
    ).checked()?;
    let checked = (|| -> TestResult {
        wait_for("the initial applied archive", || Ok({
            view.lock().checked()?.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 40)
        }))?;
        let mut feed = fly_chain::feed::Feed::new(view.clone(), events);
        let old_tip = feed.status().checked()?.tip.checked()?;
        let old_anchor = Tip { height: 20, hash: hash_bytes(&source.read().checked()?.archive()) };
        node.served.limit.store(0, Ordering::Relaxed);
        let (headers, archive) = {
            let mut source = source.write().checked()?;
            source.branch(18, 26);
            (source.headers(), source.archive())
        };
        node.set(&headers)?;
        node.announce()?;
        let tip = hash_bytes(headers.last().checked()?);
        wait_for("the new headers before the new archive is ready", || Ok({
            let view = view.lock().checked()?;
            view.hash == tip && view.blocks.is_none()
                && view.state.as_ref().is_some_and(|state| state.hash == hash_bytes(&archive) && !state.complete)
        }))?;
        assert_eq!(feed.status().checked()?.level, Level::Unknown);
        assert_eq!(feed.next(Some(old_tip)), Err(Unknown));
        assert_eq!(std::fs::read(&state_file).checked()?, old_state);
        assert_eq!(std::fs::read(&bodies_file).checked()?, old_bodies);
        node.served.limit.store(usize::MAX, Ordering::Relaxed);
        wait_for("the same worker to apply the new branch", || Ok({
            view.lock().checked()?.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.hash == tip)
        }))?;
        assert_eq!(feed.next(Some(old_tip)).checked()?, Step::Rollback { to: 39 });
        assert_eq!(feed.next(Some(old_anchor)).checked()?, Step::ReanchorForked(Tip { height: 20, hash: hash_bytes(&archive) }));
        assert_eq!(std::fs::read(&state_file).checked()?, old_state);
        assert_eq!(std::fs::read(&bodies_file).checked()?, old_bodies);
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked?;
    let reopened = apply(&dir, &[], 5)?;
    assert_eq!(reopened.code, 1, "{}", reopened.out);
    assert_eq!(number(&reopened, "blocks:", "kept")?, 24);
    Ok(())
}

/// Once nodes give their state out far enough above the state the blocks
/// are followed from, the state is collected there anew beside the old
/// one. It takes the old one's place when the blocks above it have been
/// applied to it too, and only then are the old files removed. A wallet
/// that has not read up to the new archive header holds all of that back;
/// one at the tip notices nothing. A restart begins from the new state.
#[test]
fn the_state_is_collected_anew_when_the_archive_is_far_ahead() -> TestResult {
    use std::sync::atomic::AtomicBool;

    let source = Arc::new(RwLock::new(Source::thin(40)));
    let node = Node::with_state(&source)?;
    let dir = data("rolled-state", &source)?;
    let net = Net::Automated;
    let root_state = dir.0.join(fly_chain_state::store::FILE_NAME);
    let root_bodies = dir.0.join(fly_chain_state::blocks::FILE_NAME);
    let rolled = dir.0.join("rolled-archive-v1");
    // the first state and its blocks, as an earlier run leaves them
    let first = apply(&dir, &[node.addr], 60)?;
    assert_eq!((first.code, number(&first, "blocks:", "base")?), (0, 20), "{}", first.out);
    let (old_state, old_bodies) = (std::fs::read(&root_state).checked()?, std::fs::read(&root_bodies).checked()?);
    let stop = Arc::new(AtomicBool::new(false));
    // 20 blocks instead of a week's worth. The test network carries only
    // small segments, and every block mined on top of the thin chain leaves
    // one more range proof in the state: the new archive header stays low.
    let sending = fly_chain::Sending { roll_after: Some(20), ..Default::default() };
    let (view, events, worker) = fly_chain::start(
        net, net.genesis_hash(), dir.0.clone(), vec![node.addr.to_string()], sending, stop.clone(),
    ).checked()?;
    let checked = (|| -> TestResult {
        let at_tip = |height: u64, base: u64| -> TestResult<bool> {
            Ok(view.lock().checked()?.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == height && blocks.base == base))
        };
        let grow = |count: u64| -> TestResult<Vec<grin_core::core::BlockHeader>> {
            let headers = {
                let mut source = source.write().checked()?;
                source.grow(count);
                source.headers()
            };
            node.set(&headers)?;
            node.announce()?;
            Ok(headers)
        };
        wait_for("the first state and its blocks", || at_tip(40, 20))?;
        let mut feed = fly_chain::feed::Feed::new(view.clone(), events);
        let old_anchor = Tip { height: 20, hash: hash_bytes(&source.read().checked()?.archive()) };
        let read_to = |feed: &mut fly_chain::feed::Feed, mut at: Tip, limit: u64| -> TestResult<Tip> {
            while at.height < limit {
                match feed.next(Some(at)).checked()? {
                    Step::Block(facts) => at = Tip { height: facts.height, hash: facts.hash },
                    Step::Nothing => break,
                    other => return Err(TestFailure::new(format_args!("unexpected step {other:?}"))),
                }
            }
            Ok(at)
        };
        // the wallet has read to 35
        let wallet = read_to(&mut feed, old_anchor, 35)?;
        assert_eq!(wallet.height, 35);

        // Nodes give their state out at 30 now: not yet 20 above the state at 20.
        grow(10)?;
        wait_for("the blocks to 50", || at_tip(50, 20))?;
        std::thread::sleep(Duration::from_secs(2));
        assert!(at_tip(50, 20)? && !rolled.exists(), "the archive header is not far enough ahead yet");

        // At 40 they are. But the wallet still stands at 35, below it.
        let headers = grow(10)?;
        wait_for("the blocks to 60", || at_tip(60, 20))?;
        std::thread::sleep(Duration::from_secs(2));
        assert!(at_tip(60, 20)? && !rolled.exists(), "nothing moves under a wallet that reads below the new archive header");
        assert!(root_state.exists() && root_bodies.exists());

        // The wallet reads on to the tip, and the state is collected anew.
        let wallet = read_to(&mut feed, wallet, u64::MAX)?;
        assert_eq!(wallet.height, 60);
        wait_for("the state collected anew to take over", || at_tip(60, 40))?;
        let new_anchor = Tip { height: 40, hash: hash_bytes(headers.get(40).checked()?) };
        {
            let view = view.lock().checked()?;
            let state = view.state.as_ref().checked()?;
            assert!(state.complete && (state.height, state.hash) == (new_anchor.height, new_anchor.hash));
        }
        assert_eq!(feed.next(Some(wallet)), Ok(Step::Nothing));
        // the blocks above the new header are served from the new file
        let at_50 = Tip { height: 50, hash: hash_bytes(headers.get(50).checked()?) };
        let Ok(Step::Block(facts)) = feed.next(Some(at_50)) else { return Err(TestFailure::new("expected block 51")) };
        assert_eq!((facts.height, facts.hash), (51, hash_bytes(headers.get(51).checked()?)));
        // and a wallet from below it is sent to the new archive header
        assert_eq!(feed.next(Some(old_anchor)), Ok(Step::ReanchorExtending(new_anchor)));
        assert_eq!((root_state.exists(),root_bodies.exists()),(cfg!(feature="gs11"),cfg!(feature="gs11")));
        assert!(rolled.join("live-archive").is_file() && rolled.join(fly_chain_state::store::FILE_NAME).is_file());
        let status = feed.checkpoint_control(r#"{"action":"status"}"#).checked()?;
        assert_eq!(serde_json::from_str::<serde_json::Value>(&status).checked()?["archive_storage_error"], false);

        // new blocks are asked for and applied as before
        grow(3)?;
        wait_for("the blocks after the change", || at_tip(63, 40))?;
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked?;

    // A run that ended after the new state took over and before the old
    // files were removed leaves both. A restart finds the new state and
    // its blocks, with or without a node, and removes the old files then.
    std::fs::write(&root_state, old_state).checked()?;
    std::fs::write(&root_bodies, old_bodies).checked()?;
    let alone = apply(&dir, &[], 5)?;
    assert_eq!((alone.code, number(&alone, "blocks:", "base")?, number(&alone, "blocks:", "kept")?), (1, 40, 23), "{}", alone.out);
    assert_eq!((root_state.exists(),root_bodies.exists()),(cfg!(feature="gs11"),cfg!(feature="gs11")));
    let again = apply(&dir, &[node.addr], 60)?;
    assert_eq!(again.code, 0, "{}", again.out);
    assert_eq!((number(&again, "applied:", "height")?, number(&again, "applied:", "base")?), (63, 40));
    assert_eq!(root_state.exists(),cfg!(feature="gs11"));
    Ok(())
}

#[test]
fn two_automatic_archive_moves_reopen_the_same_tip_without_peers() -> TestResult {
    use std::sync::atomic::AtomicBool;

    // One real, already mined chain. Only the serving node's advertised
    // head changes. Each PIBD archive and each expected hash is from it.
    // AutomatedTesting permits a rangeproof frame body of only 62,304
    // bytes. After 20 use coinbase-only blocks so the third PIBD response
    // still fits on the unmodified reference network.
    let mut real = Source::thin(20);
    real.grow(50);
    let source = Arc::new(RwLock::new(real));
    let headers = source.read().checked()?.headers();
    let peer = Node::with_state(&source)?;
    let advance_peer = |height: usize| -> TestResult {
        let header = headers.get(height).checked()?;
        source.write().checked()?.chain.reset_chain_head(grin_chain::Tip::from_header(header), true).checked()?;
        peer.set(&headers[..=height])?;
        peer.announce()
    };
    advance_peer(40)?;
    let dir = data("two-automatic-archive-moves", &source)?;
    let net = Net::Automated;
    let stop = Arc::new(AtomicBool::new(false));
    let sending = fly_chain::Sending { roll_after: Some(10), ..Default::default() };
    let (address,traffic)=kit::traffic::metered(peer.addr)?;
    let started=std::time::Instant::now();
    let (view, _events, worker) = fly_chain::start(net, net.genesis_hash(), dir.0.clone(),
        vec![address.to_string()], sending, stop.clone()).checked()?;
    let checked = (|| -> TestResult {
        let mut previous_segments = 0;
        for (height, base, folder) in [(40, 20, ""), (50, 30, "rolled-archive-v1"), (60, 40, "staged-archive-v1"), (70, 50, "rolled-archive-v1")] {
            if height > 40 { advance_peer(height)?; }
            let hash = hash_bytes(headers.get(base).checked()?);
            let tip = hash_bytes(headers.get(height).checked()?);
            let mut last=std::time::Instant::now();
            wait_for("verified archive and replayed blocks", || {
                let view = view.lock().checked()?;
                if last.elapsed() >= Duration::from_secs(8) {
                    println!("waiting_for={height} peers={} archive={:?} blocks={:?} traffic={:?}",
                        view.peers, view.state.as_ref().map(|s|s.height),
                        view.blocks.as_ref().map(|b|(b.base,b.height,b.at_tip)), *traffic.lock().checked()?);
                    last=std::time::Instant::now();
                }
                Ok(view.state.as_ref().is_some_and(|s| s.complete && s.height == base as u64 && s.hash == hash)
                    && view.blocks.as_ref().is_some_and(|b| b.at_tip && b.base == base as u64
                        && b.height == height as u64 && b.hash == tip))
            })?;
            let archive = dir.0.join(folder);
            let (stored_height, stored_hash) = fly_chain_state::store::Store::peek(&archive).checked()?.checked()?;
            assert_eq!((stored_height, stored_hash.as_bytes()), (base as u64, hash.as_slice()));
            if !folder.is_empty() {
                assert_eq!(std::fs::read_to_string(archive.join("live-archive")).checked()?,
                    format!("{base} {}\n", hex(&hash)));
            }
            let answered = peer.served.answered.load(Ordering::Relaxed);
            let stats=*traffic.lock().checked()?;
            println!("height={height} elapsed_ms={} cumulative_tx_rx={stats:?}",started.elapsed().as_millis());
            assert_eq!(stats.repeated_blocks,0);
            assert_eq!(stats.blocks[0].frames,height as u64-20);
            assert_eq!(stats.blocks[1].frames,stats.blocks[0].frames);
            if cfg!(feature="gs11") && height>40 {
                assert_eq!(stats.segments[0].frames,previous_segments as u64);
                assert_eq!(stats.segments[1].frames,previous_segments as u64);
                assert_eq!(answered,previous_segments,"local move requested segments");
                assert!(archive.join("gs11-compact-v1.bin").is_file());
            } else {
                assert!(answered > previous_segments, "PIBD expected");
            }
            println!("height={height} total_blocks={} total_segment_requests={}",peer.served.blocks_asked.load(Ordering::Relaxed),peer.served.asked.load(Ordering::Relaxed));
            println!("archive_base={base} archive_hash={} applied_tip={height} applied_hash={} pibd_segments={}",
                hex(&hash), hex(&tip), answered - previous_segments);
            previous_segments = answered;
        }
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked?;
    drop(peer);

    let reopened = apply(&dir, &[], 6)?;
    assert_eq!(reopened.code, 1, "offline startup should time out waiting for peers: {}", reopened.out);
    assert_eq!(number(&reopened, "blocks:", "base")?, 50);
    assert_eq!(number(&reopened, "blocks:", "kept")?, 20);
    let hash = reopened.field("state:", "hash")?;
    assert_eq!(hash, hex(&hash_bytes(headers.get(50).checked()?)));
    let tip = reopened.field("timeout:", "hash")?;
    assert_eq!(tip, hex(&hash_bytes(headers.get(70).checked()?)));
    if cfg!(feature="gs11") {
        // Optionally run the ordinary reader built with GS-11 disabled.
        if let Some(binary) = std::env::var_os("GS11_DISABLED_READER") {
            let output = std::process::Command::new(binary)
                .args(["blocks", "--network", "automated", "--data"]).arg(&dir.0)
                .args(["--seconds", "5", "--steady", "6"]).output().checked()?;
            let read = Run { code: output.status.code().unwrap_or(-1),
                out: format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)) };
            assert_eq!(number(&read,"blocks:","base")?,50,"{}",read.out);
            assert_eq!(number(&read,"blocks:","kept")?,20);
            println!("disabled_reader_base=50 kept=20");
        }
        let marker=dir.0.join("rolled-archive-v1/live-archive");
        let published=std::fs::read(&marker).checked()?;
        std::fs::write(&marker,b"incomplete").checked()?;
        let before=apply(&dir,&[],5)?;
        assert_eq!(number(&before,"blocks:","base")?,40);
        assert_eq!(number(&before,"blocks:","kept")?,30);
        println!("incomplete_marker_fallback_base=40 kept=30");
        std::fs::write(&marker,published).checked()?;
        // A bad newest generation cannot outrank the preceding verified slot.
        let file=dir.0.join("rolled-archive-v1/gs11-compact-v1.bin");
        let mut bytes=std::fs::read(&file).checked()?;
        bytes.truncate(bytes.len()/2);
        std::fs::write(&file,bytes).checked()?;
        let backup=apply(&dir,&[],5)?;
        assert_eq!(number(&backup,"blocks:","base")?,40,"{}",backup.out);
        // The previous generation continued following through 70 while 50 was prepared.
        assert_eq!(number(&backup,"blocks:","kept")?,30);
        assert_eq!(backup.field("timeout:","hash")?,tip);
        println!("corrupt_newest_fallback_base=40 kept=30 tip=70");
    }
    println!("offline_restart_base=50 archive_hash={hash} recovered_blocks=20 header_tip=70 header_hash={tip}");
    Ok(())
}


#[cfg(feature="gs11")]
#[test]
fn gs11_missing_local_coverage_reverts_to_standard_segments() -> TestResult {
    restart_then_move(true)
}

#[cfg(feature = "gs11")]
#[test]
fn gs11_mid_interval_restart_keeps_all_locally_checked_blocks() -> TestResult {
    restart_then_move(false)
}

#[cfg(feature = "gs11")]
fn restart_then_move(damage: bool) -> TestResult {
    use std::sync::atomic::AtomicBool;
    let source = Arc::new(RwLock::new(Source::thin(40)));
    let peer = Node::with_state(&source)?;
    let dir = data("gs11-mid-interval", &source)?;
    let first = apply(&dir, &[peer.addr], 60)?;
    assert_eq!(first.code, 0, "{}", first.out);
    assert_eq!(number(&first, "blocks:", "base")?, 20);
    let before = peer.served.answered.load(Ordering::Relaxed);
    let before_bodies = peer.served.blocks_asked.load(Ordering::Relaxed);
    {
        let mut chain = source.write().checked()?;
        chain.grow(5);
        peer.set(&chain.headers())?;
    }
    let net = Net::Automated;
    let stop = Arc::new(AtomicBool::new(false));
    let sending = fly_chain::Sending { roll_after: Some(10), ..Default::default() };
    let (view, _events, worker) = fly_chain::start(net, net.genesis_hash(), dir.0.clone(),
        vec![peer.addr.to_string()], sending, stop.clone()).checked()?;
    let checked = (|| -> TestResult {
        let ready = |base,height| -> TestResult<bool> {
            Ok(view.lock().checked()?.blocks.as_ref().is_some_and(|b| b.base==base && b.at_tip && b.height==height))
        };
        wait_for("verified archive after restart", || ready(20,45))?;
        assert_eq!(peer.served.answered.load(Ordering::Relaxed), before);
        if damage {
            // Simulate losing the disk copy while a verified live state still exists.
            std::fs::OpenOptions::new().write(true).open(dir.0.join("state.dat")).checked()?.set_len(48).checked()?;
        }
        let headers = {
            let mut chain=source.write().checked()?;
            chain.grow(5);
            chain.headers()
        };
        peer.set(&headers)?;
        peer.announce()?;
        wait_for("verified replacement", || ready(30,50))?;
        let after=peer.served.answered.load(Ordering::Relaxed);
        assert_eq!(after > before, damage);
        assert_eq!(peer.served.blocks_asked.load(Ordering::Relaxed) - before_bodies, 10);
        assert_eq!(dir.0.join("rolled-archive-v1/gs11-compact-v1.bin").is_file(), !damage);
        println!("coverage_missing={damage} fallback_pibd_segments={}",after-before);
        Ok(())
    })();
    stop.store(true,Ordering::Relaxed);
    worker.join().checked()?;
    checked?;
    drop(peer);
    let again = apply(&dir,&[],5)?;
    assert_eq!(number(&again,"blocks:","base")?,30);
    assert_eq!(number(&again,"blocks:","kept")?,20);
    Ok(())
}

#[test]
fn a_failed_live_marker_preserves_the_previous_archive_for_an_offline_restart() -> TestResult {
    use fly_chain_state::{archive::Wanted, store::Store};
    use std::fs;
    use std::sync::atomic::AtomicBool;

    let source = Arc::new(RwLock::new(Source::thin(40)));
    let dir = data("archive-marker-failure", &source)?;
    let peer = Node::with_state(&source)?;
    let first = apply(&dir, &[peer.addr], 60)?;
    assert_eq!((first.code, number(&first, "blocks:", "base")?), (0, 20), "{}", first.out);
    let state = dir.0.join(fly_chain_state::store::FILE_NAME);
    let bodies = dir.0.join(fly_chain_state::blocks::FILE_NAME);
    let previous_state = fs::read(&state).checked()?;
    let previous_bodies = fs::read(&bodies).checked()?;
    let staged = dir.0.join("staged-archive-v1");
    {
        let mut source = source.write().checked()?;
        source.grow(20);
        let archive = source.archive();
        assert_eq!(archive.height, 40);
        let mut store = Store::begin(&staged, archive).checked()?;
        while store.wanted() != Wanted::Nothing {
            source.serve_store(&mut store).checked()?;
        }
        assert!(store.finish().is_some());
    }
    // Let startup select the unmarked staged archive; hold its blocks file
    // until the older verified archive is back in place for retirement.
    let saved = dir.0.join("old-state-for-test");
    fs::rename(&state, &saved).checked()?;
    let lock = fs::File::create(staged.join(fly_chain_state::blocks::FILE_NAME)).checked()?;
    lock.try_lock().checked()?;
    fs::create_dir(staged.join("live-archive")).checked()?;
    let stop = Arc::new(AtomicBool::new(false));
    let net = Net::Automated;
    let (view, events, worker) = fly_chain::start(
        net, net.genesis_hash(), dir.0.clone(), vec![peer.addr.to_string()], Default::default(), stop.clone(),
    ).checked()?;
    let checked = (|| -> TestResult {
        wait_for("the staged state to be verified", || Ok(view.lock().checked()?.state.as_ref()
            .is_some_and(|s| s.complete && s.height == 40)))?;
        fs::rename(&saved, &state).checked()?;
        drop(lock);
        wait_for("the attempt to activate the staged archive", || {
            let view = view.lock().checked()?;
            Ok(view.blocks.is_some() || view.problem.as_deref()
                .is_some_and(|msg| msg.starts_with("the active archive cannot be made durable")))
        })?;
        assert!(view.lock().checked()?.blocks.is_none());
        assert!(view.lock().checked()?.peers > 0, "a failed local commit must not disconnect the peer");
        let (reply, status) = std::sync::mpsc::sync_channel(1);
        events.send(fly_chain::adapter::Event::CheckpointControl {
            request: r#"{"action":"status"}"#.into(), reply,
        }).checked()?;
        let answer = status.recv_timeout(Duration::from_secs(5)).checked()?.checked()?;
        assert_eq!(serde_json::from_str::<serde_json::Value>(&answer).checked()?["archive_storage_error"], true);
        assert_eq!(fs::read(&state).checked()?, previous_state);
        assert_eq!(fs::read(&bodies).checked()?, previous_bodies);
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked?;

    // A pre-upgrade crash could also leave a truncated marker in this slot.
    // Its existence alone must not override the previous verified archive.
    let marker = staged.join("live-archive");
    fs::remove_dir(&marker).checked()?;
    fs::write(marker, b"40 ").checked()?;
    let alone = apply(&dir, &[], 5)?;
    assert_eq!((alone.code, number(&alone, "blocks:", "base")?, number(&alone, "blocks:", "kept")?),
        (1, 20, 20), "{}", alone.out);
    // If the older version already retired the root, its remaining rolled
    // slot is still useful once the real store has been reverified.
    fs::rename(&state, &saved).checked()?;
    let rolled = dir.0.join("rolled-archive-v1");
    fs::rename(&staged, &rolled).checked()?;
    let recovered = apply(&dir, &[], 5)?;
    assert_eq!((recovered.code, number(&recovered, "blocks:", "base")?), (1, 40), "{}", recovered.out);
    let header = source.read().checked()?.archive();
    assert_eq!(fs::read_to_string(rolled.join("live-archive")).checked()?,
        format!("40 {}\n", hex(&hash_bytes(&header))));
    Ok(())
}

/// Startup re-verifies the old state on the first offline attempt, and
/// later uses the pieces already verified at the higher archive.
#[test]
fn cached_archives_survive_file_failures_and_offline_restarts() -> TestResult {
    use fly_chain_state::{archive::Wanted, store::Store};
    use std::{fs, path::Path, sync::atomic::AtomicBool};

    fn save(source: &Source, dir: &Path) -> TestResult {
        let header = source.archive();
        let mut store = Store::begin(dir, header).checked()?;
        while store.wanted() != Wanted::Nothing {
            source.serve_store(&mut store).checked()?;
        }
        assert!(store.finish().is_some());
        Ok(())
    }
    let source = Arc::new(RwLock::new(Source::thin(40)));
    let dir = data("cached-file-failures", &source)?;
    let root = &dir.0;
    let staged = root.join("staged-archive-v1");
    let state = fly_chain_state::store::FILE_NAME;
    let old = {
        let mut source = source.write().checked()?;
        save(&source, root)?;
        let old = source.archive();
        source.grow(20);
        save(&source, &staged)?;
        let headers = source.headers();
        let (mut chain, _) = HeaderChain::open(root, Net::Automated,
            &TestChain::from_headers(headers.clone()).record(14)).checked()?;
        chain.offer(headers.get(15..).checked()?, 2_000_000_000).checked()?;
        old
    };
    let newest = source.read().checked()?.archive();
    assert_eq!((old.height, newest.height), (20, 40));
    let marker = staged.join("live-archive");
    let mark = format!("40 {}\n", hex(&hash_bytes(&newest)));
    fs::write(&marker, &mark).checked()?;
    let bytes = fs::read(staged.join(state)).checked()?;
    fs::write(staged.join(state), &bytes[..bytes.len()-1]).checked()?;
    let first = apply(&dir, &[], 3)?;
    assert_eq!((first.code, number(&first, "blocks:", "base")?), (1, 20), "{}", first.out);
    assert!(!marker.exists());
    let (partial, _) = Store::open(&staged, newest.clone()).checked()?;
    assert_eq!(partial.progress(), (4, 3));
    drop(partial);

    let lock = fs::OpenOptions::new().read(true).write(true)
        .open(root.join(fly_chain_state::blocks::FILE_NAME)).checked()?;
    lock.try_lock().checked()?;
    let busy = apply(&dir, &[], 2)?;
    assert!(busy.out.contains("another process has the file of blocks open"), "{}", busy.out);
    drop(lock);

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let other = data("unreadable-older-marker", &source)?;
        let older = other.0.join("rolled-archive-v1");
        fs::create_dir(&older).checked()?;
        fs::copy(root.join(state), older.join(state)).checked()?;
        fs::copy(root.join("headers.dat"), other.0.join("headers.dat")).checked()?;
        fs::write(other.0.join(state), &bytes).checked()?;
        let marker = older.join("live-archive");
        fs::write(&marker, format!("20 {}\n", hex(&hash_bytes(&old)))).checked()?;
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&marker).checked()?;
        let offline = apply(&other, &[], 3)?;
        assert_eq!((offline.code, number(&offline, "blocks:", "base")?), (1, 40), "{}", offline.out);
        drop(held);
    }

    let peer = Node::with_state(&source)?;
    let stop = Arc::new(AtomicBool::new(false));
    let net = Net::Automated;
    let (view, _events, worker) = fly_chain::start(net, net.genesis_hash(), root.clone(),
        vec![peer.addr.to_string()], Default::default(), stop.clone()).checked()?;
    let resumed = wait_for("background completion of the same partial archive", || {
        Ok(view.lock().checked()?.blocks.as_ref().is_some_and(|b| b.base == 40 && b.height == 60))
    });
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    resumed?;
    assert_eq!(peer.served.proofs_asked.load(Ordering::Relaxed), 0);
    assert!(peer.served.output_heights.lock().checked()?.is_empty());
    assert_eq!(fs::read_to_string(&marker).checked()?, mark);
    let again = apply(&dir, &[], 3)?;
    assert_eq!((again.code, number(&again, "blocks:", "base")?, number(&again, "blocks:", "kept")?),
        (1, 40, 20), "{}", again.out);
    Ok(())
}

#[test]
fn rotation_retries_after_the_inactive_directory_becomes_available() -> TestResult {
    use std::sync::atomic::AtomicBool;

    let source = chain_of_40();
    let peer = Node::with_state(&source)?;
    let dir = Temp::new("rotation-storage-recovery")?;
    let net = Net::Automated;
    fly_paycore_chain_port::bootstrap::schedule(&dir.0, net.tag()).checked()?;
    let first = apply(&dir, &[peer.addr], 90)?;
    assert_eq!(first.code, 0, "{}", first.out);

    let stop = Arc::new(AtomicBool::new(false));
    let (view, _events, worker) = fly_chain::start(
        net, net.genesis_hash(), dir.0.clone(), vec![peer.addr.to_string()], fly_chain::Sending::default(), stop.clone(),
    ).checked()?;
    let checked = (|| -> TestResult {
        wait_for("the original compact slot", || Ok({
            let view = view.lock().checked()?;
            view.start == 17 && view.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 40)
        }))?;
        let temporary = dir.0.join("autonomous-live-b");
        std::fs::write(&temporary, b"temporarily unavailable directory").checked()?;
        source.write().checked()?.grow(10);
        let headers = source.read().checked()?.headers();
        peer.set(&headers)?;
        peer.announce()?;
        wait_for("a deferred rotation with the old slot still live", || Ok({
            let view = view.lock().checked()?;
            view.start == 17 && view.failed.is_none()
                && view.problem.as_deref().is_some_and(|problem| problem.starts_with("local checkpoint rotation will retry"))
                && view.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 50)
        }))?;
        std::fs::remove_file(temporary).checked()?;
        wait_for("the deferred rotation to complete", || Ok({
            let view = view.lock().checked()?;
            view.start == 27 && view.problem.as_deref().is_none_or(|problem| !problem.starts_with("local checkpoint rotation will retry"))
                && view.blocks.as_ref().is_some_and(|blocks| blocks.at_tip && blocks.height == 50)
        }))?;
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    worker.join().checked()?;
    checked
}

/// A failed export leaves enough local material for a subsequent retry.
#[test]
fn autonomous_genesis_export_failure_retains_replay_until_a_verified_retry() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = Temp::new("genesis-export-retry")?;
    fly_paycore_chain_port::bootstrap::schedule(&t.0, Net::Automated.tag()).checked()?;
    let exports = t.0.join("history-exports");
    std::fs::write(&exports, b"occupied").checked()?;
    let running = apply(&t, &[node.addr], 90)?;
    assert_eq!(running.code, 0, "{}", running.out);
    assert_eq!(running.field("applied:", "height")?, "40");
    let prefix = t.0.join("autonomous-prefix-v1");
    let index = prefix.join("autonomous-index-v1.bin");
    let snapshot = prefix.join("autonomous-verifier-v1.bin");
    assert!(std::fs::metadata(&index).checked()?.len() > 0);
    assert!(snapshot.is_file());
    assert!(!t.0.join("autonomous-headers-v1.bin").exists());
    assert!(t.0.join("autonomous-compact-v1.bin").is_file());
    assert_eq!(fly_chain::genesis_transfer_status(Net::Automated, &t.0).checked()?
        .get("state").and_then(serde_json::Value::as_str), Some("retry"));
    assert_eq!(std::fs::read(&exports).checked()?, b"occupied");
    std::fs::remove_file(&exports).checked()?;
    // Keep the wallet process open until the independent background
    // transfer finishes. The CLI's steady-tip exit can cancel that worker.
    reopen_until_transferred(&t, &node)?;
    assert!(!index.exists());
    assert!(!snapshot.exists());
    assert!(t.0.join("autonomous-compact-v1.bin").is_file());
    assert_eq!(std::fs::read_dir(exports).checked()?.count(), 1);
    Ok(())
}

#[test]
fn explicit_decline_retires_the_verified_index_and_suppresses_retries() -> TestResult {
    let source = chain_of_40();
    let peer = Node::with_state(&source)?;
    let t = Temp::new("genesis-decline")?;
    fly_paycore_chain_port::bootstrap::schedule(&t.0, Net::Automated.tag()).checked()?;
    let exports = t.0.join("history-exports");
    std::fs::write(&exports, b"occupied").checked()?;
    assert_eq!(apply(&t, &[peer.addr], 90)?.code, 0);
    let index = t.0.join("autonomous-prefix-v1/autonomous-index-v1.bin");
    assert!(index.is_file());
    assert_eq!(fly_chain::decline_genesis_transfer(Net::Automated, &t.0).checked()?
        .get("state").and_then(serde_json::Value::as_str), Some("declined"));
    std::fs::remove_file(&exports).checked()?;
    assert_eq!(apply(&t, &[peer.addr], 90)?.code, 0);
    assert!(!index.exists());
    assert!(!exports.exists());
    assert!(t.0.join("autonomous-compact-v1.bin").is_file());
    Ok(())
}

/// The common ancestor is below our local checkpoint. The alternative must
/// prove more work from the exact genesis before the active selector changes.
#[test]
fn autonomous_genesis_switches_a_heavier_branch_below_the_archive() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = Temp::new("genesis-split")?;
    fly_paycore_chain_port::bootstrap::schedule(&t.0, Net::Automated.tag()).checked()?;
    let old = apply(&t, &[node.addr], 180)?;
    assert_eq!(old.code, 0, "{}", old.out);
    let saved = std::fs::read(t.0.join("autonomous-compact-v1.bin")).checked()?;
    let mut other = TestChain::from_headers(source.read().checked()?.headers()).fork_at(16);
    other.mine_salted(32, 60, 1193);
    let peer = Node::start(&other.headers)?;
    let moved = kit::follow(&t, &[peer.addr], 180)?;
    assert_eq!(moved.code, 0, "{}", moved.out);
    assert_eq!(moved.field("synced:", "hash")?, hex(&hash_bytes(other.tip())));
    assert_eq!(std::fs::read(t.0.join("autonomous-active-v1")).checked()?, b"1");
    assert_eq!(std::fs::read(t.0.join("autonomous-compact-v1.bin")).checked()?, saved);
    assert!(t.0.join("autonomous-alternative/autonomous-compact-v1.bin").is_file());
    assert!(!t.0.join("autonomous-alternative/autonomous-headers-v1.bin").exists());
    // Only headers were served by the alternate peer. The old verified
    // archive on disk cannot be claimed as state of the new branch.
    assert!(!moved.out.contains("applied:"), "{}", moved.out);
    Ok(())
}

/// Before HF4 there is no resumable checkpoint. A real node returns an
/// empty Headers both for its tip and for a locator it does not know.
#[test]
fn autonomous_genesis_recovers_an_orphaned_pre_hf4_cursor() -> TestResult {
    use std::io::Write;
    let source = chain_of_40();
    let peer = Node::with_state(&source)?;
    let old = Source::thin(6);
    let t = Temp::new("genesis-pre-hf4")?;
    let path = t.0.join("autonomous-headers-v1.bin");
    let mut file = std::fs::File::create(&path).checked()?;
    for header in old.headers() {
        let bytes = fly_chain_headers::write_header(&header).checked()?;
        file.write_all(&u16::try_from(bytes.len()).checked()?.to_be_bytes())
            .checked()?;
        file.write_all(&bytes).checked()?;
    }
    drop(file);
    let result = apply(&t, &[peer.addr], 180)?;
    assert_eq!(result.code, 0, "{}", result.out);
    assert_eq!(
        result.field("applied:", "hash")?,
        hex(&hash_bytes(source.read().checked()?.headers().last().checked()?))
    );
    Ok(())
}

/// Pause the archive at the peer. Bodies arrive, but the wallet and its durable
/// block log can advance only after the segment verifier has completed.
#[test]
fn bodies_wait_for_state_and_requests_keep_to_the_rate_of_a_peer() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    node.served.limit.store(0, Ordering::Relaxed);
    let t = data("body-lookahead", &source)?;
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_owned(),
        peers: vec![node.addr.to_string()],
        start_timeout_secs: 30,
        tor_off: false,
        tor_bridges: String::new(), sync_over_tor: false, own_point_digest: None,
    };
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("a prefetched block while the archive is paused", || {
        Ok(node.served.blocks_asked.load(Ordering::Relaxed) > 0)
    })?;
    assert_eq!(node.served.answered.load(Ordering::Relaxed), 0);
    assert_eq!(chain.status().checked()?.tip, None);
    assert_eq!(chain.next(None), Err(Unknown));
    assert!(!t.0.join(fly_chain_state::blocks::FILE_NAME).exists());
    node.served.limit.store(usize::MAX, Ordering::Relaxed);
    wait_for("applied through the tip", || {
        Ok(chain.status().is_some_and(|s| s.tip.is_some_and(|t| t.height == 40)))
    })?;
    // Blocks are small and come in a burst; the count for a minute is
    // tested in `node/pace.rs`. Everything else keeps the even gap.
    let (blocks, rest) = (node.served.block_reads.lock().checked()?, node.served.bulk_reads.lock().checked()?);
    assert!(blocks.len() >= 20 && rest.len() >= 5, "{} blocks, {} others", blocks.len(), rest.len());
    for (reads, least) in [(&*blocks, Duration::from_millis(200)), (&*rest, Duration::from_secs(1))] {
        for window in reads.windows(5) {
            let elapsed = window.last().checked()?.saturating_duration_since(*window.first().checked()?);
            assert!(elapsed >= least, "five requests in {elapsed:?}, not {least:?}");
        }
    }
    Ok(())
}
