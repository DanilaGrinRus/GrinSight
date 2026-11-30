//! The outputs that are older than the blocks: range proofs of what is
//! unspent, fetched from nodes for a wallet that asks, checked against the
//! verified header and handed over piece by piece. Run with
//! `cargo test --features test-net`.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

mod kit;

use fly_chain::old::{full_pieces, leaves_after, Came, Old, ASKED_WITHIN};
use fly_chain::schedule::{ASK_GAP, MAX_STRAY};
use fly_chain::TEST_START_FILE;
use fly_chain_headers::testkit::TestChain;
use fly_chain_headers::{hash_bytes, Net};
use fly_chain_state::advance::{Check, Live, Maturity};
use fly_chain_state::archive::rangeproof_segments;
use fly_chain_state::testkit::Source;
use fly_paycore_chain_pipe::{Config, PipeChain};
use fly_paycore_chain_port::{ChainFeed, Level, OldOutputs, OutputFact, Step, Tip, Unknown};
use grin_core::core::hash::Hashed;
use grin_core::core::{Block, Segment, SegmentIdentifier};
use grin_core::global::{self, ChainTypes};
use grin_p2p::Capabilities;
use kit::{read_old, wait_for, Node, Temp, FLY};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// 236 blocks; the state is given out at 210.
fn shared() -> &'static Source {
    static SOURCE: std::sync::OnceLock<Source> = std::sync::OnceLock::new();
    let source = SOURCE.get_or_init(|| Source::mine(236));
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    source
}
fn live_at(source: &Source, height: u64) -> TestResult<Live> {
    let mut live = Live::new(source.collect()).checked()?;
    let height = usize::try_from(height).checked()?;
    for b in source.blocks.get(211..=height).checked()? {
        apply_known(&mut live, source, b)?;
    }
    Ok(live)
}
fn apply_known(live: &mut Live, source: &Source, block: &Block) -> TestResult {
    let maturity = Maturity::at(block.header.height, |height| {
        source.blocks.get(usize::try_from(height).ok()?).map(|block| block.header.clone())
    });
    live.apply(block, &block.header, Check::Kept, maturity).checked()?;
    Ok(())
}
/// What a wallet must be given by a chain layer that stands at `live`:
/// every output created up to block `before` that is unspent, with the
/// proof it has in its block, in the order of the output MMR.
fn expected(source: &Source, live: &Live, before: usize) -> TestResult<Vec<OutputFact>> {
    let mut all = Vec::new();
    for o in source.blocks.get(..=before).checked()?.iter().flat_map(|b| b.outputs()) {
        if let Some(unspent) = live.unspent(&o.commitment().0) {
            let proof = o.proof();
            all.push(OutputFact {
                commit: o.commitment().0,
                proof: proof.proof.get(..proof.plen).checked()?.to_vec(),
                pos: unspent.pos,
                coinbase: o.is_coinbase(),
            });
        }
    }
    all.sort_by_key(|o| o.pos);
    Ok(all)
}
fn tip_of(live: &Live) -> Tip {
    Tip {
        height: live.header().height,
        hash: hash_bytes(live.header()),
    }
}
fn id(idx: u64) -> SegmentIdentifier {
    SegmentIdentifier { height: 11, idx }
}

/// Without a network: the pieces are asked for when a wallet asks, at the
/// archive header the nodes serve, a few ahead; a segment is taken only if
/// it was asked for and passes the node's check against the verified
/// header; and a piece is, of what was unspent at the archive header, what
/// is unspent after the last block applied now.
#[test]
fn a_piece_is_what_is_unspent_now() -> TestResult {
    let source = shared();
    let archive = source.archive();
    let segmenter = source.chain.segmenter().checked()?;
    let cut = |idx: u64| segmenter.rangeproof_segment(id(idx)).checked();
    let pieces = rangeproof_segments(&archive);
    assert!(pieces >= 2);
    let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().checked()?, "127.0.0.1:2".parse().checked()?);
    // one block after the archive header: it has spent some old outputs already
    let live = live_at(source, 211)?;
    let mut now = Instant::now();
    let mut old = Old::new();

    // nobody asks: nothing is fetched
    old.serve_at(&archive, &live);
    assert!(!old.wanted(now));
    assert_eq!(old.plan(now, &[a, b]), vec![]);
    // a wallet asks: "I cannot say", and the pieces are asked for, one
    // request to a peer at a time
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert!(old.wanted(now));
    assert_eq!(old.plan(now, &[a, b]), vec![(a, archive.hash(), id(0)), (b, archive.hash(), id(1))]);
    assert_eq!(old.plan(now, &[a, b]), vec![], "asked already");

    // not for this header; not asked of this peer; not a segment of this height
    assert_eq!(old.arrived(a, (*source.blocks.get(200).checked()?).header.hash(), cut(0)?, &live), Came::Unasked);
    assert_eq!(old.arrived(b, archive.hash(), cut(0)?, &live), Came::Unasked);
    let (_, hash_pos, hashes, leaf_pos, leaves, proof) = cut(0)?.parts();
    let short = Segment::from_parts(SegmentIdentifier { height: 10, idx: 0 }, hash_pos, hashes, leaf_pos, leaves, proof);
    assert_eq!(old.arrived(a, archive.hash(), short, &live), Came::Unasked);
    assert_eq!(old.held(), 0);
    // One proof changed: not what the header commits to. The proof of an
    // unspent output, that is - the node's check does not read the leaf of
    // a spent one, and which leaves are spent differs from one mined chain
    // to the next.
    let (sid, hash_pos, hashes, leaf_pos, mut leaves, proof) = cut(0)?.parts();
    let unspent_pos = (*expected(source, &live, 210)?.get(0).checked()?).pos;
    let read_leaf = leaf_pos.iter().position(|pos| *pos == unspent_pos).checked()?;
    leaves.get_mut(read_leaf).checked()?.proof[40] ^= 1;
    let bent = Segment::from_parts(sid, hash_pos, hashes, leaf_pos, leaves, proof);
    assert_eq!(old.arrived(a, archive.hash(), bent, &live), Came::Invalid);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown), "nothing of it is handed over");
    // it is asked for again, and the true one is taken
    now += ASK_GAP;
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(0))]);
    assert_eq!(old.arrived(a, archive.hash(), cut(0)?, &live), Came::Taken);
    assert_eq!(old.arrived(a, archive.hash(), cut(0)?, &live), Came::Unasked, "a second answer to one request");
    assert_eq!(old.arrived(b, archive.hash(), cut(1)?, &live), Came::Taken);
    assert_eq!(old.held(), 2);

    // every piece, as the wallet reads them
    let mut given: Vec<OutputFact> = Vec::new();
    for piece in 0..pieces {
        let answer = loop {
            match old.ask(piece, None, now, &live) {
                Ok(answer) => break answer,
                Err(Unknown) => {
                    now += ASK_GAP;
                    for (peer, block, sid) in old.plan(now, &[a, b]) {
                        assert_eq!(block, archive.hash());
                        assert_eq!(old.arrived(peer, block, cut(sid.idx)?, &live), Came::Taken);
                    }
                }
            }
        };
        assert_eq!((answer.at, answer.before, answer.pieces), (tip_of(&live), 210, pieces));
        assert_eq!(answer.next, Some(piece + 1).filter(|next| *next < pieces));
        assert!(answer.answers(piece));
        given.extend(answer.outputs);
    }
    assert!(given.iter().zip(given.iter().skip(1)).all(|(left, right)| left.pos < right.pos), "no output twice, in order");
    assert_eq!(given, expected(source, &live, 210)?);
    // spent between the archive header and the last block: not given;
    // created after the archive header: not given, the blocks have it
    let at_archive = expected(source, &live_at(source, 210)?, 210)?;
    assert!(given.len() < at_archive.len(), "the chain spends old outputs after 210");
    assert!(expected(source, &live, 211)?.len() > given.len(), "and creates new ones");
    assert_eq!(old.held(), 1, "what the wallet has read is let go of");

    // a piece that is held says what is unspent when it is asked for:
    // more blocks have been applied since it came
    let later = live_at(source, 236)?;
    let last = pieces - 1;
    let answer = old.ask(last, None, now, &later).checked()?;
    assert_eq!((answer.at, answer.before), (tip_of(&later), 210));
    let (first, _) = cut(last)?.segment_pos_range(archive.output_mmr_size);
    let stretch = |all: Vec<OutputFact>| all.into_iter().filter(|o| o.pos >= first).collect::<Vec<OutputFact>>();
    assert_eq!(answer.outputs, stretch(expected(source, &later, 210)?));
    assert!(answer.outputs.len() < stretch(given.clone()).len(), "the blocks 212 to 236 spend outputs of this stretch");

    // the wallet stops asking: nothing more is fetched, nothing is held
    assert_eq!(old.plan(now + ASKED_WITHIN, &[a, b]), vec![]);
    assert_eq!(old.held(), 1);
    assert_eq!(old.plan(now + ASKED_WITHIN + Duration::from_millis(1), &[a, b]), vec![]);
    assert_eq!(old.held(), 0);
    assert!(!old.wanted(now + ASKED_WITHIN + Duration::from_millis(1)));
    Ok(())
}

/// A wallet that followed the chain and then missed blocks knew every
/// output of its own up to the block it stood at. A stretch of the output
/// MMR that was full by that block is given to it at once and without
/// range proofs - what is unspent there now, from the state held here -
/// and no node is asked for it. The stretches after that are fetched and
/// given with their range proofs, as to any wallet.
#[test]
fn what_a_wallet_knew_comes_without_range_proofs() -> TestResult {
    let source = shared();
    let archive = source.archive();
    let segmenter = source.chain.segmenter().checked()?;
    let cut = |idx: u64| segmenter.rangeproof_segment(id(idx)).checked();
    let pieces = rangeproof_segments(&archive);
    assert_eq!(pieces, 2, "one stretch full, one begun");
    let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().checked()?, "127.0.0.1:2".parse().checked()?);
    let leaves = |height: usize| source.blocks.get(height).map(|block| {
        grin_core::core::pmmr::n_leaves(block.header.output_mmr_size)
    });
    // the first block after which the first stretch was full
    let full_at = (1..=210usize).find(|h| leaves(*h).is_some_and(|leaves| leaves >= 2048)).checked()?;
    assert!(full_at > 100 && full_at < 210);
    let live = live_at(source, 220)?;
    let mut now = Instant::now();
    let bare = |all: Vec<OutputFact>, piece: u64| -> Vec<OutputFact> {
        let (first, last) = id(piece).segment_pos_range(archive.output_mmr_size);
        all.into_iter()
            .filter(|o| (first..=last).contains(&o.pos))
            .map(|o| OutputFact { proof: Vec::new(), ..o })
            .collect()
    };

    // The wallet stood at a block by which the first stretch was full.
    let mut old = Old::new();
    old.serve_at(&archive, &live);
    let answer = old.ask(0, Some(leaves(full_at).checked()?), now, &live).checked()?;
    assert!(answer.bare && answer.answers_since(0) && !answer.answers(0));
    assert_eq!((answer.at, answer.before, answer.pieces, answer.next), (tip_of(&live), 210, 2, Some(1)));
    assert_eq!(answer.outputs, bare(expected(source, &live, 210)?, 0));
    assert!(answer.outputs.len() > 100, "{}", answer.outputs.len());
    assert_eq!(old.held(), 0, "nothing was fetched for it");
    // only the stretch after it is asked for
    assert_eq!(old.plan(now, &[a, b]), vec![(a, archive.hash(), id(1))]);
    assert_eq!(old.ask(1, Some(leaves(full_at).checked()?), now, &live), Err(Unknown), "that one needs its range proofs");
    assert_eq!(old.arrived(a, archive.hash(), cut(1)?, &live), Came::Taken);
    let answer = old.ask(1, Some(leaves(full_at).checked()?), now, &live).checked()?;
    assert!(!answer.bare && answer.answers(1));
    let (first, _) = id(1).segment_pos_range(archive.output_mmr_size);
    let whole: Vec<OutputFact> = expected(source, &live, 210)?.into_iter().filter(|o| o.pos >= first).collect();
    assert_eq!(answer.outputs, whole);
    assert_eq!(answer.next, None);

    // a bare piece says what is unspent now, as any piece does
    let later = live_at(source, 236)?;
    let then = old.ask(0, Some(leaves(full_at).checked()?), now, &later).checked()?;
    assert_eq!((then.at, then.before), (tip_of(&later), 210));
    assert_eq!(then.outputs, bare(expected(source, &later, 210)?, 0));

    // One block earlier the stretch was not full: the wallet may not
    // know an output of its own in it, and the piece comes whole.
    let mut old = Old::new();
    old.serve_at(&archive, &live);
    let earlier = leaves(full_at.checked_sub(1).checked()?).checked()?;
    assert_eq!(full_pieces(earlier), 0);
    assert_eq!(old.ask(0, Some(earlier), now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a, b]), vec![(a, archive.hash(), id(0)), (b, archive.hash(), id(1))]);
    assert_eq!(old.arrived(a, archive.hash(), cut(0)?, &live), Came::Taken);
    let answer = old.ask(0, Some(earlier), now, &live).checked()?;
    assert!(!answer.bare);
    assert_eq!(answer.outputs.iter().map(|o| o.commit).collect::<Vec<_>>(), bare(expected(source, &live, 210)?, 0).iter().map(|o| o.commit).collect::<Vec<_>>());

    // A wallet that names no block gets every piece whole, also right
    // after one that named one.
    now += ASK_GAP;
    let mut old = Old::new();
    old.serve_at(&archive, &live);
    assert!(old.ask(0, Some(leaves(full_at).checked()?), now, &live).checked()?.bare);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a, b]), vec![(a, archive.hash(), id(0)), (b, archive.hash(), id(1))]);

    // A wallet that knew everything up to a block above the archive
    // header: every stretch the nodes serve comes bare, the last one too,
    // and nothing is asked of anybody.
    let mut old = Old::new();
    old.serve_at(&archive, &live);
    let all = old.ask(0, Some(u64::MAX), now, &live).checked()?;
    assert!(all.bare && all.next == Some(1));
    let last = old.ask(1, Some(u64::MAX), now, &live).checked()?;
    assert!(last.bare && last.next.is_none() && last.answers_since(1));
    assert_eq!(last.outputs, bare(expected(source, &live, 210)?, 1));
    assert_eq!(old.plan(now, &[a, b]), vec![]);
    // more blocks are applied: the piece is cut from the state as it is
    // now, not as it was when a bare piece was last given
    let early = live_at(source, 211)?;
    let first = old.ask(1, Some(u64::MAX), now, &early).checked()?;
    assert_eq!(first.outputs, bare(expected(source, &early, 210)?, 1));
    let then = old.ask(1, Some(u64::MAX), now, &later).checked()?;
    assert_eq!(then.at, tip_of(&later));
    assert_eq!(then.outputs, bare(expected(source, &later, 210)?, 1));
    assert!(then.outputs.len() < first.outputs.len(), "the blocks 212 to 236 spend outputs of this stretch");

    // before it is known where the nodes serve, nothing is said
    let mut old = Old::new();
    assert_eq!(old.ask(0, Some(u64::MAX), now, &live), Err(Unknown));
    // and blocks taken back let go of what bare pieces were cut from
    old.serve_at(&archive, &live);
    assert!(old.ask(0, Some(u64::MAX), now, &live).is_ok());
    old.taken_back();
    assert_eq!(old.ask(0, Some(u64::MAX), now, &live), Err(Unknown));
    Ok(())
}

/// Which block a wallet knew its outputs up to is the wallet's word. It
/// counts only for a block of the chain followed here, not above the
/// last block applied; then the header of that block says how many
/// outputs there were. Anything else - a block of another branch, one
/// this program has no header for - counts for nothing.
#[test]
fn only_a_block_of_the_followed_chain_says_what_a_wallet_knew() -> TestResult {
    let source = shared();
    let header = |height: usize| source.blocks.get(height).map(|block| block.header.clone());
    let tip = |height: usize| -> TestResult<Tip> { Ok(Tip {
        height: height as u64,
        hash: hash_bytes(&header(height).checked()?),
    }) };
    let since = tip(150)?;
    let leaves = grin_core::core::pmmr::n_leaves(header(150).checked()?.output_mmr_size);
    assert!(leaves > 1000);
    assert_eq!(leaves_after(since, Some(since.hash), 220, || header(150)), Some(leaves));
    assert_eq!(leaves_after(since, Some(since.hash), 150, || header(150)), Some(leaves), "the block applied last");
    // the chain has another block at that height, or none
    assert_eq!(leaves_after(since, Some(tip(151)?.hash), 220, || header(150)), None);
    assert_eq!(leaves_after(since, None, 220, || header(150)), None);
    let mut read = false;
    assert_eq!(leaves_after(since, None, 220, || { read = true; header(150) }), None);
    assert!(!read, "no header is read for a block that is not of the chain");
    // a block above the last one applied
    assert_eq!(leaves_after(since, Some(since.hash), 149, || header(150)), None);
    // the header cannot be read, or is not that block's
    assert_eq!(leaves_after(since, Some(since.hash), 220, || None), None);
    assert_eq!(leaves_after(since, Some(since.hash), 220, || header(151)), None);
    assert_eq!(leaves_after(since, Some(since.hash), 220, || header(149)), None);
    // a wallet that names the right hash at another height
    let wrong = Tip { height: 151, hash: since.hash };
    assert_eq!(leaves_after(wrong, Some(since.hash), 220, || header(150)), None);
    assert_eq!(leaves_after(wrong, Some(tip(151)?.hash), 220, || header(151)), None);
    Ok(())
}

/// Blocks taken back, the archive header moved on, a peer that sends what
/// nobody asked for.
#[test]
fn what_is_held_is_true_or_it_is_let_go() -> TestResult {
    let source = shared();
    let archive = source.archive();
    let segmenter = source.chain.segmenter().checked()?;
    let cut = |idx: u64| segmenter.rangeproof_segment(id(idx)).checked();
    let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().checked()?, "127.0.0.1:2".parse().checked()?);
    let live = live_at(source, 236)?;
    let mut now = Instant::now();
    let mut old = Old::new();
    old.serve_at(&archive, &live);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(0))]);
    assert_eq!(old.arrived(a, archive.hash(), cut(0)?, &live), Came::Taken);
    assert!(old.ask(0, None, now, &live).is_ok());

    // Blocks are taken back. What is held said what was unspent on the
    // branch that is gone: none of it is handed over, and nothing is asked
    // for until it is known again where the nodes serve.
    old.taken_back();
    assert_eq!((old.held(), old.ask(0, None, now, &live)), (0, Err(Unknown)));
    now += ASK_GAP;
    assert_eq!(old.plan(now, &[a]), vec![]);
    old.serve_at(&archive, &live);
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(0))]);

    // The nodes move on to another archive header while a request is out:
    // it will not be answered, and the piece is asked for at once at the
    // new header - also of the same peer, which is not to blame. An
    // answer for the old header is not taken.
    let moved = (*source.blocks.get(220).checked()?).header.clone();
    old.serve_at(&moved, &live);
    assert_eq!(old.plan(now, &[b]), vec![(b, moved.hash(), id(0))]);
    assert_eq!(old.arrived(a, archive.hash(), cut(0)?, &live), Came::Unasked);
    // the same header again changes nothing: the request stays out
    old.serve_at(&moved, &live);
    now += ASK_GAP;
    assert_eq!(old.plan(now, &[a, b]), vec![(a, moved.hash(), id(1))]);
    // requests that are never answered are given up, and asked of the other peer
    now += Duration::from_secs(600);
    assert_eq!(old.expire(now), vec![], "one unanswered request is not held against a peer");
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a, b]), vec![(a, moved.hash(), id(0)), (b, moved.hash(), id(1))]);
    // a header the state cannot be taken back to: nothing can be checked,
    // nothing is asked for
    old.serve_at(&source.blocks.get(200).checked()?.header, &live);
    assert_eq!(old.plan(now + ASK_GAP, &[a, b]), vec![]);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));

    // a peer that keeps sending segments nobody asked it for
    old.serve_at(&archive, &live);
    let pushy: SocketAddr = "127.0.0.1:3".parse().checked()?;
    for _ in 0..MAX_STRAY {
        assert_eq!(old.arrived(pushy, archive.hash(), cut(0)?, &live), Came::Unasked);
    }
    assert_eq!(old.arrived(pushy, archive.hash(), cut(0)?, &live), Came::Pushy);
    // a peer that is gone: what it was asked is asked of another
    now += Duration::from_secs(700);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(0))]);
    old.forget(a);
    assert_eq!(old.plan(now, &[b]), vec![(b, archive.hash(), id(0))]);
    Ok(())
}

/// The first request for a segment at an archive header makes a node build
/// its state there, which can take longer than an answer is waited for.
/// Until a node has answered at that header it is asked one piece at a
/// time; and at the next archive header it has to build again.
#[test]
fn a_node_is_asked_one_piece_until_it_has_answered() -> TestResult {
    let source = shared();
    let archive = source.archive();
    let segmenter = source.chain.segmenter().checked()?;
    let cut = |idx: u64| segmenter.rangeproof_segment(id(idx)).checked();
    let a: SocketAddr = "127.0.0.1:1".parse().checked()?;
    let live = live_at(source, 236)?;
    let mut now = Instant::now();
    let mut old = Old::new();
    old.serve_at(&archive, &live);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(0))]);
    for _ in 0..8 {
        now += ASK_GAP;
        assert_eq!(old.plan(now, &[a]), vec![], "a second request before the first is answered");
    }
    assert_eq!(old.arrived(a, archive.hash(), cut(0)?, &live), Came::Taken);
    // The wallet goes away and comes back; nothing is held any more. The
    // node has answered at this header: now several requests may be out
    // to it at once.
    now += ASKED_WITHIN + Duration::from_secs(1);
    assert_eq!((old.plan(now, &[a]), old.held()), (vec![], 0));
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(0))]);
    now += ASK_GAP;
    assert_eq!(old.plan(now, &[a]), vec![(a, archive.hash(), id(1))]);

    // the nodes move on: at the new header the node has to build again
    let moved = (*source.blocks.get(220).checked()?).header.clone();
    old.serve_at(&moved, &live);
    now += ASK_GAP;
    assert_eq!(old.plan(now, &[a]), vec![(a, moved.hash(), id(0))]);
    now += ASK_GAP;
    assert_eq!(old.plan(now, &[a]), vec![], "a second request before the first is answered");
    Ok(())
}

/// A thin chain of 40 blocks on a node that has pruned its files; five of
/// its outputs, made in the blocks 6 to 10, are never spent.
fn chain_of_40() -> Arc<RwLock<Source>> {
    let source = Source::thin_with_old(40);
    source.compact();
    Arc::new(RwLock::new(source))
}
fn program(tag: &str, source: &Arc<RwLock<Source>>, peers: &[&Node]) -> TestResult<(Temp, PipeChain)> {
    let addresses: Vec<SocketAddr> = peers.iter().map(|node| node.addr).collect();
    program_at(tag, source, &addresses)
}
fn program_at(tag: &str, source: &Arc<RwLock<Source>>, peers: &[SocketAddr]) -> TestResult<(Temp, PipeChain)> {
    let t = Temp::new(tag)?;
    let record = TestChain::from_headers(source.read().checked()?.headers()).record(14);
    std::fs::write(t.0.join(TEST_START_FILE), record).checked()?;
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_string(),
        peers: peers.iter().map(ToString::to_string).collect(),
        start_timeout_secs: 30,
        direct_post: false,
        tor_off: false,
        tor_bridges: String::new(), own_point_digest: None,
    };
    let chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    Ok((t, chain))
}
/// Ask for a piece the way a wallet does: again after a pause, until it is given.
fn read(chain: &mut PipeChain, piece: u64) -> TestResult<OldOutputs> {
    let mut answer = None;
    wait_for("the piece", || Ok({
        answer = chain.old_outputs(piece).ok();
        answer.is_some()
    }))?;
    Ok(answer.checked()?)
}

#[test]
fn a_historical_kernel_has_exact_height_and_is_read_again_after_restart() -> TestResult {
    use fly_paycore_chain_port::kernel::{Action, Answer, Query};
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let (dir, mut chain) = program("historic-kernel", &source, &[&node])?;
    wait_for("the live state", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    let tip = chain.status().checked()?.tip.checked()?;
    let before = node.served.kernels_asked.load(Ordering::Relaxed);
    let mut query = Query { at: tip, made: 30, action: Action::Read { cursor: None, allowed_bytes: 0 } };
    assert_eq!(chain.historical_kernel(query), Ok(Answer::NoRange));
    assert_eq!(node.served.kernels_asked.load(Ordering::Relaxed), before);
    query.made = 14;
    let expected = source.read().checked()?.blocks.get(17).checked()?.kernels().iter()
        .find(|kernel| !kernel.is_coinbase()).checked()?.excess.0;
    let mut page = None;
    wait_for("a verified kernel history page", || Ok({
        page = chain.historical_kernel(query).ok().filter(|a| matches!(a, Answer::Piece { .. }));
        page.is_some()
    }))?;
    let Answer::Piece { cursor, leaves, more: false } = page.checked()? else {
        return Err("the single history segment is missing".into());
    };
    assert_eq!(cursor.archive.height, 20);
    let pos = leaves.iter().find(|leaf| leaf.excess == expected).checked()?.pos;
    let locate = Query { action: Action::Locate { cursor, pos }, ..query };
    assert_eq!(chain.historical_kernel(locate), Ok(Answer::Located { height: 17, exact: true }));
    assert_eq!(node.served.kernels_asked.load(Ordering::Relaxed), before.checked_add(1).checked()?);
    // With a made-height predating the retained headers the first proved
    // segment can still give the archive upper bound.
    let old = Query { made: 10, ..query };
    let older = source.read().checked()?.blocks.get(11).checked()?.kernels().iter()
        .find(|kernel| !kernel.is_coinbase()).checked()?.excess.0;
    let Ok(Answer::Piece { cursor, leaves, .. }) = chain.historical_kernel(old) else {
        return Err("the cached history was not found".into());
    };
    let pos = leaves.iter().find(|leaf| leaf.excess == older).checked()?.pos;
    assert_eq!(chain.historical_kernel(Query { action: Action::Locate { cursor, pos }, ..old }),
        Ok(Answer::Located { height: 20, exact: false }));

    // The node's serving archive moves to 30, but the checked bodies
    // extend the same base. The previous segment still covers the gap.
    source.write().checked()?.grow(10);
    node.set(&source.read().checked()?.headers())?;
    node.announce()?;
    wait_for("the new tip", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip
        && s.tip.is_some_and(|tip| tip.height == 50))))?;
    query.at = chain.status().checked()?.tip.checked()?;
    let Ok(Answer::Piece { cursor, leaves, .. }) = chain.historical_kernel(query) else {
        return Err("the checked prefix did not reuse its cached kernel segment".into());
    };
    assert_eq!(cursor.archive.height, 30);
    let pos = leaves.iter().find(|leaf| leaf.excess == expected).checked()?.pos;
    let locate = Query { action: Action::Locate { cursor, pos }, ..query };
    assert_eq!(chain.historical_kernel(locate), Ok(Answer::Located { height: 17, exact: true }));
    assert_eq!(node.served.kernels_asked.load(Ordering::Relaxed), before.checked_add(1).checked()?);

    drop(chain);
    let after = node.served.kernels_asked.load(Ordering::Relaxed);
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: dir.0.to_str().checked()?.to_string(),
        peers: vec![node.addr.to_string()],
        start_timeout_secs: 30,
        direct_post: false,
        tor_off: false,
        tor_bridges: String::new(), own_point_digest: None,
    };
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("cached state after restart", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    assert!(matches!(chain.historical_kernel(query), Ok(Answer::Piece { .. })));
    assert_eq!(chain.historical_kernel(locate), Ok(Answer::Located { height: 17, exact: true }));
    assert_eq!(node.served.kernels_asked.load(Ordering::Relaxed), after, "verified cache downloaded again");
    Ok(())
}

#[test]
fn a_historical_kernel_in_a_wrong_root_is_rejected() -> TestResult {
    use fly_paycore_chain_port::kernel::{Action, Answer, Query};
    let source = chain_of_40();
    let liar = Node::with_state(&source)?;
    let (_temp, mut chain) = program("historic-wrong-kernel", &source, &[&liar])?;
    wait_for("the live state", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    liar.served.bend_kernels.store(true, Ordering::Relaxed);
    let query = Query {
        at: chain.status().checked()?.tip.checked()?,
        made: 14,
        action: Action::Read { cursor: None, allowed_bytes: 0 },
    };
    assert_eq!(chain.historical_kernel(query), Ok(Answer::Pending));
    wait_for("the invalid historical segment", || Ok(
        chain.problem().is_some_and(|text| text.contains("kernel history that does not fit"))
    ))?;
    assert!(!matches!(chain.historical_kernel(query), Ok(Answer::Piece { .. })));
    Ok(())
}

#[test]
fn standard_wallet_sync_ignores_unsolicited_header_proofs() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let (peer, traffic) = node.with_unsolicited_header_proofs(14, 13)?;
    let (_t, mut chain) = program_at("ordinary-wallet-with-header-proof-messages", &source, &[peer])?;
    wait_for("the blocks after both unsolicited messages", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    let tip = chain.status().checked()?.tip.checked()?;
    assert_eq!(tip.height, 40);
    let before = node.served.proofs_asked.load(Ordering::Relaxed);
    let old = read(&mut chain, 0)?;
    assert_eq!((old.at, old.before), (tip, 20));
    assert!(!old.bare && !old.outputs.is_empty());
    assert!(node.served.proofs_asked.load(Ordering::Relaxed) > before);

    assert!(traffic.pair_sent.load(Ordering::Relaxed));
    assert!(node.requests() > 0);
    assert!(node.served.answered.load(Ordering::Relaxed) > 0);
    assert!(node.served.blocks_asked.load(Ordering::Relaxed) > 0);
    let peers = node.peers.lock().checked()?;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers.first().checked()?.info.capabilities, Capabilities::UNKNOWN);
    assert_eq!(traffic.requests.load(Ordering::Relaxed), 0, "wallet requested HeaderProofs");
    assert_eq!(traffic.responses.load(Ordering::Relaxed), 0, "wallet served HeaderProofs");
    assert!(chain.alive());
    Ok(())
}

/// The program on a pipe, against a node: a wallet that asks is given the
/// old outputs - what was unspent at the archive header and still is,
/// each with its range proof - and nothing is fetched for a wallet that
/// does not ask.
#[test]
fn the_wallet_is_given_the_old_outputs() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let (_t, mut chain) = program("old", &source, &[&node])?;
    assert_eq!(chain.old_outputs(0), Err(Unknown), "before any block is applied");
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    let tip = chain.status().checked()?.tip.checked()?;
    assert_eq!(tip.height, 40);
    // the state was collected with the last segment of the rangeproof
    // MMR; since then nothing was asked
    let before = node.served.proofs_asked.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(node.served.proofs_asked.load(Ordering::Relaxed), before, "nobody asked for old outputs");

    let mut given = Vec::new();
    let mut piece = Some(0);
    while let Some(i) = piece {
        let answer = read(&mut chain, i)?;
        assert_eq!((answer.at, answer.before), (tip, 20));
        piece = answer.next;
        given.extend(answer.outputs);
    }
    let live = {
        let source = source.read().checked()?;
        global::set_local_chain_type(ChainTypes::AutomatedTesting);
        let mut live = Live::new(source.collect()).checked()?;
        for b in source.blocks.get(21..=40).checked()? {
            apply_known(&mut live, &source, b)?;
        }
        live
    };
    let want = expected(&*source.read().checked()?, &live, 20)?;
    assert_eq!(want.len(), 5, "the five that are never spent; what else was unspent at 20 has been spent since");
    assert_eq!(given, want);
    assert!(node.served.proofs_asked.load(Ordering::Relaxed) > before);
    // a piece that is not there
    assert_eq!(chain.old_outputs(1_000_000), Err(Unknown));

    // A wallet that names the block it knew its outputs up to. On this
    // chain no stretch of the output MMR is full, so there is nothing a
    // wallet can be spared: the piece comes whole, the same as before -
    // for a block of the chain, for the last block, for a block the
    // chain does not have and for one of another branch alike.
    let whole = read(&mut chain, 0)?;
    assert!(!whole.bare && !whole.outputs.is_empty());
    let block = |height: usize| -> TestResult<Tip> {
        let source = source.read().checked()?;
        Ok(Tip { height: height as u64, hash: hash_bytes(&source.blocks.get(height).checked()?.header) })
    };
    let other_branch = Tip { height: 30, hash: [7; 32] };
    let never = Tip { height: 4_000_000, hash: [7; 32] };
    let below_the_start = Tip { height: 3, hash: block(3)?.hash };
    for since in [block(30)?, block(40)?, block(15)?, other_branch, never, below_the_start] {
        assert_eq!(chain.old_outputs_since(0, since), Ok(whole.clone()), "{}", since.height);
    }
    assert_eq!(chain.old_outputs_since(1_000_000, block(30)?), Err(Unknown));
    assert!(chain.alive());

    // The chain grows by a block that the wallet has not been given: the
    // piece now says what is unspent after that block, and names it.
    source.write().checked()?.grow(1);
    node.set(&source.read().checked()?.headers())?;
    node.announce()?;
    wait_for("the new block", || Ok(chain.status().is_some_and(|s| s.tip.is_some_and(|t| t.height == 41))))?;
    let answer = read(&mut chain, 0)?;
    assert_eq!(answer.at.height, 41);
    assert!(matches!(chain.next(Some(tip)), Ok(Step::Block(facts)) if facts.hash == answer.at.hash));
    Ok(())
}

/// The program on a pipe, with a state that has a full stretch of the
/// output MMR: a wallet that names a block of the chain by which that
/// stretch was full is given it at once, without range proofs, and no
/// node is asked for it. Named a block of another branch, the program
/// has nothing to give before the range proofs are there.
///
/// The state is put into the data directory beforehand: it is too large
/// for the messages of the test network. The headers and the blocks come
/// from the node.
#[test]
fn a_wallet_that_names_its_block_is_spared_the_range_proofs() -> TestResult {
    let source = Source::mine_from(236, false);
    let first_full = source.blocks.get(1..=210).checked()?.iter()
        .find(|block| grin_core::core::pmmr::n_leaves(block.header.output_mmr_size) >= 2048)
        .checked()?;
    let full_at = usize::try_from(first_full.header.height).checked()?;
    let block = |height: usize| -> TestResult<Tip> { Ok(Tip {
        height: height as u64,
        hash: hash_bytes(&source.blocks.get(height).checked()?.header),
    }) };
    let (since, earlier) = (block(full_at)?, block(full_at.checked_sub(1).checked()?)?);
    let live = live_at(&source, 236)?;
    let archive = source.archive();
    let (first, last) = id(0).segment_pos_range(archive.output_mmr_size);
    let want: Vec<OutputFact> = expected(&source, &live, 210)?
        .into_iter()
        .filter(|o| (first..=last).contains(&o.pos))
        .map(|o| OutputFact { proof: Vec::new(), ..o })
        .collect();
    assert!(want.len() > 100);

    let t = Temp::new("old-bare")?;
    std::fs::write(t.0.join(TEST_START_FILE), TestChain::from_headers(source.headers()).record(14)).checked()?;
    {
        let (mut store, _) = fly_chain_state::store::Store::open(&t.0, archive.clone()).checked()?;
        while store.wanted() != fly_chain_state::archive::Wanted::Nothing {
            source.serve_store(&mut store).checked()?;
        }
    }
    let source = Arc::new(RwLock::new(source));
    let node = Node::with_state(&source)?;
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_string(),
        peers: vec![node.addr.to_string()],
        start_timeout_secs: 30,
        direct_post: false,
        tor_off: false,
        tor_bridges: String::new(), own_point_digest: None,
    };
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    let tip = chain.status().checked()?.tip.checked()?;
    assert_eq!(tip.height, 236);
    let asked = node.served.proofs_asked.load(Ordering::Relaxed);

    let mut answer = None;
    wait_for("the bare piece", || Ok({
        answer = chain.old_outputs_since(0, since).ok();
        answer.is_some()
    }))?;
    let answer = answer.checked()?;
    assert!(answer.bare);
    assert_eq!((answer.at, answer.before, answer.pieces, answer.next), (tip, 210, 2, Some(1)));
    assert_eq!(answer.outputs, want);
    assert_eq!(node.served.proofs_asked.load(Ordering::Relaxed), asked, "no node was asked for it");
    // one block earlier the stretch was not full; a block of another
    // branch says nothing about what the wallet has seen: no bare piece
    assert_eq!(chain.old_outputs_since(0, earlier), Err(Unknown));
    assert_eq!(chain.old_outputs_since(0, Tip { height: since.height, hash: earlier.hash }), Err(Unknown));
    assert_eq!(chain.old_outputs(0), Err(Unknown));
    assert!(chain.alive());
    Ok(())
}

/// A node that sends range proofs the verified header does not commit to
/// is left for good; an honest node is asked instead, and nothing of what
/// the first one sent reaches the wallet.
#[test]
fn a_node_that_sends_other_range_proofs_is_left() -> TestResult {
    let source = chain_of_40();
    let liar = Node::with_state(&source)?;
    let (_t, mut chain) = program("badproofs", &source, &[&liar])?;
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    liar.served.bend_proofs.store(true, Ordering::Relaxed);
    let (asked, connections) = (liar.served.proofs_asked.load(Ordering::Relaxed), liar.peers.lock().checked()?.len());
    assert_eq!(chain.old_outputs(0), Err(Unknown));
    wait_for("the remark", || Ok(chain.problem().is_some_and(|text| text.contains("range proofs that do not fit the verified header"))))?;
    assert_eq!(chain.old_outputs(0), Err(Unknown));
    // Left, and for good. The wallet goes on asking for eight seconds:
    // the node is not asked again and not connected to again.
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        assert_eq!(chain.old_outputs(0), Err(Unknown));
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(liar.served.proofs_asked.load(Ordering::Relaxed) <= asked + 2, "it was asked again and again");
    assert_eq!(liar.peers.lock().checked()?.len(), connections, "it was connected to again");
    drop(chain);

    let honest = Node::with_state(&source)?;
    let (_t, mut chain) = program("goodproofs", &source, &[&liar, &honest])?;
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    let answer = read(&mut chain, 0)?;
    for o in &answer.outputs {
        let source = source.read().checked()?;
        let in_block = source.blocks.iter().flat_map(|b| b.outputs()).find(|out| out.commitment().0 == o.commit).checked()?;
        assert_eq!(o.proof, (*in_block.proof().proof.get(..in_block.proof().plen).checked()?).to_vec());
    }
    assert!(!answer.outputs.is_empty());
    Ok(())
}

/// The chain moves to another branch while the wallet reads. What the
/// program held said what was unspent on the branch that is gone; it is
/// fetched again, and the piece names a block of the new branch.
#[test]
fn pieces_are_fetched_again_when_the_chain_moves() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let (_t, mut chain) = program("oldreorg", &source, &[&node])?;
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    let first = read(&mut chain, 0)?;
    assert_eq!(first.at.height, 40);
    // held: asked for again, it is given at once, and no node is asked
    let asked = node.served.proofs_asked.load(Ordering::Relaxed);
    assert_eq!(chain.old_outputs(0), Ok(first.clone()));
    assert_eq!(node.served.proofs_asked.load(Ordering::Relaxed), asked);

    // a heavier branch that leaves this one at 38; the wallet goes on asking
    source.write().checked()?.branch(38, 4);
    node.set(&source.read().checked()?.headers())?;
    node.announce()?;
    let tip = hash_bytes(&source.read().checked()?.blocks.get(42).checked()?.header);
    let mut last = None;
    wait_for("the other branch", || Ok({
        last = chain.old_outputs(0).ok();
        last.as_ref().is_some_and(|old| old.at == Tip { height: 42, hash: tip })
    }))?;
    assert!(node.served.proofs_asked.load(Ordering::Relaxed) > asked, "what was held was handed over after the blocks were taken back");
    assert_eq!(last.checked()?.outputs, first.outputs, "the five that are never spent, on this branch as well");
    Ok(())
}

/// With everything on file the program keeps three nodes. When a wallet
/// starts to read the old outputs, more nodes are connected to: there is
/// much to fetch again.
#[test]
fn more_nodes_are_asked_while_a_wallet_reads() -> TestResult {
    let source = chain_of_40();
    let first = Node::with_state(&source)?;
    let (t, chain) = program("oldmany", &source, &[&first])?;
    let mut chain = chain;
    wait_for("the blocks", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    drop(chain);
    std::thread::sleep(Duration::from_secs(1));

    // the same data directory, six fresh nodes
    let nodes = (0..6).map(|_| Node::with_state(&source)).collect::<TestResult<Vec<_>>>()?;
    let connected = |nodes: &[Node]| nodes.iter().try_fold(0usize, |count, node| {
        count.checked_add(node.peers.lock().checked()?.len()).checked()
    });
    let config = Config {
        network: 3,
        genesis: Net::Automated.genesis_hash(),
        data_dir: t.0.to_str().checked()?.to_string(),
        peers: nodes.iter().map(|node| node.addr.to_string()).collect(),
        start_timeout_secs: 30,
        direct_post: false,
        tor_off: false,
        tor_bridges: String::new(), own_point_digest: None,
    };
    let mut chain = PipeChain::spawn(std::path::Path::new(FLY), &config, Duration::from_secs(10)).checked()?;
    wait_for("the blocks from the files", || Ok(chain.status().is_some_and(|s| s.level == Level::AtTip)))?;
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(connected(&nodes)?, 3, "nothing to fetch");
    // the wallet reads
    wait_for("more nodes", || Ok({
        let _ = chain.old_outputs(0);
        connected(&nodes)? == 6
    }))?;
    Ok(())
}

/// `fly-chain old`: the program reads the old outputs by itself, the way
/// it is tried against the real networks.
#[test]
fn the_program_reads_the_old_outputs_by_itself() -> TestResult {
    let source = chain_of_40();
    let node = Node::with_state(&source)?;
    let t = Temp::new("oldtrial")?;
    let record = TestChain::from_headers(source.read().checked()?.headers()).record(14);
    std::fs::write(t.0.join(TEST_START_FILE), record).checked()?;
    let run = read_old(&t, &[node.addr], 60)?;
    assert_eq!(run.code, 0, "{}", run.out);
    let number = |key: &str| run.field("old: pieces=", key)?.parse::<u64>().checked();
    assert_eq!((number("pieces")?, number("outputs")?, number("at")?, number("before")?), (1, 5, 40, 20));
    assert_eq!(number("proof_bytes")?, 5 * 675);
    Ok(())
}

/// The wallet cursor remains in height-11 units even when a standard node
/// supplies two pieces at a time. A restarted chain reads the same verified
/// bytes and checks them against the current archive before answering.
#[test]
fn large_rangeproofs_resume_on_disk_and_fall_back_without_changing_the_cursor() -> TestResult {
    let source = shared();
    let archive = source.archive();
    let live = live_at(source, 221)?;
    let peer = SocketAddr::from(([127, 0, 0, 1], 3414));
    let now = Instant::now();
    let profile = tempfile::tempdir().checked()?;
    let large = SegmentIdentifier { height: 12, idx: 0 };
    let mut old = Old::for_profile(profile.path());
    old.serve_at(&archive, &live);
    assert_eq!(old.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(old.plan(now, &[peer]), vec![(peer, archive.hash(), large)]);
    let segment = source.chain.segmenter().checked()?.rangeproof_segment(large).checked()?;
    assert_eq!(old.arrived(peer, archive.hash(), segment, &live), Came::Taken);
    let first = old.ask(0, None, now, &live).checked()?;
    drop(old);
    let mut again = Old::for_profile(profile.path());
    again.serve_at(&archive, &live);
    let second = again.ask(1, None, now, &live).checked()?;
    let mut all = first.outputs;
    all.extend(second.outputs);
    assert_eq!(all, expected(source, &live, 210)?);
    assert_eq!(second.next, None);
    assert!(again.plan(now, &[peer]).is_empty());
    let cache = profile.path().join("scan-segments-v1");
    let cached = std::fs::read_dir(&cache).checked()?.next().checked()?.checked()?.path();
    drop(again);
    // The file can decode successfully and identify the right archive and index
    // while committing to a different leaf. Both failure modes must refetch.
    let segment = source.chain.segmenter().checked()?.rangeproof_segment(large).checked()?;
    let (sid, positions, hashes, leaf_positions, mut leaves, path) = segment.parts();
    let live_position = all.first().checked()?.pos;
    let leaf = leaf_positions.iter().position(|&pos| pos == live_position).checked()?;
    *leaves.get_mut(leaf).checked()?.proof.first_mut().checked()? ^= 1;
    let altered = Segment::from_parts(sid, positions, hashes, leaf_positions, leaves, path);
    let valid_encoding = grin_core::ser::ser_vec(&altered, grin_core::ser::ProtocolVersion::local()).checked()?;
    std::fs::write(&cached, valid_encoding).checked()?;
    let mut tampered = Old::for_profile(profile.path());
    tampered.serve_at(&archive, &live);
    assert_eq!(tampered.ask(0, None, now, &live), Err(Unknown));
    assert!(!cached.exists());
    drop(tampered);
    std::fs::write(&cached, b"interrupted disk data").checked()?;
    let mut retry = Old::for_profile(profile.path());
    retry.serve_at(&archive, &live);
    assert_eq!(retry.ask(0, None, now, &live), Err(Unknown));
    assert_eq!(retry.plan(now, &[peer]), vec![(peer, archive.hash(), large)]);
    let later = now
        .checked_add(fly_chain::schedule::SEGMENT_TIMEOUT)
        .checked()?
        .checked_add(ASK_GAP)
        .checked()?;
    assert!(retry.expire(later).is_empty());
    retry.ask(0, None, later, &live).err().checked()?;
    assert_eq!(retry.plan(later, &[peer]), vec![(peer, archive.hash(), id(0))]);
    let small = source.chain.segmenter().checked()?.rangeproof_segment(id(0)).checked()?;
    assert_eq!(retry.arrived(peer, archive.hash(), small, &live), Came::Taken);
    assert_eq!(retry.ask(0, None, later, &live).checked()?.next, Some(1));
    let abandoned = cache.join("scan-1234abcd5678.part");
    std::fs::write(&abandoned, b"incomplete").checked()?;
    retry.completed().checked()?;
    assert_eq!(std::fs::read_dir(cache).checked()?.count(), 0);
    Ok(())
}
