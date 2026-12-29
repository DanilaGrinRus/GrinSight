//! Optional, read-only Mainnet fixtures for the two opposite archive orderings.
//! No peer connection, wallet keys, or live profile required.
use super::*;
use crate::node::base::Boundary;
use gpu_point::{resume, VerifiedEndpoint};
use fly_chain_headers::chain::HeaderChain;
use fly_chain_state::{
    advance::Maturity,
    archive::{Wanted, LARGE_OUTPUT_HEIGHT},
    blocks::Blocks,
    store::Store,
};
use grin_core::{
    core::{hash::Hashed, Block},
    ser::{self, DeserializationMode, ProtocolVersion, Readable},
};
use grin_p2p::msg::{OutputBitmapSegmentResponse, OutputSegmentResponse, SegmentResponse};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(in crate::node) const A: u64 = 4_146_480;
const H: u64 = 4_149_868;
const T: u64 = H + 1;
pub(in crate::node) const NOW: u64 = 2_000_000_000;

fn dir() -> PathBuf {
    PathBuf::from(env::var_os("GRINSIGHT_M35_PUBLIC").expect("set fixture location"))
}

pub(in crate::node) fn frame<R: Readable>(kind: u8, idx: u64) -> R {
    let mut buf = Vec::new();
    fs::File::open(dir().join("public-data").join(format!("{kind}-{idx}.bin")))
        .unwrap()
        .take(2_097_153)
        .read_to_end(&mut buf)
        .unwrap();
    assert!(buf.len() <= 2_097_152);
    let mut data = buf.as_slice();
    let decoded = ser::deserialize(
        &mut data,
        ProtocolVersion::local(),
        DeserializationMode::default(),
    )
    .unwrap_or_else(|e| panic!("frame {kind} {idx}: {e:?}"));
    assert!(data.is_empty());
    decoded
}

const OLDER_HEADERS: &[u8] = include_bytes!("../../../../base-point/tests/data/GrinSight-Mainnet-4144219.gsz");
const OLDER_KERNELS: &[u8] = include_bytes!("../../../../base-point/tests/data/GrinSight-Mainnet-4144219.gskpoint");

/// The state of the kernels at block 4,144,219, from the point of RISC Zero
/// 3.1.0 that used to be in the wallet. Its receipts are not looked at. The
/// tests compare it with the real blocks that follow.
pub(in crate::node) struct Older {
    header: BlockHeader,
    record: Vec<u8>,
    count: u64,
    peaks: Vec<grin_core::core::hash::Hash>,
    excess: grin_util::secp::pedersen::Commitment,
}

impl Older {
    pub(in crate::node) fn header(&self) -> &BlockHeader {
        &self.header
    }
    pub(in crate::node) fn record(&self) -> &[u8] {
        &self.record
    }
    pub(in crate::node) fn kernels(&self) -> u64 {
        self.count
    }
    pub(in crate::node) fn peaks(&self) -> &[grin_core::core::hash::Hash] {
        &self.peaks
    }
    pub(in crate::node) fn excess(&self) -> grin_util::secp::pedersen::Commitment {
        self.excess
    }
}

/// `magic 8 | length 4 | container | rest`.
fn split(file: &[u8]) -> (&[u8], &[u8]) {
    let end = 12 + u32::from_be_bytes(file[8..12].try_into().unwrap()) as usize;
    (&file[12..end], &file[end..])
}

/// The block of a `.gsz` file and a header record that starts at it.
pub(in crate::node) fn start_of(file: &[u8]) -> (BlockHeader, Vec<u8>) {
    let (header, context) = split(file);
    let endpoint = VerifiedEndpoint::from_authenticated(header[8 + 152..8 + 264].try_into().unwrap());
    let verifier = resume::continue_from(&endpoint, context.strip_prefix(b"GRINCTX1").unwrap()).unwrap();
    let tip = verifier.tip().clone();
    let record = verifier.record(u64::try_from(tip.timestamp.timestamp()).unwrap()).unwrap();
    (tip, record)
}

/// Number, MMR peaks and sum of the kernels a `.gskpoint` file names.
pub(in crate::node) fn kernels_of(file: &[u8]) -> (u64, Vec<grin_core::core::hash::Hash>, grin_util::secp::pedersen::Commitment) {
    use grin_util::secp::{key::PublicKey, pedersen::Commitment, ContextFlag, Secp256k1};
    let (kernels, peaks) = split(file);
    let state = &kernels[8 + 145..8 + 250];
    let secp = Secp256k1::with_caps(ContextFlag::Commit);
    let sum = PublicKey::from_slice(&secp, &state[40..73]).unwrap();
    (
        u64::from_be_bytes(state[..8].try_into().unwrap()),
        peaks[1..].chunks_exact(32).map(grin_core::core::hash::Hash::from_vec).collect(),
        Commitment::from_pubkey(&secp, &sum).unwrap(),
    )
}

pub(in crate::node) fn older() -> Older {
    let (header, record) = start_of(OLDER_HEADERS);
    let (count, peaks, excess) = kernels_of(OLDER_KERNELS);
    Older { record, header, count, peaks, excess }
}

pub(in crate::node) fn selected(path: &Path) -> (Older, HeaderChain) {
    let old = older();
    let (mut chain, _) = HeaderChain::open(path, Net::Main, &old.record).unwrap();
    let mut tail = Vec::new();
    fs::File::open(dir().join("after4144219.bin"))
        .unwrap()
        .take(4 << 20)
        .read_to_end(&mut tail)
        .unwrap();
    let mut bytes = tail.as_slice();
    let mut batch = Vec::new();
    while !bytes.is_empty() {
        let len = u16::from_be_bytes(bytes[..2].try_into().unwrap()) as usize;
        batch.push(fly_chain_headers::read_header(&bytes[2..2 + len]).unwrap());
        bytes = &bytes[2 + len..];
        if batch.len() == 128 || bytes.is_empty() {
            chain.offer(&batch, NOW).unwrap();
            batch.clear();
        }
    }
    assert_eq!(chain.tip().height, T);
    assert_eq!(crate::node::archive_height(T), A);
    assert_eq!(
        chain.header_at(old.header().height).unwrap().as_ref(),
        Some(old.header())
    );
    (old, chain)
}

pub(in crate::node) fn archive(dir: &Path, a: &BlockHeader) -> Store {
    let mut store = Store::begin(dir, a.clone()).unwrap();
    assert!(store.set_output_height(LARGE_OUTPUT_HEIGHT));
    loop {
        match store.wanted() {
            Wanted::Bitmap(id) => {
                let b: OutputBitmapSegmentResponse = frame(21, id.idx);
                assert_eq!(b.block_hash, a.hash());
                store.add_bitmap(b.segment.into(), b.output_root).unwrap();
            }
            Wanted::Output(id) => {
                let o: OutputSegmentResponse = frame(23, id.idx);
                assert_eq!(o.response.block_hash, a.hash());
                store.add_output(o.response.segment).unwrap();
            }
            Wanted::RangeproofTail(id) => {
                let r: SegmentResponse<_> = frame(25, id.idx);
                assert_eq!(r.block_hash, a.hash());
                store.add_rangeproof_tail(r.segment).unwrap();
            }
            Wanted::KernelTail(id) => {
                let k: SegmentResponse<_> = frame(27, id.idx);
                assert_eq!(k.block_hash, a.hash());
                store.add_kernel_tail(k.segment).unwrap();
            }
            Wanted::Nothing => break,
        }
    }
    store.sync().unwrap();
    store
}

#[test]
#[ignore = "public PIBD snapshot 4146480 and 3389 consecutive blocks"]
fn public_snapshot_m3_m5_archive_blocks_restart() {
    let start = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let (old, mut chain) = selected(path);
    println!(
        "ordinary verified headers + historical basis ms={}",
        start.elapsed().as_millis()
    );
    let pair = Boundary::unproved();
    let header = |h| chain.header_at(h).unwrap().unwrap();
    let a = header(A);
    assert!(crate::node::gpu_archive::binds_archive(&chain, &a));
    assert_eq!(&header(H), pair.header());
    let count = pmmr::n_leaves(a.kernel_mmr_size);
    assert_eq!(count, 6_483_399);
    let mut progress = Coverage {
        required: true,
        phase: "checking",
        reason: "waiting_blocks",
        height: Some(H),
        archive_height: Some(A),
        verified_height: Some(H),
        kernels: Some(pair.kernels()),
    };
    let state_start = Instant::now();
    let store = archive(path, &a);
    println!(
        "headers and archive ms={} segments={} bytes={}",
        start.elapsed().as_millis(),
        store.saved_segments(),
        store.file_len()
    );
    let state = store.finish().unwrap();
    let gap_dir = tempfile::tempdir().unwrap();
    let (_, ka) = crate::node::kernel_history::verified_public_sums(gap_dir.path(), &old, &chain);
    let early = Basis::new(old.header(), old.excess(), &a, ka).unwrap();
    let current = Basis::new(
        pair.header(),
        pair.excess(),
        pair.header(),
        pair.excess(),
    )
    .unwrap();
    let (mut blocks, _) =
        Blocks::open_checking(path, || Ok(state), false, |h| Ok(Some(header(h))), Some(4)).unwrap();
    finish_tally(&mut blocks, &early);
    stock_check(&blocks, ka);
    #[cfg(feature = "gs11")]
    let archive_totals = blocks.live().tally().unwrap().raw();
    assert_eq!(blocks.live().unspent_count(), 353346);
    let model = Basis::new(&a, ka, &a, ka).unwrap();
    finish_tally(&mut blocks, &model);
    finish_tally(&mut blocks, &early);
    let mut multi = 0;
    let mut added = 0;
    for height in A + 1..=T {
        let block: Block = frame(10, height);
        added += block.kernels().len() as u64;
        multi += usize::from(block.kernels().len() > 1);
        blocks
            .add(
                &block,
                &header(height),
                Maturity::at(height, |h| Some(header(h))),
            )
            .unwrap();
        progress = progress.with_blocks(
            pair.header(),
            &a,
            blocks.live().header(),
            chain.tip_header(),
        );
        assert_eq!(progress.covers(T), height == T);
        if height == H {
            let (u, k) = blocks.live().tally().unwrap().raw();
            assert_eq!(k, pair.excess());
            assert!(tally::compare_raw(pair.header(), u, ka).is_err());
            stock_check(&blocks, k);
            for n in [1, 2, 4] {
                assert_eq!(independent_sum(&blocks, n), u);
            }
            assert_eq!(added, 3675);
            assert_eq!(count + added, pair.kernels());
            assert_eq!(blocks.live().roots().2, pair.header().kernel_root);
            assert_eq!(blocks.live().header().kernel_mmr_size, 12_974_137);
        }
    }
    assert_eq!(added, 3676);
    assert_eq!(multi, 235);
    let at_t = blocks.live().tally().unwrap().raw();
    assert_eq!(independent_sum(&blocks, 4), at_t.0);
    stock_check(&blocks, at_t.1);
    println!("T 3389 blocks including {multi} multi-kernel, 3676 kernels");
    assert_eq!(progress.kernels, Some(6_487_075));
    assert_eq!(blocks.live().header().kernel_mmr_size, 12_974_138);
    blocks.sync().unwrap();
    let outputs = blocks.live().unspent_between(0, u64::MAX);
    println!(
        "paired archive and blocks ms={}",
        state_start.elapsed().as_millis()
    );
    let roots = blocks.live().roots();
    assert_eq!(roots.2, header(T).kernel_root);
    println!(
        "checked through T ms={} added={} unspent={} blocks_bytes={}",
        start.elapsed().as_millis(),
        added,
        outputs.len(),
        blocks.file_len()
    );
    drop(blocks);
    let restart = Instant::now();
    let (store, _) = Store::open(path, a.clone()).unwrap();
    let (mut reopened, _) = Blocks::open_checking(
        path,
        || Ok(store.finish().unwrap()),
        false,
        |h| Ok(Some(header(h))),
        Some(4),
    )
    .unwrap();
    assert!(reopened.live().tally().is_none());
    #[cfg(feature = "gs11")]
    assert!(reopened.live().sums_before_origin(&a, pair.header()).is_none());
    finish_tally(&mut reopened, &current);
    #[cfg(feature = "gs11")]
    {
        // Independent forward sum from the older receipt at A versus
        // subtracting the complete suffix from the newly verified receipt at H.
        assert_eq!(reopened.live().sums_before_origin(&a, pair.header()), Some(archive_totals));
        let mut other = a.clone();
        other.prev_hash = pair.header().prev_hash;
        assert!(reopened.live().sums_before_origin(&other, pair.header()).is_none());
        assert!(reopened.live().sums_before_origin(&a, &a).is_none());
        println!("GS11 verified both archive sums independently at {A} before origin {H}");
    }
    assert_eq!(reopened.live().tally().unwrap().raw(), at_t);
    assert_eq!(reopened.live().header(), chain.tip_header());
    assert_eq!(reopened.live().roots(), roots);
    assert!(outputs == reopened.live().unspent_between(0, u64::MAX));
    println!(
        "current profile state reopened ms={}",
        restart.elapsed().as_millis()
    );
    assert!(reopened.back().unwrap());
    assert_eq!(reopened.live().header(), pair.header());
    assert_eq!(
        reopened.live().tally().unwrap().raw().1,
        pair.excess()
    );
    assert!(reopened.back().unwrap());
    assert!(reopened.live().tally().is_none());
    reopened
        .add(
            &frame(10, H),
            pair.header(),
            Maturity::at(H, |h| Some(header(h))),
        )
        .unwrap();
    assert_eq!(
        reopened.live().tally().unwrap().raw().1,
        pair.excess()
    );
    assert!(!progress
        .with_blocks(
            pair.header(),
            &a,
            reopened.live().header(),
            chain.tip_header()
        )
        .covers(T));
    reopened
        .add(
            &frame(10, T),
            &header(T),
            Maturity::at(T, |h| Some(header(h))),
        )
        .unwrap();
    assert_eq!(reopened.live().roots(), roots);
    assert!(outputs == reopened.live().unspent_between(0, u64::MAX));
    assert!(progress
        .with_blocks(
            pair.header(),
            &a,
            reopened.live().header(),
            chain.tip_header()
        )
        .covers(T));
    println!(
        "restart, rewind and reapply ms={}",
        restart.elapsed().as_millis()
    );
    if env::var_os("GRINSIGHT_M35_CONTROL").is_some() {
        // Independent state directory, same branch. Run the stock state path
        // without using the M5 frontier or any file from the first run.
        let control_start = Instant::now();
        let control = tempfile::tempdir().unwrap();
        let state_start = Instant::now();
        let state = archive(control.path(), &a).finish().unwrap();
        let (mut plain, _) =
            Blocks::open(control.path(), state, false, |h| Some(header(h))).unwrap();
        for height in A + 1..=T {
            let block: Block = frame(10, height);
            plain
                .add(
                    &block,
                    &header(height),
                    Maturity::at(height, |h| Some(header(h))),
                )
                .unwrap();
        }
        plain.sync().unwrap();
        assert_eq!(plain.live().header(), chain.tip_header());
        assert_eq!(plain.live().roots(), roots);
        assert!(plain.live().unspent_between(0, u64::MAX) == outputs);
        let tip = plain.live().header();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let (utxo, kernels) = reopened.live().tally().unwrap().raw();
        println!("independent match height={} hash={} work={} live={}",
            tip.height, hex(&fly_chain_headers::hash_bytes(tip)), tip.pow.total_difficulty.to_num(), outputs.len());
        println!("roots outputs={} rangeproofs={} kernels={}",
            hex(roots.0.as_bytes()), hex(roots.1.as_bytes()), hex(roots.2.as_bytes()));
        println!("sums utxo={} kernels={}", hex(&utxo.0), hex(&kernels.0));
        println!(
            "control archive and blocks ms={} unspent={} all roots and outputs match",
            state_start.elapsed().as_millis(),
            outputs.len()
        );
        println!("control total ms={}", control_start.elapsed().as_millis());
        {
            check_continuation(&mut chain, &old, &pair, &mut reopened, &mut plain);
            let result = reopened.live().tally().unwrap().clone();
            drop(reopened);
            let (store, _) = Store::open(path, a.clone()).unwrap();
            let mut last = crate::follow::Follow::open_with_state(
                path,
                || Ok(store.finish().unwrap()),
                &chain,
                [Some(H), Some(A), Some(H)],
            )
            .unwrap();
            let captured = last.range_bitmap(pair.header()).unwrap();
            assert_eq!(captured, &last.live().bitmap_at(H).unwrap());
            assert_eq!(last.range_bitmap(&a).unwrap().cardinality(), 353346);
            let mut other = pair.header().clone();
            other.range_proof_root = a.range_proof_root;
            assert!(last.range_bitmap(&other).is_none());
            let selected = chain.tip_header();
            assert!(!sums_at(&last, selected, Some(&current)));
            let start = Instant::now();
            while !last.check_sums(&current) {
                assert_eq!(last.sum_error, None);
                assert!(!sums_at(&last, selected, Some(&current)));
                assert!(start.elapsed().as_secs() < 180);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(last.live().tally(), Some(&result));
            assert_eq!(last.live().header(), selected);
            last.sync();
            assert!(last.durable());
            assert!(!sums_at(&last, selected, Some(&current)));
            // Marker success is tested separately in the archive handoff suite.
            last.sum_settled = true;
            assert!(sums_at(&last, selected, Some(&current)));
            assert!(!sums_at(&last, selected, None));
            assert!(!sums_at(&last, selected, Some(&early)));
            assert!(!sums_at(
                &last,
                &chain.header_at(T).unwrap().unwrap(),
                Some(&current)
            ));
            let mut forged = selected.clone();
            forged.output_root = chain.header_at(T).unwrap().unwrap().output_root;
            assert_eq!(hash_bytes(&forged), hash_bytes(selected));
            assert!(!sums_at(&last, &forged, Some(&current)));
            crate::node::range_history::tests::check_release_import(&chain, &last);
            last.sum_error = Some(fly_chain_state::tally::Failure::Storage);
            assert!(!sums_at(&last, selected, Some(&current)));
            println!("Follow gate refused unsettled restart, changed pair, wrong branch with identical PoW hash, and storage failure");
            println!("continuation restart verified {}", chain.tip().height);
        }
    }
}

// Both independently built live states already agree on every output at T.
// H=A uses a model boundary at the actual verified archive, not a third receipt.
fn check_continuation(
    chain: &mut HeaderChain,
    old: &Older,
    fresh: &Boundary,
    paired: &mut Blocks,
    control: &mut Blocks,
) {
    let archive = chain.header_at(A).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let gap = crate::node::kernel_history::verified_public_archive(dir.path(), old, chain);
    assert!(gap.ready && !gap.blocked && gap.height == A);
    let cases = [
        (old.header(), gap.height, gap.kernels),
        (&archive, A, pmmr::n_leaves(archive.kernel_mmr_size)),
        (fresh.header(), H, fresh.kernels()),
    ];
    let next: Block = frame(10, T + 1);
    let at_t = chain.tip_header().clone();
    chain
        .offer(std::slice::from_ref(&next.header), NOW)
        .unwrap();
    assert_eq!(chain.tip_header(), &next.header);
    assert_eq!(chain.tip().height, T + 1);
    let verify = |applied: &BlockHeader, target: &BlockHeader, reached: bool| {
        for (h, height, kernels) in cases {
            // Reconstruct the boundary at each poll, as Node::kernel_status does.
            let basis = Coverage {
                required: true,
                phase: "checking",
                reason: "waiting_blocks",
                height: Some(h.height),
                archive_height: Some(A),
                verified_height: Some(height),
                kernels: Some(kernels),
            };
            let state = basis.with_blocks(h, &archive, applied, target);
            assert_eq!(state.covers(target.height), reached);
            assert_eq!(state.kernels, Some(pmmr::n_leaves(applied.kernel_mmr_size)));
        }
    };
    for blocks in [&mut *paired, &mut *control] {
        verify(blocks.live().header(), &at_t, true);
        verify(blocks.live().header(), &next.header, false);
        blocks.sync().unwrap();
        assert!(blocks.durable());
        let before = blocks.live().tally().cloned();
        let roots = blocks.live().roots();
        let file = tempfile::NamedTempFile::new().unwrap();
        let original = blocks.swap_file_for_test(std::fs::File::open(file.path()).unwrap());
        let refused = blocks.add(
            &next,
            &next.header,
            Maturity::at(T + 1, |h| chain.header_at(h).unwrap()),
        );
        assert!(matches!(
            refused,
            Err(fly_chain_state::blocks::AddError::Io(_))
        ));
        assert_eq!(blocks.live().header(), &at_t);
        assert_eq!(blocks.live().tally(), before.as_ref());
        assert_eq!(blocks.live().roots(), roots);
        assert!(!blocks.durable());
        drop(blocks.swap_file_for_test(original));
        blocks.sync().unwrap();
        blocks
            .add(
                &next,
                &next.header,
                Maturity::at(T + 1, |h| chain.header_at(h).unwrap()),
            )
            .unwrap();
        verify(blocks.live().header(), &next.header, true);
    }
    let same = |a: &Blocks, b: &Blocks| {
        assert_eq!(a.live().roots(), b.live().roots());
        let outputs = a.live().unspent_between(0, u64::MAX);
        assert!(outputs == b.live().unspent_between(0, u64::MAX));
        outputs.len()
    };
    let count = same(paired, control);
    let expected = paired.live().tally().unwrap().raw();
    assert_eq!(expected.0, independent_sum(control, 4));
    stock_check(control, expected.1);
    for blocks in [&mut *paired, &mut *control] {
        assert!(blocks.back().unwrap());
        verify(blocks.live().header(), &next.header, false);
        verify(blocks.live().header(), &at_t, true);
    }
    assert_eq!(same(paired, control), 354_152);
    paired
        .add(
            &next,
            &next.header,
            Maturity::at(T + 1, |h| chain.header_at(h).unwrap()),
        )
        .unwrap();
    paired.sync().unwrap();
    assert_eq!(paired.live().tally().unwrap().raw(), expected);
    println!(
        "GSZKR H<A H=A(model) H>A T+1={} kernels={} unspent={} agree, rewind OK",
        next.header.height,
        pmmr::n_leaves(next.header.kernel_mmr_size),
        count
    );
}

use fly_chain_state::tally::{self, Basis};
use grin_util::secp::pedersen::Commitment;

fn finish_tally(blocks: &mut Blocks, basis: &Basis) {
    let start = Instant::now();
    while !blocks.check_sums(basis, 256).unwrap() {
        assert!(start.elapsed().as_secs() < 180, "sum worker timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        blocks.live().tally().unwrap().header(),
        blocks.live().header()
    );
    println!(
        "sum ready at {} in {} ms",
        blocks.live().header().height,
        start.elapsed().as_millis()
    );
}

fn independent_sum(blocks: &Blocks, workers: usize) -> Commitment {
    let outputs = blocks.live().unspent_between(0, u64::MAX);
    let input = outputs
        .iter()
        .map(|(_, c, _)| Commitment(*c))
        .collect::<Vec<_>>();
    let start = Instant::now();
    let raw = tally::sum_outputs(&input, workers).unwrap();
    println!(
        "U({}) workers={} ms={} outputs={} raw={}",
        blocks.live().header().height,
        workers,
        start.elapsed().as_millis(),
        input.len(),
        raw.0.iter().map(|x| format!("{x:02x}")).collect::<String>()
    );
    raw
}

// Grin performs the adjustment on the entire vector, independently of the
// incremental U carried by this application.
struct Stock(Vec<Commitment>, Commitment);
impl grin_core::core::committed::Committed for Stock {
    fn inputs_committed(&self) -> Vec<Commitment> {
        vec![]
    }
    fn outputs_committed(&self) -> Vec<Commitment> {
        self.0.clone()
    }
    fn kernels_committed(&self) -> Vec<Commitment> {
        vec![self.1]
    }
}
fn stock_check(blocks: &Blocks, k: Commitment) {
    use grin_core::core::committed::Committed;
    let live = blocks.live();
    let h = live.header();
    let all = live.unspent_between(0, u64::MAX);
    let raw = Stock(all.iter().map(|(_, c, _)| Commitment(*c)).collect(), k);
    let overage = h.total_overage(grin_core::genesis::genesis_main().header.kernel_mmr_size > 0);
    let (_, checked) = raw
        .verify_kernel_sums(overage, h.total_kernel_offset())
        .unwrap();
    assert_eq!(checked, k);
    if h.height == H {
        let (u, k) = live.tally().unwrap().raw();
        assert_eq!(
            u.0.iter().map(|x| format!("{x:02x}")).collect::<String>(),
            "097cca141a143f81b06d79d86dfea3bf0f02c0505cbb504a3f58764650537878d9"
        );
        assert_eq!(overage, -248992140000000000);
        assert_eq!(all.len(), 354151);
        assert_eq!(all.first().unwrap().0, 0);
        let early = |end| {
            all.iter()
                .take_while(|(pos, _, _)| pmmr::n_leaves(*pos + 1) <= end)
                .fold((0, 0), |(plain, miner), (_, _, coinbase)| {
                    if *coinbase {
                        (plain, miner + 1)
                    } else {
                        (plain + 1, miner)
                    }
                })
        };
        assert_eq!(early(1_516_976), (9919, 958));
        assert_eq!(early(262_079), (2744, 645));
        let coin = raw.0[0];
        let adjust = |p, m| grin_core::core::committed::sum_commits(p, m).unwrap();
        for bad_u in [adjust(vec![u], vec![coin]), adjust(vec![u, coin], vec![])] {
            assert!(tally::compare_raw(h, bad_u, k).is_err());
        }
        let shifted = BlockHeader {
            total_kernel_offset: grin_keychain::BlindingFactor::zero(),
            ..h.clone()
        };
        assert!(tally::compare_raw(&shifted, u, k).is_err());
        assert!(Stock(vec![u], k)
            .verify_kernel_sums(overage + 1, h.total_kernel_offset())
            .is_err());
        assert!(Stock(vec![u], k)
            .verify_kernel_sums(2 * overage, h.total_kernel_offset())
            .is_err());
        let one = frame::<Block>(10, H).kernels()[0].excess;
        for bad_k in [adjust(vec![k], vec![one]), adjust(vec![k, one], vec![])] {
            assert!(tally::compare_raw(h, u, bad_k).is_err());
        }
        println!("H stock Grin U/K OK, pre-HF1 live 9919+958, leaf 0, early subset 2744+645; isolated negatives OK");
    }
}

#[test]
fn m5_mainnet_commitments_reject_invalid_points_and_overflow() {
    Net::Main.enter();
    let block = grin_core::genesis::genesis_main();
    let h = &block.header;
    let k = block.kernels()[0].excess;
    let u = block.outputs()[0].commitment();
    tally::compare_raw(h, u, k).unwrap();
    assert!(tally::sum_outputs(&[], 4).is_err());
    assert!(tally::sum_outputs(&[u, Commitment([0u8; 33]), k], 4).is_err());
    let overflow = BlockHeader {
        height: u64::MAX,
        ..h.clone()
    };
    assert!(tally::compare_raw(&overflow, u, k).is_err());
    let mut b = h.clone();
    b.output_mmr_size += 1;
    assert!(Basis::new(h, k, &b, k).is_err());
    let mut fork = h.clone();
    fork.pow.proof.nonces[0] += 1;
    assert!(Basis::new(h, k, &fork, k).is_err());
    let mut minus = k;
    minus.0[0] ^= 1;
    // A complete 4096-point batch cancels. Its entries must not be dropped.
    let mut many = [k, minus].repeat(2048);
    many.extend([u, k]);
    let total = tally::sum_outputs(&[u, k], 1).unwrap();
    for workers in [1, 4] {
        assert_eq!(tally::sum_outputs(&many, workers), Ok(total));
    }
    many[4094] = Commitment([0; 33]);
    assert!(tally::sum_outputs(&many, 1).is_err());
    assert!(tally::sum_outputs(&many, 4).is_err());
    // The first half cancels, but the complete sum is valid.
    assert_eq!(
        tally::sum_outputs(&[k, minus, u, k], 2),
        tally::sum_outputs(&[u, k], 1)
    );
}
