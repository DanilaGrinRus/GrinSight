use super::*;
mod pibd;
use std::time::{Duration, Instant};

#[test]
fn explicit_sources_only_no_shared_grin_or_gszkr_configuration() {
    let config = parse(b"receive 127.0.0.1:33001\nreceive 127.0.0.1:33002\nshare 127.0.0.1:33002");
    let ordinary = SocketAddr::from((std::net::Ipv4Addr::LOCALHOST.to_ipv6_mapped(), 33001));
    assert!(config.is_some_and(
        |c| c.dedicated_sources(std::iter::once(ordinary)).is_empty()
            && c.dedicated_sources(std::iter::empty()).len() == 1
    ));
    for data in [
        "receive node.invalid:34000",
        "receive 0.0.0.0:33001",
        "share 127.0.0.1:80",
        "share 127.0.0.1:33001\nshare 127.0.0.1:33002",
        "receive ../wallet",
    ] {
        assert!(parse(data.as_bytes()).is_none());
    }
}

#[test]
// `acquire` and `Fetch::plan` are called directly; the node's own step from
// a failed compact source to PIBD (`tend_compact`) is not entered here.
fn failed_compact_acquire_leaves_no_cache_and_a_fresh_fetch_plans_pibd_on_ordinary_peer() -> io::Result<()> {
    Net::Test.enter();
    let dir = tempfile::tempdir()?;
    let header = grin_core::genesis::genesis_test().header;
    let mut fetch =
        crate::state::Fetch::open(dir.path(), header.clone(), false).map_err(|_| invalid())?;
    let ordinary = TcpListener::bind(("127.0.0.1", 0))?;
    let peer = ordinary.local_addr()?;
    let gone = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?;
    assert!(Session::new(dir.path()).config.sources.is_empty());
    assert!(acquire(
        dir.path(),
        &header,
        Net::Test,
        &Route::Native,
        &[gone],
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(!dir.path().join(CACHE).exists());
    assert!(!fetch.complete() && !fetch.file_trouble() && !fetch.fault());
    assert_eq!(fetch.progress().1, 0);
    let plan = fetch.plan(Instant::now(), &[peer]);
    assert!(
        matches!(plan.as_slice(), [(chosen,crate::schedule::Piece::Bitmap(_))] if *chosen == peer)
    );
    ordinary.set_nonblocking(true)?;
    assert!(matches!(ordinary.accept(),Err(err) if err.kind() == io::ErrorKind::WouldBlock));
    Ok(())
}

#[test]
#[ignore = "requires the local read-only public PIBD fixture, uses loopback only"]
fn public_compact_archive_roundtrip() -> io::Result<()> {
    use crate::node::{
        kernel_basis::public_fixture::{frame, selected, A},
        kernel_history,
    };
    use fly_chain_state::{
        advance::Maturity,
        archive::{rangeproof_segments, rangeproofs_of},
        blocks::Blocks,
        tally::Basis,
    };
    use grin_core::core::{Block, Output};
    use grin_p2p::msg::SegmentResponse;
    use grin_util::secp::pedersen::RangeProof;
    let now = Instant::now();
    let dir = tempfile::tempdir()?;
    let (old, chain) = selected(dir.path());
    let header = chain.header_at(A)?.ok_or_else(invalid)?;
    let (store, pibd) = pibd::replay(dir.path(), &header)?;
    let archive_bytes = store.file_len();
    let state = store.finish().ok_or_else(invalid)?;
    let start = Instant::now();
    let bytes = compact::pack_archive(dir.path(), &header, &|| false)?;
    let payload = bytes.len();
    let wire_bytes = payload
        .saturating_add(payload.div_ceil(wire::PART).saturating_mul(32))
        .saturating_add(74 + 42);
    println!(
        "public A={A} PIBD archive={archive_bytes} compact encoded bytes={payload} encode_ms={}",
        start.elapsed().as_millis()
    );

    let context = wire::context(Net::Main, &header)?;
    let bundle = wire::Bundle::new(&context, bytes)?;
    let socket = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = socket.local_addr()?;
    let receiver = tempfile::tempdir()?;
    let stop = AtomicBool::new(false);
    let transfer = Instant::now();
    let mut candidate = thread::scope(|scope| -> io::Result<Candidate> {
        let server = scope.spawn(|| wire::serve(socket, bundle, &stop));
        let result = acquire(
            receiver.path(),
            &header,
            Net::Main,
            &Route::Native,
            &[addr],
            &stop,
        );
        stop.store(true, Ordering::Release);
        server.join().map_err(|_| invalid())??;
        result
    })?;
    assert!(u64::try_from(wire_bytes).map_err(|_| invalid())? < pibd);
    println!("loopback compact protocol bytes={wire_bytes} PIBD loopback bytes={pibd} transfer_and_decode_ms={}",transfer.elapsed().as_millis());
    candidate
        .staged
        .take()
        .ok_or_else(invalid)?
        .persist(receiver.path().join(CACHE))?;
    let mut fetch =
        crate::state::Fetch::open(receiver.path(), header.clone(), false).map_err(|_| invalid())?;
    let restored = cached(receiver.path(), &header).ok_or_else(invalid)?;
    assert!(fetch.accept_compact(restored, candidate.size));
    assert!(fetch.complete());
    assert_eq!(fetch.progress().0, fetch.progress().1);
    let restored = fetch.take_state().ok_or_else(invalid)?;
    for compact in [&candidate.state, &restored] {
        assert_eq!(state.header, compact.header);
        assert_eq!(state.bitmap.root(), compact.bitmap.root());
        assert!(state.unspent == compact.unspent);
        assert_eq!(state.outputs, compact.outputs);
        assert_eq!(state.rangeproofs, compact.rangeproofs);
        assert_eq!(state.kernels, compact.kernels);
    }
    drop(restored);

    let gap = tempfile::tempdir()?;
    let (_, k) = kernel_history::verified_public_sums(gap.path(), &old, &chain);
    let basis = Basis::new(
        old.header(),
        old.raw_excess().ok_or_else(invalid)?,
        &header,
        k,
    )
    .map_err(|_| invalid())?;
    let (mut blocks, _) = Blocks::open_checking(
        receiver.path(),
        || Ok(candidate.state),
        false,
        |height| chain.header_at(height),
        Some(4),
    )
    .map_err(|_| invalid())?;
    let begin = Instant::now();
    while !blocks.check_sums(&basis, 256).map_err(|_| invalid())? {
        assert!(begin.elapsed() < Duration::from_secs(180));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(blocks.live().tally().ok_or_else(invalid)?.raw().1, k);
    assert_eq!(blocks.live().unspent_count(), 353346);
    let response: SegmentResponse<RangeProof> = frame(
        25,
        rangeproof_segments(&header)
            .checked_sub(1)
            .ok_or_else(invalid)?,
    );
    let proofs =
        rangeproofs_of(response.segment, &header, blocks.live().bitmap()).map_err(|_| invalid())?;
    let mut count = 0usize;
    let live = blocks.live().unspent_between(0, u64::MAX);
    for batch in proofs.chunks(64) {
        let mut commitments = Vec::new();
        let mut ranges = Vec::new();
        for (pos, proof) in batch {
            let found = live
                .binary_search_by_key(pos, |row| row.0)
                .map_err(|_| invalid())?;
            commitments.push(grin_util::secp::pedersen::Commitment(
                live.get(found).ok_or_else(invalid)?.1,
            ));
            ranges.push(*proof);
        }
        Output::batch_verify_proofs(&commitments, &ranges).map_err(|_| invalid())?;
        count = count.saturating_add(batch.len());
    }
    assert!(count > 0);
    let next = A.saturating_add(1);
    let block: Block = frame(10, next);
    let expected = chain.header_at(next)?.ok_or_else(invalid)?;
    blocks
        .add(
            &block,
            &expected,
            Maturity::at(next, |h| chain.header_at(h).ok().flatten()),
        )
        .map_err(|_| invalid())?;
    assert_eq!(
        blocks.live().tally().ok_or_else(invalid)?.header(),
        &expected
    );
    assert!(blocks.back()?);
    assert_eq!(blocks.live().tally().ok_or_else(invalid)?.header(), &header);
    use crate::node::zerorisk::{VerifiedPair, RELEASE_KERNELS, RELEASE_RECEIPT};
    let release = VerifiedPair::open(
        RELEASE_RECEIPT,
        RELEASE_KERNELS,
        crate::node::kernel_basis::public_fixture::NOW,
    )
    .map_err(|_| invalid())?;
    let r = release.header().height;
    let mut regular = fly_chain_state::advance::Live::new(state).ok_or_else(invalid)?;
    for h in next..=chain.tip().height {
        let block: Block = frame(10, h);
        let selected = chain.header_at(h)?.ok_or_else(invalid)?;
        let maturity = Maturity::at(h, |at| chain.header_at(at).ok().flatten());
        blocks
            .add(&block, &selected, maturity)
            .map_err(|_| invalid())?;
        regular
            .apply(
                &block,
                &selected,
                fly_chain_state::advance::Check::Arrived,
                maturity,
            )
            .map_err(|_| invalid())?;
        assert_eq!(blocks.live().roots(), regular.roots());
        if h == r {
            assert_eq!(release.header(), &selected);
            assert_eq!(
                blocks.live().tally().ok_or_else(invalid)?.raw().1,
                release.raw_excess().ok_or_else(invalid)?
            );
        }
    }
    blocks.sync()?;
    let expected = blocks.live().tally().cloned().ok_or_else(invalid)?;
    assert_eq!(regular.unspent_count(), 354152);
    assert!(regular.unspent_between(0, u64::MAX) == blocks.live().unspent_between(0, u64::MAX));
    drop(blocks);
    let mut follow = crate::follow::Follow::open_with_state(
        receiver.path(),
        || cached(receiver.path(), &header).ok_or(fly_chain_state::blocks::BlocksError::State),
        &chain,
        [Some(r), None, None],
    )
    .map_err(|_| invalid())?;
    let since = Instant::now();
    while !follow.check_sums(&basis) {
        assert_eq!(follow.sum_error, None);
        assert!(since.elapsed() < Duration::from_secs(180));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(follow.live().tally(), Some(&expected));
    follow.sync();
    crate::node::range_history::tests::check_release_import(&chain, &follow);
    println!("compact and PIBD all 3389 blocks and 354152 UTXOs identical, M5 + M6 after restart");
    println!("reopen, roots, 353346 outputs, M5 tally A/A+1, undo OK. Native tail only={count} elapsed_ms={}",now.elapsed().as_millis());
    Ok(())
}
