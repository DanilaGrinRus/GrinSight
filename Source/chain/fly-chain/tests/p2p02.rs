//! Paired offline replay. Set FLY_STATE_TEST_CHAINS to the same isolated
//! cache for both builds, then run cargo test --test p2p02 -- --nocapture.
//! The clock below models the network only. CPU and peak memory belong to
//! the test process and are sampled separately. No real sockets or funds.
#[path = "../../../test-support/checked.rs"]
mod checked;

use checked::{Checked, TestResult};
use fly_chain::follow::{Follow, Got};
use fly_chain::schedule::{Piece, MAX_SILENT, SEGMENT_TIMEOUT};
use fly_chain::state::{Arrived, Fetch, Took};
use fly_chain_headers::{chain::HeaderChain, hash_bytes, testkit::TestChain, Net};
use fly_chain_state::testkit::Source;
use grin_chain::txhashset::BitmapSegment;
use grin_core::core::hash::Hashed;
use grin_core::ser::{ser_vec, ProtocolVersion, Writeable};
use grin_p2p::msg::Headers;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

// Response bytes on the Grin wire. A segment carries the archive hash and,
// for output and bitmap segments, the complementing root. No TCP/Tor framing.
fn bytes<T: Writeable>(body: &T) -> TestResult<usize> {
    Ok(11 + ser_vec(body, ProtocolVersion::local()).checked()?.len())
}

fn reply(source: &Source, part: Piece) -> TestResult<(Arrived, usize)> {
    let sender = source.chain.segmenter().checked()?;
    Ok(match part {
        Piece::Bitmap(id) => {
            let (segment, output_root) = sender.bitmap_segment(id).checked()?;
            let n = bytes(&BitmapSegment::from(segment.clone()))? + 64;
            (Arrived::Bitmap { segment, output_root }, n)
        }
        Piece::Output(id) => {
            let segment = sender.output_segment(id).checked()?.0;
            let n = bytes(&segment)? + 64;
            (Arrived::Output(segment), n)
        }
        Piece::RangeproofTail(id) => {
            let segment = sender.rangeproof_segment(id).checked()?;
            let n = bytes(&segment)? + 32;
            (Arrived::Rangeproof(segment), n)
        }
        Piece::KernelTail(id) => {
            let segment = sender.kernel_segment(id).checked()?;
            let n = bytes(&segment)? + 32;
            (Arrived::Kernel(segment), n)
        }
    })
}

#[derive(Default)]
struct Row {
    ms: u64,
    last_progress: u64,
    max_idle: u64,
    bytes: usize,
    replies: Vec<u64>,
    missing: usize,
}

impl Row {
    fn progress(&mut self, delay: u64, bytes: usize) {
        self.ms += delay;
        self.max_idle = self.max_idle.max(self.ms - self.last_progress);
        self.last_progress = self.ms;
        self.bytes += bytes;
        self.replies.push(delay);
    }
}

fn replay(source: &Source, pair: u64, warm: bool, silent: bool) -> TestResult<Row> {
    let dir = tempfile::tempdir().checked()?;
    let archive = source.archive();
    let headers = source.headers();
    let record = TestChain::from_headers(headers.clone()).record(14);
    let (mut chain, _) = HeaderChain::open(dir.path(), Net::Automated, &record).checked()?;
    // Catch up through 39, then supply a new verified block. Waiting for
    // that next block is outside the measured synchronisation interval.
    let batch = headers.get(15..40).checked()?;
    chain.offer(batch, 2_000_000_000).checked()?;
    let a = SocketAddr::from(([127, 0, 0, 1], 3414));
    let b = SocketAddr::from(([127, 0, 0, 1], 3415));
    let mut fetch = Fetch::open(dir.path(), archive.clone(), false).checked()?;
    let mut row = Row::default();
    let start = Instant::now() + Duration::from_secs(10);
    let at = |ms| start + Duration::from_millis(ms);
    if warm {
        // Resume the verified header file and one persisted PIBD segment.
        // This is a state cache, independent of peer discovery and XT.
        let plan = fetch.plan(start, &[a, b]);
        let [(from, part @ Piece::Bitmap(_))] = plan.as_slice() else {
            return Err("missing initial bitmap".into());
        };
        assert_eq!(fetch.arrived(*from, archive.hash(), reply(source, *part)?.0), Took::Taken);
        drop(fetch);
        drop(chain);
        (chain, _) = HeaderChain::open(dir.path(), Net::Automated, &record).checked()?;
        fetch = Fetch::open(dir.path(), archive.clone(), false).checked()?;
        assert_eq!(fetch.opened().kept, 1);
    } else {
        row.progress(150 + 5 * pair, bytes(&Headers { headers: batch.to_vec() })?);
    }
    assert_eq!(chain.tip().height, 39);
    let mut rescued = false;
    let mut stalled = None;
    while !fetch.complete() {
        assert!(row.ms < 60_000, "PIBD did not recover");
        assert!(fetch.expire(at(row.ms)).is_empty());
        let plan = if rescued {
            fetch.plan(at(row.ms), &[b])
        } else {
            fetch.plan(at(row.ms), &[a, b])
        };
        if plan.is_empty() {
            row.ms += 50;
            continue;
        }
        let [(from, part)] = plan.as_slice() else { return Err("unexpected extra request".into()) };
        if silent && matches!(part, Piece::RangeproofTail(_)) {
            assert_eq!(fetch.progress().1, 2, "the two earlier segments must survive");
            if *from == a {
                stalled = Some(*part);
                row.missing += 1;
                row.ms += 50;
                continue;
            }
            assert_eq!(*from, b);
            assert_eq!(stalled, Some(*part));
            rescued = true;
        }
        let (answer, n) = reply(source, *part)?;
        assert_eq!(fetch.arrived(*from, archive.hash(), answer), Took::Taken);
        if stalled == Some(*part) {
            let kept = fetch.progress();
            assert_eq!(fetch.arrived(a, archive.hash(), reply(source, *part)?.0), Took::Unasked);
            assert_eq!(fetch.progress(), kept);
            assert_eq!(fetch.header().hash(), archive.hash());
            println!("PIBD archive={:?} part={part:?} first={a} next={b} reason=stalled kept=2 reset=false duplicate=ignored", archive.hash());
            stalled = None;
        }
        row.progress(if *from == a { 300 } else { 410 } + 10 * pair, n);
    }
    assert_eq!(row.missing, usize::from(silent));
    assert_eq!(rescued, silent);
    assert_eq!(fetch.progress(), (4, 4));
    let state = fetch.take_state().checked()?;
    let mut follow = Follow::open(dir.path(), state, &chain).checked()?;
    for height in 21..=40 {
        if height == 40 {
            chain.offer(headers.get(40..).checked()?, 2_000_000_000).checked()?;
        }
        let block = source.blocks.get(height).checked()?;
        let plan = follow.plan(at(row.ms), &chain, &[b]);
        assert_eq!(plan, [(b, block.header.height, hash_bytes(&block.header))]);
        assert_eq!(follow.arrived(b, block.clone(), &chain), Got::Taken);
        let h = &block.header;
        assert_eq!(follow.header().hash(), h.hash());
        assert_eq!(follow.live().roots(), (h.output_root, h.range_proof_root, h.kernel_root));
        if height != 40 {
            row.progress(300 + 5 * pair, bytes(block)?);
        }
    }
    assert_eq!(follow.unspent(), source.unspent_at(40).len());
    Ok(row)
}

/// Deterministic expiry of one outstanding segment. The earlier bitmap and
/// outputs must survive both a lost connection and repeated silent deadlines.
#[test]
fn segment_reassigned_without_restarting_the_archive() -> TestResult {
    let source = Source::thin(40);
    source.compact();
    let archive = source.archive();
    let other_hash = source.blocks.last().checked()?.header.hash();
    assert_ne!(archive.hash(), other_hash);
    let a = SocketAddr::from(([127, 0, 0, 1], 3414));
    let b = SocketAddr::from(([127, 0, 0, 1], 3415));
    for reason in ["disconnected", "timeout", "repeated-timeout"] {
        let dir = tempfile::tempdir().checked()?;
        let mut fetch = Fetch::open(dir.path(), archive.clone(), false).checked()?;
        let mut now = Instant::now() + Duration::from_secs(10);
        assert!(fetch.plan(now, &[]).is_empty());
        assert!(!fetch.complete());
        for _ in 0..2 {
            let plan = fetch.plan(now, &[a]);
            let [(from, part)] = plan.as_slice() else { return Err("missing prefix".into()) };
            assert_eq!(fetch.arrived(*from, archive.hash(), reply(&source, *part)?.0), Took::Taken);
            now += Duration::from_secs(1);
        }
        let prefix = fetch.progress();
        assert_eq!(prefix.1, 2);
        let plan = fetch.plan(now, &[a]);
        let [(_, part @ Piece::RangeproofTail(_))] = plan.as_slice() else {
            return Err("missing rangeproof tail".into());
        };
        if reason == "disconnected" {
            fetch.forget(a);
        } else {
            let count = if reason == "timeout" { 1 } else { MAX_SILENT };
            for attempt in 1..=count {
                now += SEGMENT_TIMEOUT + Duration::from_millis(1);
                let retired = fetch.expire(now);
                if attempt == MAX_SILENT {
                    assert_eq!(retired, [a]);
                    fetch.forget(a);
                } else {
                    assert!(retired.is_empty());
                }
                if attempt < count {
                    assert_eq!(fetch.plan(now, &[a]), [(a, *part)]);
                }
            }
        }
        assert_eq!(fetch.progress(), prefix);
        assert!(fetch.plan(now, &[]).is_empty());
        let alternatives = if reason == "timeout" { vec![a, b] } else { vec![b] };
        assert_eq!(fetch.plan(now, &alternatives), [(b, *part)]);
        // An old archive reply from B must not consume B's valid request.
        assert_eq!(fetch.arrived(b, other_hash, reply(&source, *part)?.0), Took::Unasked);
        assert_eq!(fetch.progress(), prefix);
        assert_eq!(fetch.arrived(b, archive.hash(), reply(&source, *part)?.0), Took::Taken);
        let kept = fetch.progress();
        assert_eq!(kept.1, 3);
        assert_eq!(fetch.arrived(a, archive.hash(), reply(&source, *part)?.0), Took::Unasked);
        assert_eq!(fetch.progress(), kept);
        assert_eq!(fetch.header().hash(), archive.hash());
        println!("PIBD archive={:?} part={part:?} first={a} next={b} reason={reason} kept=2 reset=false duplicate=ignored", archive.hash());
    }
    Ok(())
}

#[test]
fn paired_pibd_replay() -> TestResult {
    let source = Source::thin(40);
    source.compact();
    println!("P2P02 archive={:?} tip={:?}", hash_bytes(&source.archive()),
        hash_bytes(&source.blocks.last().checked()?.header));
    for warm in [false, true] {
        for silent in [false, true] {
            for pair in 0..10 {
                let row = replay(&source, pair, warm, silent)?;
                // The stalled sender sends no bytes. Every answer above
                // must advance state, so duplicate bytes must be zero.
                println!("P2P02 warm={warm} silent={silent} pair={pair} ready_ms={} max_idle_ms={} bytes={} duplicate_bytes=0 reconnects=0 missing={} replies_ms={:?}",
                    row.ms, row.max_idle, row.bytes, row.missing, row.replies);
            }
        }
    }
    Ok(())
}
